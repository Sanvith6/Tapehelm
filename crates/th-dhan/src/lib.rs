//! Direct DhanHQ API v2 [`BrokerAdapter`] with pure-Rust `rustls-tls` and zero-float parsing.
//!
//! Secrets (`DHAN_ACCESS_TOKEN`) are never logged, serialized, or written to disk.

pub mod stream;

pub use stream::{parse_dhan_depth_payload, DhanStreamHandle, DhanStreamKiller};

use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use th_core::{BrokerAdapter, BrokerHealth, CoreError, ExecutionMode, FillEvent, OrderIntent, Price, Qty};
use thiserror::Error;

/// Default DhanHQ v2 API base URL.
pub const DEFAULT_DHAN_BASE_URL: &str = "https://api.dhan.co/v2";
/// Env var overriding the DhanHQ API base URL (used for offline mock testing).
pub const ENV_DHAN_BASE_URL: &str = "TAPEHELM_DHAN_BASE_URL";
/// Env var carrying the DhanHQ JWT access token (never logged or persisted).
pub const ENV_DHAN_ACCESS_TOKEN: &str = "DHAN_ACCESS_TOKEN";
/// Env var carrying the optional DhanHQ client identifier.
pub const ENV_DHAN_CLIENT_ID: &str = "DHAN_CLIENT_ID";

/// Errors returned by [`DhanAdapter`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum DhanError {
    /// Mutation blocked before any network call due to safe mode (`ReadOnly`/`PaperOnly`).
    #[error("dhan mutation '{method} {path}' blocked in {mode:?} mode")]
    BlockedByMode {
        /// HTTP method.
        method: &'static str,
        /// Target API path.
        path: String,
        /// Active execution mode.
        mode: ExecutionMode,
    },
    /// Required access token is missing.
    #[error("missing DHAN_ACCESS_TOKEN environment variable")]
    MissingToken,
    /// HTTP transport error.
    #[error("dhan http error: {0}")]
    Http(String),
    /// Non-2xx status returned by DhanHQ.
    #[error("dhan api error status {status}: {body}")]
    ApiStatus {
        /// HTTP status code.
        status: u16,
        /// Response body text.
        body: String,
    },
    /// JSON or fixed-point price parse error.
    #[error("dhan parse error: {0}")]
    Parse(String),
}

/// Rate-limit bucket class matching DhanHQ v2 limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DhanBucket {
    /// Orders: max 10 req/s.
    Order,
    /// Historical/data: max 5 req/s.
    Data,
    /// Market quotes: max 1 req/s.
    Quote,
    /// Non-trading reads (`fundlimit`, `holdings`, `positions`, `trades`): max 20 req/s.
    NonTrading,
}

impl DhanBucket {
    const fn limit_per_sec(self) -> usize {
        match self {
            Self::Order => 10,
            Self::Data => 5,
            Self::Quote => 1,
            Self::NonTrading => 20,
        }
    }
}

/// Sliding-window rate pacer enforcing DhanHQ v2 per-second limits.
#[derive(Debug, Default)]
pub struct DhanRatePacer {
    orders: VecDeque<Instant>,
    data: VecDeque<Instant>,
    quotes: VecDeque<Instant>,
    non_trading: VecDeque<Instant>,
}

impl DhanRatePacer {
    /// Creates an empty rate pacer.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Blocks only if needed so requests stay within `bucket`'s per-second limit.
    pub fn acquire(&mut self, bucket: DhanBucket) {
        let limit = bucket.limit_per_sec();
        let queue = match bucket {
            DhanBucket::Order => &mut self.orders,
            DhanBucket::Data => &mut self.data,
            DhanBucket::Quote => &mut self.quotes,
            DhanBucket::NonTrading => &mut self.non_trading,
        };
        let window = Duration::from_secs(1);
        loop {
            let now = Instant::now();
            while let Some(&front) = queue.front() {
                if now.saturating_duration_since(front) >= window {
                    let _ = queue.pop_front();
                } else {
                    break;
                }
            }
            if queue.len() < limit {
                queue.push_back(now);
                return;
            }
            if let Some(&front) = queue.front() {
                let wait = window.saturating_sub(now.saturating_duration_since(front));
                if !wait.is_zero() {
                    std::thread::sleep(wait.min(Duration::from_millis(50)));
                }
            }
        }
    }
}

/// Parsed `/fundlimit` response handling DhanHQ's exact misspelled JSON keys cleanly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DhanFundLimit {
    /// Client ID returned by DhanHQ.
    pub dhan_client_id: String,
    /// Available balance (aliases `availabelBalance` / `availableBalance`).
    pub available_balance: Price,
    /// Start-of-day limit.
    pub sod_limit: Price,
    /// Utilized amount.
    pub utilized_amount: Price,
    /// Receivable amount (aliases `receiveableAmount` / `receivableAmount`).
    pub receivable_amount: Price,
    /// Withdrawable balance.
    pub withdrawable_balance: Price,
}

#[derive(Debug, Deserialize)]
struct RawFundLimit {
    #[serde(rename = "dhanClientId")]
    dhan_client_id: String,
    #[serde(alias = "availabelBalance", alias = "availableBalance")]
    available_balance: Option<Value>,
    #[serde(rename = "sodLimit")]
    sod_limit: Option<Value>,
    #[serde(rename = "utilizedAmount")]
    utilized_amount: Option<Value>,
    #[serde(alias = "receiveableAmount", alias = "receivableAmount")]
    receivable_amount: Option<Value>,
    #[serde(rename = "withdrawableBalance")]
    withdrawable_balance: Option<Value>,
}

/// Fail-closed direct DhanHQ API v2 adapter.
#[derive(Clone)]
pub struct DhanAdapter {
    base_url: String,
    access_token: String,
    client_id: Option<String>,
    mode: ExecutionMode,
    client: Client,
    pacer: Arc<Mutex<DhanRatePacer>>,
}

impl fmt::Debug for DhanAdapter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DhanAdapter")
            .field("base_url", &self.base_url)
            .field("access_token", &"[REDACTED]")
            .field("client_id", &self.client_id)
            .field("mode", &self.mode)
            .finish()
    }
}

impl DhanAdapter {
    /// Constructs a new [`DhanAdapter`] from environment variables.
    pub fn from_env(mode: ExecutionMode) -> Result<Self, DhanError> {
        let base_url = std::env::var(ENV_DHAN_BASE_URL)
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_DHAN_BASE_URL.to_owned());
        let token = std::env::var(ENV_DHAN_ACCESS_TOKEN)
            .ok()
            .filter(|s| !s.trim().is_empty())
            .ok_or(DhanError::MissingToken)?;
        let client_id = std::env::var(ENV_DHAN_CLIENT_ID)
            .ok()
            .filter(|s| !s.trim().is_empty());
        Self::new(base_url, token, client_id, mode)
    }

    /// Constructs a new [`DhanAdapter`] with explicit base URL and access token.
    pub fn new(
        base_url: impl Into<String>,
        access_token: impl Into<String>,
        client_id: Option<String>,
        mode: ExecutionMode,
    ) -> Result<Self, DhanError> {
        let client = Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .map_err(|e| DhanError::Http(e.to_string()))?;
        Ok(Self {
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            access_token: access_token.into(),
            client_id,
            mode,
            client,
            pacer: Arc::new(Mutex::new(DhanRatePacer::new())),
        })
    }

    /// Fail-closed mutation guard: blocks ALL `POST`/`PUT`/`DELETE` calls in `ReadOnly`/`PaperOnly`.
    pub fn send_mutation(&self, method: &'static str, path: &str, _body: &Value) -> Result<Value, DhanError> {
        if matches!(self.mode, ExecutionMode::ReadOnly | ExecutionMode::PaperOnly | ExecutionMode::Replay) {
            return Err(DhanError::BlockedByMode {
                method,
                path: path.to_owned(),
                mode: self.mode,
            });
        }
        Err(DhanError::BlockedByMode {
            method,
            path: path.to_owned(),
            mode: self.mode,
        })
    }

    pub(crate) fn get_json(&self, path: &str, bucket: DhanBucket) -> Result<Value, DhanError> {
        if let Ok(mut p) = self.pacer.lock() {
            p.acquire(bucket);
        }
        let url = format!("{}{path}", self.base_url);
        let resp = self
            .client
            .get(&url)
            .header("access-token", &self.access_token)
            .send()
            .map_err(|e| DhanError::Http(e.to_string()))?;
        let status = resp.status();
        let text = resp.text().map_err(|e| DhanError::Http(e.to_string()))?;
        if !status.is_success() {
            return Err(DhanError::ApiStatus {
                status: status.as_u16(),
                body: text,
            });
        }
        serde_json::from_str(&text).map_err(|e| DhanError::Parse(e.to_string()))
    }

    /// Fetches `/fundlimit` and parses DhanHQ's misspelled balance fields without floats.
    pub fn fund_limit(&self) -> Result<DhanFundLimit, DhanError> {
        let v = self.get_json("/fundlimit", DhanBucket::NonTrading)?;
        let raw: RawFundLimit =
            serde_json::from_value(v).map_err(|e| DhanError::Parse(e.to_string()))?;
        Ok(DhanFundLimit {
            dhan_client_id: raw.dhan_client_id,
            available_balance: parse_opt_price(raw.available_balance.as_ref())?,
            sod_limit: parse_opt_price(raw.sod_limit.as_ref())?,
            utilized_amount: parse_opt_price(raw.utilized_amount.as_ref())?,
            receivable_amount: parse_opt_price(raw.receivable_amount.as_ref())?,
            withdrawable_balance: parse_opt_price(raw.withdrawable_balance.as_ref())?,
        })
    }

    /// Fetches today's holdings JSON (`GET /holdings`).
    pub fn holdings(&self) -> Result<Value, DhanError> {
        self.get_json("/holdings", DhanBucket::NonTrading)
    }

    /// Fetches open positions JSON (`GET /positions`).
    pub fn positions(&self) -> Result<Value, DhanError> {
        self.get_json("/positions", DhanBucket::NonTrading)
    }

    /// Fetches DhanHQ kill-switch status JSON (`GET /killswitch`).
    pub fn kill_switch_status(&self) -> Result<Value, DhanError> {
        self.get_json("/killswitch", DhanBucket::NonTrading)
    }

    /// Fetches today's executed trades (`GET /trades`) as zero-float [`FillEvent`]s.
    pub fn trades(&self) -> Result<Vec<FillEvent>, DhanError> {
        let v = self.get_json("/trades", DhanBucket::NonTrading)?;
        let arr = v
            .as_array()
            .ok_or_else(|| DhanError::Parse("expected JSON array from /trades".to_owned()))?;
        let mut out = Vec::with_capacity(arr.len());
        for item in arr {
            let order_id = item["orderId"].as_str().unwrap_or("").to_owned();
            let trade_id = item["exchangeTradeId"].as_str().unwrap_or("").to_owned();
            let fill_price = parse_json_price(&item["tradedPrice"])?;
            let qty_raw = item["tradedQuantity"]
                .as_i64()
                .ok_or_else(|| DhanError::Parse("missing tradedQuantity".to_owned()))?;
            out.push(FillEvent {
                order_id,
                client_order_id: trade_id,
                fill_price,
                fill_qty: Qty::from_raw(qty_raw),
                fee_paise: 0,
                is_partial: false,
            });
        }
        Ok(out)
    }
}

impl BrokerAdapter for DhanAdapter {
    fn health(&self) -> Result<BrokerHealth, CoreError> {
        let fl = self
            .fund_limit()
            .map_err(|e| CoreError::Broker(e.to_string()))?;
        let active = !fl.dhan_client_id.trim().is_empty();
        Ok(BrokerHealth {
            ok: active,
            cli_version: Some("dhan-v2-direct".to_owned()),
            session_active: active,
        })
    }

    fn dry_run_order(&self, intent: &OrderIntent) -> Result<String, CoreError> {
        // NEVER sends POST /orders — produces strictly local dry-run preview.
        let preview = json!({
            "dry_run": true,
            "broker": "dhan-v2",
            "method": "POST",
            "path": "/orders",
            "body": {
                "dhanClientId": self.client_id.as_deref().unwrap_or("UNSET"),
                "transactionType": intent.side.as_str(),
                "exchangeSegment": intent.exchange.as_str(),
                "productType": intent.product.as_str(),
                "orderType": intent.order_type.as_str(),
                "tradingSymbol": intent.symbol,
                "quantity": intent.qty.raw(),
                "price": intent.limit_price.map(|p| p.to_string())
            }
        });
        Ok(preview.to_string())
    }

    fn list_today_trades(&self) -> Result<Vec<FillEvent>, CoreError> {
        self.trades().map_err(|e| CoreError::Broker(e.to_string()))
    }

    fn mode(&self) -> ExecutionMode {
        self.mode
    }
}

fn parse_opt_price(val: Option<&Value>) -> Result<Price, DhanError> {
    match val {
        None | Some(Value::Null) => Ok(Price::ZERO),
        Some(v) => parse_json_price(v),
    }
}

/// Parses a JSON number or string price into [`Price`] without using IEEE-754 floats.
pub fn parse_json_price(value: &Value) -> Result<Price, DhanError> {
    let raw = match value {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        other => {
            return Err(DhanError::Parse(format!(
                "expected string or number price, got {other}"
            )));
        }
    };
    Price::from_decimal_str(&raw).map_err(|e| DhanError::Parse(e.to_string()))
}
