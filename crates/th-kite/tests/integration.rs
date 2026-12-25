//! Red-team and integration tests for `th-kite` against the offline `mock-kite` binary.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::process::Command;
use th_core::{Exchange, ExecutionMode, OrderIntent, OrderType, Price, Product, Qty, Side};
use th_kite::{validate_args, KiteAdapter, KiteError};

fn mock_kite_bin() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let deps_dir = exe.parent().unwrap();
    let target_dir = deps_dir.parent().unwrap();
    let name = if cfg!(windows) {
        "mock-kite.exe"
    } else {
        "mock-kite"
    };
    let candidate = target_dir.join(name);
    if !candidate.exists() {
        let status = Command::new(env!("CARGO"))
            .args(["build", "-p", "th-mock-kite", "--bin", "mock-kite", "--quiet"])
            .status()
            .unwrap();
        assert!(status.success(), "failed to build mock-kite");
    }
    candidate
}

#[test]
fn red_team_guard_blocks_confirm_and_mutations_before_spawn() {
    let adapter = KiteAdapter::new(mock_kite_bin(), ExecutionMode::PaperOnly);
    let ro_adapter = KiteAdapter::new(mock_kite_bin(), ExecutionMode::ReadOnly);

    let forbidden: Vec<Vec<&str>> = vec![
        vec!["orders", "place", "--confirm"],
        vec!["orders", "place", "--tradingsymbol", "INFY --confirm"],
        vec!["orders", "place", "--confirm=true"],
        vec!["orders", "modify", "--order-id", "1"],
        vec!["orders", "cancel", "--order-id", "1"],
        vec!["request", "post", "/orders/regular"],
        vec!["request", "put", "/orders/regular/1"],
        vec!["request", "delete", "/orders/regular/1"],
        vec!["gtt", "create"],
        vec!["alerts", "create"],
        vec!["portfolio", "convert"],
        // PaperOnly still blocks orders place without explicit --dry-run.
        vec!["orders", "place", "--exchange", "NSE", "--tradingsymbol", "INFY"],
    ];

    for raw in forbidden {
        let args: Vec<String> = raw.iter().map(|s| (*s).to_owned()).collect();
        let res = adapter.run_checked(&args);
        assert!(
            matches!(res, Err(KiteError::GuardBlocked(_))),
            "PaperOnly failed to block {args:?}: got {res:?}"
        );
        let ro_res = ro_adapter.run_checked(&args);
        assert!(
            matches!(ro_res, Err(KiteError::GuardBlocked(_))),
            "ReadOnly failed to block {args:?}: got {ro_res:?}"
        );
    }

    // Symbol injection containing --confirm must be rejected by param validation.
    let err = adapter.market_quote("NSE:INFY--confirm");
    assert!(matches!(err, Err(KiteError::InvalidParam { .. })));

    let err2 = adapter.market_quote("--confirm");
    assert!(matches!(err2, Err(KiteError::InvalidParam { .. })));

    // Direct dry_run_order_json always appends --dry-run and succeeds even with tripwire env.
    std::env::set_var("MOCK_KITE_CONFIRM_TRIPWIRE", "1");
    let intent = OrderIntent {
        client_order_id: "rt-1".to_owned(),
        exchange: Exchange::Nse,
        symbol: "INFY".to_owned(),
        side: Side::Buy,
        order_type: OrderType::Limit,
        product: Product::Cnc,
        qty: Qty::from_raw(1),
        limit_price: Some(Price::from_decimal_str("1500.00").unwrap()),
        trigger_price: None,
    };
    let preview = adapter.dry_run_order_json(&intent).unwrap();
    assert_eq!(preview["dry_run"], true);

    // ReadOnly rejects even dry-run orders place.
    let ro_args = vec![
        "orders".to_owned(),
        "place".to_owned(),
        "--dry-run".to_owned(),
    ];
    assert!(matches!(
        validate_args(ExecutionMode::ReadOnly, &ro_args),
        Err(KiteError::GuardBlocked(_))
    ));
}

#[test]
fn doctor_trades_quote_and_error_mapping() {
    let bin = mock_kite_bin();
    let adapter = KiteAdapter::new(&bin, ExecutionMode::ReadOnly);

    let doc = adapter.doctor(true).unwrap();
    assert!(doc.ok);
    assert!(doc.authenticated);
    assert_eq!(doc.user_id.as_deref(), Some("AB1234"));

    let trades = adapter.list_trades().unwrap();
    assert_eq!(trades.len(), 2);
    assert_eq!(
        trades[0].average_price,
        Price::from_decimal_str("1520.25").unwrap()
    );

    let tick = adapter.market_quote("NSE:INFY").unwrap();
    assert_eq!(tick.instrument_token.0, 408_065);
    assert_eq!(
        tick.bids[0].price,
        Price::from_decimal_str("1519.95").unwrap()
    );
    assert_eq!(
        tick.asks[4].price,
        Price::from_decimal_str("1520.25").unwrap()
    );

    // Verify error mapping by spawning with MOCK_KITE_FAIL_MODE via env on process.
    for (mode, expected) in [
        ("missing_session", "MissingSession"),
        ("cloudflare", "CloudflareBlocked"),
        ("rate_limit", "TooManyRequests"),
    ] {
        let out = Command::new(&bin)
            .env("MOCK_KITE_FAIL_MODE", mode)
            .args(["orders", "list", "--json"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1));
        let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(v["error"]["type"], expected);
    }
}
