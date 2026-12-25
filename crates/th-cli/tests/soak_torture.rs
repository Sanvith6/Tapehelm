//! Institutional torture & soak test suite for Tapehelm v0.1.0 GA sign-off.
//!
//! Run explicitly with:
//! `cargo test --release -p th-cli --test soak_torture -- --ignored --nocapture`

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use futures_util::StreamExt;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tempfile::TempDir;
use th_compat::build_openalgo_router;
use th_core::{
    DepthLevel, ExecutionMode, InstrumentToken, L2Tick, OrderType, Price, Product, Qty, Side,
};
use th_kite::KiteAdapter;
use th_server::{
    bind_localhost, build_router_with_compat, generate_session_token, AppState, EngineState,
};
use th_store::Warehouse;
use th_sync::{
    PaperOrderDto, ReplayGuard, SyncCipher, SyncRequest, SyncResponse, DIR_C2S, DIR_S2C,
};
use th_wal::{hash_to_hex, replay_from_path, SyncPolicy, WalWriter};
use tokio::sync::broadcast;
use tokio_tungstenite::connect_async;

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

fn tapehelm_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_tapehelm"))
}

fn make_tick(seq: u64) -> L2Tick {
    let mid = 1_500_000_i64 + ((seq % 200) as i64 - 100) * 100;
    let lvl = |p: i64| DepthLevel {
        price: Price::from_raw(p.max(10_000)),
        quantity: Qty::from_raw(500),
        orders: 4,
    };
    L2Tick {
        instrument_token: InstrumentToken(408_065),
        ts_ns: 1_700_000_000_000_000_000 + seq * 10_000_000,
        last_price: Price::from_raw(mid),
        last_qty: Qty::from_raw(10),
        volume: 100_000 + seq,
        oi: 50_000,
        bids: [lvl(mid - 500); 5],
        asks: [lvl(mid + 500); 5],
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "sustained 15s soak torture test"]
async fn concurrent_http_openalgo_ws_and_hostile_soak() {
    std::env::set_var("MOCK_KITE_CONFIRM_TRIPWIRE", "1");
    let tmp = TempDir::new().unwrap();
    let wal_path = tmp.path().join("soak.wal");
    let wh_dir = tmp.path().join("wh");
    let (wal, _) = WalWriter::open_or_recover_with_policy(&wal_path, SyncPolicy::Never).unwrap();
    let kite = KiteAdapter::new(mock_kite_bin(), ExecutionMode::PaperOnly);
    let mut engine = EngineState::new(
        ExecutionMode::PaperOnly,
        kite,
        wal,
        Warehouse::new(&wh_dir),
        "NIFTY".to_owned(),
    );
    // High rate caps for sustained load while keeping kill-switch + idempotency active.
    engine.risk = th_risk::RiskKernel::new(th_risk::RiskConfig {
        mode: ExecutionMode::PaperOnly,
        max_orders_per_sec: 50_000,
        max_orders_per_min: 1_000_000,
        max_orders_per_day: 5_000_000,
        max_order_value_paise: 500_000_000,
        max_symbol_exposure_paise: 5_000_000_000,
        consecutive_loss_limit: 100_000,
        ..Default::default()
    });
    engine.ingest_tick(Some("NIFTY26DECCE"), make_tick(0));

    let token = generate_session_token().unwrap();
    let oa_key = "soak-oa-secret".to_owned();
    let (events_tx, _) = broadcast::channel(4_096);
    let shared_engine = Arc::new(Mutex::new(engine));
    let app_state = AppState {
        engine: Arc::clone(&shared_engine),
        token: token.clone(),
        events_tx: events_tx.clone(),
    };
    let compat = build_openalgo_router(app_state.clone(), oa_key.clone());
    let router = build_router_with_compat(app_state, Some(compat));

    let listener = bind_localhost(0).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let base = format!("http://127.0.0.1:{port}");
    let ws_url = format!("ws://127.0.0.1:{port}/ws/stream?token={token}");

    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let srv_handle = tokio::spawn(async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(async {
                let _ = shutdown_rx.await;
            })
            .await
            .unwrap();
    });

    // Accelerated tick pump (100 ticks/sec).
    let stop = Arc::new(AtomicBool::new(false));
    let stop_tick = Arc::clone(&stop);
    let eng_tick = Arc::clone(&shared_engine);
    let tx_tick = events_tx.clone();
    let tick_task = tokio::spawn(async move {
        let mut seq: u64 = 1;
        let mut iv = tokio::time::interval(Duration::from_millis(10));
        while !stop_tick.load(Ordering::Relaxed) {
            iv.tick().await;
            let tick = make_tick(seq);
            seq = seq.saturating_add(1);
            if let Ok(mut g) = eng_tick.lock() {
                g.ingest_tick(Some("NIFTY26DECCE"), tick);
            }
            let _ = tx_tick.send(json!({ "type": "Tick", "seq": seq }).to_string());
        }
    });

    // 4 simultaneous authenticated WebSocket subscribers.
    let ws_frames = Arc::new(AtomicU64::new(0));
    let mut ws_tasks = Vec::new();
    for _ in 0..4 {
        let url = ws_url.clone();
        let stop_ws = Arc::clone(&stop);
        let cnt = Arc::clone(&ws_frames);
        ws_tasks.push(tokio::spawn(async move {
            let (mut stream, _) = connect_async(&url).await.unwrap();
            while !stop_ws.load(Ordering::Relaxed) {
                match tokio::time::timeout(Duration::from_millis(200), stream.next()).await {
                    Ok(Some(Ok(_))) => {
                        cnt.fetch_add(1, Ordering::Relaxed);
                    }
                    Ok(Some(Err(_))) | Ok(None) => break,
                    Err(_) => {}
                }
            }
        }));
    }

    let sample_csv = std::fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("tests")
            .join("fixtures")
            .join("sample_console_tradebook.csv"),
    )
    .unwrap();

    let total_reqs = Arc::new(AtomicU64::new(0));
    let server_5xx = Arc::new(AtomicU64::new(0));
    let post_ks_allowed = Arc::new(AtomicU64::new(0));
    let ks_active = Arc::new(AtomicBool::new(false));
    let hostile_ok = Arc::new(AtomicU64::new(0));
    let hostile_bad = Arc::new(AtomicU64::new(0));
    let order_lats_us: Arc<Mutex<Vec<u64>>> = Arc::new(Mutex::new(Vec::new()));

    let start = Instant::now();
    let soak_duration = Duration::from_secs(15);

    // 8 concurrent HTTP worker tasks.
    let mut http_tasks = Vec::new();
    for wid in 0..8_u64 {
        let client = reqwest::Client::new();
        let base_c = base.clone();
        let tok_c = token.clone();
        let oa_c = oa_key.clone();
        let csv_c = sample_csv.clone();
        let reqs_c = Arc::clone(&total_reqs);
        let err5_c = Arc::clone(&server_5xx);
        let pks_c = Arc::clone(&post_ks_allowed);
        let ks_c = Arc::clone(&ks_active);
        let lats_c = Arc::clone(&order_lats_us);
        let stop_c = Arc::clone(&stop);

        http_tasks.push(tokio::spawn(async move {
            let mut i: u64 = 0;
            while start.elapsed() < soak_duration && !stop_c.load(Ordering::Relaxed) {
                i = i.saturating_add(1);
                let bucket = i % 10;
                if bucket < 3 {
                    // POST /api/paper/order
                    let t0 = Instant::now();
                    let ks_was_on = ks_c.load(Ordering::SeqCst);
                    let resp = client
                        .post(format!("{base_c}/api/paper/order"))
                        .header("Authorization", format!("Bearer {tok_c}"))
                        .json(&json!({
                            "exchange": "NFO",
                            "symbol": "NIFTY26DECCE",
                            "side": "BUY",
                            "order_type": "MARKET",
                            "product": "NRML",
                            "quantity": 1,
                            "client_order_id": format!("soak-ui-{wid}-{i}")
                        }))
                        .send()
                        .await;
                    let us = u64::try_from(t0.elapsed().as_micros()).unwrap_or(u64::MAX);
                    reqs_c.fetch_add(1, Ordering::Relaxed);
                    match resp {
                        Ok(r) => {
                            let code = r.status().as_u16();
                            if code >= 500 {
                                err5_c.fetch_add(1, Ordering::Relaxed);
                            } else if let Ok(v) = r.json::<Value>().await {
                                if ks_was_on && v["status"] == "simulated" {
                                    pks_c.fetch_add(1, Ordering::Relaxed);
                                }
                            }
                            if let Ok(mut g) = lats_c.lock() {
                                g.push(us);
                            }
                        }
                        Err(_) => {
                            err5_c.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                } else if bucket < 6 {
                    // POST /api/v1/placeorder (OpenAlgo shim)
                    let t0 = Instant::now();
                    let ks_was_on = ks_c.load(Ordering::SeqCst);
                    let resp = client
                        .post(format!("{base_c}/api/v1/placeorder"))
                        .json(&json!({
                            "apikey": oa_c,
                            "symbol": "NIFTY26DECCE",
                            "action": "BUY",
                            "exchange": "NFO",
                            "pricetype": "MARKET",
                            "product": "NRML",
                            "quantity": "1",
                            "client_order_id": format!("soak-oa-{wid}-{i}")
                        }))
                        .send()
                        .await;
                    let us = u64::try_from(t0.elapsed().as_micros()).unwrap_or(u64::MAX);
                    reqs_c.fetch_add(1, Ordering::Relaxed);
                    match resp {
                        Ok(r) => {
                            let code = r.status().as_u16();
                            if code >= 500 {
                                err5_c.fetch_add(1, Ordering::Relaxed);
                            } else if let Ok(v) = r.json::<Value>().await {
                                if ks_was_on && v["status"] == "success" {
                                    pks_c.fetch_add(1, Ordering::Relaxed);
                                }
                            }
                            if let Ok(mut g) = lats_c.lock() {
                                g.push(us);
                            }
                        }
                        Err(_) => {
                            err5_c.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                } else if bucket == 6 {
                    let r = client
                        .get(format!("{base_c}/api/paper"))
                        .header("Authorization", format!("Bearer {tok_c}"))
                        .send()
                        .await;
                    reqs_c.fetch_add(1, Ordering::Relaxed);
                    if r.map_or(true, |resp| resp.status().as_u16() >= 500) {
                        err5_c.fetch_add(1, Ordering::Relaxed);
                    }
                } else if bucket == 7 {
                    let r = client
                        .get(format!("{base_c}/api/risk/feed"))
                        .header("Authorization", format!("Bearer {tok_c}"))
                        .send()
                        .await;
                    reqs_c.fetch_add(1, Ordering::Relaxed);
                    if r.map_or(true, |resp| resp.status().as_u16() >= 500) {
                        err5_c.fetch_add(1, Ordering::Relaxed);
                    }
                } else if bucket == 8 && i % 50 == 8 {
                    let r = client
                        .get(format!("{base_c}/api/gex"))
                        .header("Authorization", format!("Bearer {tok_c}"))
                        .send()
                        .await;
                    reqs_c.fetch_add(1, Ordering::Relaxed);
                    if r.map_or(true, |resp| resp.status().as_u16() >= 500) {
                        err5_c.fetch_add(1, Ordering::Relaxed);
                    }
                } else {
                    let r = client
                        .post(format!("{base_c}/api/audit/csv"))
                        .header("Authorization", format!("Bearer {tok_c}"))
                        .header("Content-Type", "text/csv")
                        .body(csv_c.clone())
                        .send()
                        .await;
                    reqs_c.fetch_add(1, Ordering::Relaxed);
                    if r.map_or(true, |resp| resp.status().as_u16() >= 500) {
                        err5_c.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
        }));
    }

    // Mid-soak hostile security probes at t=5s.
    tokio::time::sleep(Duration::from_secs(5)).await;
    {
        let client = reqwest::Client::new();
        // Bad Origin -> 403.
        let r1 = client
            .get(format!("{base}/api/health"))
            .header("Origin", "https://evil.example")
            .header("Authorization", format!("Bearer {token}"))
            .send()
            .await
            .unwrap();
        if r1.status().as_u16() == 403 {
            hostile_ok.fetch_add(1, Ordering::Relaxed);
        } else {
            hostile_bad.fetch_add(1, Ordering::Relaxed);
        }
        // Bad apikey -> 403.
        let r2 = client
            .post(format!("{base}/api/v1/ping"))
            .json(&json!({ "apikey": "wrong-key" }))
            .send()
            .await
            .unwrap();
        if r2.status().as_u16() == 403 {
            hostile_ok.fetch_add(1, Ordering::Relaxed);
        } else {
            hostile_bad.fetch_add(1, Ordering::Relaxed);
        }
        // Missing bearer -> 401.
        let r3 = client.get(format!("{base}/api/paper")).send().await.unwrap();
        if r3.status().as_u16() == 401 {
            hostile_ok.fetch_add(1, Ordering::Relaxed);
        } else {
            hostile_bad.fetch_add(1, Ordering::Relaxed);
        }
        // --confirm injection -> rejected 400 (never exit 99!).
        let r4 = client
            .post(format!("{base}/api/paper/order"))
            .header("Authorization", format!("Bearer {token}"))
            .json(&json!({
                "exchange": "NSE",
                "symbol": "INFY --confirm",
                "side": "BUY",
                "order_type": "MARKET",
                "product": "MIS",
                "quantity": 1
            }))
            .send()
            .await
            .unwrap();
        if r4.status().as_u16() == 400 {
            hostile_ok.fetch_add(1, Ordering::Relaxed);
        } else {
            hostile_bad.fetch_add(1, Ordering::Relaxed);
        }
    }

    // Mid-soak manual kill-switch trip at t=10s.
    tokio::time::sleep(Duration::from_secs(5)).await;
    let ks_resp = reqwest::Client::new()
        .post(format!("{base}/api/risk/kill-switch"))
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .unwrap();
    assert_eq!(ks_resp.status().as_u16(), 200);
    // Allow any strictly in-flight request from before the latch to finish.
    tokio::time::sleep(Duration::from_millis(100)).await;
    ks_active.store(true, Ordering::SeqCst);

    for t in http_tasks {
        t.await.unwrap();
    }
    stop.store(true, Ordering::Relaxed);
    tick_task.await.unwrap();
    for w in ws_tasks {
        let _ = w.await;
    }
    let _ = shutdown_tx.send(());
    srv_handle.await.unwrap();

    // Check accounting conservation & flush WAL.
    let drift_paise = {
        let mut g = shared_engine.lock().unwrap();
        g.wal.flush_and_sync().unwrap();
        let actual = g.ledger.equity_paise(&g.marks);
        let expected = g.ledger.starting_cash_paise()
            + g.ledger.realized_pnl_paise()
            + g.ledger.unrealized_mtm_paise(&g.marks)
            - g.ledger.fees_paid_paise();
        actual - expected
    };
    drop(shared_engine);

    // Reopen WAL from disk: 0 corrupt frames, 0 truncated bytes, kill switch re-latched!
    let replay = replay_from_path(&wal_path).unwrap();
    let (wal2, recovery) =
        WalWriter::open_or_recover_with_policy(&wal_path, SyncPolicy::Never).unwrap();
    let restored = EngineState::new(
        ExecutionMode::PaperOnly,
        KiteAdapter::new(mock_kite_bin(), ExecutionMode::PaperOnly),
        wal2,
        Warehouse::new(&wh_dir),
        "NIFTY".to_owned(),
    );

    let mut lats = order_lats_us.lock().unwrap().clone();
    lats.sort_unstable();
    let (p50, p95, p99) = if lats.is_empty() {
        (0, 0, 0)
    } else {
        let n = lats.len();
        (lats[n / 2], lats[(n * 95) / 100], lats[(n * 99) / 100])
    };

    let reqs = total_reqs.load(Ordering::Relaxed);
    let errs = server_5xx.load(Ordering::Relaxed);
    let wsf = ws_frames.load(Ordering::Relaxed);
    let pks = post_ks_allowed.load(Ordering::Relaxed);
    let h_ok = hostile_ok.load(Ordering::Relaxed);
    let h_bad = hostile_bad.load(Ordering::Relaxed);

    println!(
        "[SOAK] total_http_reqs={reqs} server_5xx={errs} ws_frames={wsf} wal_frames={} truncated_bytes={} relatch={} drift_paise={drift_paise} hostile={h_ok}/{} post_ks_allowed={pks} http_order_us=p50:{p50}/p95:{p95}/p99:{p99}",
        replay.records.len(),
        recovery.truncated_bytes,
        restored.risk.is_kill_switch_tripped(),
        h_ok + h_bad
    );

    assert!(reqs >= 2_000, "expected >= 2000 HTTP requests, got {reqs}");
    assert_eq!(errs, 0, "observed {errs} HTTP 5xx errors");
    assert_eq!(h_bad, 0, "hostile probe bypassed defense");
    assert_eq!(pks, 0, "{pks} orders allowed after kill switch latched");
    assert_eq!(recovery.truncated_bytes, 0);
    assert_eq!(drift_paise, 0);
    assert!(restored.risk.is_kill_switch_tripped());
    assert!(wsf > 0, "expected live WebSocket frames delivered");
}

#[tokio::test]
#[ignore = "live dual-process daemon/connect burst soak test"]
async fn daemon_and_connect_burst_200_rpc_and_restart_soak() {
    let tmp = TempDir::new().unwrap();
    let daemon_wal = tmp.path().join("daemon.wal");
    let mirror_wal = tmp.path().join("mirror.wal");

    let mut daemon = Command::new(tapehelm_bin())
        .env("TAPEHELM_KITE_BIN", mock_kite_bin())
        .args([
            "daemon",
            "--bind",
            "127.0.0.1:0",
            "--demo-replay",
            "--wal",
            daemon_wal.to_str().unwrap(),
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let mut d_out = BufReader::new(daemon.stdout.take().unwrap());
    let mut l1 = String::new();
    let mut l2 = String::new();
    d_out.read_line(&mut l1).unwrap();
    d_out.read_line(&mut l2).unwrap();
    let addr = l1
        .split("http://")
        .nth(1)
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .to_owned();
    let token = l2.trim().strip_prefix("token=").unwrap().to_owned();
    let remote_url = format!("http://{addr}");
    let sync_url = format!("{remote_url}/rpc/v1/sync");

    let spawn_connect = || {
        Command::new(tapehelm_bin())
            .env("TAPEHELM_KITE_BIN", mock_kite_bin())
            .args([
                "connect",
                "--remote",
                &remote_url,
                "--token",
                &token,
                "--port",
                "0",
                "--mirror-wal",
                mirror_wal.to_str().unwrap(),
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    };

    let mut proxy = spawn_connect();

    // Blast 200 encrypted SubmitPaperOrder + Ping frames.
    let cipher = SyncCipher::from_token(&token, [0xA1, 0xB2, 0xC3, 0xD4, 0xE5, 0xF6, 0x07, 0x08]).unwrap();
    let mut rx_guard = ReplayGuard::new();
    let client = reqwest::Client::new();
    let mut ok_rpcs: u64 = 0;

    for i in 1..=200_u64 {
        let req = if i % 4 == 0 {
            SyncRequest::Ping
        } else {
            SyncRequest::SubmitPaperOrder(PaperOrderDto {
                exchange: "NFO".to_owned(),
                symbol: "NIFTY26DECCE".to_owned(),
                side: Side::Buy,
                order_type: OrderType::Market,
                product: Product::Nrml,
                qty: Qty::from_raw(1),
                limit_price: None,
                trigger_price: None,
                trailing_offset: None,
                order_type_label: None,
                note: None,
                client_order_id: Some(format!("burst-{i}")),
            })
        };
        let pt = serde_json::to_vec(&req).unwrap();
        let frame = cipher.seal(DIR_C2S, i, &pt).unwrap();
        let resp = client
            .post(&sync_url)
            .header("Content-Type", "application/octet-stream")
            .body(frame)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        let enc = resp.bytes().await.unwrap();
        let dec = cipher.open(DIR_S2C, &enc, &mut rx_guard).unwrap();
        let _parsed: SyncResponse = serde_json::from_slice(&dec).unwrap();
        ok_rpcs = ok_rpcs.saturating_add(1);

        // Kill & restart `connect` mid-stream at RPC #100!
        if i == 100 {
            let _ = proxy.kill();
            let _ = proxy.wait();
            proxy = spawn_connect();
        }
    }

    // Stop daemon so no more demo ticks append, then let restarted `connect` finish catching up.
    // First wait 1.5s while daemon is alive so connect pulls all 200-burst frames.
    tokio::time::sleep(Duration::from_millis(1_800)).await;
    let _ = proxy.kill();
    let _ = proxy.wait();
    let _ = daemon.kill();
    let _ = daemon.wait();

    let mirror_rep = replay_from_path(&mirror_wal).unwrap();
    let daemon_rep = replay_from_path(&daemon_wal).unwrap();
    assert_eq!(ok_rpcs, 200);
    assert!(
        mirror_rep.records.len() >= 100,
        "mirror caught up only {} frames (daemon={})",
        mirror_rep.records.len(),
        daemon_rep.records.len()
    );
    // Exact prefix SHA-256 verification across every mirrored frame.
    for (m, d) in mirror_rep.records.iter().zip(daemon_rep.records.iter()) {
        assert_eq!(m, d, "mirror frame diverged from daemon");
    }
    println!(
        "[DAEMON_CONNECT_SOAK] ok_rpcs={ok_rpcs} mirror_frames={} daemon_frames={} mirror_sha256={}",
        mirror_rep.records.len(),
        daemon_rep.records.len(),
        hash_to_hex(&mirror_rep.replay_hash)
    );
}
