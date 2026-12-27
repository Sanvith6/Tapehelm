//! Newline-delimited stdio JSON-RPC 2.0 MCP server locked to safe modes.
//!
//! Exposes zero-OAuth local market telemetry, Black-76 GEX regime analysis, guarded L2
//! paper execution (with resting orders), and deterministic integer-math tradebook forensics.

use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, Write};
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
use th_risk::{is_sensitive_credential_path, PortfolioSnapshot, RiskConfig, RiskKernel};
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
        serde_json::to_value(tick).map_err(|e| e.to_string())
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
        json!({
            "mode": format!("{:?}", self.mode),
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
        let client_order_id = args
            .get("client_order_id")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("paper-{:06}", self.order_seq));
        validate_param("client_order_id", &client_order_id).map_err(|e| e.to_string())?;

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
                "order_id": order_id,
                "client_order_id": client_order_id,
                "order_type": order_type_label,
                "filled_qty": 0,
                "remaining_qty": qty.raw(),
                "trigger_price": eff_trigger.map(|p| p.to_string()),
                "limit_price": limit_price.map(|p| p.to_string()),
                "portfolio": self.paper_portfolio_json()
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
            "order_id": order_id,
            "client_order_id": client_order_id,
            "filled_qty": match_res.filled_qty.raw(),
            "remaining_qty": match_res.remaining_qty.raw(),
            "avg_fill_price": match_res.avg_fill_price.map(|p| p.to_string()),
            "slippage_raw": match_res.slippage_raw,
            "fees_paise": match_res.fees.total_paise,
            "portfolio": self.paper_portfolio_json()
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
        let idx = self
            .open_orders
            .iter()
            .position(|o| o.order_id == target_id || o.client_order_id == target_id)
            .ok_or_else(|| format!("resting paper order '{target_id}' not found"))?;
        let removed = self.open_orders.remove(idx);
        Ok(json!({
            "status": "cancelled",
            "order_id": removed.order_id,
            "client_order_id": removed.client_order_id,
            "symbol": removed.symbol
        }))
    }

    fn paper_portfolio_json(&self) -> Value {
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

fn build_regime_summary(
    spot_e4: i64,
    flip_e4: Option<i64>,
    net_gex_inr: i64,
    put_wall_e4: Option<i64>,
    call_wall_e4: Option<i64>,
) -> String {
    let net_str = format_compact_inr_i128(i128::from(net_gex_inr));
    let sup = put_wall_e4.map(|p| p / 10_000);
    let res = call_wall_e4.map(|p| p / 10_000);
    match flip_e4 {
        None if net_gex_inr >= 0 => format!(
            "Long Gamma ({net_str}): Single-signed positive dealer gamma (Support {:?}, Resistance {:?}).",
            sup, res
        ),
        None => format!(
            "Short Gamma ({net_str}): Single-signed negative dealer gamma (Support {:?}, Resistance {:?}).",
            sup, res
        ),
        Some(f) if net_gex_inr >= 0 && spot_e4 >= f => format!(
            "Long Gamma ({net_str}): Spot above {} Flip — range-bound regime between Support {:?} and Resistance {:?}.",
            f / 10_000,
            sup,
            res
        ),
        Some(f) if net_gex_inr >= 0 => format!(
            "Transitional Gamma ({net_str} net, Spot below {} Flip): Wider swings below Flip toward Support {:?}; reclaiming above {} stabilizes.",
            f / 10_000,
            sup,
            f / 10_000
        ),
        Some(f) if spot_e4 < f => format!(
            "Short Gamma ({net_str}): Spot below {} Flip — dealers amplify directional moves between Support {:?} and Resistance {:?}.",
            f / 10_000,
            sup,
            res
        ),
        Some(f) => format!(
            "Short Gamma ({net_str}): Short gamma exposure near {} Flip — watch for wider swings beyond Support {:?} / Resistance {:?}.",
            f / 10_000,
            sup,
            res
        ),
    }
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
        { "name": "paper_place_order", "description": "Risk-checked offline paper order (MARKET/LIMIT/SL/SL-M/TRAILING_SL) simulated against 5-level L2 depth (never live).", "inputSchema": { "type": "object", "required": ["symbol", "side", "qty"], "properties": { "exchange": { "type": "string" }, "symbol": { "type": "string" }, "side": { "type": "string" }, "qty": { "type": "integer" }, "order_type": { "type": "string" }, "product": { "type": "string" }, "price": { "type": "string" }, "trigger_price": { "type": "string" }, "trailing_offset": { "type": "string" }, "thesis_note": { "type": "string" }, "client_order_id": { "type": "string" } } } },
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
        { "name": "simulate_paper_order", "description": "Alias for paper_place_order.", "inputSchema": { "type": "object", "required": ["symbol", "side", "quantity"], "properties": { "exchange": { "type": "string" }, "symbol": { "type": "string" }, "side": { "type": "string" }, "product": { "type": "string" }, "quantity": { "type": "integer" }, "limit_price": { "type": "string" }, "client_order_id": { "type": "string" } } } }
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
}
