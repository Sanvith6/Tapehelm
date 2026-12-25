//! PyO3 `abi3-py310` Python Strategy SDK bindings for Tapehelm (zero floats).

use pyo3::exceptions::PyRuntimeError;
use pyo3::prelude::*;
use pyo3::types::PyDict;
use tempfile::NamedTempFile;
use th_audit::{parse_console_csv, run_audit, AuditConfig};
use th_book::{L2Matcher, PaperLedger, Segment};
use th_chaos::{ChaosScenario, ChaosStep, OhlcBar, Sequencer, SplitMix64, Strategy, DEFAULT_TOKEN};
use th_core::{
    DepthLevel, Exchange, FillEvent, L2Tick, OrderIntent, OrderType, Price, Product, Qty, Side,
    SimulatedClock,
};
use th_risk::{RiskConfig, RiskKernel};
use th_store::{read_ticks_parquet_path, Warehouse};
use th_wal::{hash_to_hex, SyncPolicy, WalWriter};

const START_NS: u64 = 1_700_000_000_000_000_000;

/// Fixed-point 5-level L2 tick exposed to Python strategies (zero floats).
#[pyclass(name = "Tick", frozen)]
#[derive(Debug, Clone)]
pub struct PyTick {
    /// Instrument token.
    #[pyo3(get)]
    pub instrument_token: u32,
    /// Nanosecond timestamp.
    #[pyo3(get)]
    pub ts_ns: u64,
    /// Last traded price scaled by `10_000`.
    #[pyo3(get)]
    pub last_price_e4: i64,
    /// Best bid price scaled by `10_000`.
    #[pyo3(get)]
    pub best_bid_e4: i64,
    /// Best ask price scaled by `10_000`.
    #[pyo3(get)]
    pub best_ask_e4: i64,
    /// Cumulative volume.
    #[pyo3(get)]
    pub volume: u64,
    /// Open interest.
    #[pyo3(get)]
    pub oi: u64,
}

impl From<&L2Tick> for PyTick {
    fn from(t: &L2Tick) -> Self {
        Self {
            instrument_token: t.instrument_token.0,
            ts_ns: t.ts_ns,
            last_price_e4: t.last_price.raw(),
            best_bid_e4: t.bids[0].price.raw(),
            best_ask_e4: t.asks[0].price.raw(),
            volume: t.volume,
            oi: t.oi,
        }
    }
}

/// Fixed-point 1-minute OHLCV bar exposed to Python strategies.
#[pyclass(name = "Bar", frozen)]
#[derive(Debug, Clone)]
pub struct PyBar {
    /// Instrument token.
    #[pyo3(get)]
    pub instrument_token: u32,
    /// Bucket start timestamp in nanoseconds.
    #[pyo3(get)]
    pub bucket_start_ns: u64,
    /// Open price scaled by `10_000`.
    #[pyo3(get)]
    pub open_e4: i64,
    /// High price scaled by `10_000`.
    #[pyo3(get)]
    pub high_e4: i64,
    /// Low price scaled by `10_000`.
    #[pyo3(get)]
    pub low_e4: i64,
    /// Close price scaled by `10_000`.
    #[pyo3(get)]
    pub close_e4: i64,
    /// Accumulated bar volume.
    #[pyo3(get)]
    pub volume: u64,
}

impl From<&OhlcBar> for PyBar {
    fn from(b: &OhlcBar) -> Self {
        Self {
            instrument_token: b.instrument_token.0,
            bucket_start_ns: b.bucket_start_ns,
            open_e4: b.open.raw(),
            high_e4: b.high.raw(),
            low_e4: b.low.raw(),
            close_e4: b.close.raw(),
            volume: b.volume,
        }
    }
}

/// Execution fill event exposed to Python strategies.
#[pyclass(name = "Fill", frozen)]
#[derive(Debug, Clone)]
pub struct PyFill {
    /// Broker/sim order ID.
    #[pyo3(get)]
    pub order_id: String,
    /// Originating client order ID.
    #[pyo3(get)]
    pub client_order_id: String,
    /// Fill price scaled by `10_000`.
    #[pyo3(get)]
    pub fill_price_e4: i64,
    /// Filled quantity.
    #[pyo3(get)]
    pub fill_qty: i64,
    /// Total statutory + brokerage fee in paise.
    #[pyo3(get)]
    pub fee_paise: i64,
    /// `true` when partially filled.
    #[pyo3(get)]
    pub is_partial: bool,
}

impl From<&FillEvent> for PyFill {
    fn from(f: &FillEvent) -> Self {
        Self {
            order_id: f.order_id.clone(),
            client_order_id: f.client_order_id.clone(),
            fill_price_e4: f.fill_price.raw(),
            fill_qty: f.fill_qty.raw(),
            fee_paise: f.fee_paise,
            is_partial: f.is_partial,
        }
    }
}

/// Order intent returned from Python `on_tick` / `on_bar`.
#[pyclass(name = "OrderIntent")]
#[derive(Debug, Clone)]
pub struct PyOrderIntent {
    /// Deterministic idempotency key.
    #[pyo3(get, set)]
    pub client_order_id: String,
    /// Exchange (`NSE`/`NFO`/`BSE`/`BFO`).
    #[pyo3(get, set)]
    pub exchange: String,
    /// Trading symbol.
    #[pyo3(get, set)]
    pub symbol: String,
    /// Side (`BUY`/`SELL`).
    #[pyo3(get, set)]
    pub side: String,
    /// Order type (`MARKET`/`LIMIT`).
    #[pyo3(get, set)]
    pub order_type: String,
    /// Product (`NRML`/`MIS`/`CNC`).
    #[pyo3(get, set)]
    pub product: String,
    /// Positive order quantity.
    #[pyo3(get, set)]
    pub qty: i64,
    /// Optional limit price scaled by `10_000`.
    #[pyo3(get, set)]
    pub limit_price_e4: Option<i64>,
}

#[pymethods]
impl PyOrderIntent {
    /// Constructs a new zero-float order intent.
    #[new]
    #[pyo3(signature = (client_order_id, symbol, side, qty, exchange="NFO", order_type="MARKET", product="NRML", limit_price_e4=None))]
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        client_order_id: String,
        symbol: String,
        side: String,
        qty: i64,
        exchange: &str,
        order_type: &str,
        product: &str,
        limit_price_e4: Option<i64>,
    ) -> Self {
        Self {
            client_order_id,
            exchange: exchange.to_owned(),
            symbol,
            side,
            order_type: order_type.to_owned(),
            product: product.to_owned(),
            qty,
            limit_price_e4,
        }
    }
}

impl PyOrderIntent {
    fn to_core(&self) -> Option<OrderIntent> {
        let exchange = match self.exchange.to_ascii_uppercase().as_str() {
            "NSE" => Exchange::Nse,
            "BSE" => Exchange::Bse,
            "NFO" => Exchange::Nfo,
            "BFO" => Exchange::Bfo,
            "MCX" => Exchange::Mcx,
            "CDS" => Exchange::Cds,
            _ => return None,
        };
        let side = match self.side.to_ascii_uppercase().as_str() {
            "BUY" => Side::Buy,
            "SELL" => Side::Sell,
            _ => return None,
        };
        let order_type = match self.order_type.to_ascii_uppercase().as_str() {
            "MARKET" => OrderType::Market,
            "LIMIT" => OrderType::Limit,
            _ => return None,
        };
        let product = match self.product.to_ascii_uppercase().as_str() {
            "CNC" => Product::Cnc,
            "MIS" => Product::Mis,
            "NRML" => Product::Nrml,
            "MTF" => Product::Mtf,
            _ => return None,
        };
        let qty = Qty::new_positive(self.qty).ok()?;
        Some(OrderIntent {
            client_order_id: self.client_order_id.clone(),
            exchange,
            symbol: self.symbol.clone(),
            side,
            order_type,
            product,
            qty,
            limit_price: self.limit_price_e4.map(Price::from_raw),
            trigger_price: None,
        })
    }
}

/// Deterministic summary returned by [`ReplayRunner::run_chaos`].
#[pyclass(name = "RunReport", frozen)]
#[derive(Debug, Clone)]
pub struct PyRunReport {
    /// Total ticks replayed.
    #[pyo3(get)]
    pub ticks: u64,
    /// Total closed 1-minute bars emitted.
    #[pyo3(get)]
    pub bars: u64,
    /// Total orders submitted.
    #[pyo3(get)]
    pub orders_submitted: u64,
    /// Total orders allowed by `RiskKernel`.
    #[pyo3(get)]
    pub orders_allowed: u64,
    /// Total orders blocked by `RiskKernel`.
    #[pyo3(get)]
    pub orders_blocked: u64,
    /// Total fills executed.
    #[pyo3(get)]
    pub fills: u64,
    /// Net realized P&L in paise after fees.
    #[pyo3(get)]
    pub net_pnl_paise: i64,
    /// Total statutory fees paid in paise.
    #[pyo3(get)]
    pub fees_paise: i64,
    /// Deterministic SHA-256 hex digest of final state + WAL.
    #[pyo3(get)]
    pub final_state_hash: String,
    /// Median dispatch latency (ns).
    #[pyo3(get)]
    pub p50_ns: u64,
    /// 99th-percentile dispatch latency (ns).
    #[pyo3(get)]
    pub p99_ns: u64,
}

struct PyStrategyBridge<'py> {
    obj: &'py Bound<'py, PyAny>,
}

impl Strategy for PyStrategyBridge<'_> {
    fn on_tick(&mut self, tick: &L2Tick) -> Vec<OrderIntent> {
        let Ok(res) = self.obj.call_method1("on_tick", (PyTick::from(tick),)) else {
            return Vec::new();
        };
        extract_intents(&res)
    }

    fn on_bar(&mut self, bar: &OhlcBar) -> Vec<OrderIntent> {
        if !self.obj.hasattr("on_bar").unwrap_or(false) {
            return Vec::new();
        }
        let Ok(res) = self.obj.call_method1("on_bar", (PyBar::from(bar),)) else {
            return Vec::new();
        };
        extract_intents(&res)
    }

    fn on_fill(&mut self, fill: &FillEvent) {
        if self.obj.hasattr("on_fill").unwrap_or(false) {
            let _ = self.obj.call_method1("on_fill", (PyFill::from(fill),));
        }
    }
}

fn extract_intents(res: &Bound<'_, PyAny>) -> Vec<OrderIntent> {
    let Ok(items) = res.extract::<Vec<PyOrderIntent>>() else {
        return Vec::new();
    };
    items.iter().filter_map(PyOrderIntent::to_core).collect()
}

/// Deterministic offline chaos replay runner backed by Tapehelm's Rust `Sequencer`.
#[pyclass(name = "ReplayRunner")]
#[derive(Debug, Clone)]
pub struct ReplayRunner {
    starting_cash_paise: i64,
}

#[pymethods]
impl ReplayRunner {
    /// Creates a new runner with initial paper capital in paise (default ₹10,00,000).
    #[new]
    #[pyo3(signature = (starting_cash_paise=100_000_000))]
    pub fn new(starting_cash_paise: i64) -> Self {
        Self {
            starting_cash_paise,
        }
    }

    /// Replays a bundled chaos scenario through `RiskKernel` -> `L2Matcher` -> `PaperLedger` -> `WalWriter`.
    #[pyo3(signature = (scenario, ticks, seed, strategy))]
    pub fn run_chaos(
        &self,
        py: Python<'_>,
        scenario: &str,
        ticks: u64,
        seed: u64,
        strategy: &Bound<'_, PyAny>,
    ) -> PyResult<PyRunReport> {
        let scen = match scenario {
            "expiry-gamma-spike" => ChaosScenario::ExpiryGammaSpike,
            "rate-limit-429-storm" => ChaosScenario::RateLimit429Storm,
            "ws-blackout-partial-race" => ChaosScenario::WsBlackoutPartialRace,
            other => {
                return Err(PyRuntimeError::new_err(format!(
                    "unknown chaos scenario '{other}'"
                )));
            }
        };

        let tmp = NamedTempFile::new().map_err(|e| PyRuntimeError::new_err(e.to_string()))?;
        let (wal, _) = WalWriter::open_or_recover_with_policy(tmp.path(), SyncPolicy::Never)
            .map_err(|e| PyRuntimeError::new_err(e.to_string()))?;
        let risk = RiskKernel::new(RiskConfig {
            max_orders_per_sec: 100,
            max_order_value_paise: 100_000_000,
            max_symbol_exposure_paise: 200_000_000,
            ..Default::default()
        });
        let mut seq = Sequencer::new(
            SimulatedClock::new(START_NS),
            risk,
            L2Matcher::new(),
            PaperLedger::new(self.starting_cash_paise),
            wal,
        );

        let mut steps = scen.generate(seed, START_NS);
        let base_ticks = steps
            .iter()
            .filter(|s| matches!(s, ChaosStep::Tick(_)))
            .count() as u64;
        if ticks > base_ticks {
            let mut rng = SplitMix64::new(seed ^ 0xA5A5_5A5A_5A5A_A5A5);
            let mut mid_raw: i64 = 1_500_000;
            let mut ts = START_NS + base_ticks * 1_000_000_000;
            for j in 0..(ticks - base_ticks) {
                mid_raw = (mid_raw + rng.next_range_i64(-2_000, 2_000)).max(10_000);
                ts = ts.saturating_add(1_000_000_000);
                let bid = DepthLevel {
                    price: Price::from_raw(mid_raw - 500),
                    quantity: Qty::from_raw(150),
                    orders: 3,
                };
                let ask = DepthLevel {
                    price: Price::from_raw(mid_raw + 500),
                    quantity: Qty::from_raw(150),
                    orders: 3,
                };
                steps.push(ChaosStep::Tick(L2Tick {
                    instrument_token: DEFAULT_TOKEN,
                    ts_ns: ts,
                    last_price: Price::from_raw(mid_raw),
                    last_qty: Qty::from_raw(5),
                    volume: 50_000 + j,
                    oi: 10_000,
                    bids: [bid; 5],
                    asks: [ask; 5],
                }));
            }
        }

        let _ = py;
        let mut bridge = PyStrategyBridge { obj: strategy };
        let rep = seq
            .run_chaos_with_strategy(&steps, Segment::FnoOptions, &mut bridge)
            .map_err(|e| PyRuntimeError::new_err(e.to_string()))?;

        Ok(PyRunReport {
            ticks: rep.ticks,
            bars: rep.bars,
            orders_submitted: rep.orders_submitted,
            orders_allowed: rep.orders_allowed,
            orders_blocked: rep.orders_blocked,
            fills: rep.fills,
            net_pnl_paise: rep.net_pnl_paise,
            fees_paise: rep.fees_paise,
            final_state_hash: hash_to_hex(&rep.final_state_hash),
            p50_ns: rep.p50_ns,
            p99_ns: rep.p99_ns,
        })
    }

    /// Replays a single Parquet file or partition directory through the deterministic `Sequencer`.
    #[pyo3(signature = (path, strategy))]
    pub fn run_parquet(
        &self,
        py: Python<'_>,
        path: &str,
        strategy: &Bound<'_, PyAny>,
    ) -> PyResult<PyRunReport> {
        let ticks = read_ticks_parquet_path(path)
            .map_err(|e| PyRuntimeError::new_err(e.to_string()))?;
        let tmp = NamedTempFile::new().map_err(|e| PyRuntimeError::new_err(e.to_string()))?;
        let (wal, _) = WalWriter::open_or_recover_with_policy(tmp.path(), SyncPolicy::Never)
            .map_err(|e| PyRuntimeError::new_err(e.to_string()))?;
        let risk = RiskKernel::new(RiskConfig {
            max_orders_per_sec: 100,
            max_order_value_paise: 100_000_000,
            max_symbol_exposure_paise: 200_000_000,
            ..Default::default()
        });
        let start_ts = ticks.first().map_or(START_NS, |t| t.ts_ns);
        let mut seq = Sequencer::new(
            SimulatedClock::new(start_ts),
            risk,
            L2Matcher::new(),
            PaperLedger::new(self.starting_cash_paise),
            wal,
        );
        let steps: Vec<ChaosStep> = ticks.into_iter().map(ChaosStep::Tick).collect();
        let _ = py;
        let mut bridge = PyStrategyBridge { obj: strategy };
        let rep = seq
            .run_chaos_with_strategy(&steps, Segment::FnoOptions, &mut bridge)
            .map_err(|e| PyRuntimeError::new_err(e.to_string()))?;

        Ok(PyRunReport {
            ticks: rep.ticks,
            bars: rep.bars,
            orders_submitted: rep.orders_submitted,
            orders_allowed: rep.orders_allowed,
            orders_blocked: rep.orders_blocked,
            fills: rep.fills,
            net_pnl_paise: rep.net_pnl_paise,
            fees_paise: rep.fees_paise,
            final_state_hash: hash_to_hex(&rep.final_state_hash),
            p50_ns: rep.p50_ns,
            p99_ns: rep.p99_ns,
        })
    }

    /// Writes deterministic synthetic ticks to a Zstd Parquet partition (helper for tests/demos).
    #[pyo3(signature = (out_dir, ticks=50, seed=42))]
    pub fn write_sample_parquet(
        &self,
        out_dir: &str,
        ticks: u64,
        seed: u64,
    ) -> PyResult<String> {
        let mut rng = SplitMix64::new(seed);
        let mut mid_raw: i64 = 1_500_000;
        let mut ts = START_NS;
        let mut batch = Vec::with_capacity(ticks as usize);
        for j in 0..ticks {
            mid_raw = (mid_raw + rng.next_range_i64(-2_000, 2_000)).max(10_000);
            ts = ts.saturating_add(1_000_000_000);
            let bid = DepthLevel {
                price: Price::from_raw(mid_raw - 500),
                quantity: Qty::from_raw(150),
                orders: 3,
            };
            let ask = DepthLevel {
                price: Price::from_raw(mid_raw + 500),
                quantity: Qty::from_raw(150),
                orders: 3,
            };
            batch.push(L2Tick {
                instrument_token: DEFAULT_TOKEN,
                ts_ns: ts,
                last_price: Price::from_raw(mid_raw),
                last_qty: Qty::from_raw(5),
                volume: 50_000 + j,
                oi: 10_000,
                bids: [bid; 5],
                asks: [ask; 5],
            });
        }
        let wh = Warehouse::new(out_dir);
        let (path, _) = wh
            .write_ticks("2026-12-25", "sample", &batch)
            .map_err(|e| PyRuntimeError::new_err(e.to_string()))?;
        Ok(path.to_string_lossy().into_owned())
    }
}

/// Runs the read-only counterfactual trade autopsy against a Zerodha Console CSV file.
#[pyfunction]
#[pyo3(signature = (path, max_daily_loss_inr=3000))]
pub fn run_audit_csv<'py>(
    py: Python<'py>,
    path: &str,
    max_daily_loss_inr: i64,
) -> PyResult<Bound<'py, PyDict>> {
    let fills = parse_console_csv(path).map_err(|e| PyRuntimeError::new_err(e.to_string()))?;
    let cfg = AuditConfig {
        max_daily_loss_paise: max_daily_loss_inr.saturating_mul(100),
        ..Default::default()
    };
    let report = run_audit(&fills, cfg);
    let json_val =
        serde_json::to_value(report).map_err(|e| PyRuntimeError::new_err(e.to_string()))?;
    let json_str =
        serde_json::to_string(&json_val).map_err(|e| PyRuntimeError::new_err(e.to_string()))?;
    let json_mod = py.import("json")?;
    let parsed = json_mod.call_method1("loads", (json_str,))?;
    parsed.downcast_into::<PyDict>().map_err(Into::into)
}

/// Python module entrypoint (`import tapehelm`).
#[pymodule]
fn tapehelm(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_class::<PyTick>()?;
    m.add_class::<PyBar>()?;
    m.add_class::<PyFill>()?;
    m.add_class::<PyOrderIntent>()?;
    m.add_class::<PyRunReport>()?;
    m.add_class::<ReplayRunner>()?;
    m.add_function(wrap_pyfunction!(run_audit_csv, m)?)?;
    Ok(())
}
