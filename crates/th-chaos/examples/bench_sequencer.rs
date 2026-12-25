//! Benchmark example: runs 100,000 `L2Tick` events with periodic strategy orders
//! through the full `Sequencer` pipeline (`RiskKernel` -> `L2Matcher` -> `PaperLedger` -> `WalWriter`).

use std::time::Instant;
use th_book::{L2Matcher, PaperLedger, Segment};
use th_chaos::{Sequencer, SplitMix64};
use th_core::{
    DepthLevel, Exchange, InstrumentToken, L2Tick, OrderIntent, OrderType, Price, Product, Qty,
    Side, SimulatedClock,
};
use th_risk::{RiskConfig, RiskKernel};
use th_wal::{hash_to_hex, SyncPolicy, WalWriter};

const TICK_COUNT: u64 = 100_000;
const ORDER_EVERY: u64 = 500;
const START_NS: u64 = 1_700_000_000_000_000_000;

fn run_once(
    label: &str,
    seed: u64,
    sync_policy: SyncPolicy,
) -> Result<[u8; 32], Box<dyn std::error::Error>> {
    let wal_path = std::env::temp_dir().join(format!("tapehelm_bench_seq_{label}.wal"));
    let _ = std::fs::remove_file(&wal_path);

    let (wal, _) = WalWriter::open_or_recover_with_policy(&wal_path, sync_policy)?;
    let risk = RiskKernel::new(RiskConfig {
        max_orders_per_sec: 1_000,
        max_orders_per_min: 50_000,
        max_orders_per_day: 200_000,
        max_order_value_paise: 100_000_000,
        max_symbol_exposure_paise: 500_000_000,
        max_daily_loss_paise: 50_000_000,
        consecutive_loss_limit: 1_000,
        ..Default::default()
    });
    let mut seq = Sequencer::new(
        SimulatedClock::new(START_NS),
        risk,
        L2Matcher::new(),
        PaperLedger::new(500_000_000),
        wal,
    );

    let token = InstrumentToken(408_065);
    let mut rng = SplitMix64::new(seed);
    let mut latencies_ns: Vec<u64> = Vec::with_capacity(TICK_COUNT as usize);
    let mut mid_raw: i64 = 15_200_000;

    let t_total = Instant::now();
    for i in 0..TICK_COUNT {
        let delta = rng.next_range_i64(-1_000, 1_000);
        mid_raw = (mid_raw + delta).max(100_000);
        let ts_ns = START_NS + i * 1_000_000;
        let bid = DepthLevel {
            price: Price::from_raw(mid_raw - 500),
            quantity: Qty::from_raw(200),
            orders: 4,
        };
        let ask = DepthLevel {
            price: Price::from_raw(mid_raw + 500),
            quantity: Qty::from_raw(200),
            orders: 4,
        };
        let tick = L2Tick {
            instrument_token: token,
            ts_ns,
            last_price: Price::from_raw(mid_raw),
            last_qty: Qty::from_raw(10),
            volume: 100_000 + i,
            oi: 5_000,
            bids: [bid; 5],
            asks: [ask; 5],
        };

        let t0 = Instant::now();
        seq.process_tick(tick)?;
        if i > 0 && i % ORDER_EVERY == 0 {
            let side = if (i / ORDER_EVERY).is_multiple_of(2) {
                Side::Sell
            } else {
                Side::Buy
            };
            let intent = OrderIntent {
                client_order_id: format!("bench-{i}"),
                exchange: Exchange::Nse,
                symbol: "INFY".to_owned(),
                side,
                order_type: OrderType::Market,
                product: Product::Mis,
                qty: Qty::from_raw(5),
                limit_price: None,
                trigger_price: None,
            };
            let _ = seq.submit_order(token, &intent, Segment::EquityIntraday)?;
        }
        let elapsed_ns = u64::try_from(t0.elapsed().as_nanos()).unwrap_or(u64::MAX);
        latencies_ns.push(elapsed_ns);
    }
    seq.flush_and_sync()?;
    let total_us = t_total.elapsed().as_micros();
    let hash = seq.final_state_hash();
    let stats = seq.stats();
    drop(seq);
    let _ = std::fs::remove_file(&wal_path);

    latencies_ns.sort_unstable();
    let n = latencies_ns.len();
    let p50_ns = latencies_ns[n / 2];
    let p95_ns = latencies_ns[(n * 95) / 100];
    let p99_ns = latencies_ns[(n * 99) / 100];

    println!(
        "[{label}] ticks={} orders_allowed={} fills={} total_ms={}.{:02} p50_us={} ({}ns) p95_us={} ({}ns) p99_us={} ({}ns) sha256={}",
        stats.ticks_processed,
        stats.orders_allowed,
        stats.fills_executed,
        total_us / 1_000,
        (total_us % 1_000) / 10,
        p50_ns / 1_000,
        p50_ns,
        p95_ns / 1_000,
        p95_ns,
        p99_ns / 1_000,
        p99_ns,
        hash_to_hex(&hash)
    );

    Ok(hash)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let h1 = run_once("never_run1", 20_260_401, SyncPolicy::Never)?;
    let h2 = run_once("never_run2", 20_260_401, SyncPolicy::Never)?;
    if h1 != h2 {
        return Err("determinism check failed: final_state_hash mismatch".into());
    }
    let h3 = run_once("sync_256", 20_260_401, SyncPolicy::EveryNFrames(256))?;
    if h1 != h3 {
        return Err("determinism check failed: SyncPolicy changed final_state_hash".into());
    }
    println!("determinism=PASS (run1 == run2 == sync_256)");
    Ok(())
}
