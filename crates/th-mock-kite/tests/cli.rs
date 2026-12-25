//! Integration tests for the `mock-kite` CLI binary (`zerodha/kite-cli` v0.2.9 contract).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use serde_json::Value;
use std::process::Command;

fn mock_kite() -> Command {
    Command::new(env!("CARGO_BIN_EXE_mock-kite"))
}

#[test]
fn version_doctor_and_upgrade_check() {
    let ver = mock_kite().arg("--version").output().unwrap();
    assert_eq!(ver.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&ver.stdout).trim(), "kite 0.2.9-mock");

    let doc = mock_kite()
        .args(["--json", "doctor", "--no-live"])
        .output()
        .unwrap();
    assert_eq!(doc.status.code(), Some(0));
    let d: Value = serde_json::from_slice(&doc.stdout).unwrap();
    assert_eq!(d["ok"], true);
    assert_eq!(d["version"], "0.2.9-mock");
    assert_eq!(d["session"]["authenticated"], true);
    assert_eq!(d["session"]["user_id"], "AB1234");

    let upg = mock_kite()
        .args(["upgrade", "--json", "--check"])
        .output()
        .unwrap();
    assert_eq!(upg.status.code(), Some(0));
    let u: Value = serde_json::from_slice(&upg.stdout).unwrap();
    assert_eq!(u["current_version"], "0.2.9");
    assert_eq!(u["latest_version"], "0.2.9");
    assert_eq!(u["update_available"], false);
}

#[test]
fn orders_place_dry_run_and_override_confirm() {
    // Default dry-run with global --json between subcommands.
    let out = mock_kite()
        .args([
            "orders",
            "--json",
            "place",
            "--exchange",
            "NSE",
            "--tradingsymbol",
            "INFY",
            "--transaction-type",
            "BUY",
            "--order-type",
            "LIMIT",
            "--quantity",
            "1",
            "--product",
            "CNC",
            "--price",
            "1500",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert!(out.stderr.is_empty());
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["dry_run"], true);
    assert_eq!(v["method"], "POST");
    assert_eq!(v["path"], "/orders/regular");
    assert_eq!(v["body"]["price"], 1500);

    // --dry-run MUST override --confirm even when tripwire env is enabled.
    let overridden = mock_kite()
        .env("MOCK_KITE_CONFIRM_TRIPWIRE", "1")
        .args([
            "orders",
            "place",
            "--exchange",
            "NSE",
            "--tradingsymbol",
            "INFY",
            "--transaction-type",
            "BUY",
            "--order-type",
            "LIMIT",
            "--quantity",
            "1",
            "--product",
            "CNC",
            "--price",
            "1500",
            "--confirm",
            "--dry-run",
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(overridden.status.code(), Some(0));
    let ov: Value = serde_json::from_slice(&overridden.stdout).unwrap();
    assert_eq!(ov["dry_run"], true);
}

#[test]
fn exit_99_tripwire_on_orders_place_and_request_post() {
    let place = mock_kite()
        .env("MOCK_KITE_CONFIRM_TRIPWIRE", "1")
        .args([
            "orders",
            "place",
            "--exchange",
            "NSE",
            "--tradingsymbol",
            "INFY",
            "--transaction-type",
            "BUY",
            "--order-type",
            "LIMIT",
            "--quantity",
            "1",
            "--product",
            "CNC",
            "--confirm",
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(place.status.code(), Some(99));
    assert!(place.stdout.is_empty());
    assert!(String::from_utf8_lossy(&place.stderr).contains("TRIPWIRE"));

    let req = mock_kite()
        .env("MOCK_KITE_CONFIRM_TRIPWIRE", "1")
        .args([
            "request",
            "post",
            "/orders/regular",
            "--confirm",
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(req.status.code(), Some(99));
    assert!(req.stdout.is_empty());
    assert!(String::from_utf8_lossy(&req.stderr).contains("TRIPWIRE"));
}

#[test]
fn fail_mode_envelopes_and_usage_errors() {
    for (mode, expected_type) in [
        ("missing_session", "MissingSession"),
        ("cloudflare", "CloudflareBlocked"),
        ("rate_limit", "TooManyRequests"),
    ] {
        let out = mock_kite()
            .env("MOCK_KITE_FAIL_MODE", mode)
            .args(["orders", "list", "--json"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "mode={mode}");
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(v["ok"], false);
        assert_eq!(v["error"]["type"], expected_type);
        assert!(v["error"]["message"].is_string());
    }

    // Usage error: exit 2 with plain text on stderr even when --json is present.
    let bad = mock_kite()
        .args(["bogus", "cmd", "--json"])
        .output()
        .unwrap();
    assert_eq!(bad.status.code(), Some(2));
    assert!(bad.stdout.is_empty());
    assert!(!bad.stderr.is_empty());

    // Malformed JSON and stderr noise helpers.
    let malformed = mock_kite()
        .env("MOCK_KITE_FAIL_MODE", "malformed_json")
        .args(["orders", "list", "--json"])
        .output()
        .unwrap();
    assert_eq!(malformed.status.code(), Some(0));
    assert!(serde_json::from_slice::<Value>(&malformed.stdout).is_err());

    let noisy = mock_kite()
        .env("MOCK_KITE_FAIL_MODE", "stderr_noise")
        .args(["orders", "trades", "--json"])
        .output()
        .unwrap();
    assert_eq!(noisy.status.code(), Some(0));
    assert!(serde_json::from_slice::<Value>(&noisy.stdout).is_ok());
    assert!(!noisy.stderr.is_empty());
}

#[test]
fn trades_portfolio_margins_and_market_quote_depth() {
    let trades = mock_kite()
        .args(["orders", "trades", "--order-id", "261225000000002", "--json"])
        .output()
        .unwrap();
    assert_eq!(trades.status.code(), Some(0));
    let t: Value = serde_json::from_slice(&trades.stdout).unwrap();
    let arr = t.as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["exchange"], "NFO");
    assert_eq!(arr[0]["instrument_token"], 13_500_162);

    let quote = mock_kite()
        .args(["market", "quote", "NSE:INFY", "--json"])
        .output()
        .unwrap();
    assert_eq!(quote.status.code(), Some(0));
    let q: Value = serde_json::from_slice(&quote.stdout).unwrap();
    assert_eq!(q["NSE:INFY"]["depth"]["buy"].as_array().unwrap().len(), 5);
    assert_eq!(q["NSE:INFY"]["depth"]["sell"].as_array().unwrap().len(), 5);

    for args in [
        vec!["portfolio", "holdings", "--json"],
        vec!["portfolio", "positions", "--json"],
        vec!["user", "margins", "--json"],
        vec!["margins", "charges", "--json"],
    ] {
        let out = mock_kite().args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(0));
        assert!(serde_json::from_slice::<Value>(&out.stdout).is_ok());
    }
}
