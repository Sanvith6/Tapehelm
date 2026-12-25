//! `th-store`: Pure-Rust Zstd Parquet warehouse, cold-path Black-Scholes Greeks/GEX,
//! and statutory fee calibration helper for Tapehelm.

pub mod calibrate;
pub mod greeks;
pub mod warehouse;

pub use calibrate::{
    calibrate_margins_charges, compare_totals, CalibrationReport, MAX_ALLOWED_DRIFT_PAISE,
};
pub use greeks::{
    analyze_option_chain_gex, analyze_option_chain_gex_with_units, bs_price, compute_greeks,
    solve_iv, ChainGexReport, OptionGreeks, StrikeGexRow,
};
pub use warehouse::{
    count_parquet_rows, read_candles_parquet, read_ticks_parquet, read_ticks_parquet_path,
    StoreError, Warehouse, WarehouseStats,
};
