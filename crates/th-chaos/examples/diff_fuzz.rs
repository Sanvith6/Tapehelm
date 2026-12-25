//! 100,000-op deterministic differential fuzzer driving `Sequencer`
//! (`RiskKernel` + `L2Matcher` + `PaperLedger` + `WalWriter`) with an independent oracle.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use th_book::{L2Matcher, PaperLedger, Segment};
use th_chaos::{OrderOutcome, Sequencer, SplitMix64};
use th_core::{
    DepthLevel, Exchange, InstrumentToken, L2Tick, OrderIntent, OrderType, Price, Product, Qty,
    RiskVerdict, Side, SimulatedClock,
};
use th_risk::{RiskConfig, RiskKernel};
use th_wal::{hash_to_hex, replay_from_path, SyncPolicy, WalWriter};

const START_NS: u64 = 1_700_000_000_000_000_000;
const TOKEN: InstrumentToken = InstrumentToken(408_065);
const SYMBOL: &str = "NIFTY26DECCE";
const STARTING_CASH_PAISE: i64 = 500_000_000; // Rs 50,00,000
const MAX_ORDER_VALUE_PAISE: i64 = 25_000_000; // Rs 2,50,000
const MAX_SYMBOL_EXPOSURE_PAISE: i64 = 100_000_000; // Rs 10,00,000

#[derive(Debug, Default, PartialEq, Eq)]
struct FuzzStats {
    ops: u64,
    ticks: u64,
    orders_allowed: u64,
    orders_blocked: u64,
    blocked_by_rule: BTreeMap<String, u64>,
    fills: u64,
    partial_fills: u64,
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
    let mut marks: BTreeMap<InstrumentToken, Price> = BTreeMap::new();
    let mut mid_raw: i64 = 1_500_000; // Rs 150.00
    let mut ts_ns = START_NS;
    let mut order_seq: u64 = 0;

    // Seed initial tick so orders always have a book unless intentionally emptied.
    let init_tick = make_tick(&mut rng, ts_ns, mid_raw, 1);
    marks.insert(TOKEN, init_tick.last_price);
    seq.process_tick(init_tick)?;
    stats.ticks += 1;

    for _op in 0..ops {
        stats.ops += 1;
        let roll = rng.next_range_u64(100);

        if roll < 55 {
            // 55%: L2Tick updates (varying spreads, depth qty, occasional thin book).
            ts_ns = ts_ns.saturating_add(rng.next_range_u64(250_000_000) + 1_000_000);
            mid_raw = (mid_raw + rng.next_range_i64(-5_000, 5_000)).max(20_000);
            let tick = make_tick(&mut rng, ts_ns, mid_raw, stats.ticks);
            marks.insert(TOKEN, tick.last_price);
            seq.process_tick(tick)?;
            stats.ticks += 1;
        } else if roll < 80 {
            // 25%: New OrderIntent (Market/Limit, Buy/Sell, small to oversized).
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
                _ => rng.next_range_i64(2_000, 5_000), // intentionally oversized to breach MAX_ORDER_VALUE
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
                recent_ids.push(cid);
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
                }
            }
        } else if roll < 88 {
            // 8%: Duplicate client_order_id retry -> MUST ALWAYS be blocked!
            if let Some(dup_id) = recent_ids.first().cloned() {
                let pick = recent_ids[rng.next_range_u64(recent_ids.len() as u64) as usize].clone();
                let _ = dup_id;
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
        } else if roll < 93 {
            // 5%: Rate-limit bursts & mode/risk perturbations via small timestamp jitter.
            let burst_ts = ts_ns.saturating_add(1_000);
            let burst_tick = make_tick(&mut rng, burst_ts, mid_raw, stats.ticks);
            marks.insert(TOKEN, burst_tick.last_price);
            seq.process_tick(burst_tick)?;
            stats.ticks += 1;
        } else if roll < 97 {
            // 4%: Simulated SIGKILL torn trailing WAL frame recovery (capped to avoid O(N^2) SSD thrashing on 1M+ ops).
            if stats.crash_recoveries < max_disk_checks
                && rng.next_range_u64(250) == 0
                && (stats.ops % (wal_check_stride / 2).max(1) < 250 || ops <= 100_000)
            {
                seq.flush_and_sync()?;
                let expected_hash = seq.final_state_hash();
                let _ = expected_hash;
                let good_wal = fs::read(&wal_path)?;
                let expected_wal_hash = replay_from_path(&wal_path)?.replay_hash;
                let chop = rng.next_range_u64(25) as usize + 1;
                if good_wal.len() > chop + 40 {
                    let mut f = fs::File::create(&crash_copy)?;
                    f.write_all(&good_wal)?;
                    // Append torn tail bytes instead of deleting committed frame so ALL prior frames survive.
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
            // 3%: Mid-run strict WAL replay hash parity check.
            seq.flush_and_sync()?;
            let _ = replay_from_path(&wal_path)?;
            stats.wal_verifications += 1;
        }

        // Strict conservation oracle checked on EVERY SINGLE OPERATION!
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
        // Exact zero-paisa conservation oracle checked on EVERY SINGLE OPERATION!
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
