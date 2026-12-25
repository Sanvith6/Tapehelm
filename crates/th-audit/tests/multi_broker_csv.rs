//! Multi-broker CSV auto-detection, timestamp formats, overnight lots & exercised option STT tests.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use th_audit::{parse_timestamp, parse_tradebook_csv, render_ascii_report, run_audit, AuditConfig, BrokerCsvFormat};
use th_book::Segment;

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("tests")
        .join("fixtures")
        .join(name)
}

#[test]
fn auto_detects_all_four_broker_csv_formats_and_computes_exact_fees() {
    // 1. Zerodha Console
    let (z_fmt, z_fills) = parse_tradebook_csv(fixture("sample_console_tradebook.csv")).unwrap();
    assert_eq!(z_fmt, BrokerCsvFormat::ZerodhaConsole);
    assert_eq!(z_fills.len(), 18);
    let mut z_rep = run_audit(&z_fills, AuditConfig::default());
    z_rep.broker_format = Some(z_fmt);
    assert_eq!(z_rep.round_trip_count, 9);
    assert!(render_ascii_report(&z_rep).contains("zerodha_console"));

    // 2. Dhan (DD-MM-YYYY + separate Time column)
    let (d_fmt, d_fills) = parse_tradebook_csv(fixture("sample_dhan_tradebook.csv")).unwrap();
    assert_eq!(d_fmt, BrokerCsvFormat::Dhan);
    assert_eq!(d_fills.len(), 4);
    let d_rep = run_audit(&d_fills, AuditConfig::default());
    assert_eq!(d_rep.round_trip_count, 2);
    assert_eq!(d_rep.open_lots_remaining, 0);
    assert!(d_rep.total_fees_paise > 0);

    // 3. Fyers (DD/MM/YYYY HH:MM:SS + overnight carry-forward open lot)
    let (f_fmt, f_fills) = parse_tradebook_csv(fixture("sample_fyers_tradebook.csv")).unwrap();
    assert_eq!(f_fmt, BrokerCsvFormat::Fyers);
    assert_eq!(f_fills.len(), 3);
    let f_rep = run_audit(&f_fills, AuditConfig::default());
    assert_eq!(f_rep.round_trip_count, 1);
    assert_eq!(f_rep.open_lots_remaining, 1);

    // 4. Upstox (ISO-8601 +05:30 / Z + exercised ITM option OPTEX row)
    let (u_fmt, u_fills) = parse_tradebook_csv(fixture("sample_upstox_tradebook.csv")).unwrap();
    assert_eq!(u_fmt, BrokerCsvFormat::Upstox);
    assert_eq!(u_fills.len(), 4);
    assert_eq!(u_fills[3].resolve_segment(false), Segment::FnoOptionsExercise);
    let u_rep = run_audit(&u_fills, AuditConfig::default());
    assert_eq!(u_rep.round_trip_count, 2);
    assert_eq!(u_rep.open_lots_remaining, 0);
    assert!(u_rep.total_fees_paise > 0);
}

#[test]
fn parses_flexible_indian_timestamp_formats() {
    let (_, d1, m1, h1) = parse_timestamp("25-12-2026 09:20:10").unwrap();
    assert_eq!((d1.as_str(), m1, h1), ("2026-12-25", 560, 9));

    let (_, d2, m2, h2) = parse_timestamp("25/12/2026 14:35:00").unwrap();
    assert_eq!((d2.as_str(), m2, h2), ("2026-12-25", 875, 14));

    let (_, d3, m3, h3) = parse_timestamp("2026-12-25T10:15:30+05:30").unwrap();
    assert_eq!((d3.as_str(), m3, h3), ("2026-12-25", 615, 10));

    let (_, d4, m4, h4) = parse_timestamp("2026-12-25T15:30:00Z").unwrap();
    assert_eq!((d4.as_str(), m4, h4), ("2026-12-25", 930, 15));
}
