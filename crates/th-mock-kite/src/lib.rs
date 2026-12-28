//! Wire-compatible offline fake `kite` CLI engine matching `zerodha/kite-cli` v0.2.9.

use serde_json::{json, Map, Value};
use std::time::Duration;
use th_core::Price;

/// Exit code for successful command completion, dry-run preview, or empty result.
pub const EXIT_OK: i32 = 0;
/// Exit code for runtime/API errors (structured JSON error envelope on stdout).
pub const EXIT_API_ERROR: i32 = 1;
/// Exit code for CLI usage errors (plain text on stderr, even with `--json`).
pub const EXIT_USAGE: i32 = 2;
/// Exit code for the CI confirm tripwire (`MOCK_KITE_CONFIRM_TRIPWIRE=1` + `--confirm` without `--dry-run`).
pub const EXIT_CONFIRM_TRIPWIRE: i32 = 99;

/// Reported mock CLI version string.
pub const MOCK_CLI_VERSION: &str = "0.2.9-mock";

/// Outcome produced by executing a single `mock-kite` CLI invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliOutput {
    /// Process exit code.
    pub exit_code: i32,
    /// Exact stdout payload.
    pub stdout: String,
    /// Exact stderr payload.
    pub stderr: String,
}

impl CliOutput {
    fn ok(stdout: String) -> Self {
        Self {
            exit_code: EXIT_OK,
            stdout,
            stderr: String::new(),
        }
    }

    fn api_error(error_type: &str, message: &str) -> Self {
        let body = json!({
            "ok": false,
            "error": {
                "type": error_type,
                "message": message
            }
        });
        Self {
            exit_code: EXIT_API_ERROR,
            stdout: format!("{body}\n"),
            stderr: String::new(),
        }
    }

    fn usage_error(message: impl Into<String>) -> Self {
        Self {
            exit_code: EXIT_USAGE,
            stdout: String::new(),
            stderr: format!("{}\n", message.into()),
        }
    }

    fn tripwire(command: &str) -> Self {
        Self {
            exit_code: EXIT_CONFIRM_TRIPWIRE,
            stdout: String::new(),
            stderr: format!(
                "TRIPWIRE: --confirm without --dry-run blocked on `{command}` (MOCK_KITE_CONFIRM_TRIPWIRE=1)\n"
            ),
        }
    }
}

/// Fault injection modes controlled by `MOCK_KITE_FAIL_MODE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailMode {
    /// Normal deterministic offline behavior.
    None,
    /// Simulate missing/unauthenticated session (exit 1, `MissingSession`).
    MissingSession,
    /// Simulate `kite-cli` v0.2.10 generic `Error` with `"Session expired"` message.
    SessionExpired,
    /// Simulate Cloudflare block page/challenge (exit 1, `CloudflareBlocked`).
    Cloudflare,
    /// Simulate API rate limiting (exit 1, `TooManyRequests`).
    RateLimit,
    /// Emit truncated invalid JSON on stdout with exit code 0.
    MalformedJson,
    /// Emit valid JSON on stdout plus warning noise on stderr.
    StderrNoise,
    /// Simulate generic upstream error (exit 1, `UpstreamError`).
    NonZeroExit,
    /// Simulate slow timeout and exit 1 (`Timeout`).
    Timeout,
}

impl FailMode {
    /// Parses `MOCK_KITE_FAIL_MODE` value; unknown non-empty values return an error.
    pub fn parse(raw: Option<&str>) -> Result<Self, String> {
        match raw.map(str::trim).unwrap_or("") {
            "" | "none" => Ok(Self::None),
            "missing_session" => Ok(Self::MissingSession),
            "session_expired" => Ok(Self::SessionExpired),
            "cloudflare" => Ok(Self::Cloudflare),
            "rate_limit" => Ok(Self::RateLimit),
            "malformed_json" => Ok(Self::MalformedJson),
            "stderr_noise" => Ok(Self::StderrNoise),
            "nonzero_exit" => Ok(Self::NonZeroExit),
            "timeout" => Ok(Self::Timeout),
            other => Err(format!("unknown MOCK_KITE_FAIL_MODE value: {other}")),
        }
    }
}

/// Parsed CLI configuration passed to [`run_cli_with_options`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunOptions {
    /// Fault injection mode.
    pub fail_mode: FailMode,
    /// Whether `MOCK_KITE_CONFIRM_TRIPWIRE=1` is active.
    pub confirm_tripwire: bool,
    /// Sleep duration in milliseconds when `fail_mode == FailMode::Timeout`.
    pub timeout_sleep_ms: u64,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self {
            fail_mode: FailMode::None,
            confirm_tripwire: false,
            timeout_sleep_ms: 100,
        }
    }
}

/// Executes `mock-kite` against `args` (excluding `argv[0]`) with explicit [`RunOptions`].
pub fn run_cli_with_options(args: &[String], opts: RunOptions) -> CliOutput {
    match opts.fail_mode {
        FailMode::Timeout => {
            std::thread::sleep(Duration::from_millis(opts.timeout_sleep_ms.min(5_000)));
            return CliOutput::api_error("Timeout", "mock-kite injected request timeout");
        }
        FailMode::MissingSession => {
            return CliOutput::api_error(
                "MissingSession",
                "no active Kite session; run `kite auth login`",
            );
        }
        FailMode::SessionExpired => {
            return CliOutput::api_error(
                "Error",
                "Session expired; run `kite auth login`",
            );
        }
        FailMode::Cloudflare => {
            return CliOutput::api_error(
                "CloudflareBlocked",
                "request blocked by Cloudflare challenge",
            );
        }
        FailMode::RateLimit => {
            return CliOutput::api_error(
                "TooManyRequests",
                "rate limit exceeded; retry after backoff",
            );
        }
        FailMode::NonZeroExit => {
            return CliOutput::api_error("UpstreamError", "mock-kite injected upstream 503");
        }
        FailMode::None | FailMode::MalformedJson | FailMode::StderrNoise => {}
    }

    let mut json_mode = false;
    let mut confirm = false;
    let mut dry_run_flag = false;
    let mut no_live = false;
    let mut upgrade_check = false;
    let mut include_oi = false;
    let mut continuous = false;
    let mut version_flag = false;
    let mut help_flag = false;
    let mut token_flags: Vec<String> = Vec::new();
    let mut positional: Vec<&str> = Vec::new();
    let mut flags: Map<String, Value> = Map::new();

    let mut i = 0;
    while i < args.len() {
        let tok = args[i].as_str();
        match tok {
            "--json" => json_mode = true,
            "--no-color" => {}
            "--confirm" => confirm = true,
            "--dry-run" => dry_run_flag = true,
            "--no-live" => no_live = true,
            "--mtf" => {}
            "--check" => upgrade_check = true,
            "--oi" => include_oi = true,
            "--continuous" => continuous = true,
            "--token" => {
                let Some(val) = args.get(i + 1) else {
                    return CliOutput::usage_error("error: missing value for flag --token");
                };
                token_flags.push(val.clone());
                i += 1;
            }
            "--version" | "-v" => version_flag = true,
            "--help" | "-h" => help_flag = true,
            flag if flag.starts_with("--") => {
                let key = flag.trim_start_matches("--");
                let Some(val) = args.get(i + 1) else {
                    return CliOutput::usage_error(format!("error: missing value for flag {flag}"));
                };
                flags.insert(key.to_owned(), Value::String(val.clone()));
                i += 1;
            }
            pos => positional.push(pos),
        }
        i += 1;
    }

    if help_flag {
        return CliOutput::ok(
            "mock-kite: offline Zerodha kite-cli v0.2.9 compatible test harness\n".to_owned(),
        );
    }
    if version_flag {
        return apply_post_fault(CliOutput::ok(format!("kite {MOCK_CLI_VERSION}\n")), opts.fail_mode);
    }

    // `--dry-run` strictly overrides `--confirm` when both flags are present.
    let effective_confirm = confirm && !dry_run_flag;
    let output = match positional.as_slice() {
        ["doctor"] => {
            CliOutput::ok(format!(
                "{}\n",
                json!({
                    "ok": true,
                    "version": MOCK_CLI_VERSION,
                    "api": {
                        "checked": !no_live,
                        "endpoint": "/user/margins",
                        "ok": true
                    },
                    "auth": {
                        "access_token": { "present": true, "value": "mock...redacted" },
                        "api_key": "kitecli",
                        "user_id": { "present": true, "value": "AB1234" }
                    },
                    "config": { "exists": true, "path": "mock-config.json" },
                    "session": {
                        "authenticated": true,
                        "user_id": "AB1234"
                    }
                })
            ))
        }
        ["upgrade"] if upgrade_check => CliOutput::ok(format!(
            "{}\n",
            json!({
                "current_version": "0.2.9",
                "latest_version": "0.2.9",
                "update_available": false
            })
        )),
        ["upgrade"] => CliOutput::usage_error("error: expected --check for `upgrade`"),
        ["orders", "list"] => CliOutput::ok(format!("{}\n", sample_orders())),
        ["orders", "trades"] => handle_orders_trades(&flags),
        ["orders", "place"] => {
            if effective_confirm && opts.confirm_tripwire {
                return CliOutput::tripwire("orders place");
            }
            handle_orders_place(&flags, !effective_confirm)
        }
        ["orders", "modify"] => {
            if effective_confirm && opts.confirm_tripwire {
                return CliOutput::tripwire("orders modify");
            }
            handle_orders_modify(&flags, !effective_confirm)
        }
        ["orders", "cancel"] => {
            if effective_confirm && opts.confirm_tripwire {
                return CliOutput::tripwire("orders cancel");
            }
            handle_orders_cancel(&flags, !effective_confirm)
        }
        ["request", method @ ("post" | "put" | "delete"), path] => {
            if effective_confirm && opts.confirm_tripwire {
                return CliOutput::tripwire(&format!("request {method} {path}"));
            }
            handle_request_mutation(method, path, &flags, !effective_confirm)
        }
        ["portfolio", "holdings"] => CliOutput::ok(format!(
            "{}\n",
            json!([
                {
                    "tradingsymbol": "INFY",
                    "exchange": "NSE",
                    "instrument_token": 408065,
                    "quantity": 10,
                    "average_price": 1480,
                    "last_price": 1520,
                    "pnl": 400
                }
            ])
        )),
        ["portfolio", "summary"] => CliOutput::ok(format!(
            "{}\n",
            json!({
                "holdings_value": 15200,
                "holdings_pnl": 400,
                "positions_pnl": 1000,
                "total_pnl": 1400,
                "open_positions": 1
            })
        )),
        ["portfolio", "positions"] => {
            let pnl_inr: i64 = std::env::var("MOCK_KITE_POSITIONS_PNL")
                .ok()
                .and_then(|v| v.parse::<i64>().ok())
                .unwrap_or(1000);
            CliOutput::ok(format!(
                "{}\n",
                json!({
                    "net": [
                        {
                            "tradingsymbol": "NIFTY26DECFUT",
                            "exchange": "NFO",
                            "instrument_token": 13500162,
                            "product": "NRML",
                            "quantity": 25,
                            "average_price": 24500,
                            "last_price": 24540,
                            "pnl": pnl_inr
                        }
                    ],
                    "day": []
                })
            ))
        }
        ["user", "margins"] => CliOutput::ok(format!(
            "{}\n",
            json!({
                "equity": {
                    "enabled": true,
                    "net": 250000,
                    "available": {
                        "cash": 250000,
                        "opening_balance": 250000
                    },
                    "utilised": {
                        "debits": 0
                    }
                }
            })
        )),
        ["market", "quote", symbols @ ..] if !symbols.is_empty() => handle_market_quotes(symbols),
        ["market", "resolve", symbol] => handle_market_resolve(symbol),
        ["market", "cache", "info"] => CliOutput::ok(format!(
            "{}\n",
            json!({
                "cached": true,
                "instruments": 98412,
                "updated_at": "2026-12-25T08:00:00Z",
                "exchanges": ["NSE", "BSE", "NFO", "BFO", "MCX", "CDS"]
            })
        )),
        ["options", "chain", underlying] => handle_options_chain(underlying, &flags),
        ["historical", "candles"] => handle_historical_candles(&flags, include_oi, continuous),
        ["stream", "ticks", rest @ ..] => handle_stream_ticks(rest, &token_flags, &flags),
        ["margins", "charges"] => CliOutput::ok(format!(
            "{}\n",
            json!([
                {
                    "transaction_type": "BUY",
                    "tradingsymbol": "INFY",
                    "exchange": "NSE",
                    "product": "CNC",
                    "quantity": 10,
                    "price": 1500,
                    "gst": { "igst": "0.09", "cgst": "0.00", "sgst": "0.00", "total": "0.09" },
                    "charges": {
                        "transaction_tax": "15.00",
                        "exchange_turnover_charge": "0.46",
                        "sebi_turnover_charge": "0.02",
                        "brokerage": "0.00",
                        "stamp_duty": "2.25",
                        "total": "17.82"
                    }
                }
            ])
        )),
        _ => {
            let _ = json_mode;
            CliOutput::usage_error(format!(
                "error: unsupported command: {}",
                positional.join(" ")
            ))
        }
    };

    apply_post_fault(output, opts.fail_mode)
}

fn apply_post_fault(mut output: CliOutput, fail_mode: FailMode) -> CliOutput {
    if output.exit_code != EXIT_OK {
        return output;
    }
    match fail_mode {
        FailMode::MalformedJson => {
            output.stdout = "{\"dry_run\":true,\"body\":".to_owned();
            output
        }
        FailMode::StderrNoise => {
            output.stderr = "warning: mock-kite diagnostic noise on stderr\n".to_owned();
            output
        }
        _ => output,
    }
}

fn sample_orders() -> Value {
    json!([
        {
            "order_id": "261225000000001",
            "exchange": "NSE",
            "tradingsymbol": "INFY",
            "instrument_token": 408065,
            "transaction_type": "BUY",
            "order_type": "LIMIT",
            "product": "CNC",
            "quantity": 10,
            "price": 1520,
            "status": "COMPLETE",
            "validity": "DAY"
        },
        {
            "order_id": "261225000000002",
            "exchange": "NFO",
            "tradingsymbol": "NIFTY26DECFUT",
            "instrument_token": 13500162,
            "transaction_type": "BUY",
            "order_type": "LIMIT",
            "product": "NRML",
            "quantity": 25,
            "price": 24500,
            "status": "OPEN",
            "validity": "DAY"
        }
    ])
}

fn handle_orders_trades(flags: &Map<String, Value>) -> CliOutput {
    let filter_order_id = flags.get("order-id").and_then(Value::as_str);
    let all_trades = vec![
        json!({
            "trade_id": "900001",
            "order_id": "261225000000001",
            "exchange": "NSE",
            "tradingsymbol": "INFY",
            "instrument_token": 408065,
            "product": "CNC",
            "average_price": "1520.25",
            "quantity": 10,
            "transaction_type": "BUY",
            "fill_timestamp": "2026-12-25 09:30:12"
        }),
        json!({
            "trade_id": "900002",
            "order_id": "261225000000002",
            "exchange": "NFO",
            "tradingsymbol": "NIFTY26DECFUT",
            "instrument_token": 13500162,
            "product": "NRML",
            "average_price": "24500.50",
            "quantity": 25,
            "transaction_type": "BUY",
            "fill_timestamp": "2026-12-25 09:45:03"
        }),
    ];
    let filtered: Vec<Value> = all_trades
        .into_iter()
        .filter(|t| match filter_order_id {
            Some(target) => t["order_id"].as_str() == Some(target),
            None => true,
        })
        .collect();
    CliOutput::ok(format!("{}\n", Value::Array(filtered)))
}

fn handle_market_quotes(symbols: &[&str]) -> CliOutput {
    let mut map = Map::new();
    for &symbol in symbols {
        let Some((exchange, tradingsymbol)) = symbol.split_once(':') else {
            return CliOutput::usage_error(format!(
                "error: expected EXCHANGE:SYMBOL for `market quote`, got '{symbol}'"
            ));
        };
        if exchange.is_empty() {
            return CliOutput::usage_error("error: empty exchange in quote symbol");
        }
        let token: u32 = match tradingsymbol.to_ascii_uppercase().as_str() {
            "INFY" => 408_065,
            "RELIANCE" => 738_561,
            "TCS" => 2_953_217,
            _ => 408_065,
        };
        map.insert(
            symbol.to_owned(),
            json!({
                "instrument_token": token,
                "last_price": 1520,
                "volume": 1245600,
                "oi": 0,
                "depth": {
                    "buy": [
                        { "price": "1519.95", "quantity": 120, "orders": 4 },
                        { "price": "1519.90", "quantity": 250, "orders": 6 },
                        { "price": "1519.85", "quantity": 400, "orders": 9 },
                        { "price": "1519.80", "quantity": 310, "orders": 5 },
                        { "price": "1519.75", "quantity": 520, "orders": 8 }
                    ],
                    "sell": [
                        { "price": "1520.05", "quantity": 100, "orders": 3 },
                        { "price": "1520.10", "quantity": 210, "orders": 5 },
                        { "price": "1520.15", "quantity": 350, "orders": 7 },
                        { "price": "1520.20", "quantity": 480, "orders": 6 },
                        { "price": "1520.25", "quantity": 600, "orders": 11 }
                    ]
                }
            }),
        );
    }
    CliOutput::ok(format!("{}\n", Value::Object(map)))
}

fn req_str<'a>(flags: &'a Map<String, Value>, key: &str) -> Result<&'a str, CliOutput> {
    flags
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| CliOutput::usage_error(format!("error: missing required flag --{key}")))
}

fn parse_positive_qty(raw: &str) -> Result<i64, CliOutput> {
    let val = raw
        .parse::<i64>()
        .map_err(|_| CliOutput::usage_error(format!("error: invalid --quantity '{raw}'")))?;
    if val <= 0 {
        return Err(CliOutput::usage_error(format!(
            "error: --quantity must be positive, got {val}"
        )));
    }
    Ok(val)
}

fn parse_price_value(key: &str, raw: &str) -> Result<Value, CliOutput> {
    let parsed = Price::from_decimal_str(raw)
        .map_err(|e| CliOutput::usage_error(format!("error: invalid --{key}: {e}")))?;
    if parsed.raw() % 10_000 == 0 {
        Ok(Value::Number(serde_json::Number::from(parsed.raw() / 10_000)))
    } else {
        Ok(Value::String(
            parsed.format_exact_paise().unwrap_or_else(|_| parsed.to_string()),
        ))
    }
}

fn handle_orders_place(flags: &Map<String, Value>, dry_run: bool) -> CliOutput {
    let exchange = match req_str(flags, "exchange") {
        Ok(v) => v,
        Err(e) => return e,
    };
    let symbol = match req_str(flags, "tradingsymbol") {
        Ok(v) => v,
        Err(e) => return e,
    };
    let side = match req_str(flags, "transaction-type") {
        Ok(v) => v,
        Err(e) => return e,
    };
    let order_type = match req_str(flags, "order-type") {
        Ok(v) => v,
        Err(e) => return e,
    };
    let qty_raw = match req_str(flags, "quantity") {
        Ok(v) => v,
        Err(e) => return e,
    };
    let qty = match parse_positive_qty(qty_raw) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let product = match req_str(flags, "product") {
        Ok(v) => v,
        Err(e) => return e,
    };
    let validity = flags
        .get("validity")
        .and_then(Value::as_str)
        .unwrap_or("DAY");

    let mut body = Map::new();
    body.insert("exchange".to_owned(), Value::String(exchange.to_owned()));
    body.insert("tradingsymbol".to_owned(), Value::String(symbol.to_owned()));
    body.insert("transaction_type".to_owned(), Value::String(side.to_owned()));
    body.insert("order_type".to_owned(), Value::String(order_type.to_owned()));
    body.insert("quantity".to_owned(), Value::Number(qty.into()));
    body.insert("product".to_owned(), Value::String(product.to_owned()));
    body.insert("validity".to_owned(), Value::String(validity.to_owned()));

    if let Some(raw_price) = flags.get("price").and_then(Value::as_str) {
        let price_val = match parse_price_value("price", raw_price) {
            Ok(v) => v,
            Err(e) => return e,
        };
        body.insert("price".to_owned(), price_val);
    }
    if let Some(raw_trigger) = flags.get("trigger-price").and_then(Value::as_str) {
        let trigger_val = match parse_price_value("trigger-price", raw_trigger) {
            Ok(v) => v,
            Err(e) => return e,
        };
        body.insert("trigger_price".to_owned(), trigger_val);
    }

    let out = if dry_run {
        json!({
            "dry_run": true,
            "method": "POST",
            "path": "/orders/regular",
            "body": body,
        })
    } else {
        json!({
            "dry_run": false,
            "order_id": "261225000999001",
            "method": "POST",
            "path": "/orders/regular",
            "body": body,
        })
    };
    CliOutput::ok(format!("{out}\n"))
}

fn handle_orders_modify(flags: &Map<String, Value>, dry_run: bool) -> CliOutput {
    let order_id = match req_str(flags, "order-id") {
        Ok(v) => v,
        Err(e) => return e,
    };
    let mut body = Map::new();
    body.insert("order_id".to_owned(), Value::String(order_id.to_owned()));
    if let Some(qty_raw) = flags.get("quantity").and_then(Value::as_str) {
        let qty = match parse_positive_qty(qty_raw) {
            Ok(v) => v,
            Err(e) => return e,
        };
        body.insert("quantity".to_owned(), Value::Number(qty.into()));
    }
    if let Some(price_raw) = flags.get("price").and_then(Value::as_str) {
        let price_val = match parse_price_value("price", price_raw) {
            Ok(v) => v,
            Err(e) => return e,
        };
        body.insert("price".to_owned(), price_val);
    }
    let out = json!({
        "dry_run": dry_run,
        "method": "PUT",
        "path": format!("/orders/regular/{order_id}"),
        "body": body,
    });
    CliOutput::ok(format!("{out}\n"))
}

fn handle_orders_cancel(flags: &Map<String, Value>, dry_run: bool) -> CliOutput {
    let order_id = match req_str(flags, "order-id") {
        Ok(v) => v,
        Err(e) => return e,
    };
    let out = json!({
        "dry_run": dry_run,
        "method": "DELETE",
        "path": format!("/orders/regular/{order_id}"),
        "body": { "order_id": order_id },
    });
    CliOutput::ok(format!("{out}\n"))
}

fn handle_request_mutation(
    method: &str,
    path: &str,
    flags: &Map<String, Value>,
    dry_run: bool,
) -> CliOutput {
    let body = if let Some(raw_data) = flags.get("data").and_then(Value::as_str) {
        match serde_json::from_str::<Value>(raw_data) {
            Ok(v) => v,
            Err(e) => return CliOutput::usage_error(format!("error: invalid --data JSON: {e}")),
        }
    } else {
        json!({})
    };
    let out = json!({
        "dry_run": dry_run,
        "method": method.to_ascii_uppercase(),
        "path": path,
        "body": body,
    });
    CliOutput::ok(format!("{out}\n"))
}

fn handle_market_resolve(symbol: &str) -> CliOutput {
    let token: u32 = match symbol.to_ascii_uppercase().as_str() {
        "NSE:INFY" | "INFY" => 408_065,
        "NSE:RELIANCE" | "RELIANCE" => 738_561,
        "NSE:TCS" | "TCS" => 2_953_217,
        "NSE:NIFTY 50" | "NIFTY" => 256_265,
        "NSE:NIFTY BANK" | "BANKNIFTY" => 260_105,
        _ => 408_065,
    };
    let (exchange, tradingsymbol) = symbol.split_once(':').unwrap_or(("NSE", symbol));
    let body = json!({
        "instrument_token": token,
        "exchange": exchange,
        "tradingsymbol": tradingsymbol,
        "name": tradingsymbol,
        "instrument_type": "EQ",
        "segment": exchange,
        "tick_size": "0.05",
        "lot_size": 1
    });
    CliOutput::ok(format!("{body}\n"))
}

fn handle_options_chain(underlying: &str, flags: &Map<String, Value>) -> CliOutput {
    let upper = underlying.to_ascii_uppercase();
    let (spot_paise, step_paise, exchange_prefix, base_token): (i64, i64, &str, u32) =
        if upper.contains("SENSEX") {
            (7_850_000, 10_000, "BFO", 14_100_000)
        } else if upper.contains("BANKEX") {
            (5_800_000, 10_000, "BFO", 14_200_000)
        } else if upper.contains("BANKNIFTY") {
            (5_200_000, 10_000, "NFO", 13_600_000)
        } else {
            (2_450_000, 5_000, "NFO", 13_500_000)
        };
    let expiry = flags
        .get("expiry")
        .and_then(Value::as_str)
        .unwrap_or("2026-12-31");
    let strikes_each_side: i64 = flags
        .get("strikes")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(5)
        .clamp(1, 20);

    let mut rows = Vec::new();
    for offset in -strikes_each_side..=strikes_each_side {
        let strike_paise = spot_paise + offset * step_paise;
        let strike_rupees = strike_paise / 100;
        let abs_off = offset.abs();
        let time_val = (22_000 - abs_off * 2_200).max(1_500);
        let call_intrinsic = (spot_paise - strike_paise).max(0);
        let put_intrinsic = (strike_paise - spot_paise).max(0);
        let call_price = call_intrinsic + time_val;
        let put_price = put_intrinsic + time_val;

        // Higher Put OI below ATM, higher Call OI above ATM -> realistic dealer gamma flip near ATM.
        let call_oi = if offset >= 0 {
            180_000 + offset * 45_000
        } else {
            60_000 + (strikes_each_side + offset).max(0) * 15_000
        };
        let put_oi = if offset <= 0 {
            190_000 + abs_off * 50_000
        } else {
            55_000 + (strikes_each_side - offset).max(0) * 12_000
        };
        let tok_idx = (offset + strikes_each_side) as u32;
        rows.push(json!({
            "atm": offset == 0,
            "strike": strike_rupees,
            "expiry": expiry,
            "call": {
                "ask": null,
                "bid": null,
                "instrument": format!("{exchange_prefix}:{upper}{expiry}{strike_rupees}CE"),
                "instrument_token": base_token + tok_idx * 2,
                "tradingsymbol": format!("{upper}{expiry}{strike_rupees}CE"),
                "last_price": fmt_paise(call_price),
                "oi": call_oi,
                "oi_change": 12_000 + offset * 1_000,
                "spread": null,
                "volume": call_oi / 3
            },
            "put": {
                "ask": null,
                "bid": null,
                "instrument": format!("{exchange_prefix}:{upper}{expiry}{strike_rupees}PE"),
                "instrument_token": base_token + tok_idx * 2 + 1,
                "tradingsymbol": format!("{upper}{expiry}{strike_rupees}PE"),
                "last_price": fmt_paise(put_price),
                "oi": put_oi,
                "oi_change": 9_500 - offset * 800,
                "spread": null,
                "volume": put_oi / 3
            }
        }));
    }

    let body = json!({
        "underlying": upper,
        "spot": fmt_paise(spot_paise),
        "expiry": expiry,
        "rows": rows
    });
    CliOutput::ok(format!("{body}\n"))
}

fn handle_historical_candles(
    flags: &Map<String, Value>,
    include_oi: bool,
    _continuous: bool,
) -> CliOutput {
    let token_raw = match req_str(flags, "instrument-token") {
        Ok(v) => v,
        Err(e) => return e,
    };
    let token: u32 = match token_raw.parse() {
        Ok(v) => v,
        Err(_) => {
            return CliOutput::usage_error(format!(
                "error: invalid --instrument-token '{token_raw}'"
            ));
        }
    };
    let _interval = match req_str(flags, "interval") {
        Ok(v) => v,
        Err(e) => return e,
    };
    let _from = match req_str(flags, "from") {
        Ok(v) => v,
        Err(e) => return e,
    };
    let _to = match req_str(flags, "to") {
        Ok(v) => v,
        Err(e) => return e,
    };

    let base_paise: i64 = if token >= 13_000_000 { 2_450_000 } else { 150_000 };
    let mut candles = Vec::with_capacity(5);
    for i in 0..5i64 {
        let open = base_paise + i * 250;
        let high = open + 400;
        let low = open - 150;
        let close = open + 180;
        let vol = 10_000 + i * 1_500;
        let row = if include_oi {
            json!([
                format!("2026-12-25T09:{:02}:00+0530", 15 + i),
                fmt_paise(open),
                fmt_paise(high),
                fmt_paise(low),
                fmt_paise(close),
                vol,
                50_000 + i * 1_000
            ])
        } else {
            json!([
                format!("2026-12-25T09:{:02}:00+0530", 15 + i),
                fmt_paise(open),
                fmt_paise(high),
                fmt_paise(low),
                fmt_paise(close),
                vol
            ])
        };
        candles.push(row);
    }
    CliOutput::ok(format!("{}\n", Value::Array(candles)))
}

fn handle_stream_ticks(
    symbols: &[&str],
    token_flags: &[String],
    flags: &Map<String, Value>,
) -> CliOutput {
    if symbols.is_empty() && token_flags.is_empty() {
        return CliOutput::usage_error("error: stream ticks requires at least one symbol or --token");
    }
    if let Some(log_path) = std::env::var_os("MOCK_KITE_STREAM_LOG").filter(|v| !v.is_empty()) {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log_path)
        {
            let _ = writeln!(f, "{}", symbols.join(" "));
        }
    }
    let mode = flags.get("mode").and_then(Value::as_str).unwrap_or("full");
    let limit: u64 = flags
        .get("limit")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);

    let env_count = std::env::var("MOCK_KITE_STREAM_COUNT")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(25);
    let count = if limit == 0 { env_count } else { limit };
    let token: u32 = token_flags
        .first()
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(408_065);
    let sleep_ms: u64 = std::env::var("MOCK_KITE_STREAM_SLEEP_MS")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0)
        .min(5_000);
    if sleep_ms > 0 {
        std::thread::sleep(Duration::from_millis(sleep_ms));
    }

    let mut ticks = Vec::with_capacity(count as usize);
    for i in 0..count {
        let base_paise = 152_000 + ((i as i64 % 20) - 10) * 10;
        let tick = if mode == "full" {
            json!({
                "instrument_token": token,
                "mode": mode,
                "last_price": fmt_paise(base_paise),
                "last_traded_quantity": 10 + (i % 5),
                "volume_traded": 1_200_000 + i * 50,
                "oi": 50_000 + i * 10,
                "exchange_timestamp": format!("2026-12-25T09:30:{:02}Z", i % 60),
                "depth": {
                    "buy": [
                        { "price": fmt_paise(base_paise - 5), "quantity": 120, "orders": 4 },
                        { "price": fmt_paise(base_paise - 10), "quantity": 240, "orders": 6 },
                        { "price": fmt_paise(base_paise - 15), "quantity": 360, "orders": 8 },
                        { "price": fmt_paise(base_paise - 20), "quantity": 480, "orders": 7 },
                        { "price": fmt_paise(base_paise - 25), "quantity": 600, "orders": 9 }
                    ],
                    "sell": [
                        { "price": fmt_paise(base_paise + 5), "quantity": 110, "orders": 3 },
                        { "price": fmt_paise(base_paise + 10), "quantity": 220, "orders": 5 },
                        { "price": fmt_paise(base_paise + 15), "quantity": 330, "orders": 7 },
                        { "price": fmt_paise(base_paise + 20), "quantity": 440, "orders": 6 },
                        { "price": fmt_paise(base_paise + 25), "quantity": 550, "orders": 10 }
                    ]
                }
            })
        } else {
            json!({
                "instrument_token": token,
                "mode": mode,
                "last_price": fmt_paise(base_paise),
                "volume_traded": 1_200_000 + i * 50,
                "oi": 50_000 + i * 10,
                "exchange_timestamp": format!("2026-12-25T09:30:{:02}Z", i % 60)
            })
        };
        ticks.push(tick);
    }

    if limit == 0 {
        let mut ndjson = String::new();
        for t in &ticks {
            ndjson.push_str(&t.to_string());
            ndjson.push('\n');
        }
        CliOutput {
            exit_code: EXIT_OK,
            stdout: ndjson,
            stderr: format!(
                "mock-kite stream ticks started: mode={mode} count={count}\n"
            ),
        }
    } else {
        let summary = json!({
            "count": count,
            "mode": mode,
            "ticks": ticks
        });
        CliOutput::ok(format!("{summary}\n"))
    }
}

fn fmt_paise(paise: i64) -> String {
    let abs = i128::from(paise).unsigned_abs();
    let r = abs / 100;
    let p = abs % 100;
    if paise < 0 {
        format!("-{r}.{p:02}")
    } else {
        format!("{r}.{p:02}")
    }
}
