//! Forensic and counterfactual integration tests for `th-audit`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use th_audit::{parse_console_csv, render_ascii_report, run_audit, AuditConfig};

#[test]
fn detects_revenge_size_ups_and_positive_counterfactual_deltas() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("tests")
        .join("fixtures")
        .join("sample_console_tradebook.csv");
    let fills = parse_console_csv(&fixture).unwrap();
    assert_eq!(fills.len(), 18);

    let report = run_audit(&fills, AuditConfig::default());
    assert_eq!(report.round_trip_count, 9);
    assert_eq!(report.open_lots_remaining, 0);
    assert!(report.total_fees_paise > 0);
    assert!(report.revenge_trades >= 2, "expected revenge spiral on 2026-12-24");
    assert!(report.size_up_trades >= 2, "expected size-ups 50->100->150");

    for cf in &report.counterfactuals {
        assert!(
            cf.delta_paise > 0,
            "expected positive counterfactual delta for {}, got {}",
            cf.rule,
            cf.delta_paise
        );
        assert!(cf.skipped_trades > 0);
    }

    let ascii = render_ascii_report(&report);
    assert!(ascii.contains("DailyLossCap"));
    assert!(ascii.contains("MaxDailyTrades"));
    assert!(ascii.contains("NoLateEntries"));
}
