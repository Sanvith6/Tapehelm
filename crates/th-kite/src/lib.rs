//! `th-kite`: Fail-closed subprocess adapter, rate-limited readers, and supervised
//! NDJSON tick streamer for Zerodha `kite-cli` v0.2.9+.

pub mod adapter;
pub mod guard;
pub mod stream;

pub use adapter::{
    count_open_orders, days_to_expiry_from_ist, find_real_kite_on_path, infer_default_lot_size,
    is_tapehelm_shim_path, parse_doctor_report, parse_exchange, parse_holdings_summary,
    parse_json_price, parse_ndjson_tick, parse_option_chain, parse_product,
    parse_resolved_instrument, parse_side, parse_user_margins_paise, resolve_real_kite_bin, Candle,
    DoctorReport, KiteAccountSnapshot, KiteAdapter, KiteHoldingSummary, KiteRatePacer, KiteTrade,
    OptionChain, OptionLeg, OptionStrikeRow, ResolvedInstrument, TokenSymbolMap, UpgradeInfo,
    ENV_KITE_BIN,
};
pub use guard::{validate_args, validate_param, KiteError};
pub use stream::{session_nudge_message, SessionState, StreamHandle, StreamKiller};
