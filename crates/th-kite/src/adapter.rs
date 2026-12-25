//! Fail-closed `kite-cli` subprocess adapter with zero-float JSON parsing.

use crate::guard::{validate_args, validate_param, KiteError};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;
use std::process::Command;
use th_core::{
    BrokerAdapter, BrokerHealth, CoreError, DepthLevel, Exchange, ExecutionMode, FillEvent,
    InstrumentToken, L2Tick, OrderIntent, Price, Product, Qty, Side,
};

/// Environment variable overriding the `kite` CLI binary path.
pub const ENV_KITE_BIN: &str = "TAPEHELM_KITE_BIN";

/// Parsed `doctor` health check response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctorReport {
    /// Whether the session and binary are healthy.
    pub ok: bool,
    /// Detected `kite-cli` version string.
    pub version: String,
    /// Whether the user session is authenticated.
    pub authenticated: bool,
    /// Masked or mock user ID (never secrets/tokens).
    pub user_id: Option<String>,
}

/// Parsed `upgrade --check` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpgradeInfo {
    /// Installed CLI version.
    pub current_version: String,
    /// Latest upstream CLI version.
    pub latest_version: String,
    /// Whether an upgrade is available.
    pub update_available: bool,
}

/// Normalized executed trade returned by `orders trades`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KiteTrade {
    /// Exchange trade identifier.
    pub trade_id: String,
    /// Parent order identifier.
    pub order_id: String,
    /// Exchange ticker (e.g., `NSE`, `NFO`).
    pub exchange: String,
    /// Trading symbol.
    pub tradingsymbol: String,
    /// Exchange instrument token.
    pub instrument_token: u32,
    /// Product code (`CNC`, `MIS`, `NRML`, `MTF`).
    pub product: String,
    /// Exact average trade price (zero-float).
    pub average_price: Price,
    /// Filled quantity.
    pub quantity: i64,
    /// Side (`BUY` / `SELL`).
    pub transaction_type: String,
    /// Execution timestamp string.
    pub fill_timestamp: String,
}

#[derive(Debug, Deserialize)]
struct RawTrade {
    trade_id: String,
    order_id: String,
    exchange: String,
    tradingsymbol: String,
    instrument_token: u32,
    product: String,
    average_price: Value,
    #[serde(alias = "filled", alias = "quantity")]
    quantity: i64,
    transaction_type: String,
    fill_timestamp: String,
}

/// Fail-closed subprocess adapter invoking Zerodha `kite-cli` directly (no shell).
#[derive(Debug, Clone)]
pub struct KiteAdapter {
    bin: PathBuf,
    mode: ExecutionMode,
}

impl KiteAdapter {
    /// Creates an adapter resolving the binary from `TAPEHELM_KITE_BIN` (fallback: `"kite"`).
    #[must_use]
    pub fn from_env(mode: ExecutionMode) -> Self {
        let bin = std::env::var_os(ENV_KITE_BIN)
            .filter(|v| !v.is_empty())
            .map_or_else(|| PathBuf::from("kite"), PathBuf::from);
        Self { bin, mode }
    }

    /// Creates an adapter targeting an explicit binary path and [`ExecutionMode`].
    #[must_use]
    pub fn new(bin: impl Into<PathBuf>, mode: ExecutionMode) -> Self {
        Self {
            bin: bin.into(),
            mode,
        }
    }

    /// Returns the configured binary path.
    #[must_use]
    pub fn bin_path(&self) -> &PathBuf {
        &self.bin
    }

    /// Runs `args` directly via `Command::new(&self.bin)` after passing [`validate_args`].
    /// Always appends `--json` if absent.
    pub fn run_checked(&self, args: &[String]) -> Result<Value, KiteError> {
        let mut final_args = args.to_vec();
        if !final_args.iter().any(|a| a == "--json") {
            final_args.push("--json".to_owned());
        }
        validate_args(self.mode, &final_args)?;

        let output = Command::new(&self.bin)
            .args(&final_args)
            .output()
            .map_err(|e| KiteError::Spawn(e.to_string()))?;

        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();

        match output.status.code() {
            Some(0) => {
                if stdout.trim().is_empty() {
                    Ok(Value::Null)
                } else {
                    serde_json::from_str(&stdout).map_err(|e| {
                        KiteError::Parse(format!("invalid JSON on stdout: {e}"))
                    })
                }
            }
            Some(1) => Err(map_api_error(&stdout, &stderr)),
            Some(2) => Err(KiteError::Usage(stderr.trim().to_owned())),
            Some(99) => Err(KiteError::ConfirmTripwire(stderr.trim().to_owned())),
            code => Err(KiteError::ProcessExit {
                code,
                stderr: stderr.trim().to_owned(),
            }),
        }
    }

    /// Runs `doctor [--no-live]`.
    pub fn doctor(&self, no_live: bool) -> Result<DoctorReport, KiteError> {
        let mut args = vec!["doctor".to_owned()];
        if no_live {
            args.push("--no-live".to_owned());
        }
        let v = self.run_checked(&args)?;
        Ok(DoctorReport {
            ok: v["ok"].as_bool().unwrap_or(false),
            version: v["version"].as_str().unwrap_or("unknown").to_owned(),
            authenticated: v["session"]["authenticated"].as_bool().unwrap_or(false),
            user_id: v["session"]["user_id"].as_str().map(str::to_owned),
        })
    }

    /// Runs `upgrade --check`.
    pub fn upgrade_check(&self) -> Result<UpgradeInfo, KiteError> {
        let args = vec!["upgrade".to_owned(), "--check".to_owned()];
        let v = self.run_checked(&args)?;
        Ok(UpgradeInfo {
            current_version: v["current_version"]
                .as_str()
                .unwrap_or("unknown")
                .to_owned(),
            latest_version: v["latest_version"]
                .as_str()
                .unwrap_or("unknown")
                .to_owned(),
            update_available: v["update_available"].as_bool().unwrap_or(false),
        })
    }

    /// Fetches executed trades for the current session via `orders trades`.
    pub fn list_trades(&self) -> Result<Vec<KiteTrade>, KiteError> {
        let args = vec!["orders".to_owned(), "trades".to_owned()];
        let v = self.run_checked(&args)?;
        let raw_list: Vec<RawTrade> =
            serde_json::from_value(v).map_err(|e| KiteError::Parse(e.to_string()))?;
        let mut out = Vec::with_capacity(raw_list.len());
        for raw in raw_list {
            let avg_price = parse_json_price(&raw.average_price)?;
            out.push(KiteTrade {
                trade_id: raw.trade_id,
                order_id: raw.order_id,
                exchange: raw.exchange,
                tradingsymbol: raw.tradingsymbol,
                instrument_token: raw.instrument_token,
                product: raw.product,
                average_price: avg_price,
                quantity: raw.quantity,
                transaction_type: raw.transaction_type,
                fill_timestamp: raw.fill_timestamp,
            });
        }
        Ok(out)
    }

    /// Fetches holdings JSON via `portfolio holdings`.
    pub fn portfolio_holdings(&self) -> Result<Value, KiteError> {
        self.run_checked(&["portfolio".to_owned(), "holdings".to_owned()])
    }

    /// Fetches positions JSON via `portfolio positions`.
    pub fn portfolio_positions(&self) -> Result<Value, KiteError> {
        self.run_checked(&["portfolio".to_owned(), "positions".to_owned()])
    }

    /// Fetches margins JSON via `user margins`.
    pub fn user_margins(&self) -> Result<Value, KiteError> {
        self.run_checked(&["user".to_owned(), "margins".to_owned()])
    }

    /// Fetches statutory charges preview JSON via `margins charges`.
    pub fn margins_charges(&self) -> Result<Value, KiteError> {
        self.run_checked(&["margins".to_owned(), "charges".to_owned()])
    }

    /// Fetches a 5-level L2 quote via `market quote <EXCHANGE:SYMBOL>` with zero floats.
    pub fn market_quote(&self, symbol: &str) -> Result<L2Tick, KiteError> {
        validate_param("symbol", symbol)?;
        let args = vec!["market".to_owned(), "quote".to_owned(), symbol.to_owned()];
        let v = self.run_checked(&args)?;
        let entry = v
            .get(symbol)
            .ok_or_else(|| KiteError::Parse(format!("quote missing key '{symbol}'")))?;

        let token = u32::try_from(
            entry["instrument_token"]
                .as_u64()
                .ok_or_else(|| KiteError::Parse("missing instrument_token".to_owned()))?,
        )
        .map_err(|_| KiteError::Parse("instrument_token overflow".to_owned()))?;

        let last_price = parse_json_price(&entry["last_price"])?;
        let volume = entry["volume"].as_u64().unwrap_or(0);
        let oi = entry["oi"].as_u64().unwrap_or(0);
        let bids = parse_depth_side(&entry["depth"]["buy"])?;
        let asks = parse_depth_side(&entry["depth"]["sell"])?;

        Ok(L2Tick {
            instrument_token: InstrumentToken(token),
            ts_ns: 0,
            last_price,
            last_qty: Qty::ZERO,
            volume,
            oi,
            bids,
            asks,
        })
    }

    /// Executes a strictly dry-run order preview (always appends `--dry-run`).
    pub fn dry_run_order_json(&self, intent: &OrderIntent) -> Result<Value, KiteError> {
        validate_param("symbol", &intent.symbol)?;
        let mut args = vec![
            "orders".to_owned(),
            "place".to_owned(),
            "--exchange".to_owned(),
            intent.exchange.as_str().to_owned(),
            "--tradingsymbol".to_owned(),
            intent.symbol.clone(),
            "--transaction-type".to_owned(),
            intent.side.as_str().to_owned(),
            "--order-type".to_owned(),
            intent.order_type.as_str().to_owned(),
            "--quantity".to_owned(),
            intent.qty.raw().to_string(),
            "--product".to_owned(),
            intent.product.as_str().to_owned(),
            "--dry-run".to_owned(),
        ];
        if let Some(lp) = intent.limit_price {
            args.push("--price".to_owned());
            args.push(lp.to_string());
        }
        if let Some(tp) = intent.trigger_price {
            args.push("--trigger-price".to_owned());
            args.push(tp.to_string());
        }
        self.run_checked(&args)
    }
}

impl BrokerAdapter for KiteAdapter {
    fn health(&self) -> Result<BrokerHealth, CoreError> {
        let rep = self
            .doctor(true)
            .map_err(|e| CoreError::Broker(e.to_string()))?;
        Ok(BrokerHealth {
            ok: rep.ok,
            cli_version: Some(rep.version),
            session_active: rep.authenticated,
        })
    }

    fn dry_run_order(&self, intent: &OrderIntent) -> Result<String, CoreError> {
        let v = self
            .dry_run_order_json(intent)
            .map_err(|e| CoreError::Broker(e.to_string()))?;
        Ok(v.to_string())
    }

    fn list_today_trades(&self) -> Result<Vec<FillEvent>, CoreError> {
        let trades = self
            .list_trades()
            .map_err(|e| CoreError::Broker(e.to_string()))?;
        Ok(trades
            .into_iter()
            .map(|t| FillEvent {
                order_id: t.order_id,
                client_order_id: t.trade_id,
                fill_price: t.average_price,
                fill_qty: Qty::from_raw(t.quantity),
                fee_paise: 0,
                is_partial: false,
            })
            .collect())
    }

    fn mode(&self) -> ExecutionMode {
        self.mode
    }
}

/// Parses a JSON price (string or number) into [`Price`] without using IEEE-754 floats.
pub fn parse_json_price(value: &Value) -> Result<Price, KiteError> {
    let raw_str = match value {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        other => {
            return Err(KiteError::Parse(format!(
                "expected string or number price, got {other}"
            )));
        }
    };
    Price::from_decimal_str(&raw_str).map_err(|e| KiteError::Parse(e.to_string()))
}

fn parse_depth_side(value: &Value) -> Result<[DepthLevel; 5], KiteError> {
    let mut out = [DepthLevel::default(); 5];
    let Some(arr) = value.as_array() else {
        return Ok(out);
    };
    for (slot, item) in out.iter_mut().zip(arr.iter()) {
        let price = parse_json_price(&item["price"])?;
        let quantity = item["quantity"]
            .as_i64()
            .ok_or_else(|| KiteError::Parse("depth level missing integer quantity".to_owned()))?;
        let orders = u32::try_from(item["orders"].as_u64().unwrap_or(0))
            .map_err(|_| KiteError::Parse("depth orders overflow".to_owned()))?;
        *slot = DepthLevel {
            price,
            quantity: Qty::from_raw(quantity),
            orders,
        };
    }
    Ok(out)
}

fn map_api_error(stdout: &str, stderr: &str) -> KiteError {
    if let Ok(v) = serde_json::from_str::<Value>(stdout) {
        let err_type = v["error"]["type"]
            .as_str()
            .unwrap_or("UnknownError")
            .to_owned();
        let message = v["error"]["message"]
            .as_str()
            .unwrap_or("no error message")
            .to_owned();
        return match err_type.as_str() {
            "MissingSession" => KiteError::MissingSession(message),
            "CloudflareBlocked" => KiteError::CloudflareBlocked(message),
            "TooManyRequests" => KiteError::TooManyRequests(message),
            _ => KiteError::Api {
                error_type: err_type,
                message,
            },
        };
    }
    KiteError::Api {
        error_type: "RuntimeError".to_owned(),
        message: if stderr.trim().is_empty() {
            stdout.trim().to_owned()
        } else {
            stderr.trim().to_owned()
        },
    }
}

/// Parses an exchange string into [`Exchange`] (defaults to `Nse` only when explicitly matched).
pub fn parse_exchange(raw: &str) -> Result<Exchange, KiteError> {
    match raw.trim().to_ascii_uppercase().as_str() {
        "NSE" => Ok(Exchange::Nse),
        "BSE" => Ok(Exchange::Bse),
        "NFO" => Ok(Exchange::Nfo),
        "BFO" => Ok(Exchange::Bfo),
        "MCX" => Ok(Exchange::Mcx),
        "CDS" => Ok(Exchange::Cds),
        other => Err(KiteError::Parse(format!("unknown exchange '{other}'"))),
    }
}

/// Parses a side string (`BUY`/`SELL`) into [`Side`].
pub fn parse_side(raw: &str) -> Result<Side, KiteError> {
    match raw.trim().to_ascii_uppercase().as_str() {
        "BUY" => Ok(Side::Buy),
        "SELL" => Ok(Side::Sell),
        other => Err(KiteError::Parse(format!("unknown side '{other}'"))),
    }
}

/// Parses a product string (`CNC`/`MIS`/`NRML`/`MTF`) into [`Product`].
pub fn parse_product(raw: &str) -> Result<Product, KiteError> {
    match raw.trim().to_ascii_uppercase().as_str() {
        "CNC" => Ok(Product::Cnc),
        "MIS" => Ok(Product::Mis),
        "NRML" => Ok(Product::Nrml),
        "MTF" => Ok(Product::Mtf),
        other => Err(KiteError::Parse(format!("unknown product '{other}'"))),
    }
}
