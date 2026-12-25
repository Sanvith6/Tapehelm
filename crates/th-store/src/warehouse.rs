//! Pure-Rust Zstd-compressed partitioned Arrow/Parquet warehouse (zero floats, DuckDB-ready).

use crate::greeks::ChainGexReport;
use arrow_array::{Array, ArrayRef, Int64Array, RecordBatch, StringArray, UInt32Array, UInt64Array};
use arrow_schema::{DataType, Field, Schema};
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use parquet::arrow::ArrowWriter;
use parquet::basic::{Compression, ZstdLevel};
use parquet::file::properties::WriterProperties;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use th_core::{DepthLevel, InstrumentToken, L2Tick, Price, Qty};
use th_kite::Candle;
use thiserror::Error;

/// Errors produced by Parquet warehouse reads and writes.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum StoreError {
    /// Filesystem I/O error.
    #[error("store io error: {0}")]
    Io(String),
    /// Arrow schema or array error.
    #[error("arrow error: {0}")]
    Arrow(String),
    /// Parquet writer/reader error.
    #[error("parquet error: {0}")]
    Parquet(String),
}

/// Summary statistics for a partitioned Parquet warehouse root.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WarehouseStats {
    /// Number of Parquet files under `ticks/`.
    pub tick_files: u64,
    /// Number of Parquet files under `candles_1m/`.
    pub candle_files: u64,
    /// Number of Parquet files under `options_oi/`.
    pub options_files: u64,
    /// Total bytes across all Parquet files.
    pub total_bytes: u64,
}

/// Partitioned Zstd Parquet warehouse anchored at a root directory.
#[derive(Debug, Clone)]
pub struct Warehouse {
    root: PathBuf,
}

impl Warehouse {
    /// Opens (or prepares) a warehouse at `root`.
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Resolves the default warehouse path `~/.tapehelm/warehouse`.
    #[must_use]
    pub fn default_path() -> PathBuf {
        let home = std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map_or_else(|| PathBuf::from("."), PathBuf::from);
        home.join(".tapehelm").join("warehouse")
    }

    /// Returns the warehouse root directory.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Writes a batch of `L2Tick` snapshots to `ticks/<date>/ticks_<run_id>.parquet`.
    pub fn write_ticks(
        &self,
        date: &str,
        run_id: &str,
        ticks: &[L2Tick],
    ) -> Result<(PathBuf, u64), StoreError> {
        let path = self
            .root
            .join("ticks")
            .join(date)
            .join(format!("ticks_{run_id}.parquet"));
        let schema = ticks_schema();

        let n = ticks.len();
        let mut tokens = Vec::with_capacity(n);
        let mut ts = Vec::with_capacity(n);
        let mut ltp = Vec::with_capacity(n);
        let mut ltq = Vec::with_capacity(n);
        let mut vol = Vec::with_capacity(n);
        let mut oi = Vec::with_capacity(n);
        let mut bid_p: [Vec<i64>; 5] = std::array::from_fn(|_| Vec::with_capacity(n));
        let mut bid_q: [Vec<i64>; 5] = std::array::from_fn(|_| Vec::with_capacity(n));
        let mut ask_p: [Vec<i64>; 5] = std::array::from_fn(|_| Vec::with_capacity(n));
        let mut ask_q: [Vec<i64>; 5] = std::array::from_fn(|_| Vec::with_capacity(n));

        for t in ticks {
            tokens.push(t.instrument_token.0);
            ts.push(t.ts_ns);
            ltp.push(t.last_price.raw());
            ltq.push(t.last_qty.raw());
            vol.push(t.volume);
            oi.push(t.oi);
            for lvl in 0..5 {
                bid_p[lvl].push(t.bids[lvl].price.raw());
                bid_q[lvl].push(t.bids[lvl].quantity.raw());
                ask_p[lvl].push(t.asks[lvl].price.raw());
                ask_q[lvl].push(t.asks[lvl].quantity.raw());
            }
        }

        let mut cols: Vec<ArrayRef> = vec![
            Arc::new(UInt32Array::from(tokens)),
            Arc::new(UInt64Array::from(ts)),
            Arc::new(Int64Array::from(ltp)),
            Arc::new(Int64Array::from(ltq)),
            Arc::new(UInt64Array::from(vol)),
            Arc::new(UInt64Array::from(oi)),
        ];
        for lvl in 0..5 {
            cols.push(Arc::new(Int64Array::from(std::mem::take(&mut bid_p[lvl]))));
            cols.push(Arc::new(Int64Array::from(std::mem::take(&mut bid_q[lvl]))));
        }
        for lvl in 0..5 {
            cols.push(Arc::new(Int64Array::from(std::mem::take(&mut ask_p[lvl]))));
            cols.push(Arc::new(Int64Array::from(std::mem::take(&mut ask_q[lvl]))));
        }

        write_batch_zstd(&path, schema, cols)
    }

    /// Writes historical candles to `candles_1m/<date>/<token>.parquet`.
    pub fn write_candles(
        &self,
        date: &str,
        token: u32,
        candles: &[Candle],
    ) -> Result<(PathBuf, u64), StoreError> {
        let path = self
            .root
            .join("candles_1m")
            .join(date)
            .join(format!("{token}.parquet"));
        let schema = candles_schema();

        let cols: Vec<ArrayRef> = vec![
            Arc::new(UInt32Array::from(
                candles.iter().map(|c| c.instrument_token).collect::<Vec<_>>(),
            )),
            Arc::new(StringArray::from(
                candles.iter().map(|c| c.timestamp.as_str()).collect::<Vec<_>>(),
            )),
            Arc::new(Int64Array::from(
                candles.iter().map(|c| c.open.raw()).collect::<Vec<_>>(),
            )),
            Arc::new(Int64Array::from(
                candles.iter().map(|c| c.high.raw()).collect::<Vec<_>>(),
            )),
            Arc::new(Int64Array::from(
                candles.iter().map(|c| c.low.raw()).collect::<Vec<_>>(),
            )),
            Arc::new(Int64Array::from(
                candles.iter().map(|c| c.close.raw()).collect::<Vec<_>>(),
            )),
            Arc::new(Int64Array::from(
                candles.iter().map(|c| c.volume).collect::<Vec<_>>(),
            )),
            Arc::new(Int64Array::from(
                candles.iter().map(|c| c.oi).collect::<Vec<_>>(),
            )),
        ];

        write_batch_zstd(&path, schema, cols)
    }

    /// Writes an option-chain Greeks/GEX snapshot to `options_oi/<date>/<underlying>_<ts>.parquet`.
    pub fn write_options_oi(
        &self,
        date: &str,
        ts_label: &str,
        report: &ChainGexReport,
    ) -> Result<(PathBuf, u64), StoreError> {
        let path = self
            .root
            .join("options_oi")
            .join(date)
            .join(format!("{}_{ts_label}.parquet", report.underlying));
        let schema = options_schema();
        let rows = &report.rows;

        let cols: Vec<ArrayRef> = vec![
            Arc::new(StringArray::from(
                rows.iter().map(|_| report.underlying.as_str()).collect::<Vec<_>>(),
            )),
            Arc::new(Int64Array::from(
                rows.iter().map(|_| report.spot_price.raw()).collect::<Vec<_>>(),
            )),
            Arc::new(Int64Array::from(
                rows.iter().map(|r| r.strike.raw()).collect::<Vec<_>>(),
            )),
            Arc::new(StringArray::from(
                rows.iter().map(|r| r.expiry.as_str()).collect::<Vec<_>>(),
            )),
            Arc::new(Int64Array::from(
                rows.iter().map(|r| r.call_oi).collect::<Vec<_>>(),
            )),
            Arc::new(Int64Array::from(
                rows.iter().map(|r| r.put_oi).collect::<Vec<_>>(),
            )),
            Arc::new(Int64Array::from(
                rows.iter().map(|r| r.call_price.raw()).collect::<Vec<_>>(),
            )),
            Arc::new(Int64Array::from(
                rows.iter().map(|r| r.put_price.raw()).collect::<Vec<_>>(),
            )),
            Arc::new(Int64Array::from(
                rows.iter().map(|r| r.call_greeks.iv_bps).collect::<Vec<_>>(),
            )),
            Arc::new(Int64Array::from(
                rows.iter().map(|r| r.put_greeks.iv_bps).collect::<Vec<_>>(),
            )),
            Arc::new(Int64Array::from(
                rows.iter().map(|r| r.call_greeks.delta_e4).collect::<Vec<_>>(),
            )),
            Arc::new(Int64Array::from(
                rows.iter().map(|r| r.put_greeks.delta_e4).collect::<Vec<_>>(),
            )),
            Arc::new(Int64Array::from(
                rows.iter().map(|r| r.net_gex_inr).collect::<Vec<_>>(),
            )),
        ];

        write_batch_zstd(&path, schema, cols)
    }

    /// Walks the warehouse directory tree and counts Parquet files and total bytes.
    #[must_use]
    pub fn warehouse_stats(&self) -> WarehouseStats {
        let mut stats = WarehouseStats::default();
        collect_dir_stats(
            &self.root.join("ticks"),
            &mut stats.tick_files,
            &mut stats.total_bytes,
        );
        collect_dir_stats(
            &self.root.join("candles_1m"),
            &mut stats.candle_files,
            &mut stats.total_bytes,
        );
        collect_dir_stats(
            &self.root.join("options_oi"),
            &mut stats.options_files,
            &mut stats.total_bytes,
        );
        stats
    }
}

/// Reads archived `L2Tick` rows from either a single `.parquet` file or a directory tree
/// containing `.parquet` partition files (sorted deterministically by relative path, then stably
/// sorted by `(ts_ns, instrument_token, volume)`).
pub fn read_ticks_parquet_path(path: impl AsRef<Path>) -> Result<Vec<L2Tick>, StoreError> {
    let p = path.as_ref();
    if p.is_file() {
        let mut ticks = read_ticks_parquet(p)?;
        ticks.sort_by_key(|t| (t.ts_ns, t.instrument_token.0, t.volume));
        return Ok(ticks);
    }
    if !p.is_dir() {
        return Err(StoreError::Io(format!(
            "parquet path does not exist: {}",
            p.display()
        )));
    }
    let mut files = Vec::new();
    collect_parquet_files(p, &mut files)?;
    files.sort();
    if files.is_empty() {
        return Err(StoreError::Io(format!(
            "no .parquet files found under {}",
            p.display()
        )));
    }
    let mut out = Vec::new();
    for f in files {
        out.extend(read_ticks_parquet(&f)?);
    }
    out.sort_by_key(|t| (t.ts_ns, t.instrument_token.0, t.volume));
    Ok(out)
}

fn collect_parquet_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), StoreError> {
    let entries = fs::read_dir(dir).map_err(|e| StoreError::Io(e.to_string()))?;
    for entry_res in entries {
        let entry = entry_res.map_err(|e| StoreError::Io(e.to_string()))?;
        let p = entry.path();
        if p.is_dir() {
            collect_parquet_files(&p, out)?;
        } else if p.extension().and_then(|e| e.to_str()) == Some("parquet") {
            out.push(p);
        }
    }
    Ok(())
}

/// Reads archived `L2Tick` rows back from a Parquet file written by [`Warehouse::write_ticks`].
pub fn read_ticks_parquet(path: impl AsRef<Path>) -> Result<Vec<L2Tick>, StoreError> {
    let file = File::open(path.as_ref()).map_err(|e| StoreError::Io(e.to_string()))?;
    let builder = ParquetRecordBatchReaderBuilder::try_new(file)
        .map_err(|e| StoreError::Parquet(e.to_string()))?;
    let reader = builder
        .build()
        .map_err(|e| StoreError::Parquet(e.to_string()))?;

    let mut out = Vec::new();
    for batch_res in reader {
        let batch = batch_res.map_err(|e| StoreError::Parquet(e.to_string()))?;
        let tokens = col_u32(&batch, 0)?;
        let ts = col_u64(&batch, 1)?;
        let ltp = col_i64(&batch, 2)?;
        let ltq = col_i64(&batch, 3)?;
        let vol = col_u64(&batch, 4)?;
        let oi = col_u64(&batch, 5)?;

        for row in 0..batch.num_rows() {
            let mut bids = [DepthLevel::default(); 5];
            let mut asks = [DepthLevel::default(); 5];
            for lvl in 0..5 {
                let bp = col_i64(&batch, 6 + lvl * 2)?.value(row);
                let bq = col_i64(&batch, 6 + lvl * 2 + 1)?.value(row);
                bids[lvl] = DepthLevel {
                    price: Price::from_raw(bp),
                    quantity: Qty::from_raw(bq),
                    orders: 0,
                };
                let ap = col_i64(&batch, 16 + lvl * 2)?.value(row);
                let aq = col_i64(&batch, 16 + lvl * 2 + 1)?.value(row);
                asks[lvl] = DepthLevel {
                    price: Price::from_raw(ap),
                    quantity: Qty::from_raw(aq),
                    orders: 0,
                };
            }
            out.push(L2Tick {
                instrument_token: InstrumentToken(tokens.value(row)),
                ts_ns: ts.value(row),
                last_price: Price::from_raw(ltp.value(row)),
                last_qty: Qty::from_raw(ltq.value(row)),
                volume: vol.value(row),
                oi: oi.value(row),
                bids,
                asks,
            });
        }
    }
    Ok(out)
}

/// Reads archived [`Candle`] rows back from a Parquet file written by [`Warehouse::write_candles`].
pub fn read_candles_parquet(path: impl AsRef<Path>) -> Result<Vec<Candle>, StoreError> {
    let file = File::open(path.as_ref()).map_err(|e| StoreError::Io(e.to_string()))?;
    let builder = ParquetRecordBatchReaderBuilder::try_new(file)
        .map_err(|e| StoreError::Parquet(e.to_string()))?;
    let reader = builder
        .build()
        .map_err(|e| StoreError::Parquet(e.to_string()))?;

    let mut out = Vec::new();
    for batch_res in reader {
        let batch = batch_res.map_err(|e| StoreError::Parquet(e.to_string()))?;
        let token = col_u32(&batch, 0)?;
        let ts = col_str(&batch, 1)?;
        let open = col_i64(&batch, 2)?;
        let high = col_i64(&batch, 3)?;
        let low = col_i64(&batch, 4)?;
        let close = col_i64(&batch, 5)?;
        let vol = col_i64(&batch, 6)?;
        let oi = col_i64(&batch, 7)?;
        for row in 0..batch.num_rows() {
            out.push(Candle {
                instrument_token: token.value(row),
                timestamp: ts.value(row).to_owned(),
                open: Price::from_raw(open.value(row)),
                high: Price::from_raw(high.value(row)),
                low: Price::from_raw(low.value(row)),
                close: Price::from_raw(close.value(row)),
                volume: vol.value(row),
                oi: oi.value(row),
            });
        }
    }
    Ok(out)
}

/// Counts total rows in any Parquet file (useful for schema/row-count assertions).
pub fn count_parquet_rows(path: impl AsRef<Path>) -> Result<usize, StoreError> {
    let file = File::open(path.as_ref()).map_err(|e| StoreError::Io(e.to_string()))?;
    let builder = ParquetRecordBatchReaderBuilder::try_new(file)
        .map_err(|e| StoreError::Parquet(e.to_string()))?;
    let reader = builder
        .build()
        .map_err(|e| StoreError::Parquet(e.to_string()))?;
    let mut rows = 0usize;
    for batch_res in reader {
        let batch = batch_res.map_err(|e| StoreError::Parquet(e.to_string()))?;
        rows = rows.saturating_add(batch.num_rows());
    }
    Ok(rows)
}

fn ticks_schema() -> Arc<Schema> {
    let mut fields = vec![
        Field::new("instrument_token", DataType::UInt32, false),
        Field::new("ts_ns", DataType::UInt64, false),
        Field::new("last_price_e4", DataType::Int64, false),
        Field::new("last_qty", DataType::Int64, false),
        Field::new("volume", DataType::UInt64, false),
        Field::new("oi", DataType::UInt64, false),
    ];
    for lvl in 0..5 {
        fields.push(Field::new(format!("bid{lvl}_price_e4"), DataType::Int64, false));
        fields.push(Field::new(format!("bid{lvl}_qty"), DataType::Int64, false));
    }
    for lvl in 0..5 {
        fields.push(Field::new(format!("ask{lvl}_price_e4"), DataType::Int64, false));
        fields.push(Field::new(format!("ask{lvl}_qty"), DataType::Int64, false));
    }
    Arc::new(Schema::new(fields))
}

fn candles_schema() -> Arc<Schema> {
    Arc::new(Schema::new(vec![
        Field::new("instrument_token", DataType::UInt32, false),
        Field::new("timestamp", DataType::Utf8, false),
        Field::new("open_e4", DataType::Int64, false),
        Field::new("high_e4", DataType::Int64, false),
        Field::new("low_e4", DataType::Int64, false),
        Field::new("close_e4", DataType::Int64, false),
        Field::new("volume", DataType::Int64, false),
        Field::new("oi", DataType::Int64, false),
    ]))
}

fn options_schema() -> Arc<Schema> {
    Arc::new(Schema::new(vec![
        Field::new("underlying", DataType::Utf8, false),
        Field::new("spot_price_e4", DataType::Int64, false),
        Field::new("strike_e4", DataType::Int64, false),
        Field::new("expiry", DataType::Utf8, false),
        Field::new("call_oi", DataType::Int64, false),
        Field::new("put_oi", DataType::Int64, false),
        Field::new("call_price_e4", DataType::Int64, false),
        Field::new("put_price_e4", DataType::Int64, false),
        Field::new("call_iv_bps", DataType::Int64, false),
        Field::new("put_iv_bps", DataType::Int64, false),
        Field::new("call_delta_e4", DataType::Int64, false),
        Field::new("put_delta_e4", DataType::Int64, false),
        Field::new("net_gex_inr", DataType::Int64, false),
    ]))
}

fn write_batch_zstd(
    path: &Path,
    schema: Arc<Schema>,
    columns: Vec<ArrayRef>,
) -> Result<(PathBuf, u64), StoreError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| StoreError::Io(e.to_string()))?;
    }
    let batch = RecordBatch::try_new(schema.clone(), columns)
        .map_err(|e| StoreError::Arrow(e.to_string()))?;
    let file = File::create(path).map_err(|e| StoreError::Io(e.to_string()))?;
    let props = WriterProperties::builder()
        .set_compression(Compression::ZSTD(ZstdLevel::default()))
        .build();
    let mut writer = ArrowWriter::try_new(file, schema, Some(props))
        .map_err(|e| StoreError::Parquet(e.to_string()))?;
    writer
        .write(&batch)
        .map_err(|e| StoreError::Parquet(e.to_string()))?;
    let _meta = writer
        .close()
        .map_err(|e| StoreError::Parquet(e.to_string()))?;
    let bytes = fs::metadata(path)
        .map_err(|e| StoreError::Io(e.to_string()))?
        .len();
    Ok((path.to_path_buf(), bytes))
}

fn collect_dir_stats(dir: &Path, files: &mut u64, bytes: &mut u64) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            collect_dir_stats(&p, files, bytes);
        } else if p.extension().and_then(|e| e.to_str()) == Some("parquet") {
            *files = files.saturating_add(1);
            if let Ok(m) = fs::metadata(&p) {
                *bytes = bytes.saturating_add(m.len());
            }
        }
    }
}

fn col_i64(batch: &RecordBatch, idx: usize) -> Result<&Int64Array, StoreError> {
    batch
        .column(idx)
        .as_any()
        .downcast_ref::<Int64Array>()
        .ok_or_else(|| StoreError::Arrow(format!("column {idx} is not Int64")))
}

fn col_u64(batch: &RecordBatch, idx: usize) -> Result<&UInt64Array, StoreError> {
    batch
        .column(idx)
        .as_any()
        .downcast_ref::<UInt64Array>()
        .ok_or_else(|| StoreError::Arrow(format!("column {idx} is not UInt64")))
}

fn col_u32(batch: &RecordBatch, idx: usize) -> Result<&UInt32Array, StoreError> {
    batch
        .column(idx)
        .as_any()
        .downcast_ref::<UInt32Array>()
        .ok_or_else(|| StoreError::Arrow(format!("column {idx} is not UInt32")))
}

fn col_str(batch: &RecordBatch, idx: usize) -> Result<&StringArray, StoreError> {
    batch
        .column(idx)
        .as_any()
        .downcast_ref::<StringArray>()
        .ok_or_else(|| StoreError::Arrow(format!("column {idx} is not Utf8")))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::greeks::analyze_option_chain_gex;
    use tempfile::TempDir;
    use th_kite::{OptionChain, OptionLeg, OptionStrikeRow};

    #[test]
    fn parquet_roundtrip_ticks_candles_and_options_oi() {
        let dir = TempDir::new().unwrap();
        let wh = Warehouse::new(dir.path());

        let tick = L2Tick {
            instrument_token: InstrumentToken(408_065),
            ts_ns: 1_700_000_000_123,
            last_price: Price::from_decimal_str("1520.45").unwrap(),
            last_qty: Qty::from_raw(15),
            volume: 99_999,
            oi: 12_345,
            bids: [DepthLevel {
                price: Price::from_decimal_str("1520.40").unwrap(),
                quantity: Qty::from_raw(100),
                orders: 0,
            }; 5],
            asks: [DepthLevel {
                price: Price::from_decimal_str("1520.50").unwrap(),
                quantity: Qty::from_raw(80),
                orders: 0,
            }; 5],
        };
        let (tp, tb) = wh.write_ticks("2026-12-25", "r1", &[tick]).unwrap();
        assert!(tb > 0);
        let back = read_ticks_parquet(&tp).unwrap();
        assert_eq!(back, vec![tick]);

        let candle = Candle {
            instrument_token: 408_065,
            timestamp: "2026-12-25T09:15:00+0530".to_owned(),
            open: Price::from_decimal_str("1500.00").unwrap(),
            high: Price::from_decimal_str("1505.50").unwrap(),
            low: Price::from_decimal_str("1498.25").unwrap(),
            close: Price::from_decimal_str("1502.75").unwrap(),
            volume: 55_000,
            oi: 10_000,
        };
        let (cp, _) = wh
            .write_candles("2026-12-25", 408_065, std::slice::from_ref(&candle))
            .unwrap();
        assert_eq!(read_candles_parquet(&cp).unwrap(), vec![candle]);

        let chain = OptionChain {
            underlying: "NIFTY".to_owned(),
            spot_price: Price::from_raw(24_500 * 10_000),
            expiry: "2026-12-31".to_owned(),
            lot_size: 25,
            strikes: vec![OptionStrikeRow {
                strike: Price::from_raw(24_500 * 10_000),
                expiry: "2026-12-31".to_owned(),
                call: OptionLeg {
                    instrument_token: 10,
                    tradingsymbol: "NIFTY24500CE".to_owned(),
                    last_price: Price::from_decimal_str("140.00").unwrap(),
                    oi: 100_000,
                    oi_change: 5_000,
                    volume: 20_000,
                },
                put: OptionLeg {
                    instrument_token: 11,
                    tradingsymbol: "NIFTY24500PE".to_owned(),
                    last_price: Price::from_decimal_str("130.00").unwrap(),
                    oi: 90_000,
                    oi_change: 3_000,
                    volume: 18_000,
                },
            }],
        };
        let gex = analyze_option_chain_gex(&chain, 7, 650);
        let (op, _) = wh.write_options_oi("2026-12-25", "t1", &gex).unwrap();
        assert_eq!(count_parquet_rows(&op).unwrap(), 1);

        let stats = wh.warehouse_stats();
        assert_eq!(stats.tick_files, 1);
        assert_eq!(stats.candle_files, 1);
        assert_eq!(stats.options_files, 1);
        assert!(stats.total_bytes > 0);

        // Multi-partition directory read sorts deterministically by timestamp.
        let mut t2 = tick;
        t2.ts_ns = tick.ts_ns + 1_000;
        let _ = wh.write_ticks("2026-12-25", "r2", &[t2]).unwrap();
        let all = read_ticks_parquet_path(dir.path().join("ticks")).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].ts_ns, tick.ts_ns);
        assert_eq!(all[1].ts_ns, t2.ts_ns);
    }
}
