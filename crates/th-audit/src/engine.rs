//! FIFO round-trip matching, post-April 2026 fee attribution, revenge detection,
//! and counterfactual equity simulators (pure integer math).

use crate::csv_io::AuditFill;
use serde::Serialize;
use std::collections::{BTreeMap, VecDeque};
use th_book::{calculate_fees, notional_raw_to_paise, Segment};
use th_core::{Price, Side};

/// Configuration knobs for counterfactual trade forensics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuditConfig {
    /// Entry window after a losing closed trade flagged as revenge (default `300s`).
    pub revenge_window_secs: i64,
    /// Hypothetical daily net loss cap in paise (default ₹3,000 = `300_000`).
    pub max_daily_loss_paise: i64,
    /// Hypothetical max new entries allowed per trading day (default `3`).
    pub max_trades_per_day: u32,
    /// Hypothetical late-entry cutoff as minute of day IST (default `14:30` = `870`).
    pub cutoff_minutes_of_day: u16,
}

impl Default for AuditConfig {
    fn default() -> Self {
        Self {
            revenge_window_secs: 300,
            max_daily_loss_paise: 300_000,
            max_trades_per_day: 3,
            cutoff_minutes_of_day: 14 * 60 + 30,
        }
    }
}

/// Closed FIFO round-trip trade with exact gross P&L, statutory fees, and behavioral flags.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RoundTrip {
    /// Trading symbol.
    pub symbol: String,
    /// Entry trading date (`YYYY-MM-DD`).
    pub entry_date: String,
    /// Opening side (`Buy` for long, `Sell` for short).
    pub side: Side,
    /// Matched closed quantity.
    pub qty: i64,
    /// Entry timestamp (seconds).
    pub entry_ts_secs: i64,
    /// Exit timestamp (seconds).
    pub exit_ts_secs: i64,
    /// Entry minute of day (`0..1440`).
    pub entry_minute_of_day: u16,
    /// Entry hour of day (`0..24`).
    pub entry_hour: u8,
    /// Entry price.
    pub entry_price: Price,
    /// Exit price.
    pub exit_price: Price,
    /// Gross P&L before fees in paise.
    pub gross_pnl_paise: i64,
    /// Combined entry + exit statutory and brokerage fees in paise.
    pub fees_paise: i64,
    /// Net P&L (`gross_pnl_paise - fees_paise`) in paise.
    pub net_pnl_paise: i64,
    /// `true` if opened within `revenge_window_secs` of a prior closed loss.
    pub is_revenge: bool,
    /// `true` if `is_revenge` AND `qty > prev_losing_qty`.
    pub is_size_up: bool,
}

/// Hourly expectancy summary bucket (IST hour `0..23`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct HourlyBucket {
    /// Hour of day (`0..23`).
    pub hour: u8,
    /// Number of closed round-trips opened during this hour.
    pub trades: u64,
    /// Net P&L summed across those round-trips in paise.
    pub net_pnl_paise: i64,
    /// Integer expectancy (`net_pnl_paise / trades`) in paise.
    pub expectancy_paise: i64,
}

/// Result of replaying actual round-trips through one counterfactual discipline rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CounterfactualResult {
    /// Rule identifier (`DailyLossCap`, `MaxDailyTrades`, `NoLateEntries`).
    pub rule: String,
    /// Human-readable threshold description.
    pub threshold: String,
    /// Actual cumulative net P&L in paise.
    pub actual_net_pnl_paise: i64,
    /// Hypothetical net P&L under this rule in paise.
    pub simulated_net_pnl_paise: i64,
    /// Capital saved (`simulated - actual`; positive means rule improved outcome).
    pub delta_paise: i64,
    /// Number of round-trips retained.
    pub kept_trades: u64,
    /// Number of round-trips skipped.
    pub skipped_trades: u64,
}

/// Full forensic audit report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AuditReport {
    /// Total ingested execution fills.
    pub total_fills: u64,
    /// Total FIFO closed round-trips.
    pub round_trip_count: u64,
    /// Unmatched open lot quantities remaining at EOF.
    pub open_lots_remaining: u64,
    /// Gross P&L in paise before fees.
    pub gross_pnl_paise: i64,
    /// Total statutory and brokerage fees in paise.
    pub total_fees_paise: i64,
    /// Fee drag as basis points of `abs(gross_pnl_paise)` (0 if gross is 0).
    pub fee_drag_bps: i64,
    /// Net P&L in paise (`gross - fees`).
    pub net_pnl_paise: i64,
    /// Win rate in basis points (`0..=10_000`).
    pub win_rate_bps: i64,
    /// Profit factor scaled by `100` (e.g., `150` = `1.50`; `0` if no losses).
    pub profit_factor_x100: i64,
    /// Maximum peak-to-trough net equity drawdown in paise.
    pub max_drawdown_paise: i64,
    /// Count of revenge-flagged entries.
    pub revenge_trades: u64,
    /// Count of revenge size-up entries.
    pub size_up_trades: u64,
    /// Per-hour expectancy buckets sorted by hour.
    pub hourly_buckets: Vec<HourlyBucket>,
    /// Counterfactual simulator results (`DailyLossCap`, `MaxDailyTrades`, `NoLateEntries`).
    pub counterfactuals: Vec<CounterfactualResult>,
    /// Individual FIFO round-trips in chronological exit order.
    pub round_trips: Vec<RoundTrip>,
}

#[derive(Debug, Clone)]
struct OpenLot {
    side: Side,
    qty: i64,
    price: Price,
    ts_secs: i64,
    date: String,
    minute_of_day: u16,
    hour: u8,
    raw_segment: String,
    exchange: String,
    symbol: String,
}

/// Runs the complete read-only FIFO forensic audit and counterfactual simulations.
#[must_use]
pub fn run_audit(fills: &[AuditFill], config: AuditConfig) -> AuditReport {
    let mut by_symbol: BTreeMap<String, Vec<&AuditFill>> = BTreeMap::new();
    for f in fills {
        by_symbol.entry(f.symbol.clone()).or_default().push(f);
    }

    let mut round_trips: Vec<RoundTrip> = Vec::new();
    let mut open_lots_remaining: u64 = 0;

    for sym_fills in by_symbol.values_mut() {
        sym_fills.sort_by(|a, b| a.ts_secs.cmp(&b.ts_secs).then_with(|| a.trade_id.cmp(&b.trade_id)));
        let mut lots: VecDeque<OpenLot> = VecDeque::new();

        for fill in sym_fills.iter() {
            let mut remaining = fill.qty.raw();
            while remaining > 0 {
                let matches_opposite = lots.front().is_some_and(|lot| lot.side != fill.side);
                if !matches_opposite {
                    lots.push_back(OpenLot {
                        side: fill.side,
                        qty: remaining,
                        price: fill.price,
                        ts_secs: fill.ts_secs,
                        date: fill.trade_date.clone(),
                        minute_of_day: fill.minute_of_day,
                        hour: fill.hour,
                        raw_segment: fill.raw_segment.clone(),
                        exchange: fill.exchange.clone(),
                        symbol: fill.symbol.clone(),
                    });
                    remaining = 0;
                    continue;
                }

                if let Some(front) = lots.front_mut() {
                    let take = remaining.min(front.qty);
                    let same_day = front.date == fill.trade_date;
                    let entry_seg = resolve_pair_segment(&front.raw_segment, &front.exchange, &front.symbol, same_day);
                    let entry_notional_p = notional_raw_to_paise(
                        i128::from(front.price.raw()).saturating_mul(i128::from(take)),
                    )
                    .unwrap_or(0);
                    let exit_notional_p = notional_raw_to_paise(
                        i128::from(fill.price.raw()).saturating_mul(i128::from(take)),
                    )
                    .unwrap_or(0);

                    let entry_fee = calculate_fees(entry_seg, front.side, entry_notional_p)
                        .map(|b| b.total_paise)
                        .unwrap_or(0);
                    let exit_fee = calculate_fees(entry_seg, fill.side, exit_notional_p)
                        .map(|b| b.total_paise)
                        .unwrap_or(0);
                    let fees_paise = entry_fee.saturating_add(exit_fee);

                    let diff_raw = match front.side {
                        Side::Buy => i128::from(fill.price.raw()) - i128::from(front.price.raw()),
                        Side::Sell => i128::from(front.price.raw()) - i128::from(fill.price.raw()),
                    };
                    let gross_paise = i64::try_from(
                        notional_raw_to_paise(diff_raw.saturating_mul(i128::from(take)))
                            .unwrap_or(0),
                    )
                    .unwrap_or(0);
                    let net_paise = gross_paise.saturating_sub(fees_paise);

                    round_trips.push(RoundTrip {
                        symbol: front.symbol.clone(),
                        entry_date: front.date.clone(),
                        side: front.side,
                        qty: take,
                        entry_ts_secs: front.ts_secs,
                        exit_ts_secs: fill.ts_secs,
                        entry_minute_of_day: front.minute_of_day,
                        entry_hour: front.hour,
                        entry_price: front.price,
                        exit_price: fill.price,
                        gross_pnl_paise: gross_paise,
                        fees_paise,
                        net_pnl_paise: net_paise,
                        is_revenge: false,
                        is_size_up: false,
                    });

                    front.qty -= take;
                    remaining -= take;
                    if front.qty == 0 {
                        let _ = lots.pop_front();
                    }
                }
            }
        }
        open_lots_remaining = open_lots_remaining.saturating_add(lots.len() as u64);
    }

    // Sort chronologically by exit timestamp (then entry) for equity curve & tilt detection.
    round_trips.sort_by(|a, b| {
        a.exit_ts_secs
            .cmp(&b.exit_ts_secs)
            .then_with(|| a.entry_ts_secs.cmp(&b.entry_ts_secs))
            .then_with(|| a.symbol.cmp(&b.symbol))
    });

    // Behavioral revenge/tilt detection.
    let mut last_loss: Option<(i64, i64)> = None; // (exit_ts_secs, qty)
    let mut revenge_trades: u64 = 0;
    let mut size_up_trades: u64 = 0;
    for rt in &mut round_trips {
        if let Some((loss_exit, loss_qty)) = last_loss {
            if rt.entry_ts_secs >= loss_exit
                && rt.entry_ts_secs.saturating_sub(loss_exit) <= config.revenge_window_secs
            {
                rt.is_revenge = true;
                revenge_trades = revenge_trades.saturating_add(1);
                if rt.qty > loss_qty {
                    rt.is_size_up = true;
                    size_up_trades = size_up_trades.saturating_add(1);
                }
            }
        }
        if rt.net_pnl_paise < 0 {
            last_loss = Some((rt.exit_ts_secs, rt.qty));
        } else if rt.net_pnl_paise > 0 {
            last_loss = None;
        }
    }

    // Aggregate core metrics.
    let mut gross_total: i64 = 0;
    let mut fees_total: i64 = 0;
    let mut net_total: i64 = 0;
    let mut wins: u64 = 0;
    let mut gross_wins: i128 = 0;
    let mut gross_losses: i128 = 0;
    let mut peak: i64 = 0;
    let mut equity: i64 = 0;
    let mut max_dd: i64 = 0;
    let mut hourly: BTreeMap<u8, (u64, i64)> = BTreeMap::new();

    for rt in &round_trips {
        gross_total = gross_total.saturating_add(rt.gross_pnl_paise);
        fees_total = fees_total.saturating_add(rt.fees_paise);
        net_total = net_total.saturating_add(rt.net_pnl_paise);
        if rt.net_pnl_paise > 0 {
            wins = wins.saturating_add(1);
            gross_wins = gross_wins.saturating_add(i128::from(rt.net_pnl_paise));
        } else if rt.net_pnl_paise < 0 {
            gross_losses = gross_losses.saturating_add(i128::from(rt.net_pnl_paise).abs());
        }
        equity = equity.saturating_add(rt.net_pnl_paise);
        if equity > peak {
            peak = equity;
        }
        let dd = peak.saturating_sub(equity);
        if dd > max_dd {
            max_dd = dd;
        }
        let entry = hourly.entry(rt.entry_hour).or_insert((0, 0));
        entry.0 = entry.0.saturating_add(1);
        entry.1 = entry.1.saturating_add(rt.net_pnl_paise);
    }

    let count = round_trips.len() as u64;
    let win_rate_bps = if count == 0 {
        0
    } else {
        i64::try_from((i128::from(wins) * 10_000) / i128::from(count)).unwrap_or(0)
    };
    let fee_drag_bps = if gross_total == 0 {
        0
    } else {
        i64::try_from((i128::from(fees_total) * 10_000) / i128::from(gross_total).abs())
            .unwrap_or(0)
    };
    let profit_factor_x100 = if gross_losses == 0 {
        0
    } else {
        i64::try_from((gross_wins * 100) / gross_losses).unwrap_or(0)
    };

    let hourly_buckets = hourly
        .into_iter()
        .map(|(hour, (trades, pnl))| HourlyBucket {
            hour,
            trades,
            net_pnl_paise: pnl,
            expectancy_paise: if trades == 0 { 0 } else { pnl / trades as i64 },
        })
        .collect();

    // Sort by entry time for entry-gated counterfactual simulators.
    let mut by_entry = round_trips.clone();
    by_entry.sort_by(|a, b| {
        a.entry_ts_secs
            .cmp(&b.entry_ts_secs)
            .then_with(|| a.exit_ts_secs.cmp(&b.exit_ts_secs))
    });

    let counterfactuals = vec![
        sim_daily_loss_cap(&by_entry, net_total, config.max_daily_loss_paise),
        sim_max_daily_trades(&by_entry, net_total, config.max_trades_per_day),
        sim_no_late_entries(&by_entry, net_total, config.cutoff_minutes_of_day),
    ];

    AuditReport {
        total_fills: fills.len() as u64,
        round_trip_count: count,
        open_lots_remaining,
        gross_pnl_paise: gross_total,
        total_fees_paise: fees_total,
        fee_drag_bps,
        net_pnl_paise: net_total,
        win_rate_bps,
        profit_factor_x100,
        max_drawdown_paise: max_dd,
        revenge_trades,
        size_up_trades,
        hourly_buckets,
        counterfactuals,
        round_trips,
    }
}

fn resolve_pair_segment(raw_segment: &str, exchange: &str, symbol: &str, same_day: bool) -> Segment {
    let seg = raw_segment.trim().to_ascii_uppercase();
    let sym = symbol.trim().to_ascii_uppercase();
    let exch = exchange.trim().to_ascii_uppercase();
    if seg == "OPT" || seg == "OPTIONS" {
        return Segment::FnoOptions;
    }
    if seg == "FUT" || seg == "FUTURES" {
        return Segment::FnoFutures;
    }
    if seg == "FO" || seg == "NFO" || seg == "BFO" || exch == "NFO" || exch == "BFO" {
        if sym.ends_with("CE") || sym.ends_with("PE") {
            return Segment::FnoOptions;
        }
        return Segment::FnoFutures;
    }
    if seg == "MIS" || same_day {
        return Segment::EquityIntraday;
    }
    Segment::EquityDelivery
}

fn sim_daily_loss_cap(rts: &[RoundTrip], actual: i64, max_loss_paise: i64) -> CounterfactualResult {
    let mut day_pnl: BTreeMap<String, i64> = BTreeMap::new();
    let mut sim_total: i64 = 0;
    let mut kept: u64 = 0;
    let mut skipped: u64 = 0;
    for rt in rts {
        let cur = day_pnl.get(&rt.entry_date).copied().unwrap_or(0);
        if cur <= -max_loss_paise {
            skipped = skipped.saturating_add(1);
            continue;
        }
        kept = kept.saturating_add(1);
        sim_total = sim_total.saturating_add(rt.net_pnl_paise);
        day_pnl.insert(rt.entry_date.clone(), cur.saturating_add(rt.net_pnl_paise));
    }
    CounterfactualResult {
        rule: "DailyLossCap".to_owned(),
        threshold: format!("INR {}", max_loss_paise / 100),
        actual_net_pnl_paise: actual,
        simulated_net_pnl_paise: sim_total,
        delta_paise: sim_total.saturating_sub(actual),
        kept_trades: kept,
        skipped_trades: skipped,
    }
}

fn sim_max_daily_trades(rts: &[RoundTrip], actual: i64, max_trades: u32) -> CounterfactualResult {
    let mut day_counts: BTreeMap<String, u32> = BTreeMap::new();
    let mut sim_total: i64 = 0;
    let mut kept: u64 = 0;
    let mut skipped: u64 = 0;
    for rt in rts {
        let cnt = day_counts.entry(rt.entry_date.clone()).or_insert(0);
        if *cnt >= max_trades {
            skipped = skipped.saturating_add(1);
            continue;
        }
        *cnt = cnt.saturating_add(1);
        kept = kept.saturating_add(1);
        sim_total = sim_total.saturating_add(rt.net_pnl_paise);
    }
    CounterfactualResult {
        rule: "MaxDailyTrades".to_owned(),
        threshold: format!("{max_trades}/day"),
        actual_net_pnl_paise: actual,
        simulated_net_pnl_paise: sim_total,
        delta_paise: sim_total.saturating_sub(actual),
        kept_trades: kept,
        skipped_trades: skipped,
    }
}

fn sim_no_late_entries(rts: &[RoundTrip], actual: i64, cutoff_min: u16) -> CounterfactualResult {
    let mut sim_total: i64 = 0;
    let mut kept: u64 = 0;
    let mut skipped: u64 = 0;
    for rt in rts {
        if rt.entry_minute_of_day > cutoff_min {
            skipped = skipped.saturating_add(1);
            continue;
        }
        kept = kept.saturating_add(1);
        sim_total = sim_total.saturating_add(rt.net_pnl_paise);
    }
    CounterfactualResult {
        rule: "NoLateEntries".to_owned(),
        threshold: format!("{:02}:{:02} IST", cutoff_min / 60, cutoff_min % 60),
        actual_net_pnl_paise: actual,
        simulated_net_pnl_paise: sim_total,
        delta_paise: sim_total.saturating_sub(actual),
        kept_trades: kept,
        skipped_trades: skipped,
    }
}
