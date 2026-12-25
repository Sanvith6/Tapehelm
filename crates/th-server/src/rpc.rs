//! Headless encrypted RPC router (`POST /rpc/v1/sync`) for split VPS/desktop operation.

use crate::routes::host_origin_and_headers_middleware;
use crate::state::{AppState, PaperOrderParams};
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{header, StatusCode};
use axum::middleware;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::Router;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use th_sync::{
    ReplayGuard, SyncCipher, SyncRequest, SyncResponse, DIR_C2S, DIR_S2C, NONCE_HEADER_LEN,
};
use th_wal::read_raw_frames_after;

const MAX_RPC_BODY_BYTES: usize = 16 * 1024 * 1024;
const MAX_SESSIONS: usize = 128;

/// Shared state for the headless AEAD RPC endpoint.
#[derive(Clone)]
pub struct RpcState {
    /// Underlying Tapehelm engine state.
    pub app: AppState,
    /// Broker label reported in `Pong` (`"kite"` or `"dhan"`).
    pub broker_label: String,
    /// Per-`session_salt` replay guards preventing intra-session replay attacks
    /// while allowing clean reconnects with a fresh random `session_salt`.
    guards: Arc<Mutex<BTreeMap<[u8; 3], ReplayGuard>>>,
    /// Monotonic server-to-client response counter per session.
    tx_counters: Arc<Mutex<BTreeMap<[u8; 3], u64>>>,
}

impl RpcState {
    /// Creates a new headless RPC state wrapping `app`.
    #[must_use]
    pub fn new(app: AppState, broker_label: impl Into<String>) -> Self {
        Self {
            app,
            broker_label: broker_label.into(),
            guards: Arc::new(Mutex::new(BTreeMap::new())),
            tx_counters: Arc::new(Mutex::new(BTreeMap::new())),
        }
    }
}

/// Builds the headless daemon router mounting `POST /rpc/v1/sync` (NO static browser UI)
/// plus an optional OpenAlgo v1 compatibility sub-router at `/api/v1`.
pub fn build_daemon_router(rpc: RpcState, compat_v1: Option<Router>) -> Router {
    let base = Router::new()
        .route(
            "/rpc/v1/sync",
            post(handle_rpc_sync).layer(DefaultBodyLimit::max(MAX_RPC_BODY_BYTES)),
        )
        .with_state(rpc);
    let router = match compat_v1 {
        Some(compat) => base.nest("/api/v1", compat),
        None => base,
    };
    router.layer(middleware::from_fn(host_origin_and_headers_middleware))
}

async fn handle_rpc_sync(State(rpc): State<RpcState>, body: Bytes) -> Response {
    if body.len() < NONCE_HEADER_LEN + 16 {
        return (StatusCode::BAD_REQUEST, "frame too short").into_response();
    }
    let session_salt: [u8; 3] = [body[1], body[2], body[3]];
    let Ok(cipher) = SyncCipher::from_token(&rpc.app.token, session_salt) else {
        return (StatusCode::INTERNAL_SERVER_ERROR, "cipher init failed").into_response();
    };

    let plaintext = {
        let Ok(mut guards) = rpc.guards.lock() else {
            return (StatusCode::INTERNAL_SERVER_ERROR, "guard lock poisoned").into_response();
        };
        if guards.len() >= MAX_SESSIONS && !guards.contains_key(&session_salt) {
            if let Some(first_key) = guards.keys().next().copied() {
                guards.remove(&first_key);
            }
        }
        let guard = guards.entry(session_salt).or_default();
        match cipher.open(DIR_C2S, &body, guard) {
            Ok(pt) => pt,
            Err(_) => return (StatusCode::FORBIDDEN, "AEAD auth or replay rejected").into_response(),
        }
    };

    let req: SyncRequest = match serde_json::from_slice(&plaintext) {
        Ok(r) => r,
        Err(e) => {
            return seal_response(&cipher, &rpc, session_salt, &SyncResponse::Error {
                code: 400,
                message: format!("invalid request JSON: {e}"),
            });
        }
    };

    let resp = dispatch_sync_request(&rpc, req);
    seal_response(&cipher, &rpc, session_salt, &resp)
}

fn dispatch_sync_request(rpc: &RpcState, req: SyncRequest) -> SyncResponse {
    match req {
        SyncRequest::Ping => {
            let Ok(guard) = rpc.app.engine.lock() else {
                return SyncResponse::Error {
                    code: 500,
                    message: "engine lock poisoned".to_owned(),
                };
            };
            SyncResponse::Pong {
                mode: guard.mode,
                kill_switch_tripped: guard.risk.is_kill_switch_tripped(),
                tip_seq_id: guard.wal.next_seq_id().saturating_sub(1),
                broker: rpc.broker_label.clone(),
            }
        }
        SyncRequest::CatchUp {
            after_seq_id,
            max_frames,
        } => {
            let wal_path = {
                let Ok(mut guard) = rpc.app.engine.lock() else {
                    return SyncResponse::Error {
                        code: 500,
                        message: "engine lock poisoned".to_owned(),
                    };
                };
                let _ = guard.wal.flush_and_sync();
                guard.wal.path().to_path_buf()
            };
            match read_raw_frames_after(&wal_path, after_seq_id, max_frames as usize) {
                Ok((tip_seq_id, raw_frames)) => SyncResponse::WalBatch {
                    tip_seq_id,
                    raw_frames,
                },
                Err(e) => SyncResponse::Error {
                    code: 500,
                    message: e.to_string(),
                },
            }
        }
        SyncRequest::SubmitPaperOrder(dto) => {
            let res = {
                let Ok(mut guard) = rpc.app.engine.lock() else {
                    return SyncResponse::Error {
                        code: 500,
                        message: "engine lock poisoned".to_owned(),
                    };
                };
                let outcome = guard.submit_paper_order(PaperOrderParams {
                    symbol: dto.symbol,
                    exchange: dto.exchange,
                    side: dto.side,
                    order_type: dto.order_type,
                    product: dto.product,
                    qty: dto.qty,
                    limit_price: dto.limit_price,
                    client_order_id: dto.client_order_id,
                });
                let _ = guard.wal.flush_and_sync();
                let tip = guard.wal.next_seq_id().saturating_sub(1);
                (outcome, tip)
            };
            match res.0 {
                Ok(val) => {
                    let blocked = val["status"].as_str() == Some("blocked");
                    SyncResponse::OrderResult {
                        verdict_allowed: !blocked,
                        rule: val["rule"].as_str().map(str::to_owned),
                        message: val.to_string(),
                        tip_seq_id: res.1,
                    }
                }
                Err(msg) => SyncResponse::OrderResult {
                    verdict_allowed: false,
                    rule: Some("ENGINE_ERROR".to_owned()),
                    message: msg,
                    tip_seq_id: res.1,
                },
            }
        }
        SyncRequest::TripKillSwitch => {
            let Ok(mut guard) = rpc.app.engine.lock() else {
                return SyncResponse::Error {
                    code: 500,
                    message: "engine lock poisoned".to_owned(),
                };
            };
            if let Err(msg) = guard.trip_manual_kill_switch() {
                return SyncResponse::Error {
                    code: 500,
                    message: msg,
                };
            }
            let tip = guard.wal.next_seq_id().saturating_sub(1);
            SyncResponse::OrderResult {
                verdict_allowed: true,
                rule: None,
                message: "kill switch latched".to_owned(),
                tip_seq_id: tip,
            }
        }
    }
}

fn seal_response(
    cipher: &SyncCipher,
    rpc: &RpcState,
    session_salt: [u8; 3],
    resp: &SyncResponse,
) -> Response {
    let Ok(bytes) = serde_json::to_vec(resp) else {
        return (StatusCode::INTERNAL_SERVER_ERROR, "encode failed").into_response();
    };
    let counter = {
        let Ok(mut map) = rpc.tx_counters.lock() else {
            return (StatusCode::INTERNAL_SERVER_ERROR, "counter lock poisoned").into_response();
        };
        let entry = map.entry(session_salt).or_insert(0);
        *entry = entry.saturating_add(1);
        *entry
    };
    match cipher.seal(DIR_S2C, counter, &bytes) {
        Ok(frame) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/octet-stream")],
            frame,
        )
            .into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "seal failed").into_response(),
    }
}
