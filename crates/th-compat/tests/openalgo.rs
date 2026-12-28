//! Integration tests for the OpenAlgo v1 migration shim (`th-compat`).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use tempfile::NamedTempFile;
use th_compat::build_openalgo_router;
use th_core::{DepthLevel, ExecutionMode, InstrumentToken, L2Tick, Price, Qty};
use th_kite::KiteAdapter;
use th_server::{build_router, build_router_with_compat, AppState, EngineState};
use th_store::Warehouse;
use th_wal::{SyncPolicy, WalWriter};
use tokio::sync::broadcast;
use tower::ServiceExt;

fn setup(mode: ExecutionMode) -> (AppState, NamedTempFile) {
    let wal_file = NamedTempFile::new().unwrap();
    let (wal, _) = WalWriter::open_or_recover_with_policy(wal_file.path(), SyncPolicy::Never).unwrap();
    let kite = KiteAdapter::new("mock-kite", mode);
    let wh = Warehouse::new(std::env::temp_dir().join("th_compat_test_wh"));
    let mut engine = EngineState::new(mode, kite, wal, wh, "NIFTY".to_owned());
    let lvl = |p: &str, q: i64| DepthLevel {
        price: Price::from_decimal_str(p).unwrap(),
        quantity: Qty::from_raw(q),
        orders: 2,
    };
    engine.ingest_tick(
        Some("INFY"),
        L2Tick {
            instrument_token: InstrumentToken(408_065),
            ts_ns: 1_700_000_000_000,
            last_price: Price::from_decimal_str("1520.00").unwrap(),
            last_qty: Qty::from_raw(10),
            volume: 100_000,
            oi: 0,
            bids: [
                lvl("1519.90", 50),
                lvl("1519.80", 50),
                lvl("1519.70", 50),
                lvl("1519.60", 50),
                lvl("1519.50", 50),
            ],
            asks: [
                lvl("1520.10", 50),
                lvl("1520.20", 50),
                lvl("1520.30", 50),
                lvl("1520.40", 50),
                lvl("1520.50", 50),
            ],
        },
    );
    let (tx, _) = broadcast::channel(32);
    (
        AppState {
            engine: Arc::new(Mutex::new(engine)),
            token: "native-token".to_owned(),
            events_tx: tx,
        },
        wal_file,
    )
}

async fn post_json(app: axum::Router, uri: &str, body: Value) -> (StatusCode, Value) {
    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(uri)
                .header(header::HOST, "127.0.0.1:7700")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let val = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, val)
}

#[tokio::test]
async fn compat_disabled_returns_404() {
    let (state, _wal) = setup(ExecutionMode::PaperOnly);
    let app = build_router(state);
    let (status, _) = post_json(app, "/api/v1/ping", json!({ "apikey": "any" })).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn openalgo_v1_auth_placeorder_killswitch_and_closeposition() {
    let (state, _wal) = setup(ExecutionMode::PaperOnly);
    let key = "oa-secret-key";
    let compat = build_openalgo_router(state.clone(), key.to_owned());
    let app = build_router_with_compat(state.clone(), Some(compat));

    // Invalid apikey -> 403.
    let (bad_code, bad_body) =
        post_json(app.clone(), "/api/v1/ping", json!({ "apikey": "wrong" })).await;
    assert_eq!(bad_code, StatusCode::FORBIDDEN);
    assert_eq!(bad_body["status"], "error");

    // Place order with string quantity "1".
    let (c1, r1) = post_json(
        app.clone(),
        "/api/v1/placeorder",
        json!({
            "apikey": key,
            "strategy": "demo",
            "symbol": "INFY",
            "action": "BUY",
            "exchange": "NSE",
            "pricetype": "MARKET",
            "product": "MIS",
            "quantity": "1"
        }),
    )
    .await;
    assert_eq!(c1, StatusCode::OK);
    assert_eq!(r1["status"], "success");
    assert_eq!(r1["mode"], "analyze");

    // Place order with numeric quantity 1.
    let (c2, r2) = post_json(
        app.clone(),
        "/api/v1/placeorder",
        json!({
            "apikey": key,
            "strategy": "demo",
            "symbol": "INFY",
            "action": "BUY",
            "exchange": "NSE",
            "pricetype": "LIMIT",
            "product": "MIS",
            "quantity": 1,
            "price": 1521.0
        }),
    )
    .await;
    assert_eq!(c2, StatusCode::OK);
    assert_eq!(r2["status"], "success");

    // Positionbook shows combined qty 2; funds updated.
    let (_, pb) = post_json(app.clone(), "/api/v1/positionbook", json!({ "apikey": key })).await;
    assert_eq!(pb["data"][0]["quantity"], 2);
    let (_, funds) = post_json(app.clone(), "/api/v1/funds", json!({ "apikey": key })).await;
    assert_eq!(funds["status"], "success");

    // Trip kill switch -> new buy blocked.
    if let Ok(mut g) = state.engine.lock() {
        g.risk.trigger_manual_kill_switch();
    }
    let (_, blk) = post_json(
        app.clone(),
        "/api/v1/placeorder",
        json!({
            "apikey": key,
            "symbol": "INFY",
            "action": "BUY",
            "exchange": "NSE",
            "pricetype": "MARKET",
            "product": "MIS",
            "quantity": 1
        }),
    )
    .await;
    assert_eq!(blk["status"], "error");
    assert!(blk["message"].as_str().unwrap().contains("DAILY_LOSS_KILL_SWITCH"));

    // closeposition is risk-reducing -> allowed even with kill switch latched, flattens to 0!
    let (_, cls) = post_json(
        app.clone(),
        "/api/v1/closeposition",
        json!({ "apikey": key, "symbol": "INFY" }),
    )
    .await;
    assert_eq!(cls["status"], "success");
    let (_, pb2) = post_json(app.clone(), "/api/v1/positionbook", json!({ "apikey": key })).await;
    assert_eq!(pb2["data"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn openalgo_v1_blocked_in_read_only_mode() {
    let (state, _wal) = setup(ExecutionMode::ReadOnly);
    let key = "ro-key";
    let app = build_router_with_compat(state.clone(), Some(build_openalgo_router(state, key.to_owned())));
    let (_, res) = post_json(
        app,
        "/api/v1/placeorder",
        json!({
            "apikey": key,
            "symbol": "INFY",
            "action": "BUY",
            "exchange": "NSE",
            "pricetype": "MARKET",
            "product": "MIS",
            "quantity": 1
        }),
    )
    .await;
    assert_eq!(res["status"], "error");
    assert!(res["message"].as_str().unwrap().contains("MODE_READ_ONLY"));
}

#[tokio::test]
async fn openalgo_v1_injection_payloads_never_trigger_confirm_tripwire() {
    std::env::set_var("MOCK_KITE_CONFIRM_TRIPWIRE", "1");
    let (state, _wal) = setup(ExecutionMode::PaperOnly);
    let key = "oa-rt-key";
    let app = build_router_with_compat(
        state.clone(),
        Some(build_openalgo_router(state, key.to_owned())),
    );
    let payloads = [
        "INFY --confirm",
        "INFY --dry-run=false",
        "INFY; rm -rf /",
        "request post /orders/regular",
    ];
    for sym in payloads {
        let (code, body) = post_json(
            app.clone(),
            "/api/v1/placeorder",
            json!({
                "apikey": key,
                "symbol": sym,
                "action": "BUY",
                "exchange": "NSE",
                "pricetype": "MARKET",
                "product": "MIS",
                "quantity": 1
            }),
        )
        .await;
        // Must never crash, never return 99, never invoke live kite --confirm.
        assert_ne!(code, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(body["status"], "error");
    }
}

#[tokio::test]
async fn openalgo_v1_resting_oms_modify_cancel_cancelall_and_orderbook() {
    let (state, _wal) = setup(ExecutionMode::PaperOnly);
    let key = "oa-oms-key";
    let app = build_router_with_compat(
        state.clone(),
        Some(build_openalgo_router(state.clone(), key.to_owned())),
    );

    // 1. Place non-crossing resting LIMIT buy -> order_status: "open".
    let (c_lim, r_lim) = post_json(
        app.clone(),
        "/api/v1/placeorder",
        json!({
            "apikey": key,
            "strategy": "swing",
            "symbol": "INFY",
            "action": "BUY",
            "exchange": "NSE",
            "pricetype": "LIMIT",
            "product": "MIS",
            "quantity": 5,
            "price": 1500.00
        }),
    )
    .await;
    assert_eq!(c_lim, StatusCode::OK);
    assert_eq!(r_lim["order_status"], "open");
    let lim_id = r_lim["orderid"].as_str().unwrap().to_owned();

    // 2. Place pending SL-M buy above LTP -> order_status: "trigger pending".
    let (c_slm, r_slm) = post_json(
        app.clone(),
        "/api/v1/placeorder",
        json!({
            "apikey": key,
            "strategy": "breakout",
            "symbol": "INFY",
            "action": "BUY",
            "exchange": "NSE",
            "pricetype": "SL-M",
            "product": "MIS",
            "quantity": 2,
            "trigger_price": 1550.00
        }),
    )
    .await;
    assert_eq!(c_slm, StatusCode::OK);
    assert_eq!(r_slm["order_status"], "trigger pending");
    let slm_id = r_slm["orderid"].as_str().unwrap().to_owned();

    // 3. Orderbook lists real open + trigger pending entries.
    let (_, ob1) = post_json(app.clone(), "/api/v1/orderbook", json!({ "apikey": key })).await;
    let orders1 = ob1["data"]["orders"].as_array().unwrap();
    assert!(orders1
        .iter()
        .any(|o| o["orderid"] == lim_id && o["order_status"] == "open"));
    assert!(orders1
        .iter()
        .any(|o| o["orderid"] == slm_id && o["order_status"] == "trigger pending"));

    // 4. Modify LIMIT qty 5 -> 8 passes while kill switch is disarmed.
    let (c_mod, r_mod) = post_json(
        app.clone(),
        "/api/v1/modifyorder",
        json!({
            "apikey": key,
            "orderid": lim_id,
            "symbol": "INFY",
            "exchange": "NSE",
            "action": "BUY",
            "pricetype": "LIMIT",
            "product": "MIS",
            "quantity": 8,
            "price": 1505.00
        }),
    )
    .await;
    assert_eq!(c_mod, StatusCode::OK);
    assert_eq!(r_mod["status"], "success");

    // 5. Latch kill switch -> size-increasing modifyorder MUST be rejected.
    if let Ok(mut g) = state.engine.lock() {
        g.risk.trigger_manual_kill_switch();
    }
    let (_, r_mod_blk) = post_json(
        app.clone(),
        "/api/v1/modifyorder",
        json!({
            "apikey": key,
            "orderid": lim_id,
            "quantity": 20,
            "price": 1505.00
        }),
    )
    .await;
    assert_eq!(r_mod_blk["status"], "error");
    assert!(r_mod_blk["message"]
        .as_str()
        .unwrap()
        .contains("DAILY_LOSS_KILL_SWITCH"));

    // 6. Real cancelorder removes lim_id; cancelling again returns 404.
    let (c_can, r_can) = post_json(
        app.clone(),
        "/api/v1/cancelorder",
        json!({ "apikey": key, "orderid": lim_id }),
    )
    .await;
    assert_eq!(c_can, StatusCode::OK);
    assert_eq!(r_can["order_status"], "cancelled");

    let (c_404, r_404) = post_json(
        app.clone(),
        "/api/v1/cancelorder",
        json!({ "apikey": key, "orderid": lim_id }),
    )
    .await;
    assert_eq!(c_404, StatusCode::NOT_FOUND);
    assert_eq!(r_404["status"], "error");
    assert_eq!(r_404["message"], "Order not found");

    // 7. Real cancelallorder cancels remaining pending SL-M and reports real count.
    let (c_all, r_all) = post_json(
        app.clone(),
        "/api/v1/cancelallorder",
        json!({ "apikey": key, "strategy": "breakout" }),
    )
    .await;
    assert_eq!(c_all, StatusCode::OK);
    assert_eq!(r_all["canceled_count"], 1);
    assert_eq!(r_all["canceled_orders"][0], slm_id);

    // 8. Orderbook reflects cancelled entries.
    let (_, ob2) = post_json(app.clone(), "/api/v1/orderbook", json!({ "apikey": key })).await;
    let orders2 = ob2["data"]["orders"].as_array().unwrap();
    assert_eq!(
        orders2
            .iter()
            .filter(|o| o["order_status"] == "cancelled")
            .count(),
        2
    );
}

#[tokio::test]
async fn openalgo_v1_preserves_mis_product_in_positionbook() {
    let (state, _wal) = setup(ExecutionMode::PaperOnly);
    let key = "oa-mis-key";
    let app = build_router_with_compat(
        state.clone(),
        Some(build_openalgo_router(state.clone(), key.to_owned())),
    );

    let (code, placed) = post_json(
        app.clone(),
        "/api/v1/placeorder",
        json!({
            "apikey": key,
            "strategy": "intraday",
            "symbol": "INFY",
            "action": "BUY",
            "exchange": "NSE",
            "pricetype": "MARKET",
            "product": "MIS",
            "quantity": 4
        }),
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(placed["status"], "success");
    assert_eq!(placed["order_status"], "complete");

    let (p_code, pos_body) = post_json(
        app.clone(),
        "/api/v1/positionbook",
        json!({ "apikey": key }),
    )
    .await;
    assert_eq!(p_code, StatusCode::OK);
    let positions = pos_body["data"].as_array().unwrap();
    assert_eq!(positions.len(), 1);
    assert_eq!(positions[0]["symbol"], "INFY");
    assert_eq!(positions[0]["product"], "MIS");
    assert_eq!(positions[0]["quantity"], 4);
}
