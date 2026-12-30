//! Axum router, authenticated API handlers, WebSocket stream, and embedded `ui/dist` assets.

use crate::security::{apply_security_headers, check_host_and_origin, is_authorized};
use crate::state::{AppState, ExtendedOrderMeta, PaperOrderParams};
use axum::body::Body;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{DefaultBodyLimit, Path, Query, Request, State};
use axum::http::{header, StatusCode, Uri};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post};
use axum::{Json, Router};
use rust_embed::Embed;
use serde::Deserialize;
use serde_json::{json, Value};
use th_audit::{from_kite_trade, parse_console_csv_str, run_audit};
use th_core::{OrderType, Price, Qty};
use th_kite::{parse_product, parse_side, validate_param};

const MAX_CSV_BYTES: usize = 10 * 1024 * 1024;

#[derive(Embed)]
#[folder = "../../ui/dist"]
struct UiAssets;

/// Builds the complete authenticated Axum [`Router`] with optional compatibility sub-router.
///
/// When `compat_v1` is `None`, all `/api/v1/*` routes return `404 Not Found`.
pub fn build_router_with_compat(state: AppState, compat_v1: Option<Router>) -> Router {
    let api = Router::new()
        .route("/health", get(api_health))
        .route("/kite/account", get(api_kite_account))
        .route("/paper", get(api_paper))
        .route("/paper/order", post(api_paper_order))
        .route("/paper/proxy-order", post(api_paper_proxy_order))
        .route("/paper/order/:order_id/cancel", post(api_cancel_paper_order))
        .route("/paper/order/:order_id/modify", post(api_modify_paper_order))
        .route("/risk", get(api_risk_feed))
        .route("/risk/kill-switch", post(api_kill_switch))
        .route("/risk/kill-switch/reset", post(api_reset_kill_switch))
        .route("/risk/agent-event", post(api_risk_agent_event))
        .route("/risk/feed", get(api_risk_feed))
        .route("/approvals", get(api_approvals_list).post(api_approvals_create))
        .route("/approvals/:id/status", get(api_approval_status))
        .route("/approvals/:id/approve", post(api_approval_approve))
        .route("/approvals/:id/reject", post(api_approval_reject))
        .route("/approvals/:id/claim", post(api_approval_claim))
        .route("/approvals/:id/complete", post(api_approval_complete))
        .route("/market/search", get(api_market_search))
        .route("/market/subscribe", post(api_market_subscribe))
        .route("/gex", get(api_gex))
        .route("/audit", get(api_audit))
        .route(
            "/audit/csv",
            post(api_audit_csv).layer(DefaultBodyLimit::max(MAX_CSV_BYTES)),
        )
        .layer(middleware::from_fn_with_state(
            state.clone(),
            require_auth_middleware,
        ));

    let ws = Router::new()
        .route("/stream", get(ws_stream))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            require_auth_middleware,
        ));

    let base = Router::new()
        .nest("/api", api)
        .nest("/ws", ws)
        .fallback(static_handler)
        .with_state(state);
    let with_compat = match compat_v1 {
        Some(compat) => base.nest("/api/v1", compat),
        None => base.route(
            "/api/v1/*rest",
            any(|| async { (StatusCode::NOT_FOUND, "compat shim disabled") }),
        ),
    };

    with_compat.layer(middleware::from_fn(host_origin_and_headers_middleware))
}

/// Builds the complete authenticated Axum [`Router`] with compatibility shims disabled.
pub fn build_router(state: AppState) -> Router {
    build_router_with_compat(state, None)
}

pub(crate) async fn host_origin_and_headers_middleware(req: Request, next: Next) -> Response {
    if let Err(code) = check_host_and_origin(req.headers()) {
        let mut resp = (code, "forbidden: localhost only").into_response();
        apply_security_headers(resp.headers_mut());
        return resp;
    }
    let mut resp = next.run(req).await;
    apply_security_headers(resp.headers_mut());
    resp
}

async fn require_auth_middleware(
    State(state): State<AppState>,
    req: Request,
    next: Next,
) -> Response {
    let query = req.uri().query();
    if !is_authorized(req.headers(), query, &state.token) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    next.run(req).await
}

async fn static_handler(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    let lookup = if path.is_empty() { "index.html" } else { path };

    let asset = UiAssets::get(lookup).or_else(|| UiAssets::get("index.html"));
    match asset {
        Some(content) => {
            let mime = mime_guess::from_path(if UiAssets::get(lookup).is_some() {
                lookup
            } else {
                "index.html"
            })
            .first_or_octet_stream();
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, mime.as_ref())
                .body(Body::from(content.data.into_owned()))
                .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
        }
        None => (StatusCode::NOT_FOUND, "ui asset not found").into_response(),
    }
}

async fn api_health(State(state): State<AppState>) -> Response {
    let (kite, mode, demo_replay, kill_switch_tripped, wal_seq, wh) = {
        let Ok(guard) = state.engine.lock() else {
            return (StatusCode::INTERNAL_SERVER_ERROR, "state lock poisoned").into_response();
        };
        (
            guard.kite.clone(),
            guard.mode,
            guard.demo_replay,
            guard.risk.is_kill_switch_tripped(),
            guard.wal.next_seq_id().saturating_sub(1),
            guard.warehouse.warehouse_stats(),
        )
    };
    let doc_res = tokio::task::spawn_blocking(move || kite.doctor(true)).await;
    let (ok, version, authenticated, user_id, session_nudge) = match doc_res {
        Ok(Ok(doc)) => {
            let nudge = if doc.authenticated {
                None
            } else {
                Some(th_kite::session_nudge_message(th_kite::SessionState::MissingSession).to_owned())
            };
            (doc.ok, doc.version, doc.authenticated, doc.user_id, nudge)
        }
        Ok(Err(th_kite::KiteError::CloudflareBlocked(_))) => (
            false,
            "unknown".to_owned(),
            false,
            None,
            Some(th_kite::session_nudge_message(th_kite::SessionState::CloudflareBlocked).to_owned()),
        ),
        _ => (
            false,
            "offline".to_owned(),
            false,
            None,
            Some(th_kite::session_nudge_message(th_kite::SessionState::MissingSession).to_owned()),
        ),
    };
    let mode_str = match mode {
        th_core::ExecutionMode::ReadOnly => "READ_ONLY",
        th_core::ExecutionMode::PaperOnly => "PAPER_ONLY",
        th_core::ExecutionMode::Replay => "REPLAY",
    };
    let gm = th_risk::load_guard_mode();
    let shield_enabled = read_shield_enabled();
    let kite_session_status = if demo_replay {
        "mock"
    } else if authenticated {
        "active"
    } else {
        "expired"
    };
    Json(json!({
        "kite_ok": ok,
        "kite_version": version,
        "authenticated": authenticated,
        "kite_session_status": kite_session_status,
        "user_id": user_id,
        "session_nudge": session_nudge,
        "mode": mode_str,
        "guard_mode": gm.mode.as_str(),
        "max_order_value_paise": gm.max_order_value_paise,
        "approval_ttl_secs": gm.approval_ttl_secs,
        "expires_at_epoch_ms": gm.expires_at_epoch_ms,
        "remaining_secs": gm.remaining_secs(),
        "shield_enabled": shield_enabled,
        "demo_replay": demo_replay,
        "kill_switch_tripped": kill_switch_tripped,
        "wal_seq": wal_seq,
        "warehouse_stats": {
            "tick_files": wh.tick_files,
            "candle_files": wh.candle_files,
            "options_files": wh.options_files,
            "total_bytes": wh.total_bytes
        }
    }))
    .into_response()
}

fn read_shield_enabled() -> bool {
    let home = std::env::var_os("TAPEHELM_HOME")
        .or_else(|| std::env::var_os("HOME"))
        .or_else(|| std::env::var_os("USERPROFILE"));
    let Some(base) = home else {
        return false;
    };
    let path = std::path::PathBuf::from(base)
        .join(".tapehelm")
        .join("shield.json");
    let Ok(raw) = std::fs::read_to_string(path) else {
        return false;
    };
    serde_json::from_str::<serde_json::Value>(&raw)
        .ok()
        .and_then(|v| v.get("enabled").and_then(serde_json::Value::as_bool))
        .unwrap_or(false)
}

#[derive(Debug, Default, Deserialize)]
struct KiteAccountQuery {
    refresh: Option<String>,
}

const KITE_ACCOUNT_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(15);
const KITE_ACCOUNT_CMD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(4);

async fn api_kite_account(
    State(state): State<AppState>,
    Query(query): Query<KiteAccountQuery>,
) -> Response {
    let force_refresh = matches!(
        query.refresh.as_deref().map(str::trim),
        Some("1" | "true" | "yes")
    );
    let (kite, demo_replay, cached) = {
        let Ok(guard) = state.engine.lock() else {
            return (StatusCode::INTERNAL_SERVER_ERROR, "state lock poisoned").into_response();
        };
        (
            guard.kite.clone(),
            guard.demo_replay,
            guard.kite_account_cache.clone(),
        )
    };

    if demo_replay {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0_i64, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX));
        return Json(th_kite::KiteAccountSnapshot::disconnected(
            true,
            None,
            now_ms,
        ))
        .into_response();
    }

    if !force_refresh {
        if let Some((fetched_at, ref snap)) = cached {
            if fetched_at.elapsed() < KITE_ACCOUNT_CACHE_TTL {
                return Json(snap).into_response();
            }
        }
    }

    let fetched = tokio::task::spawn_blocking(move || {
        kite.account_snapshot(KITE_ACCOUNT_CMD_TIMEOUT)
    })
    .await;

    let mut snap = match fetched {
        Ok(s) => s,
        Err(e) => {
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0_i64, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX));
            th_kite::KiteAccountSnapshot::disconnected(false, Some(e.to_string()), now_ms)
        }
    };

    // Preserve last authenticated snapshot marked `stale: true` if a refresh transiently fails.
    if !snap.authenticated {
        if let Some((_, prev)) = cached {
            if prev.authenticated {
                let mut stale = prev;
                stale.stale = true;
                stale.error = snap.error.take();
                return Json(stale).into_response();
            }
        }
    }

    if let Ok(mut guard) = state.engine.lock() {
        guard.kite_account_cache = Some((std::time::Instant::now(), snap.clone()));
    }
    Json(snap).into_response()
}

async fn api_paper(State(state): State<AppState>) -> Response {
    let Ok(guard) = state.engine.lock() else {
        return (StatusCode::INTERNAL_SERVER_ERROR, "state lock poisoned").into_response();
    };
    let ticks: Vec<Value> = guard
        .matcher
        .iter_books()
        .map(|(_, t)| {
            json!({
                "instrument_token": t.instrument_token.0,
                "ts_ns": t.ts_ns,
                "last_price": t.last_price.raw(),
                "last_qty": t.last_qty.raw(),
                "volume": t.volume,
                "oi": t.oi,
                "bids": t.bids.iter().map(|l| json!({ "price": l.price.raw(), "quantity": l.quantity.raw(), "orders": l.orders })).collect::<Vec<_>>(),
                "asks": t.asks.iter().map(|l| json!({ "price": l.price.raw(), "quantity": l.quantity.raw(), "orders": l.orders })).collect::<Vec<_>>(),
            })
        })
        .collect();
    let positions: Vec<Value> = guard
        .ledger
        .positions()
        .map(|(tok, pos)| {
            json!({
                "instrument_token": tok.0,
                "symbol": guard.token_symbols.get(tok).cloned().unwrap_or_default(),
                "qty": pos.qty,
                "avg_entry_price_e4": pos.avg_entry_price.raw(),
                "thesis_note": guard.position_theses.get(tok).cloned()
            })
        })
        .collect();
    let sym_map: serde_json::Map<String, Value> = guard
        .symbol_tokens
        .iter()
        .map(|(k, v)| (k.clone(), Value::Number(v.0.into())))
        .collect();
    let tok_meta: serde_json::Map<String, Value> = guard
        .token_to_symbol
        .iter()
        .map(|(tok, (exch, sym))| {
            (
                tok.to_string(),
                json!({
                    "exchange": exch,
                    "symbol": sym,
                    "display": format!("{exch}:{sym}")
                }),
            )
        })
        .collect();
    let fills: Vec<Value> = guard
        .recent_fills
        .iter()
        .filter_map(|f| serde_json::to_value(f).ok())
        .collect();

    Json(json!({
        "demo_replay": guard.demo_replay,
        "kill_switch_tripped": guard.risk.is_kill_switch_tripped(),
        "kill_switch_reason": guard.kill_switch_reason,
        "kill_switch_latched_at_ms": guard.kill_switch_latched_at_ms,
        "ticks": ticks,
        "symbol_tokens": sym_map,
        "token_to_symbol": tok_meta,
        "cash_paise": guard.ledger.cash_paise(),
        "realized_pnl_paise": guard.ledger.realized_pnl_paise(),
        "unrealized_mtm_paise": guard.ledger.unrealized_mtm_paise(&guard.marks),
        "fees_paid_paise": guard.ledger.fees_paid_paise(),
        "equity_paise": guard.ledger.equity_paise(&guard.marks),
        "positions": positions,
        "open_orders": guard.open_orders,
        "recent_fills": fills
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
struct PaperOrderRequest {
    symbol: String,
    #[serde(default = "default_exchange")]
    exchange: String,
    side: String,
    #[serde(default = "default_order_type")]
    order_type: String,
    #[serde(default = "default_product")]
    product: String,
    quantity: i64,
    limit_price: Option<String>,
    trigger_price: Option<String>,
    trailing_offset: Option<String>,
    note: Option<String>,
    client_order_id: Option<String>,
    source: Option<String>,
    #[serde(default)]
    live_confirm_blocked: Option<bool>,
}

fn default_exchange() -> String {
    "NSE".to_owned()
}
fn default_order_type() -> String {
    "MARKET".to_owned()
}
fn default_product() -> String {
    "NRML".to_owned()
}

async fn api_paper_order(
    State(state): State<AppState>,
    Json(req): Json<PaperOrderRequest>,
) -> Response {
    execute_paper_order(state, req, None).await
}

async fn api_paper_proxy_order(
    State(state): State<AppState>,
    Json(req): Json<PaperOrderRequest>,
) -> Response {
    execute_paper_order(state, req, Some("KITE_PROXY")).await
}

async fn execute_paper_order(
    state: AppState,
    req: PaperOrderRequest,
    forced_source: Option<&str>,
) -> Response {
    if validate_param("symbol", &req.symbol).is_err()
        || validate_param("exchange", &req.exchange).is_err()
    {
        return (StatusCode::BAD_REQUEST, "invalid symbol or exchange").into_response();
    }
    let Ok(side) = parse_side(&req.side) else {
        return (StatusCode::BAD_REQUEST, "invalid side").into_response();
    };
    let Ok(product) = parse_product(&req.product) else {
        return (StatusCode::BAD_REQUEST, "invalid product").into_response();
    };
    let Ok(qty) = Qty::new_positive(req.quantity) else {
        return (StatusCode::BAD_REQUEST, "quantity must be positive").into_response();
    };
    let order_type_label = req.order_type.trim().to_ascii_uppercase();
    let order_type = match order_type_label.as_str() {
        "MARKET" => OrderType::Market,
        "LIMIT" => OrderType::Limit,
        "SL" => OrderType::Sl,
        "SL-M" | "TRAILING_SL" => OrderType::Slm,
        _ => return (StatusCode::BAD_REQUEST, "unsupported order_type").into_response(),
    };
    let limit_price = match req.limit_price.as_deref() {
        Some(raw) if !raw.trim().is_empty() => match Price::from_decimal_str(raw) {
            Ok(p) => Some(p),
            Err(e) => return (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
        },
        _ => None,
    };
    let trigger_price = match req.trigger_price.as_deref() {
        Some(raw) if !raw.trim().is_empty() => match Price::from_decimal_str(raw) {
            Ok(p) => Some(p),
            Err(e) => return (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
        },
        _ => None,
    };
    let trailing_offset = match req.trailing_offset.as_deref() {
        Some(raw) if !raw.trim().is_empty() => match Price::from_decimal_str(raw) {
            Ok(p) => Some(p),
            Err(e) => return (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
        },
        _ => None,
    };

    let (params, meta) = (
        PaperOrderParams {
            symbol: req.symbol,
            exchange: req.exchange,
            side,
            order_type,
            product,
            qty,
            limit_price,
            client_order_id: req.client_order_id,
        },
        ExtendedOrderMeta {
            order_type_label: Some(order_type_label),
            trigger_price,
            trailing_offset,
            note: req.note,
            source: forced_source.map(str::to_owned).or(req.source),
            live_confirm_blocked: req.live_confirm_blocked.unwrap_or(false),
        },
    );

    let forwarder = {
        let Ok(guard) = state.engine.lock() else {
            return (StatusCode::INTERNAL_SERVER_ERROR, "state lock poisoned").into_response();
        };
        if guard.read_only_mirror {
            return (
                StatusCode::FORBIDDEN,
                "connect --read-only mirror rejects local order mutations; omit --read-only to forward to remote daemon",
            )
                .into_response();
        }
        guard.remote_forwarder.clone()
    };

    let result = if let Some(fwd) = forwarder {
        tokio::task::spawn_blocking(move || fwd.submit_order(&params, &meta))
            .await
            .map_err(|e| e.to_string())
            .and_then(|inner| inner)
    } else {
        let Ok(mut guard) = state.engine.lock() else {
            return (StatusCode::INTERNAL_SERVER_ERROR, "state lock poisoned").into_response();
        };
        guard.submit_extended_paper_order(params, meta)
    };

    match result {
        Ok(val) => {
            let _ = state.events_tx.send(
                json!({ "type": "PaperUpdate", "data": val }).to_string(),
            );
            Json(val).into_response()
        }
        Err(msg) => {
            let _ = state
                .events_tx
                .send(json!({ "type": "RiskEvent", "error": msg }).to_string());
            (StatusCode::BAD_REQUEST, msg).into_response()
        }
    }
}

async fn api_cancel_paper_order(
    State(state): State<AppState>,
    Path(order_id): Path<String>,
) -> Response {
    if validate_param("order_id", &order_id).is_err() {
        return (StatusCode::BAD_REQUEST, "invalid order_id").into_response();
    }
    let forwarder = {
        let Ok(guard) = state.engine.lock() else {
            return (StatusCode::INTERNAL_SERVER_ERROR, "state lock poisoned").into_response();
        };
        if guard.read_only_mirror {
            return (
                StatusCode::FORBIDDEN,
                "connect --read-only mirror rejects order cancellation; omit --read-only to forward to remote daemon",
            )
                .into_response();
        }
        guard.remote_forwarder.clone()
    };
    let res = if let Some(fwd) = forwarder {
        let oid = order_id.clone();
        tokio::task::spawn_blocking(move || fwd.cancel_order(&oid))
            .await
            .map_err(|e| e.to_string())
            .and_then(|inner| inner)
    } else {
        let Ok(mut guard) = state.engine.lock() else {
            return (StatusCode::INTERNAL_SERVER_ERROR, "state lock poisoned").into_response();
        };
        guard.cancel_open_order(&order_id).map(|cancelled| {
            json!({
                "status": "cancelled",
                "order_id": cancelled.order_id,
                "client_order_id": cancelled.client_order_id
            })
        })
    };
    match res {
        Ok(payload) => {
            let _ = state
                .events_tx
                .send(json!({ "type": "PaperUpdate", "data": payload }).to_string());
            Json(payload).into_response()
        }
        Err(msg) => (StatusCode::NOT_FOUND, msg).into_response(),
    }
}

#[derive(Debug, Deserialize)]
struct ModifyOrderRequest {
    quantity: Option<i64>,
    limit_price: Option<String>,
    trigger_price: Option<String>,
}

async fn api_modify_paper_order(
    State(state): State<AppState>,
    Path(order_id): Path<String>,
    Json(req): Json<ModifyOrderRequest>,
) -> Response {
    if validate_param("order_id", &order_id).is_err() {
        return (StatusCode::BAD_REQUEST, "invalid order_id").into_response();
    }
    let new_qty = match req.quantity {
        Some(q) => match Qty::new_positive(q) {
            Ok(v) => Some(v),
            Err(_) => return (StatusCode::BAD_REQUEST, "quantity must be positive").into_response(),
        },
        None => None,
    };
    let new_limit = match req.limit_price.as_deref() {
        Some(raw) if !raw.trim().is_empty() => match Price::from_decimal_str(raw) {
            Ok(p) => Some(p),
            Err(e) => return (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
        },
        _ => None,
    };
    let new_trigger = match req.trigger_price.as_deref() {
        Some(raw) if !raw.trim().is_empty() => match Price::from_decimal_str(raw) {
            Ok(p) => Some(p),
            Err(e) => return (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
        },
        _ => None,
    };
    let forwarder = {
        let Ok(guard) = state.engine.lock() else {
            return (StatusCode::INTERNAL_SERVER_ERROR, "state lock poisoned").into_response();
        };
        if guard.read_only_mirror {
            return (
                StatusCode::FORBIDDEN,
                "connect --read-only mirror rejects order modification; omit --read-only to forward to remote daemon",
            )
                .into_response();
        }
        guard.remote_forwarder.clone()
    };
    let res = if let Some(fwd) = forwarder {
        let oid = order_id.clone();
        tokio::task::spawn_blocking(move || fwd.modify_order(&oid, new_qty, new_limit, new_trigger))
            .await
            .map_err(|e| e.to_string())
            .and_then(|inner| inner)
    } else {
        let Ok(mut guard) = state.engine.lock() else {
            return (StatusCode::INTERNAL_SERVER_ERROR, "state lock poisoned").into_response();
        };
        guard.modify_open_order(&order_id, new_qty, new_limit, new_trigger, None)
    };
    match res {
        Ok(val) => {
            let _ = state
                .events_tx
                .send(json!({ "type": "PaperUpdate", "data": val }).to_string());
            Json(val).into_response()
        }
        Err(msg) if msg.contains("not found") => (StatusCode::NOT_FOUND, msg).into_response(),
        Err(msg) => {
            let _ = state
                .events_tx
                .send(json!({ "type": "RiskEvent", "error": msg }).to_string());
            (StatusCode::BAD_REQUEST, msg).into_response()
        }
    }
}

async fn api_kill_switch(
    State(state): State<AppState>,
    body: axum::body::Bytes,
) -> Response {
    let reason = if body.is_empty() {
        "API kill-switch trigger".to_owned()
    } else {
        serde_json::from_slice::<Value>(&body)
            .ok()
            .and_then(|v| v.get("reason").and_then(Value::as_str).map(str::to_owned))
            .map(|r| crate::state::sanitize_latch_reason(&r))
            .unwrap_or_else(|| "API kill-switch trigger".to_owned())
    };
    let forwarder = {
        let Ok(guard) = state.engine.lock() else {
            return (StatusCode::INTERNAL_SERVER_ERROR, "state lock poisoned").into_response();
        };
        if guard.read_only_mirror {
            return (
                StatusCode::FORBIDDEN,
                "connect --read-only mirror rejects kill-switch mutation; omit --read-only to forward to remote daemon",
            )
                .into_response();
        }
        guard.remote_forwarder.clone()
    };
    let (ks_reason, ks_ts_ms) = if let Some(fwd) = forwarder {
        let res = tokio::task::spawn_blocking(move || fwd.trip_kill_switch())
            .await
            .map_err(|e| e.to_string())
            .and_then(|inner| inner);
        if let Err(msg) = res {
            return (StatusCode::BAD_GATEWAY, msg).into_response();
        }
        let guard = state.engine.lock().ok();
        (
            guard
                .as_ref()
                .and_then(|g| g.kill_switch_reason.clone())
                .or(Some(reason)),
            guard.and_then(|g| g.kill_switch_latched_at_ms),
        )
    } else {
        let Ok(mut guard) = state.engine.lock() else {
            return (StatusCode::INTERNAL_SERVER_ERROR, "state lock poisoned").into_response();
        };
        if let Err(msg) = guard.trip_manual_kill_switch_with_reason(&reason) {
            return (StatusCode::INTERNAL_SERVER_ERROR, msg).into_response();
        }
        (guard.kill_switch_reason.clone(), guard.kill_switch_latched_at_ms)
    };
    let _ = state.events_tx.send(
        json!({
            "type": "RiskEvent",
            "kill_switch_tripped": true,
            "kill_switch_reason": ks_reason,
            "kill_switch_latched_at_ms": ks_ts_ms
        })
        .to_string(),
    );
    Json(json!({
        "kill_switch_tripped": true,
        "kill_switch_reason": ks_reason,
        "kill_switch_latched_at_ms": ks_ts_ms
    }))
    .into_response()
}

async fn api_reset_kill_switch(State(state): State<AppState>) -> Response {
    let seq = {
        let Ok(mut guard) = state.engine.lock() else {
            return (StatusCode::INTERNAL_SERVER_ERROR, "state lock poisoned").into_response();
        };
        if guard.read_only_mirror {
            return (
                StatusCode::FORBIDDEN,
                "connect --read-only mirror rejects kill-switch reset",
            )
                .into_response();
        }
        if !matches!(guard.mode, th_core::ExecutionMode::PaperOnly) {
            return (
                StatusCode::FORBIDDEN,
                "kill-switch reset is strictly restricted to PAPER_ONLY mode",
            )
                .into_response();
        }
        match guard.reset_paper_kill_switch() {
            Ok(s) => s,
            Err(msg) => return (StatusCode::FORBIDDEN, msg).into_response(),
        }
    };
    let _ = state.events_tx.send(
        json!({ "type": "RiskEvent", "kill_switch_tripped": false }).to_string(),
    );
    Json(json!({
        "kill_switch_tripped": false,
        "wal_seq": seq,
        "marker": crate::state::KILL_SWITCH_RESET_PAPER_MARKER
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
struct AgentEventRequest {
    source: String,
    verdict: String,
    #[serde(default)]
    client_order_id: Option<String>,
    #[serde(default)]
    symbol: Option<String>,
    #[serde(default)]
    rule: Option<String>,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    latency_ns: Option<u64>,
}

fn sanitize_agent_text(raw: Option<String>, max_chars: usize, fallback: &str) -> String {
    match raw {
        Some(s) => {
            let clean: String = s
                .chars()
                .filter(|c| !c.is_control())
                .take(max_chars)
                .collect();
            let trimmed = clean.trim();
            if trimmed.is_empty() {
                fallback.to_owned()
            } else {
                trimmed.to_owned()
            }
        }
        None => fallback.to_owned(),
    }
}

async fn api_risk_agent_event(
    State(state): State<AppState>,
    Json(req): Json<AgentEventRequest>,
) -> Response {
    let source = req.source.trim().to_ascii_uppercase();
    if !crate::state::ALLOWED_RISK_SOURCES.contains(&source.as_str()) {
        return (
            StatusCode::BAD_REQUEST,
            "invalid source (expected UI|OPENALGO|MCP|HOOK_GUARD|KITE_PROXY)",
        )
            .into_response();
    }
    let verdict = req.verdict.trim().to_ascii_uppercase();
    if verdict != "ALLOWED" && verdict != "BLOCKED" {
        return (
            StatusCode::BAD_REQUEST,
            "invalid verdict (expected ALLOWED|BLOCKED)",
        )
            .into_response();
    }
    let rule = req.rule.and_then(|r| {
        let s = sanitize_agent_text(Some(r), 64, "");
        if s.is_empty() { None } else { Some(s) }
    });
    let reason = req.reason.and_then(|r| {
        let s = sanitize_agent_text(Some(r), 240, "");
        if s.is_empty() { None } else { Some(s) }
    });
    let ev = crate::state::RiskFeedEvent {
        ts_ns: 0,
        client_order_id: sanitize_agent_text(req.client_order_id, 64, "agent-event"),
        symbol: sanitize_agent_text(req.symbol, 48, "KITE-CLI"),
        verdict,
        rule,
        reason,
        latency_ns: req.latency_ns.unwrap_or(0),
        source,
    };
    let stored = {
        let Ok(mut guard) = state.engine.lock() else {
            return (StatusCode::INTERNAL_SERVER_ERROR, "state lock poisoned").into_response();
        };
        guard.record_agent_event(ev)
    };
    let _ = state
        .events_tx
        .send(json!({ "type": "RiskEvent", "data": stored }).to_string());
    Json(json!({ "ok": true, "event": stored })).into_response()
}

async fn api_risk_feed(State(state): State<AppState>) -> Response {
    let Ok(guard) = state.engine.lock() else {
        return (StatusCode::INTERNAL_SERVER_ERROR, "state lock poisoned").into_response();
    };
    let (p50_ns, p95_ns, p99_ns) = guard.latency_percentiles();
    let events: Vec<Value> = guard
        .risk_feed
        .iter()
        .filter_map(|e| serde_json::to_value(e).ok())
        .collect();
    let cfg = guard.risk.config();
    Json(json!({
        "mode": format!("{:?}", guard.mode),
        "kill_switch_tripped": guard.risk.is_kill_switch_tripped(),
        "kill_switch_reason": guard.kill_switch_reason,
        "kill_switch_latched_at_ms": guard.kill_switch_latched_at_ms,
        "consecutive_losses": guard.risk.consecutive_losses(),
        "open_resting_orders": guard.open_orders.len(),
        "limits": {
            "max_order_value_paise": cfg.max_order_value_paise,
            "max_daily_loss_paise": cfg.max_daily_loss_paise,
            "max_symbol_exposure_paise": cfg.max_symbol_exposure_paise,
            "max_orders_per_sec": cfg.max_orders_per_sec,
            "max_orders_per_min": cfg.max_orders_per_min,
            "max_orders_per_day": cfg.max_orders_per_day,
            "max_mods_per_order": cfg.max_mods_per_order,
            "live_confirm_allowed": false
        },
        "p50_ns": p50_ns,
        "p95_ns": p95_ns,
        "p99_ns": p99_ns,
        "events": events
    }))
    .into_response()
}

#[derive(Debug, Default, Deserialize)]
struct MarketSearchQuery {
    q: Option<String>,
}

#[derive(Debug, Deserialize)]
struct MarketSubscribeRequest {
    symbol: String,
}

const KNOWN_SEARCH_CATALOG: &[(u32, &str, &str, i64)] = &[
    (408_065, "NSE", "INFY", 15_200_000),
    (738_561, "NSE", "RELIANCE", 13_000_000),
    (2_953_217, "NSE", "TCS", 40_000_000),
    (341_249, "NSE", "HDFCBANK", 17_500_000),
    (1_270_529, "NSE", "ICICIBANK", 12_800_000),
    (779_521, "NSE", "SBIN", 8_200_000),
    (1_510_401, "NSE", "AXISBANK", 11_600_000),
    (13_500_162, "NFO", "NIFTY26DECCE", 1_950_000),
    (13_600_162, "NFO", "BANKNIFTY26DECCE", 3_400_000),
];

fn validate_search_query(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("query must not be empty");
    }
    if trimmed.len() > 32 {
        return Err("query exceeds 32 character limit");
    }
    if trimmed.starts_with('-') || trimmed.contains("--confirm") {
        return Err("invalid characters in search query");
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '-' | '_' | ' '))
    {
        return Err("query accepts only alphanumeric, ':', '-', '_', or space");
    }
    Ok(trimmed.to_ascii_uppercase())
}

async fn api_market_search(
    State(state): State<AppState>,
    Query(query): Query<MarketSearchQuery>,
) -> Response {
    let raw = query.q.unwrap_or_default();
    let q = match validate_search_query(&raw) {
        Ok(clean) => clean,
        Err(msg) => return (StatusCode::BAD_REQUEST, msg).into_response(),
    };

    let (kite, mut local_items) = {
        let Ok(guard) = state.engine.lock() else {
            return (StatusCode::INTERNAL_SERVER_ERROR, "state lock poisoned").into_response();
        };
        let mut items: Vec<(u32, String, String)> = guard
            .token_to_symbol
            .iter()
            .map(|(&tok, (ex, sy))| (tok, ex.clone(), sy.clone()))
            .collect();
        for &(tok, ex, sy, _) in KNOWN_SEARCH_CATALOG {
            if !items.iter().any(|(_, e, s)| e == ex && s == sy) {
                items.push((tok, ex.to_owned(), sy.to_owned()));
            }
        }
        (guard.kite.clone(), items)
    };

    // Match local/subscribed + catalog entries first.
    let mut results: Vec<Value> = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for (tok, ex, sy) in local_items.drain(..) {
        let display = format!("{ex}:{sy}");
        if (display.contains(&q) || sy.contains(&q)) && seen.insert(display.clone()) {
            results.push(json!({
                "instrument_token": tok,
                "exchange": ex,
                "symbol": sy,
                "display": display
            }));
        }
    }

    // Best-effort live Kite symbol resolution (never blocks engine lock).
    if results.len() < 8 && !q.contains(' ') {
        let q_live = q.clone();
        if let Ok(Ok(resolved)) =
            tokio::task::spawn_blocking(move || kite.market_resolve(&q_live)).await
        {
            let ex = resolved.exchange.trim().to_ascii_uppercase();
            let sy = resolved.tradingsymbol.trim().to_ascii_uppercase();
            let display = format!("{ex}:{sy}");
            if seen.insert(display.clone()) {
                results.push(json!({
                    "instrument_token": resolved.instrument_token,
                    "exchange": ex,
                    "symbol": sy,
                    "display": display
                }));
            }
        }
    }

    results.truncate(8);
    Json(json!({ "query": q, "results": results })).into_response()
}

fn synthetic_subscribe_tick(token: th_core::InstrumentToken, mid_e4: i64) -> th_core::L2Tick {
    let step: i64 = 500;
    let mk = |p: i64, q: i64| th_core::DepthLevel {
        price: Price::from_raw(p.max(1)),
        quantity: Qty::from_raw(q),
        orders: 4,
    };
    let ts_ns = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX));
    th_core::L2Tick {
        instrument_token: token,
        ts_ns,
        last_price: Price::from_raw(mid_e4),
        last_qty: Qty::from_raw(10),
        volume: 100_000,
        oi: 0,
        bids: [
            mk(mid_e4 - step, 150),
            mk(mid_e4 - step * 2, 220),
            mk(mid_e4 - step * 3, 300),
            mk(mid_e4 - step * 4, 410),
            mk(mid_e4 - step * 5, 500),
        ],
        asks: [
            mk(mid_e4 + step, 150),
            mk(mid_e4 + step * 2, 220),
            mk(mid_e4 + step * 3, 300),
            mk(mid_e4 + step * 4, 410),
            mk(mid_e4 + step * 5, 500),
        ],
    }
}

async fn api_market_subscribe(
    State(state): State<AppState>,
    Json(req): Json<MarketSubscribeRequest>,
) -> Response {
    let raw = req.symbol.trim().to_ascii_uppercase();
    if validate_param("symbol", &raw).is_err() || raw.len() > 32 {
        return (StatusCode::BAD_REQUEST, "invalid symbol").into_response();
    }
    let (exch, sym) = if let Some((e, s)) = raw.split_once(':') {
        (e.trim().to_owned(), s.trim().to_owned())
    } else if raw.ends_with("CE") || raw.ends_with("PE") || raw.ends_with("FUT") {
        ("NFO".to_owned(), raw.clone())
    } else {
        ("NSE".to_owned(), raw.clone())
    };
    if exch.is_empty() || sym.is_empty() {
        return (StatusCode::BAD_REQUEST, "invalid symbol format").into_response();
    }
    let display = format!("{exch}:{sym}");
    let kite = {
        let Ok(guard) = state.engine.lock() else {
            return (StatusCode::INTERNAL_SERVER_ERROR, "state lock poisoned").into_response();
        };
        guard.kite.clone()
    };

    let disp_clone = display.clone();
    let live_res = tokio::task::spawn_blocking(move || {
        kite.market_quotes(&[disp_clone])
    })
    .await;

    let (mut tick, is_synthetic) = match live_res {
        Ok(Ok(map)) => {
            if let Some(t) = map.get(&display).copied().or_else(|| map.values().next().copied()) {
                (t, false)
            } else {
                let (tok, px) = KNOWN_SEARCH_CATALOG
                    .iter()
                    .find(|(_, e, s, _)| *e == exch && *s == sym)
                    .map_or((900_001, 10_000_000), |&(t, _, _, p)| (t, p));
                (synthetic_subscribe_tick(th_core::InstrumentToken(tok), px), true)
            }
        }
        _ => {
            let (tok, px) = KNOWN_SEARCH_CATALOG
                .iter()
                .find(|(_, e, s, _)| *e == exch && *s == sym)
                .map_or((900_001, 10_000_000), |&(t, _, _, p)| (t, p));
            (synthetic_subscribe_tick(th_core::InstrumentToken(tok), px), true)
        }
    };

    let live_stream_updated = if let Ok(mut guard) = state.engine.lock() {
        // Avoid clobbering an active symbol's book (e.g., demo-replay `NFO:NIFTY26DECCE`
        // shares `DEFAULT_TOKEN = 408_065` with catalog `NSE:INFY`) on synthetic subscribes.
        if is_synthetic {
            let collides = guard
                .token_to_symbol
                .get(&tick.instrument_token.0)
                .is_some_and(|(existing_ex, existing_sym)| {
                    !existing_ex.eq_ignore_ascii_case(&exch)
                        || !existing_sym.eq_ignore_ascii_case(&sym)
                });
            if collides {
                let mut candidate = 910_000_u32;
                while guard.token_to_symbol.contains_key(&candidate) {
                    candidate = candidate.saturating_add(1);
                }
                tick.instrument_token = th_core::InstrumentToken(candidate);
            }
        }
        guard.register_token_symbol(tick.instrument_token, &exch, &sym);
        guard.ingest_tick(Some(&display), tick);
        if !guard.demo_replay {
            guard.add_live_subscription(&display)
        } else {
            false
        }
    } else {
        false
    };
    let _ = state.events_tx.send(
        json!({
            "type": "Tick",
            "token": tick.instrument_token.0,
            "last_price_e4": tick.last_price.raw()
        })
        .to_string(),
    );
    Json(json!({
        "ok": true,
        "instrument_token": tick.instrument_token.0,
        "exchange": exch,
        "symbol": sym,
        "display": display,
        "is_synthetic": is_synthetic,
        "live_stream_updated": live_stream_updated
    }))
    .into_response()
}

#[derive(Debug, Default, Deserialize)]
struct GexQuery {
    underlying: Option<String>,
    symbol: Option<String>,
}

async fn api_gex(State(state): State<AppState>, Query(query): Query<GexQuery>) -> Response {
    let requested = query
        .underlying
        .as_deref()
        .or(query.symbol.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(raw) = requested {
        if validate_param("underlying", raw).is_err() {
            return (StatusCode::BAD_REQUEST, "invalid underlying").into_response();
        }
    }

    let (kite, default_underlying, demo_replay) = {
        let Ok(guard) = state.engine.lock() else {
            return (StatusCode::INTERNAL_SERVER_ERROR, "state lock poisoned").into_response();
        };
        (guard.kite.clone(), guard.underlying.clone(), guard.demo_replay)
    };
    let underlying = requested
        .map(|s| s.to_ascii_uppercase())
        .unwrap_or(default_underlying);
    let ul_for_fetch = underlying.clone();
    let res = tokio::task::spawn_blocking(move || {
        let chain = kite
            .options_chain(&ul_for_fetch, None, Some(6))
            .map_err(|e| e.to_string())?;
        let dte = th_kite::days_to_expiry_from_ist(&chain.expiry);
        Ok::<_, String>(th_store::analyze_option_chain_gex(&chain, dte, 650))
    })
    .await
    .map_err(|e| e.to_string())
    .and_then(|inner| inner);

    match res {
        Ok(report) => {
            if let Ok(mut guard) = state.engine.lock() {
                guard.cached_gex = Some(report.clone());
            }
            Json(report).into_response()
        }
        Err(_) if demo_replay => {
            let chain = build_demo_option_chain(&underlying);
            let report = th_store::analyze_option_chain_gex(&chain, 7, 650);
            if let Ok(mut guard) = state.engine.lock() {
                guard.cached_gex = Some(report.clone());
            }
            match serde_json::to_value(&report) {
                Ok(mut val) => {
                    if let Some(obj) = val.as_object_mut() {
                        obj.insert("is_synthetic".to_owned(), Value::Bool(true));
                    }
                    Json(val).into_response()
                }
                Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
            }
        }
        Err(msg) => (StatusCode::BAD_GATEWAY, msg).into_response(),
    }
}

/// Builds a deterministic integer-only option chain for `--demo-replay` when live `kite` is absent.
/// Zero floating-point math; produces 11 strikes with Put OI below ATM and Call OI above ATM so
/// `th_store::analyze_option_chain_gex` yields realistic walls, Greeks, and a Zero-Gamma Flip.
fn build_demo_option_chain(underlying: &str) -> th_kite::OptionChain {
    let upper = underlying.trim().to_ascii_uppercase();
    let label = if upper.is_empty() {
        "NIFTY".to_owned()
    } else {
        upper
    };
    let (spot_paise, step_paise, lot_size, base_token): (i64, i64, i64, u32) =
        if label.contains("SENSEX") {
            (7_850_000, 10_000, 20, 14_100_000)
        } else if label.contains("BANKEX") {
            (5_800_000, 10_000, 30, 14_200_000)
        } else if label.contains("BANKNIFTY") {
            (5_200_000, 10_000, 30, 13_600_000)
        } else if label.contains("FINNIFTY") {
            (2_380_000, 5_000, 60, 13_700_000)
        } else {
            (2_450_000, 5_000, 65, 13_500_000)
        };
    let expiry = "2026-12-31".to_owned();
    let strikes_each_side: i64 = 5;
    let mut strikes = Vec::with_capacity((strikes_each_side * 2 + 1) as usize);
    for offset in -strikes_each_side..=strikes_each_side {
        let strike_paise = spot_paise.saturating_add(offset.saturating_mul(step_paise));
        let strike_rupees = strike_paise / 100;
        let abs_off = offset.abs();
        let time_val_paise = (22_000_i64.saturating_sub(abs_off.saturating_mul(2_200))).max(1_500);
        let call_price_paise = spot_paise
            .saturating_sub(strike_paise)
            .max(0)
            .saturating_add(time_val_paise);
        let put_price_paise = strike_paise
            .saturating_sub(spot_paise)
            .max(0)
            .saturating_add(time_val_paise);
        let call_oi = if offset >= 0 {
            180_000_i64.saturating_add(offset.saturating_mul(45_000))
        } else {
            60_000_i64.saturating_add((strikes_each_side + offset).max(0).saturating_mul(15_000))
        };
        let put_oi = if offset <= 0 {
            190_000_i64.saturating_add(abs_off.saturating_mul(50_000))
        } else {
            55_000_i64.saturating_add((strikes_each_side - offset).max(0).saturating_mul(12_000))
        };
        let tok_idx = (offset + strikes_each_side) as u32;
        strikes.push(th_kite::OptionStrikeRow {
            strike: Price::from_raw(strike_paise.saturating_mul(100)),
            expiry: expiry.clone(),
            call: th_kite::OptionLeg {
                instrument_token: base_token.saturating_add(tok_idx.saturating_mul(2)),
                tradingsymbol: format!("{label}{expiry}{strike_rupees}CE"),
                last_price: Price::from_raw(call_price_paise.saturating_mul(100)),
                oi: call_oi,
                oi_change: 12_000_i64.saturating_add(offset.saturating_mul(1_000)),
                volume: (call_oi / 3).max(0) as u64,
            },
            put: th_kite::OptionLeg {
                instrument_token: base_token.saturating_add(tok_idx.saturating_mul(2)).saturating_add(1),
                tradingsymbol: format!("{label}{expiry}{strike_rupees}PE"),
                last_price: Price::from_raw(put_price_paise.saturating_mul(100)),
                oi: put_oi,
                oi_change: 9_500_i64.saturating_sub(offset.saturating_mul(800)),
                volume: (put_oi / 3).max(0) as u64,
            },
        });
    }
    th_kite::OptionChain {
        underlying: label,
        spot_price: Price::from_raw(spot_paise.saturating_mul(100)),
        expiry,
        lot_size,
        strikes,
    }
}

async fn api_audit(State(state): State<AppState>) -> Response {
    let (kite, audit_cfg) = {
        let Ok(guard) = state.engine.lock() else {
            return (StatusCode::INTERNAL_SERVER_ERROR, "state lock poisoned").into_response();
        };
        if let Some(ref cached) = guard.cached_audit {
            return audit_json_response(
                cached,
                guard.audit_config.max_daily_loss_paise,
                guard.audit_is_sample,
            );
        }
        (guard.kite.clone(), guard.audit_config)
    };
    let res = tokio::task::spawn_blocking(move || {
        let trades = kite.list_trades().map_err(|e| e.to_string())?;
        let mut fills = Vec::with_capacity(trades.len());
        for t in &trades {
            if let Ok(f) = from_kite_trade(t) {
                fills.push(f);
            }
        }
        Ok::<_, String>(run_audit(&fills, audit_cfg))
    })
    .await
    .map_err(|e| e.to_string())
    .and_then(|inner| inner);

    match res {
        Ok(report) => {
            let max_loss = if let Ok(mut guard) = state.engine.lock() {
                guard.cached_audit = Some(report.clone());
                guard.audit_is_sample = false;
                guard.audit_config.max_daily_loss_paise
            } else {
                audit_cfg.max_daily_loss_paise
            };
            audit_json_response(&report, max_loss, false)
        }
        Err(msg) => (StatusCode::BAD_GATEWAY, msg).into_response(),
    }
}

async fn api_audit_csv(State(state): State<AppState>, body: String) -> Response {
    let audit_cfg = state
        .engine
        .lock()
        .map(|g| g.audit_config)
        .unwrap_or_default();
    let res = tokio::task::spawn_blocking(move || {
        parse_console_csv_str(&body).map(|fills| run_audit(&fills, audit_cfg))
    })
    .await;
    let report = match res {
        Ok(Ok(r)) => r,
        Ok(Err(e)) => return (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };
    if let Ok(mut guard) = state.engine.lock() {
        guard.cached_audit = Some(report.clone());
        guard.audit_is_sample = false;
    }
    audit_json_response(&report, audit_cfg.max_daily_loss_paise, false)
}

fn audit_json_response(
    report: &th_audit::AuditReport,
    max_daily_loss_paise: i64,
    is_sample: bool,
) -> Response {
    match serde_json::to_value(report) {
        Ok(mut val) => {
            if let Some(obj) = val.as_object_mut() {
                obj.insert(
                    "max_daily_loss_paise".to_owned(),
                    Value::from(max_daily_loss_paise),
                );
                obj.insert("is_sample".to_owned(), Value::Bool(is_sample));
            }
            Json(val).into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

fn now_utc_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0_i64, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

fn approval_error_response(err: crate::approvals::ApprovalError) -> Response {
    let status = match err.code {
        "APPROVAL_NOT_FOUND" => StatusCode::NOT_FOUND,
        "KILL_SWITCH_LATCHED" => StatusCode::CONFLICT,
        "INVALID_CONFIRMATION_CODE" | "PAYLOAD_HASH_MISMATCH" => StatusCode::FORBIDDEN,
        "APPROVAL_EXPIRED"
        | "APPROVAL_ALREADY_CONSUMED"
        | "APPROVAL_NOT_PENDING"
        | "APPROVAL_NOT_APPROVED"
        | "APPROVAL_NOT_REJECTABLE"
        | "APPROVAL_NOT_CONSUMED" => StatusCode::CONFLICT,
        _ => StatusCode::BAD_REQUEST,
    };
    (
        status,
        Json(json!({
            "ok": false,
            "error": err.code,
            "message": err.message
        })),
    )
        .into_response()
}

#[derive(Debug, Deserialize)]
struct CreateApprovalRequest {
    argv: Vec<String>,
    command_family: String,
    #[serde(default)]
    symbol: Option<String>,
    #[serde(default)]
    side: Option<String>,
    #[serde(default)]
    quantity: Option<i64>,
    #[serde(default)]
    estimated_value_paise: Option<i64>,
    #[serde(default)]
    ttl_secs: Option<u64>,
}

async fn api_approvals_create(
    State(state): State<AppState>,
    Json(req): Json<CreateApprovalRequest>,
) -> Response {
    let now_ms = now_utc_ms();
    let cfg_ttl = th_risk::load_guard_mode().approval_ttl_secs;
    let ttl_secs = req.ttl_secs.unwrap_or(cfg_ttl);
    let created = {
        let Ok(mut guard) = state.engine.lock() else {
            return (StatusCode::INTERNAL_SERVER_ERROR, "state lock poisoned").into_response();
        };
        let ks = guard.risk.is_kill_switch_tripped();
        let params = crate::approvals::QueueApprovalParams {
            argv: req.argv,
            command_family: req.command_family,
            symbol: req.symbol,
            side: req.side,
            quantity: req.quantity,
            estimated_value_paise: req.estimated_value_paise,
            ttl_secs,
        };
        match guard.approvals.queue(params, ks, now_ms) {
            Ok(rec) => {
                let sha_short: String = rec.payload_sha256.chars().take(16).collect();
                guard.record_approval_wal_marker(
                    "queued",
                    &rec.id,
                    &format!("family={}/sha={sha_short}", rec.command_family),
                );
                Ok(rec)
            }
            Err(e) => Err(e),
        }
    };

    match created {
        Ok(rec) => {
            let _ = state.events_tx.send(
                json!({ "type": "ApprovalUpdate", "id": rec.id, "status": rec.status.as_str() })
                    .to_string(),
            );
            // CRITICAL SECURITY INVARIANT: NEVER return `code` to the requesting agent!
            Json(json!({
                "id": rec.id,
                "payload_sha256": rec.payload_sha256,
                "status": rec.status.as_str(),
                "created_at_epoch_ms": rec.created_at_epoch_ms,
                "expires_at_epoch_ms": rec.expires_at_epoch_ms,
                "command_family": rec.command_family,
                "estimated_value_paise": rec.estimated_value_paise
            }))
            .into_response()
        }
        Err(e) => approval_error_response(e),
    }
}

async fn api_approvals_list(State(state): State<AppState>) -> Response {
    let now_ms = now_utc_ms();
    let items = {
        let Ok(mut guard) = state.engine.lock() else {
            return (StatusCode::INTERNAL_SERVER_ERROR, "state lock poisoned").into_response();
        };
        let (list, expired_ids) = guard.approvals.list(now_ms);
        for eid in expired_ids {
            guard.record_approval_wal_marker("expired", &eid, "ttl elapsed");
        }
        list
    };
    let rows: Vec<Value> = items
        .into_iter()
        .map(|rec| {
            let rem_ms = rec.expires_at_epoch_ms.saturating_sub(now_ms).max(0);
            let rem_secs = rem_ms / 1_000;
            json!({
                "id": rec.id,
                "code": if rec.status == crate::approvals::ApprovalStatus::Pending { Some(rec.code) } else { None },
                "argv": rec.argv,
                "command_family": rec.command_family,
                "payload_sha256": rec.payload_sha256,
                "symbol": rec.symbol,
                "side": rec.side,
                "quantity": rec.quantity,
                "estimated_value_paise": rec.estimated_value_paise,
                "status": rec.status.as_str(),
                "created_at_epoch_ms": rec.created_at_epoch_ms,
                "expires_at_epoch_ms": rec.expires_at_epoch_ms,
                "remaining_ttl_secs": rem_secs,
                "decided_at_epoch_ms": rec.decided_at_epoch_ms,
                "decided_by": rec.decided_by,
                "reject_reason": rec.reject_reason,
                "consumed": rec.consumed,
                "exit_code": rec.exit_code
            })
        })
        .collect();
    Json(json!({ "approvals": rows })).into_response()
}

async fn api_approval_status(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    let now_ms = now_utc_ms();
    let found = {
        let Ok(mut guard) = state.engine.lock() else {
            return (StatusCode::INTERNAL_SERVER_ERROR, "state lock poisoned").into_response();
        };
        let (item, expired_ids) = guard.approvals.get(&id, now_ms);
        for eid in expired_ids {
            guard.record_approval_wal_marker("expired", &eid, "ttl elapsed");
        }
        item
    };
    // CRITICAL SECURITY INVARIANT: NEVER return `code` on `/status` polling!
    match found {
        Some(rec) => Json(json!({
            "id": rec.id,
            "status": rec.status.as_str(),
            "expires_at_epoch_ms": rec.expires_at_epoch_ms,
            "reject_reason": rec.reject_reason
        }))
        .into_response(),
        None => (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "error": "APPROVAL_NOT_FOUND", "message": format!("Approval '{id}' not found.") })),
        )
            .into_response(),
    }
}

#[derive(Debug, Deserialize)]
struct ApproveDecisionRequest {
    code: String,
    #[serde(default = "default_decided_by_ui")]
    decided_by: String,
}

fn default_decided_by_ui() -> String {
    "console_ui".to_owned()
}

async fn api_approval_approve(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<ApproveDecisionRequest>,
) -> Response {
    let now_ms = now_utc_ms();
    let decided_by = if req.decided_by == "cli_tty" {
        "cli_tty"
    } else {
        "console_ui"
    };
    let res = {
        let Ok(mut guard) = state.engine.lock() else {
            return (StatusCode::INTERNAL_SERVER_ERROR, "state lock poisoned").into_response();
        };
        let ks = guard.risk.is_kill_switch_tripped();
        match guard.approvals.approve(&id, &req.code, decided_by, ks, now_ms) {
            Ok((rec, expired_ids)) => {
                for eid in expired_ids {
                    guard.record_approval_wal_marker("expired", &eid, "ttl elapsed");
                }
                guard.record_approval_wal_marker("approved", &rec.id, &format!("by={decided_by}"));
                Ok(rec)
            }
            Err(e) => Err(e),
        }
    };
    match res {
        Ok(rec) => {
            let _ = state.events_tx.send(
                json!({ "type": "ApprovalUpdate", "id": rec.id, "status": rec.status.as_str() })
                    .to_string(),
            );
            Json(json!({
                "ok": true,
                "id": rec.id,
                "status": rec.status.as_str(),
                "decided_by": rec.decided_by
            }))
            .into_response()
        }
        Err(e) => approval_error_response(e),
    }
}

#[derive(Debug, Deserialize)]
struct RejectDecisionRequest {
    #[serde(default)]
    reason: Option<String>,
    #[serde(default = "default_decided_by_ui")]
    decided_by: String,
}

async fn api_approval_reject(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<RejectDecisionRequest>,
) -> Response {
    let now_ms = now_utc_ms();
    let decided_by = if req.decided_by == "cli_tty" {
        "cli_tty"
    } else {
        "console_ui"
    };
    let res = {
        let Ok(mut guard) = state.engine.lock() else {
            return (StatusCode::INTERNAL_SERVER_ERROR, "state lock poisoned").into_response();
        };
        match guard.approvals.reject(&id, req.reason, decided_by, now_ms) {
            Ok((rec, expired_ids)) => {
                for eid in expired_ids {
                    guard.record_approval_wal_marker("expired", &eid, "ttl elapsed");
                }
                guard.record_approval_wal_marker(
                    "rejected",
                    &rec.id,
                    rec.reject_reason.as_deref().unwrap_or("human rejected"),
                );
                Ok(rec)
            }
            Err(e) => Err(e),
        }
    };
    match res {
        Ok(rec) => {
            let _ = state.events_tx.send(
                json!({ "type": "ApprovalUpdate", "id": rec.id, "status": rec.status.as_str() })
                    .to_string(),
            );
            Json(json!({
                "ok": true,
                "id": rec.id,
                "status": rec.status.as_str(),
                "reject_reason": rec.reject_reason
            }))
            .into_response()
        }
        Err(e) => approval_error_response(e),
    }
}

#[derive(Debug, Deserialize)]
struct ClaimApprovalRequest {
    payload_sha256: String,
}

async fn api_approval_claim(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<ClaimApprovalRequest>,
) -> Response {
    let now_ms = now_utc_ms();
    let res = {
        let Ok(mut guard) = state.engine.lock() else {
            return (StatusCode::INTERNAL_SERVER_ERROR, "state lock poisoned").into_response();
        };
        let ks = guard.risk.is_kill_switch_tripped();
        match guard.approvals.claim(&id, &req.payload_sha256, ks, now_ms) {
            Ok((rec, expired_ids)) => {
                for eid in expired_ids {
                    guard.record_approval_wal_marker("expired", &eid, "ttl elapsed");
                }
                guard.record_approval_wal_marker("claimed", &rec.id, "single-use lock acquired");
                Ok(rec)
            }
            Err(e) => Err(e),
        }
    };
    match res {
        Ok(rec) => {
            let _ = state.events_tx.send(
                json!({ "type": "ApprovalUpdate", "id": rec.id, "status": rec.status.as_str() })
                    .to_string(),
            );
            Json(json!({
                "ok": true,
                "id": rec.id,
                "status": rec.status.as_str(),
                "consumed": rec.consumed
            }))
            .into_response()
        }
        Err(e) => approval_error_response(e),
    }
}

#[derive(Debug, Deserialize)]
struct CompleteApprovalRequest {
    success: bool,
    exit_code: i32,
}

async fn api_approval_complete(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<CompleteApprovalRequest>,
) -> Response {
    let res = {
        let Ok(mut guard) = state.engine.lock() else {
            return (StatusCode::INTERNAL_SERVER_ERROR, "state lock poisoned").into_response();
        };
        match guard.approvals.complete(&id, req.success, req.exit_code) {
            Ok(rec) => {
                let tr = if req.success { "executed" } else { "failed" };
                guard.record_approval_wal_marker(tr, &rec.id, &format!("exit={}", req.exit_code));
                Ok(rec)
            }
            Err(e) => Err(e),
        }
    };
    match res {
        Ok(rec) => {
            let _ = state.events_tx.send(
                json!({ "type": "ApprovalUpdate", "id": rec.id, "status": rec.status.as_str() })
                    .to_string(),
            );
            Json(json!({
                "ok": true,
                "id": rec.id,
                "status": rec.status.as_str(),
                "exit_code": rec.exit_code
            }))
            .into_response()
        }
        Err(e) => approval_error_response(e),
    }
}

async fn ws_stream(State(state): State<AppState>, ws: WebSocketUpgrade) -> Response {
    let rx = state.events_tx.subscribe();
    ws.on_upgrade(move |socket| handle_ws(socket, rx))
}

async fn handle_ws(mut socket: WebSocket, mut rx: tokio::sync::broadcast::Receiver<String>) {
    loop {
        match rx.recv().await {
            Ok(msg) => {
                if socket.send(Message::Text(msg)).await.is_err() {
                    break;
                }
            }
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
        }
    }
}
