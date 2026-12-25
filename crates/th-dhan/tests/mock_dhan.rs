//! Offline localhost mock DhanHQ v2 integration tests.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use axum::http::HeaderMap;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use th_core::{BrokerAdapter, Exchange, ExecutionMode, OrderIntent, OrderType, Price, Product, Qty, Side};
use th_dhan::{DhanAdapter, DhanError};

#[tokio::test]
async fn dhan_readers_aliases_and_mutation_lock() {
    let post_hits = Arc::new(AtomicUsize::new(0));
    let post_hits_c = Arc::clone(&post_hits);

    let app = Router::new()
        .route(
            "/fundlimit",
            get(|headers: HeaderMap| async move {
                assert_eq!(headers.get("access-token").unwrap(), "tok-secret");
                Json(json!({
                    "dhanClientId": "1100001234",
                    "sodLimit": 500000.0,
                    "availabelBalance": 425120.50,
                    "utilizedAmount": 74879.50,
                    "receiveableAmount": 1200.25,
                    "withdrawableBalance": 400000.00
                }))
            }),
        )
        .route(
            "/trades",
            get(|| async {
                Json(json!([
                    {
                        "orderId": "DH-1",
                        "exchangeTradeId": "TR-1",
                        "tradedPrice": 1520.45,
                        "tradedQuantity": 10
                    }
                ]))
            }),
        )
        .route("/holdings", get(|| async { Json(json!([])) }))
        .route("/positions", get(|| async { Json(json!([])) }))
        .route(
            "/orders",
            post(move || {
                let hits = Arc::clone(&post_hits_c);
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    Json(json!({ "orderId": "SHOULD-NOT-HAPPEN" }))
                }
            }),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let base_url = format!("http://{addr}");
    // reqwest::blocking must run outside the tokio runtime thread.
    let res = tokio::task::spawn_blocking(move || {
        for mode in [ExecutionMode::ReadOnly, ExecutionMode::PaperOnly] {
            let adapter =
                DhanAdapter::new(&base_url, "tok-secret", Some("1100001234".to_owned()), mode)
                    .unwrap();
            let dbg = format!("{adapter:?}");
            assert!(!dbg.contains("tok-secret"), "access token leaked in Debug!");

            let health = adapter.health().unwrap();
            assert!(health.ok && health.session_active);

            let fl = adapter.fund_limit().unwrap();
            assert_eq!(fl.dhan_client_id, "1100001234");
            assert_eq!(
                fl.available_balance,
                Price::from_decimal_str("425120.50").unwrap()
            );
            assert_eq!(
                fl.receivable_amount,
                Price::from_decimal_str("1200.25").unwrap()
            );

            let trades = adapter.list_today_trades().unwrap();
            assert_eq!(trades.len(), 1);
            assert_eq!(trades[0].fill_qty.raw(), 10);
            assert!(adapter.holdings().is_ok());
            assert!(adapter.positions().is_ok());

            // Mutation hard-blocked BEFORE any HTTP call.
            let mut_res = adapter.send_mutation("POST", "/orders", &json!({}));
            assert!(matches!(mut_res, Err(DhanError::BlockedByMode { .. })));

            let dry = adapter
                .dry_run_order(&OrderIntent {
                    client_order_id: "d1".to_owned(),
                    exchange: Exchange::Nse,
                    symbol: "INFY".to_owned(),
                    side: Side::Buy,
                    order_type: OrderType::Limit,
                    product: Product::Cnc,
                    qty: Qty::from_raw(1),
                    limit_price: Some(Price::from_decimal_str("1500.00").unwrap()),
                    trigger_price: None,
                })
                .unwrap();
            assert!(dry.contains("\"dry_run\":true"));
        }
    })
    .await;

    srv.abort();
    res.unwrap();
    assert_eq!(post_hits.load(Ordering::SeqCst), 0);
}
