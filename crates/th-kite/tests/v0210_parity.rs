//! `kite-cli` v0.2.10 parity tests (`session_expired`, `portfolio summary`, `--mtf`, BFO `SENSEX`/`BANKEX`).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::process::Command;
use th_core::{ExecutionMode, Price};
use th_kite::KiteAdapter;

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
fn portfolio_summary_mtf_and_bfo_underlyings() {
    let adapter = KiteAdapter::new(mock_kite_bin(), ExecutionMode::ReadOnly);

    let sum = adapter.portfolio_summary().unwrap();
    assert_eq!(sum["total_pnl"], 1400);

    let mtf = adapter.portfolio_holdings_mtf(true).unwrap();
    assert!(mtf.is_array());

    let sensex = adapter.options_chain("SENSEX", None, Some(3)).unwrap();
    assert_eq!(sensex.underlying, "SENSEX");
    assert_eq!(sensex.spot_price, Price::from_raw(7_850_000 * 100));

    let bankex = adapter.options_chain("BANKEX", None, Some(3)).unwrap();
    assert_eq!(bankex.underlying, "BANKEX");
    assert_eq!(bankex.spot_price, Price::from_raw(5_800_000 * 100));
}

#[test]
fn session_expired_error_envelope_maps_to_missing_session() {
    let out = Command::new(mock_kite_bin())
        .env("MOCK_KITE_FAIL_MODE", "session_expired")
        .args(["doctor", "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["error"]["type"], "Error");
    assert!(v["error"]["message"]
        .as_str()
        .unwrap()
        .to_ascii_lowercase()
        .contains("session expired"));
}
