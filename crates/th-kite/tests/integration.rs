//! Red-team and integration tests for `th-kite` against the offline `mock-kite` binary.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::process::Command;
use th_core::{Exchange, ExecutionMode, OrderIntent, OrderType, Price, Product, Qty, Side};
use th_kite::{validate_args, KiteAdapter, KiteError};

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

#[test]
fn supervised_stream_backpressure_and_readers() {
    use th_kite::{session_nudge_message, SessionState, StreamHandle};

    let bin = mock_kite_bin();
    let adapter = KiteAdapter::new(&bin, ExecutionMode::ReadOnly);

    let resolved = adapter.market_resolve("NSE:INFY").unwrap();
    assert_eq!(resolved.instrument_token, 408_065);

    let chain = adapter.options_chain("NIFTY", None, Some(3)).unwrap();
    assert_eq!(chain.strikes.len(), 7);
    assert_eq!(chain.spot_price, Price::from_raw(24_500 * 10_000));

    let candles = adapter
        .historical_candles(408_065, "minute", "2026-12-25 09:15:00", "2026-12-25 09:20:00", true)
        .unwrap();
    assert_eq!(candles.len(), 5);
    assert!(candles[0].oi > 0);

    // Supervised NDJSON full-mode streaming with bounded channel of capacity 3 -> triggers drops.
    let mut handle = StreamHandle::spawn(
        bin.clone(),
        ExecutionMode::ReadOnly,
        &["NSE:INFY".to_owned()],
        3,
    )
    .unwrap();
    // Wait briefly for mock-kite to emit its 25 ticks into the tiny capacity-3 channel.
    std::thread::sleep(std::time::Duration::from_millis(150));
    let first = handle.recv_tick().expect("expected at least 1 tick");
    assert_eq!(first.instrument_token.0, 408_065);
    assert!(first.bids[0].price.raw() > 0);
    assert!(first.asks[4].price.raw() > 0);
    assert!(handle.received_ticks() >= 1);
    handle.stop();

    assert!(session_nudge_message(SessionState::MissingSession).contains("kite auth login"));
    assert!(session_nudge_message(SessionState::CloudflareBlocked).contains("Cloudflare"));
}
