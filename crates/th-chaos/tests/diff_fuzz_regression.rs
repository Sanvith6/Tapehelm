//! CI regression test executing a 10,000-op deterministic differential fuzz run.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;
use tempfile::NamedTempFile;
use th_book::{L2Matcher, PaperLedger, Segment};
use th_chaos::{OrderOutcome, Sequencer, SplitMix64};
use th_core::{
    DepthLevel, Exchange, InstrumentToken, L2Tick, OrderIntent, OrderType, Price, Product, Qty,
    RiskVerdict, Side, SimulatedClock,
};
use th_risk::{RiskConfig, RiskKernel};
use th_wal::{SyncPolicy, WalWriter};

fn run_once(ops: u64, seed: u64) -> ([u8; 32], u64, u64) {
    let wal_tmp = NamedTempFile::new().unwrap();
    let (wal, _) = WalWriter::open_or_recover_with_policy(wal_tmp.path(), SyncPolicy::Never).unwrap();
    let risk = RiskKernel::new(RiskConfig {
        max_order_value_paise: 25_000_000,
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
    let mut mid: i64 = 1_500_000;
    let mut ts = 1_700_000_000_000_000_000_u64;
    let mut marks = std::collections::BTreeMap::new();
    let mut resting: Vec<(Side, Price, i64)> = Vec::new();
    let mut trig_seq = 0u64;
    let mut allowed = 0u64;
    let mut blocked = 0u64;

    for i in 0..ops {
        ts += 200_000_000;
        let roll = rng.next_range_u64(100);
        if i == 0 || roll < 55 {
            mid = (mid + rng.next_range_i64(-3_000, 3_000)).max(20_000);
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
                volume: 10_000 + i,
                oi: 20_000,
                bids: [lvl(mid - 500, 50); 5],
                asks: [lvl(mid + 500, 50); 5],
            };
            marks.insert(tok, tick.last_price);
            seq.process_tick(tick).unwrap();

            // Trigger any resting SL-M orders crossed by the new tick.
            let mut keep = Vec::new();
            for (rside, trig, rqty) in resting.drain(..) {
                let hit = match rside {
                    Side::Buy => mid >= trig.raw(),
                    Side::Sell => mid <= trig.raw(),
                };
                if hit {
                    trig_seq += 1;
                    let intent = OrderIntent {
                        client_order_id: format!("reg-trig-{trig_seq}"),
                        exchange: Exchange::Nfo,
                        symbol: "NIFTY26DECCE".to_owned(),
                        side: rside,
                        order_type: OrderType::Market,
                        product: Product::Nrml,
                        qty: Qty::from_raw(rqty),
                        limit_price: None,
                        trigger_price: Some(trig),
                    };
                    if let OrderOutcome::Matched(_) =
                        seq.submit_order(tok, &intent, Segment::FnoOptions).unwrap()
                    {
                        allowed += 1;
                    } else {
                        blocked += 1;
                    }
                } else {
                    keep.push((rside, trig, rqty));
                }
            }
            resting = keep;
        } else if roll < 68 && resting.len() < 8 {
            // Park a resting SL-M order away from mid.
            let rside = if rng.next_u64() & 1 == 0 {
                Side::Buy
            } else {
                Side::Sell
            };
            let trig = Price::from_raw(match rside {
                Side::Buy => mid + 4_000,
                Side::Sell => (mid - 4_000).max(1_000),
            });
            resting.push((rside, trig, rng.next_range_i64(1, 10)));
        } else if roll < 74 && !resting.is_empty() {
            // Modify or cancel a resting order.
            let idx = rng.next_range_u64(resting.len() as u64) as usize;
            if rng.next_u64() & 1 == 0 {
                let _ = resting.swap_remove(idx);
            } else {
                resting[idx].2 = rng.next_range_i64(1, 12);
            }
        } else {
            let dup = !seen.is_empty() && rng.next_range_u64(5) == 0;
            let cid = if dup {
                seen.iter().next().unwrap().clone()
            } else {
                format!("reg-{i}")
            };
            let was_dup = !seen.insert(cid.clone());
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
                qty: Qty::from_raw(rng.next_range_i64(1, 20)),
                limit_price: None,
                trigger_price: None,
            };
            match seq.submit_order(tok, &intent, Segment::FnoOptions).unwrap() {
                OrderOutcome::Matched(_) => {
                    assert!(!was_dup, "duplicate ID must never match");
                    allowed += 1;
                }
                OrderOutcome::Blocked(RiskVerdict::Blocked { .. }) => blocked += 1,
                OrderOutcome::Blocked(RiskVerdict::Allowed) => {
                    panic!("invalid Blocked(Allowed)")
                }
            }
        }
        let ledger = seq.ledger();
        let actual = ledger.equity_paise(&marks);
        let expected = ledger.starting_cash_paise()
            + ledger.realized_pnl_paise()
            + ledger.unrealized_mtm_paise(&marks)
            - ledger.fees_paid_paise();
        assert_eq!(actual, expected, "exact 0-paisa conservation violated: drift={}", actual - expected);
    }
    seq.flush_and_sync().unwrap();
    (seq.final_state_hash(), allowed, blocked)
}

#[test]
fn diff_fuzz_10k_ops_deterministic() {
    let r1 = run_once(10_000, 20_260_401);
    let r2 = run_once(10_000, 20_260_401);
    assert_eq!(r1, r2);
    assert!(r1.1 > 0 && r1.2 > 0);
}
