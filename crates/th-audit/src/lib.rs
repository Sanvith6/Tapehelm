//! `th-audit`: Strictly read-only FIFO trade forensics, tilt/revenge detection,
//! and counterfactual equity simulators for Tapehelm.

pub mod csv_io;
pub mod engine;
pub mod render;

pub use csv_io::{
    from_kite_trade, parse_console_csv, parse_console_csv_str, parse_timestamp,
    parse_tradebook_csv, parse_tradebook_csv_str, AuditError, AuditFill, BrokerCsvFormat,
};
pub use engine::{
    run_audit, AuditConfig, AuditReport, CounterfactualResult, HourlyBucket, RoundTrip,
};
pub use render::render_ascii_report;
