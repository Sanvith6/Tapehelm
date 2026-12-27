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
