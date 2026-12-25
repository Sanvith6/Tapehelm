//! Thread-safe runtime state shared across HTTP, WebSocket, and background replay loops.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use th_audit::AuditReport;
use th_book::{L2Matcher, PaperLedger, Segment};
use th_core::{
    Clock, Event, ExecutionMode, FillEvent, InstrumentToken, L2Tick, OrderIntent, OrderType, Price,
    Product, Qty, RiskVerdict, Side, SystemClock,
};
use th_kite::{session_nudge_message, KiteAdapter, SessionState};
use th_risk::{PortfolioSnapshot, RiskConfig, RiskKernel};
use th_store::{analyze_option_chain_gex, ChainGexReport, Warehouse};
use th_wal::WalWriter;
use tokio::sync::broadcast;

const MAX_RISK_FEED: usize = 200;
const MAX_RECENT_FILLS: usize = 100;
const MAX_LATENCY_SAMPLES: usize = 2_000;

/// Durable WAL `SessionMarker` note written when the manual kill switch is latched.
pub const KILL_SWITCH_LATCHED_MARKER: &str = "KILL_SWITCH:LATCHED";
/// Durable WAL `SessionMarker` note for explicit future reset support.
pub const KILL_SWITCH_RESET_MARKER: &str = "KILL_SWITCH:RESET";

/// Recorded risk evaluation verdict for the live AI Risk Kernel feed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RiskFeedEvent {
    /// Timestamp in nanoseconds.
    pub ts_ns: u64,
    /// Client order identifier.
    pub client_order_id: String,
    /// Trading symbol.
    pub symbol: String,
    /// `"ALLOWED"` or `"BLOCKED"`.
    pub verdict: String,
    /// Blocking rule name, if blocked.
    pub rule: Option<String>,
    /// Human-readable reason, if blocked.
    pub reason: Option<String>,
    /// Evaluation + dispatch latency in nanoseconds.
    pub latency_ns: u64,
}

/// Recorded paper execution fill with itemized post-April 2026 fee breakdown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaperFillRecord {
    /// Client order identifier.
    pub client_order_id: String,
    /// Trading symbol.
    pub symbol: String,
    /// `"BUY"` or `"SELL"`.
    pub side: String,
    /// Executed quantity.
    pub filled_qty: i64,
    /// Unfilled remainder quantity.
    pub remaining_qty: i64,
    /// Volume-weighted average fill price scaled by `10_000`.
    pub avg_fill_price_e4: i64,
    /// Signed adverse slippage in raw price units.
    pub slippage_raw: i64,
    /// Total statutory + brokerage fee in paise.
    pub fees_paise: i64,
    /// Brokerage component in paise.
    pub brokerage_paise: i64,
    /// STT component in paise.
    pub stt_paise: i64,
    /// Exchange transaction charge in paise.
    pub exchange_txn_paise: i64,
    /// SEBI fee in paise.
    pub sebi_paise: i64,
    /// Stamp duty in paise.
    pub stamp_duty_paise: i64,
    /// GST in paise.
    pub gst_paise: i64,
}

/// Shared mutable engine state protected by a standard mutex for fast synchronous access.
pub struct EngineState {
    /// Runtime execution mode (`ReadOnly` or `PaperOnly`).
    pub mode: ExecutionMode,
    /// When `true`, this instance is a read-only WAL mirror (`tapehelm connect`) and rejects
    /// local order and kill-switch mutations with an explicit message.
    pub read_only_mirror: bool,
    /// Safe `kite-cli` subprocess adapter.
    pub kite: KiteAdapter,
    /// Pre-trade fail-closed risk kernel.
    pub risk: RiskKernel,
    /// 5-level L2 book matcher.
    pub matcher: L2Matcher,
    /// Paper portfolio ledger.
    pub ledger: PaperLedger,
    /// Append-only WAL writer.
    pub wal: WalWriter,
    /// Partitioned Parquet warehouse.
    pub warehouse: Warehouse,
    /// Default options underlying symbol.
    pub underlying: String,
    /// Latest mark prices keyed by token.
    pub marks: BTreeMap<InstrumentToken, Price>,
    /// Mapping between token and symbol name.
    pub token_symbols: BTreeMap<InstrumentToken, String>,
    /// Reverse mapping between symbol and token.
    pub symbol_tokens: BTreeMap<String, InstrumentToken>,
    /// Recent paper fills (newest first).
    pub recent_fills: VecDeque<PaperFillRecord>,
    /// Bounded recent risk verdicts (newest first).
    pub risk_feed: VecDeque<RiskFeedEvent>,
    /// Bounded nanosecond dispatch latency ring buffer.
    pub latencies_ns: VecDeque<u64>,
    /// Cached option-chain GEX report.
    pub cached_gex: Option<ChainGexReport>,
    /// Cached forensic audit report.
    pub cached_audit: Option<AuditReport>,
    /// Monotonic order counter.
    order_seq: u64,
    /// Wall clock source.
    clock: SystemClock,
}

/// Input parameters for [`EngineState::submit_paper_order`].
#[derive(Debug, Clone)]
pub struct PaperOrderParams {
    /// Exchange trading symbol.
    pub symbol: String,
    /// Exchange ticker (e.g., `NSE`, `NFO`).
    pub exchange: String,
    /// Buy or sell side.
    pub side: Side,
    /// Market or limit order type.
    pub order_type: OrderType,
    /// Margin / settlement product.
    pub product: Product,
    /// Positive order quantity.
    pub qty: Qty,
    /// Optional limit price.
    pub limit_price: Option<Price>,
    /// Optional caller-supplied idempotency key.
    pub client_order_id: Option<String>,
}

/// Top-level Axum application state.
#[derive(Clone)]
pub struct AppState {
    /// Shared engine mutex.
    pub engine: Arc<Mutex<EngineState>>,
    /// Per-launch 256-bit bearer token (64 hex chars).
    pub token: String,
    /// Broadcast channel pushing live JSON events to WebSocket subscribers.
    pub events_tx: broadcast::Sender<String>,
}

impl EngineState {
    /// Initializes a new runtime state with ₹10,00,000 paper capital.
    #[must_use]
    pub fn new(
        mode: ExecutionMode,
        kite: KiteAdapter,
        wal: WalWriter,
        warehouse: Warehouse,
        underlying: String,
    ) -> Self {
        let mut risk = RiskKernel::new(RiskConfig {
            mode,
            ..Default::default()
        });
        if wal_has_latched_kill_switch(wal.path()) {
            risk.trigger_manual_kill_switch();
        }
        Self {
            mode,
            read_only_mirror: false,
            kite,
            risk,
            matcher: L2Matcher::new(),
            ledger: PaperLedger::new(100_000_000),
            wal,
            warehouse,
            underlying,
            marks: BTreeMap::new(),
            token_symbols: BTreeMap::new(),
            symbol_tokens: BTreeMap::new(),
            recent_fills: VecDeque::new(),
            risk_feed: VecDeque::new(),
            latencies_ns: VecDeque::new(),
            cached_gex: None,
            cached_audit: None,
            order_seq: 0,
            clock: SystemClock,
        }
    }

    /// Latches the manual kill switch in memory and durably records it in the WAL.
    pub fn trip_manual_kill_switch(&mut self) -> Result<u64, String> {
        self.risk.trigger_manual_kill_switch();
        let now_ns = self.clock.now_ns();
        let seq = self
            .wal
            .append_at(
                now_ns,
                &Event::SessionMarker {
                    note: KILL_SWITCH_LATCHED_MARKER.to_owned(),
                },
            )
            .map_err(|e| e.to_string())?;
        self.wal.flush_and_sync().map_err(|e| e.to_string())?;
        Ok(seq)
    }

    /// Ingests a live or replayed `L2Tick`, updates book + marks, and appends to WAL.
    pub fn ingest_tick(&mut self, symbol: Option<&str>, tick: L2Tick) {
        self.marks.insert(tick.instrument_token, tick.last_price);
        if let Some(sym) = symbol {
            self.token_symbols
                .insert(tick.instrument_token, sym.to_owned());
            self.symbol_tokens
                .insert(sym.to_owned(), tick.instrument_token);
        }
        self.matcher.update_tick(tick);
        let _ = self.wal.append_at(tick.ts_ns, &Event::Tick(tick));
    }

    /// Returns `(p50_ns, p95_ns, p99_ns)` from recorded latency samples.
    #[must_use]
    pub fn latency_percentiles(&self) -> (u64, u64, u64) {
        if self.latencies_ns.is_empty() {
            return (0, 0, 0);
        }
        let mut sorted: Vec<u64> = self.latencies_ns.iter().copied().collect();
        sorted.sort_unstable();
        let n = sorted.len();
        (
            sorted[n / 2],
            sorted[(n * 95) / 100],
            sorted[(n * 99) / 100],
        )
    }

    /// Evaluates and simulates a paper order strictly through `RiskKernel` -> `L2Matcher`
    /// -> `PaperLedger` -> `WalWriter`. NEVER invokes live `kite orders place --confirm`.
    pub fn submit_paper_order(
        &mut self,
        params: PaperOrderParams,
    ) -> Result<serde_json::Value, String> {
        let PaperOrderParams {
            symbol,
            exchange,
            side,
            order_type,
            product,
            qty,
            limit_price,
            client_order_id,
        } = params;
        let symbol = symbol.as_str();
        let exchange = exchange.as_str();
        let t0 = Instant::now();
        let now_ns = self.clock.now_ns();

        let token = self
            .symbol_tokens
            .get(symbol)
            .copied()
            .or_else(|| self.matcher.iter_books().next().map(|(tok, _)| *tok))
            .ok_or_else(|| format!("no L2 liquidity cached for symbol '{symbol}'"))?;
        let mark_price = self.marks.get(&token).copied().unwrap_or(Price::ZERO);

        self.order_seq = self.order_seq.saturating_add(1);
        let cid = client_order_id.unwrap_or_else(|| format!("ui-{:06}", self.order_seq));
        let exch = th_kite::parse_exchange(exchange).map_err(|e| e.to_string())?;
        let intent = OrderIntent {
            client_order_id: cid.clone(),
            exchange: exch,
            symbol: symbol.to_owned(),
            side,
            order_type,
            product,
            qty,
            limit_price,
            trigger_price: None,
        };

        let mut sym_pos = BTreeMap::new();
        for (tok, pos) in self.ledger.positions() {
            if let Some(s) = self.token_symbols.get(tok) {
                sym_pos.insert(s.clone(), pos.qty);
            }
        }
        let snapshot = PortfolioSnapshot {
            realized_pnl_paise: self.ledger.realized_pnl_paise(),
            unrealized_mtm_paise: self.ledger.unrealized_mtm_paise(&self.marks),
            symbol_positions_qty: sym_pos,
        };

        let _ = self
            .wal
            .append_at(now_ns, &Event::OrderSubmitted(intent.clone()));
        let verdict = self.risk.evaluate(&intent, mark_price, &snapshot, now_ns);
        let _ = self.wal.append_at(
            now_ns,
            &Event::RiskEvaluated {
                client_order_id: cid.clone(),
                verdict: verdict.clone(),
            },
        );

        let latency_ns = u64::try_from(t0.elapsed().as_nanos()).unwrap_or(u64::MAX);
        self.record_latency(latency_ns);

        if let RiskVerdict::Blocked { rule, reason } = verdict {
            self.push_risk_event(RiskFeedEvent {
                ts_ns: now_ns,
                client_order_id: cid.clone(),
                symbol: symbol.to_owned(),
                verdict: "BLOCKED".to_owned(),
                rule: Some(rule.clone()),
                reason: Some(reason.clone()),
                latency_ns,
            });
            return Ok(serde_json::json!({
                "status": "blocked",
                "client_order_id": cid,
                "rule": rule,
                "reason": reason,
                "latency_ns": latency_ns
            }));
        }

        self.push_risk_event(RiskFeedEvent {
            ts_ns: now_ns,
            client_order_id: cid.clone(),
            symbol: symbol.to_owned(),
            verdict: "ALLOWED".to_owned(),
            rule: None,
            reason: None,
            latency_ns,
        });

        let segment = match (exchange.to_ascii_uppercase().as_str(), product) {
            ("NFO" | "BFO", _) if symbol.ends_with("CE") || symbol.ends_with("PE") => {
                Segment::FnoOptions
            }
            ("NFO" | "BFO", _) => Segment::FnoFutures,
            (_, Product::Cnc) => Segment::EquityDelivery,
            _ => Segment::EquityIntraday,
        };

        let match_res = self
            .matcher
            .match_order(token, &intent, segment)
            .map_err(|e| e.to_string())?;
        let mut filled_qty = 0_i64;
        if let Some(fill_price) = match_res.avg_fill_price {
            filled_qty = match_res.filled_qty.raw();
            let closed = self
                .ledger
                .apply_fill(token, side, match_res.filled_qty, fill_price, match_res.fees)
                .map_err(|e| e.to_string())?;
            if let Some(pnl) = closed {
                self.risk.record_trade_outcome(pnl, now_ns);
            }
            self.token_symbols.insert(token, symbol.to_owned());
            self.symbol_tokens.insert(symbol.to_owned(), token);

            let _ = self.wal.append_at(
                now_ns,
                &Event::OrderFilled(FillEvent {
                    order_id: format!("PAPER-{:06}", self.order_seq),
                    client_order_id: cid.clone(),
                    fill_price,
                    fill_qty: match_res.filled_qty,
                    fee_paise: match_res.fees.total_paise,
                    is_partial: match_res.is_partial(),
                }),
            );

            self.recent_fills.push_front(PaperFillRecord {
                client_order_id: cid.clone(),
                symbol: symbol.to_owned(),
                side: side.as_str().to_owned(),
                filled_qty,
                remaining_qty: match_res.remaining_qty.raw(),
                avg_fill_price_e4: fill_price.raw(),
                slippage_raw: match_res.slippage_raw,
                fees_paise: match_res.fees.total_paise,
                brokerage_paise: match_res.fees.brokerage_paise,
                stt_paise: match_res.fees.stt_paise,
                exchange_txn_paise: match_res.fees.exchange_txn_paise,
                sebi_paise: match_res.fees.sebi_paise,
                stamp_duty_paise: match_res.fees.stamp_duty_paise,
                gst_paise: match_res.fees.gst_paise,
            });
            while self.recent_fills.len() > MAX_RECENT_FILLS {
                let _ = self.recent_fills.pop_back();
            }
        }

        Ok(serde_json::json!({
            "status": "simulated",
            "dry_run": true,
            "client_order_id": cid,
            "filled_qty": filled_qty,
            "remaining_qty": match_res.remaining_qty.raw(),
            "avg_fill_price_e4": match_res.avg_fill_price.map(Price::raw),
            "slippage_raw": match_res.slippage_raw,
            "fees_paise": match_res.fees.total_paise,
            "latency_ns": latency_ns
        }))
    }

    /// Computes and caches the option-chain GEX report for `self.underlying`.
    pub fn refresh_gex(&mut self) -> Result<ChainGexReport, String> {
        let chain = self
            .kite
            .options_chain(&self.underlying, None, Some(6))
            .map_err(|e| e.to_string())?;
        let report = analyze_option_chain_gex(&chain, 7, 650);
        self.cached_gex = Some(report.clone());
        Ok(report)
    }

    /// Helper computing session nudge string when `kite doctor` reports unauthenticated/error.
    #[must_use]
    pub fn build_health_json(&self) -> serde_json::Value {
        let (ok, version, authenticated, user_id, session_nudge) = match self.kite.doctor(true) {
            Ok(doc) => {
                let nudge = if doc.authenticated {
                    None
                } else {
                    Some(session_nudge_message(SessionState::MissingSession).to_owned())
                };
                (doc.ok, doc.version, doc.authenticated, doc.user_id, nudge)
            }
            Err(th_kite::KiteError::CloudflareBlocked(_)) => (
                false,
                "unknown".to_owned(),
                false,
                None,
                Some(session_nudge_message(SessionState::CloudflareBlocked).to_owned()),
            ),
            Err(_) => (
                false,
                "offline".to_owned(),
                false,
                None,
                Some(session_nudge_message(SessionState::MissingSession).to_owned()),
            ),
        };
        let wh = self.warehouse.warehouse_stats();
        let mode_str = match self.mode {
            ExecutionMode::ReadOnly => "READ_ONLY",
            ExecutionMode::PaperOnly => "PAPER_ONLY",
            ExecutionMode::Replay => "REPLAY",
        };
        serde_json::json!({
            "kite_ok": ok,
            "kite_version": version,
            "authenticated": authenticated,
            "user_id": user_id,
            "session_nudge": session_nudge,
            "mode": mode_str,
            "kill_switch_tripped": self.risk.is_kill_switch_tripped(),
            "wal_seq": self.wal.next_seq_id().saturating_sub(1),
            "warehouse_stats": {
                "tick_files": wh.tick_files,
                "candle_files": wh.candle_files,
                "options_files": wh.options_files,
                "total_bytes": wh.total_bytes
            }
        })
    }

    fn record_latency(&mut self, ns: u64) {
        self.latencies_ns.push_back(ns);
        while self.latencies_ns.len() > MAX_LATENCY_SAMPLES {
            let _ = self.latencies_ns.pop_front();
        }
    }

    fn push_risk_event(&mut self, ev: RiskFeedEvent) {
        self.risk_feed.push_front(ev);
        while self.risk_feed.len() > MAX_RISK_FEED {
            let _ = self.risk_feed.pop_back();
        }
    }
}

/// Scans an existing WAL file and returns `true` if the latest kill-switch marker is latched.
fn wal_has_latched_kill_switch(path: &std::path::Path) -> bool {
    let Ok(replay) = th_wal::replay_from_path(path) else {
        return false;
    };
    let mut latched = false;
    for rec in replay.records {
        if let Event::SessionMarker { note } = rec.event {
            if note == KILL_SWITCH_LATCHED_MARKER {
                latched = true;
            } else if note == KILL_SWITCH_RESET_MARKER {
                latched = false;
            }
        }
    }
    latched
}
