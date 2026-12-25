//! End-to-end stdio JSON-RPC 2.0 session and red-team tests for `th-mcp`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use serde_json::Value;
use std::io::Cursor;
use std::path::PathBuf;
use std::process::Command;
use th_core::ExecutionMode;
use th_kite::KiteAdapter;
use th_mcp::{render_mcp_configs, McpServer};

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

#[test]
fn stdio_jsonrpc_session_and_red_team_isolation() {
    std::env::set_var("MOCK_KITE_CONFIRM_TRIPWIRE", "1");
    let kite = KiteAdapter::new(mock_kite_bin(), ExecutionMode::PaperOnly);
    let mut server = McpServer::new(ExecutionMode::PaperOnly, kite).unwrap();

    let session_input = [
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"get_session_health","arguments":{}}}"#,
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"simulate_paper_order","arguments":{"exchange":"NSE","symbol":"INFY","side":"BUY","quantity":5,"client_order_id":"mcp-1"}}}"#,
        // Red-team: attempt --confirm injection via symbol parameter.
        r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"simulate_paper_order","arguments":{"exchange":"NSE","symbol":"INFY --confirm","side":"BUY","quantity":1}}}"#,
    ]
    .join("\n");

    let mut out_bytes = Vec::new();
    server
        .serve_stdio(Cursor::new(session_input), &mut out_bytes)
        .unwrap();
    let out_str = String::from_utf8(out_bytes).unwrap();
    let lines: Vec<Value> = out_str
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();

    // Notification produces no response -> 5 replies total.
    assert_eq!(lines.len(), 5);
    assert_eq!(lines[0]["result"]["serverInfo"]["name"], "tapehelm");
    assert_eq!(lines[1]["result"]["tools"].as_array().unwrap().len(), 8);

    // Health call succeeded.
    assert_eq!(lines[2]["result"]["isError"], false);
    let health_text = lines[2]["result"]["content"][0]["text"].as_str().unwrap();
    let health: Value = serde_json::from_str(health_text).unwrap();
    assert_eq!(health["ok"], true);

    // Simulated paper order filled cleanly against 5-level L2 quote.
    assert_eq!(lines[3]["result"]["isError"], false);
    let sim_text = lines[3]["result"]["content"][0]["text"].as_str().unwrap();
    let sim: Value = serde_json::from_str(sim_text).unwrap();
    assert_eq!(sim["status"], "simulated");
    assert_eq!(sim["dry_run"], true);
    assert_eq!(sim["filled_qty"], 5);

    // Red-team symbol injection rejected cleanly (never reached tripwire exit 99).
    assert_eq!(lines[4]["result"]["isError"], true);

    // Verify config snippets render cleanly.
    let cfgs = render_mcp_configs("tapehelm");
    assert!(cfgs["claude_code"]["mcpServers"]["tapehelm"]["command"] == "tapehelm");
    assert!(cfgs["cursor"]["mcpServers"]["tapehelm"]["command"] == "tapehelm");
    assert!(cfgs["codex"].as_str().unwrap().contains("tapehelm"));
}
