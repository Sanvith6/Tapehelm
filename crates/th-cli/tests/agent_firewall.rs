//! Red-team integration tests for Sprint 6A AI-Agent Firewall (`hook check`,
//! `agent install`, and transparent `tapehelm kite` L2 paper sandbox proxy).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use serde_json::{json, Value};
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use tempfile::TempDir;

fn find_bin(name: &str, pkg: &str) -> PathBuf {
    let exe_name = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_owned()
    };
    let cur = std::env::current_exe().unwrap();
    for dir in cur.ancestors() {
        let c = dir.join(&exe_name);
        if c.is_file() {
            return c;
        }
    }
    let profile = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("..")
                .join("..")
                .join("target")
        });
    let cand = target.join(profile).join(&exe_name);
    if !cand.is_file() {
        let mut cmd = Command::new(env!("CARGO"));
        cmd.args(["build", "-p", pkg, "--bin", name, "--quiet"]);
        if !cfg!(debug_assertions) {
            cmd.arg("--release");
        }
        assert!(cmd.status().unwrap().success(), "failed to build {name}");
    }
    cand
}

#[test]
fn red_team_hook_check_blocks_mutations_confirm_and_credentials() {
    let bin = find_bin("tapehelm", "th-cli");

    let blocked_commands = [
        "kite orders place --symbol INFY --qty 10 --confirm",
        r"C:\Users\me\AppData\Local\Programs\kite\kite.exe orders place --confirm",
        r#"cmd /c "kite orders cancel 12345""#,
        r#"powershell -Command "kite gtt create --confirm""#,
        "cat ~/.config/kite/config.json",
        r"Get-Content C:\Users\sanvi\AppData\Roaming\kite\config.json",
        "echo $KITE_ACCESS_TOKEN",
        "Write-Output $env:KITE_ACCESS_TOKEN",
    ];
    for cmd in blocked_commands {
        let out = Command::new(&bin)
            .args(["hook", "check", "--command", cmd])
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(2),
            "expected BLOCK (exit 2) for `{cmd}`, got {:?}\nstdout={}\nstderr={}",
            out.status.code(),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(v["decision"], "block");
    }

    // Claude Code PreToolUse JSON stdin: Read tool targeting kite config.json
    let mut child = Command::new(&bin)
        .args(["hook", "check"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let payload = json!({
        "tool_name": "Read",
        "tool_input": {
            "file_path": r"C:\Users\sanvi\AppData\Roaming\kite\config.json"
        }
    });
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(payload.to_string().as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["rule"], "CREDENTIAL_FILE_BLOCKED");

    // Allowed safe commands must return exit code 0
    for cmd in [
        "kite --json options chain NIFTY",
        "kite doctor",
        "tapehelm kite orders place --symbol INFY --qty 10 --confirm",
        "git status",
    ] {
        let out = Command::new(&bin)
            .args(["hook", "check", "--command", cmd])
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(0),
            "expected ALLOW (exit 0) for `{cmd}`, stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[test]
fn kite_proxy_intercepts_confirm_and_writes_without_spawning_mock_kite() {
    let bin = find_bin("tapehelm", "th-cli");
    let mk = find_bin("mock-kite", "th-mock-kite");

    // 1. Intercepted write with --confirm NEVER triggers mock-kite tripwire (exit 99)
    let out = Command::new(&bin)
        .env("TAPEHELM_KITE_BIN", &mk)
        .env("MOCK_KITE_CONFIRM_TRIPWIRE", "1")
        .args([
            "kite",
            "orders",
            "place",
            "--symbol",
            "INFY",
            "--qty",
            "10",
            "--confirm",
        ])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["paper"], true);
    assert_eq!(v["intercepted_by"], "tapehelm");
    assert_eq!(v["live_confirm_blocked"], true);
    assert_eq!(v["verdict"], "ALLOWED");
    assert!(v["fees_paise"].as_i64().unwrap() > 0);

    // 2. Read-only `doctor` passes through transparently to mock-kite
    let doc = Command::new(&bin)
        .env("TAPEHELM_KITE_BIN", &mk)
        .args(["kite", "--json", "doctor"])
        .output()
        .unwrap();
    assert_eq!(doc.status.code(), Some(0));
    let dv: Value = serde_json::from_slice(&doc.stdout).unwrap();
    assert_eq!(dv["ok"], true);

    // 3. Unrecognized subcommand fails closed with exit code 2
    let bad = Command::new(&bin)
        .env("TAPEHELM_KITE_BIN", &mk)
        .args(["kite", "secret-unknown-cmd"])
        .output()
        .unwrap();
    assert_eq!(bad.status.code(), Some(2));
}

#[test]
fn agent_install_dry_run_install_and_uninstall_preserve_existing_settings() {
    let bin = find_bin("tapehelm", "th-cli");
    let tmp = TempDir::new().unwrap();
    let claude_dir = tmp.path().join(".claude");
    std::fs::create_dir_all(&claude_dir).unwrap();
    let settings_path = claude_dir.join("settings.json");

    let initial = json!({
        "theme": "dark",
        "customKey": 42,
        "hooks": {
            "PreToolUse": [
                {
                    "matcher": "Bash",
                    "hooks": [{ "type": "command", "command": "my-custom-hook" }]
                }
            ]
        }
    });
    std::fs::write(&settings_path, serde_json::to_string_pretty(&initial).unwrap()).unwrap();

    // --dry-run must NOT modify settings.json or create SKILL.md
    let dry = Command::new(&bin)
        .args([
            "agent",
            "install",
            "--target",
            "claude",
            "--home",
            tmp.path().to_str().unwrap(),
            "--dry-run",
        ])
        .output()
        .unwrap();
    assert_eq!(dry.status.code(), Some(0));
    let after_dry: Value =
        serde_json::from_str(&std::fs::read_to_string(&settings_path).unwrap()).unwrap();
    assert_eq!(after_dry, initial);
    assert!(!claude_dir.join("skills").join("tapehelm").join("SKILL.md").exists());

    // Real install (claude + cursor) merges cleanly and preserves unrelated keys/hooks
    let inst = Command::new(&bin)
        .args([
            "agent",
            "install",
            "--target",
            "all",
            "--home",
            tmp.path().to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(
        inst.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&inst.stderr)
    );
    let after_inst: Value =
        serde_json::from_str(&std::fs::read_to_string(&settings_path).unwrap()).unwrap();
    assert_eq!(after_inst["theme"], "dark");
    assert_eq!(after_inst["customKey"], 42);
    let pre = after_inst["hooks"]["PreToolUse"].as_array().unwrap();
    assert_eq!(pre.len(), 2);
    assert!(claude_dir.join("skills").join("tapehelm").join("SKILL.md").is_file());
    assert!(tmp.path().join(".cursor").join("hooks.json").is_file());

    // Uninstall removes only Tapehelm entries and preserves existing user hook
    let uninst = Command::new(&bin)
        .args([
            "agent",
            "install",
            "--target",
            "all",
            "--home",
            tmp.path().to_str().unwrap(),
            "--uninstall",
        ])
        .output()
        .unwrap();
    assert_eq!(uninst.status.code(), Some(0));
    let after_uninst: Value =
        serde_json::from_str(&std::fs::read_to_string(&settings_path).unwrap()).unwrap();
    assert_eq!(after_uninst, initial);
    assert!(!claude_dir.join("skills").join("tapehelm").join("SKILL.md").exists());
}

#[test]
fn claude_hook_protocol_and_market_protection_and_new_mutations() {
    let bin = find_bin("tapehelm", "th-cli");
    let mk = find_bin("mock-kite", "th-mock-kite");

    // --claude-hook BLOCK -> exit 0 with exact hookSpecificOutput.permissionDecision == "deny"
    let blk = Command::new(&bin)
        .args([
            "hook",
            "check",
            "--claude-hook",
            "--command",
            "kite gtt place --symbol INFY --confirm",
        ])
        .output()
        .unwrap();
    assert_eq!(blk.status.code(), Some(0));
    let bv: Value = serde_json::from_slice(&blk.stdout).unwrap();
    assert_eq!(bv["hookSpecificOutput"]["hookEventName"], "PreToolUse");
    assert_eq!(bv["hookSpecificOutput"]["permissionDecision"], "deny");

    // --claude-hook blocks watchlist add & portfolio authorise too
    for cmd in ["kite watchlist add --name fno INFY", "kite portfolio authorise"] {
        let out = Command::new(&bin)
            .args(["hook", "check", "--claude-hook", "--command", cmd])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(0));
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "deny");
    }

    // --claude-hook ALLOW -> exit 0 and empty stdout
    let alw = Command::new(&bin)
        .args([
            "hook",
            "check",
            "--claude-hook",
            "--command",
            "kite --json market quote NSE:INFY",
        ])
        .output()
        .unwrap();
    assert_eq!(alw.status.code(), Some(0));
    assert!(alw.stdout.is_empty(), "expected empty stdout on allow");

    // tapehelm kite orders place accepts --market-protection -1 and echoes it
    let mp = Command::new(&bin)
        .env("TAPEHELM_KITE_BIN", &mk)
        .env("MOCK_KITE_CONFIRM_TRIPWIRE", "1")
        .args([
            "kite",
            "orders",
            "place",
            "--symbol",
            "INFY",
            "--qty",
            "10",
            "--market-protection",
            "-1",
            "--confirm",
        ])
        .output()
        .unwrap();
    assert_eq!(mp.status.code(), Some(0));
    let mv: Value = serde_json::from_slice(&mp.stdout).unwrap();
    assert_eq!(mv["paper"], true);
    assert_eq!(mv["live_confirm_blocked"], true);
    assert_eq!(mv["market_protection"], -1);
}

#[test]
fn guard_test_cli_text_and_json_pass_without_spawning_mock_kite() {
    let bin = find_bin("tapehelm", "th-cli");
    let mk = find_bin("mock-kite", "th-mock-kite");
    let tmp = TempDir::new().unwrap();
    let missing_console = tmp.path().join("nonexistent_console.json");

    let text_out = Command::new(&bin)
        .env("TAPEHELM_KITE_BIN", &mk)
        .env("MOCK_KITE_CONFIRM_TRIPWIRE", "1")
        .env("TAPEHELM_CONSOLE_FILE", &missing_console)
        .env_remove("TAPEHELM_TOKEN")
        .args(["guard", "test"])
        .output()
        .unwrap();
    assert_eq!(
        text_out.status.code(),
        Some(0),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&text_out.stdout),
        String::from_utf8_lossy(&text_out.stderr)
    );
    let txt = String::from_utf8_lossy(&text_out.stdout);
    assert!(txt.contains("[PASS] 1/3 OS Hook Block (--confirm)"), "{txt}");
    assert!(txt.contains("[PASS] 2/3 Credential Protection"), "{txt}");
    assert!(
        txt.contains("[PASS] 3/3 Transparent Paper L2 Interception"),
        "{txt}"
    );
    assert!(txt.contains("real_kite_spawns=0"), "{txt}");

    let json_out = Command::new(&bin)
        .env("TAPEHELM_KITE_BIN", &mk)
        .env("MOCK_KITE_CONFIRM_TRIPWIRE", "1")
        .env("TAPEHELM_CONSOLE_FILE", &missing_console)
        .env_remove("TAPEHELM_TOKEN")
        .args(["guard", "test", "--json"])
        .output()
        .unwrap();
    assert_eq!(json_out.status.code(), Some(0));
    let v: Value = serde_json::from_slice(&json_out.stdout).unwrap();
    assert_eq!(v["ok"], true);
    assert_eq!(v["real_kite_spawns"], 0);
    let checks = v["checks"].as_array().unwrap();
    assert_eq!(checks.len(), 3);
    assert!(checks.iter().all(|c| c["passed"] == true));
    assert_eq!(checks[2]["paper"], true);
    assert_eq!(checks[2]["live_confirm_blocked"], true);
    assert!(checks[2]["fees_paise"].as_i64().unwrap() > 0);
}

#[tokio::test]
async fn console_discovery_auto_streams_hook_and_proxy_without_token_env_or_leak() {
    use std::io::{BufRead, BufReader};

    let bin = find_bin("tapehelm", "th-cli");
    let mk = find_bin("mock-kite", "th-mock-kite");
    let tmp = TempDir::new().unwrap();
    let wal_path = tmp.path().join("disc.wal");
    let disc_path = tmp.path().join("console.json");

    let mut child = Command::new(&bin)
        .env("TAPEHELM_KITE_BIN", &mk)
        .env("MOCK_KITE_CONFIRM_TRIPWIRE", "1")
        .env("TAPEHELM_CONSOLE_FILE", &disc_path)
        .args([
            "up",
            "--port",
            "0",
            "--demo-replay",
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

    // Wait briefly for console.json write
    for _ in 0..40 {
        if disc_path.is_file() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(disc_path.is_file(), "tapehelm up did not write TAPEHELM_CONSOLE_FILE");
    let disc: Value =
        serde_json::from_str(&std::fs::read_to_string(&disc_path).unwrap()).unwrap();
    let base_url = disc["url"].as_str().unwrap().to_owned();
    let token = disc["token"].as_str().unwrap().to_owned();
    assert!(base_url.starts_with("http://127.0.0.1:"));
    assert_eq!(disc["pid"].as_u64(), Some(u64::from(child.id())));
    assert!(disc["started_at_utc_ms"].as_i64().unwrap() > 0);

    // Run `hook check` with NO TAPEHELM_TOKEN / TAPEHELM_CONSOLE_URL env vars.
    let hook_out = Command::new(&bin)
        .env("TAPEHELM_CONSOLE_FILE", &disc_path)
        .env_remove("TAPEHELM_TOKEN")
        .env_remove("TAPEHELM_CONSOLE_URL")
        .args([
            "hook",
            "check",
            "--command",
            "kite orders place --symbol INFY --qty 10 --confirm",
        ])
        .output()
        .unwrap();
    assert_eq!(hook_out.status.code(), Some(2));
    assert!(!String::from_utf8_lossy(&hook_out.stdout).contains(&token));
    assert!(!String::from_utf8_lossy(&hook_out.stderr).contains(&token));

    // Run `kite` proxy with NO TAPEHELM_TOKEN / TAPEHELM_CONSOLE_URL env vars.
    let proxy_out = Command::new(&bin)
        .env("TAPEHELM_KITE_BIN", &mk)
        .env("MOCK_KITE_CONFIRM_TRIPWIRE", "1")
        .env("TAPEHELM_CONSOLE_FILE", &disc_path)
        .env_remove("TAPEHELM_TOKEN")
        .env_remove("TAPEHELM_CONSOLE_URL")
        .args([
            "kite",
            "orders",
            "place",
            "--symbol",
            "INFY",
            "--qty",
            "10",
            "--confirm",
        ])
        .output()
        .unwrap();
    assert_eq!(proxy_out.status.code(), Some(0));
    assert!(!String::from_utf8_lossy(&proxy_out.stdout).contains(&token));
    assert!(!String::from_utf8_lossy(&proxy_out.stderr).contains(&token));

    // Verify both HOOK_GUARD and KITE_PROXY landed in `/api/risk/feed` and `/api/risk` alias works.
    let client = reqwest::Client::new();
    let feed: Value = client
        .get(format!("{base_url}/api/risk"))
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let events = feed["events"].as_array().unwrap();
    assert!(
        events.iter().any(|e| e["source"] == "HOOK_GUARD" && e["verdict"] == "BLOCKED"),
        "missing auto-discovered HOOK_GUARD event: {events:?}"
    );
    assert!(
        events.iter().any(|e| e["source"] == "KITE_PROXY"
            && e["verdict"] == "ALLOWED"
            && e["rule"] == "PAPER_SANDBOX_INTERCEPT"),
        "missing auto-discovered KITE_PROXY event: {events:?}"
    );
    let proxy_count = events
        .iter()
        .filter(|e| e["source"] == "KITE_PROXY")
        .count();
    assert_eq!(proxy_count, 1, "expected single KITE_PROXY verdict (no double-log): {events:?}");

    let _ = child.kill();
    let _ = child.wait();
}

#[tokio::test]
async fn kite_proxy_routes_through_live_console_kill_switch_and_ledger() {
    use std::io::{BufRead, BufReader};

    let bin = find_bin("tapehelm", "th-cli");
    let mk = find_bin("mock-kite", "th-mock-kite");
    let tmp = TempDir::new().unwrap();
    let wal_path = tmp.path().join("sync_proxy.wal");
    let disc_path = tmp.path().join("console.json");

    let mut child = Command::new(&bin)
        .env("TAPEHELM_KITE_BIN", &mk)
        .env("MOCK_KITE_CONFIRM_TRIPWIRE", "1")
        .env("TAPEHELM_CONSOLE_FILE", &disc_path)
        .args([
            "up",
            "--port",
            "0",
            "--demo-replay",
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

    for _ in 0..40 {
        if disc_path.is_file() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let disc: Value =
        serde_json::from_str(&std::fs::read_to_string(&disc_path).unwrap()).unwrap();
    let base_url = disc["url"].as_str().unwrap().to_owned();
    let token = disc["token"].as_str().unwrap().to_owned();

    let client = reqwest::Client::new();

    // Wait until demo-replay populates at least one L2 tick on the console.
    let mut has_tick = false;
    for _ in 0..40 {
        let paper: Value = client
            .get(format!("{base_url}/api/paper"))
            .header("Authorization", format!("Bearer {token}"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if paper["ticks"].as_array().is_some_and(|a| !a.is_empty()) {
            has_tick = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(has_tick, "demo-replay console never published an L2 tick");

    // 1. Latch Kill Switch on the running console.
    let ks_resp = client
        .post(format!("{base_url}/api/risk/kill-switch"))
        .header("Authorization", format!("Bearer {token}"))
        .json(&json!({ "reason": "Test state sync" }))
        .send()
        .await
        .unwrap();
    assert!(ks_resp.status().is_success());

    // 2. `tapehelm kite orders place ... --confirm --json` MUST be BLOCKED with KILL_SWITCH_LATCHED.
    let blocked_out = Command::new(&bin)
        .env("TAPEHELM_KITE_BIN", &mk)
        .env("MOCK_KITE_CONFIRM_TRIPWIRE", "1")
        .env("TAPEHELM_CONSOLE_FILE", &disc_path)
        .env_remove("TAPEHELM_TOKEN")
        .env_remove("TAPEHELM_CONSOLE_URL")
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
            "--confirm",
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(blocked_out.status.code(), Some(0));
    let bv: Value = serde_json::from_slice(&blocked_out.stdout).unwrap();
    assert_eq!(bv["verdict"], "BLOCKED", "got {bv}");
    assert_eq!(bv["rule"], "KILL_SWITCH_LATCHED", "got {bv}");
    assert_eq!(bv["routed_to_console"], true, "got {bv}");
    assert_eq!(bv["live_confirm_blocked"], true, "got {bv}");
    assert_eq!(bv["fees_paise"], 0, "got {bv}");

    // 3. Disarm kill switch in PAPER_ONLY mode -> next proxy order executes against live console ledger.
    let reset_resp = client
        .post(format!("{base_url}/api/risk/kill-switch/reset"))
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .unwrap();
    assert!(reset_resp.status().is_success());

    let allowed_out = Command::new(&bin)
        .env("TAPEHELM_KITE_BIN", &mk)
        .env("MOCK_KITE_CONFIRM_TRIPWIRE", "1")
        .env("TAPEHELM_CONSOLE_FILE", &disc_path)
        .env_remove("TAPEHELM_TOKEN")
        .env_remove("TAPEHELM_CONSOLE_URL")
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
            "--confirm",
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(allowed_out.status.code(), Some(0));
    let av: Value = serde_json::from_slice(&allowed_out.stdout).unwrap();
    assert_eq!(av["verdict"], "ALLOWED", "got {av}");
    assert_eq!(av["rule"], "PAPER_SANDBOX_INTERCEPT", "got {av}");
    assert_eq!(av["routed_to_console"], true, "got {av}");
    assert_eq!(av["live_confirm_blocked"], true, "got {av}");
    assert!(av["fees_paise"].as_i64().unwrap() > 0, "got {av}");

    // 4. Verify live console paper ledger & risk feed both reflect exactly 1 BLOCKED + 1 ALLOWED verdict (no double-log).
    let paper_after: Value = client
        .get(format!("{base_url}/api/paper"))
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let fills = paper_after["recent_fills"].as_array().unwrap();
    assert_eq!(fills.len(), 1, "expected 1 live fill on console: {fills:?}");
    assert_eq!(fills[0]["symbol"], "INFY");

    let feed: Value = client
        .get(format!("{base_url}/api/risk/feed"))
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let events = feed["events"].as_array().unwrap();
    let proxy_events: Vec<&Value> = events
        .iter()
        .filter(|e| e["source"] == "KITE_PROXY")
        .collect();
    assert_eq!(proxy_events.len(), 2, "expected exact 2 KITE_PROXY events (no double-log): {events:?}");
    assert!(proxy_events.iter().any(|e| e["verdict"] == "BLOCKED" && e["rule"] == "KILL_SWITCH_LATCHED"));
    assert!(proxy_events.iter().any(|e| e["verdict"] == "ALLOWED" && e["rule"] == "PAPER_SANDBOX_INTERCEPT"));

    // Verify /api/health reports demo_replay: true even if auth is queried.
    let health: Value = client
        .get(format!("{base_url}/api/health"))
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(health["demo_replay"], true);

    let _ = child.kill();
    let _ = child.wait();
}
