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
    std::env::set_var(
        "TAPEHELM_CONSOLE_FILE",
        std::env::temp_dir().join("tapehelm_mcp_standalone_none_1.json"),
    );
    let kite = KiteAdapter::new(mock_kite_bin(), ExecutionMode::PaperOnly);
    let mut server = McpServer::new(ExecutionMode::PaperOnly, kite).unwrap();

    let session_input = [
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"get_session_health","arguments":{}}}"#,
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"simulate_paper_order","arguments":{"exchange":"NSE","symbol":"INFY","side":"BUY","quantity":5,"market_protection":-1,"client_order_id":"mcp-1"}}}"#,
        // Red-team: attempt --confirm injection via symbol parameter.
        r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"simulate_paper_order","arguments":{"exchange":"NSE","symbol":"INFY --confirm","side":"BUY","quantity":1,"market_protection":-1}}}"#,
        // Quote unit clarity check (both formatted rupee string and _e4 integer).
        r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"get_quote","arguments":{"symbol":"NSE:INFY"}}}"#,
        // SEBI 2026 guard: naked MARKET without market_protection must be blocked.
        r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"paper_place_order","arguments":{"exchange":"NSE","symbol":"INFY","side":"BUY","qty":5,"order_type":"MARKET"}}}"#,
        // SEBI 2026 guard: commodity IOC must be blocked.
        r#"{"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"paper_place_order","arguments":{"exchange":"MCX","symbol":"GOLDM","side":"BUY","qty":1,"order_type":"LIMIT","price":"75000","validity":"IOC"}}}"#,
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

    // Notification produces no response -> 8 replies total.
    assert_eq!(lines.len(), 8);
    assert_eq!(lines[0]["result"]["serverInfo"]["name"], "tapehelm");
    assert_eq!(lines[1]["result"]["tools"].as_array().unwrap().len(), 15);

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
    assert_eq!(sim["routed_to_console"], false);
    assert_eq!(sim["filled_qty"], 5);

    // Red-team symbol injection rejected cleanly (never reached tripwire exit 99).
    assert_eq!(lines[4]["result"]["isError"], true);

    // Quote includes both formatted 4-decimal rupee strings and exact _e4 integer fields.
    assert_eq!(lines[5]["result"]["isError"], false);
    let quote: Value = serde_json::from_str(lines[5]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert!(quote["last_price"].as_str().unwrap().contains('.'));
    assert!(quote["last_price_e4"].as_i64().unwrap() > 0);
    assert!(quote["bids"][0]["price"].as_str().unwrap().contains('.'));
    assert!(quote["bids"][0]["price_e4"].as_i64().unwrap() > 0);

    // SEBI 2026 naked MARKET blocked.
    assert_eq!(lines[6]["result"]["isError"], false);
    let sebi_mkt: Value = serde_json::from_str(lines[6]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(sebi_mkt["status"], "blocked");
    assert_eq!(sebi_mkt["rule"], "SEBI_NAKED_MARKET_BLOCKED");

    // SEBI 2026 commodity IOC blocked.
    assert_eq!(lines[7]["result"]["isError"], false);
    let sebi_ioc: Value = serde_json::from_str(lines[7]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(sebi_ioc["status"], "blocked");
    assert_eq!(sebi_ioc["rule"], "SEBI_IOC_BLOCKED");

    // Verify config snippets render cleanly.
    let cfgs = render_mcp_configs("tapehelm");
    assert!(cfgs["claude_code"]["mcpServers"]["tapehelm"]["command"] == "tapehelm");
    assert!(cfgs["cursor"]["mcpServers"]["tapehelm"]["command"] == "tapehelm");
    assert!(cfgs["codex"].as_str().unwrap().contains("tapehelm"));
}

#[test]
fn upgraded_mcp_tools_gex_risk_resting_orders_and_credential_rejection() {
    std::env::set_var("MOCK_KITE_CONFIRM_TRIPWIRE", "1");
    std::env::set_var(
        "TAPEHELM_CONSOLE_FILE",
        std::env::temp_dir().join("tapehelm_mcp_standalone_none_2.json"),
    );
    let kite = KiteAdapter::new(mock_kite_bin(), ExecutionMode::PaperOnly);
    let mut server = McpServer::new(ExecutionMode::PaperOnly, kite).unwrap();

    let fixture_csv = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("tests")
        .join("fixtures")
        .join("sample_console_tradebook.csv");
    let fixture_json = serde_json::to_string(&fixture_csv.to_string_lossy()).unwrap();

    let calls = [
        r#"{"jsonrpc":"2.0","id":10,"method":"tools/call","params":{"name":"get_gex_regime","arguments":{"underlying":"NIFTY"}}}"#.to_owned(),
        r#"{"jsonrpc":"2.0","id":11,"method":"tools/call","params":{"name":"check_risk_status","arguments":{}}}"#.to_owned(),
        r#"{"jsonrpc":"2.0","id":12,"method":"tools/call","params":{"name":"paper_place_order","arguments":{"exchange":"NSE","symbol":"INFY","side":"BUY","qty":10,"order_type":"SL","trigger_price":"1525.00","price":"1526.00","thesis_note":"breakout"}}}"#.to_owned(),
        r#"{"jsonrpc":"2.0","id":13,"method":"tools/call","params":{"name":"paper_modify_order","arguments":{"order_id":"MCP-000001","qty":15,"price":"1527.00"}}}"#.to_owned(),
        r#"{"jsonrpc":"2.0","id":14,"method":"tools/call","params":{"name":"get_portfolio","arguments":{"include_live":true}}}"#.to_owned(),
        r#"{"jsonrpc":"2.0","id":15,"method":"tools/call","params":{"name":"paper_cancel_order","arguments":{"order_id":"MCP-000001"}}}"#.to_owned(),
        format!(r#"{{"jsonrpc":"2.0","id":16,"method":"tools/call","params":{{"name":"audit_tradebook","arguments":{{"csv_path":{fixture_json}}}}}}}"#),
        r#"{"jsonrpc":"2.0","id":17,"method":"tools/call","params":{"name":"audit_tradebook","arguments":{"csv_path":"C:\\Users\\test\\AppData\\Roaming\\kite\\config.json"}}}"#.to_owned(),
    ]
    .join("\n");

    let mut out = Vec::new();
    server.serve_stdio(Cursor::new(calls), &mut out).unwrap();
    let lines: Vec<Value> = String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 8);

    // 1. get_gex_regime
    assert_eq!(lines[0]["result"]["isError"], false);
    let gex: Value = serde_json::from_str(lines[0]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(gex["underlying"], "NIFTY");
    let summary = gex["regime_summary"].as_str().unwrap();
    assert!(summary.contains("Gamma"));
    assert!(!summary.contains("Some("), "leaked Some( in {summary}");
    assert!(!summary.contains("None"), "leaked None in {summary}");

    // 2. check_risk_status
    let risk: Value = serde_json::from_str(lines[1]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(risk["limits"]["live_confirm_allowed"], false);

    // 3. paper_place_order (SL parks in resting book)
    let placed: Value = serde_json::from_str(lines[2]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(placed["status"], "open");
    assert_eq!(placed["order_id"], "MCP-000001");

    // 4. paper_modify_order
    let modified: Value = serde_json::from_str(lines[3]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(modified["status"], "modified");
    assert_eq!(modified["qty"], 15);

    // 5. get_portfolio includes resting order & live Kite data
    let port: Value = serde_json::from_str(lines[4]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(port["open_orders"].as_array().unwrap().len(), 1);
    assert!(port["live_kite"]["holdings"].is_array());

    // 6. paper_cancel_order
    let cancelled: Value = serde_json::from_str(lines[5]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(cancelled["status"], "cancelled");

    // 7. audit_tradebook on fixture CSV returns exact 9 round-trips
    assert_eq!(lines[6]["result"]["isError"], false);
    let aud: Value = serde_json::from_str(lines[6]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(aud["round_trip_count"], 9);

    // 8. audit_tradebook refuses Zerodha config.json
    assert_eq!(lines[7]["result"]["isError"], true);
    assert!(lines[7]["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("CREDENTIAL_FILE_BLOCKED"));
}
