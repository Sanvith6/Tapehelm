//! Full-stack live-binary E2E suite for `tapehelm` (`CARGO_BIN_EXE_tapehelm`).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use futures_util::StreamExt;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use tempfile::TempDir;
use th_store::read_ticks_parquet;
use th_wal::replay_from_path;
use tokio_tungstenite::connect_async;

fn tapehelm_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_tapehelm"))
}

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

fn fixture_csv() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("tests")
        .join("fixtures")
        .join("sample_console_tradebook.csv")
}

#[test]
fn cli_version_completions_doctor_audit_replay_record_and_archive() {
    let bin = tapehelm_bin();
    let mk = mock_kite_bin();
    let tmp = TempDir::new().unwrap();

    // --version & -V
    for flag in ["--version", "-V"] {
        let out = Command::new(&bin).arg(flag).output().unwrap();
        assert_eq!(out.status.code(), Some(0));
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "tapehelm 0.5.0");
    }

    // completions for all 4 shells
    for shell in ["bash", "zsh", "fish", "powershell"] {
        let out = Command::new(&bin).args(["completions", shell]).output().unwrap();
        assert_eq!(out.status.code(), Some(0), "shell={shell}");
        assert!(String::from_utf8_lossy(&out.stdout).contains("tapehelm"));
    }

    // doctor --json (active)
    let doc = Command::new(&bin)
        .env("TAPEHELM_KITE_BIN", &mk)
        .env("MOCK_KITE_CONFIRM_TRIPWIRE", "1")
        .args(["doctor", "--json"])
        .output()
        .unwrap();
    assert_eq!(doc.status.code(), Some(0));
    let dv: Value = serde_json::from_slice(&doc.stdout).unwrap();
    assert_eq!(dv["authenticated"], true);

    // doctor --json (session_expired)
    let expired = Command::new(&bin)
        .env("TAPEHELM_KITE_BIN", &mk)
        .env("MOCK_KITE_FAIL_MODE", "session_expired")
        .args(["doctor", "--json"])
        .output()
        .unwrap();
    assert_ne!(expired.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&expired.stderr).to_ascii_lowercase().contains("session"));

    // audit --csv --json
    let aud = Command::new(&bin)
        .args(["audit", "--csv", fixture_csv().to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert_eq!(aud.status.code(), Some(0));
    let av: Value = serde_json::from_slice(&aud.stdout).unwrap();
    assert_eq!(av["round_trip_count"], 9);
    assert_eq!(av["revenge_trades"], 2);

    // replay --chaos all --ticks 5000 --json
    let rep = Command::new(&bin)
        .args(["replay", "--chaos", "all", "--ticks", "5000", "--json"])
        .output()
        .unwrap();
    assert_eq!(rep.status.code(), Some(0));
    let rv: Value = serde_json::from_slice(&rep.stdout).unwrap();
    assert_eq!(rv.as_array().unwrap().len(), 3);

    // record --symbols NSE:INFY --max-ticks 15 twice -> 2 distinct Parquet files (no overwrite)
    let rec_dir = tmp.path().join("rec");
    let mut rec_paths = Vec::new();
    for _ in 0..2 {
        let rec = Command::new(&bin)
            .env("TAPEHELM_KITE_BIN", &mk)
            .env("MOCK_KITE_CONFIRM_TRIPWIRE", "1")
            .args([
                "record",
                "--symbols",
                "NSE:INFY",
                "--max-ticks",
                "15",
                "--out-dir",
                rec_dir.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert_eq!(
            rec.status.code(),
            Some(0),
            "stderr={}",
            String::from_utf8_lossy(&rec.stderr)
        );
        let stdout = String::from_utf8_lossy(&rec.stdout);
        let pq_str = stdout
            .split_whitespace()
            .find_map(|tok| tok.strip_prefix("parquet="))
            .expect("record output missing parquet=<path>");
        let pq = PathBuf::from(pq_str);
        assert!(pq.exists(), "missing recorded parquet {}", pq.display());
        assert!(
            !pq_str.contains("rec001"),
            "expected dynamic run id, got {pq_str}"
        );
        let ticks = read_ticks_parquet(&pq).unwrap();
        assert_eq!(ticks.len(), 15);
        rec_paths.push(pq);
    }
    assert_ne!(
        rec_paths[0], rec_paths[1],
        "back-to-back record runs overwrote the same parquet file"
    );

    // archive NIFTY and SENSEX (BFO)
    for underlying in ["NIFTY", "SENSEX"] {
        let arch = Command::new(&bin)
            .env("TAPEHELM_KITE_BIN", &mk)
            .args([
                "archive",
                "--underlying",
                underlying,
                "--strikes",
                "5",
                "--out-dir",
                rec_dir.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert_eq!(arch.status.code(), Some(0), "underlying={underlying}");
        let out_str = String::from_utf8_lossy(&arch.stdout);
        assert!(out_str.contains(&format!("Underlying: {underlying}")));
    }
}

#[test]
fn mcp_serve_over_real_stdio_pipes() {
    let mut child = Command::new(tapehelm_bin())
        .env("TAPEHELM_KITE_BIN", mock_kite_bin())
        .env("MOCK_KITE_CONFIRM_TRIPWIRE", "1")
        .args(["mcp", "serve", "--mode", "paper-only"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();

    let mut stdin = child.stdin.take().unwrap();
    let stdout = BufReader::new(child.stdout.take().unwrap());
    let reqs = [
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"get_session_health","arguments":{}}}"#,
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"simulate_paper_order","arguments":{"exchange":"NSE","symbol":"INFY","side":"BUY","quantity":2}}}"#,
    ];
    for r in reqs {
        writeln!(stdin, "{r}").unwrap();
    }
    stdin.flush().unwrap();
    drop(stdin);

    let lines: Vec<Value> = stdout
        .lines()
        .map(|l| serde_json::from_str(&l.unwrap()).unwrap())
        .collect();
    assert!(child.wait().unwrap().success());
    assert_eq!(lines.len(), 4);
    assert_eq!(lines[1]["result"]["tools"].as_array().unwrap().len(), 15);
    assert_eq!(lines[2]["result"]["isError"], false);
    assert_eq!(lines[3]["result"]["isError"], false);
}

#[tokio::test]
async fn up_server_http_compat_and_live_websocket_stream() {
    let tmp = TempDir::new().unwrap();
    let wal_path = tmp.path().join("up.wal");
    let mut child = Command::new(tapehelm_bin())
        .env("TAPEHELM_KITE_BIN", mock_kite_bin())
        .env("MOCK_KITE_CONFIRM_TRIPWIRE", "1")
        .args([
            "up",
            "--port",
            "0",
            "--demo-replay",
            "--compat",
            "openalgo-v1",
            "--compat-apikey",
            "oa-e2e-key",
            "--wal",
            wal_path.to_str().unwrap(),
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    stdout.read_line(&mut line).unwrap();
    let url_part = line.split_whitespace().last().unwrap();
    let (base, tok_part) = url_part.split_once("/#token=").unwrap();
    let token = tok_part.trim().to_owned();
    let base = base.to_owned();
    let ws_url = format!("{}/ws/stream?token={token}", base.replace("http://", "ws://"));

    // Connect real WebSocket client and assert Tick + RiskEvent arrive.
    let (mut ws_stream, _) = connect_async(&ws_url).await.unwrap();
    let client = reqwest::Client::new();

    // Hit /api/paper/order + /api/v1/placeorder + /api/risk/kill-switch.
    let ord = client
        .post(format!("{base}/api/paper/order"))
        .header("Authorization", format!("Bearer {token}"))
        .json(&json!({
            "exchange": "NFO",
            "symbol": "NIFTY26DECCE",
            "side": "BUY",
            "order_type": "MARKET",
            "product": "NRML",
            "quantity": 1
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(ord.status().as_u16(), 200);

    let oa = client
        .post(format!("{base}/api/v1/placeorder"))
        .json(&json!({
            "apikey": "oa-e2e-key",
            "symbol": "NIFTY26DECCE",
            "action": "BUY",
            "exchange": "NFO",
            "pricetype": "MARKET",
            "product": "NRML",
            "quantity": "1"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(oa.status().as_u16(), 200);
    let oa_json: Value = oa.json().await.unwrap();
    assert_eq!(oa_json["status"], "success");

    let ks = client
        .post(format!("{base}/api/risk/kill-switch"))
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .unwrap();
    assert_eq!(ks.status().as_u16(), 200);

    let mut saw_tick = false;
    let mut saw_risk = false;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline && (!saw_tick || !saw_risk) {
        if let Ok(Some(Ok(msg))) =
            tokio::time::timeout(std::time::Duration::from_millis(600), ws_stream.next()).await
        {
            if let Ok(txt) = msg.into_text() {
                if let Ok(v) = serde_json::from_str::<Value>(&txt) {
                    match v["type"].as_str() {
                        Some("Tick") => saw_tick = true,
                        Some("RiskEvent") => saw_risk = true,
                        _ => {}
                    }
                }
            }
        }
    }

    let _ = child.kill();
    let _ = child.wait();
    assert!(saw_tick, "did not receive live Tick frame over WS");
    assert!(saw_risk, "did not receive RiskEvent frame over WS");
}

#[test]
fn dual_process_daemon_and_connect_sync_identical_wal_sha256() {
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

    let mut proxy = Command::new(tapehelm_bin())
        .env("TAPEHELM_KITE_BIN", mock_kite_bin())
        .args([
            "connect",
            "--remote",
            &format!("http://{addr}"),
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
        .unwrap();

    // Let demo ticks replicate across the encrypted tunnel.
    std::thread::sleep(std::time::Duration::from_millis(1_800));

    let _ = proxy.kill();
    let _ = daemon.kill();
    let _ = proxy.wait();
    let _ = daemon.wait();

    let mirror_rep = replay_from_path(&mirror_wal).unwrap();
    let daemon_rep = replay_from_path(&daemon_wal).unwrap();
    assert!(!mirror_rep.records.is_empty(), "mirror.wal received zero frames");
    assert!(mirror_rep.records.len() <= daemon_rep.records.len());
    // Every mirrored frame must match the exact prefix of daemon.wal!
    for (m, d) in mirror_rep.records.iter().zip(daemon_rep.records.iter()) {
        assert_eq!(m, d, "mirrored WAL frame diverged from daemon");
    }
}

#[tokio::test]
async fn fix2_cli_usage_exit2_missing_kite_dhan_guard_live_symbols_and_mirror_readonly() {
    let bin = tapehelm_bin();
    let mk = mock_kite_bin();
    let tmp = TempDir::new().unwrap();

    // 1. Unknown subcommand exits 2 (POSIX usage error).
    let unk = Command::new(&bin).arg("no-such-subcommand").output().unwrap();
    assert_eq!(unk.status.code(), Some(2));

    // 2. Missing kite binary prints actionable install + TAPEHELM_KITE_BIN guidance.
    let miss = Command::new(&bin)
        .env("TAPEHELM_KITE_BIN", "definitely_missing_kite_exe_xyz")
        .arg("doctor")
        .output()
        .unwrap();
    assert_eq!(miss.status.code(), Some(1));
    let miss_err = String::from_utf8_lossy(&miss.stderr);
    assert!(
        miss_err.contains("zerodha/kite-cli") && miss_err.contains("TAPEHELM_KITE_BIN"),
        "expected actionable guidance, got: {miss_err}"
    );

    // 3. `--broker dhan --symbols ...` fails closed cleanly when DHAN_ACCESS_TOKEN is unset.
    let dhan_missing = Command::new(&bin)
        .env_remove("DHAN_ACCESS_TOKEN")
        .args(["up", "--broker", "dhan", "--symbols", "NSE:INFY"])
        .output()
        .unwrap();
    assert_ne!(dhan_missing.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&dhan_missing.stderr).contains("DHAN_ACCESS_TOKEN"));

    // 4. `up --symbols NSE:INFY` (no --demo-replay) spawns live StreamHandle ticks.
    let up_wal = tmp.path().join("up_live.wal");
    let mut up_child = Command::new(&bin)
        .env("TAPEHELM_KITE_BIN", &mk)
        .env("MOCK_KITE_STREAM_COUNT", "10")
        .args([
            "up",
            "--port",
            "0",
            "--symbols",
            "NSE:INFY",
            "--wal",
            up_wal.to_str().unwrap(),
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut u_out = BufReader::new(up_child.stdout.take().unwrap());
    let mut u_line = String::new();
    u_out.read_line(&mut u_line).unwrap();
    let u_url = u_line
        .split_whitespace()
        .find(|w| w.starts_with("http://127.0.0.1:"))
        .expect("missing console URL")
        .to_owned();
    let (u_base, u_tok) = u_url.split_once("/#token=").unwrap();

    let client = reqwest::Client::new();
    let mut got_live_tick = false;
    for _ in 0..10 {
        if let Ok(resp) = client
            .get(format!("{u_base}/api/paper"))
            .header("Authorization", format!("Bearer {u_tok}"))
            .send()
            .await
        {
            if let Ok(v) = resp.json::<Value>().await {
                if v["ticks"].as_array().is_some_and(|arr| !arr.is_empty()) {
                    got_live_tick = true;
                    break;
                }
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    }
    let _ = up_child.kill();
    let _ = up_child.wait();
    assert!(got_live_tick, "`up --symbols NSE:INFY` did not ingest live ticks");

    // 5. `connect --read-only` operates as read-only WAL mirror and rejects local mutations with 403.
    let mirror_wal = tmp.path().join("mirror_ro.wal");
    let mut proxy = Command::new(&bin)
        .env("TAPEHELM_KITE_BIN", &mk)
        .args([
            "connect",
            "--read-only",
            "--remote",
            "http://127.0.0.1:1",
            "--token",
            "00112233445566778899aabbccddeeff",
            "--port",
            "0",
            "--mirror-wal",
            mirror_wal.to_str().unwrap(),
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut p_out = BufReader::new(proxy.stdout.take().unwrap());
    let mut p_line = String::new();
    p_out.read_line(&mut p_line).unwrap();
    let p_url = p_line
        .split_whitespace()
        .find(|w| w.starts_with("http://127.0.0.1:"))
        .expect("missing connect proxy URL")
        .to_owned();
    let (p_base, p_tok) = p_url.split_once("/#token=").unwrap();

    let ord_resp = client
        .post(format!("{p_base}/api/paper/order"))
        .header("Authorization", format!("Bearer {p_tok}"))
        .json(&json!({
            "exchange": "NSE",
            "symbol": "INFY",
            "side": "BUY",
            "order_type": "MARKET",
            "product": "MIS",
            "quantity": 1
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(ord_resp.status().as_u16(), 403);
    assert!(ord_resp.text().await.unwrap().contains("connect --read-only"));

    let ks_resp = client
        .post(format!("{p_base}/api/risk/kill-switch"))
        .header("Authorization", format!("Bearer {p_tok}"))
        .send()
        .await
        .unwrap();
    assert_eq!(ks_resp.status().as_u16(), 403);
    assert!(ks_resp.text().await.unwrap().contains("connect --read-only"));

    let _ = proxy.kill();
    let _ = proxy.wait();
}

#[tokio::test]
async fn sprint5b_init_config_subcommand_help_and_watch_webhook_e2e() {
    let tmp = TempDir::new().unwrap();
    let cfg_path = tmp.path().join("tapehelm.toml");

    // 1. `tapehelm init` creates config, refuses overwrite without --force, overwrites with --force.
    let init_out = Command::new(tapehelm_bin())
        .args(["init", "--out", cfg_path.to_str().unwrap(), "--defaults"])
        .output()
        .unwrap();
    assert!(init_out.status.success(), "init failed: {:?}", init_out);
    assert!(cfg_path.is_file());

    let refuse_overwrite = Command::new(tapehelm_bin())
        .args(["init", "--out", cfg_path.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!refuse_overwrite.status.success());

    let force_overwrite = Command::new(tapehelm_bin())
        .args(["init", "--out", cfg_path.to_str().unwrap(), "--force"])
        .output()
        .unwrap();
    assert!(force_overwrite.status.success());

    // 2. Forbidden credential key rejected cleanly.
    let bad_cfg = tmp.path().join("bad.toml");
    std::fs::write(&bad_cfg, "totp = \"123456\"\n").unwrap();
    let bad_out = Command::new(tapehelm_bin())
        .args(["audit", "--config", bad_cfg.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!bad_out.status.success());
    let bad_stderr = String::from_utf8_lossy(&bad_out.stderr);
    assert!(
        bad_stderr.contains("forbidden credential key"),
        "unexpected stderr: {bad_stderr}"
    );

    // 3. Config loading applies `max_daily_loss_inr` to `audit --json`, and CLI overrides config.
    let custom_cfg = tmp.path().join("custom.toml");
    std::fs::write(&custom_cfg, "max_daily_loss_inr = 1500\n").unwrap();
    let csv_fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("tests")
        .join("fixtures")
        .join("sample_console_tradebook.csv");
    let audit_cfg = Command::new(tapehelm_bin())
        .args([
            "audit",
            "--config",
            custom_cfg.to_str().unwrap(),
            "--csv",
            csv_fixture.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(audit_cfg.status.success());
    let audit_json: Value = serde_json::from_slice(&audit_cfg.stdout).unwrap();
    let dlc = audit_json["counterfactuals"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["rule"] == "DailyLossCap")
        .unwrap();
    assert_eq!(dlc["threshold"], "INR 1500");

    let audit_cli_override = Command::new(tapehelm_bin())
        .args([
            "audit",
            "--config",
            custom_cfg.to_str().unwrap(),
            "--max-daily-loss",
            "5000",
            "--csv",
            csv_fixture.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(audit_cli_override.status.success());
    let audit_ov_json: Value = serde_json::from_slice(&audit_cli_override.stdout).unwrap();
    let dlc_ov = audit_ov_json["counterfactuals"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["rule"] == "DailyLossCap")
        .unwrap();
    assert_eq!(dlc_ov["threshold"], "INR 5000");

    // 4. Subcommand-specific `--help` & completions include `watch` and `init`.
    let mcp_help = Command::new(tapehelm_bin())
        .args(["mcp", "--help"])
        .output()
        .unwrap();
    assert!(mcp_help.status.success());
    let mcp_help_txt = String::from_utf8_lossy(&mcp_help.stdout);
    assert!(mcp_help_txt.contains("tapehelm mcp serve"));
    assert!(!mcp_help_txt.contains("tapehelm replay"));

    let watch_help = Command::new(tapehelm_bin())
        .args(["watch", "--help"])
        .output()
        .unwrap();
    assert!(watch_help.status.success());
    let watch_help_txt = String::from_utf8_lossy(&watch_help.stdout);
    assert!(watch_help_txt.contains("READ-ONLY"));

    let comp_ps = Command::new(tapehelm_bin())
        .args(["completions", "powershell"])
        .output()
        .unwrap();
    assert!(comp_ps.status.success());
    let comp_txt = String::from_utf8_lossy(&comp_ps.stdout);
    assert!(comp_txt.contains("'watch'"));
    assert!(comp_txt.contains("'init'"));

    // 5. Insecure non-loopback plain HTTP webhook is rejected fail-closed.
    let insecure_watch = Command::new(tapehelm_bin())
        .env("TAPEHELM_KITE_BIN", mock_kite_bin())
        .env("MOCK_KITE_CONFIRM_TRIPWIRE", "1")
        .args([
            "watch",
            "--once",
            "--webhook",
            "http://example.com/hook",
            "--wal",
            tmp.path().join("insecure.wal").to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!insecure_watch.status.success());
    assert!(String::from_utf8_lossy(&insecure_watch.stderr).contains("insecure webhook URL"));

    // 6. `tapehelm watch --once --webhook http://127.0.0.1:<port>` delivers breach JSON and records WAL marker.
    let captured: std::sync::Arc<std::sync::Mutex<Option<Value>>> =
        std::sync::Arc::new(std::sync::Mutex::new(None));
    let cap_clone = std::sync::Arc::clone(&captured);
    let webhook_app = axum::Router::new().route(
        "/hook",
        axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
            let slot = std::sync::Arc::clone(&cap_clone);
            async move {
                *slot.lock().unwrap() = Some(body);
                axum::http::StatusCode::OK
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, webhook_app).await;
    });

    let watch_wal = tmp.path().join("watch.wal");
    let mock_bin = mock_kite_bin();
    let watch_wal_str = watch_wal.to_str().unwrap().to_owned();
    let hook_url = format!("http://127.0.0.1:{port}/hook");
    let watch_out = tokio::task::spawn_blocking(move || {
        Command::new(tapehelm_bin())
            .env("TAPEHELM_KITE_BIN", mock_bin)
            .env("MOCK_KITE_CONFIRM_TRIPWIRE", "1")
            .env("MOCK_KITE_POSITIONS_PNL", "-5000")
            .args([
                "watch",
                "--once",
                "--broker",
                "kite",
                "--max-daily-loss",
                "3000",
                "--webhook",
                &hook_url,
                "--wal",
                &watch_wal_str,
                "--json",
            ])
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    srv.abort();

    assert!(
        watch_out.status.success(),
        "watch failed: stderr={}",
        String::from_utf8_lossy(&watch_out.stderr)
    );
    assert_ne!(watch_out.status.code(), Some(99));
    let watch_json: Value = serde_json::from_slice(&watch_out.stdout).unwrap();
    assert_eq!(watch_json["mode"], "READ_ONLY");
    assert_eq!(watch_json["breached"], true);
    assert_eq!(watch_json["pnl_paise"], -500_000);

    let hook_body = captured
        .lock()
        .unwrap()
        .clone()
        .expect("webhook server did not receive breach payload");
    assert_eq!(hook_body["tapehelm_alert"]["kind"], "DAILY_LOSS_BREACH");
    assert_eq!(hook_body["tapehelm_alert"]["read_only"], true);
    assert!(hook_body["content"].as_str().unwrap().contains("DAILY_LOSS_BREACH"));

    let wal_rep = th_wal::replay_from_path(&watch_wal).unwrap();
    assert!(wal_rep.records.iter().any(|r| matches!(
        &r.event,
        th_core::Event::SessionMarker { note } if note.starts_with("WATCH_ALERT:DAILY_LOSS:")
    )));
}

#[tokio::test]
async fn sprint5c_parquet_replay_connect_write_forwarding_and_dhan_live_feed() {
    let tmp = TempDir::new().unwrap();
    let bin = tapehelm_bin();
    let mk = mock_kite_bin();

    // 1. `record` -> `replay --parquet` twice yields byte-identical SHA-256.
    let rec_dir = tmp.path().join("wh");
    let rec_out = Command::new(&bin)
        .env("TAPEHELM_KITE_BIN", &mk)
        .env("MOCK_KITE_STREAM_COUNT", "12")
        .args([
            "record",
            "--symbols",
            "NSE:INFY",
            "--max-ticks",
            "12",
            "--out-dir",
            rec_dir.to_str().unwrap(),
            "--wal",
            tmp.path().join("rec.wal").to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(rec_out.status.success(), "record failed: {}", String::from_utf8_lossy(&rec_out.stderr));

    let ticks_dir = rec_dir.join("ticks");
    let r1 = Command::new(&bin)
        .args(["replay", "--parquet", ticks_dir.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    let r2 = Command::new(&bin)
        .args(["replay", "--parquet", ticks_dir.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert!(r1.status.success() && r2.status.success());
    let j1: Value = serde_json::from_slice(&r1.stdout).unwrap();
    let j2: Value = serde_json::from_slice(&r2.stdout).unwrap();
    assert_eq!(j1["ticks"], 12);
    assert_eq!(j1["sha256"], j2["sha256"]);

    // 2. `connect` write-forwarding: place, cancel, and kill-switch forward to `daemon` & mirror back.
    let daemon_wal = tmp.path().join("daemon_v2.wal");
    let mirror_wal = tmp.path().join("mirror_v2.wal");
    let mut daemon = Command::new(&bin)
        .env("TAPEHELM_KITE_BIN", &mk)
        .args([
            "daemon",
            "--bind",
            "127.0.0.1:0",
            "--broker",
            "kite",
            "--mode",
            "paper-only",
            "--wal",
            daemon_wal.to_str().unwrap(),
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut d_out = BufReader::new(daemon.stdout.take().unwrap());
    let (mut d_url, mut d_tok) = (String::new(), String::new());
    for _ in 0..5 {
        let mut line = String::new();
        if d_out.read_line(&mut line).unwrap() == 0 {
            break;
        }
        if let Some(u) = line.split_whitespace().find(|w| w.starts_with("http://127.0.0.1:")) {
            d_url = u.to_owned();
        }
        if let Some(t) = line.trim().strip_prefix("token=") {
            d_tok = t.to_owned();
            break;
        }
    }
    assert!(!d_url.is_empty() && !d_tok.is_empty());

    let mut proxy = Command::new(&bin)
        .env("TAPEHELM_KITE_BIN", &mk)
        .args([
            "connect",
            "--remote",
            &d_url,
            "--token",
            &d_tok,
            "--port",
            "0",
            "--mirror-wal",
            mirror_wal.to_str().unwrap(),
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut p_out = BufReader::new(proxy.stdout.take().unwrap());
    let mut p_line = String::new();
    p_out.read_line(&mut p_line).unwrap();
    let p_url = p_line
        .split_whitespace()
        .find(|w| w.starts_with("http://127.0.0.1:"))
        .expect("missing connect url")
        .to_owned();
    let (p_base, p_tok) = p_url.split_once("/#token=").unwrap();

    let client = reqwest::Client::new();
    // Wait briefly for initial tick sync so resting LIMIT order has book liquidity on daemon.
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;

    // Place resting LIMIT order through connect -> remote daemon.
    let place = client
        .post(format!("{p_base}/api/paper/order"))
        .header("Authorization", format!("Bearer {p_tok}"))
        .json(&json!({
            "exchange": "NFO",
            "symbol": "NIFTY26DECCE",
            "side": "BUY",
            "order_type": "LIMIT",
            "product": "NRML",
            "quantity": 2,
            "limit_price": "10.00",
            "client_order_id": "fwd-lim-1"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(place.status().as_u16(), 200);
    let pv: Value = place.json().await.unwrap();
    assert_eq!(pv["status"], "open");

    // Cancel through connect -> remote daemon.
    let can = client
        .post(format!("{p_base}/api/paper/order/fwd-lim-1/cancel"))
        .header("Authorization", format!("Bearer {p_tok}"))
        .send()
        .await
        .unwrap();
    assert_eq!(can.status().as_u16(), 200);
    let cv: Value = can.json().await.unwrap();
    assert_eq!(cv["status"], "cancelled");

    // Trip kill switch through connect -> remote daemon.
    let ks = client
        .post(format!("{p_base}/api/risk/kill-switch"))
        .header("Authorization", format!("Bearer {p_tok}"))
        .send()
        .await
        .unwrap();
    assert_eq!(ks.status().as_u16(), 200);

    tokio::time::sleep(std::time::Duration::from_millis(600)).await;
    let _ = proxy.kill();
    let _ = proxy.wait();
    let _ = daemon.kill();
    let _ = daemon.wait();

    let d_rep = th_wal::replay_from_path(&daemon_wal).unwrap();
    let m_rep = th_wal::replay_from_path(&mirror_wal).unwrap();
    assert_eq!(m_rep.records.len(), d_rep.records.len());
    assert_eq!(
        th_wal::hash_to_hex(&m_rep.replay_hash),
        th_wal::hash_to_hex(&d_rep.replay_hash)
    );
    assert!(d_rep.records.iter().any(|r| matches!(
        &r.event,
        th_core::Event::SessionMarker { note } if note.starts_with("KILL_SWITCH:LATCHED")
    )));

    // 3. Offline mock DhanHQ v2 server: `record --broker dhan` ingests live ticks, 0 POST /orders!
    let post_orders = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    let po_clone = std::sync::Arc::clone(&post_orders);
    let dhan_mock = axum::Router::new()
        .route(
            "/marketfeed/quote",
            axum::routing::get(|| async {
                axum::Json(json!({
                    "data": [{
                        "security_id": 1333,
                        "last_price": "1520.50",
                        "last_quantity": 10,
                        "volume": 5000,
                        "oi": 1000,
                        "depth": {
                            "buy": [{ "price": "1520.00", "quantity": 50, "orders": 2 }],
                            "sell": [{ "price": "1521.00", "quantity": 40, "orders": 2 }]
                        }
                    }]
                }))
            }),
        )
        .route(
            "/orders",
            axum::routing::post(move || {
                po_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                async { axum::http::StatusCode::INTERNAL_SERVER_ERROR }
            }),
        );
    let dl = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dport = dl.local_addr().unwrap().port();
    let dhan_srv = tokio::spawn(async move {
        let _ = axum::serve(dl, dhan_mock).await;
    });

    let dhan_out_dir = tmp.path().join("dhan_wh");
    let dhan_wal = tmp.path().join("dhan.wal");
    let dhan_url = format!("http://127.0.0.1:{dport}");
    let dhan_out_str = dhan_out_dir.to_str().unwrap().to_owned();
    let dhan_wal_str = dhan_wal.to_str().unwrap().to_owned();
    let bin_c = bin.clone();
    let drec = tokio::task::spawn_blocking(move || {
        Command::new(bin_c)
            .env("TAPEHELM_DHAN_BASE_URL", dhan_url)
            .env("DHAN_ACCESS_TOKEN", "offline-mock-jwt")
            .args([
                "record",
                "--broker",
                "dhan",
                "--symbols",
                "NSE_EQ:1333",
                "--max-ticks",
                "2",
                "--out-dir",
                &dhan_out_str,
                "--wal",
                &dhan_wal_str,
            ])
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    dhan_srv.abort();

    assert!(
        drec.status.success(),
        "dhan record failed: stderr={}",
        String::from_utf8_lossy(&drec.stderr)
    );
    assert_eq!(post_orders.load(std::sync::atomic::Ordering::SeqCst), 0);
    let d_ticks = th_store::read_ticks_parquet_path(dhan_out_dir.join("ticks")).unwrap();
    assert_eq!(d_ticks.len(), 2);
    assert_eq!(d_ticks[0].instrument_token.0, 1333);
}

#[tokio::test]
async fn live_market_subscribe_resubscribes_stream_supervisor_without_backoff() {
    let bin = tapehelm_bin();
    let mk = mock_kite_bin();
    let tmp = TempDir::new().unwrap();
    let wal_path = tmp.path().join("resub.wal");
    let disc_path = tmp.path().join("console.json");
    let stream_log = tmp.path().join("stream_invocations.log");

    let mut child = Command::new(&bin)
        .env("TAPEHELM_KITE_BIN", &mk)
        .env("MOCK_KITE_CONFIRM_TRIPWIRE", "1")
        .env("TAPEHELM_CONSOLE_FILE", &disc_path)
        .env("MOCK_KITE_STREAM_LOG", &stream_log)
        .env("MOCK_KITE_STREAM_COUNT", "5")
        .env("MOCK_KITE_STREAM_SLEEP_MS", "2500")
        .args([
            "up",
            "--port",
            "0",
            "--symbols",
            "NSE:INFY",
            "--wal",
            wal_path.to_str().unwrap(),
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    stdout.read_line(&mut line).unwrap();

    // Parse URL + token from printed console banner.
    let (base_url, token) = line
        .split_whitespace()
        .find(|s| s.starts_with("http://127.0.0.1:"))
        .and_then(|u| u.split_once("/#token="))
        .map(|(b, t)| (b.to_owned(), t.to_owned()))
        .expect("missing console URL in banner");

    // Wait for initial `mock-kite stream ticks NSE:INFY` invocation.
    let read_lines = || -> Vec<String> {
        std::fs::read_to_string(&stream_log)
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    };
    let mut saw_initial = false;
    for _ in 0..40 {
        if read_lines().iter().any(|l| l == "NSE:INFY") {
            saw_initial = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(saw_initial, "initial stream not logged: {:?}", read_lines());

    // Subscribe BSE:ENCUBE -> returns live_stream_updated=true and triggers respawn with both symbols.
    let client = reqwest::Client::new();
    let sub1: Value = client
        .post(format!("{base_url}/api/market/subscribe"))
        .header("Authorization", format!("Bearer {token}"))
        .json(&json!({ "symbol": "BSE:ENCUBE" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(sub1["ok"], true, "got {sub1}");
    assert_eq!(sub1["display"], "BSE:ENCUBE", "got {sub1}");
    assert_eq!(sub1["live_stream_updated"], true, "got {sub1}");

    let mut saw_respawn = false;
    for _ in 0..40 {
        let lines = read_lines();
        if lines.iter().any(|l| l == "NSE:INFY BSE:ENCUBE") {
            saw_respawn = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(
        saw_respawn,
        "stream supervisor did not respawn with BSE:ENCUBE: {:?}",
        read_lines()
    );

    let count_after_first = read_lines().len();

    // Duplicate case-insensitive subscribe returns live_stream_updated=false (no respawn).
    let sub2: Value = client
        .post(format!("{base_url}/api/market/subscribe"))
        .header("Authorization", format!("Bearer {token}"))
        .json(&json!({ "symbol": "bse:encube" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(sub2["live_stream_updated"], false, "got {sub2}");

    tokio::time::sleep(std::time::Duration::from_millis(450)).await;
    assert_eq!(
        read_lines().len(),
        count_after_first,
        "duplicate subscribe should not respawn stream: {:?}",
        read_lines()
    );

    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn doctor_no_live_validates_offline_without_spawning_kite() {
    let bin = tapehelm_bin();
    let out = Command::new(&bin)
        .env("TAPEHELM_KITE_BIN", "nonexistent_kite_binary_must_not_run")
        .args(["doctor", "--no-live", "--json"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "doctor --no-live failed: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let val: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(val["ok"], true);
    assert_eq!(val["offline"], true);
    assert_eq!(val["live_broker_checked"], false);
}

#[tokio::test]
async fn console_attached_mcp_shares_live_state_and_obeys_kill_switch() {
    let bin = tapehelm_bin();
    let mk = mock_kite_bin();
    let tmp = TempDir::new().unwrap();
    let wal_path = tmp.path().join("mcp_console.wal");
    let disc_path = tmp.path().join("console.json");

    // 1. Boot real `tapehelm up --mock` console on ephemeral port with isolated discovery file.
    let mut console = Command::new(&bin)
        .env("TAPEHELM_KITE_BIN", &mk)
        .env("MOCK_KITE_CONFIRM_TRIPWIRE", "1")
        .env("TAPEHELM_CONSOLE_FILE", &disc_path)
        .args([
            "up",
            "--port",
            "0",
            "--mock",
            "--wal",
            wal_path.to_str().unwrap(),
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let mut stdout = BufReader::new(console.stdout.take().unwrap());
    let mut line = String::new();
    stdout.read_line(&mut line).unwrap();

    let (base_url, token) = line
        .split_whitespace()
        .find(|s| s.starts_with("http://127.0.0.1:"))
        .and_then(|u| u.split_once("/#token="))
        .map(|(b, t)| (b.to_owned(), t.to_owned()))
        .expect("missing console URL in banner");

    // Wait briefly until demo ticks seed the L2 book.
    let client = reqwest::Client::new();
    for _ in 0..30 {
        if let Ok(r) = client
            .get(format!("{base_url}/api/paper"))
            .header("Authorization", format!("Bearer {token}"))
            .send()
            .await
        {
            if let Ok(v) = r.json::<Value>().await {
                if v["ticks"].as_array().is_some_and(|a| !a.is_empty()) {
                    break;
                }
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }

    // 2. Call MCP `paper_place_order` through `tapehelm mcp serve --mode paper-only`.
    let bin_c = bin.clone();
    let mk_c = mk.clone();
    let disc_c = disc_path.clone();
    let mcp_out1 = tokio::task::spawn_blocking(move || {
        let mut child = Command::new(&bin_c)
            .env("TAPEHELM_KITE_BIN", &mk_c)
            .env("MOCK_KITE_CONFIRM_TRIPWIRE", "1")
            .env("TAPEHELM_CONSOLE_FILE", &disc_c)
            .args(["mcp", "serve", "--mode", "paper-only"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        {
            use std::io::Write;
            let mut stdin = child.stdin.take().unwrap();
            writeln!(
                stdin,
                r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"paper_place_order","arguments":{{"exchange":"NFO","symbol":"NIFTY26DECCE","side":"BUY","qty":5,"order_type":"MARKET","market_protection":-1,"client_order_id":"mcp-live-1"}}}}}}"#
            )
            .unwrap();
        }
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap()
    })
    .await
    .unwrap();

    let resp1: Value = serde_json::from_str(mcp_out1.lines().next().unwrap()).unwrap();
    assert_eq!(resp1["result"]["isError"], false, "resp1={resp1}");
    let body1: Value =
        serde_json::from_str(resp1["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(body1["routed_to_console"], true, "body1={body1}");

    // Verify order appeared live in console `/api/paper` and `/api/risk/feed` (`source: "MCP"`).
    let paper_state: Value = client
        .get(format!("{base_url}/api/paper"))
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        paper_state["recent_fills"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["client_order_id"] == "mcp-live-1"),
        "expected mcp-live-1 in console recent_fills: {paper_state}"
    );
    let risk_feed: Value = client
        .get(format!("{base_url}/api/risk/feed"))
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        risk_feed["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["client_order_id"] == "mcp-live-1" && e["source"] == "MCP"),
        "expected MCP event in console risk feed: {risk_feed}"
    );

    // 3. Latch console Kill Switch via HTTP API.
    let ks_resp = client
        .post(format!("{base_url}/api/risk/kill-switch"))
        .header("Authorization", format!("Bearer {token}"))
        .json(&json!({ "reason": "E2E MCP kill-switch test" }))
        .send()
        .await
        .unwrap();
    assert!(ks_resp.status().is_success());

    // 4. Second MCP `paper_place_order` must be hard-blocked by the console Kill Switch.
    let bin_c2 = bin.clone();
    let mk_c2 = mk.clone();
    let disc_c2 = disc_path.clone();
    let mcp_out2 = tokio::task::spawn_blocking(move || {
        let mut child = Command::new(&bin_c2)
            .env("TAPEHELM_KITE_BIN", &mk_c2)
            .env("MOCK_KITE_CONFIRM_TRIPWIRE", "1")
            .env("TAPEHELM_CONSOLE_FILE", &disc_c2)
            .args(["mcp", "serve", "--mode", "paper-only"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        {
            use std::io::Write;
            let mut stdin = child.stdin.take().unwrap();
            writeln!(
                stdin,
                r#"{{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{{"name":"paper_place_order","arguments":{{"exchange":"NFO","symbol":"NIFTY26DECCE","side":"BUY","qty":5,"order_type":"MARKET","market_protection":-1,"client_order_id":"mcp-live-2"}}}}}}"#
            )
            .unwrap();
        }
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap()
    })
    .await
    .unwrap();

    let resp2: Value = serde_json::from_str(mcp_out2.lines().next().unwrap()).unwrap();
    assert_eq!(resp2["result"]["isError"], false, "resp2={resp2}");
    let body2: Value =
        serde_json::from_str(resp2["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(body2["routed_to_console"], true, "body2={body2}");
    assert_eq!(body2["status"], "blocked", "body2={body2}");
    assert_eq!(body2["rule"], "DAILY_LOSS_KILL_SWITCH", "body2={body2}");

    let _ = console.kill();
    let _ = console.wait();
}


#[tokio::test]
async fn status_kill_unkill_and_completions_e2e() {
    let bin = tapehelm_bin();
    let mk = mock_kite_bin();
    let tmp = TempDir::new().unwrap();
    let wal_path = tmp.path().join("ctrl.wal");
    let disc_path = tmp.path().join("console.json");

    // 1. Completions include new terminal controls without requiring login.
    for shell in ["powershell", "bash", "zsh", "fish"] {
        let out = Command::new(&bin)
            .args(["completions", shell])
            .output()
            .unwrap();
        assert!(out.status.success(), "completions {shell} failed");
        let txt = String::from_utf8_lossy(&out.stdout);
        assert!(
            txt.contains("tapehelm")
                && txt.contains("status")
                && txt.contains("kill")
                && txt.contains("unkill")
                && txt.contains("upgrade"),
            "completions {shell} missing expected commands: {txt}"
        );
    }

    // 2. Offline status reads WAL cleanly when no console is running.
    let off = Command::new(&bin)
        .env("USERPROFILE", tmp.path())
        .env("HOME", tmp.path())
        .env("TAPEHELM_CONSOLE_FILE", &disc_path)
        .args(["status", "--wal", wal_path.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert!(off.status.success());
    let off_val: Value = serde_json::from_slice(&off.stdout).unwrap();
    assert_eq!(off_val["online"], false);
    assert_eq!(off_val["kill_switch"], "ACTIVE");
    assert_eq!(off_val["guard_mode"], "paper");
    assert_eq!(off_val["approval_ready"], false);

    // 2b. `tapehelm kite config show --reveal` MUST be hard-blocked with CREDENTIAL_REVEAL_BLOCKED (0 live spawns).
    let rev = Command::new(&bin)
        .env("TAPEHELM_KITE_BIN", &mk)
        .args(["kite", "config", "show", "--reveal"])
        .output()
        .unwrap();
    assert_eq!(rev.status.code(), Some(2));
    let rev_val: Value = serde_json::from_slice(&rev.stdout).unwrap();
    assert_eq!(rev_val["rule"], "CREDENTIAL_REVEAL_BLOCKED");
    assert_eq!(rev_val["real_kite_spawns"], 0);

    // 3. Boot live console (--no-open) and test status -> kill -> blocked order -> unkill.
    let mut console = Command::new(&bin)
        .env("USERPROFILE", tmp.path())
        .env("HOME", tmp.path())
        .env("TAPEHELM_KITE_BIN", &mk)
        .env("TAPEHELM_CONSOLE_FILE", &disc_path)
        .args([
            "up",
            "--port",
            "0",
            "--mock",
            "--no-open",
            "--wal",
            wal_path.to_str().unwrap(),
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let mut stdout = BufReader::new(console.stdout.take().unwrap());
    let mut line = String::new();
    stdout.read_line(&mut line).unwrap();
    let (base_url, token) = line
        .split_whitespace()
        .find(|s| s.starts_with("http://127.0.0.1:"))
        .and_then(|u| u.split_once("/#token="))
        .map(|(b, t)| (b.to_owned(), t.to_owned()))
        .expect("missing console URL");

    let bin1 = bin.clone();
    let disc1 = disc_path.clone();
    let home1 = tmp.path().to_path_buf();
    let st1 = tokio::task::spawn_blocking(move || {
        Command::new(bin1)
            .env("USERPROFILE", &home1)
            .env("HOME", &home1)
            .env("TAPEHELM_CONSOLE_FILE", &disc1)
            .args(["status", "--json"])
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    assert!(st1.status.success());
    let st1_val: Value = serde_json::from_slice(&st1.stdout).unwrap();
    assert_eq!(st1_val["online"], true);
    assert_eq!(st1_val["kill_switch"], "ACTIVE");

    let bin2 = bin.clone();
    let disc2 = disc_path.clone();
    let k_out = tokio::task::spawn_blocking(move || {
        Command::new(bin2)
            .env("TAPEHELM_CONSOLE_FILE", &disc2)
            .args(["kill", "--reason", "CLI panic stop", "--json"])
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    assert!(k_out.status.success());
    let k_val: Value = serde_json::from_slice(&k_out.stdout).unwrap();
    assert_eq!(k_val["routed_to_console"], true);
    assert_eq!(k_val["kill_switch"], "LATCHED");

    // Verify order is now blocked by the console Kill Switch.
    let client = reqwest::Client::new();
    let ord_resp: Value = client
        .post(format!("{base_url}/api/paper/order"))
        .header("Authorization", format!("Bearer {token}"))
        .json(&json!({
            "symbol": "NIFTY26DECCE",
            "exchange": "NFO",
            "side": "BUY",
            "order_type": "MARKET",
            "product": "NRML",
            "quantity": 5
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ord_resp["status"], "blocked", "got {ord_resp}");
    assert_eq!(ord_resp["rule"], "DAILY_LOSS_KILL_SWITCH");

    let bin3 = bin.clone();
    let disc3 = disc_path.clone();
    let uk_out = tokio::task::spawn_blocking(move || {
        Command::new(bin3)
            .env("TAPEHELM_CONSOLE_FILE", &disc3)
            .args(["unkill", "--json"])
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    assert!(uk_out.status.success());
    let uk_val: Value = serde_json::from_slice(&uk_out.stdout).unwrap();
    assert_eq!(uk_val["routed_to_console"], true);
    assert_eq!(uk_val["kill_switch"], "ACTIVE");

    let _ = console.kill();
    let _ = console.wait();
}


#[tokio::test]
async fn up_auto_falls_back_when_default_port_7700_is_busy() {
    let bin = tapehelm_bin();
    let mk = mock_kite_bin();
    let tmp = TempDir::new().unwrap();
    let wal_path = tmp.path().join("fallback.wal");
    let disc_path = tmp.path().join("console.json");

    // Hold 127.0.0.1:7700 busy (if already held externally, fallback still applies).
    let _blocker = tokio::net::TcpListener::bind("127.0.0.1:7700").await.ok();

    let mut console = Command::new(&bin)
        .env_remove("TAPEHELM_PORT")
        .env("TAPEHELM_KITE_BIN", &mk)
        .env("TAPEHELM_CONSOLE_FILE", &disc_path)
        .args([
            "up",
            "--mock",
            "--no-open",
            "--wal",
            wal_path.to_str().unwrap(),
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let mut stdout = BufReader::new(console.stdout.take().unwrap());
    let mut line1 = String::new();
    let mut line2 = String::new();
    stdout.read_line(&mut line1).unwrap();
    stdout.read_line(&mut line2).unwrap();

    assert!(
        line1.contains("Port 7700 busy"),
        "expected fallback notice on line1, got line1={line1:?} line2={line2:?}"
    );
    let bound_url = line2
        .split_whitespace()
        .find(|s| s.starts_with("http://127.0.0.1:"))
        .and_then(|u| u.split_once("/#token="))
        .map(|(b, _)| b.to_owned())
        .expect("missing listening URL on line2");
    assert_ne!(bound_url, "http://127.0.0.1:7700");

    let disc_raw = std::fs::read_to_string(&disc_path).unwrap();
    let disc_val: Value = serde_json::from_str(&disc_raw).unwrap();
    assert_eq!(disc_val["url"], bound_url);

    let _ = console.kill();
    let _ = console.wait();
}


#[test]
fn agent_shell_path_shim_intercepts_child_script_confirm() {
    let bin = tapehelm_bin();
    let mk = mock_kite_bin();
    let tmp = TempDir::new().unwrap();
    let disc_path = tmp.path().join("none_console.json");

    let mut cmd = Command::new(&bin);
    cmd.env("USERPROFILE", tmp.path())
        .env("HOME", tmp.path())
        .env("TAPEHELM_KITE_BIN", &mk)
        .env("MOCK_KITE_CONFIRM_TRIPWIRE", "1")
        .env("TAPEHELM_CONSOLE_FILE", &disc_path)
        .args(["agent", "shell", "--"]);

    #[cfg(windows)]
    cmd.args([
        "cmd",
        "/C",
        "kite orders place --symbol INFY --exchange NSE --side BUY --qty 10 --order-type MARKET --market-protection -1 --confirm --json",
    ]);
    #[cfg(not(windows))]
    cmd.args([
        "sh",
        "-c",
        "kite orders place --symbol INFY --exchange NSE --side BUY --qty 10 --order-type MARKET --market-protection -1 --confirm --json",
    ]);

    let out = cmd.output().unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "expected exit 0 (intercepted, not tripwire 99); stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let val: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(val["paper"], true);
    assert_eq!(val["intercepted_by"], "tapehelm");
    assert_eq!(val["live_confirm_blocked"], true);
}

#[test]
fn phase1_guard_mode_tty_lock_and_approve_fail_closed() {
    let bin = tapehelm_bin();
    let mk = mock_kite_bin();
    let tmp = TempDir::new().unwrap();
    let fake_home = tmp.path();

    // 1. Missing guard_mode.json defaults cleanly to `paper`.
    let m0 = Command::new(&bin)
        .env("USERPROFILE", fake_home)
        .env("HOME", fake_home)
        .args(["mode", "--json"])
        .output()
        .unwrap();
    assert!(m0.status.success());
    let v0: Value = serde_json::from_slice(&m0.stdout).unwrap();
    assert_eq!(v0["mode"], "paper");
    assert_eq!(v0["approval_ttl_secs"], 60);

    // 2. Piped `tapehelm mode approve` MUST fail closed with exit 2 + TTY_REQUIRED.
    let mut child = Command::new(&bin)
        .env("USERPROFILE", fake_home)
        .env("HOME", fake_home)
        .args(["mode", "approve", "--max-order-value-inr", "25000", "--json"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        use std::io::Write;
        let mut stdin = child.stdin.take().unwrap();
        writeln!(stdin, "APPROVE").unwrap();
    }
    let m_approve = child.wait_with_output().unwrap();
    assert_eq!(m_approve.status.code(), Some(2));
    let va: Value = serde_json::from_slice(&m_approve.stdout).unwrap();
    assert_eq!(va["error"], "TTY_REQUIRED");

    // 3. `tapehelm mode paper` works even non-TTY (fail-safe revert).
    let m_paper = Command::new(&bin)
        .env("USERPROFILE", fake_home)
        .env("HOME", fake_home)
        .args(["mode", "paper", "--json"])
        .output()
        .unwrap();
    assert!(m_paper.status.success());
    let vp: Value = serde_json::from_slice(&m_paper.stdout).unwrap();
    assert_eq!(vp["mode"], "paper");

    // 4. When guard_mode.json is set to `approve` and NO console is running, fails closed with APPROVAL_CONSOLE_OFFLINE.
    let gm_path = fake_home.join(".tapehelm").join("guard_mode.json");
    let no_console = tmp.path().join("no_console_p1.json");
    std::fs::write(
        &gm_path,
        r#"{"mode":"approve","max_order_value_paise":2500000,"approval_ttl_secs":60,"updated_at_epoch_ms":1}"#,
    )
    .unwrap();
    let k_out = Command::new(&bin)
        .env("USERPROFILE", fake_home)
        .env("HOME", fake_home)
        .env("TAPEHELM_KITE_BIN", &mk)
        .env("TAPEHELM_CONSOLE_FILE", &no_console)
        .env("MOCK_KITE_CONFIRM_TRIPWIRE", "1")
        .args([
            "kite",
            "orders",
            "place",
            "--symbol",
            "INFY",
            "--exchange",
            "NSE",
            "--side",
            "BUY",
            "--qty",
            "10",
            "--order-type",
            "MARKET",
            "--market-protection",
            "-1",
            "--confirm",
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(k_out.status.code(), Some(2));
    let vk: Value = serde_json::from_slice(&k_out.stdout).unwrap();
    assert_eq!(vk["verdict"], "BLOCKED");
    assert_eq!(vk["rule"], "APPROVAL_CONSOLE_OFFLINE");
    assert_eq!(vk["real_kite_spawns"], 0);
}

#[test]
fn phase1_kite_proxy_six_families_and_dry_run_precedence() {
    let bin = tapehelm_bin();
    let mk = mock_kite_bin();
    let tmp = TempDir::new().unwrap();
    let fake_home = tmp.path();
    let disc_path = tmp.path().join("no_console.json");

    // 1. Newly added write verbs (`alerts enable`, `portfolio convert`) are intercepted locally.
    for args in [
        vec!["kite", "alerts", "enable", "42", "--json"],
        vec!["kite", "portfolio", "convert", "--symbol", "INFY", "--json"],
    ] {
        let out = Command::new(&bin)
            .env("USERPROFILE", fake_home)
            .env("HOME", fake_home)
            .env("TAPEHELM_KITE_BIN", &mk)
            .env("MOCK_KITE_CONFIRM_TRIPWIRE", "1")
            .env("TAPEHELM_CONSOLE_FILE", &disc_path)
            .args(&args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(0), "args={args:?}");
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(v["paper"], true, "args={args:?} out={v}");
        assert_eq!(v["intercepted_by"], "tapehelm");
    }

    // 2. `--dry-run` alongside `--confirm` passes through to kite safely (does NOT hit paper intercept).
    let dry = Command::new(&bin)
        .env("USERPROFILE", fake_home)
        .env("HOME", fake_home)
        .env("TAPEHELM_KITE_BIN", &mk)
        .env("TAPEHELM_CONSOLE_FILE", &disc_path)
        .args([
            "kite",
            "orders",
            "place",
            "--exchange",
            "NSE",
            "--tradingsymbol",
            "INFY",
            "--transaction-type",
            "BUY",
            "--quantity",
            "5",
            "--order-type",
            "MARKET",
            "--product",
            "MIS",
            "--dry-run",
            "--confirm",
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(
        dry.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&dry.stderr)
    );
    let dv: Value = serde_json::from_slice(&dry.stdout).unwrap();
    assert_ne!(dv.get("intercepted_by").and_then(Value::as_str), Some("tapehelm"));
}

#[tokio::test]
async fn phase2_two_key_approval_full_lifecycle_and_security() {
    let bin = tapehelm_bin();
    let mk = mock_kite_bin();
    let tmp = TempDir::new().unwrap();
    let fake_home = tmp.path();
    let wal_path = tmp.path().join("p2.wal");
    let disc_path = tmp.path().join("console.json");

    // Configure Approve mode with ₹5,000 fat-finger cap (500_000 paise) and 60s TTL.
    let th_dir = fake_home.join(".tapehelm");
    std::fs::create_dir_all(&th_dir).unwrap();
    std::fs::write(
        th_dir.join("guard_mode.json"),
        r#"{"mode":"approve","max_order_value_paise":500000,"approval_ttl_secs":60,"updated_at_epoch_ms":1}"#,
    )
    .unwrap();

    let mut console = Command::new(&bin)
        .env("USERPROFILE", fake_home)
        .env("HOME", fake_home)
        .env("TAPEHELM_KITE_BIN", &mk)
        .env("TAPEHELM_CONSOLE_FILE", &disc_path)
        .args([
            "up",
            "--port",
            "0",
            "--mock",
            "--no-open",
            "--wal",
            wal_path.to_str().unwrap(),
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let mut stdout = BufReader::new(console.stdout.take().unwrap());
    let mut line = String::new();
    stdout.read_line(&mut line).unwrap();
    let (base_url, token) = line
        .split_whitespace()
        .find(|s| s.starts_with("http://127.0.0.1:"))
        .and_then(|u| u.split_once("/#token="))
        .map(|(b, t)| (b.to_owned(), t.to_owned()))
        .expect("missing console URL");

    let client = reqwest::Client::new();

    // 1. Pre-queue risk gates (SEBI naked MARKET, fat-finger cap exceeded, unknown price) fail closed BEFORE queueing.
    for (args, expected_rule) in [
        (
            vec!["kite", "orders", "place", "--exchange", "NSE", "--tradingsymbol", "INFY", "--transaction-type", "BUY", "--quantity", "1", "--order-type", "MARKET", "--confirm", "--json"],
            "SEBI_NAKED_MARKET_BLOCKED",
        ),
        (
            vec!["kite", "orders", "place", "--exchange", "NSE", "--tradingsymbol", "INFY", "--transaction-type", "BUY", "--quantity", "10", "--order-type", "LIMIT", "--price", "1500", "--confirm", "--json"],
            "MAX_ORDER_VALUE_EXCEEDED",
        ),
        (
            vec!["kite", "orders", "place", "--exchange", "NSE", "--tradingsymbol", "NOQUOTE", "--transaction-type", "BUY", "--quantity", "1", "--order-type", "MARKET", "--market-protection", "-1", "--confirm", "--json"],
            "ORDER_VALUE_UNKNOWN_BLOCKED",
        ),
    ] {
        let bin_c = bin.clone();
        let mk_c = mk.clone();
        let fh_c = fake_home.to_path_buf();
        let dc_c = disc_path.clone();
        let out = tokio::task::spawn_blocking(move || {
            Command::new(bin_c)
                .env("USERPROFILE", &fh_c)
                .env("HOME", &fh_c)
                .env("TAPEHELM_KITE_BIN", &mk_c)
                .env("TAPEHELM_CONSOLE_FILE", &dc_c)
                .env("MOCK_KITE_CONFIRM_TRIPWIRE", "1")
                .args(&args)
                .output()
                .unwrap()
        })
        .await
        .unwrap();
        assert_eq!(out.status.code(), Some(2), "expected exit 2 for {expected_rule}");
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(v["rule"], expected_rule, "got {v}");
        assert_eq!(v["real_kite_spawns"], 0);
    }

    // Confirm zero approvals were queued by those pre-queue rejections.
    let list0: Value = client
        .get(format!("{base_url}/api/approvals"))
        .header("X-Tapehelm-Token", &token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(list0["approvals"].as_array().unwrap().len(), 0);

    // 2. Code isolation check: POST /api/approvals and GET /status NEVER include `code`.
    let created: Value = client
        .post(format!("{base_url}/api/approvals"))
        .header("X-Tapehelm-Token", &token)
        .json(&json!({
            "argv": ["orders", "cancel", "999", "--confirm"],
            "command_family": "orders",
            "ttl_secs": 60
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(created.get("code").is_none(), "POST /api/approvals leaked code: {created}");
    let created_id = created["id"].as_str().unwrap().to_owned();
    let created_sha = created["payload_sha256"].as_str().unwrap().to_owned();
    let st_val: Value = client
        .get(format!("{base_url}/api/approvals/{created_id}/status"))
        .header("X-Tapehelm-Token", &token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(st_val.get("code").is_none(), "GET /status leaked code: {st_val}");

    // Non-TTY `tapehelm approve` MUST fail with exit 2 + TTY_REQUIRED.
    let bin_tty = bin.clone();
    let dc_tty = disc_path.clone();
    let id_tty = created_id.clone();
    let non_tty = tokio::task::spawn_blocking(move || {
        let mut child = Command::new(bin_tty)
            .env("TAPEHELM_CONSOLE_FILE", &dc_tty)
            .args(["approve", &id_tty, "--json"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        {
            use std::io::Write;
            let mut stdin = child.stdin.take().unwrap();
            writeln!(stdin, "ABCD").unwrap();
        }
        child.wait_with_output().unwrap()
    })
    .await
    .unwrap();
    assert_eq!(non_tty.status.code(), Some(2));
    let ntv: Value = serde_json::from_slice(&non_tty.stdout).unwrap();
    assert_eq!(ntv["error"], "TTY_REQUIRED");

    // Wrong code -> 403; valid code + tampered hash claim -> 403.
    let wrong_resp = client
        .post(format!("{base_url}/api/approvals/{created_id}/approve"))
        .header("X-Tapehelm-Token", &token)
        .json(&json!({ "code": "0000", "decided_by": "console_ui" }))
        .send()
        .await
        .unwrap();
    assert_eq!(wrong_resp.status(), reqwest::StatusCode::FORBIDDEN);

    let list_c: Value = client
        .get(format!("{base_url}/api/approvals"))
        .header("X-Tapehelm-Token", &token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let valid_code = list_c["approvals"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == created_id)
        .unwrap()["code"]
        .as_str()
        .unwrap()
        .to_owned();
    let ok_app = client
        .post(format!("{base_url}/api/approvals/{created_id}/approve"))
        .header("X-Tapehelm-Token", &token)
        .json(&json!({ "code": valid_code, "decided_by": "console_ui" }))
        .send()
        .await
        .unwrap();
    assert!(ok_app.status().is_success());

    let bad_claim = client
        .post(format!("{base_url}/api/approvals/{created_id}/claim"))
        .header("X-Tapehelm-Token", &token)
        .json(&json!({ "payload_sha256": "deadbeef" }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_claim.status(), reqwest::StatusCode::FORBIDDEN);

    let good_claim = client
        .post(format!("{base_url}/api/approvals/{created_id}/claim"))
        .header("X-Tapehelm-Token", &token)
        .json(&json!({ "payload_sha256": created_sha }))
        .send()
        .await
        .unwrap();
    assert!(good_claim.status().is_success());

    // Replay claim MUST fail with APPROVAL_ALREADY_CONSUMED.
    let replay_claim = client
        .post(format!("{base_url}/api/approvals/{created_id}/claim"))
        .header("X-Tapehelm-Token", &token)
        .json(&json!({ "payload_sha256": created_sha }))
        .send()
        .await
        .unwrap();
    assert_eq!(replay_claim.status(), reqwest::StatusCode::CONFLICT);
    let rcv: Value = replay_claim.json().await.unwrap();
    assert_eq!(rcv["error"], "APPROVAL_ALREADY_CONSUMED");

    // 3. Full live-approved E2E path: `tapehelm kite` queues -> human approves -> mock-kite executes once -> exit 0.
    let bin_ok = bin.clone();
    let mk_ok = mk.clone();
    let fh_ok = fake_home.to_path_buf();
    let dc_ok = disc_path.clone();
    let exec_task = tokio::task::spawn_blocking(move || {
        Command::new(bin_ok)
            .env("USERPROFILE", &fh_ok)
            .env("HOME", &fh_ok)
            .env("TAPEHELM_KITE_BIN", &mk_ok)
            .env("TAPEHELM_CONSOLE_FILE", &dc_ok)
            .env_remove("MOCK_KITE_CONFIRM_TRIPWIRE")
            .args([
                "kite",
                "orders",
                "place",
                "--exchange",
                "NSE",
                "--tradingsymbol",
                "INFY",
                "--transaction-type",
                "BUY",
                "--quantity",
                "2",
                "--order-type",
                "LIMIT",
                "--price",
                "1500",
                "--product",
                "MIS",
                "--confirm",
                "--json",
            ])
            .output()
            .unwrap()
    });

    // Wait for pending approval to appear and approve it with its 4-char code.
    let mut approved_id = None;
    for _ in 0..40 {
        let lv: Value = client
            .get(format!("{base_url}/api/approvals"))
            .header("X-Tapehelm-Token", &token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if let Some(p) = lv["approvals"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["status"] == "pending")
        {
            let pid = p["id"].as_str().unwrap().to_owned();
            let pcode = p["code"].as_str().unwrap().to_owned();
            let ar = client
                .post(format!("{base_url}/api/approvals/{pid}/approve"))
                .header("X-Tapehelm-Token", &token)
                .json(&json!({ "code": pcode, "decided_by": "console_ui" }))
                .send()
                .await
                .unwrap();
            assert!(ar.status().is_success());
            approved_id = Some(pid);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let approved_id = approved_id.expect("pending approval never appeared");
    let exec_out = exec_task.await.unwrap();
    assert_eq!(
        exec_out.status.code(),
        Some(0),
        "approved mock-kite execution failed: stderr={}",
        String::from_utf8_lossy(&exec_out.stderr)
    );
    let st_done: Value = client
        .get(format!("{base_url}/api/approvals/{approved_id}/status"))
        .header("X-Tapehelm-Token", &token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(st_done["status"], "executed");

    // 4. Reject path: `tapehelm kite` queues -> human rejects -> exit 2 + HUMAN_REJECTED + 0 live spawns.
    let bin_rej = bin.clone();
    let mk_rej = mk.clone();
    let fh_rej = fake_home.to_path_buf();
    let dc_rej = disc_path.clone();
    let rej_task = tokio::task::spawn_blocking(move || {
        Command::new(bin_rej)
            .env("USERPROFILE", &fh_rej)
            .env("HOME", &fh_rej)
            .env("TAPEHELM_KITE_BIN", &mk_rej)
            .env("TAPEHELM_CONSOLE_FILE", &dc_rej)
            .env("MOCK_KITE_CONFIRM_TRIPWIRE", "1")
            .args([
                "kite",
                "orders",
                "place",
                "--exchange",
                "NSE",
                "--tradingsymbol",
                "INFY",
                "--transaction-type",
                "BUY",
                "--quantity",
                "1",
                "--order-type",
                "LIMIT",
                "--price",
                "1500",
                "--product",
                "MIS",
                "--confirm",
                "--json",
            ])
            .output()
            .unwrap()
    });

    for _ in 0..40 {
        let lv: Value = client
            .get(format!("{base_url}/api/approvals"))
            .header("X-Tapehelm-Token", &token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if let Some(p) = lv["approvals"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["status"] == "pending")
        {
            let pid = p["id"].as_str().unwrap().to_owned();
            let rr = client
                .post(format!("{base_url}/api/approvals/{pid}/reject"))
                .header("X-Tapehelm-Token", &token)
                .json(&json!({ "reason": "wrong strike", "decided_by": "console_ui" }))
                .send()
                .await
                .unwrap();
            assert!(rr.status().is_success());
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let rej_out = rej_task.await.unwrap();
    assert_eq!(rej_out.status.code(), Some(2));
    let rv: Value = serde_json::from_slice(&rej_out.stdout).unwrap();
    assert_eq!(rv["rule"], "HUMAN_REJECTED");
    assert_eq!(rv["real_kite_spawns"], 0);

    let _ = console.kill();
    let _ = console.wait();
}
#[test]
fn phase3_init_wires_dual_antigravity_dirs_and_passes_guard_test() {
    let bin = tapehelm_bin();
    let tmp = TempDir::new().unwrap();
    let fake_home = tmp.path();
    let ws = tmp.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(fake_home.join(".gemini").join("config")).unwrap();
    std::fs::create_dir_all(fake_home.join(".gemini").join("antigravity")).unwrap();

    let out = Command::new(&bin)
        .env("USERPROFILE", fake_home)
        .env("HOME", fake_home)
        .args([
            "init",
            "--client",
            "auto",
            "--no-path-edit",
            "--home",
            fake_home.to_str().unwrap(),
            "--workspace",
            ws.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "init failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["ok"], true);
    assert_eq!(v["status"], "PROTECTED");
    assert_eq!(v["mode"], "paper");
    assert_eq!(v["guard_test_passed"], true);
    assert!(fake_home.join(".gemini").join("config").join("mcp_config.json").is_file());
    assert!(fake_home.join(".gemini").join("antigravity").join("mcp_config.json").is_file());

    // Non-TTY `tapehelm init --mode approve` MUST fail closed with exit 2 and TTY_REQUIRED.
    let bad_approve = Command::new(&bin)
        .env("USERPROFILE", fake_home)
        .env("HOME", fake_home)
        .args([
            "init",
            "--mode",
            "approve",
            "--no-path-edit",
            "--home",
            fake_home.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(bad_approve.status.code(), Some(2));
    let bad_err = String::from_utf8_lossy(&bad_approve.stderr);
    assert!(bad_err.contains("TTY_REQUIRED"), "stderr={bad_err}");

    // Non-TTY plain `tapehelm init` (non-JSON) defaults strictly to `mode: paper` without hanging on stdin.
    let plain_init = Command::new(&bin)
        .env("USERPROFILE", fake_home)
        .env("HOME", fake_home)
        .args([
            "init",
            "--client",
            "antigravity",
            "--no-path-edit",
            "--home",
            fake_home.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        plain_init.status.success(),
        "plain init failed: stdout={} stderr={}",
        String::from_utf8_lossy(&plain_init.stdout),
        String::from_utf8_lossy(&plain_init.stderr)
    );
    let plain_txt = String::from_utf8_lossy(&plain_init.stdout);
    assert!(plain_txt.contains("mode: paper"), "stdout={plain_txt}");
}

#[test]
fn v050_readonly_mode_auto_recap_and_approve_watch_tty_lock() {
    let bin = tapehelm_bin();
    let mk = mock_kite_bin();
    let tmp = TempDir::new().unwrap();
    let fake_home = tmp.path();
    let missing_console = tmp.path().join("no_console.json");

    // 1. Switch to `readonly` mode cleanly (no TTY lock needed for stricter lockdown).
    let ro = Command::new(&bin)
        .env("USERPROFILE", fake_home)
        .env("HOME", fake_home)
        .args(["mode", "readonly", "--json"])
        .output()
        .unwrap();
    assert!(ro.status.success(), "stderr={}", String::from_utf8_lossy(&ro.stderr));
    let ro_v: Value = serde_json::from_slice(&ro.stdout).unwrap();
    assert_eq!(ro_v["mode"], "readonly");

    // 2. In `readonly` mode, `tapehelm kite orders place ... --confirm` MUST be hard-blocked
    //    with READ_ONLY_MODE_BLOCKED, paper=false, real_kite_spawns=0.
    let blk = Command::new(&bin)
        .env("USERPROFILE", fake_home)
        .env("HOME", fake_home)
        .env("TAPEHELM_KITE_BIN", &mk)
        .env("MOCK_KITE_CONFIRM_TRIPWIRE", "1")
        .env("TAPEHELM_CONSOLE_FILE", &missing_console)
        .args([
            "kite",
            "orders",
            "place",
            "--exchange",
            "NSE",
            "--tradingsymbol",
            "INFY",
            "--transaction-type",
            "BUY",
            "--order-type",
            "MARKET",
            "--quantity",
            "1",
            "--market-protection",
            "-1",
            "--confirm",
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(blk.status.code(), Some(2));
    let blk_v: Value = serde_json::from_slice(&blk.stdout).unwrap();
    assert_eq!(blk_v["verdict"], "BLOCKED");
    assert_eq!(blk_v["rule"], "READ_ONLY_MODE_BLOCKED");
    assert_eq!(blk_v["paper"], false);
    assert_eq!(blk_v["real_kite_spawns"], 0);

    // 3. Expired `approve` guard_mode.json MUST auto-recap back to `paper` with AUTO_RECAPPED_EXPIRED.
    let gm_path = fake_home.join(".tapehelm").join("guard_mode.json");
    std::fs::create_dir_all(gm_path.parent().unwrap()).unwrap();
    std::fs::write(
        &gm_path,
        json!({
            "mode": "approve",
            "max_order_value_paise": 2_500_000,
            "approval_ttl_secs": 60,
            "expires_at_epoch_ms": 1_000_000_000_i64,
            "revert_to_mode": "paper",
            "updated_at_epoch_ms": 999_940_000_i64
        })
        .to_string(),
    )
    .unwrap();
    let recap = Command::new(&bin)
        .env("USERPROFILE", fake_home)
        .env("HOME", fake_home)
        .args(["mode", "--json"])
        .output()
        .unwrap();
    assert!(recap.status.success());
    let recap_v: Value = serde_json::from_slice(&recap.stdout).unwrap();
    assert_eq!(recap_v["mode"], "paper");
    assert_eq!(recap_v["last_audit_note"], "AUTO_RECAPPED_EXPIRED");
    assert!(recap_v["expires_at_epoch_ms"].is_null());

    // 4. Non-TTY `tapehelm approve --watch` MUST fail closed with exit 2 and TTY_REQUIRED.
    let watch_out = Command::new(&bin)
        .env("USERPROFILE", fake_home)
        .env("HOME", fake_home)
        .args(["approve", "--watch", "--json"])
        .output()
        .unwrap();
    assert_eq!(watch_out.status.code(), Some(2));
    let w_v: Value = serde_json::from_slice(&watch_out.stdout).unwrap();
    assert_eq!(w_v["error"], "TTY_REQUIRED");
}

#[test]
fn phase3_shield_on_shim_no_recursion_and_shield_off() {
    let bin = tapehelm_bin();
    let mk = mock_kite_bin();
    let tmp = TempDir::new().unwrap();
    let fake_home = tmp.path();
    let no_console = tmp.path().join("no_console_shield.json");

    // 1. Enable shield with --no-path-edit (isolated temp home, zero registry/profile edits).
    let on = Command::new(&bin)
        .env("USERPROFILE", fake_home)
        .env("HOME", fake_home)
        .args([
            "shield",
            "on",
            "--kite-bin",
            mk.to_str().unwrap(),
            "--no-path-edit",
            "--home",
            fake_home.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        on.status.success(),
        "shield on failed: stderr={}",
        String::from_utf8_lossy(&on.stderr)
    );
    let on_val: Value = serde_json::from_slice(&on.stdout).unwrap();
    assert_eq!(on_val["enabled"], true);
    let shim_path = PathBuf::from(on_val["shim_path"].as_str().unwrap());
    assert!(shim_path.is_file());

    // 2. `shield status --json` reports enabled + real_kite_exists.
    let st = Command::new(&bin)
        .env("USERPROFILE", fake_home)
        .env("HOME", fake_home)
        .args(["shield", "status", "--home", fake_home.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert!(st.status.success());
    let st_val: Value = serde_json::from_slice(&st.stdout).unwrap();
    assert_eq!(st_val["enabled"], true);
    assert_eq!(st_val["real_kite_exists"], true);
    assert_eq!(st_val["active_mode"], "paper");

    // 3. Invoke generated shim with `--confirm` -> intercepted in paper mode (zero recursion, exit 0).
    let mut shim_cmd = if cfg!(windows) {
        let mut c = Command::new("cmd");
        c.args(["/C", shim_path.to_str().unwrap()]);
        c
    } else {
        Command::new(&shim_path)
    };
    let shim_out = shim_cmd
        .env("USERPROFILE", fake_home)
        .env("HOME", fake_home)
        .env("TAPEHELM_CONSOLE_FILE", &no_console)
        .env("MOCK_KITE_CONFIRM_TRIPWIRE", "1")
        .args([
            "orders",
            "place",
            "--symbol",
            "INFY",
            "--exchange",
            "NSE",
            "--side",
            "BUY",
            "--qty",
            "10",
            "--order-type",
            "MARKET",
            "--market-protection",
            "-1",
            "--confirm",
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(
        shim_out.status.code(),
        Some(0),
        "shim failed: stdout={} stderr={}",
        String::from_utf8_lossy(&shim_out.stdout),
        String::from_utf8_lossy(&shim_out.stderr)
    );
    let sv: Value = serde_json::from_slice(&shim_out.stdout).unwrap();
    assert_eq!(sv["paper"], true);
    assert_eq!(sv["intercepted_by"], "tapehelm");
    assert_eq!(sv["live_confirm_blocked"], true);

    // 4. Recursion guard: TAPEHELM_SHIELD_DEPTH=1 fails closed immediately with SHIELD_RECURSION_BLOCKED.
    let rec = Command::new(&bin)
        .env("TAPEHELM_SHIELD_DEPTH", "1")
        .args(["kite", "doctor"])
        .output()
        .unwrap();
    assert_eq!(rec.status.code(), Some(2));
    let rv: Value = serde_json::from_slice(&rec.stdout).unwrap();
    assert_eq!(rv["rule"], "SHIELD_RECURSION_BLOCKED");

    // 5. `shield off --no-path-edit` removes shim & shield.json cleanly.
    let off = Command::new(&bin)
        .env("USERPROFILE", fake_home)
        .env("HOME", fake_home)
        .args(["shield", "off", "--no-path-edit", "--home", fake_home.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert!(off.status.success());
    let off_val: Value = serde_json::from_slice(&off.stdout).unwrap();
    assert_eq!(off_val["enabled"], false);
    assert_eq!(off_val["shim_removed"], true);
    assert!(!shim_path.exists());
}
