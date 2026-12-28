//! `th-server`: Localhost-only authenticated Axum server embedding the Tapehelm console
//! and headless AEAD RPC router for split VPS/desktop operation.

pub mod approvals;
pub mod routes;
pub mod rpc;
pub mod security;
pub mod state;

pub use approvals::{
    canonical_argv_sha256, ApprovalError, ApprovalQueue, ApprovalStatus, PendingApproval,
    QueueApprovalParams,
};

pub use routes::{build_router, build_router_with_compat};
pub use rpc::{
    build_daemon_router, build_daemon_router_for_bind, is_loopback_bind, serve_tls,
    validate_daemon_bind_security, RpcState, MAX_SESSIONS,
};
pub use security::{
    apply_security_headers, check_host_and_origin, constant_time_eq, generate_session_token,
    is_authorized, is_localhost_host, is_localhost_origin, ServerError,
};
pub use state::{
    format_kill_switch_latched_marker, parse_kill_switch_marker, sanitize_latch_reason, AppState,
    EngineState, ExtendedOrderMeta, KillSwitchMarkerEvent, OpenPaperOrder, PaperFillRecord,
    PaperOrderParams, RemoteForwarder, RiskFeedEvent, KILL_SWITCH_LATCHED_MARKER,
    KILL_SWITCH_LATCHED_PREFIX, KILL_SWITCH_RESET_MARKER, KILL_SWITCH_RESET_PAPER_MARKER,
};

use std::net::{Ipv4Addr, SocketAddr};
use tokio::net::TcpListener;

/// Binds strictly to `127.0.0.1:<port>` (NEVER `0.0.0.0`).
pub async fn bind_localhost(port: u16) -> Result<TcpListener, ServerError> {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    TcpListener::bind(addr)
        .await
        .map_err(|e| ServerError::Io(e.to_string()))
}
