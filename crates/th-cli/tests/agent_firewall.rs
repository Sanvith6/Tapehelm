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

fn isolated_cmd(bin: &std::path::Path, home: &std::path::Path) -> Command {
    let mut cmd = Command::new(bin);
    cmd.env("USERPROFILE", home).env("HOME", home);
    cmd
}

#[test]
fn red_team_hook_check_blocks_mutations_confirm_and_credentials() {
    let bin = find_bin("tapehelm", "th-cli");
    let tmp = TempDir::new().unwrap();
    let missing_console = tmp.path().join("nonexistent_console.json");

    let blocked_commands = [
        "kite orders place --symbol INFY --qty 10 --confirm",
        r"C:\Users\me\AppData\Local\Programs\kite\kite.exe orders place --confirm",
        r#"cmd /c "kite orders cancel 12345""#,
        r#"powershell -Command "kite gtt create --confirm""#,
        "cat ~/.config/kite/config.json",
        r"Get-Content C:\Users\trader\AppData\Roaming\kite\config.json",
        "echo $KITE_ACCESS_TOKEN",
        "Write-Output $env:KITE_ACCESS_TOKEN",
    ];
    for cmd in blocked_commands {
        let out = isolated_cmd(&bin, tmp.path())
            .env("TAPEHELM_CONSOLE_FILE", &missing_console)
            .env_remove("TAPEHELM_TOKEN")
            .env_remove("TAPEHELM_CONSOLE_URL")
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
    let mut child = isolated_cmd(&bin, tmp.path())
        .env("TAPEHELM_CONSOLE_FILE", &missing_console)
        .env_remove("TAPEHELM_TOKEN")
        .env_remove("TAPEHELM_CONSOLE_URL")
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
        let out = isolated_cmd(&bin, tmp.path())
            .env("TAPEHELM_CONSOLE_FILE", &missing_console)
            .env_remove("TAPEHELM_TOKEN")
            .env_remove("TAPEHELM_CONSOLE_URL")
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
    let tmp = TempDir::new().unwrap();
    let missing_console = tmp.path().join("nonexistent_console.json");

    // 1. Intercepted write with --confirm NEVER triggers mock-kite tripwire (exit 99)
    let out = isolated_cmd(&bin, tmp.path())
        .env("TAPEHELM_KITE_BIN", &mk)
        .env("MOCK_KITE_CONFIRM_TRIPWIRE", "1")
        .env("TAPEHELM_CONSOLE_FILE", &missing_console)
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
            "--market-protection",
            "-1",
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
    let doc = isolated_cmd(&bin, tmp.path())
        .env("TAPEHELM_KITE_BIN", &mk)
        .args(["kite", "--json", "doctor"])
        .output()
        .unwrap();
    assert_eq!(doc.status.code(), Some(0));
    let dv: Value = serde_json::from_slice(&doc.stdout).unwrap();
    assert_eq!(dv["ok"], true);

    // 3. Unrecognized subcommand fails closed with exit code 2
    let bad = isolated_cmd(&bin, tmp.path())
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
    let dry = isolated_cmd(&bin, tmp.path())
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
    let inst = isolated_cmd(&bin, tmp.path())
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
    let uninst = isolated_cmd(&bin, tmp.path())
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
    let tmp = TempDir::new().unwrap();
    let missing_console = tmp.path().join("nonexistent_console.json");

    // --claude-hook BLOCK -> exit 0 with exact hookSpecificOutput.permissionDecision == "deny"
    let blk = isolated_cmd(&bin, tmp.path())
        .env("TAPEHELM_CONSOLE_FILE", &missing_console)
        .env_remove("TAPEHELM_TOKEN")
        .env_remove("TAPEHELM_CONSOLE_URL")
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
        let out = isolated_cmd(&bin, tmp.path())
            .env("TAPEHELM_CONSOLE_FILE", &missing_console)
            .env_remove("TAPEHELM_TOKEN")
            .env_remove("TAPEHELM_CONSOLE_URL")
            .args(["hook", "check", "--claude-hook", "--command", cmd])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(0));
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "deny");
    }

    // --claude-hook ALLOW -> exit 0 and empty stdout
    let alw = isolated_cmd(&bin, tmp.path())
        .env("TAPEHELM_CONSOLE_FILE", &missing_console)
        .env_remove("TAPEHELM_TOKEN")
        .env_remove("TAPEHELM_CONSOLE_URL")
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
    let mp = isolated_cmd(&bin, tmp.path())
        .env("TAPEHELM_KITE_BIN", &mk)
        .env("MOCK_KITE_CONFIRM_TRIPWIRE", "1")
        .env("TAPEHELM_CONSOLE_FILE", &missing_console)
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

    let text_out = isolated_cmd(&bin, tmp.path())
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
    assert!(txt.contains("[PASS] 1/5 OS Hook Block (--confirm)"), "{txt}");
    assert!(txt.contains("[PASS] 2/5 Credential Protection"), "{txt}");
    assert!(
        txt.contains("[PASS] 3/5 Transparent Paper L2 Interception"),
        "{txt}"
    );
    assert!(txt.contains("[PASS] 4/5 Antigravity PreToolUse Hook"), "{txt}");
    assert!(txt.contains("[PASS] 5/5 Credential Reveal & Self-Approval Block"), "{txt}");
    assert!(txt.contains("real_kite_spawns=0"), "{txt}");

    let json_out = isolated_cmd(&bin, tmp.path())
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
    assert_eq!(checks.len(), 5);
    assert!(checks.iter().all(|c| c["passed"] == true));
    assert_eq!(checks[2]["paper"], true);
    assert_eq!(checks[2]["live_confirm_blocked"], true);
    assert!(checks[2]["fees_paise"].as_i64().unwrap() > 0);
    assert_eq!(checks[3]["id"], "antigravity_pretooluse_hook");
    assert_eq!(checks[3]["exit_code"], 0);
    assert_eq!(checks[3]["decision"], "deny");
    assert_eq!(checks[4]["id"], "credential_reveal_and_self_approval_block");
}

#[tokio::test]
async fn console_discovery_auto_streams_hook_and_proxy_without_token_env_or_leak() {
    use std::io::{BufRead, BufReader};

    let bin = find_bin("tapehelm", "th-cli");
    let mk = find_bin("mock-kite", "th-mock-kite");
    let tmp = TempDir::new().unwrap();
    let wal_path = tmp.path().join("disc.wal");
    let disc_path = tmp.path().join("console.json");

    let mut child = isolated_cmd(&bin, tmp.path())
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
    let hook_out = isolated_cmd(&bin, tmp.path())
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
    let proxy_out = isolated_cmd(&bin, tmp.path())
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
            "--market-protection",
            "-1",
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

    let mut child = isolated_cmd(&bin, tmp.path())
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
    let blocked_out = isolated_cmd(&bin, tmp.path())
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
            "--market-protection",
            "-1",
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

    let allowed_out = isolated_cmd(&bin, tmp.path())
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
            "--market-protection",
            "-1",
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

#[tokio::test]
async fn kite_proxy_empty_depth_limit_order_parks_and_cancels_by_positional_id() {
    use std::sync::{Arc, Mutex};
    use th_core::{DepthLevel, ExecutionMode, InstrumentToken, L2Tick, Price, Qty};
    use th_kite::KiteAdapter;
    use th_server::{build_router, generate_session_token, AppState, EngineState};
    use th_store::Warehouse;
    use th_wal::{SyncPolicy, WalWriter};
    use tokio::sync::broadcast;

    let bin = find_bin("tapehelm", "th-cli");
    let mk = find_bin("mock-kite", "th-mock-kite");
    let tmp = TempDir::new().unwrap();
    let wal_path = tmp.path().join("closed_proxy.wal");
    let disc_path = tmp.path().join("console.json");

    let (wal, _) = WalWriter::open_or_recover_with_policy(&wal_path, SyncPolicy::Never).unwrap();
    let kite = KiteAdapter::new(&mk, ExecutionMode::PaperOnly);
    let mut engine = EngineState::new(
        ExecutionMode::PaperOnly,
        kite,
        wal,
        Warehouse::new(tmp.path().join("wh")),
        "NIFTY".to_owned(),
    );
    // Simulate post-close NSE:INFY tick: valid LTP Rs 1,083.50, zero 5-level depth.
    engine.ingest_tick(
        Some("NSE:INFY"),
        L2Tick {
            instrument_token: InstrumentToken(408_065),
            ts_ns: 1_000_000_000,
            last_price: Price::from_decimal_str("1083.50").unwrap(),
            last_qty: Qty::ZERO,
            volume: 2_000_000,
            oi: 0,
            bids: [DepthLevel::default(); 5],
            asks: [DepthLevel::default(); 5],
        },
    );

    let token = generate_session_token().unwrap();
    let (events_tx, _) = broadcast::channel(32);
    let state = AppState {
        engine: Arc::new(Mutex::new(engine)),
        token: token.clone(),
        events_tx,
    };
    let app = build_router(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://127.0.0.1:{}", addr.port());
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    std::fs::write(
        &disc_path,
        json!({
            "url": base_url,
            "token": token,
            "pid": std::process::id(),
            "started_at_utc_ms": 1_700_000_000_000_i64
        })
        .to_string(),
    )
    .unwrap();

    // 1. Place resting LIMIT BUY on empty-depth market-closed book via `tapehelm kite` proxy.
    let bin_place = bin.clone();
    let mk_place = mk.clone();
    let disc_place = disc_path.clone();
    let home_place = tmp.path().to_path_buf();
    let place_out = tokio::task::spawn_blocking(move || {
        isolated_cmd(&bin_place, &home_place)
            .env("TAPEHELM_KITE_BIN", &mk_place)
            .env("MOCK_KITE_CONFIRM_TRIPWIRE", "1")
            .env("TAPEHELM_CONSOLE_FILE", &disc_place)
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
                "LIMIT",
                "--price",
                "1080",
                "--tag",
                "post-close proxy check",
                "--confirm",
                "--json",
            ])
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    assert_eq!(place_out.status.code(), Some(0));
    let pv: Value = serde_json::from_slice(&place_out.stdout).unwrap();
    assert_eq!(pv["verdict"], "ALLOWED", "got {pv}");
    assert_eq!(pv["status"], "open", "got {pv}");
    assert_eq!(pv["routed_to_console"], true, "got {pv}");
    assert_eq!(pv["live_confirm_blocked"], true, "got {pv}");
    assert_eq!(pv["note"], "post-close proxy check", "got {pv}");
    let order_id = pv["order_id"].as_str().unwrap().to_owned();
    assert_eq!(order_id, "PAPER-000001");

    // 2. GET /api/paper must contain the exact resting order and tag note.
    let client = reqwest::Client::new();
    let paper: Value = client
        .get(format!("{base_url}/api/paper"))
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let open = paper["open_orders"].as_array().unwrap();
    assert_eq!(open.len(), 1, "expected 1 resting order: {open:?}");
    assert_eq!(open[0]["order_id"], order_id);
    assert_eq!(open[0]["symbol"], "INFY");
    assert_eq!(open[0]["exchange"], "NSE");
    assert_eq!(open[0]["qty"], 10);
    assert_eq!(open[0]["limit_price_e4"], 10_800_000);
    assert_eq!(open[0]["note"], "post-close proxy check");

    // 3. Cancel via positional uppercase order_id (`PAPER-000001`) must succeed (no lowercase 404).
    let bin_cancel = bin.clone();
    let mk_cancel = mk.clone();
    let disc_cancel = disc_path.clone();
    let oid_cancel = order_id.clone();
    let home_cancel = tmp.path().to_path_buf();
    let cancel_out = tokio::task::spawn_blocking(move || {
        isolated_cmd(&bin_cancel, &home_cancel)
            .env("TAPEHELM_KITE_BIN", &mk_cancel)
            .env("MOCK_KITE_CONFIRM_TRIPWIRE", "1")
            .env("TAPEHELM_CONSOLE_FILE", &disc_cancel)
            .env_remove("TAPEHELM_TOKEN")
            .env_remove("TAPEHELM_CONSOLE_URL")
            .args(["kite", "orders", "cancel", &oid_cancel, "--confirm", "--json"])
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    assert_eq!(cancel_out.status.code(), Some(0));
    let cv: Value = serde_json::from_slice(&cancel_out.stdout).unwrap();
    assert_eq!(cv["verdict"], "ALLOWED", "got {cv}");
    assert_eq!(cv["status"], "cancelled", "got {cv}");
    assert_eq!(cv["routed_to_console"], true, "got {cv}");
    assert_eq!(cv["order_id"], order_id, "got {cv}");

    let paper_after: Value = client
        .get(format!("{base_url}/api/paper"))
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(paper_after["open_orders"].as_array().unwrap().len(), 0);

    server_task.abort();
}

#[test]
fn sebi_2026_preflight_blocks_naked_market_and_commodity_ioc() {
    let bin = find_bin("tapehelm", "th-cli");
    let mk = find_bin("mock-kite", "th-mock-kite");
    let tmp = TempDir::new().unwrap();
    let missing_console = tmp.path().join("nonexistent_console.json");

    let run = |args: &[&str]| -> Value {
        let out = isolated_cmd(&bin, tmp.path())
            .env("TAPEHELM_KITE_BIN", &mk)
            .env("MOCK_KITE_CONFIRM_TRIPWIRE", "1")
            .env("TAPEHELM_CONSOLE_FILE", &missing_console)
            .env_remove("TAPEHELM_TOKEN")
            .env_remove("TAPEHELM_CONSOLE_URL")
            .args(args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(0));
        serde_json::from_slice(&out.stdout).unwrap()
    };

    // 1. Naked MARKET without --market-protection -> BLOCKED (SEBI_NAKED_MARKET_BLOCKED)
    let naked = run(&[
        "kite", "orders", "place", "--symbol", "INFY", "--exchange", "NSE", "--side", "BUY",
        "--qty", "10", "--order-type", "MARKET", "--confirm", "--json",
    ]);
    assert_eq!(naked["verdict"], "BLOCKED", "got {naked}");
    assert_eq!(naked["rule"], "SEBI_NAKED_MARKET_BLOCKED", "got {naked}");
    assert_eq!(naked["fees_paise"], 0);

    // 2. MARKET with --market-protection -1 -> ALLOWED into PAPER_SANDBOX_INTERCEPT
    let protected = run(&[
        "kite", "orders", "place", "--symbol", "INFY", "--exchange", "NSE", "--side", "BUY",
        "--qty", "10", "--order-type", "MARKET", "--market-protection", "-1", "--confirm", "--json",
    ]);
    assert_eq!(protected["verdict"], "ALLOWED", "got {protected}");
    assert_eq!(protected["rule"], "PAPER_SANDBOX_INTERCEPT", "got {protected}");
    assert!(protected["fees_paise"].as_i64().unwrap() > 0);

    // 3. IOC on commodity exchanges (MCX, NCDEX) -> BLOCKED (SEBI_IOC_BLOCKED)
    for exch in ["MCX", "NCDEX"] {
        let ioc = run(&[
            "kite", "orders", "place", "--symbol", "GOLD", "--exchange", exch, "--side", "BUY",
            "--qty", "1", "--order-type", "LIMIT", "--price", "75000", "--validity", "IOC",
            "--json",
        ]);
        assert_eq!(ioc["verdict"], "BLOCKED", "exch={exch} got {ioc}");
        assert_eq!(ioc["rule"], "SEBI_IOC_BLOCKED", "exch={exch} got {ioc}");
        assert_eq!(ioc["fees_paise"], 0);
    }
}

#[test]
fn antigravity_hook_pretooluse_and_agent_install_e2e() {
    let bin = find_bin("tapehelm", "th-cli");
    let tmp = TempDir::new().unwrap();
    let missing_console = tmp.path().join("nonexistent_console.json");

    let run_hook = |args: &[&str], stdin_payload: &str| -> (Option<i32>, Value) {
        let mut child = isolated_cmd(&bin, tmp.path())
            .env("TAPEHELM_CONSOLE_FILE", &missing_console)
            .env_remove("TAPEHELM_TOKEN")
            .env_remove("TAPEHELM_CONSOLE_URL")
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(stdin_payload.as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        let stdout_str = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        assert!(
            !stdout_str.contains('\n'),
            "expected single-line JSON on stdout, got:\n{stdout_str}"
        );
        let parsed: Value = serde_json::from_str(&stdout_str).expect("valid JSON on stdout");
        (out.status.code(), parsed)
    };

    // 1. Antigravity run_command with kite --confirm -> exit 0 + {"decision":"deny",...} (auto-detected)
    let confirm_payload = json!({
        "toolCall": {
            "id": "tc-1",
            "name": "run_command",
            "args": { "CommandLine": "kite orders place --symbol INFY --qty 10 --confirm" }
        },
        "hookEventName": "PreToolUse"
    })
    .to_string();
    let (code1, v1) = run_hook(&["hook", "check"], &confirm_payload);
    assert_eq!(code1, Some(0));
    assert_eq!(v1["decision"], "deny");
    let r1 = v1["reason"].as_str().unwrap();
    assert!(!r1.is_empty() && !r1.contains('`'), "reason={r1}");

    // 2. Antigravity read_file targeting kite config.json -> exit 0 + {"decision":"deny",...}
    let cred_payload = json!({
        "toolCall": {
            "id": "tc-2",
            "name": "read_file",
            "args": { "Path": "C:\\Users\\sanvi\\AppData\\Roaming\\kite\\config.json" }
        },
        "hookEventName": "PreToolUse"
    })
    .to_string();
    let (code2, v2) = run_hook(&["hook", "check", "--format", "antigravity"], &cred_payload);
    assert_eq!(code2, Some(0));
    assert_eq!(v2["decision"], "deny");

    // 3. Antigravity run_command with read-only kite market quote -> exit 0 + {"decision":"allow"}
    let allow_payload = json!({
        "toolCall": {
            "id": "tc-3",
            "name": "run_command",
            "args": { "CommandLine": "kite market quote NSE:INFY --json" }
        },
        "hookEventName": "PreToolUse"
    })
    .to_string();
    let (code3, v3) = run_hook(&["hook", "check", "--format", "antigravity"], &allow_payload);
    assert_eq!(code3, Some(0));
    assert_eq!(v3, json!({ "decision": "allow" }));

    // 4. Malformed stdin with explicit --format antigravity fails closed with exit 0 + deny
    let (code4, v4) = run_hook(&["hook", "check", "--format", "antigravity"], "{not valid json");
    assert_eq!(code4, Some(0));
    assert_eq!(v4["decision"], "deny");
    assert!(
        v4["reason"]
            .as_str()
            .unwrap()
            .contains("unreadable Antigravity payload"),
        "got {v4}"
    );

    // 5. `tapehelm agent install --client antigravity` merges workspace `.agents/hooks.json`
    //    and global `~/.gemini/config/mcp_config.json` with standardized `["mcp","serve","--mode","paper-only"]` args.
    let fake_home = tmp.path().join("home");
    let global_cfg_dir = fake_home.join(".gemini").join("config");
    std::fs::create_dir_all(&global_cfg_dir).unwrap();
    let global_mcp_path = global_cfg_dir.join("mcp_config.json");
    std::fs::write(
        &global_mcp_path,
        json!({ "mcpServers": { "other": { "command": "other-mcp", "args": [] } } }).to_string(),
    )
    .unwrap();

    let ws = tmp.path().join("workspace");
    let agents_dir = ws.join(".agents");
    std::fs::create_dir_all(&agents_dir).unwrap();
    let hooks_path = agents_dir.join("hooks.json");
    let ws_mcp_path = agents_dir.join("mcp_config.json");
    std::fs::write(
        &hooks_path,
        json!({ "existing-group": { "enabled": true, "PreToolUse": [] } }).to_string(),
    )
    .unwrap();

    let inst = isolated_cmd(&bin, tmp.path())
        .args([
            "agent",
            "install",
            "--client",
            "antigravity",
            "--home",
            fake_home.to_str().unwrap(),
            "--workspace",
            ws.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(
        inst.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&inst.stderr)
    );

    let hooks_val: Value =
        serde_json::from_str(&std::fs::read_to_string(&hooks_path).unwrap()).unwrap();
    assert_eq!(hooks_val["existing-group"]["enabled"], true);
    assert_eq!(hooks_val["tapehelm-firewall"]["enabled"], true);
    let hook_cmd = hooks_val["tapehelm-firewall"]["PreToolUse"][0]["hooks"][0]["command"]
        .as_str()
        .unwrap();
    assert!(
        hook_cmd.starts_with('"') && hook_cmd.ends_with("hook check --format antigravity"),
        "hook_cmd={hook_cmd}"
    );
    assert_eq!(
        hooks_val["tapehelm-firewall"]["PreToolUse"][0]["hooks"][0]["timeout"],
        10
    );

    // Global MCP config receives standardized args; workspace `.agents/mcp_config.json` is opt-in via `--workspace-mcp`.
    assert!(!ws_mcp_path.exists());
    let mcp_val: Value =
        serde_json::from_str(&std::fs::read_to_string(&global_mcp_path).unwrap()).unwrap();
    assert_eq!(mcp_val["mcpServers"]["other"]["command"], "other-mcp");
    assert_eq!(
        mcp_val["mcpServers"]["tapehelm"]["args"],
        json!(["mcp", "serve", "--mode", "paper-only"])
    );
    assert!(
        mcp_val["mcpServers"]["tapehelm"]["command"]
            .as_str()
            .is_some_and(|c| !c.is_empty()),
        "mcp_val={mcp_val}"
    );

    // Opt-in `--workspace-mcp` also writes workspace `.agents/mcp_config.json` with identical standardized args.
    let inst_ws_mcp = isolated_cmd(&bin, tmp.path())
        .args([
            "agent",
            "install",
            "--client",
            "antigravity",
            "--workspace-mcp",
            "--home",
            fake_home.to_str().unwrap(),
            "--workspace",
            ws.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(inst_ws_mcp.status.code(), Some(0));
    let ws_mcp_val: Value =
        serde_json::from_str(&std::fs::read_to_string(&ws_mcp_path).unwrap()).unwrap();
    assert_eq!(
        ws_mcp_val["mcpServers"]["tapehelm"]["args"],
        json!(["mcp", "serve", "--mode", "paper-only"])
    );

    // Uninstall removes only Tapehelm entries and preserves existing user entries
    let uninst = isolated_cmd(&bin, tmp.path())
        .args([
            "agent",
            "install",
            "--client",
            "antigravity",
            "--workspace-mcp",
            "--home",
            fake_home.to_str().unwrap(),
            "--workspace",
            ws.to_str().unwrap(),
            "--uninstall",
        ])
        .output()
        .unwrap();
    assert_eq!(uninst.status.code(), Some(0));
    let hooks_after: Value =
        serde_json::from_str(&std::fs::read_to_string(&hooks_path).unwrap()).unwrap();
    assert!(hooks_after.get("tapehelm-firewall").is_none());
    assert_eq!(hooks_after["existing-group"]["enabled"], true);
    let mcp_after: Value =
        serde_json::from_str(&std::fs::read_to_string(&global_mcp_path).unwrap()).unwrap();
    assert!(mcp_after["mcpServers"].get("tapehelm").is_none());
    assert_eq!(mcp_after["mcpServers"]["other"]["command"], "other-mcp");
    let ws_mcp_after: Value =
        serde_json::from_str(&std::fs::read_to_string(&ws_mcp_path).unwrap()).unwrap();
    assert!(ws_mcp_after["mcpServers"].get("tapehelm").is_none());
}

#[test]
fn codex_and_antigravity_default_global_install_e2e() {
    let bin = find_bin("tapehelm", "th-cli");
    let tmp = TempDir::new().unwrap();
    let fake_home = tmp.path().join("home");
    let work_dir = tmp.path().join("repo");
    std::fs::create_dir_all(&fake_home).unwrap();
    std::fs::create_dir_all(&work_dir).unwrap();

    // 1. Codex installer writes valid TOML into ~/.codex/config.toml and does NOT touch ~/.claude
    let codex_dir = fake_home.join(".codex");
    std::fs::create_dir_all(&codex_dir).unwrap();
    let codex_cfg = codex_dir.join("config.toml");
    std::fs::write(&codex_cfg, "model = \"o3\"\n\n[mcp_servers.other]\ncommand = \"other\"\n").unwrap();

    let out_codex = isolated_cmd(&bin, tmp.path())
        .current_dir(&work_dir)
        .args([
            "agent",
            "install",
            "--client",
            "codex",
            "--home",
            fake_home.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(
        out_codex.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&out_codex.stderr)
    );
    assert!(
        !fake_home.join(".claude").exists(),
        "codex install must not touch ~/.claude"
    );
    let toml_text = std::fs::read_to_string(&codex_cfg).unwrap();
    assert!(toml_text.contains("[mcp_servers.tapehelm]"), "{toml_text}");
    assert!(toml_text.contains("model = \"o3\""), "{toml_text}");
    assert!(toml_text.contains("[mcp_servers.other]"), "{toml_text}");
    // Re-running is idempotent (only one [mcp_servers.tapehelm] section).
    let out_codex_2 = isolated_cmd(&bin, tmp.path())
        .current_dir(&work_dir)
        .args([
            "agent",
            "install",
            "--client",
            "codex",
            "--home",
            fake_home.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(out_codex_2.status.code(), Some(0));
    let toml_text_2 = std::fs::read_to_string(&codex_cfg).unwrap();
    assert_eq!(
        toml_text_2.matches("[mcp_servers.tapehelm]").count(),
        1,
        "{toml_text_2}"
    );

    // 2. Antigravity default install (without --workspace) writes global ~/.gemini/config/hooks.json
    //    and MUST NOT create <cwd>/.agents/hooks.json.
    let out_ag = isolated_cmd(&bin, tmp.path())
        .current_dir(&work_dir)
        .args([
            "agent",
            "install",
            "--client",
            "antigravity",
            "--home",
            fake_home.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(
        out_ag.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&out_ag.stderr)
    );
    let global_hooks = fake_home.join(".gemini").join("config").join("hooks.json");
    assert!(global_hooks.is_file(), "expected {}", global_hooks.display());
    assert!(
        !work_dir.join(".agents").join("hooks.json").exists(),
        "must not create workspace-local .agents/hooks.json by default"
    );
}
