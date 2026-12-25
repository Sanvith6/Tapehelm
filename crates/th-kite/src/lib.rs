//! `th-kite`: Fail-closed subprocess adapter for Zerodha `kite-cli` v0.2.9+.

pub mod adapter;
pub mod guard;

pub use adapter::{
    parse_exchange, parse_json_price, parse_product, parse_side, DoctorReport, KiteAdapter,
    KiteTrade, UpgradeInfo, ENV_KITE_BIN,
};
pub use guard::{validate_args, validate_param, KiteError};
