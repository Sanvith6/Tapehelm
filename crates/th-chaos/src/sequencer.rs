//! Single-writer deterministic sequencer wiring clock, risk kernel, L2 matcher,
//! paper ledger, and binary Write-Ahead Log.

use crate::scenarios::{ChaosStep, FaultEvent};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use th_book::{BookError, L2Matcher, MatchResult, PaperLedger, Segment};
use th_core::{
    Clock, Event, FillEvent, InstrumentToken, L2Tick, OrderIntent, Price, RiskVerdict,
    SimulatedClock,
};
use th_risk::{PortfolioSnapshot, RiskKernel};
use th_wal::{WalError, WalWriter};
use thiserror::Error;

/// Errors produced by the single-writer [`Sequencer`].
#[derive(Debug, Error)]
pub enum SequencerError {
    /// Underlying WAL append or recovery failure.
    #[error("wal error: {0}")]
    Wal(#[from] WalError),
    /// Order book matching or ledger failure.
    #[error("book error: {0}")]
    Book(#[from] BookError),
}

/// Outcome of submitting a single order intent through [`Sequencer::submit_order`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OrderOutcome {
    /// Order was blocked by the fail-closed risk kernel.
    Blocked(RiskVerdict),
    /// Order passed risk checks and was matched (possibly partially or zero-fill).
    Matched(MatchResult),
}

/// Cumulative diagnostic counters recorded by [`Sequencer`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SequencerStats {
    /// Total L2 ticks ingested.
    pub ticks_processed: u64,
    /// Total order intents allowed by the risk kernel.
    pub orders_allowed: u64,
    /// Total order intents blocked by the risk kernel.
    pub orders_blocked: u64,
    /// Total fills (full or partial) executed.
    pub fills_executed: u64,
    /// Total partial fills executed.
    pub partial_fills: u64,
    /// Total injected HTTP 429 faults observed.
    pub faults_http_429: u64,
    /// Total injected token exceptions observed.
    pub faults_token_exception: u64,
    /// Total injected WebSocket blackouts observed.
    pub faults_ws_blackout: u64,
    /// Total cancel race faults recorded.
    pub faults_cancel_race: u64,
}

/// Single-writer deterministic trading pipeline for offline replay and chaos verification.
pub struct Sequencer {
    clock: SimulatedClock,
    risk: RiskKernel,
    matcher: L2Matcher,
    ledger: PaperLedger,
    wal: WalWriter,
    marks: BTreeMap<InstrumentToken, Price>,
    symbol_positions: BTreeMap<String, i64>,
    stats: SequencerStats,
    fill_seq: u64,
}

impl Sequencer {
    /// Creates a new deterministic [`Sequencer`].
    #[must_use]
    pub fn new(
        clock: SimulatedClock,
        risk: RiskKernel,
        matcher: L2Matcher,
        ledger: PaperLedger,
        wal: WalWriter,
    ) -> Self {
        Self {
            clock,
            risk,
            matcher,
            ledger,
            wal,
            marks: BTreeMap::new(),
            symbol_positions: BTreeMap::new(),
            stats: SequencerStats::default(),
            fill_seq: 0,
        }
    }

    /// Runs an entire deterministic slice of [`ChaosStep`] events sequentially.
    pub fn run_steps(&mut self, steps: &[ChaosStep]) -> Result<(), SequencerError> {
        for step in steps {
            match step {
                ChaosStep::Tick(tick) => self.process_tick(*tick)?,
                ChaosStep::Order {
                    token,
                    intent,
                    segment,
                } => {
                    let _ = self.submit_order(*token, intent, *segment)?;
                }
                ChaosStep::Fault(fault) => self.inject_fault(fault)?,
            }
        }
        Ok(())
    }

    /// Advances the simulated clock, updates the L2 book and mark price, and appends to the WAL.
    pub fn process_tick(&mut self, tick: L2Tick) -> Result<(), SequencerError> {
        if tick.ts_ns > self.clock.now_ns() {
            self.clock.set(tick.ts_ns);
        }
        self.marks.insert(tick.instrument_token, tick.last_price);
        self.matcher.update_tick(tick);
        let _seq = self.wal.append_at(tick.ts_ns, &Event::Tick(tick))?;
        self.stats.ticks_processed = self.stats.ticks_processed.saturating_add(1);
        Ok(())
    }

    /// Evaluates `intent` through [`RiskKernel`], matches against [`L2Matcher`],
    /// updates [`PaperLedger`], and logs every event deterministically to the WAL.
    pub fn submit_order(
        &mut self,
        token: InstrumentToken,
        intent: &OrderIntent,
        segment: Segment,
    ) -> Result<OrderOutcome, SequencerError> {
        let now_ns = self.clock.now_ns();
        let _ = self
            .wal
            .append_at(now_ns, &Event::OrderSubmitted(intent.clone()))?;

        let mark_price = self
            .marks
            .get(&token)
            .copied()
            .unwrap_or(Price::ZERO);

        let snapshot = PortfolioSnapshot {
            realized_pnl_paise: self.ledger.realized_pnl_paise(),
            unrealized_mtm_paise: self.ledger.unrealized_mtm_paise(&self.marks),
            symbol_positions_qty: self.symbol_positions.clone(),
        };

        let verdict = self.risk.evaluate(intent, mark_price, &snapshot, now_ns);
        let _ = self.wal.append_at(
            now_ns,
            &Event::RiskEvaluated {
                client_order_id: intent.client_order_id.clone(),
                verdict: verdict.clone(),
            },
        )?;

        if !matches!(verdict, RiskVerdict::Allowed) {
            self.stats.orders_blocked = self.stats.orders_blocked.saturating_add(1);
            return Ok(OrderOutcome::Blocked(verdict));
        }
        self.stats.orders_allowed = self.stats.orders_allowed.saturating_add(1);

        let match_res = self.matcher.match_order(token, intent, segment)?;
        if let Some(fill_price) = match_res.avg_fill_price {
            self.fill_seq = self.fill_seq.saturating_add(1);
            let order_id = format!("ORD-{:08}", self.fill_seq);
            let closed_pnl = self.ledger.apply_fill(
                token,
                intent.side,
                match_res.filled_qty,
                fill_price,
                match_res.fees,
            )?;
            let new_pos_qty = self.ledger.position(token).qty;
            if new_pos_qty == 0 {
                self.symbol_positions.remove(&intent.symbol);
            } else {
                self.symbol_positions
                    .insert(intent.symbol.clone(), new_pos_qty);
            }
            if let Some(pnl) = closed_pnl {
                self.risk.record_trade_outcome(pnl, now_ns);
            }

            let fill_event = FillEvent {
                order_id,
                client_order_id: intent.client_order_id.clone(),
                fill_price,
                fill_qty: match_res.filled_qty,
                fee_paise: match_res.fees.total_paise,
                is_partial: match_res.is_partial(),
            };
            let _ = self.wal.append_at(now_ns, &Event::OrderFilled(fill_event))?;
            self.stats.fills_executed = self.stats.fills_executed.saturating_add(1);
            if match_res.is_partial() {
                self.stats.partial_fills = self.stats.partial_fills.saturating_add(1);
            }
        }

        Ok(OrderOutcome::Matched(match_res))
    }

    /// Handles a deterministic injected [`FaultEvent`] and logs a marker to the WAL.
    pub fn inject_fault(&mut self, fault: &FaultEvent) -> Result<(), SequencerError> {
        let now_ns = match fault {
            FaultEvent::Http429 { retry_after_ms } => {
                self.stats.faults_http_429 = self.stats.faults_http_429.saturating_add(1);
                let _ = retry_after_ms;
                self.clock.now_ns()
            }
            FaultEvent::TokenException { .. } => {
                self.stats.faults_token_exception =
                    self.stats.faults_token_exception.saturating_add(1);
                self.clock.now_ns()
            }
            FaultEvent::WsBlackout { duration_ns } => {
                self.stats.faults_ws_blackout = self.stats.faults_ws_blackout.saturating_add(1);
                self.clock.advance(*duration_ns)
            }
            FaultEvent::CancelRace { client_order_id } => {
                self.stats.faults_cancel_race = self.stats.faults_cancel_race.saturating_add(1);
                let ts = self.clock.now_ns();
                let _ = self.wal.append_at(
                    ts,
                    &Event::OrderCancelled {
                        client_order_id: client_order_id.clone(),
                        reason: "cancel-race-after-partial-fill".to_owned(),
                    },
                )?;
                return Ok(());
            }
        };

        let _ = self.wal.append_at(
            now_ns,
            &Event::SessionMarker {
                note: format!("fault:{fault:?}"),
            },
        )?;
        Ok(())
    }

    /// Flushes and fsyncs the underlying WAL.
    pub fn flush_and_sync(&mut self) -> Result<(), SequencerError> {
        self.wal.flush_and_sync()?;
        Ok(())
    }

    /// Returns cumulative sequencer statistics.
    #[must_use]
    pub const fn stats(&self) -> SequencerStats {
        self.stats
    }

    /// Returns the current simulated clock timestamp in nanoseconds.
    #[must_use]
    pub fn now_ns(&self) -> u64 {
        self.clock.now_ns()
    }

    /// Returns the underlying paper ledger.
    #[must_use]
    pub const fn ledger(&self) -> &PaperLedger {
        &self.ledger
    }

    /// Computes a deterministic SHA-256 digest over final cash, realized P&L, fees paid,
    /// all open positions (in sorted token order), and the WAL rolling replay hash.
    #[must_use]
    pub fn final_state_hash(&self) -> [u8; 32] {
        let mut h = Sha256::new();
        h.update(self.ledger.cash_paise().to_le_bytes());
        h.update(self.ledger.realized_pnl_paise().to_le_bytes());
        h.update(self.ledger.fees_paid_paise().to_le_bytes());
        for (tok, pos) in self.ledger.positions() {
            h.update(tok.0.to_le_bytes());
            h.update(pos.qty.to_le_bytes());
            h.update(pos.avg_entry_price.raw().to_le_bytes());
        }
        h.update(self.wal.current_hash());
        h.finalize().into()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::scenarios::ChaosScenario;
    use tempfile::NamedTempFile;
    use th_risk::RiskConfig;
    use th_wal::SyncPolicy;

    fn run_scenario_once(scenario: ChaosScenario, seed: u64) -> ([u8; 32], SequencerStats, u64) {
        let tmp = NamedTempFile::new().unwrap();
        let (wal, _) = WalWriter::open_or_recover_with_policy(tmp.path(), SyncPolicy::Never).unwrap();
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
        let steps = scenario.generate(seed, 1_700_000_000_000_000_000);
        seq.run_steps(&steps).unwrap();
        seq.flush_and_sync().unwrap();
        (seq.final_state_hash(), seq.stats(), seq.now_ns())
    }

    #[test]
    fn all_three_chaos_scenarios_are_deterministic_and_hit_expected_conditions() {
        // 1. ExpiryGammaSpike
        let (h1, s1, _) = run_scenario_once(ChaosScenario::ExpiryGammaSpike, 77);
        let (h2, s2, _) = run_scenario_once(ChaosScenario::ExpiryGammaSpike, 77);
        assert_eq!(h1, h2);
        assert_eq!(s1, s2);
        assert_eq!(s1.ticks_processed, 30);
        assert_eq!(s1.fills_executed, 4);

        // 2. RateLimit429Storm: duplicate order ID must be blocked!
        let (h3, s3, _) = run_scenario_once(ChaosScenario::RateLimit429Storm, 99);
        let (h4, _, _) = run_scenario_once(ChaosScenario::RateLimit429Storm, 99);
        assert_eq!(h3, h4);
        assert_eq!(s3.faults_http_429, 1);
        assert_eq!(s3.faults_token_exception, 1);
        assert!(s3.orders_blocked >= 1, "duplicate client_order_id must be blocked");

        // 3. WsBlackoutPartialRace: 12s gap + partial fill + cancel race.
        let start = 1_700_000_000_000_000_000_u64;
        let (h5, s5, end_ns) = run_scenario_once(ChaosScenario::WsBlackoutPartialRace, 123);
        let (h6, _, _) = run_scenario_once(ChaosScenario::WsBlackoutPartialRace, 123);
        assert_eq!(h5, h6);
        assert_eq!(s5.faults_ws_blackout, 1);
        assert_eq!(s5.faults_cancel_race, 1);
        assert_eq!(s5.partial_fills, 1);
        assert!(end_ns >= start + 12_000_000_000);
    }
}
