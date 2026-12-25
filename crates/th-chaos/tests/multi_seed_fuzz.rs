//! Multi-seed deterministic differential fuzz tests (`seeds = [1, 42, 999]`, 5,000 ops each).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::{BTreeMap, BTreeSet};
use tempfile::NamedTempFile;
use th_book::{L2Matcher, PaperLedger, Segment};
use th_chaos::{OrderOutcome, Sequencer, SplitMix64};
use th_core::{
    DepthLevel, Exchange, InstrumentToken, L2Tick, OrderIntent, OrderType, Price, Product, Qty,
    RiskVerdict, Side, SimulatedClock,
};
use th_risk::{RiskConfig, RiskKernel};
use th_wal::{SyncPolicy, WalWriter};

fn run_seed(seed: u64, ops: u64) -> [u8; 32] {
    let tmp = NamedTempFile::new().unwrap();
    let (wal, _) = WalWriter::open_or_recover_with_policy(tmp.path(), SyncPolicy::Never).unwrap();
    let risk = RiskKernel::new(RiskConfig {
        max_order_value_paise: 30_000_000,
        max_symbol_exposure_paise: 100_000_000,
        max_daily_loss_paise: 20_000_000,
        max_orders_per_sec: 9,
        ..Default::default()
    });
    let mut seq = Sequencer::new(
        SimulatedClock::new(1_700_000_000_000_000_000),
        risk,
        L2Matcher::new(),
        PaperLedger::new(500_000_000),
        wal,
    );
    let tok = InstrumentToken(408_065);
    let mut rng = SplitMix64::new(seed);
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut marks: BTreeMap<InstrumentToken, Price> = BTreeMap::new();
    let mut mid: i64 = 1_500_000;
    let mut ts = 1_700_000_000_000_000_000_u64;

    for i in 0..ops {
        ts += 250_000_000;
        if i == 0 || rng.next_range_u64(100) < 55 {
            mid = (mid + rng.next_range_i64(-4_000, 4_000)).max(20_000);
            let lvl = |p: i64, q: i64| DepthLevel {
                price: Price::from_raw(p.max(100)),
                quantity: Qty::from_raw(q),
                orders: 2,
            };
            let tick = L2Tick {
                instrument_token: tok,
                ts_ns: ts,
                last_price: Price::from_raw(mid),
                last_qty: Qty::from_raw(5),
                volume: 50_000 + i,
                oi: 10_000,
                bids: [lvl(mid - 500, 40); 5],
                asks: [lvl(mid + 500, 40); 5],
            };
            marks.insert(tok, tick.last_price);
            seq.process_tick(tick).unwrap();
        } else {
            let cid = if !seen.is_empty() && rng.next_range_u64(8) == 0 {
                seen.iter().next().unwrap().clone()
            } else {
                format!("ms-{seed}-{i}")
            };
            let was_seen = !seen.insert(cid.clone());
            let intent = OrderIntent {
                client_order_id: cid,
                exchange: Exchange::Nfo,
                symbol: "NIFTY26DECCE".to_owned(),
                side: if rng.next_u64() & 1 == 0 {
                    Side::Buy
                } else {
                    Side::Sell
                },
                order_type: OrderType::Market,
                product: Product::Nrml,
                qty: Qty::from_raw(rng.next_range_i64(1, 25)),
                limit_price: None,
                trigger_price: None,
            };
            match seq.submit_order(tok, &intent, Segment::FnoOptions).unwrap() {
                OrderOutcome::Matched(_) => {
                    assert!(!was_seen, "seed={seed}: duplicate ID matched");
                }
                OrderOutcome::Blocked(verdict) => {
                    assert!(
                        matches!(verdict, RiskVerdict::Blocked { .. }),
                        "seed={seed}: blocked outcome carried Allowed verdict"
                    );
                }
            }
        }
        let l = seq.ledger();
        let actual = l.equity_paise(&marks);
        let expected =
            l.starting_cash_paise() + l.realized_pnl_paise() + l.unrealized_mtm_paise(&marks)
                - l.fees_paid_paise();
        assert_eq!(actual, expected, "seed={seed} op={i}: drift={}", actual - expected);
    }
    seq.flush_and_sync().unwrap();
    seq.final_state_hash()
}

#[test]
fn multi_seed_5k_ops_zero_drift_and_deterministic() {
    for seed in [1_u64, 42_u64, 999_u64] {
        let h1 = run_seed(seed, 5_000);
        let h2 = run_seed(seed, 5_000);
        assert_eq!(h1, h2, "seed={seed} non-deterministic");
    }
}
