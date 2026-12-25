//! Adversarial red-team security matrix for `th-server` and `/api/v1` OpenAlgo shim.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};
use tempfile::NamedTempFile;
use th_core::{DepthLevel, ExecutionMode, InstrumentToken, L2Tick, Price, Qty};
use th_kite::KiteAdapter;
use th_server::{build_router, generate_session_token, AppState, EngineState};
use th_store::Warehouse;
use th_wal::{SyncPolicy, WalWriter};
use tokio::sync::broadcast;
use tower::ServiceExt;

fn mock_kite_bin() -> PathBuf {
    let name = if cfg!(windows) {
        "mock-kite.exe"
    } else {
        "mock-kite"
    };
    let exe = std::env::current_exe().unwrap();
    for dir in exe.ancestors() {
        let c = dir.join(name);
        if c.is_file() {
            return c;
        }
    }
    let profile = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    let target_dir = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("..")
                .join("..")
                .join("target")
        });
    let candidate = target_dir.join(profile).join(name);
    if !candidate.is_file() {
        let mut cmd = Command::new(env!("CARGO"));
        cmd.args(["build", "-p", "th-mock-kite", "--bin", "mock-kite", "--quiet"]);
        if !cfg!(debug_assertions) {
            cmd.arg("--release");
        }
        let status = cmd.status().unwrap();
        assert!(status.success(), "failed to build mock-kite");
    }
    candidate
}

fn make_app() -> (axum::Router, String, NamedTempFile) {
    std::env::set_var("MOCK_KITE_CONFIRM_TRIPWIRE", "1");
    let wal_file = NamedTempFile::new().unwrap();
    let (wal, _) = WalWriter::open_or_recover_with_policy(wal_file.path(), SyncPolicy::Never).unwrap();
    let kite = KiteAdapter::new(mock_kite_bin(), ExecutionMode::PaperOnly);
    let wh = Warehouse::new(std::env::temp_dir().join("th_red_team_wh"));
    let mut engine = EngineState::new(ExecutionMode::PaperOnly, kite, wal, wh, "NIFTY".to_owned());
    let lvl = |p: &str| DepthLevel {
        price: Price::from_decimal_str(p).unwrap(),
        quantity: Qty::from_raw(50),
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
            bids: [lvl("1519.90"); 5],
            asks: [lvl("1520.10"); 5],
        },
    );
    let token = generate_session_token().unwrap();
    let (tx, _) = broadcast::channel(32);
    let state = AppState {
        engine: Arc::new(Mutex::new(engine)),
        token: token.clone(),
        events_tx: tx,
    };
    (build_router(state), token, wal_file)
}

#[tokio::test]
async fn auth_origin_host_ws_and_body_limit_matrix() {
    let (app, token, _wal) = make_app();
    let prefix = &token[..token.len() / 2];

    // 1. Missing bearer -> 401.
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/health")
                .header(header::HOST, "127.0.0.1:7700")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

    // 2. Wrong token -> 401.
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/health")
                .header(header::HOST, "127.0.0.1:7700")
                .header(header::AUTHORIZATION, "Bearer deadbeef")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

    // 3. Truncated prefix token -> 401.
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/health")
                .header(header::HOST, "127.0.0.1:7700")
                .header(header::AUTHORIZATION, format!("Bearer {prefix}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

    // 4. External Origin -> 403.
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/health")
                .header(header::HOST, "127.0.0.1:7700")
                .header(header::ORIGIN, "https://attacker.test")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);

    // 5. Spoofed Host header (DNS rebinding) -> 403.
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/health")
                .header(header::HOST, "evil.local:7700")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);

    // 6. Unauthenticated /ws/stream -> 401.
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/ws/stream")
                .header(header::HOST, "127.0.0.1:7700")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

    // 7. Oversized CSV upload (> 10 MB) -> 413 Payload Too Large.
    let huge = vec![b'a'; 10 * 1024 * 1024 + 128];
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/audit/csv")
                .header(header::HOST, "127.0.0.1:7700")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::from(huge))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::PAYLOAD_TOO_LARGE);

    // 8. Malformed JSON on /api/paper/order -> 400 Bad Request.
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/paper/order")
                .header(header::HOST, "127.0.0.1:7700")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from("{not-json"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(
        matches!(r.status(), StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY),
        "unexpected status {}",
        r.status()
    );
}

#[tokio::test]
async fn flag_and_command_injection_payloads_rejected_zero_exit_99() {
    let (app, token, _wal) = make_app();
    let bearer = format!("Bearer {token}");

    for evil_sym in [
        "INFY --confirm",
        "--confirm",
        "--dry-run=false",
        "INFY; rm -rf /",
        "request post",
        "INFY\n--confirm",
    ] {
        let body = json!({
            "exchange": "NSE",
            "symbol": evil_sym,
            "side": "BUY",
            "order_type": "MARKET",
            "product": "MIS",
            "quantity": 1
        });
        let r = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/paper/order")
                    .header(header::HOST, "127.0.0.1:7700")
                    .header(header::AUTHORIZATION, &bearer)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::BAD_REQUEST, "evil_sym={evil_sym:?}");
        let bytes = r.into_body().collect().await.unwrap().to_bytes();
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.contains("invalid"), "unexpected body for {evil_sym:?}: {text}");
    }

    // Also verify valid JSON parse succeeds for /api/health.
    let ok = app
        .oneshot(
            Request::builder()
                .uri("/api/health")
                .header(header::HOST, "127.0.0.1:7700")
                .header(header::AUTHORIZATION, &bearer)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok.status(), StatusCode::OK);
    let v: Value =
        serde_json::from_slice(&ok.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(v["mode"], "PAPER_ONLY");
}

#[tokio::test]
async fn missing_or_non_utf8_host_rejected_on_console_and_daemon() {
    let (app, token, wal_file) = make_app();
    let bearer = format!("Bearer {token}");

    // Missing Host header -> 403 on console router.
    let no_host = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/health")
                .header(header::AUTHORIZATION, &bearer)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(no_host.status(), StatusCode::FORBIDDEN);

    // Non-UTF-8 Host header -> 403 on console router.
    let bad_utf8 = axum::http::HeaderValue::from_bytes(b"127.0.0.1:\xff").unwrap();
    let bad_host = app
        .oneshot(
            Request::builder()
                .uri("/api/health")
                .header(header::HOST, bad_utf8.clone())
                .header(header::AUTHORIZATION, &bearer)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_host.status(), StatusCode::FORBIDDEN);

    // Daemon router enforces the same Host/Origin middleware.
    let (wal, _) = WalWriter::open_or_recover_with_policy(wal_file.path(), SyncPolicy::Never).unwrap();
    let kite = KiteAdapter::new(mock_kite_bin(), ExecutionMode::PaperOnly);
    let wh = Warehouse::new(std::env::temp_dir().join("th_red_team_wh"));
    let engine = EngineState::new(ExecutionMode::PaperOnly, kite, wal, wh, "NIFTY".to_owned());
    let (tx, _) = broadcast::channel(8);
    let state = AppState {
        engine: Arc::new(Mutex::new(engine)),
        token,
        events_tx: tx,
    };
    let daemon = th_server::build_daemon_router(th_server::RpcState::new(state, "kite"), None);

    let d_no_host = daemon
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/rpc/v1/sync")
                .body(Body::from(vec![0u8; 32]))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(d_no_host.status(), StatusCode::FORBIDDEN);

    let d_evil_origin = daemon
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/rpc/v1/sync")
                .header(header::HOST, "127.0.0.1:7700")
                .header(header::ORIGIN, "https://attacker.test")
                .body(Body::from(vec![0u8; 32]))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(d_evil_origin.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn kill_switch_persists_in_wal_and_relatches_on_restart() {
    let wal_file = NamedTempFile::new().unwrap();
    let wh = Warehouse::new(std::env::temp_dir().join("th_red_team_ks_wh"));

    // First process trips kill switch via HTTP API.
    {
        let (wal, _) =
            WalWriter::open_or_recover_with_policy(wal_file.path(), SyncPolicy::Never).unwrap();
        let kite = KiteAdapter::new(mock_kite_bin(), ExecutionMode::PaperOnly);
        let mut engine =
            EngineState::new(ExecutionMode::PaperOnly, kite, wal, wh.clone(), "NIFTY".to_owned());
        let lvl = |p: &str| DepthLevel {
            price: Price::from_decimal_str(p).unwrap(),
            quantity: Qty::from_raw(50),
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
                bids: [lvl("1519.90"); 5],
                asks: [lvl("1520.10"); 5],
            },
        );
        let token = generate_session_token().unwrap();
        let (tx, _) = broadcast::channel(8);
        let state = AppState {
            engine: Arc::new(Mutex::new(engine)),
            token: token.clone(),
            events_tx: tx,
        };
        let app = build_router(state);
        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/risk/kill-switch")
                    .header(header::HOST, "127.0.0.1:7700")
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }

    // Simulated restart: reopen same WAL path and verify latch is restored!
    let (wal2, _) =
        WalWriter::open_or_recover_with_policy(wal_file.path(), SyncPolicy::Never).unwrap();
    let kite2 = KiteAdapter::new(mock_kite_bin(), ExecutionMode::PaperOnly);
    let mut engine2 = EngineState::new(ExecutionMode::PaperOnly, kite2, wal2, wh, "NIFTY".to_owned());
    assert!(
        engine2.risk.is_kill_switch_tripped(),
        "manual kill switch must re-latch from WAL on restart"
    );
    let lvl = |p: &str| DepthLevel {
        price: Price::from_decimal_str(p).unwrap(),
        quantity: Qty::from_raw(50),
        orders: 2,
    };
    engine2.ingest_tick(
        Some("INFY"),
        L2Tick {
            instrument_token: InstrumentToken(408_065),
            ts_ns: 1_700_000_000_001,
            last_price: Price::from_decimal_str("1520.00").unwrap(),
            last_qty: Qty::from_raw(10),
            volume: 100_001,
            oi: 0,
            bids: [lvl("1519.90"); 5],
            asks: [lvl("1520.10"); 5],
        },
    );
    let res = engine2
        .submit_paper_order(th_server::PaperOrderParams {
            symbol: "INFY".to_owned(),
            exchange: "NSE".to_owned(),
            side: th_core::Side::Buy,
            order_type: th_core::OrderType::Market,
            product: th_core::Product::Mis,
            qty: Qty::from_raw(1),
            limit_price: None,
            client_order_id: Some("after-restart-1".to_owned()),
        })
        .unwrap();
    assert_eq!(res["status"], "blocked");
    assert_eq!(res["rule"], "DAILY_LOSS_KILL_SWITCH");
}

#[tokio::test]
async fn api_gex_demo_replay_falls_back_to_synthetic_while_live_returns_502() {
    let make_offline = |demo_replay: bool| {
        let wal_file = NamedTempFile::new().unwrap();
        let (wal, _) =
            WalWriter::open_or_recover_with_policy(wal_file.path(), SyncPolicy::Never).unwrap();
        let kite = KiteAdapter::new(
            PathBuf::from("nonexistent_tapehelm_kite_binary_xyz"),
            ExecutionMode::PaperOnly,
        );
        let wh = Warehouse::new(std::env::temp_dir().join("th_demo_gex_wh"));
        let mut engine =
            EngineState::new(ExecutionMode::PaperOnly, kite, wal, wh, "NIFTY".to_owned());
        engine.demo_replay = demo_replay;
        let token = generate_session_token().unwrap();
        let (tx, _) = broadcast::channel(8);
        let state = AppState {
            engine: Arc::new(Mutex::new(engine)),
            token: token.clone(),
            events_tx: tx,
        };
        (build_router(state), token, wal_file)
    };

    // 1. Live mode (demo_replay = false) must still fail closed with 502 Bad Gateway.
    let (live_app, live_tok, _wal1) = make_offline(false);
    let r_live = live_app
        .oneshot(
            Request::builder()
                .uri("/api/gex")
                .header(header::HOST, "127.0.0.1:7700")
                .header(header::AUTHORIZATION, format!("Bearer {live_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_live.status(), StatusCode::BAD_GATEWAY);

    // 2. Demo replay mode (demo_replay = true) serves deterministic synthetic 11-strike GEX.
    let (demo_app, demo_tok, _wal2) = make_offline(true);
    let r_demo = demo_app
        .oneshot(
            Request::builder()
                .uri("/api/gex")
                .header(header::HOST, "127.0.0.1:7700")
                .header(header::AUTHORIZATION, format!("Bearer {demo_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_demo.status(), StatusCode::OK);
    let bytes = r_demo.into_body().collect().await.unwrap().to_bytes();
    let v: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(v["is_synthetic"], true);
    assert_eq!(v["underlying"], "NIFTY");
    assert_eq!(v["lot_size"], 65);
    let rows = v["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 11);
    assert!(v["gamma_flip_price"].is_number(), "expected gamma_flip_price");
    assert!(v["top_call_wall"].is_array(), "expected top_call_wall");
    assert!(v["top_put_wall"].is_array(), "expected top_put_wall");
    let has_neg = rows.iter().any(|r| r["net_gex_inr"].as_i64().unwrap_or(0) < 0);
    let has_pos = rows.iter().any(|r| r["net_gex_inr"].as_i64().unwrap_or(0) > 0);
    assert!(has_neg && has_pos, "expected diverging negative and positive GEX bars");
}
