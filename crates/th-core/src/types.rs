//! Core domain types and versionable event model for Tapehelm.

use crate::primitives::{Price, Qty};
use serde::{Deserialize, Serialize};

/// Exchange-assigned numeric instrument token.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[repr(transparent)]
pub struct InstrumentToken(pub u32);

/// Supported Indian trading exchanges.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Exchange {
    /// National Stock Exchange equity segment.
    Nse,
    /// Bombay Stock Exchange equity segment.
    Bse,
    /// NSE Futures & Options.
    Nfo,
    /// BSE Futures & Options.
    Bfo,
    /// Multi Commodity Exchange.
    Mcx,
    /// Currency Derivatives Segment.
    Cds,
}

impl Exchange {
    /// Returns the uppercase exchange ticker used by Zerodha Kite APIs.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Nse => "NSE",
            Self::Bse => "BSE",
            Self::Nfo => "NFO",
            Self::Bfo => "BFO",
            Self::Mcx => "MCX",
            Self::Cds => "CDS",
        }
    }
}

/// Order side.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Side {
    /// Buy / long.
    Buy,
    /// Sell / short.
    Sell,
}

impl Side {
    /// Returns the uppercase transaction type string used by Zerodha Kite APIs.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Buy => "BUY",
            Self::Sell => "SELL",
        }
    }
}

/// Order execution type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum OrderType {
    /// Market order.
    Market,
    /// Limit order.
    Limit,
    /// Stop-loss limit order.
    Sl,
    /// Stop-loss market order.
    Slm,
}

impl OrderType {
    /// Returns the uppercase order type string used by Zerodha Kite APIs.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Market => "MARKET",
            Self::Limit => "LIMIT",
            Self::Sl => "SL",
            Self::Slm => "SL-M",
        }
    }
}

/// Margin / settlement product code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Product {
    /// Cash and Carry (delivery equity).
    Cnc,
    /// Margin Intraday Square-off.
    Mis,
    /// Normal overnight derivatives.
    Nrml,
    /// Margin Trading Facility.
    Mtf,
}

impl Product {
    /// Returns the uppercase product code used by Zerodha Kite APIs.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cnc => "CNC",
            Self::Mis => "MIS",
            Self::Nrml => "NRML",
            Self::Mtf => "MTF",
        }
    }
}

/// Operating safety mode of a Tapehelm runtime or broker adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ExecutionMode {
    /// Read-only inspection; no order previews or mutations permitted.
    ReadOnly,
    /// Paper / dry-run execution only; live broker confirmation forbidden.
    PaperOnly,
    /// Deterministic offline replay from a Write-Ahead Log.
    Replay,
}

/// Single price level in a 5-level L2 depth ladder.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DepthLevel {
    /// Level price.
    pub price: Price,
    /// Aggregated visible quantity at this level.
    pub quantity: Qty,
    /// Number of resting orders at this level.
    pub orders: u32,
}

/// Fixed-size, zero-heap-allocation L2 market depth tick (top 5 bids and asks).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct L2Tick {
    /// Exchange instrument token.
    pub instrument_token: InstrumentToken,
    /// Event timestamp in nanoseconds.
    pub ts_ns: u64,
    /// Last traded price.
    pub last_price: Price,
    /// Last traded quantity.
    pub last_qty: Qty,
    /// Cumulative session volume.
    pub volume: u64,
    /// Open interest.
    pub oi: u64,
    /// Top 5 bid levels (best bid at index `0`).
    pub bids: [DepthLevel; 5],
    /// Top 5 ask levels (best ask at index `0`).
    pub asks: [DepthLevel; 5],
}

/// Normalized order intent submitted to the risk kernel and broker adapter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderIntent {
    /// Deterministic caller-supplied idempotency key.
    pub client_order_id: String,
    /// Target exchange.
    pub exchange: Exchange,
    /// Exchange trading symbol (e.g., `"INFY"`).
    pub symbol: String,
    /// Buy or sell side.
    pub side: Side,
    /// Order execution type.
    pub order_type: OrderType,
    /// Margin / settlement product.
    pub product: Product,
    /// Order quantity.
    pub qty: Qty,
    /// Optional limit price (required for `Limit` / `Sl`).
    pub limit_price: Option<Price>,
    /// Optional trigger price (required for `Sl` / `Slm`).
    pub trigger_price: Option<Price>,
}

/// Fail-closed risk evaluation result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RiskVerdict {
    /// Order passed all risk rules.
    Allowed,
    /// Order was rejected by a specific risk rule.
    Blocked {
        /// Identifier of the rule that blocked the order.
        rule: String,
        /// Human-readable reason for rejection.
        reason: String,
    },
}

/// Execution fill event with exact integer fee accounting in paise.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FillEvent {
    /// Broker or simulator order identifier.
    pub order_id: String,
    /// Originating client order identifier.
    pub client_order_id: String,
    /// Executed price.
    pub fill_price: Price,
    /// Executed quantity for this fill slice.
    pub fill_qty: Qty,
    /// Total statutory/brokerage fees charged for this fill in whole paise.
    pub fee_paise: i64,
    /// `true` if remaining quantity is still open.
    pub is_partial: bool,
}

/// Canonical versionable event recorded in the Write-Ahead Log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Event {
    /// L2 market data snapshot.
    Tick(L2Tick),
    /// Order intent submitted by strategy or operator.
    OrderSubmitted(OrderIntent),
    /// Risk kernel verdict for a submitted order.
    RiskEvaluated {
        /// Associated client order identifier.
        client_order_id: String,
        /// Risk evaluation outcome.
        verdict: RiskVerdict,
    },
    /// Order fill execution report.
    OrderFilled(FillEvent),
    /// Order cancellation report.
    OrderCancelled {
        /// Associated client order identifier.
        client_order_id: String,
        /// Cancellation reason.
        reason: String,
    },
    /// Free-form session annotation marker.
    SessionMarker {
        /// Marker text.
        note: String,
    },
    /// Deterministic state checkpoint hash (SHA-256).
    Checkpoint {
        /// 32-byte digest of the deterministic state machine.
        state_hash: [u8; 32],
    },
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn l2_tick_is_copy_and_stack_only() {
        fn assert_copy<T: Copy>() {}
        assert_copy::<L2Tick>();
        assert_copy::<DepthLevel>();
        let tick = L2Tick {
            instrument_token: InstrumentToken(408_065),
            ts_ns: 1_700_000_000_000,
            last_price: Price::from_raw(15_204_500),
            last_qty: Qty::from_raw(10),
            volume: 100_000,
            oi: 0,
            bids: [DepthLevel::default(); 5],
            asks: [DepthLevel::default(); 5],
        };
        let copy = tick;
        assert_eq!(tick, copy);
    }
}
