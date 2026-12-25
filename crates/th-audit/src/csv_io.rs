//! Multi-broker Tradebook CSV auto-detection & parser (Zerodha Console, Dhan, Fyers, Upstox).
//! Zero floats, zero chrono, UTF-8 BOM safe, exact integer civil timestamps.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use th_book::Segment;
use th_core::{Price, Qty, Side};
use th_kite::KiteTrade;
use thiserror::Error;

/// Auto-detected Indian broker CSV tradebook format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrokerCsvFormat {
    /// Zerodha Console EQ / F&O tradebook CSV.
    ZerodhaConsole,
    /// Dhan trade history CSV.
    Dhan,
    /// Fyers tradebook CSV.
    Fyers,
    /// Upstox tradebook CSV.
    Upstox,
}

impl BrokerCsvFormat {
    /// Returns the concise human-readable broker format label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ZerodhaConsole => "zerodha_console",
            Self::Dhan => "dhan",
            Self::Fyers => "fyers",
            Self::Upstox => "upstox",
        }
    }
}

/// Errors produced while ingesting trade fills or CSV tradebooks.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum AuditError {
    /// Filesystem I/O failure.
    #[error("audit io error: {0}")]
    Io(String),
    /// CSV format or header validation error.
    #[error("csv parse error: {0}")]
    Csv(String),
    /// Timestamp parsing failure.
    #[error("invalid timestamp '{0}'")]
    Timestamp(String),
    /// Price or quantity parsing failure.
    #[error("invalid numeric field '{0}': {1}")]
    Numeric(String, String),
}

/// Normalized trade execution fill ingested from Console CSV or live `th-kite`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditFill {
    /// Exchange trading symbol.
    pub symbol: String,
    /// Trade date in `YYYY-MM-DD`.
    pub trade_date: String,
    /// Exchange ticker (e.g., `NSE`, `NFO`).
    pub exchange: String,
    /// Statutory fee segment hint (`EQ`, `FO`, `CNC`, `MIS`, `FUT`, `OPT`, `OPTEX`).
    pub raw_segment: String,
    /// Buy or sell side.
    pub side: Side,
    /// Positive executed quantity.
    pub qty: Qty,
    /// Exact execution price (zero-float).
    pub price: Price,
    /// Exchange trade identifier.
    pub trade_id: String,
    /// Parent order identifier.
    pub order_id: String,
    /// Parsed execution timestamp in seconds since Unix epoch (deterministic civil conversion).
    pub ts_secs: i64,
    /// Minute of day (`0..1440`) derived from local execution timestamp.
    pub minute_of_day: u16,
    /// Hour of day (`0..24`).
    pub hour: u8,
}

impl AuditFill {
    /// Resolves the fee [`Segment`] for this fill (optionally overriding equity as intraday).
    #[must_use]
    pub fn resolve_segment(&self, equity_intraday: bool) -> Segment {
        resolve_segment_hint(&self.raw_segment, &self.exchange, &self.symbol, equity_intraday)
    }
}

/// Shared segment resolver handling exercised options (`OPTEX` / `EXERCISE`).
#[must_use]
pub(crate) fn resolve_segment_hint(
    raw_segment: &str,
    exchange: &str,
    symbol: &str,
    equity_intraday: bool,
) -> Segment {
    let seg = raw_segment.trim().to_ascii_uppercase();
    let sym = symbol.trim().to_ascii_uppercase();
    let exch = exchange.trim().to_ascii_uppercase();

    if seg == "OPTEX" || seg == "EXERCISE" || seg == "EXERCISED" || seg == "OPTIONS_EXERCISE" {
        return Segment::FnoOptionsExercise;
    }
    if seg == "OPT" || seg == "OPTIONS" {
        return Segment::FnoOptions;
    }
    if seg == "FUT" || seg == "FUTURES" {
        return Segment::FnoFutures;
    }
    if seg == "FO" || seg == "NFO" || seg == "BFO" || seg == "DERIVATIVES" || exch == "NFO" || exch == "BFO" {
        if sym.ends_with("CE") || sym.ends_with("PE") {
            return Segment::FnoOptions;
        }
        return Segment::FnoFutures;
    }
    if seg == "MIS" || seg == "INTRADAY" || equity_intraday {
        return Segment::EquityIntraday;
    }
    Segment::EquityDelivery
}

/// Converts a live [`KiteTrade`] into an [`AuditFill`].
pub fn from_kite_trade(trade: &KiteTrade) -> Result<AuditFill, AuditError> {
    let side = parse_side_token(&trade.transaction_type, 1)?;
    let (ts_secs, trade_date, minute_of_day, hour) = parse_timestamp(&trade.fill_timestamp)?;
    let qty = Qty::new_positive(trade.quantity)
        .map_err(|e| AuditError::Numeric("quantity".to_owned(), e.to_string()))?;

    Ok(AuditFill {
        symbol: trade.tradingsymbol.clone(),
        trade_date,
        exchange: trade.exchange.clone(),
        raw_segment: trade.product.clone(),
        side,
        qty,
        price: trade.average_price,
        trade_id: trade.trade_id.clone(),
        order_id: trade.order_id.clone(),
        ts_secs,
        minute_of_day,
        hour,
    })
}

/// Auto-detects broker CSV format and parses a tradebook file from disk.
pub fn parse_tradebook_csv(
    path: impl AsRef<Path>,
) -> Result<(BrokerCsvFormat, Vec<AuditFill>), AuditError> {
    let content = fs::read_to_string(path.as_ref()).map_err(|e| AuditError::Io(e.to_string()))?;
    parse_tradebook_csv_str(&content)
}

/// Auto-detects broker CSV format and parses a tradebook CSV from an in-memory string.
pub fn parse_tradebook_csv_str(
    content: &str,
) -> Result<(BrokerCsvFormat, Vec<AuditFill>), AuditError> {
    let mut lines = content.lines().filter(|l| !l.trim().is_empty());
    let Some(header_line) = lines.next() else {
        return Ok((BrokerCsvFormat::ZerodhaConsole, Vec::new()));
    };
    let header_line = header_line.trim_start_matches('\u{feff}');
    let header_cols = split_csv_line(header_line)?;
    let mut col_idx: HashMap<String, usize> = HashMap::new();
    for (idx, col) in header_cols.iter().enumerate() {
        col_idx.insert(normalize_header(col), idx);
    }

    let format = detect_broker_format(&col_idx);

    let find = |aliases: &[&str]| -> Option<usize> {
        for a in aliases {
            if let Some(&i) = col_idx.get(*a) {
                return Some(i);
            }
        }
        None
    };
    let req = |label: &str, aliases: &[&str]| -> Result<usize, AuditError> {
        find(aliases).ok_or_else(|| {
            AuditError::Csv(format!(
                "missing required column '{label}' for format '{}' (accepted: {})",
                format.as_str(),
                aliases.join(", ")
            ))
        })
    };

    let idx_symbol = req(
        "symbol",
        &["symbol", "name", "tradingsymbol", "trading_symbol", "scrip_name", "company_name", "instrument"],
    )?;
    let idx_type = req(
        "side",
        &["trade_type", "buy_sell", "side", "transaction_type", "action", "order_side"],
    )?;
    let idx_qty = req(
        "quantity",
        &["quantity", "qty", "traded_qty", "filled_qty", "executed_qty", "quantity_lot"],
    )?;
    let idx_price = req(
        "price",
        &["price", "trade_price", "traded_price", "average_price", "avg_price", "execution_price"],
    )?;
    let idx_exchange = find(&["exchange", "exch", "market"]);
    let idx_segment = find(&["segment", "product", "series", "order_type", "instrument_type"]);
    let idx_date = find(&["trade_date", "date", "order_date"]);
    let idx_time = find(&["time", "trade_time", "order_time", "exec_time"]);
    let idx_exec_time = find(&[
        "order_execution_time",
        "date_and_time",
        "date_time",
        "execution_time",
        "order_timestamp",
        "trade_timestamp",
        "timestamp",
    ])
    .or_else(|| {
        if idx_date.is_none() {
            idx_time
        } else {
            None
        }
    });
    let idx_trade_id = find(&["trade_id", "exchange_trade_id", "trade_no", "trade_number"]);
    let idx_order_id = find(&["order_id", "exchange_order_id", "order_no", "order_number", "fyers_order_id"]);

    if idx_exec_time.is_none() && idx_date.is_none() {
        return Err(AuditError::Csv(format!(
            "missing timestamp/date column for format '{}'",
            format.as_str()
        )));
    }

    let mut fills = Vec::new();
    for (line_no, line) in lines.enumerate() {
        let row_num = line_no + 2;
        let cols = split_csv_line(line)
            .map_err(|e| AuditError::Csv(format!("line {row_num}: {e}")))?;
        let get_opt = |i: Option<usize>| -> Option<&str> {
            i.and_then(|idx| cols.get(idx)).map(|s| s.trim())
        };
        let get_req = |i: usize, name: &str| -> Result<&str, AuditError> {
            cols.get(i)
                .map(|s| s.trim())
                .ok_or_else(|| AuditError::Csv(format!("line {row_num} missing column '{name}'")))
        };

        let side_raw = get_req(idx_type, "side")?;
        let side = parse_side_token(side_raw, row_num)?;

        let qty_raw = get_req(idx_qty, "quantity")?;
        let qty_i64 = parse_whole_qty(qty_raw)
            .map_err(|e| AuditError::Numeric("quantity".to_owned(), e))?;
        let qty = Qty::new_positive(qty_i64)
            .map_err(|e| AuditError::Numeric("quantity".to_owned(), e.to_string()))?;

        let price = Price::from_decimal_str(get_req(idx_price, "price")?)
            .map_err(|e| AuditError::Numeric("price".to_owned(), e.to_string()))?;

        let (ts_secs, parsed_date, minute_of_day, hour) = if let Some(exec_raw) = get_opt(idx_exec_time).filter(|s| !s.is_empty()) {
            parse_timestamp(exec_raw)?
        } else {
            let d = get_opt(idx_date).unwrap_or("");
            let t = get_opt(idx_time).filter(|s| !s.is_empty()).unwrap_or("09:15:00");
            parse_timestamp(&format!("{d} {t}"))?
        };

        let trade_date = match get_opt(idx_date).filter(|s| !s.is_empty()) {
            Some(d) => normalize_date_str(d).unwrap_or_else(|| parsed_date.clone()),
            None => parsed_date,
        };

        let symbol = get_req(idx_symbol, "symbol")?.to_owned();
        let exchange = get_opt(idx_exchange)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| infer_exchange(&symbol))
            .to_owned();
        let raw_segment_owned = if side_raw.eq_ignore_ascii_case("exercise")
            || side_raw.eq_ignore_ascii_case("exercised")
        {
            "OPTEX".to_owned()
        } else {
            get_opt(idx_segment).unwrap_or("").to_owned()
        };

        fills.push(AuditFill {
            symbol,
            trade_date,
            exchange,
            raw_segment: raw_segment_owned,
            side,
            qty,
            price,
            trade_id: get_opt(idx_trade_id)
                .filter(|s| !s.is_empty())
                .map_or_else(|| format!("T-{row_num}"), str::to_owned),
            order_id: get_opt(idx_order_id)
                .filter(|s| !s.is_empty())
                .map_or_else(|| format!("O-{row_num}"), str::to_owned),
            ts_secs,
            minute_of_day,
            hour,
        });
    }

    Ok((format, fills))
}

/// Parses a single Zerodha Console (or auto-detected broker) Tradebook CSV file.
pub fn parse_console_csv(path: impl AsRef<Path>) -> Result<Vec<AuditFill>, AuditError> {
    Ok(parse_tradebook_csv(path)?.1)
}

/// Parses Tradebook CSV content from an in-memory string (auto-detecting broker format).
pub fn parse_console_csv_str(content: &str) -> Result<Vec<AuditFill>, AuditError> {
    Ok(parse_tradebook_csv_str(content)?.1)
}

fn normalize_header(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut last_us = false;
    for ch in raw.trim().to_ascii_lowercase().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
            last_us = false;
        } else if ch == '&' {
            if !last_us && !out.is_empty() {
                out.push('_');
            }
            out.push_str("and_");
            last_us = true;
        } else if !last_us && !out.is_empty() {
            out.push('_');
            last_us = true;
        }
    }
    while out.ends_with('_') {
        let _ = out.pop();
    }
    out
}

fn detect_broker_format(cols: &HashMap<String, usize>) -> BrokerCsvFormat {
    if cols.contains_key("order_execution_time") && cols.contains_key("trade_type") {
        return BrokerCsvFormat::ZerodhaConsole;
    }
    if cols.contains_key("fytoken")
        || cols.contains_key("fyers_order_id")
        || (cols.contains_key("traded_qty") && (cols.contains_key("date_and_time") || cols.contains_key("date_time")))
    {
        return BrokerCsvFormat::Fyers;
    }
    if cols.contains_key("scrip_code")
        || cols.contains_key("company_name")
        || (cols.contains_key("isin") && cols.contains_key("trade_time") && cols.contains_key("side"))
    {
        return BrokerCsvFormat::Upstox;
    }
    if cols.contains_key("buy_sell") && (cols.contains_key("trade_price") || cols.contains_key("traded_price") || cols.contains_key("name")) {
        return BrokerCsvFormat::Dhan;
    }
    if cols.contains_key("traded_qty") || cols.contains_key("date_and_time") {
        return BrokerCsvFormat::Fyers;
    }
    if cols.contains_key("trade_time") || cols.contains_key("order_timestamp") {
        return BrokerCsvFormat::Upstox;
    }
    BrokerCsvFormat::ZerodhaConsole
}

fn parse_side_token(raw: &str, row_num: usize) -> Result<Side, AuditError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "buy" | "b" => Ok(Side::Buy),
        "sell" | "s" | "exercise" | "exercised" => Ok(Side::Sell),
        other => Err(AuditError::Csv(format!(
            "line {row_num} invalid trade side '{other}'"
        ))),
    }
}

fn infer_exchange(symbol: &str) -> &'static str {
    let s = symbol.trim().to_ascii_uppercase();
    if s.ends_with("CE") || s.ends_with("PE") || s.contains("FUT") {
        "NFO"
    } else {
        "NSE"
    }
}

fn parse_whole_qty(raw: &str) -> Result<i64, String> {
    let trimmed = raw.trim();
    if let Some((int_part, frac)) = trimmed.split_once('.') {
        if !frac.bytes().all(|b| b == b'0') {
            return Err(format!("fractional quantity not supported: '{raw}'"));
        }
        return int_part
            .parse::<i64>()
            .map_err(|_| format!("invalid integer quantity '{raw}'"));
    }
    trimmed
        .parse::<i64>()
        .map_err(|_| format!("invalid integer quantity '{raw}'"))
}

fn split_csv_line(line: &str) -> Result<Vec<String>, AuditError> {
    let mut fields = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();

    while let Some(ch) = chars.next() {
        match ch {
            '"' => {
                if in_quotes && chars.peek() == Some(&'"') {
                    let _ = chars.next();
                    cur.push('"');
                } else {
                    in_quotes = !in_quotes;
                }
            }
            ',' if !in_quotes => {
                fields.push(std::mem::take(&mut cur));
            }
            _ => cur.push(ch),
        }
    }
    if in_quotes {
        return Err(AuditError::Csv("unterminated quoted field".to_owned()));
    }
    fields.push(cur);
    Ok(fields)
}

fn parse_ymd(date_part: &str) -> Option<(i64, u32, u32)> {
    let sep = if date_part.contains('-') {
        '-'
    } else if date_part.contains('/') {
        '/'
    } else {
        return None;
    };
    let mut it = date_part.split(sep);
    let a = it.next()?;
    let b = it.next()?;
    let c = it.next()?;
    if it.next().is_some() {
        return None;
    }
    if a.len() == 4 {
        // YYYY-MM-DD or YYYY/MM/DD
        Some((a.parse().ok()?, b.parse().ok()?, c.parse().ok()?))
    } else if c.len() == 4 {
        // DD-MM-YYYY or DD/MM/YYYY
        Some((c.parse().ok()?, b.parse().ok()?, a.parse().ok()?))
    } else {
        None
    }
}

fn normalize_date_str(raw: &str) -> Option<String> {
    let (y, m, d) = parse_ymd(raw.trim())?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    Some(format!("{y:04}-{m:02}-{d:02}"))
}

/// Parses `YYYY-MM-DD HH:MM:SS`, ISO-8601 `YYYY-MM-DDTHH:MM:SS[Z|+05:30]`,
/// `DD-MM-YYYY HH:MM:SS`, or `DD/MM/YYYY HH:MM[:SS]` into `(epoch_secs, date, minute_of_day, hour)`.
pub fn parse_timestamp(raw: &str) -> Result<(i64, String, u16, u8), AuditError> {
    let s = raw.trim();
    let (date_part, time_part) = s
        .split_once('T')
        .or_else(|| s.split_once(' '))
        .unwrap_or((s, "09:15:00"));
    let time_clean = time_part
        .trim_end_matches('Z')
        .split('+')
        .next()
        .unwrap_or(time_part)
        .split('.')
        .next()
        .unwrap_or(time_part);

    let (year, month, day) =
        parse_ymd(date_part).ok_or_else(|| AuditError::Timestamp(s.to_owned()))?;

    let mut t_it = time_clean.split(':');
    let hour: u8 = t_it
        .next()
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| AuditError::Timestamp(s.to_owned()))?;
    let minute: u8 = t_it
        .next()
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| AuditError::Timestamp(s.to_owned()))?;
    let second: u8 = t_it
        .next()
        .map_or(Some(0), |v| v.parse().ok())
        .ok_or_else(|| AuditError::Timestamp(s.to_owned()))?;

    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return Err(AuditError::Timestamp(s.to_owned()));
    }

    let days = days_from_civil(year, month, day);
    let secs = days * 86_400 + i64::from(hour) * 3_600 + i64::from(minute) * 60 + i64::from(second);
    let minute_of_day = u16::from(hour) * 60 + u16::from(minute);
    Ok((
        secs,
        format!("{year:04}-{month:02}-{day:02}"),
        minute_of_day,
        hour,
    ))
}

/// Howard Hinnant's civil-from-days inverse (exact integer calendar arithmetic).
const fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let year = if m <= 2 { y - 1 } else { y };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = (year - era * 400) as u64;
    let mp = m as u64;
    let doy = (153 * (if mp > 2 { mp - 3 } else { mp + 9 }) + 2) / 5 + d as u64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}
