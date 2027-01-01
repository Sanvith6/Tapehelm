//! Newline-delimited stdio JSON-RPC 2.0 MCP server locked to safe modes.
//!
//! Exposes zero-OAuth local market telemetry, Black-76 GEX regime analysis, guarded L2
//! paper execution (with resting orders), and deterministic integer-math tradebook forensics.

use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::time::Duration;
use th_audit::{from_kite_trade, parse_console_csv, run_audit, AuditConfig};
use th_book::{L2Matcher, PaperLedger, Segment};
use th_core::{
    Clock, ExecutionMode, InstrumentToken, OrderIntent, OrderType, Price, Product, Qty,
    RiskVerdict, Side, SystemClock,
};
use th_kite::{
    days_to_expiry_from_ist, parse_exchange, parse_product, parse_side, validate_param,
    KiteAdapter, OptionChain, OptionLeg, OptionStrikeRow,
};
use th_risk::{
    check_sebi_algo_preflight, is_sensitive_credential_path, GuardDecision, PortfolioSnapshot,
    RiskConfig, RiskKernel,
};
use th_store::analyze_option_chain_gex;
use thiserror::Error;

/// Errors returned while starting or running [`McpServer`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum McpError {
    /// Server mode is unsupported (only `ReadOnly` and `PaperOnly` permitted).
    #[error("unsupported MCP execution mode: {0:?}")]
    UnsupportedMode(ExecutionMode),
    /// Stdio I/O error.
    #[error("mcp io error: {0}")]
    Io(String),
}

/// Maximum accepted JSON-RPC line length over stdio (4 MiB).
pub const MAX_MCP_LINE_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone)]
struct McpRestingOrder {
    order_id: String,
    client_order_id: String,
    symbol: String,
    exchange: String,
    token: InstrumentToken,
    side: Side,
    order_type: String,
    product: Product,
    qty: i64,
    remaining_qty: i64,
    limit_price: Option<Price>,
    trigger_price: Option<Price>,
    trailing_offset: Option<Price>,
    note: Option<String>,
}

/// Safe synchronous MCP server exposing read-only telemetry and paper simulation.
pub struct McpServer {
    mode: ExecutionMode,
    kite: KiteAdapter,
    risk_config: RiskConfig,
    risk: RiskKernel,
    matcher: L2Matcher,
    ledger: PaperLedger,
    symbols_by_token: BTreeMap<InstrumentToken, String>,
    tokens_by_symbol: BTreeMap<String, InstrumentToken>,
    marks: BTreeMap<InstrumentToken, Price>,
    open_orders: Vec<McpRestingOrder>,
    allowed_verdicts: u64,
    blocked_verdicts: u64,
    clock: SystemClock,
    order_seq: u64,
}

impl McpServer {
    /// Constructs a new safe MCP server locked to `ReadOnly` or `PaperOnly`.
    pub fn new(mode: ExecutionMode, kite: KiteAdapter) -> Result<Self, McpError> {
        if !matches!(mode, ExecutionMode::ReadOnly | ExecutionMode::PaperOnly) {
            return Err(McpError::UnsupportedMode(mode));
        }
        let risk_config = RiskConfig {
            mode,
            ..Default::default()
        };
        let risk = RiskKernel::new(risk_config.clone());
        Ok(Self {
            mode,
            kite,
            risk_config,
            risk,
            matcher: L2Matcher::new(),
            ledger: PaperLedger::new(100_000_000), // ₹10,00,000 paper capital
            symbols_by_token: BTreeMap::new(),
            tokens_by_symbol: BTreeMap::new(),
            marks: BTreeMap::new(),
            open_orders: Vec::new(),
            allowed_verdicts: 0,
            blocked_verdicts: 0,
            clock: SystemClock,
            order_seq: 0,
        })
    }

    /// Runs the newline-delimited JSON-RPC 2.0 loop until EOF (enforcing [`MAX_MCP_LINE_BYTES`]).
    pub fn serve_stdio<R: BufRead, W: Write>(
        &mut self,
        mut reader: R,
        mut writer: W,
    ) -> Result<(), McpError> {
        loop {
            match read_bounded_line(&mut reader, MAX_MCP_LINE_BYTES)
                .map_err(|e| McpError::Io(e.to_string()))?
            {
                BoundedLine::Eof => break,
                BoundedLine::TooLong => {
                    let resp = json_err(
                        Value::Null,
                        -32600,
                        "invalid request: line exceeds 4 MiB limit",
                    );
                    let encoded =
                        serde_json::to_string(&resp).map_err(|e| McpError::Io(e.to_string()))?;
                    writeln!(writer, "{encoded}").map_err(|e| McpError::Io(e.to_string()))?;
                    writer.flush().map_err(|e| McpError::Io(e.to_string()))?;
                }
                BoundedLine::Ok(line) => {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    if let Some(resp) = self.handle_line(trimmed) {
                        let encoded = serde_json::to_string(&resp)
                            .map_err(|e| McpError::Io(e.to_string()))?;
                        writeln!(writer, "{encoded}").map_err(|e| McpError::Io(e.to_string()))?;
                        writer.flush().map_err(|e| McpError::Io(e.to_string()))?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Handles a single JSON-RPC 2.0 message, returning `None` for notifications.
    pub fn handle_line(&mut self, line: &str) -> Option<Value> {
        let req: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(e) => {
                return Some(json_err(Value::Null, -32700, &format!("parse error: {e}")));
            }
        };
        let id = req.get("id").cloned();
        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
        let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

        // Notifications have no `id` and expect no reply.
        let id_val = id?;

        let result = match method {
            "initialize" => json!({
                "protocolVersion": "2024-11-05",
                "capabilities": { "tools": {} },
                "serverInfo": {
                    "name": "tapehelm",
                    "version": env!("CARGO_PKG_VERSION"),
                    "mode": format!("{:?}", self.mode)
                }
            }),
            "tools/list" => json!({ "tools": tool_definitions() }),
            "tools/call" => self.dispatch_tool_call(&params),
            other => {
                return Some(json_err(
                    id_val,
                    -32601,
                    &format!("method not found: {other}"),
                ));
            }
        };

        Some(json!({
            "jsonrpc": "2.0",
            "id": id_val,
            "result": result
        }))
    }

    fn dispatch_tool_call(&mut self, params: &Value) -> Value {
        let name = params.get("name").and_then(Value::as_str).unwrap_or("");
        let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));

        let outcome: Result<Value, String> = match name {
            // Read-only market, GEX & risk tools
            "get_quote" => self.tool_get_quote(&args),
            "get_gex_regime" => self.tool_get_gex_regime(&args),
            "get_portfolio" => self.tool_get_portfolio(&args),
            "check_risk_status" => Ok(self.tool_check_risk_status()),
            // Guarded L2 paper execution tools
            "paper_place_order" => self.tool_paper_place_order(&args),
            "paper_modify_order" => self.tool_paper_modify_order(&args),
            "paper_cancel_order" => self.tool_paper_cancel_order(&args),
            // Deterministic tradebook forensics
            "audit_tradebook" => self.tool_audit_tradebook(&args),
            // Backwards-compatible aliases from v0.1–v0.2
            "get_session_health" => self
                .kite
                .doctor(true)
                .and_then(|d| {
                    serde_json::to_value(d).map_err(|e| th_kite::KiteError::Parse(e.to_string()))
                })
                .map_err(|e| e.to_string()),
            "get_portfolio_holdings" => self.kite.portfolio_holdings().map_err(|e| e.to_string()),
            "get_portfolio_positions" => self.kite.portfolio_positions().map_err(|e| e.to_string()),
            "get_margins" => self.kite.user_margins().map_err(|e| e.to_string()),
            "run_trade_audit" => self.tool_audit_tradebook(&args),
            "get_paper_portfolio" => Ok(self.paper_portfolio_json()),
            "simulate_paper_order" => self.tool_paper_place_order(&args),
            other => Err(format!("unknown tool: {other}")),
        };

        match outcome {
            Ok(data) => json!({
                "content": [{ "type": "text", "text": data.to_string() }],
                "isError": false
            }),
            Err(msg) => json!({
                "content": [{ "type": "text", "text": msg }],
                "isError": true
            }),
        }
    }

    fn tool_get_quote(&mut self, args: &Value) -> Result<Value, String> {
        let symbol = args
            .get("symbol")
            .and_then(Value::as_str)
            .ok_or_else(|| "missing required parameter 'symbol'".to_owned())?;
        validate_param("symbol", symbol).map_err(|e| e.to_string())?;
        let tick = self.kite.market_quote(symbol).map_err(|e| e.to_string())?;
        self.marks.insert(tick.instrument_token, tick.last_price);
        self.matcher.update_tick(tick);
        let bids: Vec<Value> = tick
            .bids
            .iter()
            .map(|l| {
                json!({
                    "price": l.price.to_string(),
                    "price_e4": l.price.raw(),
                    "quantity": l.quantity.raw(),
                    "orders": l.orders
                })
            })
            .collect();
        let asks: Vec<Value> = tick
            .asks
            .iter()
            .map(|l| {
                json!({
                    "price": l.price.to_string(),
                    "price_e4": l.price.raw(),
                    "quantity": l.quantity.raw(),
                    "orders": l.orders
                })
            })
            .collect();
        Ok(json!({
            "instrument_token": tick.instrument_token.0,
            "ts_ns": tick.ts_ns,
            "last_price": tick.last_price.to_string(),
            "last_price_e4": tick.last_price.raw(),
            "last_qty": tick.last_qty.raw(),
            "volume": tick.volume,
            "oi": tick.oi,
            "bids": bids,
            "asks": asks
        }))
    }

    fn tool_get_gex_regime(&self, args: &Value) -> Result<Value, String> {
        let raw_ul = args
            .get("underlying")
            .and_then(Value::as_str)
            .unwrap_or("NIFTY");
        validate_param("underlying", raw_ul).map_err(|e| e.to_string())?;
        let underlying = raw_ul.trim().to_ascii_uppercase();

        let (report, is_synthetic) = match self.kite.options_chain(&underlying, None, Some(6)) {
            Ok(chain) => {
                let dte = days_to_expiry_from_ist(&chain.expiry);
                (analyze_option_chain_gex(&chain, dte, 650), false)
            }
            Err(_) => {
                let chain = build_synthetic_option_chain(&underlying);
                (analyze_option_chain_gex(&chain, 7, 650), true)
            }
        };

        let net_compact = format_compact_inr_i128(i128::from(report.total_net_gex_inr));
        let summary = build_regime_summary(
            report.spot_price.raw(),
            report.gamma_flip_price.map(Price::raw),
            report.total_net_gex_inr,
            report.top_put_wall.map(|(p, _)| p.raw()),
            report.top_call_wall.map(|(p, _)| p.raw()),
        );

        Ok(json!({
            "underlying": report.underlying,
            "expiry": report.expiry,
            "lot_size": report.lot_size,
            "spot_price": report.spot_price.to_string(),
            "spot_price_e4": report.spot_price.raw(),
            "total_net_gex_inr": report.total_net_gex_inr,
            "total_net_gex_compact": net_compact,
            "gamma_flip_price": report.gamma_flip_price.map(|p| p.to_string()),
            "top_call_wall": report.top_call_wall.map(|(p, oi)| json!({ "strike": p.to_string(), "oi": oi })),
            "top_put_wall": report.top_put_wall.map(|(p, oi)| json!({ "strike": p.to_string(), "oi": oi })),
            "regime_summary": summary,
            "is_synthetic": is_synthetic,
            "strike_count": report.rows.len()
        }))
    }

    fn tool_get_portfolio(&self, args: &Value) -> Result<Value, String> {
        let include_live = args
            .get("include_live")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut out = self.paper_portfolio_json();
        if include_live {
            if let Some(obj) = out.as_object_mut() {
                let holdings = self.kite.portfolio_holdings().ok();
                let positions = self.kite.portfolio_positions().ok();
                obj.insert(
                    "live_kite".to_owned(),
                    json!({
                        "holdings": holdings,
                        "positions": positions
                    }),
                );
            }
        }
        Ok(out)
    }

    fn tool_check_risk_status(&self) -> Value {
        let gm = th_risk::load_guard_mode();
        self.tool_check_risk_status_with_guard_mode(&gm)
    }

    fn tool_check_risk_status_with_guard_mode(&self, gm: &th_risk::GuardModeConfig) -> Value {
        let guard_mode_str = gm.mode.as_str();
        let is_approve = gm.mode == th_risk::GuardMode::Approve;
        let effective_max_order_value_paise = gm
            .max_order_value_paise
            .unwrap_or(self.risk_config.max_order_value_paise);
        let live_order_workflow = match gm.mode {
            th_risk::GuardMode::Approve => {
                "Approve mode is active: to request a live order, run `tapehelm kite <exact kite-cli args> --confirm` (e.g. `tapehelm kite orders place --exchange NSE --tradingsymbol INFY --transaction-type BUY --order-type MARKET --quantity 1 --product CNC --market-protection -1 --confirm`). Execution pauses for 60s until the human signs off in the browser console or TTY."
            }
            th_risk::GuardMode::ReadOnly => {
                "Read-Only mode is active (strict firewall): ALL mutating --confirm commands are blocked (0 live spawns, 0 paper fills). Only read-only queries and --dry-run are permitted."
            }
            th_risk::GuardMode::Paper => {
                "Paper mode is active (zero live orders): use MCP `paper_place_order` or `tapehelm kite ...` for L2 paper simulation. Only a human in an interactive terminal can run `tapehelm mode approve`."
            }
        };
        let remaining_secs = gm.remaining_secs();
        if let Some(console_val) = console_get_json("/api/risk/feed") {
            let events = console_val
                .get("events")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let allowed_cnt = events
                .iter()
                .filter(|e| e.get("verdict").and_then(Value::as_str) == Some("ALLOWED"))
                .count() as u64;
            let blocked_cnt = events
                .iter()
                .filter(|e| e.get("verdict").and_then(Value::as_str) == Some("BLOCKED"))
                .count() as u64;
            return json!({
                "routed_to_console": true,
                "mode": console_val
                    .get("mode")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("{:?}", self.mode)),
                "guard_mode": guard_mode_str,
                "max_order_value_paise": effective_max_order_value_paise,
                "approval_ttl_secs": gm.approval_ttl_secs,
                "expires_at_epoch_ms": gm.expires_at_epoch_ms,
                "remaining_secs": remaining_secs,
                "approval_ready": is_approve,
                "live_order_workflow": live_order_workflow,
                "kill_switch_tripped": console_val
                    .get("kill_switch_tripped")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                "kill_switch_reason": console_val.get("kill_switch_reason").cloned().unwrap_or(Value::Null),
                "consecutive_losses": console_val
                    .get("consecutive_losses")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
                "limits": console_val.get("limits").cloned().unwrap_or_else(|| json!({
                    "max_order_value_paise": self.risk_config.max_order_value_paise,
                    "max_daily_loss_paise": self.risk_config.max_daily_loss_paise,
                    "max_symbol_exposure_paise": self.risk_config.max_symbol_exposure_paise,
                    "max_orders_per_sec": self.risk_config.max_orders_per_sec,
                    "max_orders_per_min": self.risk_config.max_orders_per_min,
                    "max_orders_per_day": self.risk_config.max_orders_per_day,
                    "max_mods_per_order": self.risk_config.max_mods_per_order,
                    "live_confirm_allowed": false
                })),
                "verdicts": {
                    "allowed": allowed_cnt,
                    "blocked": blocked_cnt
                },
                "open_resting_orders": console_val
                    .get("open_resting_orders")
                    .and_then(Value::as_u64)
                    .unwrap_or(0)
            });
        }
        json!({
            "routed_to_console": false,
            "mode": format!("{:?}", self.mode),
            "guard_mode": guard_mode_str,
            "max_order_value_paise": effective_max_order_value_paise,
            "approval_ttl_secs": gm.approval_ttl_secs,
            "expires_at_epoch_ms": gm.expires_at_epoch_ms,
            "remaining_secs": remaining_secs,
            "approval_ready": false,
            "live_order_workflow": live_order_workflow,
            "kill_switch_tripped": self.risk.is_kill_switch_tripped(),
            "consecutive_losses": self.risk.consecutive_losses(),
            "limits": {
                "max_order_value_paise": self.risk_config.max_order_value_paise,
                "max_daily_loss_paise": self.risk_config.max_daily_loss_paise,
                "max_symbol_exposure_paise": self.risk_config.max_symbol_exposure_paise,
                "max_orders_per_sec": self.risk_config.max_orders_per_sec,
                "max_orders_per_min": self.risk_config.max_orders_per_min,
                "max_orders_per_day": self.risk_config.max_orders_per_day,
                "max_mods_per_order": self.risk_config.max_mods_per_order,
                "live_confirm_allowed": false
            },
            "verdicts": {
                "allowed": self.allowed_verdicts,
                "blocked": self.blocked_verdicts
            },
            "open_resting_orders": self.open_orders.len()
        })
    }

    fn tool_audit_tradebook(&self, args: &Value) -> Result<Value, String> {
        let mut fills = Vec::new();
        if let Some(single) = args.get("csv_path").and_then(Value::as_str) {
            if is_sensitive_credential_path(single) {
                return Err(
                    "CREDENTIAL_FILE_BLOCKED: refusing to read Zerodha kite config.json or session credentials".to_owned(),
                );
            }
            let parsed = parse_console_csv(single).map_err(|e| e.to_string())?;
            fills.extend(parsed);
        } else if let Some(paths) = args.get("csv_paths").and_then(Value::as_array) {
            for p in paths {
                let path = p
                    .as_str()
                    .ok_or_else(|| "csv_paths entries must be strings".to_owned())?;
                if is_sensitive_credential_path(path) {
                    return Err(
                        "CREDENTIAL_FILE_BLOCKED: refusing to read Zerodha kite config.json or session credentials".to_owned(),
                    );
                }
                let parsed = parse_console_csv(path).map_err(|e| e.to_string())?;
                fills.extend(parsed);
            }
        } else {
            let trades = self.kite.list_trades().map_err(|e| e.to_string())?;
            for t in &trades {
                fills.push(from_kite_trade(t).map_err(|e| e.to_string())?);
            }
        }
        let report = run_audit(&fills, AuditConfig::default());
        serde_json::to_value(report).map_err(|e| e.to_string())
    }

    fn tool_paper_place_order(&mut self, args: &Value) -> Result<Value, String> {
        if !matches!(self.mode, ExecutionMode::PaperOnly) {
            return Err("paper_place_order blocked in ReadOnly mode".to_owned());
        }
        let exchange_raw = args
            .get("exchange")
            .and_then(Value::as_str)
            .unwrap_or("NSE");
        let symbol = args
            .get("symbol")
            .and_then(Value::as_str)
            .ok_or_else(|| "missing required parameter 'symbol'".to_owned())?;
        validate_param("exchange", exchange_raw).map_err(|e| e.to_string())?;
        validate_param("symbol", symbol).map_err(|e| e.to_string())?;

        let side_raw = args
            .get("side")
            .and_then(Value::as_str)
            .ok_or_else(|| "missing required parameter 'side'".to_owned())?;
        let product_raw = args
            .get("product")
            .and_then(Value::as_str)
            .unwrap_or("MIS");
        let qty_raw = args
            .get("qty")
            .or_else(|| args.get("quantity"))
            .and_then(Value::as_i64)
            .ok_or_else(|| "missing required integer parameter 'qty'/'quantity'".to_owned())?;
        let qty = Qty::new_positive(qty_raw).map_err(|e| e.to_string())?;

        let exchange = parse_exchange(exchange_raw).map_err(|e| e.to_string())?;
        let side = parse_side(side_raw).map_err(|e| e.to_string())?;
        let product = parse_product(product_raw).map_err(|e| e.to_string())?;

        let limit_price = match args.get("limit_price").or_else(|| args.get("price")) {
            Some(Value::Null) | None => None,
            Some(v) => Some(th_kite::parse_json_price(v).map_err(|e| e.to_string())?),
        };
        let trigger_price = match args.get("trigger_price") {
            Some(Value::Null) | None => None,
            Some(v) => Some(th_kite::parse_json_price(v).map_err(|e| e.to_string())?),
        };
        let trailing_offset = match args.get("trailing_offset") {
            Some(Value::Null) | None => None,
            Some(v) => Some(th_kite::parse_json_price(v).map_err(|e| e.to_string())?),
        };

        let explicit_type = args
            .get("order_type")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_uppercase());
        let order_type_label = explicit_type.unwrap_or_else(|| {
            if limit_price.is_some() {
                "LIMIT".to_owned()
            } else {
                "MARKET".to_owned()
            }
        });
        let order_type = match order_type_label.as_str() {
            "MARKET" => OrderType::Market,
            "LIMIT" => OrderType::Limit,
            "SL" => OrderType::Sl,
            "SL-M" | "TRAILING_SL" => OrderType::Slm,
            other => return Err(format!("unsupported order_type '{other}'")),
        };

        let thesis_note = args
            .get("thesis_note")
            .or_else(|| args.get("note"))
            .and_then(Value::as_str)
            .map(|s| s.trim().chars().take(160).collect::<String>())
            .filter(|s| !s.is_empty());

        let market_protection = parse_mcp_market_protection(args.get("market_protection"));
        let validity = args
            .get("validity")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_uppercase())
            .filter(|s| !s.is_empty());

        if let Some(GuardDecision::Block { rule, reason }) = check_sebi_algo_preflight(
            self.risk_config.sebi_algo_guard,
            exchange.as_str(),
            &order_type_label,
            validity.as_deref(),
            market_protection,
        ) {
            self.blocked_verdicts = self.blocked_verdicts.saturating_add(1);
            let routed = console_post_agent_event("MCP", "BLOCKED", symbol, Some(rule), Some(&reason));
            return Ok(json!({
                "status": "blocked",
                "routed_to_console": routed,
                "rule": rule,
                "reason": reason
            }));
        }

        let explicit_cid = args
            .get("client_order_id")
            .and_then(Value::as_str)
            .map(str::to_owned);
        if let Some(ref cid) = explicit_cid {
            validate_param("client_order_id", cid).map_err(|e| e.to_string())?;
        }

        // Route directly through a running local Tapehelm console when reachable so MCP orders
        // appear live in Paper Sandbox + AI Firewall and obey the browser Kill Switch.
        let mut console_body = serde_json::Map::new();
        console_body.insert("symbol".to_owned(), Value::String(symbol.to_owned()));
        console_body.insert("exchange".to_owned(), Value::String(exchange.as_str().to_owned()));
        console_body.insert("side".to_owned(), Value::String(side.as_str().to_owned()));
        console_body.insert("order_type".to_owned(), Value::String(order_type_label.clone()));
        console_body.insert("product".to_owned(), Value::String(product.as_str().to_owned()));
        console_body.insert("quantity".to_owned(), Value::Number(qty.raw().into()));
        console_body.insert("source".to_owned(), Value::String("MCP".to_owned()));
        if let Some(lp) = limit_price {
            console_body.insert("limit_price".to_owned(), Value::String(lp.to_string()));
        }
        if let Some(tp) = trigger_price {
            console_body.insert("trigger_price".to_owned(), Value::String(tp.to_string()));
        }
        if let Some(to) = trailing_offset {
            console_body.insert("trailing_offset".to_owned(), Value::String(to.to_string()));
        }
        if let Some(ref note) = thesis_note {
            console_body.insert("note".to_owned(), Value::String(note.clone()));
        }
        if let Some(ref cid) = explicit_cid {
            console_body.insert("client_order_id".to_owned(), Value::String(cid.clone()));
        }
        if let Some(res) = console_post_json("/api/paper/order", &Value::Object(console_body)) {
            let mut val = res?;
            if let Some(obj) = val.as_object_mut() {
                obj.insert("routed_to_console".to_owned(), Value::Bool(true));
                obj.insert("dry_run".to_owned(), Value::Bool(true));
            }
            return Ok(val);
        }

        // Standalone fallback when no local console is running.
        // Fetch 5-level L2 quote via read-only `market quote` — NEVER live `orders place --confirm`.
        // Note: if `market quote` fails (e.g. offline), reject unless we already have a cached tick.
        let quote_key = format!("{}:{symbol}", exchange.as_str());
        let tick = if let Ok(live) = self.kite.market_quote(&quote_key) {
            live
        } else if let Some(&tok) = self.tokens_by_symbol.get(symbol) {
            self.matcher
                .latest_tick(tok)
                .copied()
                .ok_or_else(|| format!("no L2 liquidity available for '{quote_key}'"))?
        } else {
            return Err(format!("failed to fetch read-only L2 quote for '{quote_key}'"));
        };

        let token = tick.instrument_token;
        self.marks.insert(token, tick.last_price);
        self.symbols_by_token.insert(token, symbol.to_owned());
        self.tokens_by_symbol.insert(symbol.to_owned(), token);
        self.matcher.update_tick(tick);

        self.order_seq = self.order_seq.saturating_add(1);
        let order_id = format!("MCP-{:06}", self.order_seq);
        let client_order_id = explicit_cid.unwrap_or_else(|| format!("paper-{:06}", self.order_seq));

        let intent = OrderIntent {
            client_order_id: client_order_id.clone(),
            exchange,
            symbol: symbol.to_owned(),
            side,
            order_type,
            product,
            qty,
            limit_price,
            trigger_price,
        };

        let mut sym_pos = BTreeMap::new();
        for (tok, pos) in self.ledger.positions() {
            if let Some(sym) = self.symbols_by_token.get(tok) {
                sym_pos.insert(sym.clone(), pos.qty);
            }
        }
        let snapshot = PortfolioSnapshot {
            realized_pnl_paise: self.ledger.realized_pnl_paise(),
            unrealized_mtm_paise: self.ledger.unrealized_mtm_paise(&self.marks),
            symbol_positions_qty: sym_pos,
        };
        let now_ns = self.clock.now_ns();
        let verdict = self
            .risk
            .evaluate(&intent, tick.last_price, &snapshot, now_ns);

        if let RiskVerdict::Blocked { rule, reason } = verdict {
            self.blocked_verdicts = self.blocked_verdicts.saturating_add(1);
            return Ok(json!({
                "status": "blocked",
                "routed_to_console": false,
                "order_id": order_id,
                "client_order_id": client_order_id,
                "rule": rule,
                "reason": reason
            }));
        }
        self.allowed_verdicts = self.allowed_verdicts.saturating_add(1);

        // Triggered/stop orders park in the resting book immediately.
        if matches!(order_type_label.as_str(), "SL" | "SL-M" | "TRAILING_SL") {
            let eff_trigger = trigger_price.or_else(|| {
                trailing_offset.map(|off| match side {
                    Side::Buy => Price::from_raw(tick.last_price.raw().saturating_add(off.raw())),
                    Side::Sell => {
                        Price::from_raw(tick.last_price.raw().saturating_sub(off.raw()).max(1))
                    }
                })
            });
            self.open_orders.push(McpRestingOrder {
                order_id: order_id.clone(),
                client_order_id: client_order_id.clone(),
                symbol: symbol.to_owned(),
                exchange: exchange.as_str().to_owned(),
                token,
                side,
                order_type: order_type_label.clone(),
                product,
                qty: qty.raw(),
                remaining_qty: qty.raw(),
                limit_price,
                trigger_price: eff_trigger,
                trailing_offset,
                note: thesis_note,
            });
            return Ok(json!({
                "status": "open",
                "dry_run": true,
                "routed_to_console": false,
                "order_id": order_id,
                "client_order_id": client_order_id,
                "order_type": order_type_label,
                "filled_qty": 0,
                "remaining_qty": qty.raw(),
                "trigger_price": eff_trigger.map(|p| p.to_string()),
                "limit_price": limit_price.map(|p| p.to_string()),
                "portfolio": self.standalone_paper_portfolio_json()
            }));
        }

        let segment = match (exchange_raw.to_ascii_uppercase().as_str(), product) {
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
        if let Some(fill_price) = match_res.avg_fill_price {
            let closed = self
                .ledger
                .apply_fill(token, side, match_res.filled_qty, fill_price, match_res.fees)
                .map_err(|e| e.to_string())?;
            if let Some(pnl) = closed {
                self.risk.record_trade_outcome(pnl, now_ns);
            }
        }
        if match_res.remaining_qty.raw() > 0 && order_type_label == "LIMIT" {
            self.open_orders.push(McpRestingOrder {
                order_id: order_id.clone(),
                client_order_id: client_order_id.clone(),
                symbol: symbol.to_owned(),
                exchange: exchange.as_str().to_owned(),
                token,
                side,
                order_type: order_type_label,
                product,
                qty: qty.raw(),
                remaining_qty: match_res.remaining_qty.raw(),
                limit_price,
                trigger_price: None,
                trailing_offset: None,
                note: thesis_note,
            });
        }

        Ok(json!({
            "status": "simulated",
            "dry_run": true,
            "routed_to_console": false,
            "order_id": order_id,
            "client_order_id": client_order_id,
            "filled_qty": match_res.filled_qty.raw(),
            "remaining_qty": match_res.remaining_qty.raw(),
            "avg_fill_price": match_res.avg_fill_price.map(|p| p.to_string()),
            "slippage_raw": match_res.slippage_raw,
            "fees_paise": match_res.fees.total_paise,
            "portfolio": self.standalone_paper_portfolio_json()
        }))
    }

    fn tool_paper_modify_order(&mut self, args: &Value) -> Result<Value, String> {
        if !matches!(self.mode, ExecutionMode::PaperOnly) {
            return Err("paper_modify_order blocked in ReadOnly mode".to_owned());
        }
        let target_id = args
            .get("order_id")
            .and_then(Value::as_str)
            .ok_or_else(|| "missing required parameter 'order_id'".to_owned())?;
        validate_param("order_id", target_id).map_err(|e| e.to_string())?;

        let mut mod_body = serde_json::Map::new();
        if let Some(q) = args.get("qty").or_else(|| args.get("quantity")).and_then(Value::as_i64) {
            mod_body.insert("quantity".to_owned(), Value::Number(q.into()));
        }
        if let Some(v) = args.get("price").or_else(|| args.get("limit_price")) {
            if !v.is_null() {
                let p = th_kite::parse_json_price(v).map_err(|e| e.to_string())?;
                mod_body.insert("limit_price".to_owned(), Value::String(p.to_string()));
            }
        }
        if let Some(v) = args.get("trigger_price") {
            if !v.is_null() {
                let p = th_kite::parse_json_price(v).map_err(|e| e.to_string())?;
                mod_body.insert("trigger_price".to_owned(), Value::String(p.to_string()));
            }
        }
        let mod_path = format!("/api/paper/order/{target_id}/modify");
        if let Some(res) = console_post_json(&mod_path, &Value::Object(mod_body)) {
            return res.map(|mut val| {
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("routed_to_console".to_owned(), Value::Bool(true));
                }
                val
            });
        }

        let idx = self
            .open_orders
            .iter()
            .position(|o| o.order_id == target_id || o.client_order_id == target_id)
            .ok_or_else(|| format!("resting paper order '{target_id}' not found"))?;

        let existing = self.open_orders[idx].clone();
        let new_qty = match args.get("qty").or_else(|| args.get("quantity")) {
            Some(v) => v
                .as_i64()
                .ok_or_else(|| "quantity must be an integer".to_owned())?,
            None => existing.qty,
        };
        if new_qty <= 0 {
            return Err("modified quantity must be positive".to_owned());
        }
        let new_limit = match args.get("price").or_else(|| args.get("limit_price")) {
            Some(Value::Null) | None => existing.limit_price,
            Some(v) => Some(th_kite::parse_json_price(v).map_err(|e| e.to_string())?),
        };
        let new_trigger = match args.get("trigger_price") {
            Some(Value::Null) | None => existing.trigger_price,
            Some(v) => Some(th_kite::parse_json_price(v).map_err(|e| e.to_string())?),
        };

        // Re-validate size-increasing edits against RiskKernel.
        if new_qty > existing.qty {
            let delta = Qty::new_positive(new_qty - existing.qty).map_err(|e| e.to_string())?;
            let exch = parse_exchange(&existing.exchange).map_err(|e| e.to_string())?;
            let mark = self
                .marks
                .get(&existing.token)
                .copied()
                .or(new_limit)
                .unwrap_or(Price::ZERO);
            let intent = OrderIntent {
                client_order_id: format!("{}-mod-{}", existing.client_order_id, new_qty),
                exchange: exch,
                symbol: existing.symbol.clone(),
                side: existing.side,
                order_type: OrderType::Limit,
                product: existing.product,
                qty: delta,
                limit_price: new_limit,
                trigger_price: new_trigger,
            };
            let mut sym_pos = BTreeMap::new();
            for (tok, pos) in self.ledger.positions() {
                if let Some(s) = self.symbols_by_token.get(tok) {
                    sym_pos.insert(s.clone(), pos.qty);
                }
            }
            let snapshot = PortfolioSnapshot {
                realized_pnl_paise: self.ledger.realized_pnl_paise(),
                unrealized_mtm_paise: self.ledger.unrealized_mtm_paise(&self.marks),
                symbol_positions_qty: sym_pos,
            };
            if let RiskVerdict::Blocked { rule, reason } =
                self.risk
                    .evaluate(&intent, mark, &snapshot, self.clock.now_ns())
            {
                self.blocked_verdicts = self.blocked_verdicts.saturating_add(1);
                return Ok(json!({
                    "status": "blocked",
                    "order_id": existing.order_id,
                    "rule": rule,
                    "reason": reason
                }));
            }
        }

        let filled_so_far = existing.qty.saturating_sub(existing.remaining_qty);
        let entry = &mut self.open_orders[idx];
        entry.qty = new_qty;
        entry.remaining_qty = new_qty.saturating_sub(filled_so_far).max(0);
        entry.limit_price = new_limit;
        entry.trigger_price = new_trigger;

        Ok(json!({
            "status": "modified",
            "routed_to_console": false,
            "order_id": entry.order_id,
            "client_order_id": entry.client_order_id,
            "qty": entry.qty,
            "remaining_qty": entry.remaining_qty,
            "limit_price": entry.limit_price.map(|p| p.to_string()),
            "trigger_price": entry.trigger_price.map(|p| p.to_string())
        }))
    }

    fn tool_paper_cancel_order(&mut self, args: &Value) -> Result<Value, String> {
        if !matches!(self.mode, ExecutionMode::PaperOnly) {
            return Err("paper_cancel_order blocked in ReadOnly mode".to_owned());
        }
        let target_id = args
            .get("order_id")
            .and_then(Value::as_str)
            .ok_or_else(|| "missing required parameter 'order_id'".to_owned())?;
        validate_param("order_id", target_id).map_err(|e| e.to_string())?;

        let cancel_path = format!("/api/paper/order/{target_id}/cancel");
        if let Some(res) = console_post_json(&cancel_path, &json!({})) {
            return res.map(|mut val| {
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("routed_to_console".to_owned(), Value::Bool(true));
                }
                val
            });
        }

        let idx = self
            .open_orders
            .iter()
            .position(|o| o.order_id == target_id || o.client_order_id == target_id)
            .ok_or_else(|| format!("resting paper order '{target_id}' not found"))?;
        let removed = self.open_orders.remove(idx);
        Ok(json!({
            "status": "cancelled",
            "routed_to_console": false,
            "order_id": removed.order_id,
            "client_order_id": removed.client_order_id,
            "symbol": removed.symbol
        }))
    }

    fn paper_portfolio_json(&self) -> Value {
        if let Some(console_val) = console_get_json("/api/paper") {
            let positions: Vec<Value> = console_val
                .get("positions")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .map(|p| {
                            let avg_str = p
                                .get("avg_entry_price_e4")
                                .and_then(Value::as_i64)
                                .map(|raw| Price::from_raw(raw).to_string())
                                .unwrap_or_else(|| "0.0000".to_owned());
                            json!({
                                "instrument_token": p.get("instrument_token").cloned().unwrap_or(Value::Null),
                                "symbol": p.get("symbol").cloned().unwrap_or(Value::Null),
                                "qty": p.get("qty").cloned().unwrap_or(json!(0)),
                                "avg_entry_price": avg_str
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            return json!({
                "routed_to_console": true,
                "kill_switch_tripped": console_val
                    .get("kill_switch_tripped")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                "cash_paise": console_val.get("cash_paise").cloned().unwrap_or(json!(0)),
                "realized_pnl_paise": console_val.get("realized_pnl_paise").cloned().unwrap_or(json!(0)),
                "unrealized_mtm_paise": console_val.get("unrealized_mtm_paise").cloned().unwrap_or(json!(0)),
                "fees_paid_paise": console_val.get("fees_paid_paise").cloned().unwrap_or(json!(0)),
                "equity_paise": console_val.get("equity_paise").cloned().unwrap_or(json!(0)),
                "positions": positions,
                "open_orders": console_val.get("open_orders").cloned().unwrap_or_else(|| json!([]))
            });
        }
        self.standalone_paper_portfolio_json()
    }

    fn standalone_paper_portfolio_json(&self) -> Value {
        let positions: Vec<Value> = self
            .ledger
            .positions()
            .map(|(tok, pos)| {
                json!({
                    "instrument_token": tok.0,
                    "symbol": self.symbols_by_token.get(tok),
                    "qty": pos.qty,
                    "avg_entry_price": pos.avg_entry_price.to_string()
                })
            })
            .collect();
        let open_orders: Vec<Value> = self
            .open_orders
            .iter()
            .map(|o| {
                json!({
                    "order_id": o.order_id,
                    "client_order_id": o.client_order_id,
                    "symbol": o.symbol,
                    "exchange": o.exchange,
                    "side": o.side.as_str(),
                    "order_type": o.order_type,
                    "qty": o.qty,
                    "remaining_qty": o.remaining_qty,
                    "limit_price": o.limit_price.map(|p| p.to_string()),
                    "trigger_price": o.trigger_price.map(|p| p.to_string()),
                    "trailing_offset": o.trailing_offset.map(|p| p.to_string()),
                    "note": o.note
                })
            })
            .collect();
        json!({
            "routed_to_console": false,
            "cash_paise": self.ledger.cash_paise(),
            "realized_pnl_paise": self.ledger.realized_pnl_paise(),
            "unrealized_mtm_paise": self.ledger.unrealized_mtm_paise(&self.marks),
            "fees_paid_paise": self.ledger.fees_paid_paise(),
            "equity_paise": self.ledger.equity_paise(&self.marks),
            "positions": positions,
            "open_orders": open_orders
        })
    }
}

fn format_compact_inr_i128(rupees: i128) -> String {
    let neg = rupees < 0;
    let abs = rupees.unsigned_abs();
    let sign = if neg {
        "-"
    } else if rupees > 0 {
        "+"
    } else {
        ""
    };
    if abs >= 10_000_000 {
        let tenths = (abs * 10 + 5_000_000) / 10_000_000;
        format!("{sign}INR {}.{} Cr", tenths / 10, tenths % 10)
    } else if abs >= 100_000 {
        let tenths = (abs * 10 + 50_000) / 100_000;
        format!("{sign}INR {}.{} L", tenths / 10, tenths % 10)
    } else {
        format!("{sign}INR {abs}")
    }
}

fn fmt_opt_level(level: Option<i64>) -> String {
    level.map_or_else(|| "N/A".to_owned(), |v| v.to_string())
}

fn build_regime_summary(
    spot_e4: i64,
    flip_e4: Option<i64>,
    net_gex_inr: i64,
    put_wall_e4: Option<i64>,
    call_wall_e4: Option<i64>,
) -> String {
    let net_str = format_compact_inr_i128(i128::from(net_gex_inr));
    let put_is_support = match put_wall_e4 {
        Some(p) => spot_e4 <= 0 || p <= spot_e4,
        None => true,
    };
    let call_is_resistance = match call_wall_e4 {
        Some(c) => spot_e4 <= 0 || c >= spot_e4,
        None => true,
    };
    let put_role = if put_is_support {
        format!("Support {}", fmt_opt_level(put_wall_e4.map(|p| p / 10_000)))
    } else {
        format!(
            "Overhead Put OI {} (above Spot)",
            fmt_opt_level(put_wall_e4.map(|p| p / 10_000))
        )
    };
    let call_role = if call_is_resistance {
        format!(
            "Resistance {}",
            fmt_opt_level(call_wall_e4.map(|c| c / 10_000))
        )
    } else {
        format!(
            "Breached Call OI {} (below Spot)",
            fmt_opt_level(call_wall_e4.map(|c| c / 10_000))
        )
    };
    match flip_e4 {
        None if net_gex_inr >= 0 => format!(
            "Long Gamma ({net_str}): Single-signed positive dealer gamma ({put_role}, {call_role})."
        ),
        None => format!(
            "Short Gamma ({net_str}): Single-signed negative dealer gamma ({put_role}, {call_role})."
        ),
        Some(f) if net_gex_inr >= 0 && spot_e4 >= f => format!(
            "Long Gamma ({net_str}): Spot above {} Flip — range-bound regime ({put_role}, {call_role}).",
            f / 10_000
        ),
        Some(f) if net_gex_inr >= 0 => {
            let down_clause = if put_is_support {
                format!("Wider swings below Flip toward {put_role}")
            } else {
                format!("Wider swings below Flip ({put_role})")
            };
            format!(
                "Transitional Gamma ({net_str} net, Spot below {} Flip): {down_clause}; reclaiming above {} stabilizes ({call_role}).",
                f / 10_000,
                f / 10_000
            )
        }
        Some(f) if spot_e4 < f => format!(
            "Short Gamma ({net_str}): Spot below {} Flip — dealers amplify directional moves ({put_role}, {call_role}).",
            f / 10_000
        ),
        Some(f) => format!(
            "Short Gamma ({net_str}): Short gamma exposure near {} Flip — watch for wider swings ({put_role}, {call_role}).",
            f / 10_000
        ),
    }
}

/// Parses optional `market_protection` from MCP JSON (`-1` auto, integer `1..=100`, or positive
/// decimal percentage string like `"0.5"`..`"5"` using pure integer fixed-point math — zero floats).
fn parse_mcp_market_protection(val: Option<&Value>) -> Option<i64> {
    let v = val?;
    match v {
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                if i == -1 || (0..=100).contains(&i) {
                    return Some(i);
                }
                return None;
            }
            parse_mcp_market_protection_str(&n.to_string())
        }
        Value::String(s) => parse_mcp_market_protection_str(s),
        _ => None,
    }
}

fn parse_mcp_market_protection_str(raw: &str) -> Option<i64> {
    let trimmed = raw.trim();
    if let Ok(i) = trimmed.parse::<i64>() {
        return if i == -1 || (0..=100).contains(&i) {
            Some(i)
        } else {
            None
        };
    }
    let px = Price::from_decimal_str(trimmed).ok()?;
    let raw_e4 = px.raw();
    if raw_e4 <= 0 || raw_e4 > 1_000_000 {
        return if raw_e4 == 0 { Some(0) } else { None };
    }
    // Positive percentage in (0, 100] maps into `1..=100` (ceiling to at least 1%).
    let pct = ((raw_e4 + 9_999) / 10_000).clamp(1, 100);
    Some(pct)
}

fn is_loopback_console_url(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    let Some(rest) = lower
        .strip_prefix("http://")
        .or_else(|| lower.strip_prefix("https://"))
    else {
        return false;
    };
    let host_port = rest.split('/').next().unwrap_or("");
    host_port == "127.0.0.1"
        || host_port.starts_with("127.0.0.1:")
        || host_port == "localhost"
        || host_port.starts_with("localhost:")
        || host_port == "[::1]"
        || host_port.starts_with("[::1]:")
}

fn resolve_console_file_path() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("TAPEHELM_CONSOLE_FILE") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)?;
    Some(home.join(".tapehelm").join("console.json"))
}

fn resolve_console_target() -> Option<(String, String)> {
    if let Ok(env_tok) = std::env::var("TAPEHELM_TOKEN") {
        let clean_tok = env_tok.trim();
        if !clean_tok.is_empty() {
            let raw_url = std::env::var("TAPEHELM_CONSOLE_URL")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "http://127.0.0.1:7700".to_owned());
            let clean_url = raw_url.trim().trim_end_matches('/').to_owned();
            if is_loopback_console_url(&clean_url) {
                return Some((clean_url, clean_tok.to_owned()));
            }
            return None;
        }
    }
    let path = resolve_console_file_path()?;
    let raw = std::fs::read_to_string(path).ok()?;
    let val: Value = serde_json::from_str(&raw).ok()?;
    let url = val.get("url").and_then(Value::as_str)?.trim().trim_end_matches('/');
    let tok = val.get("token").and_then(Value::as_str)?.trim();
    if tok.is_empty() || !is_loopback_console_url(url) {
        return None;
    }
    Some((url.to_owned(), tok.to_owned()))
}

fn build_console_http_client() -> Option<reqwest::blocking::Client> {
    reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_millis(350))
        .timeout(Duration::from_millis(1_500))
        .build()
        .ok()
}

fn console_get_json(path: &str) -> Option<Value> {
    let (base, token) = resolve_console_target()?;
    let client = build_console_http_client()?;
    let resp = client
        .get(format!("{base}{path}"))
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    resp.json::<Value>().ok()
}

fn console_post_json(path: &str, body: &Value) -> Option<Result<Value, String>> {
    let (base, token) = resolve_console_target()?;
    let client = build_console_http_client()?;
    let resp = client
        .post(format!("{base}{path}"))
        .header("Authorization", format!("Bearer {token}"))
        .json(body)
        .send()
        .ok()?;
    let status = resp.status();
    if status.is_success() {
        Some(resp.json::<Value>().map_err(|e| format!("invalid console response: {e}")))
    } else if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        // Stale console.json token from a prior run — fall back cleanly to standalone mode.
        None
    } else {
        let msg = resp.text().unwrap_or_else(|_| format!("console returned HTTP {status}"));
        Some(Err(msg))
    }
}

fn console_post_agent_event(
    source: &str,
    verdict: &str,
    symbol: &str,
    rule: Option<&str>,
    reason: Option<&str>,
) -> bool {
    let Some((base, token)) = resolve_console_target() else {
        return false;
    };
    let Some(client) = build_console_http_client() else {
        return false;
    };
    let body = json!({
        "source": source,
        "verdict": verdict,
        "symbol": symbol,
        "rule": rule,
        "reason": reason,
        "latency_ns": 0
    });
    client
        .post(format!("{base}/api/risk/agent-event"))
        .header("Authorization", format!("Bearer {token}"))
        .json(&body)
        .send()
        .is_ok_and(|r| r.status().is_success())
}

fn build_synthetic_option_chain(underlying: &str) -> OptionChain {
    let (spot_paise, step_paise, lot_size, base_token): (i64, i64, i64, u32) =
        if underlying.contains("SENSEX") {
            (7_850_000, 10_000, 20, 14_100_000)
        } else if underlying.contains("BANKNIFTY") {
            (5_200_000, 10_000, 30, 13_600_000)
        } else if underlying.contains("FINNIFTY") {
            (2_380_000, 5_000, 60, 13_700_000)
        } else {
            (2_450_000, 5_000, 65, 13_500_000)
        };
    let expiry = "2026-12-31".to_owned();
    let mut strikes = Vec::with_capacity(11);
    for offset in -5_i64..=5_i64 {
        let strike_paise = spot_paise.saturating_add(offset.saturating_mul(step_paise));
        let strike_rupees = strike_paise / 100;
        let abs_off = offset.abs();
        let time_val = (22_000_i64.saturating_sub(abs_off.saturating_mul(2_200))).max(1_500);
        let call_px = spot_paise
            .saturating_sub(strike_paise)
            .max(0)
            .saturating_add(time_val);
        let put_px = strike_paise
            .saturating_sub(spot_paise)
            .max(0)
            .saturating_add(time_val);
        let call_oi = if offset >= 0 {
            180_000 + offset * 45_000
        } else {
            60_000 + (5 + offset).max(0) * 15_000
        };
        let put_oi = if offset <= 0 {
            190_000 + abs_off * 50_000
        } else {
            55_000 + (5 - offset).max(0) * 12_000
        };
        let idx = (offset + 5) as u32;
        strikes.push(OptionStrikeRow {
            strike: Price::from_raw(strike_paise.saturating_mul(100)),
            expiry: expiry.clone(),
            call: OptionLeg {
                instrument_token: base_token + idx * 2,
                tradingsymbol: format!("{underlying}{expiry}{strike_rupees}CE"),
                last_price: Price::from_raw(call_px.saturating_mul(100)),
                oi: call_oi,
                oi_change: 12_000 + offset * 1_000,
                volume: (call_oi / 3).max(0) as u64,
            },
            put: OptionLeg {
                instrument_token: base_token + idx * 2 + 1,
                tradingsymbol: format!("{underlying}{expiry}{strike_rupees}PE"),
                last_price: Price::from_raw(put_px.saturating_mul(100)),
                oi: put_oi,
                oi_change: 9_500 - offset * 800,
                volume: (put_oi / 3).max(0) as u64,
            },
        });
    }
    OptionChain {
        underlying: underlying.to_owned(),
        spot_price: Price::from_raw(spot_paise.saturating_mul(100)),
        expiry,
        lot_size,
        strikes,
    }
}

fn json_err(id: Value, code: i32, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message }
    })
}

fn tool_definitions() -> Value {
    json!([
        { "name": "get_quote", "description": "Read-only 5-level L2 quote.", "inputSchema": { "type": "object", "required": ["symbol"], "properties": { "symbol": { "type": "string" } } } },
        { "name": "get_gex_regime", "description": "Black-76 dealer GEX in Crores, Call/Put OI walls, Zero-Gamma Flip, and 4-regime Spot-vs-Flip summary.", "inputSchema": { "type": "object", "properties": { "underlying": { "type": "string" } } } },
        { "name": "get_portfolio", "description": "Paper ledger, open positions, resting orders, and optional read-only live Kite holdings/positions.", "inputSchema": { "type": "object", "properties": { "include_live": { "type": "boolean" } } } },
        { "name": "check_risk_status", "description": "Kill Switch state, active risk limits, rate-limit budget, and verdict counts.", "inputSchema": { "type": "object", "properties": {} } },
        { "name": "paper_place_order", "description": "Risk-checked offline paper order (MARKET/LIMIT/SL/SL-M/TRAILING_SL) simulated against 5-level L2 depth (never live). Routes to running console when available.", "inputSchema": { "type": "object", "required": ["symbol", "side", "qty"], "properties": { "exchange": { "type": "string" }, "symbol": { "type": "string" }, "side": { "type": "string" }, "qty": { "type": "integer" }, "order_type": { "type": "string" }, "product": { "type": "string" }, "price": { "type": "string" }, "trigger_price": { "type": "string" }, "trailing_offset": { "type": "string" }, "market_protection": { "type": ["integer", "string"], "description": "Required for MARKET orders under SEBI 2026 pre-flight guard: -1 (exchange auto) or 0.5-5% buffer." }, "validity": { "type": "string", "description": "Order validity (DAY or IOC; commodity IOC blocked under SEBI 2026 guard)." }, "thesis_note": { "type": "string" }, "client_order_id": { "type": "string" } } } },
        { "name": "paper_modify_order", "description": "Modify a resting paper order (risk-revalidated on size increases).", "inputSchema": { "type": "object", "required": ["order_id"], "properties": { "order_id": { "type": "string" }, "qty": { "type": "integer" }, "price": { "type": "string" }, "trigger_price": { "type": "string" } } } },
        { "name": "paper_cancel_order", "description": "Cancel a resting paper order deterministically.", "inputSchema": { "type": "object", "required": ["order_id"], "properties": { "order_id": { "type": "string" } } } },
        { "name": "audit_tradebook", "description": "Deterministic integer i128 FIFO tradebook autopsy (post-April 2026 fees, win rate, revenge count, counterfactual savings; rejects kite/config.json).", "inputSchema": { "type": "object", "properties": { "csv_path": { "type": "string" }, "csv_paths": { "type": "array", "items": { "type": "string" } } } } },
        // Backwards-compatible aliases
        { "name": "get_session_health", "description": "Read-only kite-cli doctor check.", "inputSchema": { "type": "object", "properties": {} } },
        { "name": "get_portfolio_holdings", "description": "Read-only holdings.", "inputSchema": { "type": "object", "properties": {} } },
        { "name": "get_portfolio_positions", "description": "Read-only positions.", "inputSchema": { "type": "object", "properties": {} } },
        { "name": "get_margins", "description": "Read-only margins.", "inputSchema": { "type": "object", "properties": {} } },
        { "name": "run_trade_audit", "description": "Alias for audit_tradebook.", "inputSchema": { "type": "object", "properties": { "csv_paths": { "type": "array", "items": { "type": "string" } } } } },
        { "name": "get_paper_portfolio", "description": "Alias for get_portfolio (paper only).", "inputSchema": { "type": "object", "properties": {} } },
        { "name": "simulate_paper_order", "description": "Alias for paper_place_order.", "inputSchema": { "type": "object", "required": ["symbol", "side", "quantity"], "properties": { "exchange": { "type": "string" }, "symbol": { "type": "string" }, "side": { "type": "string" }, "product": { "type": "string" }, "quantity": { "type": "integer" }, "limit_price": { "type": "string" }, "market_protection": { "type": ["integer", "string"], "description": "Required for MARKET orders under SEBI 2026 pre-flight guard: -1 (auto) or 0.5-5% buffer." }, "validity": { "type": "string" }, "client_order_id": { "type": "string" } } } }
    ])
}

enum BoundedLine {
    Ok(String),
    TooLong,
    Eof,
}

fn read_bounded_line<R: BufRead>(reader: &mut R, max_bytes: usize) -> std::io::Result<BoundedLine> {
    let mut buf = Vec::new();
    let mut too_long = false;
    loop {
        let avail = reader.fill_buf()?;
        if avail.is_empty() {
            if too_long {
                return Ok(BoundedLine::TooLong);
            }
            if buf.is_empty() {
                return Ok(BoundedLine::Eof);
            }
            let s = String::from_utf8(buf)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
            return Ok(BoundedLine::Ok(s));
        }
        if let Some(pos) = avail.iter().position(|&b| b == b'\n') {
            let chunk_len = pos + 1;
            if !too_long {
                if buf.len().saturating_add(pos) > max_bytes {
                    too_long = true;
                } else {
                    buf.extend_from_slice(&avail[..pos]);
                }
            }
            reader.consume(chunk_len);
            if too_long {
                return Ok(BoundedLine::TooLong);
            }
            let s = String::from_utf8(buf)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
            return Ok(BoundedLine::Ok(s));
        }
        let n = avail.len();
        if !too_long {
            if buf.len().saturating_add(n) > max_bytes {
                too_long = true;
                buf.clear();
            } else {
                buf.extend_from_slice(avail);
            }
        }
        reader.consume(n);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn oversized_stdio_line_returns_32600_and_keeps_loop_alive() {
        let kite = KiteAdapter::new("mock-kite", ExecutionMode::ReadOnly);
        let mut srv = McpServer::new(ExecutionMode::ReadOnly, kite).unwrap();
        let mut input = vec![b'a'; MAX_MCP_LINE_BYTES + 128];
        input.push(b'\n');
        input.extend_from_slice(br#"{"jsonrpc":"2.0","id":7,"method":"initialize","params":{}}"#);
        input.push(b'\n');

        let mut out = Vec::new();
        srv.serve_stdio(Cursor::new(input), &mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        let lines: Vec<Value> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["error"]["code"], -32600);
        assert_eq!(lines[1]["id"], 7);
    }

    #[test]
    fn gex_regime_summary_never_leaks_rust_option_debug() {
        let cases = [
            (253_000_000, None, 50_000_000, Some(252_000_000), Some(254_000_000)),
            (253_000_000, None, -50_000_000, None, None),
            (253_000_000, Some(252_500_000), 10_000_000, Some(252_000_000), Some(255_000_000)),
            (251_000_000, Some(252_500_000), 10_000_000, Some(250_000_000), None),
            (251_000_000, Some(252_500_000), -10_000_000, None, Some(254_000_000)),
            (253_000_000, Some(252_500_000), -10_000_000, Some(252_000_000), Some(254_000_000)),
        ];
        for (spot, flip, net, put_w, call_w) in cases {
            let summary = build_regime_summary(spot, flip, net, put_w, call_w);
            assert!(!summary.contains("Some("), "leaked Some( in: {summary}");
            assert!(!summary.contains("None"), "leaked None in: {summary}");
        }
    }

    #[test]
    fn market_protection_parses_without_floats() {
        assert_eq!(parse_mcp_market_protection(Some(&json!(-1))), Some(-1));
        assert_eq!(parse_mcp_market_protection(Some(&json!(2))), Some(2));
        assert_eq!(parse_mcp_market_protection(Some(&json!("0.5"))), Some(1));
        assert_eq!(parse_mcp_market_protection(Some(&json!("2.5"))), Some(3));
        assert_eq!(parse_mcp_market_protection(Some(&json!(0))), Some(0));
        assert_eq!(parse_mcp_market_protection(None), None);
    }

    #[test]
    fn check_risk_status_exposes_guard_mode_and_workflow() {
        let kite = KiteAdapter::new("mock-kite", ExecutionMode::PaperOnly);
        let srv = McpServer::new(ExecutionMode::PaperOnly, kite).unwrap();

        // 1. Clean default (no guard_mode.json on host): falls back to Paper + risk_config cap.
        let default_gm = th_risk::GuardModeConfig::default();
        let status_paper = srv.tool_check_risk_status_with_guard_mode(&default_gm);
        assert_eq!(status_paper["guard_mode"], "paper");
        assert_eq!(
            status_paper["max_order_value_paise"].as_i64(),
            Some(srv.risk_config.max_order_value_paise)
        );
        assert!(status_paper["max_order_value_paise"].as_i64().unwrap_or(0) > 0);
        assert_eq!(status_paper["approval_ttl_secs"].as_u64(), Some(60));
        assert!(status_paper["approval_ready"].is_boolean());
        assert!(status_paper["live_order_workflow"]
            .as_str()
            .is_some_and(|s| s.contains("Paper mode") && s.contains("tapehelm")));

        // 2. Configured Approve mode with explicit cap & TTL: reports configured cap cleanly.
        let approve_gm = th_risk::GuardModeConfig {
            mode: th_risk::GuardMode::Approve,
            max_order_value_paise: Some(2_500_000),
            approval_ttl_secs: 45,
            expires_at_epoch_ms: None,
            revert_to_mode: th_risk::GuardMode::Paper,
            last_audit_note: None,
            updated_at_epoch_ms: 1_700_000_000_000,
        };
        let status_approve = srv.tool_check_risk_status_with_guard_mode(&approve_gm);
        assert_eq!(status_approve["guard_mode"], "approve");
        assert_eq!(
            status_approve["max_order_value_paise"].as_i64(),
            Some(2_500_000)
        );
        assert_eq!(status_approve["approval_ttl_secs"].as_u64(), Some(45));
        assert!(status_approve["live_order_workflow"]
            .as_str()
            .is_some_and(|s| s.contains("Approve mode") && s.contains("tapehelm kite")));
    }

    #[test]
    fn gex_regime_summary_handles_inverted_overhead_put_wall() {
        let summary = build_regime_summary(
            250_900_000,       // spot = 25090.00
            Some(251_297_900), // flip = 25129.79
            15_000_000,        // positive net GEX (Transitional regime)
            Some(252_000_000), // put_wall = 25200.00 (above Spot & Flip!)
            Some(253_000_000), // call_wall = 25300.00
        );
        assert!(
            !summary.contains("below Flip toward"),
            "must never claim 'below Flip toward' for an overhead put wall: {summary}"
        );
        assert!(
            summary.contains("Overhead Put OI"),
            "must label above-spot put wall as Overhead Put OI: {summary}"
        );
    }
}
