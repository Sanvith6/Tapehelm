//! Zerodha Console Tradebook CSV parser and timestamp utilities (zero floats, zero chrono).

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use th_book::Segment;
use th_core::{Price, Qty, Side};
use th_kite::KiteTrade;
use thiserror::Error;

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
    /// Statutory fee segment hint (`EQ`, `FO`, `CNC`, `MIS`, `FUT`, `OPT`).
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
        let seg = self.raw_segment.trim().to_ascii_uppercase();
        let sym = self.symbol.trim().to_ascii_uppercase();
        let exch = self.exchange.trim().to_ascii_uppercase();

        if seg == "OPT" || seg == "OPTIONS" {
            return Segment::FnoOptions;
        }
        if seg == "FUT" || seg == "FUTURES" {
            return Segment::FnoFutures;
        }
        if seg == "FO" || seg == "NFO" || seg == "BFO" || exch == "NFO" || exch == "BFO" {
            if sym.ends_with("CE") || sym.ends_with("PE") {
                return Segment::FnoOptions;
            }
            return Segment::FnoFutures;
        }
        if seg == "MIS" || equity_intraday {
            return Segment::EquityIntraday;
        }
        Segment::EquityDelivery
    }
}

/// Converts a live [`KiteTrade`] into an [`AuditFill`].
pub fn from_kite_trade(trade: &KiteTrade) -> Result<AuditFill, AuditError> {
    let side = match trade.transaction_type.trim().to_ascii_uppercase().as_str() {
        "BUY" => Side::Buy,
        "SELL" => Side::Sell,
        other => return Err(AuditError::Csv(format!("invalid transaction_type '{other}'"))),
    };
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

/// Parses a single Zerodha Console Tradebook CSV file into [`AuditFill`] records.
pub fn parse_console_csv(path: impl AsRef<Path>) -> Result<Vec<AuditFill>, AuditError> {
    let content =
        fs::read_to_string(path.as_ref()).map_err(|e| AuditError::Io(e.to_string()))?;
    parse_console_csv_str(&content)
}

/// Parses Zerodha Console Tradebook CSV content from an in-memory string.
pub fn parse_console_csv_str(content: &str) -> Result<Vec<AuditFill>, AuditError> {
    let mut lines = content.lines().filter(|l| !l.trim().is_empty());
    let Some(header_line) = lines.next() else {
        return Ok(Vec::new());
    };
    let header_line = header_line.trim_start_matches('\u{feff}');
    let header_cols = split_csv_line(header_line)?;
    let mut col_idx: HashMap<String, usize> = HashMap::new();
    for (idx, col) in header_cols.iter().enumerate() {
        col_idx.insert(col.trim().to_ascii_lowercase(), idx);
    }

    let req = |name: &str| -> Result<usize, AuditError> {
        col_idx
            .get(name)
            .copied()
            .ok_or_else(|| AuditError::Csv(format!("missing required CSV column '{name}'")))
    };

    let idx_symbol = req("symbol")?;
    let idx_date = req("trade_date")?;
    let idx_exchange = req("exchange")?;
    let idx_segment = req("segment")?;
    let idx_type = req("trade_type")?;
    let idx_qty = req("quantity")?;
    let idx_price = req("price")?;
    let idx_trade_id = req("trade_id")?;
    let idx_order_id = req("order_id")?;
    let idx_exec_time = req("order_execution_time")?;

    let mut fills = Vec::new();
    for (line_no, line) in lines.enumerate() {
        let cols = split_csv_line(line)
            .map_err(|e| AuditError::Csv(format!("line {}: {e}", line_no + 2)))?;
        let get = |i: usize, name: &str| -> Result<&str, AuditError> {
            cols.get(i)
                .map(|s| s.trim())
                .ok_or_else(|| AuditError::Csv(format!("line {} missing column '{name}'", line_no + 2)))
        };

        let side = match get(idx_type, "trade_type")?.to_ascii_lowercase().as_str() {
            "buy" => Side::Buy,
            "sell" => Side::Sell,
            other => {
                return Err(AuditError::Csv(format!(
                    "line {} invalid trade_type '{other}'",
                    line_no + 2
                )));
            }
        };

        let qty_raw = get(idx_qty, "quantity")?;
        let qty_i64 = parse_whole_qty(qty_raw)
            .map_err(|e| AuditError::Numeric("quantity".to_owned(), e))?;
        let qty = Qty::new_positive(qty_i64)
            .map_err(|e| AuditError::Numeric("quantity".to_owned(), e.to_string()))?;

        let price = Price::from_decimal_str(get(idx_price, "price")?)
            .map_err(|e| AuditError::Numeric("price".to_owned(), e.to_string()))?;

        let exec_raw = get(idx_exec_time, "order_execution_time")?;
        let (ts_secs, parsed_date, minute_of_day, hour) = parse_timestamp(exec_raw)?;
        let csv_date = get(idx_date, "trade_date")?;
        let trade_date = if csv_date.is_empty() {
            parsed_date
        } else {
            csv_date.to_owned()
        };

        fills.push(AuditFill {
            symbol: get(idx_symbol, "symbol")?.to_owned(),
            trade_date,
            exchange: get(idx_exchange, "exchange")?.to_owned(),
            raw_segment: get(idx_segment, "segment")?.to_owned(),
            side,
            qty,
            price,
            trade_id: get(idx_trade_id, "trade_id")?.to_owned(),
            order_id: get(idx_order_id, "order_id")?.to_owned(),
            ts_secs,
            minute_of_day,
            hour,
        });
    }

    Ok(fills)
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

/// Parses `YYYY-MM-DD HH:MM:SS` or `YYYY-MM-DDTHH:MM:SS` into `(epoch_secs, date, minute_of_day, hour)`.
pub fn parse_timestamp(raw: &str) -> Result<(i64, String, u16, u8), AuditError> {
    let s = raw.trim();
    let (date_part, time_part) = s
        .split_once('T')
        .or_else(|| s.split_once(' '))
        .ok_or_else(|| AuditError::Timestamp(s.to_owned()))?;
    let time_clean = time_part
        .trim_end_matches('Z')
        .split('+')
        .next()
        .unwrap_or(time_part);

    let mut d_it = date_part.split('-');
    let year: i64 = d_it
        .next()
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| AuditError::Timestamp(s.to_owned()))?;
    let month: u32 = d_it
        .next()
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| AuditError::Timestamp(s.to_owned()))?;
    let day: u32 = d_it
        .next()
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| AuditError::Timestamp(s.to_owned()))?;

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
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| AuditError::Timestamp(s.to_owned()))?;

    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 59 {
        return Err(AuditError::Timestamp(s.to_owned()));
    }

    let days = days_from_civil(year, month, day);
    let secs = days * 86_400 + i64::from(hour) * 3_600 + i64::from(minute) * 60 + i64::from(second);
    let minute_of_day = u16::from(hour) * 60 + u16::from(minute);
    Ok((secs, format!("{year:04}-{month:02}-{day:02}"), minute_of_day, hour))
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
