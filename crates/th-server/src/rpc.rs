//! Headless encrypted RPC router (`POST /rpc/v1/sync`, Protocol v2) with LRU session tracking
//! and pure-Rust `tokio-rustls` TLS serving for split VPS/desktop operation.

use crate::routes::host_origin_and_headers_middleware;
use crate::security::{apply_security_headers, check_daemon_host_and_origin, ServerError};
use crate::state::{AppState, ExtendedOrderMeta, PaperOrderParams};
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{header, StatusCode};
use axum::middleware;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::Router;
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto::Builder as ConnBuilder;
use hyper_util::service::TowerToHyperService;
use std::fs::File;
use std::io::BufReader;
use std::net::IpAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};
use th_core::{Price, Qty};
use th_sync::{
    ReplayGuard, SessionLruTable, SyncCipher, SyncRequest, SyncResponse, DIR_C2S, DIR_S2C,
    FRAME_HEADER_LEN, SESSION_ID_LEN,
};
use th_wal::read_raw_frames_after;
use tokio::net::TcpListener;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio_rustls::rustls::ServerConfig;
use tokio_rustls::TlsAcceptor;

const MAX_RPC_BODY_BYTES: usize = 16 * 1024 * 1024;
/// Maximum resident encrypted RPC sessions before true LRU eviction activates.
pub const MAX_SESSIONS: usize = 128;

/// Shared state for the headless AEAD RPC endpoint (Protocol v2).
#[derive(Clone)]
pub struct RpcState {
    /// Underlying Tapehelm engine state.
    pub app: AppState,
    /// Broker label reported in `Pong` (`"kite"` or `"dhan"`).
    pub broker_label: String,
    /// Per-64-bit-`session_id` replay guards with true LRU eviction.
    guards: Arc<Mutex<SessionLruTable<ReplayGuard>>>,
    /// Monotonic server-to-client response counter per 64-bit `session_id` with true LRU eviction.
    tx_counters: Arc<Mutex<SessionLruTable<u64>>>,
}

impl RpcState {
    /// Creates a new headless RPC state wrapping `app`.
    #[must_use]
    pub fn new(app: AppState, broker_label: impl Into<String>) -> Self {
        Self {
            app,
            broker_label: broker_label.into(),
            guards: Arc::new(Mutex::new(SessionLruTable::new(MAX_SESSIONS))),
            tx_counters: Arc::new(Mutex::new(SessionLruTable::new(MAX_SESSIONS))),
        }
    }
}

/// Returns `true` if `bind_addr` (`host:port`) targets a loopback interface only.
#[must_use]
pub fn is_loopback_bind(bind_addr: &str) -> bool {
    let trimmed = bind_addr.trim();
    let host = if let Some(rest) = trimmed.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else if let Some((h, _)) = trimmed.rsplit_once(':') {
        h
    } else {
        trimmed
    };
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    host.parse::<IpAddr>()
        .map(|ip| ip.is_loopback())
        .unwrap_or(false)
}

/// Fails closed when a non-loopback `daemon` enables `--compat openalgo-v1` without TLS.
pub fn validate_daemon_bind_security(
    bind_addr: &str,
    has_compat: bool,
    has_tls: bool,
    allow_insecure_http: bool,
) -> Result<(), ServerError> {
    if !is_loopback_bind(bind_addr) && has_compat && !has_tls && !allow_insecure_http {
        return Err(ServerError::Io(
            "refusing to bind non-loopback --compat openalgo-v1 over plaintext HTTP: pass --tls-cert and --tls-key (or --allow-insecure-http behind a TLS reverse proxy/WireGuard tunnel)".to_owned(),
        ));
    }
    Ok(())
}

/// Serves an Axum [`Router`] over native pure-Rust TLS (`tokio-rustls` + `rustls-pemfile`).
pub async fn serve_tls(
    listener: TcpListener,
    router: Router,
    cert_path: &Path,
    key_path: &Path,
) -> Result<(), ServerError> {
    let cert_file = File::open(cert_path)
        .map_err(|e| ServerError::Io(format!("failed to open TLS cert {}: {e}", cert_path.display())))?;
    let mut cert_reader = BufReader::new(cert_file);
    let certs: Vec<CertificateDer<'static>> = rustls_pemfile::certs(&mut cert_reader)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| ServerError::Io(format!("invalid PEM certificate: {e}")))?;
    if certs.is_empty() {
        return Err(ServerError::Io("no certificates found in --tls-cert PEM".to_owned()));
    }

    let key_file = File::open(key_path)
        .map_err(|e| ServerError::Io(format!("failed to open TLS key {}: {e}", key_path.display())))?;
    let mut key_reader = BufReader::new(key_file);
    let key: PrivateKeyDer<'static> = rustls_pemfile::private_key(&mut key_reader)
        .map_err(|e| ServerError::Io(format!("invalid PEM private key: {e}")))?
        .ok_or_else(|| ServerError::Io("no private key found in --tls-key PEM".to_owned()))?;

    #[allow(deprecated)]
    let provider = tokio_rustls::rustls::crypto::ring::default_provider();
    let mut tls_cfg = ServerConfig::builder_with_provider(Arc::new(provider))
    .with_safe_default_protocol_versions()
    .map_err(|e| ServerError::Io(format!("TLS protocol error: {e}")))?
    .with_no_client_auth()
    .with_single_cert(certs, key)
    .map_err(|e| ServerError::Io(format!("TLS config error: {e}")))?;
    tls_cfg.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    let acceptor = TlsAcceptor::from(Arc::new(tls_cfg));

    let ctrl_c = tokio::signal::ctrl_c();
    tokio::pin!(ctrl_c);

    loop {
        let accepted = tokio::select! {
            _ = &mut ctrl_c => break,
            res = listener.accept() => res,
        };
        let Ok((stream, _peer)) = accepted else {
            continue;
        };
        let acceptor_c = acceptor.clone();
        let router_c = router.clone();
        tokio::spawn(async move {
            let Ok(tls_stream) = acceptor_c.accept(stream).await else {
                return;
            };
            let io = TokioIo::new(tls_stream);
            let svc = TowerToHyperService::new(router_c);
            let _ = ConnBuilder::new(TokioExecutor::new())
                .serve_connection(io, svc)
                .await;
        });
    }
    Ok(())
}

/// Builds the headless daemon router with strict loopback `Host` enforcement.
pub fn build_daemon_router(rpc: RpcState, compat_v1: Option<Router>) -> Router {
    build_daemon_router_for_bind(rpc, compat_v1, false)
}

/// Builds the headless daemon router mounting `POST /rpc/v1/sync` (NO static browser UI)
/// plus an optional OpenAlgo v1 compatibility sub-router at `/api/v1`.
///
/// When `allow_non_loopback_host` is `true` (explicit non-loopback `--bind`), valid ASCII VPS
/// domain/IP `Host` headers are permitted while missing/malformed `Host` and cross-site `Origin`
/// headers remain hard-rejected with `403`.
pub fn build_daemon_router_for_bind(
    rpc: RpcState,
    compat_v1: Option<Router>,
    allow_non_loopback_host: bool,
) -> Router {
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
    if allow_non_loopback_host {
        router.layer(middleware::from_fn(daemon_host_origin_and_headers_middleware))
    } else {
        router.layer(middleware::from_fn(host_origin_and_headers_middleware))
    }
}

async fn daemon_host_origin_and_headers_middleware(
    req: axum::extract::Request,
    next: middleware::Next,
) -> Response {
    if let Err(code) = check_daemon_host_and_origin(req.headers(), true) {
        let mut resp = (code, "forbidden: invalid host or cross-site origin").into_response();
        apply_security_headers(resp.headers_mut());
        return resp;
    }
    let mut resp = next.run(req).await;
    apply_security_headers(resp.headers_mut());
    resp
}

async fn handle_rpc_sync(State(rpc): State<RpcState>, body: Bytes) -> Response {
    if body.len() < FRAME_HEADER_LEN + 16 {
        return (StatusCode::BAD_REQUEST, "frame too short").into_response();
    }
    let session_id: [u8; SESSION_ID_LEN] = [
        body[1], body[2], body[3], body[4], body[5], body[6], body[7], body[8],
    ];
    let counter_le: [u8; 8] = [
        body[9], body[10], body[11], body[12], body[13], body[14], body[15], body[16],
    ];
    let counter = u64::from_le_bytes(counter_le);

    let Ok(cipher) = SyncCipher::from_token(&rpc.app.token, session_id) else {
        return (StatusCode::INTERNAL_SERVER_ERROR, "cipher init failed").into_response();
    };

    // Peek existing ReplayGuard WITHOUT mutating LRU recency or inserting unauthenticated entries.
    let mut candidate_guard = {
        let Ok(guards) = rpc.guards.lock() else {
            return (StatusCode::INTERNAL_SERVER_ERROR, "guard lock poisoned").into_response();
        };
        guards.get(&session_id).copied().unwrap_or_default()
    };

    // Verify Poly1305 tag + full header AAD BEFORE touching SessionLruTable.
    let Ok(plaintext) = cipher.open(DIR_C2S, &body, &mut candidate_guard) else {
        return (StatusCode::FORBIDDEN, "AEAD auth or replay rejected").into_response();
    };

    // Frame is cryptographically authenticated; now safely update LRU recency & commit counter.
    {
        let Ok(mut guards) = rpc.guards.lock() else {
            return (StatusCode::INTERNAL_SERVER_ERROR, "guard lock poisoned").into_response();
        };
        let guard = guards.touch_or_insert(session_id);
        if guard.accept_counter(counter).is_err() {
            return (StatusCode::FORBIDDEN, "AEAD auth or replay rejected").into_response();
        }
    }

    let req: SyncRequest = match serde_json::from_slice(&plaintext) {
        Ok(r) => r,
        Err(e) => {
            return seal_response(
                &cipher,
                &rpc,
                session_id,
                &SyncResponse::Error {
                    code: 400,
                    message: format!("invalid request JSON: {e}"),
                },
            );
        }
    };

    let resp = dispatch_sync_request(&rpc, req);
    seal_response(&cipher, &rpc, session_id, &resp)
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
                let outcome = guard.submit_extended_paper_order(
                    PaperOrderParams {
                        symbol: dto.symbol,
                        exchange: dto.exchange,
                        side: dto.side,
                        order_type: dto.order_type,
                        product: dto.product,
                        qty: dto.qty,
                        limit_price: dto.limit_price,
                        client_order_id: dto.client_order_id,
                    },
                    ExtendedOrderMeta {
                        order_type_label: dto.order_type_label,
                        trigger_price: dto.trigger_price,
                        trailing_offset: dto.trailing_offset,
                        note: dto.note,
                        source: None,
                        live_confirm_blocked: false,
                    },
                );
                let _ = guard.wal.flush_and_sync();
                let tip = guard.wal.next_seq_id().saturating_sub(1);
                (outcome, tip)
            };
            map_order_result(res)
        }
        SyncRequest::CancelPaperOrder { order_id } => {
            let res = {
                let Ok(mut guard) = rpc.app.engine.lock() else {
                    return SyncResponse::Error {
                        code: 500,
                        message: "engine lock poisoned".to_owned(),
                    };
                };
                let outcome = guard.cancel_open_order(&order_id).map(|c| {
                    serde_json::json!({
                        "status": "cancelled",
                        "order_id": c.order_id,
                        "client_order_id": c.client_order_id
                    })
                });
                let _ = guard.wal.flush_and_sync();
                let tip = guard.wal.next_seq_id().saturating_sub(1);
                (outcome, tip)
            };
            map_order_result(res)
        }
        SyncRequest::ModifyPaperOrder {
            order_id,
            qty,
            limit_price_paise,
            trigger_price_paise,
        } => {
            let new_qty = match qty {
                Some(q) => match Qty::new_positive(q) {
                    Ok(v) => Some(v),
                    Err(e) => {
                        return SyncResponse::OrderResult {
                            verdict_allowed: false,
                            rule: Some("INVALID_QTY".to_owned()),
                            message: e.to_string(),
                            tip_seq_id: 0,
                        };
                    }
                },
                None => None,
            };
            let new_limit = limit_price_paise.map(|p| Price::from_raw(p.saturating_mul(100)));
            let new_trigger = trigger_price_paise.map(|p| Price::from_raw(p.saturating_mul(100)));
            let res = {
                let Ok(mut guard) = rpc.app.engine.lock() else {
                    return SyncResponse::Error {
                        code: 500,
                        message: "engine lock poisoned".to_owned(),
                    };
                };
                let outcome =
                    guard.modify_open_order(&order_id, new_qty, new_limit, new_trigger, None);
                let _ = guard.wal.flush_and_sync();
                let tip = guard.wal.next_seq_id().saturating_sub(1);
                (outcome, tip)
            };
            map_order_result(res)
        }
        SyncRequest::TripKillSwitch => {
            let Ok(mut guard) = rpc.app.engine.lock() else {
                return SyncResponse::Error {
                    code: 500,
                    message: "engine lock poisoned".to_owned(),
                };
            };
            if let Err(msg) = guard.trip_manual_kill_switch_with_reason("API kill-switch trigger") {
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

fn map_order_result(res: (Result<serde_json::Value, String>, u64)) -> SyncResponse {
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

fn seal_response(
    cipher: &SyncCipher,
    rpc: &RpcState,
    session_id: [u8; SESSION_ID_LEN],
    resp: &SyncResponse,
) -> Response {
    let Ok(bytes) = serde_json::to_vec(resp) else {
        return (StatusCode::INTERNAL_SERVER_ERROR, "encode failed").into_response();
    };
    let counter = {
        let Ok(mut map) = rpc.tx_counters.lock() else {
            return (StatusCode::INTERNAL_SERVER_ERROR, "counter lock poisoned").into_response();
        };
        let entry = map.touch_or_insert(session_id);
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
