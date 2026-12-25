//! `th-book`: 5-level L2 matching engine, post-April 2026 Zerodha/NSE statutory fee
//! calculator, and integer-exact paper portfolio ledger.

pub mod fees;
pub mod ledger;
pub mod matcher;

pub use fees::{calculate_fees, notional_raw_to_paise, BookError, FeeBreakdown, Segment};
pub use ledger::{PaperLedger, Position};
pub use matcher::{L2Matcher, MatchResult};
