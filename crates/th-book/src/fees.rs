//! Pure integer (`i128`) Zerodha/NSE statutory fee calculator (post-April 2026 rates).

use th_core::Side;
use thiserror::Error;

/// Market segment governing brokerage, STT, transaction charge, and stamp duty rates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Segment {
    /// Cash equity delivery (CNC).
    EquityDelivery,
    /// Cash equity intraday (MIS).
    EquityIntraday,
    /// Exchange-traded futures (NFO/BFO).
    FnoFutures,
    /// Exchange-traded options (NFO/BFO, calculated on premium).
    FnoOptions,
    /// Exercised ITM options (post-April 1, 2026: 0.15% STT on intrinsic/settlement value).
    FnoOptionsExercise,
}

/// Errors produced by `th-book` fee math, matching, or ledger operations.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum BookError {
    /// Integer overflow occurred during exact arithmetic.
    #[error("arithmetic overflow: {0}")]
    Overflow(&'static str),
    /// Missing market data or empty top-of-book depth.
    #[error("no liquidity available for instrument token {0}")]
    NoLiquidity(u32),
    /// Order parameters were invalid for matching.
    #[error("invalid order: {0}")]
    InvalidOrder(&'static str),
}

/// Itemized statutory and brokerage fees in whole paise.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FeeBreakdown {
    /// Broker commission in paise.
    pub brokerage_paise: i64,
    /// Securities Transaction Tax in paise (rounded to nearest rupee).
    pub stt_paise: i64,
    /// Exchange transaction charge in paise.
    pub exchange_txn_paise: i64,
    /// SEBI turnover fee in paise.
    pub sebi_paise: i64,
    /// State stamp duty in paise (buy side only).
    pub stamp_duty_paise: i64,
    /// Goods and Services Tax (18% on brokerage + SEBI + exchange txn) in paise.
    pub gst_paise: i64,
    /// Total sum of all fee components in paise.
    pub total_paise: i64,
}

impl FeeBreakdown {
    /// Zero fees (for unfilled orders).
    pub const ZERO: Self = Self {
        brokerage_paise: 0,
        stt_paise: 0,
        exchange_txn_paise: 0,
        sebi_paise: 0,
        stamp_duty_paise: 0,
        gst_paise: 0,
        total_paise: 0,
    };
}

/// Half-up integer division for non-negative `numerator / denominator`.
#[inline]
pub(crate) fn round_half_up_div(numerator: i128, denominator: i128) -> Result<i128, BookError> {
    if denominator <= 0 {
        return Err(BookError::Overflow("non-positive divisor"));
    }
    if numerator >= 0 {
        numerator
            .checked_add(denominator / 2)
            .map(|n| n / denominator)
            .ok_or(BookError::Overflow("round_half_up_div"))
    } else {
        numerator
            .checked_sub(denominator / 2)
            .map(|n| n / denominator)
            .ok_or(BookError::Overflow("round_half_up_div negative"))
    }
}

/// Converts raw scaled notional (`Price::raw * Qty::raw`, where 1 paisa = 100) into paise
/// using deterministic half-up rounding.
#[inline]
pub fn notional_raw_to_paise(notional_raw: i128) -> Result<i128, BookError> {
    round_half_up_div(notional_raw, 100)
}

/// Rounds a non-negative paise amount to the nearest whole rupee (`>= 50` paise rounds up).
#[inline]
fn round_paise_to_nearest_rupee(paise: i128) -> Result<i128, BookError> {
    let rupees = paise
        .checked_add(50)
        .ok_or(BookError::Overflow("stt rupee rounding"))?
        / 100;
    rupees
        .checked_mul(100)
        .ok_or(BookError::Overflow("stt rupee scale"))
}

/// Calculates exact post-April 2026 Zerodha/NSE statutory charges in whole paise.
///
/// `turnover_paise` must be non-negative. Zero turnover returns [`FeeBreakdown::ZERO`].
pub fn calculate_fees(
    segment: Segment,
    side: Side,
    turnover_paise: i128,
) -> Result<FeeBreakdown, BookError> {
    if turnover_paise < 0 {
        return Err(BookError::InvalidOrder("negative turnover"));
    }
    if turnover_paise == 0 {
        return Ok(FeeBreakdown::ZERO);
    }

    // Brokerage:
    // - Delivery: 0
    // - Intraday / Futures: min(₹20, 0.03%)
    // - Options: flat ₹20 (2000 paise) per executed order
    let brokerage: i128 = match segment {
        Segment::EquityDelivery | Segment::FnoOptionsExercise => 0,
        Segment::EquityIntraday | Segment::FnoFutures => {
            round_half_up_div(mul(turnover_paise, 3)?, 10_000)?.min(2_000)
        }
        Segment::FnoOptions => 2_000,
    };

    // STT (rounded to nearest rupee; >= 50 paise rounds up):
    // - Delivery: 0.1% buy & sell
    // - Intraday: 0.025% sell
    // - Futures:  0.05% sell (post-April 2026)
    // - Options:  0.15% sell on premium (post-April 2026)
    // - Exercised Options: 0.15% on settlement value (post-April 2026)
    let stt_raw: i128 = match (segment, side) {
        (Segment::EquityDelivery, _) => round_half_up_div(turnover_paise, 1_000)?,
        (Segment::EquityIntraday, Side::Sell) => {
            round_half_up_div(mul(turnover_paise, 25)?, 100_000)?
        }
        (Segment::FnoFutures, Side::Sell) => round_half_up_div(mul(turnover_paise, 5)?, 10_000)?,
        (Segment::FnoOptions, Side::Sell) | (Segment::FnoOptionsExercise, _) => {
            round_half_up_div(mul(turnover_paise, 15)?, 10_000)?
        }
        (_, Side::Buy) => 0,
    };
    let stt: i128 = if stt_raw > 0 {
        round_paise_to_nearest_rupee(stt_raw)?
    } else {
        0
    };

    // NSE Transaction Charge (both sides):
    // - Equity:  0.00307% = 307 / 10_000_000
    // - Futures: 0.00183% = 183 / 10_000_000
    // - Options: 0.03553% = 3553 / 10_000_000
    let txn_num: i128 = match segment {
        Segment::EquityDelivery | Segment::EquityIntraday => 307,
        Segment::FnoFutures => 183,
        Segment::FnoOptions | Segment::FnoOptionsExercise => 3_553,
    };
    let exchange_txn = round_half_up_div(mul(turnover_paise, txn_num)?, 10_000_000)?;

    // SEBI Charges (both sides): 0.0001% (₹10 / crore) = 1 / 1_000_000
    let sebi = round_half_up_div(turnover_paise, 1_000_000)?;

    // Stamp Duty (buy side only; 0 on exercised options):
    // - Delivery: 0.015% = 15 / 100_000
    // - Intraday / Options: 0.003% = 3 / 100_000
    // - Futures: 0.002% = 2 / 100_000
    let stamp_duty: i128 = if matches!(side, Side::Buy) && segment != Segment::FnoOptionsExercise {
        let num = match segment {
            Segment::EquityDelivery => 15,
            Segment::EquityIntraday | Segment::FnoOptions => 3,
            Segment::FnoFutures => 2,
            Segment::FnoOptionsExercise => 0,
        };
        round_half_up_div(mul(turnover_paise, num)?, 100_000)?
    } else {
        0
    };

    // GST: 18% on (brokerage + sebi + exchange_txn)
    let gst_base = brokerage
        .checked_add(sebi)
        .and_then(|v| v.checked_add(exchange_txn))
        .ok_or(BookError::Overflow("gst base"))?;
    let gst = round_half_up_div(mul(gst_base, 18)?, 100)?;

    let total = brokerage
        .checked_add(stt)
        .and_then(|v| v.checked_add(exchange_txn))
        .and_then(|v| v.checked_add(sebi))
        .and_then(|v| v.checked_add(stamp_duty))
        .and_then(|v| v.checked_add(gst))
        .ok_or(BookError::Overflow("fee total"))?;

    Ok(FeeBreakdown {
        brokerage_paise: to_i64(brokerage)?,
        stt_paise: to_i64(stt)?,
        exchange_txn_paise: to_i64(exchange_txn)?,
        sebi_paise: to_i64(sebi)?,
        stamp_duty_paise: to_i64(stamp_duty)?,
        gst_paise: to_i64(gst)?,
        total_paise: to_i64(total)?,
    })
}

#[inline]
fn mul(a: i128, b: i128) -> Result<i128, BookError> {
    a.checked_mul(b).ok_or(BookError::Overflow("fee multiply"))
}

#[inline]
fn to_i64(v: i128) -> Result<i64, BookError> {
    i64::try_from(v).map_err(|_| BookError::Overflow("fee downcast to i64"))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn post_april_2026_futures_and_options_stt_rounding() {
        // Futures sell turnover = ₹10,00,000 = 100_000_000 paise.
        // STT = 0.05% = ₹500 = 50_000 paise.
        let fut = calculate_fees(Segment::FnoFutures, Side::Sell, 100_000_000).unwrap();
        assert_eq!(fut.stt_paise, 50_000);
        assert_eq!(fut.brokerage_paise, 2_000);
        assert_eq!(fut.stamp_duty_paise, 0);
        assert_eq!(fut.exchange_txn_paise, 1_830);
        assert_eq!(fut.sebi_paise, 100);
        assert_eq!(fut.gst_paise, 707);

        // STT >= 50 paise rounds UP: turnover = ₹1,000 (100_000 paise) -> 0.05% = 50 paise -> ₹1 (100 paise).
        let fut_up = calculate_fees(Segment::FnoFutures, Side::Sell, 100_000).unwrap();
        assert_eq!(fut_up.stt_paise, 100);
        // STT < 50 paise rounds DOWN: turnover = ₹980 (98_000 paise) -> 0.05% = 49 paise -> ₹0.
        let fut_dn = calculate_fees(Segment::FnoFutures, Side::Sell, 98_000).unwrap();
        assert_eq!(fut_dn.stt_paise, 0);

        // Options sell turnover = ₹1,00,000 = 10_000_000 paise.
        // STT = 0.15% = ₹150 = 15_000 paise.
        let opt = calculate_fees(Segment::FnoOptions, Side::Sell, 10_000_000).unwrap();
        assert_eq!(opt.stt_paise, 15_000);
        assert_eq!(opt.brokerage_paise, 2_000);
        assert_eq!(opt.exchange_txn_paise, 3_553);
        assert_eq!(opt.sebi_paise, 10);
        assert_eq!(opt.stamp_duty_paise, 0);

        // Options buy: no STT, stamp duty 0.003% = 300 paise.
        let opt_buy = calculate_fees(Segment::FnoOptions, Side::Buy, 10_000_000).unwrap();
        assert_eq!(opt_buy.stt_paise, 0);
        assert_eq!(opt_buy.stamp_duty_paise, 300);
        assert_eq!(opt_buy.brokerage_paise, 2_000);
    }

    #[test]
    fn equity_delivery_and_intraday_rates() {
        // Delivery buy ₹1,00,000: 0 brokerage, 0.1% STT (₹100), 0.015% stamp (₹15).
        let del = calculate_fees(Segment::EquityDelivery, Side::Buy, 10_000_000).unwrap();
        assert_eq!(del.brokerage_paise, 0);
        assert_eq!(del.stt_paise, 10_000);
        assert_eq!(del.stamp_duty_paise, 1_500);
        assert_eq!(del.exchange_txn_paise, 307);
        assert_eq!(del.sebi_paise, 10);

        // Intraday buy ₹10,000: 0.03% = ₹3 = 300 paise (< ₹20 cap), 0 STT, 0.003% stamp = 30 paise.
        let mis_buy = calculate_fees(Segment::EquityIntraday, Side::Buy, 1_000_000).unwrap();
        assert_eq!(mis_buy.brokerage_paise, 300);
        assert_eq!(mis_buy.stt_paise, 0);
        assert_eq!(mis_buy.stamp_duty_paise, 30);

        // Intraday sell ₹2,00,000: brokerage capped at ₹20, STT 0.025% = ₹50 = 5_000 paise.
        let mis_sell = calculate_fees(Segment::EquityIntraday, Side::Sell, 20_000_000).unwrap();
        assert_eq!(mis_sell.brokerage_paise, 2_000);
        assert_eq!(mis_sell.stt_paise, 5_000);
        assert_eq!(mis_sell.stamp_duty_paise, 0);
    }

    #[test]
    fn post_april_2026_exercised_options_stt() {
        // Exercised ITM option settlement value = ₹1,00,000 = 10_000_000 paise.
        // Post-April 2026: STT 0.15% = ₹150 = 15_000 paise (nearest rupee), 0 brokerage, 0 stamp.
        let ex = calculate_fees(Segment::FnoOptionsExercise, Side::Sell, 10_000_000).unwrap();
        assert_eq!(ex.brokerage_paise, 0);
        assert_eq!(ex.stt_paise, 15_000);
        assert_eq!(ex.exchange_txn_paise, 3_553);
        assert_eq!(ex.sebi_paise, 10);
        assert_eq!(ex.stamp_duty_paise, 0);
        // GST = 18% of (0 + 10 + 3_553) = 641.34 -> 641 paise.
        assert_eq!(ex.gst_paise, 641);
        assert_eq!(ex.total_paise, 15_000 + 3_553 + 10 + 641);

        // Rounding boundary: turnover = ₹333.34 (33_334 paise) -> 0.15% = 50.001 paise -> ₹1 (100 paise).
        let ex_up = calculate_fees(Segment::FnoOptionsExercise, Side::Buy, 33_334).unwrap();
        assert_eq!(ex_up.stt_paise, 100);
        assert_eq!(ex_up.stamp_duty_paise, 0);

        // Rounding boundary: turnover = ₹326.00 (32_600 paise) -> 0.15% = 48.9 -> 49 paise -> ₹0.
        let ex_dn = calculate_fees(Segment::FnoOptionsExercise, Side::Sell, 32_600).unwrap();
        assert_eq!(ex_dn.stt_paise, 0);
    }
}
