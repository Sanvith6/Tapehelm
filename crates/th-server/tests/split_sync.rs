//! End-to-end split headless daemon + encrypted `th-sync` reconnect catch-up test.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use http_body_util::BodyExt;
use std::sync::{Arc, Mutex};
use tempfile::NamedTempFile;
use th_core::{
    DepthLevel, Event, ExecutionMode, InstrumentToken, L2Tick, OrderType, Price, Product, Qty, Side,
};
use th_kite::KiteAdapter;
use th_server::{build_daemon_router, generate_session_token, AppState, EngineState, RpcState};
use th_store::Warehouse;
use th_sync::{
    PaperOrderDto, ReplayGuard, SyncCipher, SyncRequest, SyncResponse, WalMirror, DIR_C2S, DIR_S2C,
};
use th_wal::{SyncPolicy, WalWriter};
use tokio::sync::broadcast;
use tower::ServiceExt;

async fn send_rpc(
    app: axum::Router,
    cipher: &SyncCipher,
    tx_counter: u64,
    rx_guard: &mut ReplayGuard,
    req: &SyncRequest,
) -> SyncResponse {
    let pt = serde_json::to_vec(req).unwrap();
    let frame = cipher.seal(DIR_C2S, tx_counter, &pt).unwrap();
    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/rpc/v1/sync")
                .header(header::HOST, "127.0.0.1:7700")
                .header(header::CONTENT_TYPE, "application/octet-stream")
                .body(Body::from(frame))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let enc = resp.into_body().collect().await.unwrap().to_bytes();
    let dec = cipher.open(DIR_S2C, &enc, rx_guard).unwrap();
    serde_json::from_slice(&dec).unwrap()
}

fn make_tick(seq: u64) -> L2Tick {
    let lvl = |p: i64| DepthLevel {
        price: Price::from_raw(p),
        quantity: Qty::from_raw(100),
        orders: 2,
    };
    let mid = 15_200_000 + (seq as i64) * 100;
    L2Tick {
        instrument_token: InstrumentToken(408_065),
        ts_ns: 1_700_000_000_000 + seq * 1_000,
        last_price: Price::from_raw(mid),
        last_qty: Qty::from_raw(5),
        volume: 10_000 + seq,
        oi: 50_000,
        bids: [lvl(mid - 500); 5],
        asks: [lvl(mid + 500); 5],
    }
}

#[tokio::test]
async fn split_daemon_disconnect_reconnect_catches_up_with_identical_sha256() {
    let daemon_wal_tmp = NamedTempFile::new().unwrap();
    let mirror_wal_tmp = NamedTempFile::new().unwrap();
    let (wal, _) =
        WalWriter::open_or_recover_with_policy(daemon_wal_tmp.path(), SyncPolicy::Never).unwrap();
    let kite = KiteAdapter::new("mock-kite", ExecutionMode::PaperOnly);
    let wh = Warehouse::new(std::env::temp_dir().join("th_split_sync_wh"));
    let mut engine = EngineState::new(ExecutionMode::PaperOnly, kite, wal, wh, "NIFTY".to_owned());

    // Write initial 10 frames (seq 1..=10).
    for i in 1..=10u64 {
        engine.ingest_tick(Some("INFY"), make_tick(i));
    }
    engine.wal.flush_and_sync().unwrap();

    let token = generate_session_token().unwrap();
    let (tx, _) = broadcast::channel(32);
    let app_state = AppState {
        engine: Arc::new(Mutex::new(engine)),
        token: token.clone(),
        events_tx: tx,
    };
    let rpc_state = RpcState::new(app_state.clone(), "kite");
    let app = build_daemon_router(rpc_state, None);

    // Session 1: client pulls frames 1..=10.
    let c1 = SyncCipher::from_token(&token, [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88]).unwrap();
    let mut g1 = ReplayGuard::new();
    let mut mirror = WalMirror::open(mirror_wal_tmp.path()).unwrap();

    let SyncResponse::WalBatch { raw_frames, .. } = send_rpc(
        app.clone(),
        &c1,
        1,
        &mut g1,
        &SyncRequest::CatchUp {
            after_seq_id: 0,
            max_frames: 100,
        },
    )
    .await
    else {
        panic!("expected WalBatch");
    };
    assert_eq!(raw_frames.len(), 10);
    assert_eq!(mirror.apply_batch(&raw_frames).unwrap(), 10);
    assert_eq!(mirror.last_seen_seq_id(), 10);

    // Simulate disconnect while daemon writes 7 more frames (seq 11..=17).
    {
        let mut g = app_state.engine.lock().unwrap();
        for i in 11..=17u64 {
            g.wal
                .append_at(
                    1_700_000_000_000 + i * 1_000,
                    &Event::SessionMarker {
                        note: format!("gap-{i}"),
                    },
                )
                .unwrap();
        }
        g.wal.flush_and_sync().unwrap();
    }

    // Session 2 (reconnect with fresh session_salt): submit paper order (+3 WAL frames: 18..=20)
    // and trip kill switch, then catch up from seq_id == 10.
    let c2 = SyncCipher::from_token(&token, [0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xAA, 0xBB]).unwrap();
    let mut g2 = ReplayGuard::new();

    let order_resp = send_rpc(
        app.clone(),
        &c2,
        1,
        &mut g2,
        &SyncRequest::SubmitPaperOrder(PaperOrderDto {
            exchange: "NSE".to_owned(),
            symbol: "INFY".to_owned(),
            side: Side::Buy,
            order_type: OrderType::Market,
            product: Product::Mis,
            qty: Qty::from_raw(5),
            limit_price: None,
            trigger_price: None,
            trailing_offset: None,
            order_type_label: None,
            note: None,
            client_order_id: Some("remote-1".to_owned()),
        }),
    )
    .await;
    assert!(matches!(
        order_resp,
        SyncResponse::OrderResult {
            verdict_allowed: true,
            tip_seq_id: 20,
            ..
        }
    ));

    let ks_resp = send_rpc(app.clone(), &c2, 2, &mut g2, &SyncRequest::TripKillSwitch).await;
    assert!(matches!(
        ks_resp,
        SyncResponse::OrderResult {
            verdict_allowed: true,
            ..
        }
    ));

    let SyncResponse::WalBatch {
        tip_seq_id,
        raw_frames: gap_frames,
    } = send_rpc(
        app,
        &c2,
        3,
        &mut g2,
        &SyncRequest::CatchUp {
            after_seq_id: mirror.last_seen_seq_id(),
            max_frames: 100,
        },
    )
    .await
    else {
        panic!("expected WalBatch");
    };
    assert_eq!(tip_seq_id, 21);
    assert_eq!(gap_frames.len(), 11);
    assert_eq!(mirror.apply_batch(&gap_frames).unwrap(), 11);
    assert_eq!(mirror.last_seen_seq_id(), 21);

    let daemon_hash = app_state.engine.lock().unwrap().wal.current_hash();
    assert_eq!(
        mirror.replay_hash(),
        daemon_hash,
        "mirror.wal SHA-256 diverged from remote daemon WAL"
    );
}
