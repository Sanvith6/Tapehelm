//! Newline-delimited stdio JSON-RPC 2.0 MCP server locked to safe modes.

use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use th_audit::{from_kite_trade, parse_console_csv, run_audit, AuditConfig};
use th_book::{L2Matcher, PaperLedger, Segment};
use th_core::{
    Clock, ExecutionMode, InstrumentToken, OrderIntent, OrderType, Price, Product, Qty,
    RiskVerdict, SystemClock,
};
use th_kite::{parse_exchange, parse_product, parse_side, validate_param, KiteAdapter};
use th_risk::{PortfolioSnapshot, RiskConfig, RiskKernel};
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

/// Safe synchronous MCP server exposing read-only telemetry and paper simulation.
pub struct McpServer {
    mode: ExecutionMode,
    kite: KiteAdapter,
    risk: RiskKernel,
    matcher: L2Matcher,
    ledger: PaperLedger,
    symbols_by_token: BTreeMap<InstrumentToken, String>,
    marks: BTreeMap<InstrumentToken, Price>,
    clock: SystemClock,
    order_seq: u64,
}

impl McpServer {
    /// Constructs a new safe MCP server locked to `ReadOnly` or `PaperOnly`.
    pub fn new(mode: ExecutionMode, kite: KiteAdapter) -> Result<Self, McpError> {
        if !matches!(mode, ExecutionMode::ReadOnly | ExecutionMode::PaperOnly) {
            return Err(McpError::UnsupportedMode(mode));
        }
        let risk = RiskKernel::new(RiskConfig {
            mode,
            ..Default::default()
        });
        Ok(Self {
            mode,
            kite,
            risk,
            matcher: L2Matcher::new(),
            ledger: PaperLedger::new(100_000_000), // ₹10,00,000 paper capital
            symbols_by_token: BTreeMap::new(),
            marks: BTreeMap::new(),
            clock: SystemClock,
            order_seq: 0,
        })
    }

    /// Runs the newline-delimited JSON-RPC 2.0 loop until EOF (enforcing [`MAX_MCP_LINE_BYTES`]).
    pub fn serve_stdio<R: BufRead, W: Write>(&mut self, mut reader: R, mut writer: W) -> Result<(), McpError> {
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
                    let encoded = serde_json::to_string(&resp)
                        .map_err(|e| McpError::Io(e.to_string()))?;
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
                return Some(json_err(id_val, -32601, &format!("method not found: {other}")));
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
            "get_session_health" => self
                .kite
                .doctor(true)
                .and_then(|d| serde_json::to_value(d).map_err(|e| th_kite::KiteError::Parse(e.to_string())))
                .map_err(|e| e.to_string()),
            "get_portfolio_holdings" => self.kite.portfolio_holdings().map_err(|e| e.to_string()),
            "get_portfolio_positions" => self.kite.portfolio_positions().map_err(|e| e.to_string()),
            "get_margins" => self.kite.user_margins().map_err(|e| e.to_string()),
            "get_quote" => self.tool_get_quote(&args),
            "run_trade_audit" => self.tool_run_trade_audit(&args),
            "get_paper_portfolio" => Ok(self.paper_portfolio_json()),
            "simulate_paper_order" => self.tool_simulate_paper_order(&args),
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

    fn tool_run_trade_audit(&self, args: &Value) -> Result<Value, String> {
        let mut fills = Vec::new();
        if let Some(paths) = args.get("csv_paths").and_then(Value::as_array) {
            for p in paths {
                let path = p
                    .as_str()
                    .ok_or_else(|| "csv_paths entries must be strings".to_owned())?;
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

    fn tool_simulate_paper_order(&mut self, args: &Value) -> Result<Value, String> {
        if !matches!(self.mode, ExecutionMode::PaperOnly) {
            return Err("simulate_paper_order blocked in ReadOnly mode".to_owned());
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
            .get("quantity")
            .and_then(Value::as_i64)
            .ok_or_else(|| "missing required integer parameter 'quantity'".to_owned())?;
        let qty = Qty::new_positive(qty_raw).map_err(|e| e.to_string())?;

        let exchange = parse_exchange(exchange_raw).map_err(|e| e.to_string())?;
        let side = parse_side(side_raw).map_err(|e| e.to_string())?;
        let product = parse_product(product_raw).map_err(|e| e.to_string())?;

        let (order_type, limit_price) = match args.get("limit_price") {
            Some(Value::Null) | None => (OrderType::Market, None),
            Some(v) => {
                let p = th_kite::parse_json_price(v).map_err(|e| e.to_string())?;
                (OrderType::Limit, Some(p))
            }
        };

        // Fetch 5-level L2 quote via read-only `market quote` — NEVER live `orders place --confirm`.
        let quote_key = format!("{}:{symbol}", exchange.as_str());
        let tick = self.kite.market_quote(&quote_key).map_err(|e| e.to_string())?;
        let token = tick.instrument_token;
        self.marks.insert(token, tick.last_price);
        self.symbols_by_token.insert(token, symbol.to_owned());
        self.matcher.update_tick(tick);

        self.order_seq = self.order_seq.saturating_add(1);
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
            trigger_price: None,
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
            return Ok(json!({
                "status": "blocked",
                "client_order_id": client_order_id,
                "rule": rule,
                "reason": reason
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

        Ok(json!({
            "status": "simulated",
            "dry_run": true,
            "client_order_id": client_order_id,
            "filled_qty": match_res.filled_qty.raw(),
            "remaining_qty": match_res.remaining_qty.raw(),
            "avg_fill_price": match_res.avg_fill_price.map(|p| p.to_string()),
            "slippage_raw": match_res.slippage_raw,
            "fees_paise": match_res.fees.total_paise,
            "portfolio": self.paper_portfolio_json()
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
        json!({
            "cash_paise": self.ledger.cash_paise(),
            "realized_pnl_paise": self.ledger.realized_pnl_paise(),
            "unrealized_mtm_paise": self.ledger.unrealized_mtm_paise(&self.marks),
            "fees_paid_paise": self.ledger.fees_paid_paise(),
            "equity_paise": self.ledger.equity_paise(&self.marks),
            "positions": positions
        })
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
        { "name": "get_session_health", "description": "Read-only kite-cli doctor check.", "inputSchema": { "type": "object", "properties": {} } },
        { "name": "get_portfolio_holdings", "description": "Read-only holdings.", "inputSchema": { "type": "object", "properties": {} } },
        { "name": "get_portfolio_positions", "description": "Read-only positions.", "inputSchema": { "type": "object", "properties": {} } },
        { "name": "get_margins", "description": "Read-only margins.", "inputSchema": { "type": "object", "properties": {} } },
        { "name": "get_quote", "description": "Read-only 5-level L2 quote.", "inputSchema": { "type": "object", "required": ["symbol"], "properties": { "symbol": { "type": "string" } } } },
        { "name": "run_trade_audit", "description": "Read-only FIFO counterfactual trade autopsy.", "inputSchema": { "type": "object", "properties": { "csv_paths": { "type": "array", "items": { "type": "string" } } } } },
        { "name": "get_paper_portfolio", "description": "Current paper ledger state.", "inputSchema": { "type": "object", "properties": {} } },
        { "name": "simulate_paper_order", "description": "Risk-checked offline paper order simulated against 5-level L2 depth (never live).", "inputSchema": { "type": "object", "required": ["symbol", "side", "quantity"], "properties": { "exchange": { "type": "string" }, "symbol": { "type": "string" }, "side": { "type": "string" }, "product": { "type": "string" }, "quantity": { "type": "integer" }, "limit_price": { "type": "string" }, "client_order_id": { "type": "string" } } } }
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
        assert_eq!(lines[1]["result"]["serverInfo"]["name"], "tapehelm");
    }
}
