//! Integer-exact paper portfolio ledger with cash, position, fee, and MTM accounting.

use crate::fees::{notional_raw_to_paise, round_half_up_div, BookError, FeeBreakdown};
use std::collections::BTreeMap;
use th_core::{InstrumentToken, Price, Qty, Side};

/// Open position for a single instrument.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Position {
    /// Signed quantity (`> 0` long, `< 0` short, `0` flat).
    pub qty: i64,
    /// Weighted-average entry price (`Price::ZERO` when flat).
    pub avg_entry_price: Price,
}

/// Paper portfolio ledger tracking exact cash, positions, realized P&L, and fees in paise.
///
/// Tracks an exact signed integer `cost_basis_paise` per open position so the accounting
/// conservation identity holds to **exactly zero paise** on every tick and fill:
/// `equity_paise == starting_cash_paise + realized_pnl_paise + unrealized_mtm_paise - fees_paid_paise`.
#[derive(Debug, Clone)]
pub struct PaperLedger {
    starting_cash_paise: i64,
    cash_paise: i64,
    realized_pnl_paise: i64,
    fees_paid_paise: i64,
    positions: BTreeMap<InstrumentToken, Position>,
    cost_basis_paise: BTreeMap<InstrumentToken, i64>,
}

impl PaperLedger {
    /// Creates a new ledger funded with `starting_cash_paise`.
    #[must_use]
    pub fn new(starting_cash_paise: i64) -> Self {
        Self {
            starting_cash_paise,
            cash_paise: starting_cash_paise,
            realized_pnl_paise: 0,
            fees_paid_paise: 0,
            positions: BTreeMap::new(),
            cost_basis_paise: BTreeMap::new(),
        }
    }

    /// Returns initial funding cash in paise.
    #[must_use]
    pub const fn starting_cash_paise(&self) -> i64 {
        self.starting_cash_paise
    }

    /// Returns current available cash balance in paise.
    #[must_use]
    pub const fn cash_paise(&self) -> i64 {
        self.cash_paise
    }

    /// Returns cumulative gross realized P&L in paise (before fees).
    #[must_use]
    pub const fn realized_pnl_paise(&self) -> i64 {
        self.realized_pnl_paise
    }

    /// Returns cumulative statutory and brokerage fees paid in paise.
    #[must_use]
    pub const fn fees_paid_paise(&self) -> i64 {
        self.fees_paid_paise
    }

    /// Returns the open [`Position`] for `token` (default flat if absent).
    #[must_use]
    pub fn position(&self, token: InstrumentToken) -> Position {
        self.positions.get(&token).copied().unwrap_or_default()
    }

    /// Returns an iterator over all open (non-zero) positions in deterministic order.
    pub fn positions(&self) -> impl Iterator<Item = (&InstrumentToken, &Position)> {
        self.positions.iter()
    }

    /// Applies an executed fill to cash, fees, position, and realized P&L.
    ///
    /// Returns `Ok(Some(closed_pnl_paise))` when the fill reduced or closed an existing
    /// opposite-side position (net of fees allocated to the fill), or `Ok(None)` otherwise.
    pub fn apply_fill(
        &mut self,
        token: InstrumentToken,
        side: Side,
        qty: Qty,
        fill_price: Price,
        fees: FeeBreakdown,
    ) -> Result<Option<i64>, BookError> {
        if !qty.is_positive() {
            return Err(BookError::InvalidOrder("fill quantity must be positive"));
        }

        let signed_fill: i64 = match side {
            Side::Buy => qty.raw(),
            Side::Sell => -qty.raw(),
        };
        let notional_raw = fill_price
            .checked_mul_qty(qty)
            .map_err(|_| BookError::Overflow("fill notional"))?;
        let notional_paise_i128 = notional_raw_to_paise(notional_raw)?;
        let notional_paise =
            i64::try_from(notional_paise_i128).map_err(|_| BookError::Overflow("notional i64"))?;

        // Update cash: buys spend notional + fees; sells receive notional - fees.
        let cash_delta = match side {
            Side::Buy => -(notional_paise
                .checked_add(fees.total_paise)
                .ok_or(BookError::Overflow("buy cash delta"))?),
            Side::Sell => notional_paise
                .checked_sub(fees.total_paise)
                .ok_or(BookError::Overflow("sell cash delta"))?,
        };
        self.cash_paise = self
            .cash_paise
            .checked_add(cash_delta)
            .ok_or(BookError::Overflow("cash update"))?;
        self.fees_paid_paise = self
            .fees_paid_paise
            .checked_add(fees.total_paise)
            .ok_or(BookError::Overflow("fees update"))?;

        let prev = self.position(token);
        let prev_cost_paise = self.cost_basis_paise.get(&token).copied().unwrap_or(0);
        let new_qty = prev
            .qty
            .checked_add(signed_fill)
            .ok_or(BookError::Overflow("position qty"))?;
        // Signed trade cash before fees: Buy spends (-notional), Sell receives (+notional).
        let trade_cash_paise = match side {
            Side::Buy => -notional_paise,
            Side::Sell => notional_paise,
        };

        let mut realized_this_fill: Option<i64> = None;

        if prev.qty == 0 || (prev.qty > 0 && signed_fill > 0) || (prev.qty < 0 && signed_fill < 0)
        {
            // Opening or adding in same direction: update weighted average entry price
            // and exact integer cost basis (`cost_basis` increases by `-trade_cash`).
            let prev_abs = i128::from(prev.qty).abs();
            let add_abs = i128::from(qty.raw());
            let total_cost_raw = i128::from(prev.avg_entry_price.raw())
                .checked_mul(prev_abs)
                .and_then(|v| v.checked_add(notional_raw))
                .ok_or(BookError::Overflow("avg cost"))?;
            let new_abs = prev_abs + add_abs;
            let avg_raw = i64::try_from(round_half_up_div(total_cost_raw, new_abs)?)
                .map_err(|_| BookError::Overflow("avg price i64"))?;
            let new_cost_paise = prev_cost_paise
                .checked_sub(trade_cash_paise)
                .ok_or(BookError::Overflow("cost basis add"))?;
            self.positions.insert(
                token,
                Position {
                    qty: new_qty,
                    avg_entry_price: Price::from_raw(avg_raw),
                },
            );
            self.cost_basis_paise.insert(token, new_cost_paise);
        } else {
            // Reducing, closing, or flipping opposite-side position using exact integer cost basis.
            let prev_abs = i128::from(prev.qty).abs();
            let fill_abs = i128::from(qty.raw());
            let closed_qty = prev.qty.unsigned_abs().min(qty.raw().unsigned_abs());
            let closed_i128 = i128::from(closed_qty);

            let released_cost_paise: i64 = if closed_i128 == prev_abs {
                prev_cost_paise
            } else {
                i64::try_from((i128::from(prev_cost_paise) * closed_i128) / prev_abs)
                    .map_err(|_| BookError::Overflow("released cost basis"))?
            };
            let closed_cash_paise: i64 = if closed_i128 == fill_abs {
                trade_cash_paise
            } else {
                i64::try_from((i128::from(trade_cash_paise) * closed_i128) / fill_abs)
                    .map_err(|_| BookError::Overflow("closed cash share"))?
            };

            let gross_pnl_paise = closed_cash_paise
                .checked_sub(released_cost_paise)
                .ok_or(BookError::Overflow("realized pnl i64"))?;

            self.realized_pnl_paise = self
                .realized_pnl_paise
                .checked_add(gross_pnl_paise)
                .ok_or(BookError::Overflow("realized pnl total"))?;
            realized_this_fill = Some(gross_pnl_paise - fees.total_paise);

            if new_qty == 0 {
                self.positions.remove(&token);
                self.cost_basis_paise.remove(&token);
            } else if (prev.qty > 0 && new_qty > 0) || (prev.qty < 0 && new_qty < 0) {
                // Partial close keeps existing avg_entry_price and exact remaining cost basis.
                self.positions.insert(
                    token,
                    Position {
                        qty: new_qty,
                        avg_entry_price: prev.avg_entry_price,
                    },
                );
                self.cost_basis_paise
                    .insert(token, prev_cost_paise - released_cost_paise);
            } else {
                // Flipped across zero: remainder carries exact remaining trade cash as cost basis.
                let rem_cash_paise = trade_cash_paise - closed_cash_paise;
                self.positions.insert(
                    token,
                    Position {
                        qty: new_qty,
                        avg_entry_price: fill_price,
                    },
                );
                self.cost_basis_paise.insert(token, -rem_cash_paise);
            }
        }

        Ok(realized_this_fill)
    }

    /// Computes total unrealized mark-to-market P&L in paise across all open positions.
    #[must_use]
    pub fn unrealized_mtm_paise(&self, marks: &BTreeMap<InstrumentToken, Price>) -> i64 {
        let mut total: i128 = 0;
        for (token, pos) in &self.positions {
            let mark = marks.get(token).copied().unwrap_or(pos.avg_entry_price);
            let val_raw = i128::from(mark.raw()).saturating_mul(i128::from(pos.qty));
            let mark_val_paise = notional_raw_to_paise(val_raw).unwrap_or(0);
            let cost_paise = i128::from(self.cost_basis_paise.get(token).copied().unwrap_or(0));
            total = total.saturating_add(mark_val_paise.saturating_sub(cost_paise));
        }
        i64::try_from(total).unwrap_or(if total < 0 { i64::MIN } else { i64::MAX })
    }

    /// Computes total net equity (`cash + mark value of open positions`) in paise.
    #[must_use]
    pub fn equity_paise(&self, marks: &BTreeMap<InstrumentToken, Price>) -> i64 {
        let mut pos_value: i128 = 0;
        for (token, pos) in &self.positions {
            let mark = marks.get(token).copied().unwrap_or(pos.avg_entry_price);
            let val_raw = i128::from(mark.raw()).saturating_mul(i128::from(pos.qty));
            if let Ok(paise) = notional_raw_to_paise(val_raw) {
                pos_value = pos_value.saturating_add(paise);
            }
        }
        let eq = i128::from(self.cash_paise).saturating_add(pos_value);
        i64::try_from(eq).unwrap_or(if eq < 0 { i64::MIN } else { i64::MAX })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::fees::{calculate_fees, Segment};

    #[test]
    fn cash_and_pnl_conservation_invariant() {
        let tok = InstrumentToken(1);
        let mut ledger = PaperLedger::new(10_000_000); // ₹1,00,000
        let mut marks = BTreeMap::new();

        // Buy 10 @ 100.00
        let p1 = Price::from_decimal_str("100.00").unwrap();
        let f1 = calculate_fees(Segment::EquityIntraday, Side::Buy, 100_000).unwrap();
        assert_eq!(
            ledger
                .apply_fill(tok, Side::Buy, Qty::from_raw(10), p1, f1)
                .unwrap(),
            None
        );

        // Mark moves to 105.00 -> unrealized = +₹50 = +5_000 paise.
        marks.insert(tok, Price::from_decimal_str("105.00").unwrap());
        let expected_eq = ledger.starting_cash_paise()
            + ledger.realized_pnl_paise()
            + ledger.unrealized_mtm_paise(&marks)
            - ledger.fees_paid_paise();
        assert_eq!(ledger.equity_paise(&marks), expected_eq);
        assert_eq!(ledger.unrealized_mtm_paise(&marks), 5_000);

        // Sell 15 @ 104.00 (close 10 long, open 5 short).
        let p2 = Price::from_decimal_str("104.00").unwrap();
        let f2 = calculate_fees(Segment::EquityIntraday, Side::Sell, 156_000).unwrap();
        let closed_net = ledger
            .apply_fill(tok, Side::Sell, Qty::from_raw(15), p2, f2)
            .unwrap()
            .unwrap();
        assert_eq!(ledger.realized_pnl_paise(), 4_000);
        assert_eq!(closed_net, 4_000 - f2.total_paise);
        assert_eq!(ledger.position(tok).qty, -5);
        assert_eq!(ledger.position(tok).avg_entry_price, p2);

        // Conservation still holds exactly after flip across zero.
        let expected_eq2 = ledger.starting_cash_paise()
            + ledger.realized_pnl_paise()
            + ledger.unrealized_mtm_paise(&marks)
            - ledger.fees_paid_paise();
        assert_eq!(ledger.equity_paise(&marks), expected_eq2);
    }
}
