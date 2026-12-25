//! Deterministic `Strategy` trait, fixed-point 1-minute `BarAggregator`, and
//! `Sequencer::run_with_strategy` harness (zero floats, shared with `th-py`).

use crate::scenarios::{ChaosStep, FaultEvent};
use crate::sequencer::{OrderOutcome, Sequencer, SequencerError};
use std::collections::BTreeMap;
use std::time::Instant;
use th_book::Segment;
use th_core::{FillEvent, InstrumentToken, L2Tick, OrderIntent, Price, Qty};

/// Nanoseconds in a 1-minute OHLCV bar bucket.
pub const BAR_INTERVAL_NS: u64 = 60_000_000_000;

/// Fixed-point 1-minute OHLCV bar constructed deterministically from [`L2Tick`]s.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OhlcBar {
    /// Instrument token.
    pub instrument_token: InstrumentToken,
    /// Bar bucket start timestamp in nanoseconds (multiple of `interval_ns`).
    pub bucket_start_ns: u64,
    /// Open price.
    pub open: Price,
    /// High price.
    pub high: Price,
    /// Low price.
    pub low: Price,
    /// Close price.
    pub close: Price,
    /// Traded volume delta accumulated inside this bar.
    pub volume: u64,
    /// Number of ticks folded into this bar.
    pub tick_count: u64,
}

/// Rolling fixed-interval OHLCV bar aggregator keyed by [`InstrumentToken`].
#[derive(Debug, Clone)]
pub struct BarAggregator {
    interval_ns: u64,
    active: BTreeMap<InstrumentToken, (OhlcBar, u64)>, // (bar, last_cum_volume)
}

impl Default for BarAggregator {
    fn default() -> Self {
        Self::new(BAR_INTERVAL_NS)
    }
}

impl BarAggregator {
    /// Creates a new aggregator with bucket width `interval_ns` (clamped `>= 1`).
    #[must_use]
    pub fn new(interval_ns: u64) -> Self {
        Self {
            interval_ns: interval_ns.max(1),
            active: BTreeMap::new(),
        }
    }

    /// Feeds `tick` into the aggregator. Returns `Some(closed_bar)` when a bucket rolls over.
    pub fn on_tick(&mut self, tick: &L2Tick) -> Option<OhlcBar> {
        let bucket = (tick.ts_ns / self.interval_ns) * self.interval_ns;
        let tok = tick.instrument_token;

        if let Some((bar, last_vol)) = self.active.get_mut(&tok) {
            if bar.bucket_start_ns == bucket {
                if tick.last_price > bar.high {
                    bar.high = tick.last_price;
                }
                if tick.last_price < bar.low {
                    bar.low = tick.last_price;
                }
                bar.close = tick.last_price;
                let dv = tick.volume.saturating_sub(*last_vol);
                bar.volume = bar.volume.saturating_add(dv);
                bar.tick_count = bar.tick_count.saturating_add(1);
                *last_vol = tick.volume;
                return None;
            }
            let closed = *bar;
            *bar = OhlcBar {
                instrument_token: tok,
                bucket_start_ns: bucket,
                open: tick.last_price,
                high: tick.last_price,
                low: tick.last_price,
                close: tick.last_price,
                volume: tick.last_qty.raw().max(0) as u64,
                tick_count: 1,
            };
            *last_vol = tick.volume;
            return Some(closed);
        }

        self.active.insert(
            tok,
            (
                OhlcBar {
                    instrument_token: tok,
                    bucket_start_ns: bucket,
                    open: tick.last_price,
                    high: tick.last_price,
                    low: tick.last_price,
                    close: tick.last_price,
                    volume: tick.last_qty.raw().max(0) as u64,
                    tick_count: 1,
                },
                tick.volume,
            ),
        );
        None
    }
}

/// Deterministic strategy interface executed synchronously inside [`Sequencer`].
pub trait Strategy {
    /// Invoked on every incoming 5-level [`L2Tick`]; returns zero or more order intents.
    fn on_tick(&mut self, tick: &L2Tick) -> Vec<OrderIntent>;

    /// Invoked whenever a 1-minute [`OhlcBar`] closes.
    fn on_bar(&mut self, _bar: &OhlcBar) -> Vec<OrderIntent> {
        Vec::new()
    }

    /// Invoked whenever an order fills (full or partial).
    fn on_fill(&mut self, _fill: &FillEvent) {}
}

/// Summary metrics returned by [`Sequencer::run_with_strategy`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StrategyRunReport {
    /// Total ticks processed.
    pub ticks: u64,
    /// Total closed 1-minute bars delivered to `on_bar`.
    pub bars: u64,
    /// Total order intents emitted by the strategy.
    pub orders_submitted: u64,
    /// Total orders allowed by [`th_risk::RiskKernel`].
    pub orders_allowed: u64,
    /// Total orders blocked by [`th_risk::RiskKernel`].
    pub orders_blocked: u64,
    /// Total fills executed.
    pub fills: u64,
    /// Net realized P&L after fees (`realized_pnl_paise - fees_paid_paise`).
    pub net_pnl_paise: i64,
    /// Total statutory and brokerage fees paid in paise.
    pub fees_paise: i64,
    /// Deterministic SHA-256 hash over final ledger state + WAL replay hash.
    pub final_state_hash: [u8; 32],
    /// Median (`p50`) per-tick dispatch latency in nanoseconds.
    pub p50_ns: u64,
    /// 99th-percentile (`p99`) per-tick dispatch latency in nanoseconds.
    pub p99_ns: u64,
}

impl Sequencer {
    /// Runs a deterministic stream of [`L2Tick`]s against `strategy`, aggregating 1-minute
    /// OHLCV bars and routing every emitted [`OrderIntent`] through `RiskKernel` ->
    /// `L2Matcher` -> `PaperLedger` -> `WalWriter`.
    pub fn run_with_strategy(
        &mut self,
        ticks: &[L2Tick],
        segment: Segment,
        strategy: &mut impl Strategy,
    ) -> Result<StrategyRunReport, SequencerError> {
        let mut agg = BarAggregator::default();
        let mut bars: u64 = 0;
        let mut orders_submitted: u64 = 0;
        let mut latencies: Vec<u64> = Vec::with_capacity(ticks.len());
        let mut fill_counter: u64 = 0;

        for tick in ticks {
            let t0 = Instant::now();
            self.process_tick(*tick)?;

            let mut intents = strategy.on_tick(tick);
            if let Some(closed_bar) = agg.on_tick(tick) {
                bars = bars.saturating_add(1);
                intents.extend(strategy.on_bar(&closed_bar));
            }

            for intent in intents {
                orders_submitted = orders_submitted.saturating_add(1);
                if let OrderOutcome::Matched(res) =
                    self.submit_order(tick.instrument_token, &intent, segment)?
                {
                    if let Some(fill_price) = res.avg_fill_price {
                        fill_counter = fill_counter.saturating_add(1);
                        let fill_ev = FillEvent {
                            order_id: format!("STR-{fill_counter:08}"),
                            client_order_id: intent.client_order_id.clone(),
                            fill_price,
                            fill_qty: Qty::from_raw(res.filled_qty.raw()),
                            fee_paise: res.fees.total_paise,
                            is_partial: res.is_partial(),
                        };
                        strategy.on_fill(&fill_ev);
                    }
                }
            }

            let elapsed = u64::try_from(t0.elapsed().as_nanos()).unwrap_or(u64::MAX);
            latencies.push(elapsed);
        }

        self.flush_and_sync()?;
        latencies.sort_unstable();
        let (p50_ns, p99_ns) = if latencies.is_empty() {
            (0, 0)
        } else {
            let n = latencies.len();
            (latencies[n / 2], latencies[(n * 99) / 100])
        };
        let stats = self.stats();
        let net_pnl_paise = self
            .ledger()
            .realized_pnl_paise()
            .saturating_sub(self.ledger().fees_paid_paise());

        Ok(StrategyRunReport {
            ticks: ticks.len() as u64,
            bars,
            orders_submitted,
            orders_allowed: stats.orders_allowed,
            orders_blocked: stats.orders_blocked,
            fills: stats.fills_executed,
            net_pnl_paise,
            fees_paise: self.ledger().fees_paid_paise(),
            final_state_hash: self.final_state_hash(),
            p50_ns,
            p99_ns,
        })
    }

    /// Runs a mixed [`ChaosStep`] tape (ticks + faults) while letting `strategy` react to ticks,
    /// bars, and fills deterministically.
    pub fn run_chaos_with_strategy(
        &mut self,
        steps: &[ChaosStep],
        segment: Segment,
        strategy: &mut impl Strategy,
    ) -> Result<StrategyRunReport, SequencerError> {
        let mut agg = BarAggregator::default();
        let mut ticks_seen: u64 = 0;
        let mut bars: u64 = 0;
        let mut orders_submitted: u64 = 0;
        let mut latencies: Vec<u64> = Vec::with_capacity(steps.len());
        let mut fill_counter: u64 = 0;

        for step in steps {
            match step {
                ChaosStep::Tick(tick) => {
                    let t0 = Instant::now();
                    self.process_tick(*tick)?;
                    ticks_seen = ticks_seen.saturating_add(1);
                    let mut intents = strategy.on_tick(tick);
                    if let Some(closed_bar) = agg.on_tick(tick) {
                        bars = bars.saturating_add(1);
                        intents.extend(strategy.on_bar(&closed_bar));
                    }
                    for intent in intents {
                        orders_submitted = orders_submitted.saturating_add(1);
                        if let OrderOutcome::Matched(res) =
                            self.submit_order(tick.instrument_token, &intent, segment)?
                        {
                            if let Some(fill_price) = res.avg_fill_price {
                                fill_counter = fill_counter.saturating_add(1);
                                strategy.on_fill(&FillEvent {
                                    order_id: format!("STR-{fill_counter:08}"),
                                    client_order_id: intent.client_order_id.clone(),
                                    fill_price,
                                    fill_qty: res.filled_qty,
                                    fee_paise: res.fees.total_paise,
                                    is_partial: res.is_partial(),
                                });
                            }
                        }
                    }
                    latencies.push(u64::try_from(t0.elapsed().as_nanos()).unwrap_or(u64::MAX));
                }
                ChaosStep::Order {
                    token,
                    intent,
                    segment: ord_seg,
                } => {
                    orders_submitted = orders_submitted.saturating_add(1);
                    let _ = self.submit_order(*token, intent, *ord_seg)?;
                }
                ChaosStep::Fault(fault) => {
                    let _: &FaultEvent = fault;
                    self.inject_fault(fault)?;
                }
            }
        }

        self.flush_and_sync()?;
        latencies.sort_unstable();
        let (p50_ns, p99_ns) = if latencies.is_empty() {
            (0, 0)
        } else {
            let n = latencies.len();
            (latencies[n / 2], latencies[(n * 99) / 100])
        };
        let stats = self.stats();
        let net_pnl_paise = self
            .ledger()
            .realized_pnl_paise()
            .saturating_sub(self.ledger().fees_paid_paise());

        Ok(StrategyRunReport {
            ticks: ticks_seen,
            bars,
            orders_submitted,
            orders_allowed: stats.orders_allowed,
            orders_blocked: stats.orders_blocked,
            fills: stats.fills_executed,
            net_pnl_paise,
            fees_paise: self.ledger().fees_paid_paise(),
            final_state_hash: self.final_state_hash(),
            p50_ns,
            p99_ns,
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::scenarios::{ChaosScenario, DEFAULT_SYMBOL};
    use tempfile::NamedTempFile;
    use th_book::{L2Matcher, PaperLedger};
    use th_core::{Exchange, OrderType, Product, Side, SimulatedClock};
    use th_risk::{RiskConfig, RiskKernel};
    use th_wal::{SyncPolicy, WalWriter};

    struct PingPongStrategy {
        seq: u64,
        fills: u64,
    }

    impl Strategy for PingPongStrategy {
        fn on_tick(&mut self, tick: &L2Tick) -> Vec<OrderIntent> {
            self.seq += 1;
            if self.seq == 2 {
                return vec![OrderIntent {
                    client_order_id: format!("pp-{}", self.seq),
                    exchange: Exchange::Nfo,
                    symbol: DEFAULT_SYMBOL.to_owned(),
                    side: Side::Buy,
                    order_type: OrderType::Market,
                    product: Product::Nrml,
                    qty: Qty::from_raw(5),
                    limit_price: None,
                    trigger_price: None,
                }];
            }
            let _ = tick;
            Vec::new()
        }

        fn on_fill(&mut self, _fill: &FillEvent) {
            self.fills += 1;
        }
    }

    #[test]
    fn run_with_strategy_is_deterministic_across_chaos_scenarios() {
        for scenario in [
            ChaosScenario::RateLimit429Storm,
            ChaosScenario::WsBlackoutPartialRace,
        ] {
            let run = || {
                let tmp = NamedTempFile::new().unwrap();
                let (wal, _) =
                    WalWriter::open_or_recover_with_policy(tmp.path(), SyncPolicy::Never).unwrap();
                let risk = RiskKernel::new(RiskConfig {
                    max_orders_per_sec: 100,
                    max_order_value_paise: 100_000_000,
                    max_symbol_exposure_paise: 200_000_000,
                    ..Default::default()
                });
                let mut seq = Sequencer::new(
                    SimulatedClock::new(1_700_000_000_000_000_000),
                    risk,
                    L2Matcher::new(),
                    PaperLedger::new(100_000_000),
                    wal,
                );
                let steps = scenario.generate(77, 1_700_000_000_000_000_000);
                let mut strat = PingPongStrategy { seq: 0, fills: 0 };
                let rep = seq
                    .run_chaos_with_strategy(&steps, Segment::FnoOptions, &mut strat)
                    .unwrap();
                (rep, strat.fills)
            };

            let (r1, f1) = run();
            let (r2, f2) = run();
            assert_eq!(r1.final_state_hash, r2.final_state_hash);
            assert_eq!(f1, f2);
            assert!(f1 >= 1);
            // Enforce the strict 250us latency budget in release builds; debug builds on
            // shared CI runners are unoptimized (`opt-level = 0`) and need headroom.
            let max_p99_ns = if cfg!(debug_assertions) {
                10_000_000
            } else {
                250_000
            };
            assert!(r1.p99_ns < max_p99_ns, "p99_ns={} >= {max_p99_ns}", r1.p99_ns);
        }
    }
}
