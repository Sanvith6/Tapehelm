//! Integration tests for pure-Rust `tokio-rustls` TLS serving, non-loopback `--compat`
//! fail-closed guard, Protocol v2 `CancelPaperOrder`/`ModifyPaperOrder`, and LRU flood resistance.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex};
use tempfile::TempDir;
use th_core::{
    DepthLevel, ExecutionMode, InstrumentToken, L2Tick, OrderType, Price, Product, Qty, Side,
};
use th_kite::KiteAdapter;
use th_server::{
    build_daemon_router, build_daemon_router_for_bind, build_router, generate_session_token,
    is_localhost_origin, is_loopback_bind, serve_tls, validate_daemon_bind_security, AppState,
    EngineState, RpcState, MAX_SESSIONS,
};
use tower::ServiceExt;
use th_store::Warehouse;
use th_sync::{PaperOrderDto, ReplayGuard, SyncCipher, SyncRequest, SyncResponse, DIR_C2S, DIR_S2C};
use th_wal::{SyncPolicy, WalWriter};
use tokio::sync::broadcast;

fn make_rpc_app(tmp: &TempDir) -> (axum::Router, String) {
    let wal_path = tmp.path().join("tls.wal");
    let (wal, _) = WalWriter::open_or_recover_with_policy(&wal_path, SyncPolicy::Never).unwrap();
    let kite = KiteAdapter::new("mock-kite", ExecutionMode::PaperOnly);
    let mut engine = EngineState::new(
        ExecutionMode::PaperOnly,
        kite,
        wal,
        Warehouse::new(tmp.path().join("wh")),
        "NIFTY".to_owned(),
    );
    let lvl = |p: i64| DepthLevel {
        price: Price::from_raw(p),
        quantity: Qty::from_raw(100),
        orders: 2,
    };
    engine.ingest_tick(
        Some("INFY"),
        L2Tick {
            instrument_token: InstrumentToken(408_065),
            ts_ns: 1_700_000_000_000,
            last_price: Price::from_raw(15_200_000),
            last_qty: Qty::from_raw(10),
            volume: 100_000,
            oi: 0,
            bids: [lvl(15_195_000); 5],
            asks: [lvl(15_205_000); 5],
        },
    );
    let token = generate_session_token().unwrap();
    let (tx, _) = broadcast::channel(32);
    let app = AppState {
        engine: Arc::new(Mutex::new(engine)),
        token: token.clone(),
        events_tx: tx,
    };
    (build_daemon_router(RpcState::new(app, "kite"), None), token)
}

#[test]
fn non_loopback_compat_fails_closed_without_tls() {
    assert!(is_loopback_bind("127.0.0.1:7700"));
    assert!(is_loopback_bind("localhost:7700"));
    assert!(is_loopback_bind("[::1]:7700"));
    assert!(!is_loopback_bind("0.0.0.0:7700"));
    assert!(!is_loopback_bind("192.168.1.50:7700"));

    // Plaintext non-loopback + compat MUST fail closed.
    assert!(validate_daemon_bind_security("0.0.0.0:7700", true, false, false).is_err());
    // Allowed with TLS.
    assert!(validate_daemon_bind_security("0.0.0.0:7700", true, true, false).is_ok());
    // Allowed with explicit opt-in override.
    assert!(validate_daemon_bind_security("0.0.0.0:7700", true, false, true).is_ok());
    // Allowed on loopback even without TLS.
    assert!(validate_daemon_bind_security("127.0.0.1:7700", true, false, false).is_ok());
    // Allowed without compat.
    assert!(validate_daemon_bind_security("0.0.0.0:7700", false, false, false).is_ok());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_rustls_tls_handshake_rpc_modify_cancel_and_lru_flood() {
    let tmp = TempDir::new().unwrap();
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_owned(), "127.0.0.1".to_owned()])
        .unwrap();
    let cert_path = tmp.path().join("cert.pem");
    let key_path = tmp.path().join("key.pem");
    let cert_pem = cert.cert.pem();
    std::fs::write(&cert_path, &cert_pem).unwrap();
    std::fs::write(&key_path, cert.key_pair.serialize_pem()).unwrap();

    let (router, token) = make_rpc_app(&tmp);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let srv_handle = tokio::spawn(async move {
        let _ = serve_tls(listener, router, &cert_path, &key_path).await;
    });

    let req_cert = reqwest::Certificate::from_pem(cert_pem.as_bytes()).unwrap();
    let client = reqwest::Client::builder()
        .add_root_certificate(req_cert)
        .use_rustls_tls()
        .build()
        .unwrap();
    let url = format!("https://127.0.0.1:{port}/rpc/v1/sync");

    async fn send_tls(
        client: &reqwest::Client,
        url: &str,
        cipher: &SyncCipher,
        tx_c: u64,
        rx_g: &mut ReplayGuard,
        req: &SyncRequest,
    ) -> Result<SyncResponse, u16> {
        let frame = cipher
            .seal(DIR_C2S, tx_c, &serde_json::to_vec(req).unwrap())
            .unwrap();
        let resp = client
            .post(url)
            .header("Content-Type", "application/octet-stream")
            .body(frame)
            .send()
            .await
            .unwrap();
        let status = resp.status();
        let bytes = resp.bytes().await.unwrap();
        if status.is_success() {
            let pt = cipher.open(DIR_S2C, &bytes, rx_g).unwrap();
            Ok(serde_json::from_slice::<SyncResponse>(&pt).unwrap())
        } else {
            Err(status.as_u16())
        }
    }

    // Active session with lowest lexicographical ID [0; 8].
    let active_cipher = SyncCipher::from_token(&token, [0u8; 8]).unwrap();
    let mut active_rx = ReplayGuard::new();
    let mut active_tx = 1u64;

    // 1. Place resting LIMIT buy over TLS.
    let placed = send_tls(
        &client,
        &url,
        &active_cipher,
        active_tx,
        &mut active_rx,
        &SyncRequest::SubmitPaperOrder(PaperOrderDto {
            exchange: "NSE".to_owned(),
            symbol: "INFY".to_owned(),
            side: Side::Buy,
            order_type: OrderType::Limit,
            product: Product::Mis,
            qty: Qty::from_raw(3),
            limit_price: Some(Price::from_raw(14_000_000)),
            trigger_price: None,
            trailing_offset: None,
            order_type_label: Some("LIMIT".to_owned()),
            note: Some("tls-resting".to_owned()),
            client_order_id: Some("tls-lim-1".to_owned()),
        }),
    )
    .await
    .unwrap();
    active_tx += 1;
    assert!(matches!(placed, SyncResponse::OrderResult { verdict_allowed: true, .. }));

    // 2. Flood with > MAX_SESSIONS new sessions while keeping active session warm.
    for i in 1u64..=(MAX_SESSIONS as u64 + 12) {
        let f_cipher = SyncCipher::from_token(&token, i.to_be_bytes()).unwrap();
        let mut f_rx = ReplayGuard::new();
        let _ = send_tls(&client, &url, &f_cipher, 1, &mut f_rx, &SyncRequest::Ping)
            .await
            .unwrap();
        if i % 16 == 0 {
            let _ = send_tls(
                &client,
                &url,
                &active_cipher,
                active_tx,
                &mut active_rx,
                &SyncRequest::Ping,
            )
            .await
            .unwrap();
            active_tx += 1;
        }
    }

    // 3. Replaying active session's OLD counter 1 MUST still be rejected (proving LRU preserved its ReplayGuard!).
    let replay_err = send_tls(
        &client,
        &url,
        &active_cipher,
        1,
        &mut active_rx,
        &SyncRequest::Ping,
    )
    .await;
    assert_eq!(replay_err, Err(403));

    // 4. Modify resting order over TLS.
    let modded = send_tls(
        &client,
        &url,
        &active_cipher,
        active_tx,
        &mut active_rx,
        &SyncRequest::ModifyPaperOrder {
            order_id: "tls-lim-1".to_owned(),
            qty: Some(5),
            limit_price_paise: Some(141_000),
            trigger_price_paise: None,
        },
    )
    .await
    .unwrap();
    active_tx += 1;
    assert!(matches!(modded, SyncResponse::OrderResult { verdict_allowed: true, .. }));

    // 5. Cancel resting order over TLS.
    let cancelled = send_tls(
        &client,
        &url,
        &active_cipher,
        active_tx,
        &mut active_rx,
        &SyncRequest::CancelPaperOrder {
            order_id: "tls-lim-1".to_owned(),
        },
    )
    .await
    .unwrap();
    assert!(matches!(cancelled, SyncResponse::OrderResult { verdict_allowed: true, .. }));

    srv_handle.abort();
}

#[tokio::test]
async fn forged_session_flood_cannot_evict_authenticated_replay_guard() {
    let tmp = TempDir::new().unwrap();
    let (router, token) = make_rpc_app(&tmp);

    // 1. Authenticate one legitimate idle session at counter 1 (using lowest session_id [0; 8]).
    let leg_sid = [0u8; 8];
    let leg_cipher = SyncCipher::from_token(&token, leg_sid).unwrap();
    let ping_bytes = serde_json::to_vec(&SyncRequest::Ping).unwrap();
    let frame1 = leg_cipher.seal(DIR_C2S, 1, &ping_bytes).unwrap();
    let req1 = axum::http::Request::builder()
        .method("POST")
        .uri("/rpc/v1/sync")
        .header("host", "127.0.0.1:7700")
        .header("content-type", "application/octet-stream")
        .body(axum::body::Body::from(frame1.clone()))
        .unwrap();
    let resp1 = router.clone().oneshot(req1).await.unwrap();
    assert_eq!(resp1.status(), axum::http::StatusCode::OK);

    // 2. Blast 200 forged unauthenticated frames (> MAX_SESSIONS) with distinct spoofed session_ids.
    for i in 1u64..=200 {
        let fake_sid = i.to_be_bytes();
        let wrong_cipher = SyncCipher::from_token("wrong-attacker-token", fake_sid).unwrap();
        let forged = wrong_cipher.seal(DIR_C2S, 1, &ping_bytes).unwrap();
        let req = axum::http::Request::builder()
            .method("POST")
            .uri("/rpc/v1/sync")
            .header("host", "127.0.0.1:7700")
            .header("content-type", "application/octet-stream")
            .body(axum::body::Body::from(forged))
            .unwrap();
        let resp = router.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::FORBIDDEN);
    }

    // 3. Replaying counter 1 on the idle legitimate session MUST still be rejected (NOT evicted!).
    let replay_req = axum::http::Request::builder()
        .method("POST")
        .uri("/rpc/v1/sync")
        .header("host", "127.0.0.1:7700")
        .header("content-type", "application/octet-stream")
        .body(axum::body::Body::from(frame1))
        .unwrap();
    let replay_resp = router.clone().oneshot(replay_req).await.unwrap();
    assert_eq!(replay_resp.status(), axum::http::StatusCode::FORBIDDEN);

    // 4. Valid counter 2 MUST still succeed.
    let frame2 = leg_cipher.seal(DIR_C2S, 2, &ping_bytes).unwrap();
    let req2 = axum::http::Request::builder()
        .method("POST")
        .uri("/rpc/v1/sync")
        .header("host", "127.0.0.1:7700")
        .header("content-type", "application/octet-stream")
        .body(axum::body::Body::from(frame2))
        .unwrap();
    let resp2 = router.oneshot(req2).await.unwrap();
    assert_eq!(resp2.status(), axum::http::StatusCode::OK);
}

#[tokio::test]
async fn daemon_non_loopback_host_vs_console_loopback_and_https_origin() {
    assert!(is_localhost_origin("http://127.0.0.1:7700"));
    assert!(is_localhost_origin("https://127.0.0.1:7700"));
    assert!(is_localhost_origin("https://localhost:7700"));
    assert!(is_localhost_origin("https://[::1]:7700"));
    assert!(!is_localhost_origin("https://evil.test"));

    let tmp = TempDir::new().unwrap();
    let wal_path = tmp.path().join("host.wal");
    let (wal, _) = WalWriter::open_or_recover_with_policy(&wal_path, SyncPolicy::Never).unwrap();
    let kite = KiteAdapter::new("mock-kite", ExecutionMode::PaperOnly);
    let engine = EngineState::new(
        ExecutionMode::PaperOnly,
        kite,
        wal,
        Warehouse::new(tmp.path().join("wh")),
        "NIFTY".to_owned(),
    );
    let token = generate_session_token().unwrap();
    let (tx, _) = broadcast::channel(16);
    let app = AppState {
        engine: Arc::new(Mutex::new(engine)),
        token: token.clone(),
        events_tx: tx,
    };

    let daemon = build_daemon_router_for_bind(RpcState::new(app.clone(), "kite"), None, true);
    let console = build_router(app);

    let cipher = SyncCipher::from_token(&token, [7u8; 8]).unwrap();
    let ping = cipher
        .seal(DIR_C2S, 1, &serde_json::to_vec(&SyncRequest::Ping).unwrap())
        .unwrap();

    // Non-loopback daemon accepts valid VPS Host header.
    let ok_vps = axum::http::Request::builder()
        .method("POST")
        .uri("/rpc/v1/sync")
        .header("host", "vps.example.com:7700")
        .header("content-type", "application/octet-stream")
        .body(axum::body::Body::from(ping.clone()))
        .unwrap();
    assert_eq!(
        daemon.clone().oneshot(ok_vps).await.unwrap().status(),
        axum::http::StatusCode::OK
    );

    // Missing Host MUST be 403.
    let missing_host = axum::http::Request::builder()
        .method("POST")
        .uri("/rpc/v1/sync")
        .header("content-type", "application/octet-stream")
        .body(axum::body::Body::from(ping.clone()))
        .unwrap();
    assert_eq!(
        daemon.clone().oneshot(missing_host).await.unwrap().status(),
        axum::http::StatusCode::FORBIDDEN
    );

    // Cross-site Origin MUST be 403 even on non-loopback daemon.
    let bad_origin = axum::http::Request::builder()
        .method("POST")
        .uri("/rpc/v1/sync")
        .header("host", "vps.example.com:7700")
        .header("origin", "https://evil.test")
        .header("content-type", "application/octet-stream")
        .body(axum::body::Body::from(ping))
        .unwrap();
    assert_eq!(
        daemon.oneshot(bad_origin).await.unwrap().status(),
        axum::http::StatusCode::FORBIDDEN
    );

    // Local console MUST still reject non-loopback Host with 403.
    let console_bad_host = axum::http::Request::builder()
        .method("GET")
        .uri("/api/health")
        .header("host", "vps.example.com:7700")
        .header("authorization", format!("Bearer {token}"))
        .body(axum::body::Body::empty())
        .unwrap();
    assert_eq!(
        console.oneshot(console_bad_host).await.unwrap().status(),
        axum::http::StatusCode::FORBIDDEN
    );
}
