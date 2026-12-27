//! 5-level L2 order matching engine with volume-weighted fill pricing and slippage tracking.

use crate::fees::{calculate_fees, notional_raw_to_paise, round_half_up_div, BookError, FeeBreakdown, Segment};
use std::collections::BTreeMap;
use th_core::{InstrumentToken, L2Tick, OrderIntent, OrderType, Price, Qty, Side};

/// Result of matching an [`OrderIntent`] against the latest 5-level [`L2Tick`] snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MatchResult {
    /// Total quantity executed across depth levels `0..5`.
    pub filled_qty: Qty,
    /// Unfilled remainder quantity (`intent.qty - filled_qty`).
    pub remaining_qty: Qty,
    /// Volume-weighted average fill price (`None` when `filled_qty == 0`).
    pub avg_fill_price: Option<Price>,
    /// Best top-of-book quote on the opposite side before walking depth.
    pub best_quote: Price,
    /// Signed adverse slippage in raw sub-paisa price units vs. `best_quote` (`>= 0` on buys/sells walking depth).
    pub slippage_raw: i64,
    /// Number of depth levels touched (`0..=5`).
    pub levels_consumed: u8,
    /// Statutory and brokerage fees computed on the filled turnover.
    pub fees: FeeBreakdown,
}

impl MatchResult {
    /// Returns `true` if `filled_qty > 0` and `remaining_qty > 0`.
    #[must_use]
    pub const fn is_partial(&self) -> bool {
        self.filled_qty.raw() > 0 && self.remaining_qty.raw() > 0
    }
}

/// Deterministic 5-level L2 order book matcher keyed by [`InstrumentToken`].
#[derive(Debug, Default, Clone)]
pub struct L2Matcher {
    books: BTreeMap<InstrumentToken, L2Tick>,
}

impl L2Matcher {
    /// Creates an empty matcher.
    #[must_use]
    pub fn new() -> Self {
        Self {
            books: BTreeMap::new(),
        }
    }

    /// Updates the resting 5-level L2 depth snapshot for `tick.instrument_token`.
    pub fn update_tick(&mut self, tick: L2Tick) {
        self.books.insert(tick.instrument_token, tick);
    }

    /// Returns the latest stored tick for `token`, if any.
    #[must_use]
    pub fn latest_tick(&self, token: InstrumentToken) -> Option<&L2Tick> {
        self.books.get(&token)
    }

    /// Returns an iterator over all tracked `(token, latest_tick)` pairs in deterministic order.
    pub fn iter_books(&self) -> impl Iterator<Item = (&InstrumentToken, &L2Tick)> {
        self.books.iter()
    }

    /// Matches `intent` against the opposite side of the resting 5-level L2 book for `token`.
    pub fn match_order(
        &self,
        token: InstrumentToken,
        intent: &OrderIntent,
        segment: Segment,
    ) -> Result<MatchResult, BookError> {
        if !intent.qty.is_positive() {
            return Err(BookError::InvalidOrder("order quantity must be positive"));
        }

        let tick = self
            .books
            .get(&token)
            .ok_or(BookError::NoLiquidity(token.0))?;

        let levels = match intent.side {
            Side::Buy => &tick.asks,
            Side::Sell => &tick.bids,
        };

        let top = levels[0];
        if top.price.raw() <= 0 || !top.quantity.is_positive() {
            // Market orders require live opposite-side depth; resting order types
            // (`LIMIT`, `SL`, `SL-M`) return a zero-fill result so the OMS can park them
            // cleanly during post-close / empty-depth sessions.
            if matches!(intent.order_type, OrderType::Market) {
                return Err(BookError::NoLiquidity(token.0));
            }
            match intent.order_type {
                OrderType::Limit => {
                    let _ = intent
                        .limit_price
                        .ok_or(BookError::InvalidOrder("limit order missing limit_price"))?;
                }
                OrderType::Sl => {
                    let _ = intent
                        .trigger_price
                        .ok_or(BookError::InvalidOrder("SL order missing trigger_price"))?;
                    let _ = intent
                        .limit_price
                        .ok_or(BookError::InvalidOrder("SL order missing limit_price"))?;
                }
                OrderType::Slm => {
                    let _ = intent
                        .trigger_price
                        .ok_or(BookError::InvalidOrder("SL-M order missing trigger_price"))?;
                }
                OrderType::Market => unreachable!(),
            }
            return Ok(MatchResult {
                filled_qty: Qty::ZERO,
                remaining_qty: intent.qty,
                avg_fill_price: None,
                best_quote: Price::ZERO,
                slippage_raw: 0,
                levels_consumed: 0,
                fees: FeeBreakdown::ZERO,
            });
        }

        let effective_limit: Option<Price> = match intent.order_type {
            OrderType::Market => None,
            OrderType::Limit => Some(
                intent
                    .limit_price
                    .ok_or(BookError::InvalidOrder("limit order missing limit_price"))?,
            ),
            OrderType::Sl => {
                let trigger = intent
                    .trigger_price
                    .ok_or(BookError::InvalidOrder("SL order missing trigger_price"))?;
                let limit = intent
                    .limit_price
                    .ok_or(BookError::InvalidOrder("SL order missing limit_price"))?;
                let triggered = match intent.side {
                    Side::Buy => tick.last_price >= trigger,
                    Side::Sell => tick.last_price <= trigger,
                };
                if !triggered {
                    return Ok(MatchResult {
                        filled_qty: Qty::ZERO,
                        remaining_qty: intent.qty,
                        avg_fill_price: None,
                        best_quote: top.price,
                        slippage_raw: 0,
                        levels_consumed: 0,
                        fees: FeeBreakdown::ZERO,
                    });
                }
                Some(limit)
            }
            OrderType::Slm => {
                let trigger = intent
                    .trigger_price
                    .ok_or(BookError::InvalidOrder("SL-M order missing trigger_price"))?;
                let triggered = match intent.side {
                    Side::Buy => tick.last_price >= trigger,
                    Side::Sell => tick.last_price <= trigger,
                };
                if !triggered {
                    return Ok(MatchResult {
                        filled_qty: Qty::ZERO,
                        remaining_qty: intent.qty,
                        avg_fill_price: None,
                        best_quote: top.price,
                        slippage_raw: 0,
                        levels_consumed: 0,
                        fees: FeeBreakdown::ZERO,
                    });
                }
                None
            }
        };

        let mut remaining = intent.qty.raw();
        let mut filled: i64 = 0;
        let mut notional_raw: i128 = 0;
        let mut levels_consumed: u8 = 0;

        for lvl in levels {
            if remaining == 0 {
                break;
            }
            if lvl.price.raw() <= 0 || !lvl.quantity.is_positive() {
                break;
            }
            if let Some(lp) = effective_limit {
                let crosses = match intent.side {
                    Side::Buy => lvl.price <= lp,
                    Side::Sell => lvl.price >= lp,
                };
                if !crosses {
                    break;
                }
            }

            let take = remaining.min(lvl.quantity.raw());
            let slice_notional = lvl
                .price
                .checked_mul_qty(Qty::from_raw(take))
                .map_err(|_| BookError::Overflow("slice notional"))?;
            notional_raw = notional_raw
                .checked_add(slice_notional)
                .ok_or(BookError::Overflow("total notional"))?;
            filled = filled
                .checked_add(take)
                .ok_or(BookError::Overflow("filled qty"))?;
            remaining -= take;
            levels_consumed = levels_consumed.saturating_add(1);
        }

        if filled == 0 {
            return Ok(MatchResult {
                filled_qty: Qty::ZERO,
                remaining_qty: intent.qty,
                avg_fill_price: None,
                best_quote: top.price,
                slippage_raw: 0,
                levels_consumed: 0,
                fees: FeeBreakdown::ZERO,
            });
        }

        let avg_raw_i128 = round_half_up_div(notional_raw, i128::from(filled))?;
        let avg_raw =
            i64::try_from(avg_raw_i128).map_err(|_| BookError::Overflow("avg fill price"))?;
        let avg_fill_price = Price::from_raw(avg_raw);

        let slippage_raw = match intent.side {
            Side::Buy => avg_raw
                .checked_sub(top.price.raw())
                .ok_or(BookError::Overflow("buy slippage"))?,
            Side::Sell => top
                .price
                .raw()
                .checked_sub(avg_raw)
                .ok_or(BookError::Overflow("sell slippage"))?,
        };

        let turnover_paise = notional_raw_to_paise(notional_raw)?;
        let fees = calculate_fees(segment, intent.side, turnover_paise)?;

        Ok(MatchResult {
            filled_qty: Qty::from_raw(filled),
            remaining_qty: Qty::from_raw(remaining),
            avg_fill_price: Some(avg_fill_price),
            best_quote: top.price,
            slippage_raw,
            levels_consumed,
            fees,
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use th_core::{DepthLevel, Exchange, Product};

    fn sample_tick() -> L2Tick {
        let lvl = |p: &str, q: i64| DepthLevel {
            price: Price::from_decimal_str(p).unwrap(),
            quantity: Qty::from_raw(q),
            orders: 2,
        };
        L2Tick {
            instrument_token: InstrumentToken(101),
            ts_ns: 1_000,
            last_price: Price::from_decimal_str("100.00").unwrap(),
            last_qty: Qty::from_raw(10),
            volume: 10_000,
            oi: 0,
            bids: [
                lvl("99.90", 10),
                lvl("99.80", 20),
                lvl("99.70", 30),
                lvl("99.60", 40),
                lvl("99.50", 50),
            ],
            asks: [
                lvl("100.10", 10),
                lvl("100.20", 20),
                lvl("100.30", 30),
                lvl("100.40", 40),
                lvl("100.50", 50),
            ],
        }
    }

    fn intent(side: Side, order_type: OrderType, qty: i64, limit: Option<&str>) -> OrderIntent {
        OrderIntent {
            client_order_id: "c1".to_owned(),
            exchange: Exchange::Nse,
            symbol: "TEST".to_owned(),
            side,
            order_type,
            product: Product::Mis,
            qty: Qty::from_raw(qty),
            limit_price: limit.map(|s| Price::from_decimal_str(s).unwrap()),
            trigger_price: None,
        }
    }

    #[test]
    fn market_buy_walks_multiple_levels_and_computes_exact_slippage() {
        let mut m = L2Matcher::new();
        m.update_tick(sample_tick());

        // Buy 60: 10@100.10 + 20@100.20 + 30@100.30 -> notional = 6014.00, vwap = 100.2333
        let res = m
            .match_order(
                InstrumentToken(101),
                &intent(Side::Buy, OrderType::Market, 60, None),
                Segment::EquityIntraday,
            )
            .unwrap();
        assert_eq!(res.filled_qty.raw(), 60);
        assert_eq!(res.remaining_qty.raw(), 0);
        assert_eq!(res.levels_consumed, 3);
        assert_eq!(res.avg_fill_price.unwrap(), Price::from_raw(1_002_333));
        assert_eq!(res.slippage_raw, 1_333); // 0.1333 above 100.1000
        assert!(!res.is_partial());
    }

    #[test]
    fn limit_order_partial_fill_and_empty_book_error() {
        let mut m = L2Matcher::new();
        assert!(matches!(
            m.match_order(
                InstrumentToken(101),
                &intent(Side::Buy, OrderType::Market, 10, None),
                Segment::EquityDelivery
            ),
            Err(BookError::NoLiquidity(101))
        ));

        m.update_tick(sample_tick());
        // Limit buy @ 100.20 for qty 50 -> only 30 available (10@100.10 + 20@100.20).
        let res = m
            .match_order(
                InstrumentToken(101),
                &intent(Side::Buy, OrderType::Limit, 50, Some("100.20")),
                Segment::EquityDelivery,
            )
            .unwrap();
        assert!(res.is_partial());
        assert_eq!(res.filled_qty.raw(), 30);
        assert_eq!(res.remaining_qty.raw(), 20);
        assert_eq!(res.levels_consumed, 2);
        assert_eq!(res.avg_fill_price.unwrap(), Price::from_raw(1_001_667));
    }

    #[test]
    fn market_order_exhausting_all_5_levels_returns_partial() {
        let mut m = L2Matcher::new();
        m.update_tick(sample_tick());
        // Total bid depth = 10+20+30+40+50 = 150. Sell 200.
        let res = m
            .match_order(
                InstrumentToken(101),
                &intent(Side::Sell, OrderType::Market, 200, None),
                Segment::FnoFutures,
            )
            .unwrap();
        assert!(res.is_partial());
        assert_eq!(res.filled_qty.raw(), 150);
        assert_eq!(res.remaining_qty.raw(), 50);
        assert_eq!(res.levels_consumed, 5);
        assert!(res.slippage_raw > 0);
    }

    #[test]
    fn empty_depth_book_rejects_market_but_allows_resting_limit_and_sl() {
        let mut m = L2Matcher::new();
        let empty_depth_tick = L2Tick {
            instrument_token: InstrumentToken(408_065),
            ts_ns: 1_000,
            last_price: Price::from_decimal_str("1083.50").unwrap(),
            last_qty: Qty::ZERO,
            volume: 1_000_000,
            oi: 0,
            bids: [DepthLevel::default(); 5],
            asks: [DepthLevel::default(); 5],
        };
        m.update_tick(empty_depth_tick);

        // Market order still fails with NoLiquidity on an empty book.
        assert!(matches!(
            m.match_order(
                InstrumentToken(408_065),
                &intent(Side::Buy, OrderType::Market, 10, None),
                Segment::EquityIntraday
            ),
            Err(BookError::NoLiquidity(408_065))
        ));

        // Limit order returns zero-fill so the OMS parks it as a resting order.
        let lim = m
            .match_order(
                InstrumentToken(408_065),
                &intent(Side::Buy, OrderType::Limit, 10, Some("1080.00")),
                Segment::EquityIntraday,
            )
            .unwrap();
        assert_eq!(lim.filled_qty.raw(), 0);
        assert_eq!(lim.remaining_qty.raw(), 10);
        assert_eq!(lim.avg_fill_price, None);
        assert_eq!(lim.fees, FeeBreakdown::ZERO);
    }
}
