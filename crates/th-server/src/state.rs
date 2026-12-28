//! Thread-safe runtime state shared across HTTP, WebSocket, and background replay loops.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use th_audit::{AuditConfig, AuditReport};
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
const MAX_ORDER_NOTE_CHARS: usize = 160;
/// Maximum number of unique `EXCHANGE:SYMBOL` instruments tracked by the live tick supervisor.
pub const MAX_LIVE_SUBSCRIPTIONS: usize = 25;

/// Durable WAL `SessionMarker` note written when the manual kill switch is latched (legacy prefix).
pub const KILL_SWITCH_LATCHED_MARKER: &str = "KILL_SWITCH:LATCHED";
/// Prefix for structured kill-switch latch markers carrying timestamp and reason.
pub const KILL_SWITCH_LATCHED_PREFIX: &str = "KILL_SWITCH:LATCHED|";
/// Durable WAL `SessionMarker` note for explicit paper-only reset.
pub const KILL_SWITCH_RESET_PAPER_MARKER: &str = "KILL_SWITCH:RESET_PAPER";
/// Legacy durable WAL `SessionMarker` note recognized during replay.
pub const KILL_SWITCH_RESET_MARKER: &str = "KILL_SWITCH:RESET";
/// Prefix for durable WAL `SessionMarker` recording a newly parked resting paper order.
pub const PAPER_ORDER_OPEN_PREFIX: &str = "PAPER_ORDER_OPEN|";
/// Prefix for durable WAL `SessionMarker` recording an updated resting paper order.
pub const PAPER_ORDER_MODIFIED_PREFIX: &str = "PAPER_ORDER_MODIFIED|";
/// Prefix for durable WAL `SessionMarker` recording a closed (filled/cancelled) resting order.
pub const PAPER_ORDER_CLOSED_PREFIX: &str = "PAPER_ORDER_CLOSED|";
const DEFAULT_LEGACY_LATCH_REASON: &str = "Persisted WAL latch";
const MAX_LATCH_REASON_CHARS: usize = 120;

/// Parsed kill-switch state transition extracted from a WAL `SessionMarker`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KillSwitchMarkerEvent {
    /// Kill switch latched (supports both legacy `"KILL_SWITCH:LATCHED"` and metadata markers).
    Latched {
        /// Human-readable cause for the latch.
        reason: String,
        /// UTC epoch milliseconds when latched, if recorded.
        latched_at_utc_ms: Option<i64>,
    },
    /// Kill switch explicitly disarmed (`KILL_SWITCH:RESET_PAPER` or legacy `KILL_SWITCH:RESET`).
    Reset,
}

/// Sanitizes a kill-switch latch reason for safe WAL serialization and UI display.
#[must_use]
pub fn sanitize_latch_reason(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control())
        .map(|c| if c == '|' { '/' } else { c })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return DEFAULT_LEGACY_LATCH_REASON.to_owned();
    }
    trimmed.chars().take(MAX_LATCH_REASON_CHARS).collect()
}

/// Encodes a backwards-compatible WAL `SessionMarker` carrying UTC timestamp and reason.
#[must_use]
pub fn format_kill_switch_latched_marker(reason: &str, latched_at_utc_ms: i64) -> String {
    let clean = sanitize_latch_reason(reason);
    format!("{KILL_SWITCH_LATCHED_PREFIX}ts={latched_at_utc_ms}|reason={clean}")
}

/// Parses either a legacy `"KILL_SWITCH:LATCHED"` marker or a structured metadata marker.
#[must_use]
pub fn parse_kill_switch_marker(note: &str) -> Option<KillSwitchMarkerEvent> {
    if note == KILL_SWITCH_LATCHED_MARKER {
        return Some(KillSwitchMarkerEvent::Latched {
            reason: DEFAULT_LEGACY_LATCH_REASON.to_owned(),
            latched_at_utc_ms: None,
        });
    }
    if let Some(rest) = note.strip_prefix(KILL_SWITCH_LATCHED_PREFIX) {
        let mut ts: Option<i64> = None;
        let mut reason: Option<String> = None;
        for part in rest.split('|') {
            if let Some(val) = part.strip_prefix("ts=") {
                ts = val.trim().parse::<i64>().ok().filter(|&v| v > 0);
            } else if let Some(val) = part.strip_prefix("reason=") {
                let clean = sanitize_latch_reason(val);
                if !clean.is_empty() {
                    reason = Some(clean);
                }
            }
        }
        return Some(KillSwitchMarkerEvent::Latched {
            reason: reason.unwrap_or_else(|| DEFAULT_LEGACY_LATCH_REASON.to_owned()),
            latched_at_utc_ms: ts,
        });
    }
    if note == KILL_SWITCH_RESET_MARKER || note == KILL_SWITCH_RESET_PAPER_MARKER {
        return Some(KillSwitchMarkerEvent::Reset);
    }
    None
}

fn now_utc_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

fn default_risk_source() -> String {
    "UI".to_owned()
}

/// Valid verdict source tags accepted by `RiskFeedEvent` and `/api/risk/agent-event`.
pub const ALLOWED_RISK_SOURCES: &[&str] = &["UI", "OPENALGO", "MCP", "HOOK_GUARD", "KITE_PROXY"];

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
    /// Verdict origin tag (`"UI"`, `"OPENALGO"`, `"MCP"`, `"HOOK_GUARD"`, `"KITE_PROXY"`).
    #[serde(default = "default_risk_source")]
    pub source: String,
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
    /// Optional operator thesis note attached to the order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Resting paper order (`LIMIT`, `SL`, `SL-M`, or `TRAILING_SL`) awaiting fill or trigger.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenPaperOrder {
    /// Simulator order identifier (e.g., `"PAPER-000001"`).
    pub order_id: String,
    /// Caller or generated client order identifier.
    pub client_order_id: String,
    /// Exchange trading symbol.
    pub symbol: String,
    /// Exchange ticker (e.g., `"NFO"`, `"NSE"`).
    pub exchange: String,
    /// Instrument token bound to this resting order.
    pub instrument_token: u32,
    /// `"BUY"` or `"SELL"`.
    pub side: String,
    /// `"LIMIT"`, `"SL"`, `"SL-M"`, or `"TRAILING_SL"`.
    pub order_type: String,
    /// `"CNC"`, `"MIS"`, `"NRML"`, or `"MTF"`.
    pub product: String,
    /// Original submitted quantity.
    pub qty: i64,
    /// Remaining unfilled quantity.
    pub remaining_qty: i64,
    /// Limit price scaled by `10_000` (for `LIMIT` / `SL`).
    pub limit_price_e4: Option<i64>,
    /// Trigger price scaled by `10_000` (for `SL` / `SL-M` / `TRAILING_SL`).
    pub trigger_price_e4: Option<i64>,
    /// Fixed trailing offset scaled by `10_000` (for `TRAILING_SL`).
    pub trailing_offset_e4: Option<i64>,
    /// Extreme favorable `last_price` observed since creation (for `TRAILING_SL`).
    pub trail_anchor_e4: Option<i64>,
    /// Optional operator note (trimmed, capped at 160 chars).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Order creation timestamp in nanoseconds.
    pub created_ts_ns: u64,
}

/// Extended paper order metadata for `SL`, `SL-M`, `TRAILING_SL`, and operator notes.
#[derive(Debug, Clone, Default)]
pub struct ExtendedOrderMeta {
    /// Explicit order type label (`"MARKET"`, `"LIMIT"`, `"SL"`, `"SL-M"`, `"TRAILING_SL"`).
    pub order_type_label: Option<String>,
    /// Optional trigger price (required for `SL` / `SL-M`).
    pub trigger_price: Option<Price>,
    /// Optional positive trailing offset (required for `TRAILING_SL`).
    pub trailing_offset: Option<Price>,
    /// Optional short operator note.
    pub note: Option<String>,
    /// Optional verdict origin tag (defaults to `"UI"`).
    pub source: Option<String>,
    /// True when an upstream `kite --confirm` flag was stripped/blocked by the sandbox proxy.
    pub live_confirm_blocked: bool,
}

/// Callback interface installed in `tapehelm connect` (write-forwarding mode) to proxy
/// local paper mutations over encrypted `/rpc/v1/sync` to the remote `tapehelm daemon`.
pub trait RemoteForwarder: Send + Sync {
    /// Forwards a `SubmitPaperOrder` RPC request and triggers an immediate WAL catch-up.
    fn submit_order(
        &self,
        params: &PaperOrderParams,
        meta: &ExtendedOrderMeta,
    ) -> Result<serde_json::Value, String>;

    /// Forwards a `CancelPaperOrder` RPC request and triggers an immediate WAL catch-up.
    fn cancel_order(&self, order_id: &str) -> Result<serde_json::Value, String>;

    /// Forwards a `ModifyPaperOrder` RPC request and triggers an immediate WAL catch-up.
    fn modify_order(
        &self,
        order_id: &str,
        qty: Option<Qty>,
        limit_price: Option<Price>,
        trigger_price: Option<Price>,
    ) -> Result<serde_json::Value, String>;

    /// Forwards a `TripKillSwitch` RPC request and triggers an immediate WAL catch-up.
    fn trip_kill_switch(&self) -> Result<(), String>;
}

/// Shared mutable engine state protected by a standard mutex for fast synchronous access.
pub struct EngineState {
    /// Runtime execution mode (`ReadOnly` or `PaperOnly`).
    pub mode: ExecutionMode,
    /// When `true`, offline `GET /api/gex` falls back to a deterministic synthetic option chain
    /// so `--demo-replay` renders live Greeks & GEX without requiring a `kite` binary.
    pub demo_replay: bool,
    /// When `true`, this instance is a read-only WAL mirror (`tapehelm connect --read-only`)
    /// and rejects local order and kill-switch mutations with `403`.
    pub read_only_mirror: bool,
    /// Optional encrypted RPC write-forwarder installed by default in `tapehelm connect`.
    pub remote_forwarder: Option<Arc<dyn RemoteForwarder>>,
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
    /// Active audit configuration (carries dynamic `max_daily_loss_paise`).
    pub audit_config: AuditConfig,
    /// Latest mark prices keyed by token.
    pub marks: BTreeMap<InstrumentToken, Price>,
    /// Mapping from numeric instrument token to `(exchange, tradingsymbol)` (e.g. `408065 -> ("NSE", "INFY")`).
    pub token_to_symbol: std::collections::HashMap<u32, (String, String)>,
    /// Mapping between token and symbol name.
    pub token_symbols: BTreeMap<InstrumentToken, String>,
    /// Reverse mapping between symbol and token.
    pub symbol_tokens: BTreeMap<String, InstrumentToken>,
    /// Latest opening entry thesis note per open position token.
    pub position_theses: BTreeMap<InstrumentToken, String>,
    /// Product type (`MIS` / `CNC` / `NRML` / `MTF`) tracked per open position token.
    pub position_products: BTreeMap<InstrumentToken, Product>,
    /// Whether `cached_audit` was preloaded from the bundled sample tradebook fixture.
    pub audit_is_sample: bool,
    /// Active resting paper orders (`LIMIT`, `SL`, `SL-M`, `TRAILING_SL`).
    pub open_orders: Vec<OpenPaperOrder>,
    /// Recently cancelled paper orders (newest first, bounded to `MAX_RECENT_FILLS`).
    pub cancelled_orders: VecDeque<OpenPaperOrder>,
    /// Recent paper fills (newest first).
    pub recent_fills: VecDeque<PaperFillRecord>,
    /// Bounded recent risk verdicts (newest first).
    pub risk_feed: VecDeque<RiskFeedEvent>,
    /// Bounded two-key human approval queue for `GuardMode::Approve`.
    pub approvals: crate::approvals::ApprovalQueue,
    /// Bounded nanosecond dispatch latency ring buffer.
    pub latencies_ns: VecDeque<u64>,
    /// Cached option-chain GEX report.
    pub cached_gex: Option<ChainGexReport>,
    /// Cached forensic audit report.
    pub cached_audit: Option<AuditReport>,
    /// TTL-cached strictly read-only `My Kite` account snapshot.
    pub kite_account_cache: Option<(Instant, th_kite::KiteAccountSnapshot)>,
    /// Optional watch sender notifying the live `kite stream ticks` supervisor of dynamic
    /// `EXCHANGE:SYMBOL` additions from `POST /api/market/subscribe`.
    pub live_subscriptions: Option<tokio::sync::watch::Sender<Vec<String>>>,
    /// Human-readable reason the kill switch is currently latched, if any.
    pub kill_switch_reason: Option<String>,
    /// UTC epoch milliseconds when the kill switch was latched, if recorded.
    pub kill_switch_latched_at_ms: Option<i64>,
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
        let recovered = wal_recover_state(wal.path());
        let (kill_switch_reason, kill_switch_latched_at_ms) = match recovered.kill_switch {
            Some((reason, ts_ms)) => {
                risk.trigger_manual_kill_switch();
                (Some(reason), ts_ms)
            }
            None => (None, None),
        };
        let mut token_symbols = BTreeMap::new();
        let mut symbol_tokens = BTreeMap::new();
        let mut token_to_symbol = std::collections::HashMap::new();
        for o in &recovered.open_orders {
            let tok = InstrumentToken(o.instrument_token);
            token_to_symbol.insert(tok.0, (o.exchange.clone(), o.symbol.clone()));
            token_symbols.insert(tok, o.symbol.clone());
            symbol_tokens.insert(o.symbol.clone(), tok);
        }
        Self {
            mode,
            demo_replay: false,
            read_only_mirror: false,
            remote_forwarder: None,
            kite,
            risk,
            matcher: L2Matcher::new(),
            ledger: PaperLedger::new(100_000_000),
            wal,
            warehouse,
            underlying,
            audit_config: AuditConfig::default(),
            marks: recovered.marks,
            token_to_symbol,
            token_symbols,
            symbol_tokens,
            position_theses: BTreeMap::new(),
            position_products: BTreeMap::new(),
            audit_is_sample: false,
            open_orders: recovered.open_orders,
            cancelled_orders: VecDeque::new(),
            recent_fills: VecDeque::new(),
            risk_feed: VecDeque::new(),
            approvals: crate::approvals::ApprovalQueue::new(),
            latencies_ns: VecDeque::new(),
            cached_gex: None,
            cached_audit: None,
            kite_account_cache: None,
            live_subscriptions: None,
            kill_switch_reason,
            kill_switch_latched_at_ms,
            order_seq: recovered.max_order_seq,
            clock: SystemClock,
        }
    }

    /// Latches the manual kill switch in memory with default reason and durably records it in the WAL.
    pub fn trip_manual_kill_switch(&mut self) -> Result<u64, String> {
        self.trip_manual_kill_switch_with_reason("Manual panic button")
    }

    /// Latches the kill switch in memory with an explicit cause and UTC timestamp, durably persisted in the WAL.
    pub fn trip_manual_kill_switch_with_reason(&mut self, reason: &str) -> Result<u64, String> {
        let clean_reason = sanitize_latch_reason(reason);
        let ts_ms = now_utc_millis();
        self.risk.trigger_manual_kill_switch();
        self.kill_switch_reason = Some(clean_reason.clone());
        self.kill_switch_latched_at_ms = Some(ts_ms);
        let now_ns = self.clock.now_ns();
        let seq = self
            .wal
            .append_at(
                now_ns,
                &Event::SessionMarker {
                    note: format_kill_switch_latched_marker(&clean_reason, ts_ms),
                },
            )
            .map_err(|e| e.to_string())?;
        self.wal.flush_and_sync().map_err(|e| e.to_string())?;
        Ok(seq)
    }

    /// Disarms the manual kill switch ONLY in `PaperOnly` mode and appends an auditable
    /// `KILL_SWITCH:RESET_PAPER` marker to the WAL so the audit trail remains tamper-evident.
    pub fn reset_paper_kill_switch(&mut self) -> Result<u64, String> {
        if !matches!(self.mode, ExecutionMode::PaperOnly) {
            return Err("kill-switch reset is strictly restricted to PAPER_ONLY mode".to_owned());
        }
        self.risk.reset_manual_kill_switch();
        self.kill_switch_reason = None;
        self.kill_switch_latched_at_ms = None;
        let now_ns = self.clock.now_ns();
        let seq = self
            .wal
            .append_at(
                now_ns,
                &Event::SessionMarker {
                    note: KILL_SWITCH_RESET_PAPER_MARKER.to_owned(),
                },
            )
            .map_err(|e| e.to_string())?;
        self.wal.flush_and_sync().map_err(|e| e.to_string())?;
        Ok(seq)
    }

    /// Appends `display` (`EXCHANGE:SYMBOL`) to the deduplicated live stream subscription list
    /// (capped at [`MAX_LIVE_SUBSCRIPTIONS`], preserving exchange prefix) and notifies the
    /// running stream supervisor via `live_subscriptions`. Returns `true` when the list changed.
    pub fn add_live_subscription(&mut self, display: &str) -> bool {
        let clean = display.trim().to_ascii_uppercase();
        if clean.is_empty() || self.demo_replay {
            return false;
        }
        let Some(ref tx) = self.live_subscriptions else {
            return false;
        };
        let mut list = tx.borrow().clone();
        if list.iter().any(|s| s.eq_ignore_ascii_case(&clean)) {
            return false;
        }
        if list.len() >= MAX_LIVE_SUBSCRIPTIONS {
            return false;
        }
        list.push(clean);
        tx.send(list).is_ok()
    }

    /// Registers an explicit `instrument_token -> (exchange, tradingsymbol)` mapping.
    pub fn register_token_symbol(
        &mut self,
        token: InstrumentToken,
        exchange: &str,
        symbol: &str,
    ) {
        let (exch, sym) = if let Some((pfx, rest)) = symbol.trim().split_once(':') {
            (
                pfx.trim().to_ascii_uppercase(),
                rest.trim().to_ascii_uppercase(),
            )
        } else {
            (
                exchange.trim().to_ascii_uppercase(),
                symbol.trim().to_ascii_uppercase(),
            )
        };
        if sym.is_empty() {
            return;
        }
        let clean_exch = if exch.is_empty() {
            if sym.ends_with("CE") || sym.ends_with("PE") || sym.ends_with("FUT") {
                "NFO".to_owned()
            } else {
                "NSE".to_owned()
            }
        } else {
            exch
        };
        self.token_to_symbol
            .insert(token.0, (clean_exch, sym.clone()));
        self.token_symbols.insert(token, sym.clone());
        self.symbol_tokens.insert(sym, token);
    }

    /// Ingests a live or replayed `L2Tick`, updates book + marks, appends to WAL,
    /// and updates/triggers any resting paper orders on this instrument.
    pub fn ingest_tick(&mut self, symbol: Option<&str>, tick: L2Tick) {
        self.marks.insert(tick.instrument_token, tick.last_price);
        if let Some(raw) = symbol {
            if let Some((exch, sym)) = raw.trim().split_once(':') {
                self.register_token_symbol(tick.instrument_token, exch, sym);
            } else {
                let existing_exch = self
                    .token_to_symbol
                    .get(&tick.instrument_token.0)
                    .map(|(e, _)| e.clone())
                    .unwrap_or_default();
                self.register_token_symbol(tick.instrument_token, &existing_exch, raw);
            }
        } else if let Some((_exch, sym)) = self.token_to_symbol.get(&tick.instrument_token.0).cloned()
        {
            self.token_symbols.insert(tick.instrument_token, sym.clone());
            self.symbol_tokens.insert(sym, tick.instrument_token);
        }
        self.matcher.update_tick(tick);
        let _ = self.wal.append_at(tick.ts_ns, &Event::Tick(tick));
        if !self.open_orders.is_empty() {
            self.evaluate_open_orders_on_tick(tick);
        }
    }

    /// Cancels a resting paper order by `order_id` or `client_order_id` and records
    /// `Event::OrderCancelled` in WAL plus `cancelled_orders` for `orderbook` visibility.
    pub fn cancel_open_order(&mut self, order_id: &str) -> Result<OpenPaperOrder, String> {
        let idx = self
            .open_orders
            .iter()
            .position(|o| o.order_id == order_id || o.client_order_id == order_id)
            .ok_or_else(|| format!("open order '{order_id}' not found"))?;
        let removed = self.open_orders.remove(idx);
        let now_ns = self.clock.now_ns();
        let _ = self.wal.append_at(
            now_ns,
            &Event::OrderCancelled {
                client_order_id: removed.client_order_id.clone(),
                reason: "USER_CANCELLED".to_owned(),
            },
        );
        self.append_paper_order_closed_marker(now_ns, &removed.order_id);
        let _ = self.wal.flush_and_sync();
        self.cancelled_orders.push_front(removed.clone());
        while self.cancelled_orders.len() > MAX_RECENT_FILLS {
            let _ = self.cancelled_orders.pop_back();
        }
        Ok(removed)
    }

    /// Modifies a resting paper order (`order_id` or `client_order_id`).
    /// Re-evaluates through [`RiskKernel`] on any size-increasing edit and rejects
    /// risk-increasing edits while the kill switch is latched or in `ReadOnly` mode.
    pub fn modify_open_order(
        &mut self,
        order_id: &str,
        new_qty: Option<Qty>,
        new_limit_price: Option<Price>,
        new_trigger_price: Option<Price>,
        new_order_type: Option<String>,
    ) -> Result<serde_json::Value, String> {
        let idx = self
            .open_orders
            .iter()
            .position(|o| o.order_id == order_id || o.client_order_id == order_id)
            .ok_or_else(|| format!("open order '{order_id}' not found"))?;
        let existing = self.open_orders[idx].clone();
        let target_qty = new_qty.map_or(existing.qty, Qty::raw);
        if target_qty <= 0 {
            return Err("modified quantity must be positive".to_owned());
        }
        let target_type = new_order_type
            .as_deref()
            .map(|s| s.trim().to_ascii_uppercase())
            .unwrap_or_else(|| existing.order_type.clone());
        let exec_type = match target_type.as_str() {
            "LIMIT" => OrderType::Limit,
            "SL" => OrderType::Sl,
            "SL-M" | "SLM" => OrderType::Slm,
            "MARKET" => OrderType::Market,
            "TRAILING_SL" => OrderType::Slm,
            other => return Err(format!("unsupported order_type '{other}'")),
        };
        let target_limit = new_limit_price.or_else(|| existing.limit_price_e4.map(Price::from_raw));
        let target_trigger =
            new_trigger_price.or_else(|| existing.trigger_price_e4.map(Price::from_raw));

        let size_increasing = target_qty > existing.qty;
        let now_ns = self.clock.now_ns();
        let tok = InstrumentToken(existing.instrument_token);
        let mark_price = self.marks.get(&tok).copied().unwrap_or(Price::ZERO);
        let side = if existing.side == "BUY" {
            Side::Buy
        } else {
            Side::Sell
        };

        // Re-validate size-increasing edits (and any ReadOnly/kill-switch block) via RiskKernel.
        if size_increasing || self.mode == ExecutionMode::ReadOnly {
            self.order_seq = self.order_seq.saturating_add(1);
            let mod_cid = format!("{}#mod{}", existing.client_order_id, self.order_seq);
            let exch = th_kite::parse_exchange(&existing.exchange).map_err(|e| e.to_string())?;
            let prod = th_kite::parse_product(&existing.product).map_err(|e| e.to_string())?;
            let intent = OrderIntent {
                client_order_id: mod_cid.clone(),
                exchange: exch,
                symbol: existing.symbol.clone(),
                side,
                order_type: exec_type,
                product: prod,
                qty: Qty::from_raw(target_qty),
                limit_price: target_limit,
                trigger_price: target_trigger,
            };
            let mut sym_pos = BTreeMap::new();
            for (ptok, pos) in self.ledger.positions() {
                if let Some(s) = self.token_symbols.get(ptok) {
                    sym_pos.insert(s.clone(), pos.qty);
                }
            }
            let snapshot = PortfolioSnapshot {
                realized_pnl_paise: self.ledger.realized_pnl_paise(),
                unrealized_mtm_paise: self.ledger.unrealized_mtm_paise(&self.marks),
                symbol_positions_qty: sym_pos,
            };
            let verdict = self.risk.evaluate(&intent, mark_price, &snapshot, now_ns);
            if let RiskVerdict::Blocked { rule, reason } = verdict {
                self.push_risk_event(RiskFeedEvent {
                    ts_ns: now_ns,
                    client_order_id: mod_cid,
                    symbol: existing.symbol,
                    verdict: "BLOCKED".to_owned(),
                    rule: Some(rule.clone()),
                    reason: Some(reason.clone()),
                    latency_ns: 0,
                    source: "UI".to_owned(),
                });
                return Ok(serde_json::json!({
                    "status": "blocked",
                    "order_id": existing.order_id,
                    "client_order_id": existing.client_order_id,
                    "rule": rule,
                    "reason": reason
                }));
            }
        }

        let filled_so_far = existing.qty.saturating_sub(existing.remaining_qty);
        let new_remaining = target_qty.saturating_sub(filled_so_far);
        let entry = &mut self.open_orders[idx];
        entry.qty = target_qty;
        entry.remaining_qty = new_remaining;
        entry.order_type = if target_type == "SLM" {
            "SL-M".to_owned()
        } else {
            target_type
        };
        entry.limit_price_e4 = target_limit.map(Price::raw);
        entry.trigger_price_e4 = target_trigger.map(Price::raw);

        let updated = entry.clone();
        if updated.remaining_qty <= 0 {
            let _ = self.open_orders.remove(idx);
            self.append_paper_order_closed_marker(now_ns, &updated.order_id);
            let _ = self.wal.flush_and_sync();
        } else {
            self.append_paper_order_marker(now_ns, PAPER_ORDER_MODIFIED_PREFIX, &updated);
            let _ = self.wal.flush_and_sync();
            if let Some(tick) = self.matcher.latest_tick(tok).copied() {
                self.evaluate_open_orders_on_tick(tick);
            }
        }
        let still_open = self
            .open_orders
            .iter()
            .any(|o| o.order_id == updated.order_id);
        let order_status = if !still_open {
            "complete"
        } else if updated.order_type == "SL"
            || updated.order_type == "SL-M"
            || updated.order_type == "TRAILING_SL"
        {
            "trigger pending"
        } else {
            "open"
        };

        Ok(serde_json::json!({
            "status": "modified",
            "order_id": updated.order_id,
            "client_order_id": updated.client_order_id,
            "order_status": order_status,
            "qty": updated.qty,
            "remaining_qty": updated.remaining_qty,
            "limit_price_e4": updated.limit_price_e4,
            "trigger_price_e4": updated.trigger_price_e4
        }))
    }

    /// Returns `(p50_ns, p95_ns, p99_ns)` using nearest-rank percentiles from recorded latency samples.
    #[must_use]
    pub fn latency_percentiles(&self) -> (u64, u64, u64) {
        if self.latencies_ns.is_empty() {
            return (0, 0, 0);
        }
        let mut sorted: Vec<u64> = self.latencies_ns.iter().copied().collect();
        sorted.sort_unstable();
        let n = sorted.len();
        let pick = |pct: usize| -> u64 {
            let rank_idx = (n * pct).div_ceil(100).saturating_sub(1).min(n - 1);
            sorted[rank_idx]
        };
        (pick(50), pick(95), pick(99))
    }

    /// Evaluates and simulates a paper order strictly through `RiskKernel` -> `L2Matcher`
    /// -> `PaperLedger` -> `WalWriter`. NEVER invokes live `kite orders place --confirm`.
    pub fn submit_paper_order(
        &mut self,
        params: PaperOrderParams,
    ) -> Result<serde_json::Value, String> {
        self.submit_extended_paper_order(params, ExtendedOrderMeta::default())
    }

    /// Extended paper order entry supporting `LIMIT`, `SL`, `SL-M`, `TRAILING_SL`,
    /// resting order book parking, and operator notes.
    pub fn submit_extended_paper_order(
        &mut self,
        params: PaperOrderParams,
        meta: ExtendedOrderMeta,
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
        let label = meta
            .order_type_label
            .as_deref()
            .unwrap_or_else(|| order_type.as_str())
            .trim()
            .to_ascii_uppercase();
        let clean_note = sanitize_note(meta.note.as_deref());

        let (exchange, symbol) = if let Some((pfx, rest)) = symbol.trim().split_once(':') {
            let ex = if pfx.trim().is_empty() {
                exchange.trim().to_ascii_uppercase()
            } else {
                pfx.trim().to_ascii_uppercase()
            };
            (ex, rest.trim().to_ascii_uppercase())
        } else {
            (
                exchange.trim().to_ascii_uppercase(),
                symbol.trim().to_ascii_uppercase(),
            )
        };

        let t0 = Instant::now();
        let now_ns = self.clock.now_ns();

        let verdict_source = meta
            .source
            .as_deref()
            .map(|s| s.trim().to_ascii_uppercase())
            .filter(|s| ALLOWED_RISK_SOURCES.contains(&s.as_str()))
            .unwrap_or_else(default_risk_source);

        let token_opt = self
            .symbol_tokens
            .get(symbol.as_str())
            .copied()
            .or_else(|| {
                self.token_to_symbol
                    .iter()
                    .find(|(_, (ex, sy))| {
                        sy.eq_ignore_ascii_case(&symbol) && ex.eq_ignore_ascii_case(&exchange)
                    })
                    .or_else(|| {
                        self.token_to_symbol
                            .iter()
                            .find(|(_, (_, sy))| sy.eq_ignore_ascii_case(&symbol))
                    })
                    .map(|(&tok, _)| InstrumentToken(tok))
            })
            .or_else(|| self.matcher.iter_books().next().map(|(tok, _)| *tok));

        // Fail closed on latched kill switch even if no L2 book ticks have arrived yet.
        let Some(token) = token_opt else {
            if self.risk.is_kill_switch_tripped() {
                self.order_seq = self.order_seq.saturating_add(1);
                let cid = client_order_id.unwrap_or_else(|| format!("ui-{:06}", self.order_seq));
                let rule = if verdict_source == "KITE_PROXY" {
                    "KILL_SWITCH_LATCHED".to_owned()
                } else {
                    "DAILY_LOSS_KILL_SWITCH".to_owned()
                };
                let reason = self
                    .kill_switch_reason
                    .clone()
                    .map(|r| format!("kill switch latched ({r})"))
                    .unwrap_or_else(|| "kill switch latched".to_owned());
                let latency_ns = u64::try_from(t0.elapsed().as_nanos()).unwrap_or(u64::MAX);
                self.record_latency(latency_ns);
                self.push_risk_event(RiskFeedEvent {
                    ts_ns: now_ns,
                    client_order_id: cid.clone(),
                    symbol: symbol.clone(),
                    verdict: "BLOCKED".to_owned(),
                    rule: Some(rule.clone()),
                    reason: Some(reason.clone()),
                    latency_ns,
                    source: verdict_source,
                });
                return Ok(serde_json::json!({
                    "status": "blocked",
                    "client_order_id": cid,
                    "rule": rule,
                    "reason": reason,
                    "latency_ns": latency_ns
                }));
            }
            return Err(format!("no L2 liquidity cached for symbol '{symbol}'"));
        };
        let mark_price = self.marks.get(&token).copied().unwrap_or(Price::ZERO);

        // Validate extended order-type parameters before consuming risk slots.
        let (effective_order_type, effective_trigger, trailing_offset, trail_anchor) =
            match label.as_str() {
                "MARKET" => (OrderType::Market, None, None, None),
                "LIMIT" => {
                    if limit_price.is_none() {
                        return Err("LIMIT order requires limit_price".to_owned());
                    }
                    (OrderType::Limit, None, None, None)
                }
                "SL" => {
                    if limit_price.is_none() || meta.trigger_price.is_none() {
                        return Err("SL order requires both trigger_price and limit_price".to_owned());
                    }
                    (OrderType::Sl, meta.trigger_price, None, None)
                }
                "SL-M" => {
                    if meta.trigger_price.is_none() {
                        return Err("SL-M order requires trigger_price".to_owned());
                    }
                    (OrderType::Slm, meta.trigger_price, None, None)
                }
                "TRAILING_SL" => {
                    let offset = meta
                        .trailing_offset
                        .filter(|p| p.raw() > 0)
                        .ok_or_else(|| "TRAILING_SL requires positive trailing_offset".to_owned())?;
                    let anchor = mark_price;
                    let init_trigger = match meta.trigger_price {
                        Some(t) => t,
                        None => match side {
                            Side::Buy => Price::from_raw(anchor.raw().saturating_add(offset.raw())),
                            Side::Sell => {
                                Price::from_raw(anchor.raw().saturating_sub(offset.raw()).max(1))
                            }
                        },
                    };
                    (OrderType::Slm, Some(init_trigger), Some(offset), Some(anchor))
                }
                other => return Err(format!("unsupported order_type '{other}'")),
            };

        self.order_seq = self.order_seq.saturating_add(1);
        let order_id = format!("PAPER-{:06}", self.order_seq);
        let cid = client_order_id.unwrap_or_else(|| format!("ui-{:06}", self.order_seq));
        let exch = th_kite::parse_exchange(&exchange).map_err(|e| e.to_string())?;
        let intent = OrderIntent {
            client_order_id: cid.clone(),
            exchange: exch,
            symbol: symbol.clone(),
            side,
            order_type: effective_order_type,
            product,
            qty,
            limit_price,
            trigger_price: effective_trigger,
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
        let was_tripped = self.risk.is_kill_switch_tripped();
        let verdict = self.risk.evaluate(&intent, mark_price, &snapshot, now_ns);
        let _ = self.wal.append_at(
            now_ns,
            &Event::RiskEvaluated {
                client_order_id: cid.clone(),
                verdict: verdict.clone(),
            },
        );
        if !was_tripped && self.risk.is_kill_switch_tripped() {
            let reason = "DailyLossCap breached";
            let ts_ms = now_utc_millis();
            self.kill_switch_reason = Some(reason.to_owned());
            self.kill_switch_latched_at_ms = Some(ts_ms);
            let _ = self.wal.append_at(
                now_ns,
                &Event::SessionMarker {
                    note: format_kill_switch_latched_marker(reason, ts_ms),
                },
            );
            let _ = self.wal.flush_and_sync();
        }

        let latency_ns = u64::try_from(t0.elapsed().as_nanos()).unwrap_or(u64::MAX);
        self.record_latency(latency_ns);

        if let RiskVerdict::Blocked { rule, reason } = verdict {
            let reported_rule = if verdict_source == "KITE_PROXY"
                && rule == "DAILY_LOSS_KILL_SWITCH"
            {
                "KILL_SWITCH_LATCHED".to_owned()
            } else {
                rule
            };
            self.push_risk_event(RiskFeedEvent {
                ts_ns: now_ns,
                client_order_id: cid.clone(),
                symbol: symbol.clone(),
                verdict: "BLOCKED".to_owned(),
                rule: Some(reported_rule.clone()),
                reason: Some(reason.clone()),
                latency_ns,
                source: verdict_source,
            });
            return Ok(serde_json::json!({
                "status": "blocked",
                "client_order_id": cid,
                "rule": reported_rule,
                "reason": reason,
                "latency_ns": latency_ns
            }));
        }

        let segment = infer_segment(&exchange, product, &symbol);
        let mut filled_qty = 0_i64;
        let mut remaining_qty = qty.raw();
        let mut avg_fill_price_e4: Option<i64> = None;
        let mut slippage_raw = 0_i64;
        let mut fees_paise = 0_i64;

        // `TRAILING_SL` parks armed at the initial trailing trigger instead of filling immediately.
        let should_match_now = label != "TRAILING_SL";
        let match_res_opt = if should_match_now {
            match self.matcher.match_order(token, &intent, segment) {
                Ok(res) => Some(res),
                Err(e) => {
                    let msg = e.to_string();
                    self.push_risk_event(RiskFeedEvent {
                        ts_ns: now_ns,
                        client_order_id: cid,
                        symbol,
                        verdict: "BLOCKED".to_owned(),
                        rule: Some("NO_LIQUIDITY".to_owned()),
                        reason: Some(msg.clone()),
                        latency_ns,
                        source: verdict_source,
                    });
                    return Err(msg);
                }
            }
        } else {
            None
        };

        let (allowed_rule, allowed_reason) = if verdict_source == "KITE_PROXY" {
            let msg = if meta.live_confirm_blocked {
                "Intercepted live --confirm order and simulated strictly in console L2 paper sandbox"
            } else {
                "Simulated strictly in console L2 paper sandbox"
            };
            (Some("PAPER_SANDBOX_INTERCEPT".to_owned()), Some(msg.to_owned()))
        } else {
            (None, None)
        };
        self.push_risk_event(RiskFeedEvent {
            ts_ns: now_ns,
            client_order_id: cid.clone(),
            symbol: symbol.clone(),
            verdict: "ALLOWED".to_owned(),
            rule: allowed_rule,
            reason: allowed_reason,
            latency_ns,
            source: verdict_source,
        });

        if let Some(match_res) = match_res_opt {
            remaining_qty = match_res.remaining_qty.raw();
            slippage_raw = match_res.slippage_raw;
            fees_paise = match_res.fees.total_paise;

            if let Some(fill_price) = match_res.avg_fill_price {
                filled_qty = match_res.filled_qty.raw();
                avg_fill_price_e4 = Some(fill_price.raw());
                self.apply_paper_fill(
                    token,
                    &order_id,
                    &cid,
                    &symbol,
                    side,
                    product,
                    match_res.filled_qty,
                    fill_price,
                    match_res.remaining_qty,
                    match_res.slippage_raw,
                    match_res.fees,
                    match_res.is_partial(),
                    now_ns,
                    clean_note.clone(),
                )?;
            }
        }

        // Park resting remainder for non-market orders and persist durably to WAL.
        let is_resting_type = matches!(label.as_str(), "LIMIT" | "SL" | "SL-M" | "TRAILING_SL");
        if is_resting_type && remaining_qty > 0 {
            let open_order = OpenPaperOrder {
                order_id: order_id.clone(),
                client_order_id: cid.clone(),
                symbol: symbol.clone(),
                exchange,
                instrument_token: token.0,
                side: side.as_str().to_owned(),
                order_type: label.clone(),
                product: product.as_str().to_owned(),
                qty: qty.raw(),
                remaining_qty,
                limit_price_e4: limit_price.map(Price::raw),
                trigger_price_e4: effective_trigger.map(Price::raw),
                trailing_offset_e4: trailing_offset.map(Price::raw),
                trail_anchor_e4: trail_anchor.map(Price::raw),
                note: clean_note.clone(),
                created_ts_ns: now_ns,
            };
            self.append_paper_order_marker(now_ns, PAPER_ORDER_OPEN_PREFIX, &open_order);
            let _ = self.wal.flush_and_sync();
            self.open_orders.push(open_order);
        }

        let status = if filled_qty == 0 && is_resting_type {
            "open"
        } else if filled_qty > 0 && remaining_qty > 0 && is_resting_type {
            "partial"
        } else {
            "simulated"
        };

        Ok(serde_json::json!({
            "status": status,
            "dry_run": true,
            "order_id": order_id,
            "client_order_id": cid,
            "order_type": label,
            "filled_qty": filled_qty,
            "remaining_qty": remaining_qty,
            "avg_fill_price_e4": avg_fill_price_e4,
            "trigger_price_e4": effective_trigger.map(Price::raw),
            "slippage_raw": slippage_raw,
            "fees_paise": fees_paise,
            "note": clean_note,
            "latency_ns": latency_ns
        }))
    }

    /// Appends a durable WAL `SessionMarker` for a two-key approval lifecycle transition.
    pub fn record_approval_wal_marker(
        &mut self,
        transition: &str,
        id: &str,
        detail: &str,
    ) {
        let ts_ns = self.clock.now_ns();
        let clean_detail = sanitize_latch_reason(detail);
        let note = format!("APPROVAL:{transition}|id={id}|detail={clean_detail}");
        let _ = self.wal.append_at(ts_ns, &Event::SessionMarker { note });
        let _ = self.wal.flush_and_sync();
    }

    /// Computes and caches the option-chain GEX report for `self.underlying`.
    pub fn refresh_gex(&mut self) -> Result<ChainGexReport, String> {
        let chain = self
            .kite
            .options_chain(&self.underlying, None, Some(6))
            .map_err(|e| e.to_string())?;
        let dte = th_kite::days_to_expiry_from_ist(&chain.expiry);
        let report = analyze_option_chain_gex(&chain, dte, 650);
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
            "demo_replay": self.demo_replay,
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

    fn evaluate_open_orders_on_tick(&mut self, tick: L2Tick) {
        let mut keep: Vec<OpenPaperOrder> = Vec::with_capacity(self.open_orders.len());
        let pending = std::mem::take(&mut self.open_orders);
        for mut order in pending {
            if order.instrument_token != tick.instrument_token.0 {
                keep.push(order);
                continue;
            }
            let side = if order.side == "BUY" {
                Side::Buy
            } else {
                Side::Sell
            };
            let last_raw = tick.last_price.raw();

            // Update trailing stop anchor & trigger monotonically in the favorable direction.
            if order.order_type == "TRAILING_SL" {
                if let (Some(offset_raw), Some(anchor_raw)) =
                    (order.trailing_offset_e4, order.trail_anchor_e4)
                {
                    match side {
                        Side::Buy if last_raw < anchor_raw => {
                            order.trail_anchor_e4 = Some(last_raw);
                            order.trigger_price_e4 = Some(last_raw.saturating_add(offset_raw));
                        }
                        Side::Sell if last_raw > anchor_raw => {
                            order.trail_anchor_e4 = Some(last_raw);
                            order.trigger_price_e4 =
                                Some(last_raw.saturating_sub(offset_raw).max(1));
                        }
                        _ => {}
                    }
                }
            }

            let triggered = match order.order_type.as_str() {
                "LIMIT" => true,
                "SL" | "SL-M" | "TRAILING_SL" => match order.trigger_price_e4 {
                    Some(trig) => match side {
                        Side::Buy => last_raw >= trig,
                        Side::Sell => last_raw <= trig,
                    },
                    None => false,
                },
                _ => false,
            };

            if !triggered {
                keep.push(order);
                continue;
            }

            // Fail closed if kill switch is latched on a risk-increasing trigger.
            let tok = InstrumentToken(order.instrument_token);
            let cur_pos = self.ledger.position(tok).qty;
            let delta = if matches!(side, Side::Buy) {
                order.remaining_qty
            } else {
                -order.remaining_qty
            };
            let new_pos = cur_pos.saturating_add(delta);
            let risk_increasing = new_pos.unsigned_abs() > cur_pos.unsigned_abs()
                || (cur_pos != 0 && new_pos != 0 && cur_pos.signum() != new_pos.signum());
            if self.risk.is_kill_switch_tripped() && risk_increasing {
                let _ = self.wal.append_at(
                    tick.ts_ns,
                    &Event::OrderCancelled {
                        client_order_id: order.client_order_id.clone(),
                        reason: "DAILY_LOSS_KILL_SWITCH".to_owned(),
                    },
                );
                self.append_paper_order_closed_marker(tick.ts_ns, &order.order_id);
                let _ = self.wal.flush_and_sync();
                self.cancelled_orders.push_front(order.clone());
                while self.cancelled_orders.len() > MAX_RECENT_FILLS {
                    let _ = self.cancelled_orders.pop_back();
                }
                self.push_risk_event(RiskFeedEvent {
                    ts_ns: tick.ts_ns,
                    client_order_id: order.client_order_id,
                    symbol: order.symbol,
                    verdict: "BLOCKED".to_owned(),
                    rule: Some("DAILY_LOSS_KILL_SWITCH".to_owned()),
                    reason: Some("resting order cancelled while kill switch latched".to_owned()),
                    latency_ns: 0,
                    source: "UI".to_owned(),
                });
                continue;
            }

            let exec_type = match order.order_type.as_str() {
                "LIMIT" | "SL" => OrderType::Limit,
                _ => OrderType::Market,
            };
            let Ok(exch) = th_kite::parse_exchange(&order.exchange) else {
                continue;
            };
            let Ok(prod) = th_kite::parse_product(&order.product) else {
                continue;
            };
            let intent = OrderIntent {
                client_order_id: order.client_order_id.clone(),
                exchange: exch,
                symbol: order.symbol.clone(),
                side,
                order_type: exec_type,
                product: prod,
                qty: Qty::from_raw(order.remaining_qty),
                limit_price: order.limit_price_e4.map(Price::from_raw),
                trigger_price: order.trigger_price_e4.map(Price::from_raw),
            };
            let segment = infer_segment(&order.exchange, prod, &order.symbol);
            let Ok(match_res) = self.matcher.match_order(tok, &intent, segment) else {
                keep.push(order);
                continue;
            };
            if let Some(fill_price) = match_res.avg_fill_price {
                let _ = self.apply_paper_fill(
                    tok,
                    &order.order_id,
                    &order.client_order_id,
                    &order.symbol,
                    side,
                    prod,
                    match_res.filled_qty,
                    fill_price,
                    match_res.remaining_qty,
                    match_res.slippage_raw,
                    match_res.fees,
                    match_res.is_partial(),
                    tick.ts_ns,
                    order.note.clone(),
                );
                order.remaining_qty = match_res.remaining_qty.raw();
                if order.remaining_qty > 0 {
                    self.append_paper_order_marker(tick.ts_ns, PAPER_ORDER_MODIFIED_PREFIX, &order);
                    keep.push(order);
                } else {
                    self.append_paper_order_closed_marker(tick.ts_ns, &order.order_id);
                    let _ = self.wal.flush_and_sync();
                }
            } else {
                keep.push(order);
            }
        }
        self.open_orders = keep;
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_paper_fill(
        &mut self,
        token: InstrumentToken,
        order_id: &str,
        cid: &str,
        symbol: &str,
        side: Side,
        product: Product,
        filled_qty: Qty,
        fill_price: Price,
        remaining_qty: Qty,
        slippage_raw: i64,
        fees: th_book::FeeBreakdown,
        is_partial: bool,
        ts_ns: u64,
        note: Option<String>,
    ) -> Result<(), String> {
        let closed = self
            .ledger
            .apply_fill(token, side, filled_qty, fill_price, fees)
            .map_err(|e| e.to_string())?;
        if let Some(pnl) = closed {
            self.risk.record_trade_outcome(pnl, ts_ns);
        }
        self.token_symbols.insert(token, symbol.to_owned());
        self.symbol_tokens.insert(symbol.to_owned(), token);
        if self.ledger.position(token).qty == 0 {
            self.position_theses.remove(&token);
            self.position_products.remove(&token);
        } else {
            self.position_products.insert(token, product);
            if let Some(ref thesis) = note {
                if !thesis.trim().is_empty() {
                    self.position_theses.insert(token, thesis.clone());
                }
            }
        }

        let _ = self.wal.append_at(
            ts_ns,
            &Event::OrderFilled(FillEvent {
                order_id: order_id.to_owned(),
                client_order_id: cid.to_owned(),
                fill_price,
                fill_qty: filled_qty,
                fee_paise: fees.total_paise,
                is_partial,
            }),
        );

        self.recent_fills.push_front(PaperFillRecord {
            client_order_id: cid.to_owned(),
            symbol: symbol.to_owned(),
            side: side.as_str().to_owned(),
            filled_qty: filled_qty.raw(),
            remaining_qty: remaining_qty.raw(),
            avg_fill_price_e4: fill_price.raw(),
            slippage_raw,
            fees_paise: fees.total_paise,
            brokerage_paise: fees.brokerage_paise,
            stt_paise: fees.stt_paise,
            exchange_txn_paise: fees.exchange_txn_paise,
            sebi_paise: fees.sebi_paise,
            stamp_duty_paise: fees.stamp_duty_paise,
            gst_paise: fees.gst_paise,
            note,
        });
        while self.recent_fills.len() > MAX_RECENT_FILLS {
            let _ = self.recent_fills.pop_back();
        }
        Ok(())
    }

    /// Appends an external authenticated agent-firewall verdict (`HOOK_GUARD`, `KITE_PROXY`,
    /// `MCP`, `OPENALGO`, or `UI`) to the live Risk Kernel feed.
    pub fn record_agent_event(
        &mut self,
        mut ev: RiskFeedEvent,
    ) -> RiskFeedEvent {
        if ev.ts_ns == 0 {
            ev.ts_ns = self.clock.now_ns();
        }
        self.record_latency(ev.latency_ns);
        self.push_risk_event(ev.clone());
        ev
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

    fn append_paper_order_marker(&mut self, ts_ns: u64, prefix: &str, order: &OpenPaperOrder) {
        if let Ok(encoded) = serde_json::to_string(order) {
            let _ = self.wal.append_at(
                ts_ns,
                &Event::SessionMarker {
                    note: format!("{prefix}{encoded}"),
                },
            );
        }
    }

    fn append_paper_order_closed_marker(&mut self, ts_ns: u64, order_id: &str) {
        let _ = self.wal.append_at(
            ts_ns,
            &Event::SessionMarker {
                note: format!("{PAPER_ORDER_CLOSED_PREFIX}{order_id}"),
            },
        );
    }
}

fn infer_segment(exchange: &str, product: Product, symbol: &str) -> Segment {
    match (exchange.to_ascii_uppercase().as_str(), product) {
        ("NFO" | "BFO", _) if symbol.ends_with("CE") || symbol.ends_with("PE") => {
            Segment::FnoOptions
        }
        ("NFO" | "BFO", _) => Segment::FnoFutures,
        (_, Product::Cnc) => Segment::EquityDelivery,
        _ => Segment::EquityIntraday,
    }
}

fn sanitize_note(raw: Option<&str>) -> Option<String> {
    let cleaned: String = raw?.chars().filter(|c| !c.is_control()).collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.chars().take(MAX_ORDER_NOTE_CHARS).collect())
}

struct WalRecoveredState {
    kill_switch: Option<(String, Option<i64>)>,
    open_orders: Vec<OpenPaperOrder>,
    marks: BTreeMap<InstrumentToken, Price>,
    max_order_seq: u64,
}

fn parse_paper_order_seq(order_id: &str) -> Option<u64> {
    order_id.strip_prefix("PAPER-")?.parse::<u64>().ok()
}

/// Scans an existing WAL file once to recover latched kill-switch state, resting paper orders,
/// latest mark prices, and the highest seen `PAPER-<seq>` identifier.
fn wal_recover_state(path: &std::path::Path) -> WalRecoveredState {
    let mut state = WalRecoveredState {
        kill_switch: None,
        open_orders: Vec::new(),
        marks: BTreeMap::new(),
        max_order_seq: 0,
    };
    let Ok(replay) = th_wal::replay_from_path(path) else {
        return state;
    };
    for rec in replay.records {
        match rec.event {
            Event::Tick(t) => {
                state.marks.insert(t.instrument_token, t.last_price);
            }
            Event::SessionMarker { note } => {
                if let Some(ev) = parse_kill_switch_marker(&note) {
                    match ev {
                        KillSwitchMarkerEvent::Latched {
                            reason,
                            latched_at_utc_ms,
                        } => state.kill_switch = Some((reason, latched_at_utc_ms)),
                        KillSwitchMarkerEvent::Reset => state.kill_switch = None,
                    }
                } else if let Some(raw) = note.strip_prefix(PAPER_ORDER_OPEN_PREFIX) {
                    if let Ok(order) = serde_json::from_str::<OpenPaperOrder>(raw) {
                        if let Some(seq) = parse_paper_order_seq(&order.order_id) {
                            state.max_order_seq = state.max_order_seq.max(seq);
                        }
                        if let Some(pos) = state
                            .open_orders
                            .iter()
                            .position(|o| o.order_id == order.order_id)
                        {
                            state.open_orders[pos] = order;
                        } else {
                            state.open_orders.push(order);
                        }
                    }
                } else if let Some(raw) = note.strip_prefix(PAPER_ORDER_MODIFIED_PREFIX) {
                    if let Ok(order) = serde_json::from_str::<OpenPaperOrder>(raw) {
                        if let Some(seq) = parse_paper_order_seq(&order.order_id) {
                            state.max_order_seq = state.max_order_seq.max(seq);
                        }
                        if let Some(pos) = state
                            .open_orders
                            .iter()
                            .position(|o| o.order_id == order.order_id)
                        {
                            state.open_orders[pos] = order;
                        } else {
                            state.open_orders.push(order);
                        }
                    }
                } else if let Some(oid) = note.strip_prefix(PAPER_ORDER_CLOSED_PREFIX) {
                    let clean_id = oid.trim();
                    state.open_orders.retain(|o| o.order_id != clean_id);
                }
            }
            _ => {}
        }
    }
    state
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn latency_percentiles_uses_nearest_rank_across_sample_sizes() {
        let dir = tempfile::TempDir::new().unwrap();
        let wal_path = dir.path().join("lat.wal");
        let (wal, _) =
            th_wal::WalWriter::open_or_recover_with_policy(&wal_path, th_wal::SyncPolicy::Never)
                .unwrap();
        let kite = KiteAdapter::from_env(ExecutionMode::PaperOnly);
        let mut engine = EngineState::new(
            ExecutionMode::PaperOnly,
            kite,
            wal,
            Warehouse::new(dir.path()),
            "NIFTY".to_owned(),
        );

        assert_eq!(engine.latency_percentiles(), (0, 0, 0));

        // n = 1
        engine.record_latency(42_000);
        assert_eq!(engine.latency_percentiles(), (42_000, 42_000, 42_000));

        // n = 2: [32_100, 728_000] -> p50 = index 0 (32_100), p95/p99 = index 1 (728_000)
        engine.latencies_ns.clear();
        engine.record_agent_event(RiskFeedEvent {
            ts_ns: 1,
            client_order_id: "h1".to_owned(),
            symbol: "KITE-CLI".to_owned(),
            verdict: "BLOCKED".to_owned(),
            rule: Some("LIVE_CONFIRM_BLOCKED".to_owned()),
            reason: None,
            latency_ns: 728_000,
            source: "HOOK_GUARD".to_owned(),
        });
        engine.record_agent_event(RiskFeedEvent {
            ts_ns: 2,
            client_order_id: "h2".to_owned(),
            symbol: "INFY".to_owned(),
            verdict: "ALLOWED".to_owned(),
            rule: Some("PAPER_SANDBOX_INTERCEPT".to_owned()),
            reason: None,
            latency_ns: 32_100,
            source: "KITE_PROXY".to_owned(),
        });
        assert_eq!(engine.latency_percentiles(), (32_100, 728_000, 728_000));

        // n = 5: [10, 20, 30, 40, 50] -> p50 = 30 (idx 2), p95 = 50 (idx 4), p99 = 50 (idx 4)
        engine.latencies_ns.clear();
        for v in [50_u64, 10, 40, 20, 30] {
            engine.record_latency(v);
        }
        assert_eq!(engine.latency_percentiles(), (30, 50, 50));

        // n = 100: [1..=100] -> p50 = 50, p95 = 95, p99 = 99
        engine.latencies_ns.clear();
        for v in 1_u64..=100 {
            engine.record_latency(v);
        }
        assert_eq!(engine.latency_percentiles(), (50, 95, 99));
    }

    #[test]
    fn sanitize_note_strips_control_chars_and_caps_length() {
        assert_eq!(
            sanitize_note(Some("\x1b[31mhi\r\n\0")),
            Some("[31mhi".to_owned())
        );
        assert_eq!(sanitize_note(Some("\x00\r\n\t   ")), None);
        let long = "a".repeat(MAX_ORDER_NOTE_CHARS + 25);
        assert_eq!(
            sanitize_note(Some(&long)).map(|s| s.chars().count()),
            Some(MAX_ORDER_NOTE_CHARS)
        );
    }

    #[test]
    fn live_subscriptions_deduplicate_cap_at_25_and_skip_demo_replay() {
        let dir = tempfile::TempDir::new().unwrap();
        let wal_path = dir.path().join("subs.wal");
        let (wal, _) =
            th_wal::WalWriter::open_or_recover_with_policy(&wal_path, th_wal::SyncPolicy::Never)
                .unwrap();
        let kite = KiteAdapter::from_env(ExecutionMode::PaperOnly);
        let mut engine = EngineState::new(
            ExecutionMode::PaperOnly,
            kite,
            wal,
            Warehouse::new(dir.path()),
            "NIFTY".to_owned(),
        );
        let (tx, mut rx) = tokio::sync::watch::channel(vec!["NSE:INFY".to_owned()]);
        engine.live_subscriptions = Some(tx);

        // Case-insensitive duplicate is ignored.
        assert!(!engine.add_live_subscription("nse:infy"));
        assert!(!rx.has_changed().unwrap());

        // Demo-replay mode ignores live resubscriptions.
        engine.demo_replay = true;
        assert!(!engine.add_live_subscription("BSE:ENCUBE"));
        engine.demo_replay = false;

        // Distinct EXCHANGE:SYMBOL appends and notifies watch receiver.
        assert!(engine.add_live_subscription("bse:encube"));
        assert!(rx.has_changed().unwrap());
        assert_eq!(
            rx.borrow_and_update().clone(),
            vec!["NSE:INFY".to_owned(), "BSE:ENCUBE".to_owned()]
        );

        // Capped strictly at MAX_LIVE_SUBSCRIPTIONS (25).
        for idx in 2..MAX_LIVE_SUBSCRIPTIONS {
            assert!(engine.add_live_subscription(&format!("NSE:SYM{idx}")));
        }
        assert_eq!(rx.borrow_and_update().len(), MAX_LIVE_SUBSCRIPTIONS);
        assert!(!engine.add_live_subscription("NSE:OVERFLOW"));
        assert_eq!(rx.borrow().len(), MAX_LIVE_SUBSCRIPTIONS);
    }
}
