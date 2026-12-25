//! Isolated latency & throughput benchmark (zero tick dilution, integer math only).
//!
//! Measures 3 distinct workloads in `--release`:
//! 1. Tick-only hot path (100,000 `L2Tick` updates -> `L2Matcher` + `WalWriter`).
//! 2. Isolated order-only hot path (10,000 consecutive full orders under `Never` and `EveryNFrames(256)`).
//! 3. Cold 100,000-frame WAL replay throughput.

use std::fs;
use std::time::Instant;
use th_book::{L2Matcher, PaperLedger, Segment};
use th_chaos::{Sequencer, SplitMix64};
use th_core::{
    DepthLevel, Event, Exchange, InstrumentToken, L2Tick, OrderIntent, OrderType, Price, Product,
    Qty, Side, SimulatedClock,
};
use th_risk::{RiskConfig, RiskKernel};
use th_wal::{hash_to_hex, replay_stream, SyncPolicy, WalWriter};

const TICK_COUNT: u64 = 100_000;
const ORDER_COUNT: u64 = 10_000;
const START_NS: u64 = 1_700_000_000_000_000_000;
const TOKEN: InstrumentToken = InstrumentToken(408_065);

fn pct(sorted: &[u64], num: usize, den: usize) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let idx = ((sorted.len() - 1) * num) / den;
    sorted[idx]
}

struct OrderBenchResult {
    p50_ns: u64,
    p95_ns: u64,
    p99_ns: u64,
    p999_ns: u64,
    total_us: u64,
    hash: String,
}

fn bench_order_path(
    label: &str,
    policy: SyncPolicy,
) -> Result<OrderBenchResult, Box<dyn std::error::Error>> {
    let wal_path = std::env::temp_dir().join(format!("th_bench_ord_{label}.wal"));
    let _ = fs::remove_file(&wal_path);
    let (wal, _) = WalWriter::open_or_recover_with_policy(&wal_path, policy)?;
    let risk = RiskKernel::new(RiskConfig {
        max_orders_per_sec: 1_000_000,
        max_orders_per_min: 1_000_000,
        max_orders_per_day: 1_000_000,
        max_order_value_paise: 500_000_000,
        max_symbol_exposure_paise: 1_000_000_000,
        max_daily_loss_paise: 500_000_000,
        consecutive_loss_limit: 1_000_000,
        ..Default::default()
    });
    let mut seq = Sequencer::new(
        SimulatedClock::new(START_NS),
        risk,
        L2Matcher::new(),
        PaperLedger::new(1_000_000_000),
        wal,
    );

    // Warm L2 book once.
    let bid = DepthLevel {
        price: Price::from_raw(15_199_500),
        quantity: Qty::from_raw(500),
        orders: 5,
    };
    let ask = DepthLevel {
        price: Price::from_raw(15_200_500),
        quantity: Qty::from_raw(500),
        orders: 5,
    };
    seq.process_tick(L2Tick {
        instrument_token: TOKEN,
        ts_ns: START_NS,
        last_price: Price::from_raw(15_200_000),
        last_qty: Qty::from_raw(10),
        volume: 100_000,
        oi: 10_000,
        bids: [bid; 5],
        asks: [ask; 5],
    })?;

    let mut lats: Vec<u64> = Vec::with_capacity(ORDER_COUNT as usize);
    let t_total = Instant::now();
    for i in 0..ORDER_COUNT {
        let side = if i % 2 == 0 { Side::Buy } else { Side::Sell };
        let intent = OrderIntent {
            client_order_id: format!("iso-{i}"),
            exchange: Exchange::Nse,
            symbol: "INFY".to_owned(),
            side,
            order_type: OrderType::Market,
            product: Product::Mis,
            qty: Qty::from_raw(5),
            limit_price: None,
            trigger_price: None,
        };
        let t0 = Instant::now();
        let _ = seq.submit_order(TOKEN, &intent, Segment::EquityIntraday)?;
        lats.push(u64::try_from(t0.elapsed().as_nanos()).unwrap_or(u64::MAX));
    }
    seq.flush_and_sync()?;
    let total_us = t_total.elapsed().as_micros() as u64;
    let hash = hash_to_hex(&seq.final_state_hash());
    drop(seq);
    let _ = fs::remove_file(&wal_path);

    lats.sort_unstable();
    Ok(OrderBenchResult {
        p50_ns: pct(&lats, 50, 100),
        p95_ns: pct(&lats, 95, 100),
        p99_ns: pct(&lats, 99, 100),
        p999_ns: pct(&lats, 999, 1000),
        total_us,
        hash,
    })
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let json_mode = std::env::args().any(|a| a == "--json");

    // 1. Tick-only hot path (100,000 ticks).
    let tick_wal = std::env::temp_dir().join("th_bench_ticks_100k.wal");
    let _ = fs::remove_file(&tick_wal);
    let (mut wal, _) = WalWriter::open_or_recover_with_policy(&tick_wal, SyncPolicy::Never)?;
    let mut matcher = L2Matcher::new();
    let mut rng = SplitMix64::new(20_260_401);
    let mut mid: i64 = 15_200_000;
    let mut tick_lats: Vec<u64> = Vec::with_capacity(TICK_COUNT as usize);

    let t_ticks = Instant::now();
    for i in 0..TICK_COUNT {
        mid = (mid + rng.next_range_i64(-1_000, 1_000)).max(100_000);
        let bid = DepthLevel {
            price: Price::from_raw(mid - 500),
            quantity: Qty::from_raw(200),
            orders: 4,
        };
        let ask = DepthLevel {
            price: Price::from_raw(mid + 500),
            quantity: Qty::from_raw(200),
            orders: 4,
        };
        let tick = L2Tick {
            instrument_token: TOKEN,
            ts_ns: START_NS + i * 1_000_000,
            last_price: Price::from_raw(mid),
            last_qty: Qty::from_raw(10),
            volume: 100_000 + i,
            oi: 5_000,
            bids: [bid; 5],
            asks: [ask; 5],
        };
        let t0 = Instant::now();
        matcher.update_tick(tick);
        let _ = wal.append_at(tick.ts_ns, &Event::Tick(tick))?;
        tick_lats.push(u64::try_from(t0.elapsed().as_nanos()).unwrap_or(u64::MAX));
    }
    wal.flush_and_sync()?;
    let ticks_total_us = t_ticks.elapsed().as_micros().max(1) as u64;
    let wal_hash = wal.current_hash();
    drop(wal);
    let wal_bytes = fs::metadata(&tick_wal)?.len();
    let ticks_per_sec = (u128::from(TICK_COUNT) * 1_000_000) / u128::from(ticks_total_us);
    tick_lats.sort_unstable();

    // 2. Isolated order-only hot path (10,000 consecutive full orders).
    let o_never = bench_order_path("never", SyncPolicy::Never)?;
    let o_256 = bench_order_path("sync256", SyncPolicy::EveryNFrames(256))?;

    // 3. Cold WAL replay throughput.
    let mut replay_count: u64 = 0;
    let t_rep = Instant::now();
    let rep_hash = replay_stream(&tick_wal, |_| replay_count += 1)?;
    let rep_us = t_rep.elapsed().as_micros().max(1) as u64;
    let _ = fs::remove_file(&tick_wal);
    if rep_hash != wal_hash || replay_count != TICK_COUNT {
        return Err("cold WAL replay verification failed".into());
    }
    let frames_per_sec = (u128::from(TICK_COUNT) * 1_000_000) / u128::from(rep_us);
    let mb_per_sec = (u128::from(wal_bytes) * 1_000_000) / (u128::from(rep_us) * 1_048_576);

    if json_mode {
        println!(
            "{{\"tick_only\":{{\"count\":{TICK_COUNT},\"total_us\":{ticks_total_us},\"p50_ns\":{},\"p95_ns\":{},\"p99_ns\":{},\"p999_ns\":{},\"ticks_per_sec\":{ticks_per_sec}}},\"order_only_never\":{{\"count\":{ORDER_COUNT},\"total_us\":{},\"p50_ns\":{},\"p95_ns\":{},\"p99_ns\":{},\"p999_ns\":{}}},\"order_only_sync256\":{{\"count\":{ORDER_COUNT},\"total_us\":{},\"p50_ns\":{},\"p95_ns\":{},\"p99_ns\":{},\"p999_ns\":{}}},\"cold_wal_replay\":{{\"frames\":{TICK_COUNT},\"bytes\":{wal_bytes},\"elapsed_us\":{rep_us},\"frames_per_sec\":{frames_per_sec},\"mb_per_sec\":{mb_per_sec},\"sha256\":\"{}\"}}}}",
            pct(&tick_lats, 50, 100),
            pct(&tick_lats, 95, 100),
            pct(&tick_lats, 99, 100),
            pct(&tick_lats, 999, 1000),
            o_never.total_us,
            o_never.p50_ns,
            o_never.p95_ns,
            o_never.p99_ns,
            o_never.p999_ns,
            o_256.total_us,
            o_256.p50_ns,
            o_256.p95_ns,
            o_256.p99_ns,
            o_256.p999_ns,
            hash_to_hex(&rep_hash)
        );
    } else {
        println!(
            "[tick_only]        n={TICK_COUNT} total_ms={}.{:02} p50={}ns p95={}ns p99={}ns p999={}ns throughput={ticks_per_sec} ticks/s",
            ticks_total_us / 1_000,
            (ticks_total_us % 1_000) / 10,
            pct(&tick_lats, 50, 100),
            pct(&tick_lats, 95, 100),
            pct(&tick_lats, 99, 100),
            pct(&tick_lats, 999, 1000),
        );
        println!(
            "[order_only:never] n={ORDER_COUNT} total_ms={}.{:02} p50={}ns p95={}ns p99={}ns p999={}ns sha256={}",
            o_never.total_us / 1_000,
            (o_never.total_us % 1_000) / 10,
            o_never.p50_ns,
            o_never.p95_ns,
            o_never.p99_ns,
            o_never.p999_ns,
            &o_never.hash[..16],
        );
        println!(
            "[order_only:s256]  n={ORDER_COUNT} total_ms={}.{:02} p50={}ns p95={}ns p99={}ns p999={}ns sha256={}",
            o_256.total_us / 1_000,
            (o_256.total_us % 1_000) / 10,
            o_256.p50_ns,
            o_256.p95_ns,
            o_256.p99_ns,
            o_256.p999_ns,
            &o_256.hash[..16],
        );
        println!(
            "[cold_wal_replay]  n={TICK_COUNT} bytes={wal_bytes} elapsed_ms={}.{:02} throughput={frames_per_sec} frames/s ({mb_per_sec} MiB/s) sha256={}",
            rep_us / 1_000,
            (rep_us % 1_000) / 10,
            hash_to_hex(&rep_hash),
        );
    }
    Ok(())
}
