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
    assert!(html.to_ascii_uppercase().contains("TAPEHELM"));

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

#[tokio::test]
async fn token_to_symbol_mapping_and_paper_only_kill_switch_reset_persists_in_wal() {
    std::env::set_var("MOCK_KITE_CONFIRM_TRIPWIRE", "1");
    let wal_file = NamedTempFile::new().unwrap();
    let wal_path = wal_file.path().to_path_buf();

    let (wal, _) = WalWriter::open_or_recover_with_policy(&wal_path, SyncPolicy::AlwaysFsync).unwrap();
    let kite = KiteAdapter::new(mock_kite_bin(), ExecutionMode::PaperOnly);
    let (resolved_map, initial_quotes) =
        kite.resolve_symbols_via_quote(&["NSE:INFY".to_owned()]);
    assert_eq!(
        resolved_map.get(&408_065),
        Some(&("NSE".to_owned(), "INFY".to_owned()))
    );

    let wh = Warehouse::new(std::env::temp_dir().join("th_srv_reset_wh"));
    let mut engine = EngineState::new(
        ExecutionMode::PaperOnly,
        kite.clone(),
        wal,
        wh.clone(),
        "NIFTY".to_owned(),
    );
    for (&tok, (exch, sym)) in &resolved_map {
        engine.register_token_symbol(InstrumentToken(tok), exch, sym);
    }
    for (display, tick) in initial_quotes {
        engine.ingest_tick(Some(&display), tick);
    }
    // Simulate a raw live stream tick carrying only numeric instrument_token = 408065 (no symbol string).
    let raw_tick = engine
        .matcher
        .latest_tick(InstrumentToken(408_065))
        .copied()
        .unwrap();
    engine.ingest_tick(None, raw_tick);

    let token = generate_session_token().unwrap();
    let bearer = format!("Bearer {token}");
    let (tx, _) = broadcast::channel(32);
    let app_state = AppState {
        engine: Arc::new(Mutex::new(engine)),
        token: token.clone(),
        events_tx: tx,
    };
    let app = build_router(app_state);

    // 1. Verify /api/paper exposes 408065 -> NSE:INFY mapping.
    let paper_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/paper")
                .header(header::HOST, "127.0.0.1:7700")
                .header(header::AUTHORIZATION, &bearer)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(paper_resp.status(), StatusCode::OK);
    let paper_json: Value = serde_json::from_slice(
        &paper_resp.into_body().collect().await.unwrap().to_bytes(),
    )
    .unwrap();
    assert_eq!(paper_json["token_to_symbol"]["408065"]["exchange"], "NSE");
    assert_eq!(paper_json["token_to_symbol"]["408065"]["symbol"], "INFY");
    assert_eq!(
        paper_json["token_to_symbol"]["408065"]["display"],
        "NSE:INFY"
    );

    // 2. Trip kill switch -> verify latched, then disarm via POST /api/risk/kill-switch/reset.
    let trip_resp = app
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
    assert_eq!(trip_resp.status(), StatusCode::OK);

    let reset_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/risk/kill-switch/reset")
                .header(header::HOST, "127.0.0.1:7700")
                .header(header::AUTHORIZATION, &bearer)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(reset_resp.status(), StatusCode::OK);
    let reset_json: Value = serde_json::from_slice(
        &reset_resp.into_body().collect().await.unwrap().to_bytes(),
    )
    .unwrap();
    assert_eq!(reset_json["kill_switch_tripped"], false);
    assert_eq!(reset_json["marker"], "KILL_SWITCH:RESET_PAPER");

    // 3. Verify WAL contains auditable KILL_SWITCH:RESET_PAPER marker and restart stays disarmed.
    drop(app);
    let replay = th_wal::replay_from_path(&wal_path).unwrap();
    let has_reset_marker = replay.records.iter().any(|r| {
        matches!(
            &r.event,
            th_core::Event::SessionMarker { note } if note == "KILL_SWITCH:RESET_PAPER"
        )
    });
    assert!(has_reset_marker, "missing KILL_SWITCH:RESET_PAPER in WAL");

    let (reopened_wal, _) =
        WalWriter::open_or_recover_with_policy(&wal_path, SyncPolicy::AlwaysFsync).unwrap();
    let reopened_engine = EngineState::new(
        ExecutionMode::PaperOnly,
        kite.clone(),
        reopened_wal,
        wh.clone(),
        "NIFTY".to_owned(),
    );
    assert!(
        !reopened_engine.risk.is_kill_switch_tripped(),
        "restarted engine should remain disarmed after KILL_SWITCH:RESET_PAPER"
    );

    // 4. Non-paper (ReadOnly) engine MUST reject POST /api/risk/kill-switch/reset with 403 Forbidden.
    let ro_wal_file = NamedTempFile::new().unwrap();
    let (ro_wal, _) =
        WalWriter::open_or_recover_with_policy(ro_wal_file.path(), SyncPolicy::Never).unwrap();
    let mut ro_engine = EngineState::new(
        ExecutionMode::ReadOnly,
        KiteAdapter::new(mock_kite_bin(), ExecutionMode::ReadOnly),
        ro_wal,
        wh,
        "NIFTY".to_owned(),
    );
    let _ = ro_engine.trip_manual_kill_switch();
    let (ro_tx, _) = broadcast::channel(16);
    let ro_app = build_router(AppState {
        engine: Arc::new(Mutex::new(ro_engine)),
        token: token.clone(),
        events_tx: ro_tx,
    });
    let ro_reset = ro_app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/risk/kill-switch/reset")
                .header(header::HOST, "127.0.0.1:7700")
                .header(header::AUTHORIZATION, &bearer)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ro_reset.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn risk_agent_event_endpoint_tracks_sources_and_rejects_bad_input() {
    let (state, _wal) = make_state();
    let bearer = format!("Bearer {}", state.token);
    let app = build_router(state);

    // Unauthenticated call -> 401
    let unauth = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/risk/agent-event")
                .header(header::HOST, "127.0.0.1:7700")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "source": "HOOK_GUARD", "verdict": "BLOCKED" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    // Invalid source -> 400
    let bad = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/risk/agent-event")
                .header(header::HOST, "127.0.0.1:7700")
                .header(header::AUTHORIZATION, &bearer)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "source": "UNKNOWN_BOT", "verdict": "BLOCKED" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);

    // Valid HOOK_GUARD event -> 200 and visible in /api/risk/feed
    let ok_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/risk/agent-event")
                .header(header::HOST, "127.0.0.1:7700")
                .header(header::AUTHORIZATION, &bearer)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "source": "HOOK_GUARD",
                        "verdict": "BLOCKED",
                        "symbol": "KITE-CLI",
                        "rule": "LIVE_CONFIRM_BLOCKED",
                        "reason": "blocked direct kite --confirm",
                        "latency_ns": 1200
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok_resp.status(), StatusCode::OK);

    let feed_resp = app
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
    let ev = &feed["events"][0];
    assert_eq!(ev["source"], "HOOK_GUARD");
    assert_eq!(ev["verdict"], "BLOCKED");
    assert_eq!(ev["rule"], "LIVE_CONFIRM_BLOCKED");
}

#[tokio::test]
async fn market_search_and_subscribe_enforce_auth_validation_and_seed_tick() {
    let (state, _wal) = make_state();
    let bearer = format!("Bearer {}", state.token);
    let app = build_router(state);

    // Unauthenticated search -> 401
    let unauth = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/market/search?q=RELIANCE")
                .header(header::HOST, "127.0.0.1:7700")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    // Injection query -> 400
    let bad = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/market/search?q=--confirm")
                .header(header::HOST, "127.0.0.1:7700")
                .header(header::AUTHORIZATION, &bearer)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);

    // Valid search -> 200 with NSE:RELIANCE
    let ok = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/market/search?q=REL")
                .header(header::HOST, "127.0.0.1:7700")
                .header(header::AUTHORIZATION, &bearer)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok.status(), StatusCode::OK);
    let sj: Value =
        serde_json::from_slice(&ok.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert!(sj["results"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["display"] == "NSE:RELIANCE"));

    // Subscribe NSE:TCS -> seeds book & exposes token mapping
    let sub = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/market/subscribe")
                .header(header::HOST, "127.0.0.1:7700")
                .header(header::AUTHORIZATION, &bearer)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "symbol": "NSE:TCS" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sub.status(), StatusCode::OK);
    let sub_j: Value =
        serde_json::from_slice(&sub.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(sub_j["display"], "NSE:TCS");
}

#[tokio::test]
async fn kill_switch_latch_reason_and_timestamp_persist_and_clear_on_reset() {
    let wal_file = NamedTempFile::new().unwrap();
    let wal_path = wal_file.path().to_path_buf();
    let wh = Warehouse::new(std::env::temp_dir().join("th_srv_latch_meta_wh"));
    let kite = KiteAdapter::new(mock_kite_bin(), ExecutionMode::PaperOnly);
    let token = generate_session_token().unwrap();
    let bearer = format!("Bearer {token}");

    {
        let (wal, _) =
            WalWriter::open_or_recover_with_policy(&wal_path, SyncPolicy::AlwaysFsync).unwrap();
        let engine = EngineState::new(
            ExecutionMode::PaperOnly,
            kite.clone(),
            wal,
            wh.clone(),
            "NIFTY".to_owned(),
        );
        let (tx, _) = broadcast::channel(16);
        let app = build_router(AppState {
            engine: Arc::new(Mutex::new(engine)),
            token: token.clone(),
            events_tx: tx,
        });

        let trip = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/risk/kill-switch")
                    .header(header::HOST, "127.0.0.1:7700")
                    .header(header::AUTHORIZATION, &bearer)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({ "reason": "Manual panic button" }).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(trip.status(), StatusCode::OK);
        let tj: Value =
            serde_json::from_slice(&trip.into_body().collect().await.unwrap().to_bytes()).unwrap();
        assert_eq!(tj["kill_switch_tripped"], true);
        assert_eq!(tj["kill_switch_reason"], "Manual panic button");
        assert!(tj["kill_switch_latched_at_ms"].as_i64().unwrap() > 0);

        for endpoint in ["/api/risk", "/api/risk/feed", "/api/paper"] {
            let r = app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri(endpoint)
                        .header(header::HOST, "127.0.0.1:7700")
                        .header(header::AUTHORIZATION, &bearer)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(r.status(), StatusCode::OK);
            let j: Value =
                serde_json::from_slice(&r.into_body().collect().await.unwrap().to_bytes()).unwrap();
            assert_eq!(j["kill_switch_tripped"], true, "endpoint {endpoint}");
            assert_eq!(
                j["kill_switch_reason"], "Manual panic button",
                "endpoint {endpoint}"
            );
            assert!(
                j["kill_switch_latched_at_ms"].as_i64().unwrap() > 0,
                "endpoint {endpoint}"
            );
        }
    }

    // Reopen WAL from disk -> reason and timestamp MUST persist!
    let (wal2, _) =
        WalWriter::open_or_recover_with_policy(&wal_path, SyncPolicy::AlwaysFsync).unwrap();
    let mut eng2 = EngineState::new(
        ExecutionMode::PaperOnly,
        kite.clone(),
        wal2,
        wh.clone(),
        "NIFTY".to_owned(),
    );
    assert!(eng2.risk.is_kill_switch_tripped());
    assert_eq!(
        eng2.kill_switch_reason.as_deref(),
        Some("Manual panic button")
    );
    assert!(eng2.kill_switch_latched_at_ms.unwrap() > 0);

    // Reset in paper mode -> clears reason & timestamp, stays cleared on restart.
    eng2.reset_paper_kill_switch().unwrap();
    assert!(!eng2.risk.is_kill_switch_tripped());
    assert_eq!(eng2.kill_switch_reason, None);
    assert_eq!(eng2.kill_switch_latched_at_ms, None);
    drop(eng2);

    let (wal3, _) =
        WalWriter::open_or_recover_with_policy(&wal_path, SyncPolicy::AlwaysFsync).unwrap();
    let eng3 = EngineState::new(
        ExecutionMode::PaperOnly,
        kite.clone(),
        wal3,
        wh.clone(),
        "NIFTY".to_owned(),
    );
    assert!(!eng3.risk.is_kill_switch_tripped());
    assert_eq!(eng3.kill_switch_reason, None);
    assert_eq!(eng3.kill_switch_latched_at_ms, None);

    // Legacy `"KILL_SWITCH:LATCHED"` frame replays cleanly with fallback reason & null timestamp.
    let legacy_file = NamedTempFile::new().unwrap();
    {
        let (mut lwal, _) =
            WalWriter::open_or_recover_with_policy(legacy_file.path(), SyncPolicy::AlwaysFsync)
                .unwrap();
        lwal.append_at(
            1_700_000_000_000_000_000,
            &th_core::Event::SessionMarker {
                note: "KILL_SWITCH:LATCHED".to_owned(),
            },
        )
        .unwrap();
        lwal.flush_and_sync().unwrap();
    }
    let (lwal2, _) =
        WalWriter::open_or_recover_with_policy(legacy_file.path(), SyncPolicy::AlwaysFsync)
            .unwrap();
    let leng = EngineState::new(ExecutionMode::PaperOnly, kite, lwal2, wh, "NIFTY".to_owned());
    assert!(leng.risk.is_kill_switch_tripped());
    assert_eq!(
        leng.kill_switch_reason.as_deref(),
        Some("Persisted WAL latch")
    );
    assert_eq!(leng.kill_switch_latched_at_ms, None);
}
