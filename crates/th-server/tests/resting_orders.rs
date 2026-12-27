//! Integration tests for resting paper orders (`LIMIT`, `SL`, `SL-M`, `TRAILING_SL`),
//! cancellation, operator notes, and dynamic `max_daily_loss_paise` in `/api/audit`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use tempfile::TempDir;
use th_core::{
    DepthLevel, ExecutionMode, InstrumentToken, L2Tick, OrderType, Price, Product, Qty, Side,
};
use th_kite::KiteAdapter;
use th_server::{
    build_router, generate_session_token, AppState, EngineState, ExtendedOrderMeta,
    PaperOrderParams,
};
use th_store::Warehouse;
use th_wal::{replay_from_path, SyncPolicy, WalWriter};
use tokio::sync::broadcast;
use tower::ServiceExt;

fn make_tick(price_e4: i64, ts_ns: u64) -> L2Tick {
    let lvl = |p: i64| DepthLevel {
        price: Price::from_raw(p),
        quantity: Qty::from_raw(100),
        orders: 2,
    };
    L2Tick {
        instrument_token: InstrumentToken(408_065),
        ts_ns,
        last_price: Price::from_raw(price_e4),
        last_qty: Qty::from_raw(10),
        volume: 10_000,
        oi: 1_000,
        bids: [lvl(price_e4 - 500); 5],
        asks: [lvl(price_e4 + 500); 5],
    }
}

fn make_engine(tmp: &TempDir) -> (EngineState, std::path::PathBuf) {
    let wal_path = tmp.path().join("resting.wal");
    let (wal, _) = WalWriter::open_or_recover_with_policy(&wal_path, SyncPolicy::Never).unwrap();
    let kite = KiteAdapter::new("nonexistent-kite", ExecutionMode::PaperOnly);
    let mut engine = EngineState::new(
        ExecutionMode::PaperOnly,
        kite,
        wal,
        Warehouse::new(tmp.path().join("wh")),
        "NIFTY".to_owned(),
    );
    engine.ingest_tick(Some("NIFTY26DECCE"), make_tick(1_000_000, 1_000_000_000));
    (engine, wal_path)
}

#[test]
fn trailing_sl_trails_up_monotonically_and_triggers_with_note() {
    let tmp = TempDir::new().unwrap();
    let (mut engine, _wal_path) = make_engine(&tmp);

    let res = engine
        .submit_extended_paper_order(
            PaperOrderParams {
                symbol: "NIFTY26DECCE".to_owned(),
                exchange: "NFO".to_owned(),
                side: Side::Sell,
                order_type: OrderType::Slm,
                product: Product::Nrml,
                qty: Qty::from_raw(5),
                limit_price: None,
                client_order_id: Some("trail-1".to_owned()),
            },
            ExtendedOrderMeta {
                order_type_label: Some("TRAILING_SL".to_owned()),
                trigger_price: None,
                trailing_offset: Some(Price::from_raw(20_000)), // Rs 2.00
                note: Some("  lock breakout profit  ".to_owned()),
                source: None,
                live_confirm_blocked: false,
            },
        )
        .unwrap();

    assert_eq!(res["status"], "open");
    assert_eq!(res["trigger_price_e4"], 980_000);
    assert_eq!(engine.open_orders.len(), 1);
    assert_eq!(engine.open_orders[0].note.as_deref(), Some("lock breakout profit"));

    // Price rises to 105.00 -> trigger trails up to 103.00 (1_030_000).
    engine.ingest_tick(Some("NIFTY26DECCE"), make_tick(1_050_000, 2_000_000_000));
    assert_eq!(engine.open_orders.len(), 1);
    assert_eq!(engine.open_orders[0].trigger_price_e4, Some(1_030_000));

    // Pullback to 104.00 -> trigger stays latched at 103.00 (never moves backward).
    engine.ingest_tick(Some("NIFTY26DECCE"), make_tick(1_040_000, 3_000_000_000));
    assert_eq!(engine.open_orders.len(), 1);
    assert_eq!(engine.open_orders[0].trigger_price_e4, Some(1_030_000));

    // Drop to 102.50 -> crosses 103.00 trigger and fills automatically.
    engine.ingest_tick(Some("NIFTY26DECCE"), make_tick(1_025_000, 4_000_000_000));
    assert_eq!(engine.open_orders.len(), 0);
    assert_eq!(engine.recent_fills.len(), 1);
    assert_eq!(engine.recent_fills[0].client_order_id, "trail-1");
    assert_eq!(
        engine.recent_fills[0].note.as_deref(),
        Some("lock breakout profit")
    );
}

#[tokio::test]
async fn cancel_endpoint_and_dynamic_audit_max_daily_loss_paise() {
    let tmp = TempDir::new().unwrap();
    let (mut engine, wal_path) = make_engine(&tmp);
    engine.audit_config.max_daily_loss_paise = 150_000;
    let csv = "\
symbol,trade_date,exchange,segment,trade_type,quantity,price,trade_id,order_id,order_execution_time\n\
INFY,2026-12-25,NSE,EQ,buy,10,1500.00,1,1,2026-12-25 09:20:00\n\
INFY,2026-12-25,NSE,EQ,sell,10,1490.00,2,2,2026-12-25 09:25:00\n";
    let fills = th_audit::parse_console_csv_str(csv).unwrap();
    engine.cached_audit = Some(th_audit::run_audit(&fills, engine.audit_config));

    let token = generate_session_token().unwrap();
    let (events_tx, _) = broadcast::channel(32);
    let state = AppState {
        engine: Arc::new(Mutex::new(engine)),
        token: token.clone(),
        events_tx,
    };
    let app = build_router(state);

    // 1. Place non-crossing resting LIMIT buy below market.
    let place_req = Request::builder()
        .method("POST")
        .uri("/api/paper/order")
        .header("Host", "127.0.0.1:7700")
        .header("Authorization", format!("Bearer {token}"))
        .header("Content-Type", "application/json")
        .body(Body::from(
            json!({
                "exchange": "NFO",
                "symbol": "NIFTY26DECCE",
                "side": "BUY",
                "order_type": "LIMIT",
                "product": "NRML",
                "quantity": 10,
                "limit_price": "50.00",
                "note": "resting bid"
            })
            .to_string(),
        ))
        .unwrap();
    let place_resp = app.clone().oneshot(place_req).await.unwrap();
    assert_eq!(place_resp.status(), StatusCode::OK);
    let place_json: Value =
        serde_json::from_slice(&place_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(place_json["status"], "open");
    let order_id = place_json["order_id"].as_str().unwrap().to_owned();

    // 2. Cancel resting order -> 200 and recorded in WAL.
    let cancel_req = Request::builder()
        .method("POST")
        .uri(format!("/api/paper/order/{order_id}/cancel"))
        .header("Host", "127.0.0.1:7700")
        .header("Authorization", format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap();
    let cancel_resp = app.clone().oneshot(cancel_req).await.unwrap();
    assert_eq!(cancel_resp.status(), StatusCode::OK);

    // 3. Re-cancelling returns 404.
    let cancel_again = Request::builder()
        .method("POST")
        .uri(format!("/api/paper/order/{order_id}/cancel"))
        .header("Host", "127.0.0.1:7700")
        .header("Authorization", format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        app.clone().oneshot(cancel_again).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );

    // 4. GET /api/audit includes dynamic max_daily_loss_paise.
    let audit_req = Request::builder()
        .method("GET")
        .uri("/api/audit")
        .header("Host", "127.0.0.1:7700")
        .header("Authorization", format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap();
    let audit_resp = app.oneshot(audit_req).await.unwrap();
    assert_eq!(audit_resp.status(), StatusCode::OK);
    let audit_json: Value =
        serde_json::from_slice(&audit_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(audit_json["max_daily_loss_paise"], 150_000);

    // 5. WAL contains OrderCancelled event.
    let rep = replay_from_path(&wal_path).unwrap();
    assert!(rep
        .records
        .iter()
        .any(|r| matches!(r.event, th_core::Event::OrderCancelled { .. })));
}

#[test]
fn empty_depth_market_closed_limit_order_parks_survives_restart_and_cancels_cleanly() {
    let tmp = TempDir::new().unwrap();
    let wal_path = tmp.path().join("closed_book.wal");
    let wh_dir = tmp.path().join("wh");

    // Session 1: ingest market-closed NSE:INFY tick (valid LTP Rs 1,083.50, zero depth levels).
    {
        let (wal, _) = WalWriter::open_or_recover_with_policy(&wal_path, SyncPolicy::Never).unwrap();
        let kite = KiteAdapter::new("nonexistent-kite", ExecutionMode::PaperOnly);
        let mut engine = EngineState::new(
            ExecutionMode::PaperOnly,
            kite,
            wal,
            Warehouse::new(&wh_dir),
            "NIFTY".to_owned(),
        );
        let closed_tick = L2Tick {
            instrument_token: InstrumentToken(408_065),
            ts_ns: 1_000_000_000,
            last_price: Price::from_decimal_str("1083.50").unwrap(),
            last_qty: Qty::ZERO,
            volume: 2_500_000,
            oi: 0,
            bids: [DepthLevel::default(); 5],
            asks: [DepthLevel::default(); 5],
        };
        engine.ingest_tick(Some("NSE:INFY"), closed_tick);

        // MARKET order must fail with NoLiquidity AND must NOT push a misleading ALLOWED verdict.
        let mkt_err = engine.submit_extended_paper_order(
            PaperOrderParams {
                symbol: "INFY".to_owned(),
                exchange: "NSE".to_owned(),
                side: Side::Buy,
                order_type: OrderType::Market,
                product: Product::Mis,
                qty: Qty::from_raw(10),
                limit_price: None,
                client_order_id: Some("mkt-closed-1".to_owned()),
            },
            ExtendedOrderMeta {
                order_type_label: Some("MARKET".to_owned()),
                source: Some("KITE_PROXY".to_owned()),
                live_confirm_blocked: true,
                ..Default::default()
            },
        );
        assert!(mkt_err.is_err());
        assert_eq!(engine.risk_feed.len(), 1);
        assert_eq!(engine.risk_feed[0].verdict, "BLOCKED");
        assert_eq!(engine.risk_feed[0].rule.as_deref(), Some("NO_LIQUIDITY"));

        // LIMIT order on empty-depth market-closed book MUST park in open_orders & persist to WAL.
        let lim_res = engine
            .submit_extended_paper_order(
                PaperOrderParams {
                    symbol: "INFY".to_owned(),
                    exchange: "NSE".to_owned(),
                    side: Side::Buy,
                    order_type: OrderType::Limit,
                    product: Product::Mis,
                    qty: Qty::from_raw(10),
                    limit_price: Some(Price::from_decimal_str("1080").unwrap()),
                    client_order_id: Some("lim-closed-1".to_owned()),
                },
                ExtendedOrderMeta {
                    order_type_label: Some("LIMIT".to_owned()),
                    note: Some("post-close proxy check".to_owned()),
                    source: Some("KITE_PROXY".to_owned()),
                    live_confirm_blocked: true,
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(lim_res["status"], "open");
        assert_eq!(lim_res["order_id"], "PAPER-000002");
        assert_eq!(lim_res["remaining_qty"], 10);
        assert_eq!(lim_res["filled_qty"], 0);
        assert_eq!(engine.open_orders.len(), 1);
        assert_eq!(engine.open_orders[0].note.as_deref(), Some("post-close proxy check"));
        assert_eq!(engine.risk_feed[0].verdict, "ALLOWED");
        assert_eq!(
            engine.risk_feed[0].rule.as_deref(),
            Some("PAPER_SANDBOX_INTERCEPT")
        );

        // Second empty-depth tick must keep the resting order parked without error.
        let closed_tick_2 = L2Tick {
            ts_ns: 2_000_000_000,
            ..closed_tick
        };
        engine.ingest_tick(Some("NSE:INFY"), closed_tick_2);
        assert_eq!(engine.open_orders.len(), 1);
    }

    // Session 2: reopen WAL from disk -> resting order, note, and sequence continuity survive restart.
    {
        let (wal, _) = WalWriter::open_or_recover_with_policy(&wal_path, SyncPolicy::Never).unwrap();
        let kite = KiteAdapter::new("nonexistent-kite", ExecutionMode::PaperOnly);
        let mut engine = EngineState::new(
            ExecutionMode::PaperOnly,
            kite,
            wal,
            Warehouse::new(&wh_dir),
            "NIFTY".to_owned(),
        );
        assert_eq!(engine.open_orders.len(), 1);
        assert_eq!(engine.open_orders[0].order_id, "PAPER-000002");
        assert_eq!(engine.open_orders[0].symbol, "INFY");
        assert_eq!(engine.open_orders[0].exchange, "NSE");
        assert_eq!(engine.open_orders[0].limit_price_e4, Some(10_800_000));
        assert_eq!(engine.open_orders[0].note.as_deref(), Some("post-close proxy check"));

        // Cancel cleanly & verify next session starts with 0 open orders.
        let cancelled = engine.cancel_open_order("PAPER-000002").unwrap();
        assert_eq!(cancelled.order_id, "PAPER-000002");
        assert_eq!(engine.open_orders.len(), 0);
    }

    // Session 3: cancelled order must stay closed after restart.
    {
        let (wal, _) = WalWriter::open_or_recover_with_policy(&wal_path, SyncPolicy::Never).unwrap();
        let kite = KiteAdapter::new("nonexistent-kite", ExecutionMode::PaperOnly);
        let engine = EngineState::new(
            ExecutionMode::PaperOnly,
            kite,
            wal,
            Warehouse::new(&wh_dir),
            "NIFTY".to_owned(),
        );
        assert!(engine.open_orders.is_empty());
    }
}
