//! Monochrome ASCII/terminal formatter for [`AuditReport`].

use crate::engine::AuditReport;

fn fmt_inr_paise(paise: i64) -> String {
    let abs = i128::from(paise).unsigned_abs();
    let rupees = abs / 100;
    let p = abs % 100;
    if paise < 0 {
        format!("-Rs {rupees}.{p:02}")
    } else {
        format!("Rs {rupees}.{p:02}")
    }
}

fn fmt_bps(bps: i64) -> String {
    let abs = i128::from(bps).unsigned_abs();
    let whole = abs / 100;
    let frac = abs % 100;
    if bps < 0 {
        format!("-{whole}.{frac:02}%")
    } else {
        format!("{whole}.{frac:02}%")
    }
}

/// Renders a compact monochrome terminal report summarizing an [`AuditReport`].
#[must_use]
pub fn render_ascii_report(report: &AuditReport) -> String {
    let mut out = String::new();
    out.push_str("============================================================\n");
    out.push_str("TAPEHELM 60-SECOND COUNTERFACTUAL TRADE AUTOPSY (READ-ONLY)\n");
    out.push_str("============================================================\n");
    if let Some(fmt) = report.broker_format {
        out.push_str(&format!("Format:         {}\n", fmt.as_str()));
    }
    out.push_str(&format!(
        "Fills: {} | Round-Trips: {} | Open Lots: {}\n",
        report.total_fills, report.round_trip_count, report.open_lots_remaining
    ));
    out.push_str(&format!(
        "Gross P&L:      {}\n",
        fmt_inr_paise(report.gross_pnl_paise)
    ));
    out.push_str(&format!(
        "Statutory Fees: {} ({} of |gross|)\n",
        fmt_inr_paise(report.total_fees_paise),
        fmt_bps(report.fee_drag_bps)
    ));
    out.push_str(&format!(
        "Net P&L:        {}\n",
        fmt_inr_paise(report.net_pnl_paise)
    ));
    out.push_str(&format!(
        "Win Rate:       {} | Profit Factor: {}.{:02}\n",
        fmt_bps(report.win_rate_bps),
        report.profit_factor_x100 / 100,
        (report.profit_factor_x100 % 100).abs()
    ));
    out.push_str(&format!(
        "Max Drawdown:   {}\n",
        fmt_inr_paise(report.max_drawdown_paise)
    ));
    out.push_str(&format!(
        "Revenge Flags:  {} (Size-Ups: {})\n",
        report.revenge_trades, report.size_up_trades
    ));

    out.push_str("\n--- Hourly Expectancy (IST) ---\n");
    out.push_str("Hour   Trades   Net P&L          Expectancy\n");
    for b in &report.hourly_buckets {
        out.push_str(&format!(
            "{:02}:00  {:<8} {:<16} {}\n",
            b.hour,
            b.trades,
            fmt_inr_paise(b.net_pnl_paise),
            fmt_inr_paise(b.expectancy_paise)
        ));
    }

    out.push_str("\n--- Counterfactual Rules ---\n");
    out.push_str("Rule             Threshold    Kept/Skip  Sim Net P&L      Delta\n");
    for cf in &report.counterfactuals {
        out.push_str(&format!(
            "{:<16} {:<12} {}/{:<7} {:<16} {}\n",
            cf.rule,
            cf.threshold,
            cf.kept_trades,
            cf.skipped_trades,
            fmt_inr_paise(cf.simulated_net_pnl_paise),
            fmt_inr_paise(cf.delta_paise)
        ));
    }
    out.push_str("============================================================\n");
    out
}
