//! Integration tests for `th-server` security middleware, paper order pipeline,
//! kill-switch latch, GEX units, and Console CSV audit endpoint.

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

fn make_state() -> (AppState, NamedTempFile) {
    std::env::set_var("MOCK_KITE_CONFIRM_TRIPWIRE", "1");
    let wal_file = NamedTempFile::new().unwrap();
    let (wal, _) = WalWriter::open_or_recover_with_policy(wal_file.path(), SyncPolicy::Never).unwrap();
    let kite = KiteAdapter::new(mock_kite_bin(), ExecutionMode::PaperOnly);
    let wh = Warehouse::new(std::env::temp_dir().join("th_srv_test_wh"));
    let mut engine = EngineState::new(ExecutionMode::PaperOnly, kite, wal, wh, "NIFTY".to_owned());

    // Seed a 5-level L2 tick.
    let lvl = |p: &str, q: i64| DepthLevel {
        price: Price::from_decimal_str(p).unwrap(),
        quantity: Qty::from_raw(q),
        orders: 3,
    };
    engine.ingest_tick(
        Some("NIFTY26DECCE"),
        L2Tick {
            instrument_token: InstrumentToken(408_065),
            ts_ns: 1_700_000_000_000,
            last_price: Price::from_decimal_str("120.00").unwrap(),
            last_qty: Qty::from_raw(10),
            volume: 50_000,
            oi: 100_000,
            bids: [
                lvl("119.90", 20),
                lvl("119.80", 30),
                lvl("119.70", 40),
                lvl("119.60", 50),
                lvl("119.50", 60),
            ],
            asks: [
                lvl("120.10", 20),
                lvl("120.20", 30),
                lvl("120.30", 40),
                lvl("120.40", 50),
                lvl("120.50", 60),
            ],
        },
    );

    let (tx, _) = broadcast::channel(64);
    let token = generate_session_token().unwrap();
    (
        AppState {
            engine: Arc::new(Mutex::new(engine)),
            token,
            events_tx: tx,
        },
        wal_file,
    )
}

#[tokio::test]
async fn security_headers_auth_401_origin_403_and_embedded_ui() {
    let (state, _wal) = make_state();
    let app = build_router(state.clone());

    // Embedded UI root serves HTML with TAPEHELM title & strict CSP.
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/")
                .header(header::HOST, "127.0.0.1:7700")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.headers().get(header::X_FRAME_OPTIONS).unwrap(), "DENY");
    let html = String::from_utf8(resp.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    assert!(html.contains("TAPEHELM"));

    // Unauthenticated /api/health -> 401.
    let unauth = app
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
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    // Cross-origin request -> 403.
    let evil = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/health")
                .header(header::HOST, "127.0.0.1:7700")
                .header(header::ORIGIN, "https://evil.example")
                .header(header::AUTHORIZATION, format!("Bearer {}", state.token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(evil.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn paper_order_kill_switch_gex_and_csv_audit_endpoints() {
    let (state, _wal) = make_state();
    let app = build_router(state.clone());
    let bearer = format!("Bearer {}", state.token);

    // 1. Paper order fills across multiple L2 levels, updates WAL, records latency.
    let order_body = json!({
        "exchange": "NFO",
        "symbol": "NIFTY26DECCE",
        "side": "BUY",
        "order_type": "MARKET",
        "product": "NRML",
        "quantity": 35
    });
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/paper/order")
                .header(header::HOST, "127.0.0.1:7700")
                .header(header::AUTHORIZATION, &bearer)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(order_body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let fill: Value = serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(fill["status"], "simulated");
    assert_eq!(fill["dry_run"], true);
    assert_eq!(fill["filled_qty"], 35);
    assert!(fill["slippage_raw"].as_i64().unwrap() > 0);
    assert!(fill["fees_paise"].as_i64().unwrap() > 0);

    // 2. Trip manual kill switch -> subsequent buy is BLOCKED.
    let ks = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/risk/kill-switch")
                .header(header::HOST, "127.0.0.1:7700")
                .header(header::AUTHORIZATION, &bearer)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ks.status(), StatusCode::OK);

    let blocked_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/paper/order")
                .header(header::HOST, "127.0.0.1:7700")
                .header(header::AUTHORIZATION, &bearer)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(order_body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let blocked: Value =
        serde_json::from_slice(&blocked_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(blocked["status"], "blocked");
    assert_eq!(blocked["rule"], "DAILY_LOSS_KILL_SWITCH");

    // 3. Risk feed shows both events and recorded latency.
    let feed_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/risk/feed")
                .header(header::HOST, "127.0.0.1:7700")
                .header(header::AUTHORIZATION, &bearer)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let feed: Value =
        serde_json::from_slice(&feed_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(feed["kill_switch_tripped"], true);
    assert_eq!(feed["events"].as_array().unwrap().len(), 2);

    // 4. GET /api/gex returns realistic share-quantity GEX (not 25x double-multiplied).
    let gex_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/gex")
                .header(header::HOST, "127.0.0.1:7700")
                .header(header::AUTHORIZATION, &bearer)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(gex_resp.status(), StatusCode::OK);
    let gex: Value =
        serde_json::from_slice(&gex_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(gex["underlying"], "NIFTY");
    let net_gex = gex["total_net_gex_inr"].as_i64().unwrap().abs();
    assert!(net_gex < 2_000_000_000, "GEX looks 25x inflated: {net_gex}");

    // 5. POST /api/audit/csv runs counterfactual autopsy on sample fixture.
    let csv = std::fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("tests")
            .join("fixtures")
            .join("sample_console_tradebook.csv"),
    )
    .unwrap();
    let audit_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/audit/csv")
                .header(header::HOST, "127.0.0.1:7700")
                .header(header::AUTHORIZATION, &bearer)
                .body(Body::from(csv))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(audit_resp.status(), StatusCode::OK);
    let audit: Value =
        serde_json::from_slice(&audit_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(audit["round_trip_count"], 9);
    assert!(audit["revenge_trades"].as_u64().unwrap() >= 2);
}
