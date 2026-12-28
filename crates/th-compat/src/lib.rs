//! Wire-exact OpenAlgo v1 Axum sub-router mounted at `/api/v1`.
//!
//! Every mutating endpoint (`placeorder`, `modifyorder`, `cancelorder`, `cancelallorder`,
//! `closeposition`) routes strictly through [`th_server::EngineState`] (`RiskKernel` ->
//! `L2Matcher` -> `PaperLedger` -> `WalWriter`) and NEVER invokes live `kite --confirm`.

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use th_core::{OrderType, Price, Product, Qty, Side};
use th_kite::{parse_product, parse_side, validate_param};
use th_server::{constant_time_eq, AppState, ExtendedOrderMeta, PaperOrderParams};

/// Shared configuration for the OpenAlgo v1 compatibility shim.
#[derive(Clone)]
pub struct CompatState {
    /// Core Tapehelm server state.
    pub app: AppState,
    /// Expected `apikey` checked in constant time on every `/api/v1/*` request body.
    pub apikey: String,
    /// Monotonic counter for generated `oa_<strategy>_<seq>` idempotency keys.
    pub order_seq: Arc<AtomicU64>,
}

/// Builds the OpenAlgo v1 Axum sub-router (mount at `/api/v1`).
pub fn build_openalgo_router(app: AppState, apikey: String) -> Router {
    let state = CompatState {
        app,
        apikey,
        order_seq: Arc::new(AtomicU64::new(0)),
    };
    Router::new()
        .route("/ping", post(handle_ping))
        .route("/analyzer", post(handle_analyzer))
        .route("/placeorder", post(handle_placeorder))
        .route("/modifyorder", post(handle_modifyorder))
        .route("/cancelorder", post(handle_cancelorder))
        .route("/cancelallorder", post(handle_cancelallorder))
        .route("/closeposition", post(handle_closeposition))
        .route("/orderbook", post(handle_orderbook))
        .route("/tradebook", post(handle_tradebook))
        .route("/positionbook", post(handle_positionbook))
        .route("/funds", post(handle_funds))
        .route("/quotes", post(handle_quotes))
        .route("/depth", post(handle_depth))
        .with_state(state)
}

fn verify_apikey(body: &Value, expected: &str) -> Result<(), Response> {
    let supplied = body.get("apikey").and_then(Value::as_str).unwrap_or("");
    if !constant_time_eq(supplied.as_bytes(), expected.as_bytes()) {
        return Err((
            StatusCode::FORBIDDEN,
            Json(json!({
                "status": "error",
                "message": "Invalid API key"
            })),
        )
            .into_response());
    }
    Ok(())
}

/// Parses a JSON string or number into a strictly positive [`Qty`] without floats.
pub fn parse_flex_qty(value: &Value) -> Result<Qty, String> {
    let raw = match value {
        Value::String(s) => s.trim().to_owned(),
        Value::Number(n) => n.to_string(),
        other => return Err(format!("invalid quantity value: {other}")),
    };
    let parsed = raw
        .parse::<i64>()
        .map_err(|_| format!("quantity must be an integer, got '{raw}'"))?;
    Qty::new_positive(parsed).map_err(|e| e.to_string())
}

/// Parses a JSON string or number into an exact fixed-point [`Price`] without floats.
pub fn parse_flex_price(value: &Value) -> Result<Price, String> {
    let raw = match value {
        Value::String(s) => s.trim().to_owned(),
        Value::Number(n) => n.to_string(),
        other => return Err(format!("invalid price value: {other}")),
    };
    Price::from_decimal_str(&raw).map_err(|e| e.to_string())
}

async fn handle_ping(State(state): State<CompatState>, Json(body): Json<Value>) -> Response {
    if let Err(r) = verify_apikey(&body, &state.apikey) {
        return r;
    }
    Json(json!({
        "status": "success",
        "data": {
            "broker": "tapehelm-paper",
            "message": "pong"
        }
    }))
    .into_response()
}

async fn handle_analyzer(State(state): State<CompatState>, Json(body): Json<Value>) -> Response {
    if let Err(r) = verify_apikey(&body, &state.apikey) {
        return r;
    }
    let total_logs = state
        .app
        .engine
        .lock()
        .map(|g| g.wal.next_seq_id().saturating_sub(1))
        .unwrap_or(0);
    Json(json!({
        "status": "success",
        "data": {
            "analyze_mode": true,
            "total_logs": total_logs
        }
    }))
    .into_response()
}

async fn handle_placeorder(State(state): State<CompatState>, Json(body): Json<Value>) -> Response {
    if let Err(r) = verify_apikey(&body, &state.apikey) {
        return r;
    }

    let strategy = body
        .get("strategy")
        .and_then(Value::as_str)
        .unwrap_or("default");
    let Some(symbol) = body.get("symbol").and_then(Value::as_str) else {
        return err_json("missing symbol");
    };
    let exchange = body
        .get("exchange")
        .and_then(Value::as_str)
        .unwrap_or("NSE");
    if validate_param("symbol", symbol).is_err() || validate_param("exchange", exchange).is_err() {
        return err_json("invalid symbol or exchange");
    }

    let Some(action) = body.get("action").and_then(Value::as_str) else {
        return err_json("missing action");
    };
    let Ok(side) = parse_side(action) else {
        return err_json("invalid action (expected BUY or SELL)");
    };

    let product_raw = body.get("product").and_then(Value::as_str).unwrap_or("MIS");
    let Ok(product) = parse_product(product_raw) else {
        return err_json("invalid product");
    };

    let pricetype = body
        .get("pricetype")
        .and_then(Value::as_str)
        .unwrap_or("MARKET")
        .to_ascii_uppercase();
    let (order_type, label) = match pricetype.as_str() {
        "MARKET" => (OrderType::Market, "MARKET"),
        "LIMIT" => (OrderType::Limit, "LIMIT"),
        "SL" => (OrderType::Sl, "SL"),
        "SL-M" | "SLM" => (OrderType::Slm, "SL-M"),
        _ => return err_json("invalid pricetype"),
    };

    let qty = match body.get("quantity").map(parse_flex_qty) {
        Some(Ok(q)) => q,
        Some(Err(e)) => return err_json(&e),
        None => return err_json("missing quantity"),
    };

    let limit_price = match body.get("price") {
        Some(Value::Null) | None => None,
        Some(v) => match parse_flex_price(v) {
            Ok(p) if p.raw() > 0 => Some(p),
            Ok(_) => None,
            Err(e) => return err_json(&e),
        },
    };
    let trigger_price = match body.get("trigger_price") {
        Some(Value::Null) | None => None,
        Some(v) => match parse_flex_price(v) {
            Ok(p) if p.raw() > 0 => Some(p),
            Ok(_) => None,
            Err(e) => return err_json(&e),
        },
    };

    let cid = body
        .get("client_order_id")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            let seq = state.order_seq.fetch_add(1, Ordering::Relaxed) + 1;
            format!("oa_{strategy}_{seq}")
        });

    let res = {
        let Ok(mut guard) = state.app.engine.lock() else {
            return err_json("engine lock poisoned");
        };
        guard.submit_extended_paper_order(
            PaperOrderParams {
                symbol: symbol.to_owned(),
                exchange: exchange.to_owned(),
                side,
                order_type,
                product,
                qty,
                limit_price,
                client_order_id: Some(cid.clone()),
            },
            ExtendedOrderMeta {
                order_type_label: Some(label.to_owned()),
                trigger_price,
                trailing_offset: None,
                note: body.get("note").and_then(Value::as_str).map(str::to_owned),
                source: Some("OPENALGO".to_owned()),
                live_confirm_blocked: false,
            },
        )
    };

    match res {
        Ok(val) => {
            let _ = state
                .app
                .events_tx
                .send(json!({ "type": "PaperUpdate", "data": val }).to_string());
            let st = val["status"].as_str().unwrap_or("");
            if st == "blocked" {
                let rule = val["rule"].as_str().unwrap_or("RISK");
                let reason = val["reason"].as_str().unwrap_or("blocked");
                return Json(json!({
                    "status": "error",
                    "message": format!("BLOCKED [{rule}]: {reason}")
                }))
                .into_response();
            }
            let order_status = match st {
                "open" if matches!(label, "SL" | "SL-M") => "trigger pending",
                "open" | "partial" => "open",
                _ => "complete",
            };
            Json(json!({
                "status": "success",
                "orderid": cid,
                "mode": "analyze",
                "order_status": order_status
            }))
            .into_response()
        }
        Err(msg) => err_json(&msg),
    }
}

async fn handle_modifyorder(State(state): State<CompatState>, Json(body): Json<Value>) -> Response {
    if let Err(r) = verify_apikey(&body, &state.apikey) {
        return r;
    }
    let Some(orderid) = body
        .get("orderid")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    else {
        return err_json("missing orderid");
    };
    if let Some(sym) = body.get("symbol").and_then(Value::as_str) {
        if validate_param("symbol", sym).is_err() {
            return err_json("invalid symbol");
        }
    }
    if let Some(exch) = body.get("exchange").and_then(Value::as_str) {
        if validate_param("exchange", exch).is_err() {
            return err_json("invalid exchange");
        }
    }
    let new_qty = match body.get("quantity") {
        Some(Value::Null) | None => None,
        Some(v) => match parse_flex_qty(v) {
            Ok(q) => Some(q),
            Err(e) => return err_json(&e),
        },
    };
    let new_limit = match body.get("price") {
        Some(Value::Null) | None => None,
        Some(v) => match parse_flex_price(v) {
            Ok(p) if p.raw() > 0 => Some(p),
            Ok(_) => None,
            Err(e) => return err_json(&e),
        },
    };
    let new_trigger = match body.get("trigger_price") {
        Some(Value::Null) | None => None,
        Some(v) => match parse_flex_price(v) {
            Ok(p) if p.raw() > 0 => Some(p),
            Ok(_) => None,
            Err(e) => return err_json(&e),
        },
    };
    let new_type = body
        .get("pricetype")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned);

    let res = {
        let Ok(mut guard) = state.app.engine.lock() else {
            return err_json("engine lock poisoned");
        };
        guard.modify_open_order(orderid, new_qty, new_limit, new_trigger, new_type)
    };
    match res {
        Ok(val) => {
            let _ = state
                .app
                .events_tx
                .send(json!({ "type": "PaperUpdate", "data": val }).to_string());
            if val["status"].as_str() == Some("blocked") {
                let rule = val["rule"].as_str().unwrap_or("RISK");
                let reason = val["reason"].as_str().unwrap_or("blocked");
                return Json(json!({
                    "status": "error",
                    "message": format!("BLOCKED [{rule}]: {reason}")
                }))
                .into_response();
            }
            Json(json!({
                "status": "success",
                "orderid": orderid,
                "order_status": val["order_status"],
                "mode": "analyze"
            }))
            .into_response()
        }
        Err(msg) if msg.contains("not found") => (
            StatusCode::NOT_FOUND,
            Json(json!({
                "status": "error",
                "message": "Order not found"
            })),
        )
            .into_response(),
        Err(msg) => err_json(&msg),
    }
}

async fn handle_cancelorder(State(state): State<CompatState>, Json(body): Json<Value>) -> Response {
    if let Err(r) = verify_apikey(&body, &state.apikey) {
        return r;
    }
    let Some(orderid) = body
        .get("orderid")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    else {
        return err_json("missing orderid");
    };
    let res = {
        let Ok(mut guard) = state.app.engine.lock() else {
            return err_json("engine lock poisoned");
        };
        guard.cancel_open_order(orderid)
    };
    match res {
        Ok(cancelled) => {
            let _ = state.app.events_tx.send(
                json!({ "type": "PaperUpdate", "cancelled": cancelled.client_order_id })
                    .to_string(),
            );
            Json(json!({
                "status": "success",
                "orderid": orderid,
                "order_status": "cancelled",
                "mode": "analyze"
            }))
            .into_response()
        }
        Err(_) => (
            StatusCode::NOT_FOUND,
            Json(json!({
                "status": "error",
                "message": "Order not found"
            })),
        )
            .into_response(),
    }
}

async fn handle_cancelallorder(
    State(state): State<CompatState>,
    Json(body): Json<Value>,
) -> Response {
    if let Err(r) = verify_apikey(&body, &state.apikey) {
        return r;
    }
    let filter_strategy = body
        .get("strategy")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(|s| format!("oa_{s}_"));
    let filter_symbol = body
        .get("symbol")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned);

    let (canceled_orders, failed): (Vec<String>, Vec<Value>) = {
        let Ok(mut guard) = state.app.engine.lock() else {
            return err_json("engine lock poisoned");
        };
        let ids: Vec<String> = guard
            .open_orders
            .iter()
            .filter(|o| {
                let strat_ok = match filter_strategy.as_deref() {
                    Some(p) => o.client_order_id.starts_with(p),
                    None => true,
                };
                let sym_ok = match filter_symbol.as_deref() {
                    Some(s) => o.symbol == s,
                    None => true,
                };
                strat_ok && sym_ok
            })
            .map(|o| o.client_order_id.clone())
            .collect();
        let mut ok_ids = Vec::with_capacity(ids.len());
        let mut errs = Vec::new();
        for id in ids {
            match guard.cancel_open_order(&id) {
                Ok(c) => ok_ids.push(c.client_order_id),
                Err(e) => errs.push(json!({ "orderid": id, "error": e })),
            }
        }
        (ok_ids, errs)
    };

    let _ = state.app.events_tx.send(
        json!({ "type": "PaperUpdate", "canceled_count": canceled_orders.len() }).to_string(),
    );

    Json(json!({
        "status": "success",
        "canceled_count": canceled_orders.len(),
        "canceled_orders": canceled_orders,
        "failed_cancellations": failed,
        "mode": "analyze"
    }))
    .into_response()
}

async fn handle_closeposition(
    State(state): State<CompatState>,
    Json(body): Json<Value>,
) -> Response {
    if let Err(r) = verify_apikey(&body, &state.apikey) {
        return r;
    }
    let filter_symbol = body
        .get("symbol")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned);

    let targets: Vec<(String, i64)> = {
        let Ok(guard) = state.app.engine.lock() else {
            return err_json("engine lock poisoned");
        };
        guard
            .ledger
            .positions()
            .filter_map(|(tok, pos)| {
                let sym = guard.token_symbols.get(tok)?;
                if filter_symbol.as_deref().is_some_and(|f| f != sym) {
                    return None;
                }
                if pos.qty == 0 {
                    None
                } else {
                    Some((sym.clone(), pos.qty))
                }
            })
            .collect()
    };

    let mut closed = Vec::new();
    for (sym, pos_qty) in targets {
        let side = if pos_qty > 0 { Side::Sell } else { Side::Buy };
        let abs_qty = pos_qty.abs();
        let Ok(qty) = Qty::new_positive(abs_qty) else {
            continue;
        };
        let seq = state.order_seq.fetch_add(1, Ordering::Relaxed) + 1;
        let exchange = if sym.ends_with("CE") || sym.ends_with("PE") || sym.contains("FUT") {
            "NFO"
        } else {
            "NSE"
        };
        let res = {
            let Ok(mut guard) = state.app.engine.lock() else {
                return err_json("engine lock poisoned");
            };
            guard.submit_extended_paper_order(
                PaperOrderParams {
                    symbol: sym.clone(),
                    exchange: exchange.to_owned(),
                    side,
                    order_type: OrderType::Market,
                    product: Product::Nrml,
                    qty,
                    limit_price: None,
                    client_order_id: Some(format!("oa_close_{seq}")),
                },
                ExtendedOrderMeta {
                    source: Some("OPENALGO".to_owned()),
                    ..Default::default()
                },
            )
        };
        if let Ok(val) = res {
            closed.push(json!({ "symbol": sym, "result": val }));
        }
    }

    let _ = state
        .app
        .events_tx
        .send(json!({ "type": "PaperUpdate", "closed": closed.len() }).to_string());

    Json(json!({
        "status": "success",
        "message": format!("Closed {} position(s)", closed.len()),
        "data": closed,
        "mode": "analyze"
    }))
    .into_response()
}

async fn handle_orderbook(State(state): State<CompatState>, Json(body): Json<Value>) -> Response {
    if let Err(r) = verify_apikey(&body, &state.apikey) {
        return r;
    }
    let Ok(guard) = state.app.engine.lock() else {
        return err_json("engine lock poisoned");
    };
    let mut orders: Vec<Value> = Vec::with_capacity(
        guard.open_orders.len() + guard.recent_fills.len() + guard.cancelled_orders.len(),
    );
    for o in &guard.open_orders {
        let status = if matches!(o.order_type.as_str(), "SL" | "SL-M" | "TRAILING_SL") {
            "trigger pending"
        } else {
            "open"
        };
        orders.push(json!({
            "orderid": o.client_order_id,
            "symbol": o.symbol,
            "exchange": o.exchange,
            "action": o.side,
            "pricetype": o.order_type,
            "product": o.product,
            "quantity": o.qty,
            "remaining_quantity": o.remaining_qty,
            "price": o.limit_price_e4.map(|p| Price::from_raw(p).to_string()),
            "trigger_price": o.trigger_price_e4.map(|p| Price::from_raw(p).to_string()),
            "order_status": status
        }));
    }
    for f in &guard.recent_fills {
        orders.push(json!({
            "orderid": f.client_order_id,
            "symbol": f.symbol,
            "action": f.side,
            "quantity": f.filled_qty,
            "price": Price::from_raw(f.avg_fill_price_e4).to_string(),
            "order_status": "complete"
        }));
    }
    for c in &guard.cancelled_orders {
        orders.push(json!({
            "orderid": c.client_order_id,
            "symbol": c.symbol,
            "exchange": c.exchange,
            "action": c.side,
            "pricetype": c.order_type,
            "product": c.product,
            "quantity": c.qty,
            "price": c.limit_price_e4.map(|p| Price::from_raw(p).to_string()),
            "trigger_price": c.trigger_price_e4.map(|p| Price::from_raw(p).to_string()),
            "order_status": "cancelled"
        }));
    }
    Json(json!({
        "status": "success",
        "data": { "orders": orders }
    }))
    .into_response()
}

async fn handle_tradebook(State(state): State<CompatState>, Json(body): Json<Value>) -> Response {
    if let Err(r) = verify_apikey(&body, &state.apikey) {
        return r;
    }
    let Ok(guard) = state.app.engine.lock() else {
        return err_json("engine lock poisoned");
    };
    let trades: Vec<Value> = guard
        .recent_fills
        .iter()
        .map(|f| {
            json!({
                "orderid": f.client_order_id,
                "symbol": f.symbol,
                "action": f.side,
                "quantity": f.filled_qty,
                "average_price": Price::from_raw(f.avg_fill_price_e4).to_string(),
                "fees_paise": f.fees_paise
            })
        })
        .collect();
    Json(json!({
        "status": "success",
        "data": trades
    }))
    .into_response()
}

async fn handle_positionbook(
    State(state): State<CompatState>,
    Json(body): Json<Value>,
) -> Response {
    if let Err(r) = verify_apikey(&body, &state.apikey) {
        return r;
    }
    let Ok(guard) = state.app.engine.lock() else {
        return err_json("engine lock poisoned");
    };
    let positions: Vec<Value> = guard
        .ledger
        .positions()
        .map(|(tok, pos)| {
            let sym = guard.token_symbols.get(tok).cloned().unwrap_or_default();
            let prod = guard
                .position_products
                .get(tok)
                .copied()
                .map_or("NRML", Product::as_str);
            json!({
                "symbol": sym,
                "exchange": if sym.ends_with("CE") || sym.ends_with("PE") { "NFO" } else { "NSE" },
                "product": prod,
                "quantity": pos.qty,
                "average_price": pos.avg_entry_price.to_string(),
                "ltp": guard.marks.get(tok).copied().unwrap_or(pos.avg_entry_price).to_string()
            })
        })
        .collect();
    Json(json!({
        "status": "success",
        "data": positions
    }))
    .into_response()
}

async fn handle_funds(State(state): State<CompatState>, Json(body): Json<Value>) -> Response {
    if let Err(r) = verify_apikey(&body, &state.apikey) {
        return r;
    }
    let Ok(guard) = state.app.engine.lock() else {
        return err_json("engine lock poisoned");
    };
    let fmt_paise = |p: i64| -> String {
        let abs = i128::from(p).unsigned_abs();
        let sign = if p < 0 { "-" } else { "" };
        format!("{sign}{}.{:02}", abs / 100, abs % 100)
    };
    Json(json!({
        "status": "success",
        "data": {
            "availablecash": fmt_paise(guard.ledger.cash_paise()),
            "collateral": "0.00",
            "m2mrealized": fmt_paise(guard.ledger.realized_pnl_paise()),
            "m2munrealized": fmt_paise(guard.ledger.unrealized_mtm_paise(&guard.marks)),
            "utiliseddebits": fmt_paise(guard.ledger.fees_paid_paise())
        }
    }))
    .into_response()
}

async fn handle_quotes(State(state): State<CompatState>, Json(body): Json<Value>) -> Response {
    if let Err(r) = verify_apikey(&body, &state.apikey) {
        return r;
    }
    let Ok(guard) = state.app.engine.lock() else {
        return err_json("engine lock poisoned");
    };
    let sym = body.get("symbol").and_then(Value::as_str);
    let tick = sym
        .and_then(|s| guard.symbol_tokens.get(s).copied())
        .and_then(|tok| guard.matcher.latest_tick(tok))
        .or_else(|| guard.matcher.iter_books().next().map(|(_, t)| t));
    let Some(t) = tick else {
        return err_json("no quote available");
    };
    Json(json!({
        "status": "success",
        "data": {
            "ltp": t.last_price.to_string(),
            "bid": t.bids[0].price.to_string(),
            "ask": t.asks[0].price.to_string(),
            "volume": t.volume,
            "oi": t.oi
        }
    }))
    .into_response()
}

async fn handle_depth(State(state): State<CompatState>, Json(body): Json<Value>) -> Response {
    if let Err(r) = verify_apikey(&body, &state.apikey) {
        return r;
    }
    let Ok(guard) = state.app.engine.lock() else {
        return err_json("engine lock poisoned");
    };
    let sym = body.get("symbol").and_then(Value::as_str);
    let tick = sym
        .and_then(|s| guard.symbol_tokens.get(s).copied())
        .and_then(|tok| guard.matcher.latest_tick(tok))
        .or_else(|| guard.matcher.iter_books().next().map(|(_, t)| t));
    let Some(t) = tick else {
        return err_json("no depth available");
    };
    let bids: Vec<Value> = t
        .bids
        .iter()
        .map(|l| json!({ "price": l.price.to_string(), "quantity": l.quantity.raw() }))
        .collect();
    let asks: Vec<Value> = t
        .asks
        .iter()
        .map(|l| json!({ "price": l.price.to_string(), "quantity": l.quantity.raw() }))
        .collect();
    Json(json!({
        "status": "success",
        "data": {
            "ltp": t.last_price.to_string(),
            "bids": bids,
            "asks": asks,
            "volume": t.volume,
            "oi": t.oi
        }
    }))
    .into_response()
}

fn err_json(msg: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({
            "status": "error",
            "message": msg
        })),
    )
        .into_response()
}
