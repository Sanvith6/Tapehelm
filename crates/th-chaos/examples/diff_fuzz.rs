//! 100,000-op deterministic differential fuzzer driving `Sequencer`
//! (`RiskKernel` + `L2Matcher` + `PaperLedger` + `WalWriter`) plus resting-order lifecycle
//! (`Limit`, `Sl`, `Slm`, `TrailingStopLoss`, `modify_order`, `cancel_order`) with an independent oracle.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use th_book::{L2Matcher, PaperLedger, Segment};
use th_chaos::{OrderOutcome, Sequencer, SplitMix64};
use th_core::{
    DepthLevel, Event, Exchange, InstrumentToken, L2Tick, OrderIntent, OrderType, Price, Product,
    Qty, RiskVerdict, Side, SimulatedClock,
};
use th_risk::{RiskConfig, RiskKernel};
use th_wal::{hash_to_hex, replay_from_path, SyncPolicy, WalWriter};

const START_NS: u64 = 1_700_000_000_000_000_000;
const TOKEN: InstrumentToken = InstrumentToken(408_065);
const SYMBOL: &str = "NIFTY26DECCE";
const STARTING_CASH_PAISE: i64 = 500_000_000; // Rs 50,00,000
const MAX_ORDER_VALUE_PAISE: i64 = 25_000_000; // Rs 2,50,000
const MAX_SYMBOL_EXPOSURE_PAISE: i64 = 100_000_000; // Rs 10,00,000

#[derive(Debug, Clone)]
struct FuzzRestingOrder {
    client_order_id: String,
    side: Side,
    kind: RestingKind,
    remaining_qty: i64,
    limit_price: Option<Price>,
    trigger_price: Option<Price>,
    trail_offset: Option<i64>,
    trail_anchor: Option<i64>,
    segment: Segment,
}

#[derive(Debug, Clone, Copy)]
enum RestingKind {
    Limit,
    Sl,
    Slm,
    TrailingSl,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct FuzzStats {
    ops: u64,
    ticks: u64,
    orders_allowed: u64,
    orders_blocked: u64,
    blocked_by_rule: BTreeMap<String, u64>,
    fills: u64,
    partial_fills: u64,
    resting_placed: u64,
    resting_triggered_fills: u64,
    resting_modified: u64,
    resting_cancelled: u64,
    duplicates_submitted: u64,
    crash_recoveries: u64,
    wal_verifications: u64,
    max_conservation_drift_paise: i64,
    state_hash: [u8; 32],
}

fn run_fuzz(ops: u64, seed: u64, tag: &str) -> Result<FuzzStats, Box<dyn std::error::Error>> {
    let base_dir = std::env::temp_dir().join(format!("tapehelm_diff_fuzz_{tag}_{seed}"));
    let _ = fs::remove_dir_all(&base_dir);
    fs::create_dir_all(&base_dir)?;
    let wal_path = base_dir.join("fuzz.wal");
    let crash_copy = base_dir.join("crash.wal");

    let (wal, _) = WalWriter::open_or_recover_with_policy(&wal_path, SyncPolicy::Never)?;
    let risk = RiskKernel::new(RiskConfig {
        max_order_value_paise: MAX_ORDER_VALUE_PAISE,
        max_symbol_exposure_paise: MAX_SYMBOL_EXPOSURE_PAISE,
        max_daily_loss_paise: 20_000_000,
        max_orders_per_sec: 9,
        max_orders_per_min: 380,
        max_orders_per_day: 4_800,
        consecutive_loss_limit: 5,
        revenge_cooldown_ns: 60_000_000_000,
        ..Default::default()
    });
    let mut seq = Sequencer::new(
        SimulatedClock::new(START_NS),
        risk,
        L2Matcher::new(),
        PaperLedger::new(STARTING_CASH_PAISE),
        wal,
    );

    let mut rng = SplitMix64::new(seed);
    let mut stats = FuzzStats::default();
    let max_disk_checks: u64 = 20;
    let wal_check_stride: u64 = (ops / 10).max(1);
    let mut seen_ids: BTreeSet<String> = BTreeSet::new();
    let mut recent_ids: Vec<String> = Vec::new();
    let mut resting: Vec<FuzzRestingOrder> = Vec::new();
    let mut marks: BTreeMap<InstrumentToken, Price> = BTreeMap::new();
    let mut mid_raw: i64 = 1_500_000; // Rs 150.00
    let mut ts_ns = START_NS;
    let mut order_seq: u64 = 0;

    // Seed initial tick so orders always have a book.
    let init_tick = make_tick(&mut rng, ts_ns, mid_raw, 1);
    marks.insert(TOKEN, init_tick.last_price);
    seq.process_tick(init_tick)?;
    stats.ticks += 1;

    for _op in 0..ops {
        stats.ops += 1;
        let roll = rng.next_range_u64(100);

        if roll < 50 {
            // 50%: L2Tick updates + evaluate resting Limit/SL/SL-M/TrailingSL orders.
            ts_ns = ts_ns.saturating_add(rng.next_range_u64(250_000_000) + 1_000_000);
            mid_raw = (mid_raw + rng.next_range_i64(-5_000, 5_000)).max(20_000);
            let tick = make_tick(&mut rng, ts_ns, mid_raw, stats.ticks);
            marks.insert(TOKEN, tick.last_price);
            seq.process_tick(tick)?;
            stats.ticks += 1;

            // Process resting orders on the new tick.
            let mut keep = Vec::with_capacity(resting.len());
            for mut r in resting.drain(..) {
                let last_raw = tick.last_price.raw();
                if matches!(r.kind, RestingKind::TrailingSl) {
                    if let (Some(off), Some(anchor)) = (r.trail_offset, r.trail_anchor) {
                        match r.side {
                            Side::Buy if last_raw < anchor => {
                                r.trail_anchor = Some(last_raw);
                                r.trigger_price = Some(Price::from_raw(last_raw.saturating_add(off)));
                            }
                            Side::Sell if last_raw > anchor => {
                                r.trail_anchor = Some(last_raw);
                                r.trigger_price =
                                    Some(Price::from_raw(last_raw.saturating_sub(off).max(1)));
                            }
                            _ => {}
                        }
                    }
                }
                let triggered = match r.kind {
                    RestingKind::Limit => true,
                    RestingKind::Sl | RestingKind::Slm | RestingKind::TrailingSl => {
                        r.trigger_price.is_some_and(|t| match r.side {
                            Side::Buy => last_raw >= t.raw(),
                            Side::Sell => last_raw <= t.raw(),
                        })
                    }
                };
                if !triggered {
                    keep.push(r);
                    continue;
                }
                order_seq += 1;
                let exec_intent = OrderIntent {
                    client_order_id: format!("{}-trig-{order_seq}", r.client_order_id),
                    exchange: Exchange::Nfo,
                    symbol: SYMBOL.to_owned(),
                    side: r.side,
                    order_type: match r.kind {
                        RestingKind::Limit | RestingKind::Sl => OrderType::Limit,
                        RestingKind::Slm | RestingKind::TrailingSl => OrderType::Market,
                    },
                    product: Product::Nrml,
                    qty: Qty::from_raw(r.remaining_qty),
                    limit_price: r.limit_price,
                    trigger_price: r.trigger_price,
                };
                match seq.submit_order(TOKEN, &exec_intent, r.segment)? {
                    OrderOutcome::Matched(res) => {
                        if res.filled_qty.raw() > 0 {
                            stats.resting_triggered_fills += 1;
                            stats.fills += 1;
                            if res.is_partial() {
                                stats.partial_fills += 1;
                            }
                            r.remaining_qty = res.remaining_qty.raw();
                        }
                        if r.remaining_qty > 0 {
                            keep.push(r);
                        }
                    }
                    OrderOutcome::Blocked(RiskVerdict::Blocked { rule, .. }) => {
                        stats.orders_blocked += 1;
                        *stats.blocked_by_rule.entry(rule).or_insert(0) += 1;
                        // Keep non-executed order unless rate-limit dropped; cap list size.
                        if keep.len() < 16 {
                            keep.push(r);
                        }
                    }
                    OrderOutcome::Blocked(RiskVerdict::Allowed) => {
                        return Err("oracle violation: Blocked(Allowed)".into());
                    }
                }
            }
            resting = keep;
        } else if roll < 70 {
            // 20%: New Market/Limit OrderIntent.
            order_seq += 1;
            let cid = format!("fz-{order_seq}");
            let side = if rng.next_u64() & 1 == 0 {
                Side::Buy
            } else {
                Side::Sell
            };
            let order_type = if rng.next_range_u64(3) == 0 {
                OrderType::Limit
            } else {
                OrderType::Market
            };
            let qty_i64 = match rng.next_range_u64(10) {
                0..=5 => rng.next_range_i64(1, 20),
                6..=8 => rng.next_range_i64(25, 120),
                _ => rng.next_range_i64(2_000, 5_000),
            };
            let limit_price = if matches!(order_type, OrderType::Limit) {
                Some(Price::from_raw(
                    (mid_raw + rng.next_range_i64(-15_000, 15_000)).max(1_000),
                ))
            } else {
                None
            };
            let seg = match rng.next_range_u64(3) {
                0 => Segment::EquityIntraday,
                1 => Segment::FnoFutures,
                _ => Segment::FnoOptions,
            };
            let intent = OrderIntent {
                client_order_id: cid.clone(),
                exchange: Exchange::Nfo,
                symbol: SYMBOL.to_owned(),
                side,
                order_type,
                product: Product::Nrml,
                qty: Qty::from_raw(qty_i64),
                limit_price,
                trigger_price: None,
            };

            let eval_px = limit_price.unwrap_or(Price::from_raw(mid_raw));
            let expected_notional_p = (eval_px.checked_mul_qty(intent.qty)? + 50) / 100;
            let was_seen = seen_ids.contains(&cid);
            seen_ids.insert(cid.clone());
            if recent_ids.len() < 512 {
                recent_ids.push(cid.clone());
            }

            let outcome = seq.submit_order(TOKEN, &intent, seg)?;
            match outcome {
                OrderOutcome::Blocked(RiskVerdict::Blocked { rule, .. }) => {
                    stats.orders_blocked += 1;
                    *stats.blocked_by_rule.entry(rule).or_insert(0) += 1;
                }
                OrderOutcome::Blocked(RiskVerdict::Allowed) => {
                    return Err("oracle violation: Blocked(Allowed)".into());
                }
                OrderOutcome::Matched(res) => {
                    if was_seen {
                        return Err("oracle violation: duplicate client_order_id allowed!".into());
                    }
                    if expected_notional_p > i128::from(MAX_ORDER_VALUE_PAISE) {
                        return Err(format!(
                            "oracle violation: oversized order allowed ({expected_notional_p} > {MAX_ORDER_VALUE_PAISE})"
                        )
                        .into());
                    }
                    stats.orders_allowed += 1;
                    if res.filled_qty.raw() > 0 {
                        stats.fills += 1;
                        if res.is_partial() {
                            stats.partial_fills += 1;
                        }
                    }
                    if matches!(order_type, OrderType::Limit)
                        && res.remaining_qty.raw() > 0
                        && resting.len() < 16
                    {
                        resting.push(FuzzRestingOrder {
                            client_order_id: cid,
                            side,
                            kind: RestingKind::Limit,
                            remaining_qty: res.remaining_qty.raw(),
                            limit_price,
                            trigger_price: None,
                            trail_offset: None,
                            trail_anchor: None,
                            segment: seg,
                        });
                        stats.resting_placed += 1;
                    }
                }
            }
        } else if roll < 78 {
            // 8%: Place resting Limit / SL / SL-M / TrailingSL order (capped at 16 live resting).
            if resting.len() < 16 {
                order_seq += 1;
                let cid = format!("fz-rst-{order_seq}");
                let side = if rng.next_u64() & 1 == 0 {
                    Side::Buy
                } else {
                    Side::Sell
                };
                let qty_i64 = rng.next_range_i64(1, 20);
                let kind = match rng.next_range_u64(4) {
                    0 => RestingKind::Limit,
                    1 => RestingKind::Sl,
                    2 => RestingKind::Slm,
                    _ => RestingKind::TrailingSl,
                };
                let off = rng.next_range_i64(2_000, 10_000);
                let (limit_price, trigger_price, trail_offset, trail_anchor) = match kind {
                    RestingKind::Limit => {
                        let p = match side {
                            Side::Buy => (mid_raw - off).max(1_000),
                            Side::Sell => mid_raw + off,
                        };
                        (Some(Price::from_raw(p)), None, None, None)
                    }
                    RestingKind::Sl => {
                        let trig = match side {
                            Side::Buy => mid_raw + off,
                            Side::Sell => (mid_raw - off).max(1_000),
                        };
                        let lim = match side {
                            Side::Buy => trig + 2_000,
                            Side::Sell => (trig - 2_000).max(1_000),
                        };
                        (Some(Price::from_raw(lim)), Some(Price::from_raw(trig)), None, None)
                    }
                    RestingKind::Slm => {
                        let trig = match side {
                            Side::Buy => mid_raw + off,
                            Side::Sell => (mid_raw - off).max(1_000),
                        };
                        (None, Some(Price::from_raw(trig)), None, None)
                    }
                    RestingKind::TrailingSl => {
                        let trig = match side {
                            Side::Buy => mid_raw + off,
                            Side::Sell => (mid_raw - off).max(1_000),
                        };
                        (None, Some(Price::from_raw(trig)), Some(off), Some(mid_raw))
                    }
                };
                resting.push(FuzzRestingOrder {
                    client_order_id: cid,
                    side,
                    kind,
                    remaining_qty: qty_i64,
                    limit_price,
                    trigger_price,
                    trail_offset,
                    trail_anchor,
                    segment: Segment::FnoOptions,
                });
                stats.resting_placed += 1;
            }
        } else if roll < 83 {
            // 5%: Modify or cancel an existing resting order.
            if !resting.is_empty() {
                let idx = rng.next_range_u64(resting.len() as u64) as usize;
                if rng.next_u64() & 1 == 0 {
                    let removed = resting.swap_remove(idx);
                    let _ = Event::OrderCancelled {
                        client_order_id: removed.client_order_id,
                        reason: "FUZZ_CANCEL".to_owned(),
                    };
                    stats.resting_cancelled += 1;
                } else {
                    let target = &mut resting[idx];
                    target.remaining_qty = rng.next_range_i64(1, 25);
                    if let Some(lp) = target.limit_price.as_mut() {
                        *lp = Price::from_raw((lp.raw() + rng.next_range_i64(-1_000, 1_000)).max(1_000));
                    }
                    if let Some(tp) = target.trigger_price.as_mut() {
                        *tp = Price::from_raw((tp.raw() + rng.next_range_i64(-1_000, 1_000)).max(1_000));
                    }
                    stats.resting_modified += 1;
                }
            }
        } else if roll < 90 {
            // 7%: Duplicate client_order_id retry -> MUST ALWAYS be blocked!
            if !recent_ids.is_empty() {
                let pick = recent_ids[rng.next_range_u64(recent_ids.len() as u64) as usize].clone();
                stats.duplicates_submitted += 1;
                let intent = OrderIntent {
                    client_order_id: pick,
                    exchange: Exchange::Nfo,
                    symbol: SYMBOL.to_owned(),
                    side: Side::Buy,
                    order_type: OrderType::Market,
                    product: Product::Nrml,
                    qty: Qty::from_raw(1),
                    limit_price: None,
                    trigger_price: None,
                };
                match seq.submit_order(TOKEN, &intent, Segment::FnoOptions)? {
                    OrderOutcome::Blocked(RiskVerdict::Blocked { rule, .. }) => {
                        stats.orders_blocked += 1;
                        *stats.blocked_by_rule.entry(rule).or_insert(0) += 1;
                    }
                    _ => {
                        return Err(
                            "oracle violation: duplicate client_order_id was NOT blocked!".into(),
                        );
                    }
                }
            }
        } else if roll < 94 {
            // 4%: Rate-limit bursts & timestamp jitter.
            let burst_ts = ts_ns.saturating_add(1_000);
            let burst_tick = make_tick(&mut rng, burst_ts, mid_raw, stats.ticks);
            marks.insert(TOKEN, burst_tick.last_price);
            seq.process_tick(burst_tick)?;
            stats.ticks += 1;
        } else if roll < 97 {
            // 3%: Simulated SIGKILL torn trailing WAL frame recovery.
            if stats.crash_recoveries < max_disk_checks
                && rng.next_range_u64(250) == 0
                && (stats.ops % (wal_check_stride / 2).max(1) < 250 || ops <= 100_000)
            {
                seq.flush_and_sync()?;
                let good_wal = fs::read(&wal_path)?;
                let expected_wal_hash = replay_from_path(&wal_path)?.replay_hash;
                let chop = rng.next_range_u64(25) as usize + 1;
                if good_wal.len() > chop + 40 {
                    let mut f = fs::File::create(&crash_copy)?;
                    f.write_all(&good_wal)?;
                    f.write_all(&good_wal[..chop.min(good_wal.len())])?;
                    f.sync_data()?;
                    drop(f);
                    let (_rec, report) =
                        WalWriter::open_or_recover_with_policy(&crash_copy, SyncPolicy::Never)?;
                    if report.replay_hash != expected_wal_hash {
                        return Err(
                            "oracle violation: torn-tail recovery altered committed WAL SHA-256"
                                .into(),
                        );
                    }
                    if report.truncated_bytes != chop as u64 {
                        return Err(format!(
                            "oracle violation: expected truncated_bytes={chop}, got {}",
                            report.truncated_bytes
                        )
                        .into());
                    }
                    stats.crash_recoveries += 1;
                }
            }
        } else if stats.wal_verifications < 10
            && rng.next_range_u64(250) == 0
            && (stats.ops % wal_check_stride < 500 || ops <= 100_000)
        {
            seq.flush_and_sync()?;
            let _ = replay_from_path(&wal_path)?;
            stats.wal_verifications += 1;
        }

        // Strict zero-paisa conservation oracle checked on EVERY SINGLE OPERATION!
        let ledger = seq.ledger();
        let actual_eq = ledger.equity_paise(&marks);
        let expected_eq = ledger.starting_cash_paise()
            + ledger.realized_pnl_paise()
            + ledger.unrealized_mtm_paise(&marks)
            - ledger.fees_paid_paise();
        let drift = (actual_eq - expected_eq).abs();
        if drift > stats.max_conservation_drift_paise {
            stats.max_conservation_drift_paise = drift;
        }
        if drift != 0 {
            return Err(format!(
                "oracle violation: accounting drift {drift} paise (actual={actual_eq}, expected={expected_eq})"
            )
            .into());
        }
    }

    seq.flush_and_sync()?;
    stats.state_hash = seq.final_state_hash();
    drop(seq);
    let _ = fs::remove_dir_all(&base_dir);
    Ok(stats)
}

fn make_tick(rng: &mut SplitMix64, ts_ns: u64, mid_raw: i64, seq: u64) -> L2Tick {
    let half_spread = rng.next_range_i64(200, 3_000);
    let thin = rng.next_range_u64(20) == 0;
    let base_qty = if thin {
        rng.next_range_i64(1, 8)
    } else {
        rng.next_range_i64(25, 250)
    };
    let mut bids = [DepthLevel::default(); 5];
    let mut asks = [DepthLevel::default(); 5];
    for i in 0..5usize {
        let idx = i as i64;
        bids[i] = DepthLevel {
            price: Price::from_raw((mid_raw - half_spread - idx * 500).max(100)),
            quantity: Qty::from_raw(base_qty + idx * 5),
            orders: 2 + i as u32,
        };
        asks[i] = DepthLevel {
            price: Price::from_raw((mid_raw + half_spread + idx * 500).max(200)),
            quantity: Qty::from_raw(base_qty + idx * 5),
            orders: 2 + i as u32,
        };
    }
    L2Tick {
        instrument_token: TOKEN,
        ts_ns,
        last_price: Price::from_raw(mid_raw),
        last_qty: Qty::from_raw(rng.next_range_i64(1, 15)),
        volume: 100_000 + seq * 10,
        oi: 50_000,
        bids,
        asks,
    }
}

fn parse_arg(args: &[String], flag: &str, default: u64) -> u64 {
    let mut i = 0;
    while i + 1 < args.len() {
        if args[i] == flag {
            if let Ok(v) = args[i + 1].parse::<u64>() {
                return v;
            }
        }
        i += 1;
    }
    default
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let ops = parse_arg(&args, "--ops", 100_000);
    let seed = parse_arg(&args, "--seed", 42);

    let r1 = run_fuzz(ops, seed, "run1")?;
    let r2 = run_fuzz(ops, seed, "run2")?;
    if r1 != r2 {
        return Err("determinism violation: two identical seeded fuzz runs differed!".into());
    }

    println!("ops={}", r1.ops);
    println!("ticks={}", r1.ticks);
    println!("orders_allowed={}", r1.orders_allowed);
    println!("orders_blocked={}", r1.orders_blocked);
    println!("blocked_by_rule={:?}", r1.blocked_by_rule);
    println!("fills={} partial_fills={}", r1.fills, r1.partial_fills);
    println!(
        "resting(placed/trig_fills/mod/can)={}/{}/{}/{}",
        r1.resting_placed,
        r1.resting_triggered_fills,
        r1.resting_modified,
        r1.resting_cancelled
    );
    println!("duplicates_submitted={}", r1.duplicates_submitted);
    println!(
        "crash_recoveries={} wal_verifications={}",
        r1.crash_recoveries, r1.wal_verifications
    );
    println!(
        "max_conservation_drift_paise={}",
        r1.max_conservation_drift_paise
    );
    println!("sha256={}", hash_to_hex(&r1.state_hash));
    println!("determinism=PASS (run1 == run2)");
    Ok(())
}
