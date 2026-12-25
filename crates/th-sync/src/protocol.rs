//! Typed RPC request/response messages transmitted inside AEAD frames.

use serde::{Deserialize, Serialize};
use th_core::{ExecutionMode, OrderType, Price, Product, Qty, Side};

/// Paper order request DTO sent over encrypted `/rpc/v1/sync`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaperOrderDto {
    /// Exchange ticker (`NSE`/`NFO`).
    pub exchange: String,
    /// Trading symbol.
    pub symbol: String,
    /// Buy or sell side.
    pub side: Side,
    /// Order type (`Market`/`Limit`).
    pub order_type: OrderType,
    /// Margin/settlement product.
    pub product: Product,
    /// Positive order quantity.
    pub qty: Qty,
    /// Optional limit price.
    pub limit_price: Option<Price>,
    /// Optional idempotency key.
    pub client_order_id: Option<String>,
}

/// Encrypted client-to-server RPC request envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SyncRequest {
    /// Health & WAL tip probe.
    Ping,
    /// Catch-up request fetching raw WAL frames strictly after `after_seq_id`.
    CatchUp {
        /// Last contiguous `seq_id` persisted locally.
        after_seq_id: u64,
        /// Maximum number of raw frames to return in one batch.
        max_frames: u32,
    },
    /// Submit a paper order strictly to the remote headless `RiskKernel` + `L2Matcher`.
    SubmitPaperOrder(PaperOrderDto),
    /// Latch the remote daemon's manual kill switch immediately.
    TripKillSwitch,
}

/// Encrypted server-to-client RPC response envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SyncResponse {
    /// Health probe response.
    Pong {
        /// Active execution mode on the daemon.
        mode: ExecutionMode,
        /// Whether the remote kill switch is latched.
        kill_switch_tripped: bool,
        /// Highest `seq_id` stored in the remote WAL.
        tip_seq_id: u64,
        /// Configured broker label (`"kite"` or `"dhan"`).
        broker: String,
    },
    /// Raw canonical WAL frame batch for `WalMirror` catch-up.
    WalBatch {
        /// Highest `seq_id` on the remote daemon at snapshot time.
        tip_seq_id: u64,
        /// Contiguous raw binary frames (`[0..30+N]`).
        raw_frames: Vec<Vec<u8>>,
    },
    /// Result of `SubmitPaperOrder` or `TripKillSwitch`.
    OrderResult {
        /// `true` if allowed by `RiskKernel`.
        verdict_allowed: bool,
        /// Blocking rule identifier if blocked.
        rule: Option<String>,
        /// Summary or rejection message.
        message: String,
        /// Remote WAL tip `seq_id` after the operation.
        tip_seq_id: u64,
    },
    /// Structured RPC error.
    Error {
        /// Logical error code.
        code: u16,
        /// Human-readable error message.
        message: String,
    },
}
