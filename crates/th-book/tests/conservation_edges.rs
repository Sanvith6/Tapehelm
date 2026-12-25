//! Conservation and matching edge-case tests across all 4 NSE segments.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use th_book::{calculate_fees, BookError, L2Matcher, PaperLedger, Segment};
use th_core::{DepthLevel, Exchange, InstrumentToken, L2Tick, OrderIntent, OrderType, Price, Product, Qty, Side};

#[test]
fn empty_book_returns_no_liquidity() {
    let mut matcher = L2Matcher::new();
    let tok = InstrumentToken(999);
    let empty_tick = L2Tick {
        instrument_token: tok,
        ts_ns: 1,
        last_price: Price::from_raw(1_000_000),
        last_qty: Qty::ZERO,
        volume: 0,
        oi: 0,
        bids: [DepthLevel::default(); 5],
        asks: [DepthLevel::default(); 5],
    };
    matcher.update_tick(empty_tick);
    let intent = OrderIntent {
        client_order_id: "e1".to_owned(),
        exchange: Exchange::Nse,
        symbol: "INFY".to_owned(),
        side: Side::Buy,
        order_type: OrderType::Market,
        product: Product::Mis,
        qty: Qty::from_raw(5),
        limit_price: None,
        trigger_price: None,
    };
    assert!(matches!(
        matcher.match_order(tok, &intent, Segment::EquityIntraday),
        Err(BookError::NoLiquidity(999))
    ));
}

#[test]
fn limit_order_non_crossing_returns_zero_fill_and_full_remainder() {
    let mut matcher = L2Matcher::new();
    let tok = InstrumentToken(1);
    matcher.update_tick(L2Tick {
        instrument_token: tok,
        ts_ns: 1,
        last_price: Price::from_decimal_str("100.00").unwrap(),
        last_qty: Qty::from_raw(5),
        volume: 100,
        oi: 0,
        bids: [DepthLevel { price: Price::from_decimal_str("99.50").unwrap(), quantity: Qty::from_raw(10), orders: 1 }; 5],
        asks: [DepthLevel { price: Price::from_decimal_str("100.50").unwrap(), quantity: Qty::from_raw(10), orders: 1 }; 5],
    });
    let intent = OrderIntent {
        client_order_id: "nc1".to_owned(),
        exchange: Exchange::Nse,
        symbol: "T".to_owned(),
        side: Side::Buy,
        order_type: OrderType::Limit,
        product: Product::Cnc,
        qty: Qty::from_raw(10),
        limit_price: Some(Price::from_decimal_str("100.00").unwrap()),
        trigger_price: None,
    };
    let res = matcher.match_order(tok, &intent, Segment::EquityDelivery).unwrap();
    assert_eq!(res.filled_qty.raw(), 0);
    assert_eq!(res.remaining_qty.raw(), 10);
    assert!(res.avg_fill_price.is_none());
    assert_eq!(res.fees.total_paise, 0);
}

#[test]
fn flip_across_zero_exact_zero_paisa_conservation_all_segments() {
    let tok = InstrumentToken(7);
    let segments = [
        Segment::EquityDelivery,
        Segment::EquityIntraday,
        Segment::FnoFutures,
        Segment::FnoOptions,
    ];
    for seg in segments {
        let mut ledger = PaperLedger::new(50_000_000);
        let mut marks = BTreeMap::new();
        let steps = [
            (Side::Buy, 17, "123.4567"),
            (Side::Buy, 11, "124.1111"),
            (Side::Sell, 40, "122.8888"), // flips long 28 -> short 12
            (Side::Buy, 12, "121.3333"),  // flattens exactly to 0
        ];
        for (side, qty, px_str) in steps {
            let px = Price::from_decimal_str(px_str).unwrap();
            let turnover = (px.checked_mul_qty(Qty::from_raw(qty)).unwrap() + 50) / 100;
            let fees = calculate_fees(seg, side, turnover).unwrap();
            ledger.apply_fill(tok, side, Qty::from_raw(qty), px, fees).unwrap();
            marks.insert(tok, px);
            let actual = ledger.equity_paise(&marks);
            let expected = ledger.starting_cash_paise()
                + ledger.realized_pnl_paise()
                + ledger.unrealized_mtm_paise(&marks)
                - ledger.fees_paid_paise();
            assert_eq!(actual, expected, "drift detected for {seg:?}");
        }
        assert_eq!(ledger.position(tok).qty, 0);
        assert_eq!(ledger.unrealized_mtm_paise(&marks), 0);
    }
}

#[test]
fn stt_exact_50_paisa_rounding_boundaries_options_and_delivery() {
    // Delivery buy: 0.1% STT -> ₹500 turnover (50_000 paise) -> 50 paise STT -> rounds UP to ₹1 (100p).
    let del_up = calculate_fees(Segment::EquityDelivery, Side::Buy, 50_000).unwrap();
    assert_eq!(del_up.stt_paise, 100);
    // ₹490 turnover (49_000 paise) -> 49 paise STT -> rounds DOWN to 0.
    let del_dn = calculate_fees(Segment::EquityDelivery, Side::Buy, 49_000).unwrap();
    assert_eq!(del_dn.stt_paise, 0);

    // Options sell: 0.15% STT -> ₹334 turnover (33_400 paise) -> 50.1p -> rounds UP to ₹1 (100p).
    let opt_up = calculate_fees(Segment::FnoOptions, Side::Sell, 33_400).unwrap();
    assert_eq!(opt_up.stt_paise, 100);
    // ₹326 turnover (32_600 paise) -> 48.9p -> rounds DOWN to 0.
    let opt_dn = calculate_fees(Segment::FnoOptions, Side::Sell, 32_600).unwrap();
    assert_eq!(opt_dn.stt_paise, 0);
}
