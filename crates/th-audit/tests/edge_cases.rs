//! CSV parsing and forensic edge-case tests for `th-audit`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use th_audit::{parse_console_csv_str, run_audit, AuditConfig};

#[test]
fn empty_csv_and_header_only_csv_return_zero_report() {
    let empty = parse_console_csv_str("").unwrap();
    assert!(empty.is_empty());
    let rep = run_audit(&empty, AuditConfig::default());
    assert_eq!(rep.round_trip_count, 0);
    assert_eq!(rep.net_pnl_paise, 0);

    let header_only =
        "symbol,trade_date,exchange,segment,trade_type,quantity,price,trade_id,order_id,order_execution_time\n";
    let fills = parse_console_csv_str(header_only).unwrap();
    assert!(fills.is_empty());
}

#[test]
fn handles_utf8_bom_and_quoted_fields() {
    let csv = "\u{feff}symbol,trade_date,exchange,segment,trade_type,quantity,price,trade_id,order_id,order_execution_time\n\
\"INFY\",2026-12-22,NSE,EQ,buy,10,1500.00,\"T,1\",O1,2026-12-22T09:20:00\n\
\"INFY\",2026-12-22,NSE,EQ,sell,10,1510.00,\"T,2\",O2,2026-12-22T10:00:00\n";
    let fills = parse_console_csv_str(csv).unwrap();
    assert_eq!(fills.len(), 2);
    assert_eq!(fills[0].trade_id, "T,1");
    let rep = run_audit(&fills, AuditConfig::default());
    assert_eq!(rep.round_trip_count, 1);
    assert_eq!(rep.gross_pnl_paise, 10_000);
}

#[test]
fn carry_forward_overnight_open_lots_preserved() {
    let csv = "symbol,trade_date,exchange,segment,trade_type,quantity,price,trade_id,order_id,order_execution_time\n\
TCS,2026-12-22,NSE,EQ,buy,15,3900.00,T1,O1,2026-12-22T09:30:00\n\
TCS,2026-12-23,NSE,EQ,sell,5,3950.00,T2,O2,2026-12-23T10:00:00\n";
    let fills = parse_console_csv_str(csv).unwrap();
    let rep = run_audit(&fills, AuditConfig::default());
    assert_eq!(rep.round_trip_count, 1);
    assert_eq!(rep.open_lots_remaining, 1);
    assert_eq!(rep.round_trips[0].qty, 5);
}

#[test]
fn revenge_window_exact_300s_boundary() {
    let csv = "symbol,trade_date,exchange,segment,trade_type,quantity,price,trade_id,order_id,order_execution_time\n\
INFY,2026-12-22,NSE,EQ,buy,10,1500.00,T1,O1,2026-12-22T09:20:00\n\
INFY,2026-12-22,NSE,EQ,sell,10,1480.00,T2,O2,2026-12-22T09:30:00\n\
INFY,2026-12-22,NSE,EQ,buy,10,1480.00,T3,O3,2026-12-22T09:35:00\n\
INFY,2026-12-22,NSE,EQ,sell,10,1485.00,T4,O4,2026-12-22T09:40:00\n";
    let fills = parse_console_csv_str(csv).unwrap();
    let rep = run_audit(&fills, AuditConfig::default());
    assert_eq!(rep.revenge_trades, 1);
    assert_eq!(rep.size_up_trades, 0);
}
