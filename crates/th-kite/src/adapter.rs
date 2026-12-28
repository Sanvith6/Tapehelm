//! Fail-closed `kite-cli` subprocess adapter with zero-float JSON parsing.

use crate::guard::{map_spawn_error, validate_args, validate_param, KiteError};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;
use std::process::Command;
use th_core::{
    BrokerAdapter, BrokerHealth, CoreError, DepthLevel, Exchange, ExecutionMode, FillEvent,
    InstrumentToken, L2Tick, OrderIntent, Price, Product, Qty, Side,
};

/// Mapping from numeric instrument token (`u32`) to `(exchange, tradingsymbol)`.
pub type TokenSymbolMap = std::collections::HashMap<u32, (String, String)>;

/// Environment variable overriding the `kite` CLI binary path.
pub const ENV_KITE_BIN: &str = "TAPEHELM_KITE_BIN";

/// Summary row for a single Zerodha holding (combined CNC + MTF, exact paise, zero floats).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KiteHoldingSummary {
    /// Exchange trading symbol.
    pub symbol: String,
    /// Exchange ticker (e.g., `NSE`, `BSE`).
    pub exchange: String,
    /// Total share quantity (`cnc_qty + mtf_qty`).
    pub total_qty: i64,
    /// Demat + T1 + collateral CNC quantity.
    pub cnc_qty: i64,
    /// Margin Trading Facility (MTF) quantity.
    pub mtf_qty: i64,
    /// Combined weighted average buy price in paise.
    pub avg_paise: i64,
    /// Last traded price in paise.
    pub ltp_paise: i64,
    /// Unrealized P&L in paise (`current - invested`).
    pub pnl_paise: i64,
}

/// Strictly read-only account snapshot fetched from `user margins`, `portfolio holdings`,
/// and `orders list` in exact fixed-point paise (never contains secrets/tokens).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KiteAccountSnapshot {
    /// Whether an active authenticated Kite session responded.
    pub authenticated: bool,
    /// Whether the console is currently serving `--demo-replay`.
    pub demo_replay: bool,
    /// UTC epoch milliseconds when this snapshot was collected.
    pub fetched_at_utc_ms: i64,
    /// True when serving a cached snapshot after a failed refresh.
    pub stale: bool,
    /// Sanitized error or status message when disconnected/degraded.
    pub error: Option<String>,
    /// Available equity margin in paise.
    pub available_margin_paise: i64,
    /// Used equity margin in paise.
    pub used_margin_paise: i64,
    /// Total number of non-zero holdings rows.
    pub holdings_count: usize,
    /// Combined invested cost across CNC + MTF holdings in paise.
    pub holdings_invested_paise: i64,
    /// Combined current market value across CNC + MTF holdings in paise.
    pub holdings_current_paise: i64,
    /// Combined unrealized P&L across CNC + MTF holdings in paise.
    pub holdings_pnl_paise: i64,
    /// Number of currently open/pending live orders.
    pub open_orders_count: usize,
    /// Up to 5 largest holdings sorted by absolute current value descending.
    pub top_holdings: Vec<KiteHoldingSummary>,
}

impl KiteAccountSnapshot {
    /// Builds an unauthenticated/demo empty snapshot with zeroed balances.
    #[must_use]
    pub fn disconnected(demo_replay: bool, error: Option<String>, fetched_at_utc_ms: i64) -> Self {
        Self {
            authenticated: false,
            demo_replay,
            fetched_at_utc_ms,
            stale: false,
            error,
            available_margin_paise: 0,
            used_margin_paise: 0,
            holdings_count: 0,
            holdings_invested_paise: 0,
            holdings_current_paise: 0,
            holdings_pnl_paise: 0,
            open_orders_count: 0,
            top_holdings: Vec::new(),
        }
    }
}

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

/// Returns `true` when `path` points inside Tapehelm's persistent shield or ephemeral agent-shell shim directory.
#[must_use]
pub fn is_tapehelm_shim_path(path: &std::path::Path) -> bool {
    let norm = path.to_string_lossy().replace('\\', "/").to_ascii_lowercase();
    norm.contains("/.tapehelm/shield/bin")
        || norm.ends_with(".tapehelm/shield/bin")
        || norm.contains("tapehelm-agent-shell-")
}

/// Central anti-recursion real-`kite` binary resolver:
/// 1. Explicit `TAPEHELM_KITE_BIN` env var (if set and NOT inside `~/.tapehelm/shield/bin`).
/// 2. `~/.tapehelm/shield.json`'s `real_kite_path` (if file exists and NOT a Tapehelm shim).
/// 3. Scanning `PATH` for `kite` / `kite.exe` while skipping Tapehelm shim directories.
/// 4. Fallback `PathBuf::from("kite")`.
#[must_use]
pub fn resolve_real_kite_bin() -> PathBuf {
    if let Some(env_bin) = std::env::var_os(ENV_KITE_BIN).filter(|v| !v.is_empty()) {
        let candidate = PathBuf::from(env_bin);
        if !is_tapehelm_shim_path(&candidate) {
            return candidate;
        }
    }

    if let Some(home) = std::env::var_os("USERPROFILE")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("HOME").filter(|v| !v.is_empty()))
    {
        let shield_json = PathBuf::from(home).join(".tapehelm").join("shield.json");
        if let Ok(raw) = std::fs::read_to_string(&shield_json) {
            if let Ok(val) = serde_json::from_str::<Value>(&raw) {
                if let Some(real_str) = val.get("real_kite_path").and_then(Value::as_str) {
                    let trimmed = real_str.trim();
                    if !trimmed.is_empty() {
                        let candidate = PathBuf::from(trimmed);
                        if candidate.is_file() && !is_tapehelm_shim_path(&candidate) {
                            return candidate;
                        }
                    }
                }
            }
        }
    }

    if let Some(found) = find_real_kite_on_path() {
        return found;
    }

    PathBuf::from("kite")
}

/// Scans `PATH` for a real `kite` executable, explicitly skipping Tapehelm shim directories.
#[must_use]
pub fn find_real_kite_on_path() -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    let candidates: &[&str] = if cfg!(windows) {
        &["kite.exe", "kite.cmd", "kite.bat"]
    } else {
        &["kite"]
    };
    for dir in std::env::split_paths(&path_var) {
        if is_tapehelm_shim_path(&dir) {
            continue;
        }
        for name in candidates {
            let full = dir.join(name);
            if full.is_file() && !is_tapehelm_shim_path(&full) {
                return Some(full);
            }
        }
    }
    None
}

/// Fail-closed subprocess adapter invoking Zerodha `kite-cli` directly (no shell).
#[derive(Debug, Clone)]
pub struct KiteAdapter {
    bin: PathBuf,
    mode: ExecutionMode,
}

impl KiteAdapter {
    /// Creates an adapter resolving the real `kite` binary via [`resolve_real_kite_bin`].
    #[must_use]
    pub fn from_env(mode: ExecutionMode) -> Self {
        Self {
            bin: resolve_real_kite_bin(),
            mode,
        }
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
            .map_err(|e| map_spawn_error(&self.bin, &e))?;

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

    /// Runs `args` directly via `Command::new(&self.bin)` after passing [`validate_args`],
    /// enforcing a hard wall-clock `timeout` so slow/hung subprocesses cannot stall callers.
    pub fn run_checked_with_timeout(
        &self,
        args: &[String],
        timeout: std::time::Duration,
    ) -> Result<Value, KiteError> {
        use std::io::Read;
        use std::process::Stdio;

        let mut final_args = args.to_vec();
        if !final_args.iter().any(|a| a == "--json") {
            final_args.push("--json".to_owned());
        }
        validate_args(self.mode, &final_args)?;

        let mut child = Command::new(&self.bin)
            .args(&final_args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| map_spawn_error(&self.bin, &e))?;

        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();
        let out_handle = std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut r) = stdout_pipe {
                let _ = r.read_to_end(&mut buf);
            }
            buf
        });
        let err_handle = std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut r) = stderr_pipe {
                let _ = r.read_to_end(&mut buf);
            }
            buf
        });

        let deadline = std::time::Instant::now() + timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(st)) => break st,
                Ok(None) => {
                    if std::time::Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        let _ = out_handle.join();
                        let _ = err_handle.join();
                        return Err(KiteError::ProcessExit {
                            code: None,
                            stderr: format!(
                                "kite subprocess timed out after {} ms",
                                timeout.as_millis()
                            ),
                        });
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(e) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = out_handle.join();
                    let _ = err_handle.join();
                    return Err(KiteError::Spawn(e.to_string()));
                }
            }
        };

        let stdout_bytes = out_handle.join().unwrap_or_default();
        let stderr_bytes = err_handle.join().unwrap_or_default();
        let stdout = String::from_utf8_lossy(&stdout_bytes).into_owned();
        let stderr = String::from_utf8_lossy(&stderr_bytes).into_owned();

        match status.code() {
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

    /// Fetches orders JSON via `orders list`.
    pub fn orders_list(&self) -> Result<Value, KiteError> {
        self.run_checked(&["orders".to_owned(), "list".to_owned()])
    }

    /// Collects a strictly read-only [`KiteAccountSnapshot`] using `user margins`,
    /// `portfolio holdings`, and `orders list` with a per-command `timeout`.
    /// Never invokes `--confirm` and never returns raw secrets.
    #[must_use]
    pub fn account_snapshot(&self, timeout: std::time::Duration) -> KiteAccountSnapshot {
        let now_ms = now_utc_millis_i64();
        let margins_val = match self.run_checked_with_timeout(
            &["user".to_owned(), "margins".to_owned()],
            timeout,
        ) {
            Ok(v) => v,
            Err(err) => {
                return KiteAccountSnapshot::disconnected(
                    false,
                    Some(sanitize_account_error(&err)),
                    now_ms,
                );
            }
        };
        let (available_margin_paise, used_margin_paise) = parse_user_margins_paise(&margins_val);

        let holdings_res = self.run_checked_with_timeout(
            &["portfolio".to_owned(), "holdings".to_owned()],
            timeout,
        );
        let orders_res = self.run_checked_with_timeout(
            &["orders".to_owned(), "list".to_owned()],
            timeout,
        );

        let (holdings_count, holdings_invested_paise, holdings_current_paise, holdings_pnl_paise, top_holdings) =
            match holdings_res {
                Ok(ref v) => parse_holdings_summary(v),
                Err(_) => (0, 0, 0, 0, Vec::new()),
            };
        let open_orders_count = match orders_res {
            Ok(ref v) => count_open_orders(v),
            Err(_) => 0,
        };

        let partial_err = match (holdings_res.err(), orders_res.err()) {
            (Some(e), _) => Some(sanitize_account_error(&e)),
            (_, Some(e)) => Some(sanitize_account_error(&e)),
            _ => None,
        };

        KiteAccountSnapshot {
            authenticated: true,
            demo_replay: false,
            fetched_at_utc_ms: now_ms,
            stale: partial_err.is_some(),
            error: partial_err,
            available_margin_paise,
            used_margin_paise,
            holdings_count,
            holdings_invested_paise,
            holdings_current_paise,
            holdings_pnl_paise,
            open_orders_count,
            top_holdings,
        }
    }

    /// Runs `doctor [--no-live]`.
    pub fn doctor(&self, no_live: bool) -> Result<DoctorReport, KiteError> {
        let mut args = vec!["doctor".to_owned()];
        if no_live {
            args.push("--no-live".to_owned());
        }
        let v = self.run_checked(&args)?;
        Ok(parse_doctor_report(&v))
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

    /// Fetches holdings JSON via `portfolio holdings` (optionally with `--mtf`).
    pub fn portfolio_holdings(&self) -> Result<Value, KiteError> {
        self.portfolio_holdings_mtf(false)
    }

    /// Fetches holdings JSON via `portfolio holdings [--mtf]`.
    pub fn portfolio_holdings_mtf(&self, mtf: bool) -> Result<Value, KiteError> {
        let mut args = vec!["portfolio".to_owned(), "holdings".to_owned()];
        if mtf {
            args.push("--mtf".to_owned());
        }
        self.run_checked(&args)
    }

    /// Fetches portfolio summary JSON via `portfolio summary` (`kite-cli` v0.2.10+).
    pub fn portfolio_summary(&self) -> Result<Value, KiteError> {
        self.run_checked(&["portfolio".to_owned(), "summary".to_owned()])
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
        parse_quote_entry(entry)
    }

    /// Fetches 5-level L2 quotes for one or more `EXCHANGE:SYMBOL` instruments in a single
    /// `kite --json market quote <SYMBOLS...>` invocation (zero floats).
    pub fn market_quotes(
        &self,
        symbols: &[String],
    ) -> Result<std::collections::BTreeMap<String, L2Tick>, KiteError> {
        if symbols.is_empty() {
            return Ok(std::collections::BTreeMap::new());
        }
        let mut args = vec!["market".to_owned(), "quote".to_owned()];
        for sym in symbols {
            validate_param("symbol", sym)?;
            args.push(sym.clone());
        }
        let v = self.run_checked(&args)?;
        let obj = v
            .as_object()
            .ok_or_else(|| KiteError::Parse("market quote output must be a JSON object".to_owned()))?;
        let mut out = std::collections::BTreeMap::new();
        for (key, entry) in obj {
            if let Ok(tick) = parse_quote_entry(entry) {
                out.insert(key.clone(), tick);
            }
        }
        Ok(out)
    }

    /// Resolves a list of `EXCHANGE:SYMBOL` strings into `token -> (exchange, tradingsymbol)`
    /// plus any initial quote snapshots via `market quote`, falling back per-symbol to
    /// `market resolve` if quote data is unavailable.
    pub fn resolve_symbols_via_quote(
        &self,
        symbols: &[String],
    ) -> (TokenSymbolMap, Vec<(String, L2Tick)>) {
        let mut token_to_symbol = std::collections::HashMap::new();
        let mut initial_ticks = Vec::new();

        if let Ok(quotes) = self.market_quotes(symbols) {
            for (key, tick) in quotes {
                let (exch, sym) = split_exchange_symbol(&key);
                let display = format!("{exch}:{sym}");
                token_to_symbol.insert(tick.instrument_token.0, (exch, sym));
                initial_ticks.push((display, tick));
            }
        }

        for raw in symbols {
            let (req_exch, req_sym) = split_exchange_symbol(raw);
            let already_mapped = token_to_symbol
                .values()
                .any(|(e, s)| e == &req_exch && s == &req_sym);
            if !already_mapped {
                if let Ok(resolved) = self.market_resolve(raw) {
                    let ex = resolved.exchange.trim().to_ascii_uppercase();
                    let sy = resolved.tradingsymbol.trim().to_ascii_uppercase();
                    token_to_symbol.insert(
                        resolved.instrument_token,
                        (if ex.is_empty() { req_exch } else { ex }, sy),
                    );
                }
            }
        }

        (token_to_symbol, initial_ticks)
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

fn split_exchange_symbol(raw: &str) -> (String, String) {
    let trimmed = raw.trim();
    if let Some((ex, sym)) = trimmed.split_once(':') {
        let ex_up = ex.trim().to_ascii_uppercase();
        let sym_up = sym.trim().to_ascii_uppercase();
        (
            if ex_up.is_empty() {
                "NSE".to_owned()
            } else {
                ex_up
            },
            sym_up,
        )
    } else {
        let sym_up = trimmed.to_ascii_uppercase();
        let inferred = if sym_up.ends_with("CE")
            || sym_up.ends_with("PE")
            || sym_up.ends_with("FUT")
        {
            "NFO"
        } else {
            "NSE"
        };
        (inferred.to_owned(), sym_up)
    }
}

fn parse_quote_entry(entry: &Value) -> Result<L2Tick, KiteError> {
    let token = u32::try_from(
        parse_json_u64(&entry["instrument_token"])
            .ok_or_else(|| KiteError::Parse("missing instrument_token".to_owned()))?,
    )
    .map_err(|_| KiteError::Parse("instrument_token overflow".to_owned()))?;

    let last_price = parse_json_price(&entry["last_price"])?;
    let last_qty = Qty::from_raw(parse_json_i64(&entry["last_quantity"]).unwrap_or(0));
    let volume = parse_json_u64(&entry["volume"]).unwrap_or(0);
    let oi = parse_json_u64(&entry["oi"]).unwrap_or(0);
    let bids = parse_depth_side(&entry["depth"]["buy"])?;
    let asks = parse_depth_side(&entry["depth"]["sell"])?;

    Ok(L2Tick {
        instrument_token: InstrumentToken(token),
        ts_ns: 0,
        last_price,
        last_qty,
        volume,
        oi,
        bids,
        asks,
    })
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

/// Parses a `kite --json doctor` payload supporting both `kite 0.3.0` (`api`, `auth`)
/// and legacy (`session`, flat `authenticated`/`user_id`) schemas.
/// Never reads or logs `auth.access_token.value`.
#[must_use]
pub fn parse_doctor_report(v: &Value) -> DoctorReport {
    let ok = v["ok"].as_bool().unwrap_or(false);
    let version = v["version"].as_str().unwrap_or("unknown").to_owned();
    let auth_access_present = v["auth"]["access_token"]["present"]
        .as_bool()
        .unwrap_or(false);
    let api_ok = v["api"]["ok"].as_bool();

    let authenticated = if ok || (auth_access_present && api_ok != Some(false)) {
        true
    } else if let Some(a) = v["session"]["authenticated"].as_bool() {
        a
    } else {
        v["authenticated"].as_bool().unwrap_or(false)
    };

    let user_id = if v["auth"]["user_id"]["present"].as_bool() == Some(true) {
        let val = v["auth"]["user_id"]["value"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        Some(val.unwrap_or("********").to_owned())
    } else {
        v["auth"]["user_id"]
            .as_str()
            .or_else(|| v["session"]["user_id"].as_str())
            .or_else(|| v["user_id"].as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };

    DoctorReport {
        ok,
        version,
        authenticated,
        user_id,
    }
}

/// Parses a JSON integer that may be encoded as a whole number or decimal (e.g. `1901380.0`)
/// into `u64` without using IEEE-754 floats.
fn parse_json_u64(v: &Value) -> Option<u64> {
    match v {
        Value::Number(n) => {
            if let Some(u) = n.as_u64() {
                return Some(u);
            }
            let s = n.to_string();
            let int_part = s.split('.').next().unwrap_or("");
            int_part.parse::<u64>().ok()
        }
        Value::String(s) => {
            let trimmed = s.trim();
            let int_part = trimmed.split('.').next().unwrap_or("");
            int_part.parse::<u64>().ok()
        }
        _ => None,
    }
}

/// Parses a JSON signed integer that may be encoded as a whole number or decimal (e.g. `1901380.0`)
/// into `i64` without using IEEE-754 floats.
fn parse_json_i64(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                return Some(i);
            }
            if let Some(u) = n.as_u64() {
                return i64::try_from(u).ok();
            }
            let s = n.to_string();
            let int_part = s.split('.').next().unwrap_or("");
            int_part.parse::<i64>().ok()
        }
        Value::String(s) => {
            let trimmed = s.trim();
            let int_part = trimmed.split('.').next().unwrap_or("");
            int_part.parse::<i64>().ok()
        }
        _ => None,
    }
}

/// Infers default NSE/BSE F&O lot size when omitted by `kite 0.3.0` `options chain`.
#[must_use]
pub fn infer_default_lot_size(underlying: &str) -> i64 {
    match underlying.trim().to_ascii_uppercase().as_str() {
        "NIFTY" | "NIFTY 50" | "NIFTY50" => 65,
        "BANKNIFTY" | "NIFTY BANK" => 30,
        "FINNIFTY" | "NIFTY FIN SERVICE" => 60,
        "MIDCPNIFTY" | "NIFTY MID SELECT" => 120,
        "SENSEX" => 20,
        "BANKEX" => 30,
        _ => 1,
    }
}

/// Converts a civil Gregorian date (`year`, `month`, `day`) to days since Unix epoch (`1970-01-01`).
fn days_from_civil(year: i64, month: u32, day: u32) -> Option<i64> {
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = u64::try_from(y - era * 400).ok()?;
    let m = u64::from(month);
    let d = u64::from(day);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let doe_i64 = i64::try_from(doe).ok()?;
    Some(era * 146_097 + doe_i64 - 719_468)
}

fn days_to_expiry_from_epoch_day(today_ist_days: i64, expiry: &str) -> Option<u32> {
    let trimmed = expiry.trim();
    let mut parts = trimmed.split('-');
    let year: i64 = parts.next()?.parse().ok()?;
    let month: u32 = parts.next()?.parse().ok()?;
    let day: u32 = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    let exp_days = days_from_civil(year, month, day)?;
    let diff = exp_days.saturating_sub(today_ist_days).max(1);
    Some(u32::try_from(diff).unwrap_or(u32::MAX))
}

/// Computes days to expiry from an ISO `YYYY-MM-DD` date relative to the current IST (`UTC+05:30`)
/// civil date, clamped to `>= 1`. Falls back to `7` if `expiry` is empty or invalid.
#[must_use]
pub fn days_to_expiry_from_ist(expiry: &str) -> u32 {
    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0_i64, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX));
    let ist_secs = now_secs.saturating_add(19_800);
    let today_ist_days = ist_secs.div_euclid(86_400);
    days_to_expiry_from_epoch_day(today_ist_days, expiry).unwrap_or(7)
}

fn map_api_error(stdout: &str, stderr: &str) -> KiteError {
    if let Ok(v) = serde_json::from_str::<Value>(stdout) {
        if v["ok"].as_bool() == Some(false)
            && v["auth"]["access_token"]["present"].as_bool() == Some(false)
        {
            return KiteError::MissingSession(
                "not logged in; run 'kite auth login'".to_owned(),
            );
        }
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
            "Error" if message.to_ascii_lowercase().contains("session expired") => {
                KiteError::MissingSession(message)
            }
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

/// Resolved instrument metadata returned by `market resolve`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedInstrument {
    /// Numeric exchange instrument token.
    pub instrument_token: u32,
    /// Exchange ticker.
    pub exchange: String,
    /// Trading symbol.
    pub tradingsymbol: String,
    /// Lot size (1 for cash equities).
    pub lot_size: i64,
}

/// One side (CE or PE) of an option-chain strike row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OptionLeg {
    /// Exchange instrument token.
    pub instrument_token: u32,
    /// Trading symbol.
    pub tradingsymbol: String,
    /// Last traded premium (zero-float).
    pub last_price: Price,
    /// Open interest.
    pub oi: i64,
    /// Change in open interest.
    pub oi_change: i64,
    /// Traded volume.
    pub volume: u64,
}

/// One strike row containing Call and Put legs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OptionStrikeRow {
    /// Strike price scaled via [`Price`].
    pub strike: Price,
    /// Expiry date (`YYYY-MM-DD`).
    pub expiry: String,
    /// Call option leg.
    pub call: OptionLeg,
    /// Put option leg.
    pub put: OptionLeg,
}

/// Full option-chain snapshot returned by `options chain`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OptionChain {
    /// Underlying index or equity symbol (e.g., `NIFTY`).
    pub underlying: String,
    /// Spot price scaled via [`Price`].
    pub spot_price: Price,
    /// Expiry date (`YYYY-MM-DD`).
    pub expiry: String,
    /// Contract lot size.
    pub lot_size: i64,
    /// Ordered strike rows.
    pub strikes: Vec<OptionStrikeRow>,
}

/// Historical OHLCV+OI candle returned by `historical candles`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Candle {
    /// Instrument token associated with the candle.
    pub instrument_token: u32,
    /// Timestamp string as returned by `kite-cli`.
    pub timestamp: String,
    /// Open price (zero-float).
    pub open: Price,
    /// High price (zero-float).
    pub high: Price,
    /// Low price (zero-float).
    pub low: Price,
    /// Close price (zero-float).
    pub close: Price,
    /// Traded volume.
    pub volume: i64,
    /// Open interest (`0` if omitted).
    pub oi: i64,
}

/// Polite rate-limiting pacer: max 1 quote req/sec and max 3 historical candle req/sec.
#[derive(Debug, Clone)]
pub struct KiteRatePacer {
    last_quote: Option<std::time::Instant>,
    last_historical: Option<std::time::Instant>,
}

impl Default for KiteRatePacer {
    fn default() -> Self {
        Self::new()
    }
}

impl KiteRatePacer {
    /// Creates a new pacer ready to permit immediate first requests.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            last_quote: None,
            last_historical: None,
        }
    }

    /// Sleeps only as long as needed to stay at or below 1 quote request/sec.
    pub fn pace_quote(&mut self) {
        let min_gap = std::time::Duration::from_millis(1_000);
        if let Some(prev) = self.last_quote {
            let elapsed = prev.elapsed();
            if elapsed < min_gap {
                std::thread::sleep(min_gap - elapsed);
            }
        }
        self.last_quote = Some(std::time::Instant::now());
    }

    /// Sleeps only as long as needed to stay at or below 3 historical candle requests/sec.
    pub fn pace_historical(&mut self) {
        let min_gap = std::time::Duration::from_millis(334);
        if let Some(prev) = self.last_historical {
            let elapsed = prev.elapsed();
            if elapsed < min_gap {
                std::thread::sleep(min_gap - elapsed);
            }
        }
        self.last_historical = Some(std::time::Instant::now());
    }
}

/// Parses one NDJSON tick line emitted by `kite --json stream ticks --mode full` into [`L2Tick`].
pub fn parse_ndjson_tick(line: &str) -> Result<L2Tick, KiteError> {
    let v: Value = serde_json::from_str(line).map_err(|e| KiteError::Parse(e.to_string()))?;
    let token = u32::try_from(
        v["instrument_token"]
            .as_u64()
            .ok_or_else(|| KiteError::Parse("tick missing instrument_token".to_owned()))?,
    )
    .map_err(|_| KiteError::Parse("instrument_token overflow".to_owned()))?;
    let last_price = parse_json_price(&v["last_price"])?;
    let last_qty = Qty::from_raw(v["last_traded_quantity"].as_i64().unwrap_or(0));
    let volume = v["volume_traded"]
        .as_u64()
        .or_else(|| v["volume"].as_u64())
        .unwrap_or(0);
    let oi = v["oi"].as_u64().unwrap_or(0);
    let ts_ns = v["timestamp_ns"].as_u64().unwrap_or(0);
    let bids = parse_depth_side(&v["depth"]["buy"])?;
    let asks = parse_depth_side(&v["depth"]["sell"])?;

    Ok(L2Tick {
        instrument_token: InstrumentToken(token),
        ts_ns,
        last_price,
        last_qty,
        volume,
        oi,
        bids,
        asks,
    })
}

impl KiteAdapter {
    /// Resolves a symbol string into its instrument token via `market resolve`.
    /// Supports both `kite 0.3.0` (`{"matches": [{...}]}`) and legacy flat objects.
    pub fn market_resolve(&self, symbol: &str) -> Result<ResolvedInstrument, KiteError> {
        validate_param("symbol", symbol)?;
        let v = self.run_checked(&["market".to_owned(), "resolve".to_owned(), symbol.to_owned()])?;
        parse_resolved_instrument(&v, symbol)
    }

    /// Fetches an option-chain snapshot via `options chain`.
    pub fn options_chain(
        &self,
        underlying: &str,
        expiry: Option<&str>,
        strikes: Option<u32>,
    ) -> Result<OptionChain, KiteError> {
        validate_param("underlying", underlying)?;
        let mut args = vec![
            "options".to_owned(),
            "chain".to_owned(),
            underlying.to_owned(),
        ];
        if let Some(exp) = expiry {
            validate_param("expiry", exp)?;
            args.push("--expiry".to_owned());
            args.push(exp.to_owned());
        }
        if let Some(n) = strikes {
            args.push("--strikes".to_owned());
            args.push(n.to_string());
        }
        let v = self.run_checked(&args)?;
        parse_option_chain(&v, underlying)
    }

    /// Fetches historical OHLCV+OI candles via `historical candles`.
    pub fn historical_candles(
        &self,
        token: u32,
        interval: &str,
        from: &str,
        to: &str,
        include_oi: bool,
    ) -> Result<Vec<Candle>, KiteError> {
        validate_param("interval", interval)?;
        let mut args = vec![
            "historical".to_owned(),
            "candles".to_owned(),
            "--instrument-token".to_owned(),
            token.to_string(),
            "--interval".to_owned(),
            interval.to_owned(),
            "--from".to_owned(),
            from.to_owned(),
            "--to".to_owned(),
            to.to_owned(),
        ];
        if include_oi {
            args.push("--oi".to_owned());
        }
        let v = self.run_checked(&args)?;
        let arr = v
            .as_array()
            .ok_or_else(|| KiteError::Parse("candles output must be a JSON array".to_owned()))?;
        let mut out = Vec::with_capacity(arr.len());
        for item in arr {
            let Some(cols) = item.as_array() else {
                return Err(KiteError::Parse("candle entry must be an array".to_owned()));
            };
            if cols.len() < 6 {
                return Err(KiteError::Parse("candle entry shorter than 6 fields".to_owned()));
            }
            out.push(Candle {
                instrument_token: token,
                timestamp: cols[0].as_str().unwrap_or("").to_owned(),
                open: parse_json_price(&cols[1])?,
                high: parse_json_price(&cols[2])?,
                low: parse_json_price(&cols[3])?,
                close: parse_json_price(&cols[4])?,
                volume: cols[5].as_i64().unwrap_or(0),
                oi: cols.get(6).and_then(Value::as_i64).unwrap_or(0),
            });
        }
        Ok(out)
    }
}

fn now_utc_millis_i64() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0_i64, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

fn sanitize_account_error(err: &KiteError) -> String {
    match err {
        KiteError::MissingSession(_) => "not connected — run \"kite auth login\"".to_owned(),
        KiteError::CloudflareBlocked(_) => "blocked by Cloudflare challenge".to_owned(),
        KiteError::TooManyRequests(_) => "rate limited by Kite API".to_owned(),
        KiteError::Spawn(_) => "kite CLI binary not found on PATH".to_owned(),
        KiteError::ProcessExit { stderr, .. } if stderr.to_ascii_lowercase().contains("timed out") => {
            "kite CLI request timed out".to_owned()
        }
        other => {
            let msg = other.to_string();
            msg.chars().take(120).collect()
        }
    }
}

#[inline]
fn round_div_100_i128(raw: i128) -> i128 {
    if raw >= 0 {
        raw.saturating_add(50) / 100
    } else {
        raw.saturating_sub(50) / 100
    }
}

fn parse_json_paise(v: &Value) -> Option<i64> {
    if v.is_null() {
        return None;
    }
    let price = parse_json_price(v).ok()?;
    let paise = round_div_100_i128(i128::from(price.raw()));
    i64::try_from(paise).ok()
}

/// Parses Zerodha `user margins --json` output into `(available_margin_paise, used_margin_paise)`
/// using strictly zero-float fixed-point math.
#[must_use]
pub fn parse_user_margins_paise(v: &Value) -> (i64, i64) {
    let eq = &v["equity"];
    let available = parse_json_paise(&eq["available"]["live_balance"])
        .or_else(|| parse_json_paise(&eq["net"]))
        .or_else(|| parse_json_paise(&eq["available"]["cash"]))
        .unwrap_or(0);
    let used = parse_json_paise(&eq["utilised"]["debits"]).unwrap_or(0);
    (available, used)
}

/// Parses Zerodha `portfolio holdings --json` output combining CNC (`quantity + t1_quantity +
/// collateral_quantity`) and MTF (`mtf.quantity`) in exact `i128` paise arithmetic (zero floats).
/// Returns `(holdings_count, invested_paise, current_paise, pnl_paise, top_5_holdings)`.
#[must_use]
pub fn parse_holdings_summary(
    v: &Value,
) -> (usize, i64, i64, i64, Vec<KiteHoldingSummary>) {
    let arr_opt = v
        .as_array()
        .or_else(|| v.get("holdings").and_then(Value::as_array))
        .or_else(|| v.get("data").and_then(Value::as_array));
    let Some(items) = arr_opt else {
        return (0, 0, 0, 0, Vec::new());
    };

    let mut total_invested: i128 = 0;
    let mut total_current: i128 = 0;
    let mut rows: Vec<(i64, KiteHoldingSummary)> = Vec::new();

    for item in items {
        let cnc_qty = parse_json_i64(&item["quantity"])
            .unwrap_or(0)
            .saturating_add(parse_json_i64(&item["t1_quantity"]).unwrap_or(0))
            .saturating_add(parse_json_i64(&item["collateral_quantity"]).unwrap_or(0));
        let mtf_qty = parse_json_i64(&item["mtf"]["quantity"]).unwrap_or(0);
        let total_qty = cnc_qty.saturating_add(mtf_qty);
        if total_qty <= 0 {
            continue;
        }

        let cnc_avg_e4 = parse_json_price(&item["average_price"])
            .map_or(0_i128, |p| i128::from(p.raw()));
        let mtf_avg_e4 = if item["mtf"]["average_price"].is_null() {
            cnc_avg_e4
        } else {
            parse_json_price(&item["mtf"]["average_price"])
                .map_or(cnc_avg_e4, |p| i128::from(p.raw()))
        };
        let ltp_e4 = parse_json_price(&item["last_price"])
            .map_or(0_i128, |p| i128::from(p.raw()));

        let invested_raw = i128::from(cnc_qty)
            .saturating_mul(cnc_avg_e4)
            .saturating_add(i128::from(mtf_qty).saturating_mul(mtf_avg_e4));
        let current_raw = i128::from(total_qty).saturating_mul(ltp_e4);
        let invested_paise = round_div_100_i128(invested_raw);
        let current_paise = round_div_100_i128(current_raw);
        let pnl_paise = current_paise.saturating_sub(invested_paise);
        let avg_raw = invested_raw / i128::from(total_qty);
        let avg_paise = round_div_100_i128(avg_raw);

        total_invested = total_invested.saturating_add(invested_paise);
        total_current = total_current.saturating_add(current_paise);

        let symbol = item["tradingsymbol"]
            .as_str()
            .unwrap_or("")
            .trim()
            .to_ascii_uppercase();
        let exchange = item["exchange"]
            .as_str()
            .unwrap_or("NSE")
            .trim()
            .to_ascii_uppercase();
        let cur_i64 = i64::try_from(current_paise).unwrap_or(0);
        rows.push((
            cur_i64,
            KiteHoldingSummary {
                symbol,
                exchange,
                total_qty,
                cnc_qty,
                mtf_qty,
                avg_paise: i64::try_from(avg_paise).unwrap_or(0),
                ltp_paise: i64::try_from(round_div_100_i128(ltp_e4)).unwrap_or(0),
                pnl_paise: i64::try_from(pnl_paise).unwrap_or(0),
            },
        ));
    }

    let holdings_count = rows.len();
    rows.sort_by(|a, b| {
        b.0.abs()
            .cmp(&a.0.abs())
            .then_with(|| a.1.symbol.cmp(&b.1.symbol))
    });
    let top_holdings: Vec<KiteHoldingSummary> = rows.into_iter().take(5).map(|(_, h)| h).collect();
    let total_pnl = total_current.saturating_sub(total_invested);

    (
        holdings_count,
        i64::try_from(total_invested).unwrap_or(0),
        i64::try_from(total_current).unwrap_or(0),
        i64::try_from(total_pnl).unwrap_or(0),
        top_holdings,
    )
}

/// Counts open/pending live orders in a Zerodha `orders list --json` payload.
#[must_use]
pub fn count_open_orders(v: &Value) -> usize {
    let arr_opt = v
        .as_array()
        .or_else(|| v.get("orders").and_then(Value::as_array))
        .or_else(|| v.get("data").and_then(Value::as_array));
    let Some(items) = arr_opt else {
        return 0;
    };
    items
        .iter()
        .filter(|o| {
            let st = o["status"].as_str().unwrap_or("").trim().to_ascii_uppercase();
            matches!(
                st.as_str(),
                "OPEN"
                    | "TRIGGER PENDING"
                    | "VALIDATION PENDING"
                    | "PUT ORDER REQ RECEIVED"
                    | "MODIFY VALIDATION PENDING"
                    | "MODIFY PENDING"
                    | "OPEN PENDING"
            )
        })
        .count()
}

/// Parses a `kite --json market resolve` payload supporting both `kite 0.3.0` (`matches[0]`)
/// and legacy flat instrument payloads.
pub fn parse_resolved_instrument(
    v: &Value,
    fallback_symbol: &str,
) -> Result<ResolvedInstrument, KiteError> {
    let node = v
        .get("matches")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .unwrap_or(v);
    let token = u32::try_from(
        parse_json_u64(&node["instrument_token"])
            .ok_or_else(|| KiteError::Parse("missing instrument_token".to_owned()))?,
    )
    .map_err(|_| KiteError::Parse("instrument_token overflow".to_owned()))?;
    let (fb_exch, fb_sym) = split_exchange_symbol(fallback_symbol);
    Ok(ResolvedInstrument {
        instrument_token: token,
        exchange: node["exchange"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&fb_exch)
            .to_owned(),
        tradingsymbol: node["tradingsymbol"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&fb_sym)
            .to_owned(),
        lot_size: parse_json_i64(&node["lot_size"]).unwrap_or(1),
    })
}

/// Parses a `kite --json options chain` payload supporting both `kite 0.3.0` (`spot`, `rows`,
/// decimal `oi`, `instrument`, omitted `lot_size`) and legacy (`spot_price`, `strikes`,
/// `instrument_token`, `tradingsymbol`) schemas with strictly zero IEEE-754 floats.
pub fn parse_option_chain(v: &Value, fallback_underlying: &str) -> Result<OptionChain, KiteError> {
    let spot_val = v
        .get("spot")
        .or_else(|| v.get("spot_price"))
        .ok_or_else(|| KiteError::Parse("option chain missing spot/spot_price".to_owned()))?;
    let spot_price = parse_json_price(spot_val)?;
    let underlying_str = v["underlying"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(fallback_underlying)
        .to_owned();
    let expiry_str = v["expiry"].as_str().unwrap_or("").to_owned();
    let lot_size = v
        .get("lot_size")
        .and_then(parse_json_i64)
        .filter(|&l| l > 0)
        .unwrap_or_else(|| infer_default_lot_size(&underlying_str));
    let raw_strikes = v
        .get("rows")
        .or_else(|| v.get("strikes"))
        .and_then(Value::as_array)
        .ok_or_else(|| KiteError::Parse("option chain missing rows/strikes array".to_owned()))?;

    let mut rows = Vec::with_capacity(raw_strikes.len());
    for row in raw_strikes {
        rows.push(OptionStrikeRow {
            strike: parse_json_price(&row["strike"])?,
            expiry: row["expiry"].as_str().unwrap_or(&expiry_str).to_owned(),
            call: parse_option_leg(&row["call"])?,
            put: parse_option_leg(&row["put"])?,
        });
    }
    Ok(OptionChain {
        underlying: underlying_str,
        spot_price,
        expiry: expiry_str,
        lot_size,
        strikes: rows,
    })
}

fn parse_option_leg(v: &Value) -> Result<OptionLeg, KiteError> {
    let token = v
        .get("instrument_token")
        .and_then(parse_json_u64)
        .and_then(|t| u32::try_from(t).ok())
        .unwrap_or(0);
    let tradingsymbol = v["tradingsymbol"]
        .as_str()
        .or_else(|| v["instrument"].as_str())
        .unwrap_or("")
        .to_owned();
    let last_price = if v["last_price"].is_null() {
        Price::ZERO
    } else {
        parse_json_price(&v["last_price"])?
    };
    Ok(OptionLeg {
        instrument_token: token,
        tradingsymbol,
        last_price,
        oi: parse_json_i64(&v["oi"]).unwrap_or(0),
        oi_change: parse_json_i64(&v["oi_change"]).unwrap_or(0),
        volume: parse_json_u64(&v["volume"]).unwrap_or(0),
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn parse_doctor_kite_030_logged_in_and_legacy_shapes() {
        let v030: Value = serde_json::json!({
            "api": { "checked": true, "endpoint": "/user/margins", "ok": true },
            "auth": {
                "access_token": { "present": true, "value": "SbCV...LGbg" },
                "api_key": "kitecli",
                "user_id": { "present": true, "value": "********" }
            },
            "config": { "exists": true, "path": "C:\\Users\\test\\.kite\\config.json" },
            "ok": true,
            "version": "0.3.0"
        });
        let rep = parse_doctor_report(&v030);
        assert!(rep.ok);
        assert_eq!(rep.version, "0.3.0");
        assert!(rep.authenticated);
        assert_eq!(rep.user_id.as_deref(), Some("********"));

        // --no-live with ok=false but access_token present and api.ok absent -> authenticated=true
        let v030_nolive: Value = serde_json::json!({
            "auth": {
                "access_token": { "present": true, "value": "redacted" },
                "user_id": { "present": true, "value": "" }
            },
            "ok": false,
            "version": "0.3.0"
        });
        let rep_nl = parse_doctor_report(&v030_nolive);
        assert!(rep_nl.authenticated);
        assert_eq!(rep_nl.user_id.as_deref(), Some("********"));

        // Legacy session shape
        let legacy: Value = serde_json::json!({
            "ok": true,
            "version": "0.2.9-mock",
            "session": { "authenticated": true, "user_id": "AB1234" }
        });
        let rep_leg = parse_doctor_report(&legacy);
        assert!(rep_leg.authenticated);
        assert_eq!(rep_leg.user_id.as_deref(), Some("AB1234"));

        // Legacy flat shape
        let flat: Value = serde_json::json!({
            "ok": false,
            "version": "0.2.8",
            "authenticated": true,
            "user_id": "XY9999"
        });
        let rep_flat = parse_doctor_report(&flat);
        assert!(rep_flat.authenticated);
        assert_eq!(rep_flat.user_id.as_deref(), Some("XY9999"));
    }

    #[test]
    fn map_api_error_detects_kite_030_logged_out_doctor() {
        let logged_out = r#"{
            "api": { "checked": false, "ok": false },
            "auth": {
                "access_token": { "present": false, "value": "" },
                "api_key": "kitecli",
                "user_id": { "present": false, "value": "" }
            },
            "ok": false,
            "version": "0.3.0"
        }"#;
        let err = map_api_error(logged_out, "");
        assert_eq!(
            err,
            KiteError::MissingSession("not logged in; run 'kite auth login'".to_owned())
        );
    }

    #[test]
    fn parse_option_chain_kite_030_exact_live_payload() {
        let raw: Value = serde_json::json!({
            "expiry": "2026-12-29",
            "rows": [
                {
                    "atm": false,
                    "call": {
                        "ask": null,
                        "bid": null,
                        "instrument": "NFO:NIFTY26DEC25200CE",
                        "last_price": 146.8,
                        "oi": 1901380.0,
                        "oi_change": null,
                        "spread": null,
                        "volume": 0
                    },
                    "put": {
                        "ask": null,
                        "bid": null,
                        "instrument": "NFO:NIFTY26DEC25200PE",
                        "last_price": 72.55,
                        "oi": 5761730.0,
                        "oi_change": null,
                        "spread": null,
                        "volume": 0
                    },
                    "strike": 25200.0
                },
                {
                    "atm": true,
                    "call": {
                        "ask": null,
                        "bid": null,
                        "instrument": "NFO:NIFTY26DEC25300CE",
                        "last_price": 94.3,
                        "oi": 7643935.0,
                        "oi_change": null,
                        "spread": null,
                        "volume": 0
                    },
                    "put": {
                        "ask": null,
                        "bid": null,
                        "instrument": "NFO:NIFTY26DEC25300PE",
                        "last_price": 121.15,
                        "oi": 6028555.0,
                        "oi_change": null,
                        "spread": null,
                        "volume": 0
                    },
                    "strike": 25300.0
                },
                {
                    "atm": false,
                    "call": {
                        "ask": null,
                        "bid": null,
                        "instrument": "NFO:NIFTY26DEC25400CE",
                        "last_price": 56.4,
                        "oi": 15748785.0,
                        "oi_change": null,
                        "spread": null,
                        "volume": 0
                    },
                    "put": {
                        "ask": null,
                        "bid": null,
                        "instrument": "NFO:NIFTY26DEC25400PE",
                        "last_price": 182.0,
                        "oi": 7223320.0,
                        "oi_change": null,
                        "spread": null,
                        "volume": 0
                    },
                    "strike": 25400.0
                }
            ],
            "spot": 25280.4,
            "underlying": "NIFTY",
            "window_pcr": 0.735853500209783
        });

        let chain = parse_option_chain(&raw, "NIFTY").unwrap();
        assert_eq!(chain.underlying, "NIFTY");
        assert_eq!(chain.expiry, "2026-12-29");
        assert_eq!(chain.spot_price, Price::from_raw(252_804_000));
        assert_eq!(chain.lot_size, 65);
        assert_eq!(chain.strikes.len(), 3);

        assert_eq!(chain.strikes[0].strike, Price::from_raw(252_000_000));
        assert_eq!(chain.strikes[0].call.tradingsymbol, "NFO:NIFTY26DEC25200CE");
        assert_eq!(chain.strikes[0].call.instrument_token, 0);
        assert_eq!(chain.strikes[0].call.last_price, Price::from_raw(1_468_000));
        assert_eq!(chain.strikes[0].call.oi, 1_901_380);
        assert_eq!(chain.strikes[0].call.oi_change, 0);
        assert_eq!(chain.strikes[0].call.volume, 0);
        assert_eq!(chain.strikes[0].put.last_price, Price::from_raw(725_500));
        assert_eq!(chain.strikes[0].put.oi, 5_761_730);

        assert_eq!(chain.strikes[2].call.oi, 15_748_785);
        assert_eq!(chain.strikes[2].put.last_price, Price::from_raw(1_820_000));
    }

    #[test]
    fn infer_default_lot_size_and_dynamic_dte() {
        assert_eq!(infer_default_lot_size("NIFTY"), 65);
        assert_eq!(infer_default_lot_size("BANKNIFTY"), 30);
        assert_eq!(infer_default_lot_size("FINNIFTY"), 60);
        assert_eq!(infer_default_lot_size("MIDCPNIFTY"), 120);
        assert_eq!(infer_default_lot_size("SENSEX"), 20);
        assert_eq!(infer_default_lot_size("BANKEX"), 30);
        assert_eq!(infer_default_lot_size("RELIANCE"), 1);

        let dec26 = days_from_civil(2026, 12, 26).unwrap();
        assert_eq!(days_to_expiry_from_epoch_day(dec26, "2026-12-29"), Some(3));
        assert_eq!(days_to_expiry_from_epoch_day(dec26, "2026-12-26"), Some(1));
        assert_eq!(days_to_expiry_from_epoch_day(dec26, "2026-12-20"), Some(1));
        assert_eq!(days_to_expiry_from_epoch_day(dec26, "invalid"), None);
        assert_eq!(days_to_expiry_from_ist("not-a-date"), 7);
    }

    #[test]
    fn parse_resolved_instrument_supports_kite_030_matches_envelope() {
        let v: Value = serde_json::json!({
            "exchange": null,
            "matches": [
                {
                    "exchange": "NSE",
                    "instrument_token": 408_065,
                    "instrument_type": "EQ",
                    "lot_size": 1,
                    "tradingsymbol": "INFY"
                }
            ],
            "symbol": "NSE:INFY"
        });
        let res = parse_resolved_instrument(&v, "NSE:INFY").unwrap();
        assert_eq!(res.instrument_token, 408_065);
        assert_eq!(res.exchange, "NSE");
        assert_eq!(res.tradingsymbol, "INFY");
        assert_eq!(res.lot_size, 1);
    }

    #[test]
    fn map_api_error_detects_v0210_session_expired_variants() {
        let missing = r#"{"ok":false,"error":{"type":"MissingSession","message":"no login"}}"#;
        assert!(matches!(
            map_api_error(missing, ""),
            KiteError::MissingSession(_)
        ));

        let expired = r#"{"ok":false,"error":{"type":"Error","message":"Session expired; run kite auth login"}}"#;
        assert!(matches!(
            map_api_error(expired, ""),
            KiteError::MissingSession(_)
        ));

        let cf = r#"{"ok":false,"error":{"type":"CloudflareBlocked","message":"challenge"}}"#;
        assert!(matches!(
            map_api_error(cf, ""),
            KiteError::CloudflareBlocked(_)
        ));

        let rl = r#"{"ok":false,"error":{"type":"TooManyRequests","message":"429"}}"#;
        assert!(matches!(
            map_api_error(rl, ""),
            KiteError::TooManyRequests(_)
        ));

        let other = r#"{"ok":false,"error":{"type":"Error","message":"invalid order"}}"#;
        assert!(matches!(map_api_error(other, ""), KiteError::Api { .. }));
    }

    #[test]
    fn parse_json_price_handles_string_and_number_without_floats() {
        assert_eq!(
            parse_json_price(&Value::String("1520.45".to_owned())),
            Ok(Price::from_raw(15_204_500))
        );
        assert_eq!(
            parse_json_price(&serde_json::json!(24500.25)),
            Ok(Price::from_raw(245_002_500))
        );
        assert!(parse_json_price(&Value::Bool(true)).is_err());
    }

    #[test]
    fn parse_holdings_summary_mixed_cnc_and_mtf_exact_paise_and_top_five_cap() {
        let holdings: Value = serde_json::json!([
            {
                "tradingsymbol": "INFY",
                "exchange": "NSE",
                "quantity": 6,
                "t1_quantity": 2,
                "collateral_quantity": 2,
                "average_price": "1480.00",
                "last_price": "1520.00",
                "mtf": {
                    "quantity": 5,
                    "average_price": "1510.00"
                }
            },
            {
                "tradingsymbol": "TCS",
                "exchange": "NSE",
                "quantity": 1,
                "average_price": 4000,
                "last_price": 4100.50
            },
            {
                "tradingsymbol": "SBIN",
                "exchange": "NSE",
                "quantity": 2,
                "average_price": 800,
                "last_price": 820
            },
            {
                "tradingsymbol": "RELIANCE",
                "exchange": "NSE",
                "quantity": 5,
                "average_price": 1250,
                "last_price": 1300
            },
            {
                "tradingsymbol": "HDFCBANK",
                "exchange": "NSE",
                "quantity": 4,
                "average_price": 1700,
                "last_price": 1750
            },
            {
                "tradingsymbol": "ICICIBANK",
                "exchange": "NSE",
                "quantity": 3,
                "average_price": 1200,
                "last_price": 1280
            },
            {
                "tradingsymbol": "ZEROQTY",
                "exchange": "NSE",
                "quantity": 0,
                "average_price": 100,
                "last_price": 120
            }
        ]);

        let (count, invested, current, pnl, top) = parse_holdings_summary(&holdings);
        assert_eq!(count, 6);
        assert_eq!(top.len(), 5);
        // INFY: cnc = 6+2+2 = 10 @ 1480 = 14800; mtf = 5 @ 1510 = 7550 -> invested 22350.00
        // current = 15 @ 1520 = 22800.00; pnl = +450.00; weighted avg = 1490.00
        let infy = &top[0];
        assert_eq!(infy.symbol, "INFY");
        assert_eq!(infy.cnc_qty, 10);
        assert_eq!(infy.mtf_qty, 5);
        assert_eq!(infy.total_qty, 15);
        assert_eq!(infy.avg_paise, 149_000);
        assert_eq!(infy.ltp_paise, 152_000);
        assert_eq!(infy.pnl_paise, 45_000);

        // Totals across all 6 active holdings:
        // invested: 22350 + 4000 + 1600 + 6250 + 6800 + 3600 = 44600.00 = 4_460_000 paise
        // current:  22800 + 4100.50 + 1640 + 6500 + 7000 + 3840 = 45880.50 = 4_588_050 paise
        // pnl:      1280.50 = 128_050 paise
        assert_eq!(invested, 4_460_000);
        assert_eq!(current, 4_588_050);
        assert_eq!(pnl, 128_050);
    }

    #[test]
    fn parse_user_margins_and_open_orders_count() {
        let margins: Value = serde_json::json!({
            "equity": {
                "net": 250000.25,
                "available": { "live_balance": 195400.75, "cash": 195000 },
                "utilised": { "debits": 54599.50 }
            }
        });
        assert_eq!(parse_user_margins_paise(&margins), (19_540_075, 5_459_950));

        let orders: Value = serde_json::json!([
            { "order_id": "1", "status": "COMPLETE" },
            { "order_id": "2", "status": "OPEN" },
            { "order_id": "3", "status": "TRIGGER PENDING" },
            { "order_id": "4", "status": "CANCELLED" }
        ]);
        assert_eq!(count_open_orders(&orders), 2);
    }

    #[test]
    fn account_snapshot_unauthenticated_fallback_hides_secrets() {
        let adapter = KiteAdapter::new(
            "/nonexistent/tapehelm_missing_kite_bin",
            ExecutionMode::ReadOnly,
        );
        let snap = adapter.account_snapshot(std::time::Duration::from_millis(500));
        assert!(!snap.authenticated);
        assert_eq!(snap.available_margin_paise, 0);
        assert_eq!(snap.used_margin_paise, 0);
        assert_eq!(snap.holdings_count, 0);
        assert_eq!(snap.open_orders_count, 0);
        assert!(snap.top_holdings.is_empty());
        assert!(snap.error.is_some());
    }
}
