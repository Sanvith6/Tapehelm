//! Cold-path Black-Scholes Greeks and dealer Gamma Exposure (GEX) engine.
//!
//! This module is the **only** file in the Tapehelm workspace permitted to use
//! floating-point transcendental math (`exp`, `ln`, `sqrt`). Every public output
//! is converted immediately into scaled fixed-point integers (`i64` / [`Price`]).

use serde::{Deserialize, Serialize};
use std::f64::consts::FRAC_1_SQRT_2;
use th_core::Price;
use th_kite::OptionChain;

const SQRT_2PI: f64 = 2.506_628_274_631_000_2;

/// Fixed-point option Greeks for a single contract.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OptionGreeks {
    /// Implied volatility in basis points (e.g., `1500` = `15.00%`).
    pub iv_bps: i64,
    /// Delta scaled by `10_000` (e.g., `5000` = `0.5000`).
    pub delta_e4: i64,
    /// Gamma scaled by `1_000_000` (units of delta per 1 INR spot move).
    pub gamma_e6: i64,
    /// Daily theta scaled by `10_000` (INR per calendar day).
    pub theta_e4: i64,
    /// Vega scaled by `10_000` (INR per 1% vol move).
    pub vega_e4: i64,
}

/// Per-strike computed Greeks and dealer GEX profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StrikeGexRow {
    /// Strike price scaled via [`Price`].
    pub strike: Price,
    /// Expiry string (`YYYY-MM-DD`).
    pub expiry: String,
    /// Call open interest.
    pub call_oi: i64,
    /// Put open interest.
    pub put_oi: i64,
    /// Call option last price.
    pub call_price: Price,
    /// Put option last price.
    pub put_price: Price,
    /// Call Greeks.
    pub call_greeks: OptionGreeks,
    /// Put Greeks.
    pub put_greeks: OptionGreeks,
    /// Dealer call GEX in INR (`+gamma * call_oi * contract_mult * spot^2 * 0.01`).
    /// When `oi_is_quantity` is `true` (Zerodha Kite convention), `contract_mult = 1`.
    pub call_gex_inr: i64,
    /// Dealer put GEX in INR (`-gamma * put_oi * contract_mult * spot^2 * 0.01`).
    pub put_gex_inr: i64,
    /// Net strike GEX in INR (`call_gex_inr + put_gex_inr`).
    pub net_gex_inr: i64,
}

/// Chain-level dealer GEX summary with Zero-Gamma Flip level and OI walls.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChainGexReport {
    /// Underlying symbol.
    pub underlying: String,
    /// Spot price.
    pub spot_price: Price,
    /// Expiry date (`YYYY-MM-DD`).
    pub expiry: String,
    /// Contract lot size.
    pub lot_size: i64,
    /// Total net GEX across all strikes in INR.
    pub total_net_gex_inr: i64,
    /// Interpolated strike where cumulative Net GEX crosses zero.
    pub gamma_flip_price: Option<Price>,
    /// Strike holding the highest Call open interest.
    pub top_call_wall: Option<(Price, i64)>,
    /// Strike holding the highest Put open interest.
    pub top_put_wall: Option<(Price, i64)>,
    /// Per-strike rows sorted ascending by strike.
    pub rows: Vec<StrikeGexRow>,
}

/// Standard normal probability density function.
#[inline]
fn norm_pdf(x: f64) -> f64 {
    (-0.5 * x * x).exp() / SQRT_2PI
}

/// Standard normal cumulative distribution function (Abramowitz & Stegun 7.1.26).
#[inline]
fn norm_cdf(x: f64) -> f64 {
    let z = x * FRAC_1_SQRT_2;
    let sign = if z < 0.0 { -1.0 } else { 1.0 };
    let t = 1.0 / (1.0 + 0.327_591_1 * z.abs());
    let poly = t
        * (0.254_829_592
            + t * (-0.284_496_736
                + t * (1.421_413_741 + t * (-1.453_152_027 + t * 1.061_405_429))));
    let erf = sign * (1.0 - poly * (-z * z).exp());
    0.5 * (1.0 + erf)
}

/// Black-Scholes European option price.
#[must_use]
pub fn bs_price(spot: f64, strike: f64, t_years: f64, r: f64, sigma: f64, is_call: bool) -> f64 {
    if t_years <= 0.0 || sigma <= 0.0 || spot <= 0.0 || strike <= 0.0 {
        return if is_call {
            (spot - strike).max(0.0)
        } else {
            (strike - spot).max(0.0)
        };
    }
    let sqrt_t = t_years.sqrt();
    let d1 = ((spot / strike).ln() + (r + 0.5 * sigma * sigma) * t_years) / (sigma * sqrt_t);
    let d2 = d1 - sigma * sqrt_t;
    let disc = (-r * t_years).exp();
    if is_call {
        spot * norm_cdf(d1) - strike * disc * norm_cdf(d2)
    } else {
        strike * disc * norm_cdf(-d2) - spot * norm_cdf(-d1)
    }
}

/// Solves Black-Scholes implied volatility using bounded Newton-Raphson with bisection fallback.
#[must_use]
pub fn solve_iv(
    market_price: f64,
    spot: f64,
    strike: f64,
    t_years: f64,
    r: f64,
    is_call: bool,
) -> f64 {
    let low_bound = 0.005;
    let high_bound = 5.0;
    let intrinsic = bs_price(spot, strike, t_years, r, 0.0, is_call);
    if market_price <= intrinsic + 1e-6 || t_years <= 0.0 || spot <= 0.0 || strike <= 0.0 {
        return low_bound;
    }

    let mut sigma = 0.20;
    let sqrt_t = t_years.sqrt();
    for _ in 0..40 {
        let price = bs_price(spot, strike, t_years, r, sigma, is_call);
        let diff = price - market_price;
        if diff.abs() < 1e-5 {
            return sigma.clamp(low_bound, high_bound);
        }
        let d1 = ((spot / strike).ln() + (r + 0.5 * sigma * sigma) * t_years) / (sigma * sqrt_t);
        let vega = spot * norm_pdf(d1) * sqrt_t;
        if vega < 1e-8 {
            break;
        }
        let next = sigma - diff / vega;
        if !(low_bound..=high_bound).contains(&next) {
            break;
        }
        sigma = next;
    }

    // Bisection fallback for deep ITM/OTM or steep wings.
    let mut lo = low_bound;
    let mut hi = high_bound;
    for _ in 0..64 {
        let mid = 0.5 * (lo + hi);
        let price = bs_price(spot, strike, t_years, r, mid, is_call);
        if (price - market_price).abs() < 1e-5 {
            return mid;
        }
        if price > market_price {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    0.5 * (lo + hi)
}

/// Computes fixed-point Black-Scholes Greeks from raw spot, strike, premium, days to expiry, and rate.
#[must_use]
pub fn compute_greeks(
    spot: f64,
    strike: f64,
    premium: f64,
    days_to_expiry: f64,
    risk_free_rate: f64,
    is_call: bool,
) -> OptionGreeks {
    if spot <= 0.0
        || strike <= 0.0
        || !spot.is_finite()
        || !strike.is_finite()
        || !premium.is_finite()
        || !risk_free_rate.is_finite()
    {
        return OptionGreeks::default();
    }
    let safe_dte = if days_to_expiry.is_finite() && days_to_expiry > 0.0 {
        days_to_expiry
    } else {
        0.0
    };
    // 0-DTE safety floor: clamp time-to-expiry to >= 1 minute (1 / 525_600 years)
    // so expiry-day options at 15:29 IST never divide by zero or produce NaN/Inf.
    let t = (safe_dte / 365.0).max(1.0 / 525_600.0);
    let sigma = solve_iv(premium.max(0.0), spot, strike, t, risk_free_rate, is_call)
        .clamp(0.01, 5.0);
    let sqrt_t = t.sqrt();
    let denom = spot * sigma * sqrt_t;
    if !denom.is_finite() || denom <= 1e-9 || !sigma.is_finite() || sqrt_t <= 0.0 {
        return OptionGreeks::default();
    }
    let d1 = ((spot / strike).ln() + (risk_free_rate + 0.5 * sigma * sigma) * t) / (sigma * sqrt_t);
    let d2 = d1 - sigma * sqrt_t;
    if !d1.is_finite() || !d2.is_finite() {
        return OptionGreeks::default();
    }
    let pdf = norm_pdf(d1);
    let disc = (-risk_free_rate * t).exp();

    let delta = if is_call {
        norm_cdf(d1)
    } else {
        norm_cdf(d1) - 1.0
    };
    let gamma = (pdf / denom).clamp(0.0, 1.0);
    let vega_per_pct = spot * pdf * sqrt_t * 0.01;
    let theta_annual = if is_call {
        -(spot * pdf * sigma) / (2.0 * sqrt_t) - risk_free_rate * strike * disc * norm_cdf(d2)
    } else {
        -(spot * pdf * sigma) / (2.0 * sqrt_t) + risk_free_rate * strike * disc * norm_cdf(-d2)
    };
    let theta_daily = (theta_annual / 365.0).clamp(-spot, spot);

    let safe_round = |v: f64, scale: f64| -> i64 {
        let scaled = v * scale;
        if scaled.is_finite() {
            scaled.round().clamp(-1e15, 1e15) as i64
        } else {
            0
        }
    };

    OptionGreeks {
        iv_bps: safe_round(sigma, 10_000.0),
        delta_e4: safe_round(delta, 10_000.0),
        gamma_e6: safe_round(gamma, 1_000_000.0),
        theta_e4: safe_round(theta_daily, 10_000.0),
        vega_e4: safe_round(vega_per_pct, 10_000.0),
    }
}

/// Computes per-strike Greeks, dealer GEX (`+Call / -Put`), OI walls, and Zero-Gamma Flip level.
///
/// Zerodha Kite reports NFO `oi` in **share quantity** (not lot count), so this defaults to
/// `oi_is_quantity = true` (`contract_multiplier = 1`) to avoid double-multiplying by `lot_size`.
#[must_use]
pub fn analyze_option_chain_gex(
    chain: &OptionChain,
    days_to_expiry: u32,
    risk_free_bps: u32,
) -> ChainGexReport {
    analyze_option_chain_gex_with_units(chain, days_to_expiry, risk_free_bps, true)
}

/// Same as [`analyze_option_chain_gex`], with explicit control over whether `oi` is already in
/// share quantity (`true`, Kite convention) or contract lot count (`false`).
#[must_use]
pub fn analyze_option_chain_gex_with_units(
    chain: &OptionChain,
    days_to_expiry: u32,
    risk_free_bps: u32,
    oi_is_quantity: bool,
) -> ChainGexReport {
    let spot = chain.spot_price.raw() as f64 / 10_000.0;
    let r = risk_free_bps as f64 / 10_000.0;
    let dte = days_to_expiry.max(1) as f64;
    let contract_mult = if oi_is_quantity {
        1.0
    } else {
        chain.lot_size.max(1) as f64
    };

    let mut rows: Vec<StrikeGexRow> = Vec::with_capacity(chain.strikes.len());
    let mut top_call_wall: Option<(Price, i64)> = None;
    let mut top_put_wall: Option<(Price, i64)> = None;
    let mut total_net_gex_inr: i64 = 0;

    let mut sorted = chain.strikes.clone();
    sorted.sort_by_key(|s| s.strike);

    for row in sorted {
        let strike = row.strike.raw() as f64 / 10_000.0;
        let call_px = row.call.last_price.raw() as f64 / 10_000.0;
        let put_px = row.put.last_price.raw() as f64 / 10_000.0;

        let call_greeks = compute_greeks(spot, strike, call_px, dte, r, true);
        let put_greeks = compute_greeks(spot, strike, put_px, dte, r, false);

        // Dealer convention: +Call GEX / -Put GEX = gamma * oi * contract_mult * spot^2 * 0.01
        let call_gamma = call_greeks.gamma_e6 as f64 / 1_000_000.0;
        let put_gamma = put_greeks.gamma_e6 as f64 / 1_000_000.0;
        let scale = contract_mult * spot * spot * 0.01;
        let call_gex = (call_gamma * row.call.oi as f64 * scale).round() as i64;
        let put_gex = -((put_gamma * row.put.oi as f64 * scale).round() as i64);
        let net_gex = call_gex.saturating_add(put_gex);

        total_net_gex_inr = total_net_gex_inr.saturating_add(net_gex);

        if top_call_wall.is_none_or(|(_, oi)| row.call.oi > oi) {
            top_call_wall = Some((row.strike, row.call.oi));
        }
        if top_put_wall.is_none_or(|(_, oi)| row.put.oi > oi) {
            top_put_wall = Some((row.strike, row.put.oi));
        }

        rows.push(StrikeGexRow {
            strike: row.strike,
            expiry: row.expiry,
            call_oi: row.call.oi,
            put_oi: row.put.oi,
            call_price: row.call.last_price,
            put_price: row.put.last_price,
            call_greeks,
            put_greeks,
            call_gex_inr: call_gex,
            put_gex_inr: put_gex,
            net_gex_inr: net_gex,
        });
    }

    let gamma_flip_price = solve_gamma_flip(&rows, chain.spot_price);

    ChainGexReport {
        underlying: chain.underlying.clone(),
        spot_price: chain.spot_price,
        expiry: chain.expiry.clone(),
        lot_size: chain.lot_size,
        total_net_gex_inr,
        gamma_flip_price,
        top_call_wall,
        top_put_wall,
        rows,
    }
}

/// Interpolates the Zero-Gamma Flip strike where per-strike `net_gex_inr` crosses zero,
/// selecting the sign-crossover nearest to `spot_price` when multiple crossovers exist.
#[must_use]
pub fn solve_gamma_flip(rows: &[StrikeGexRow], spot_price: Price) -> Option<Price> {
    let mut best: Option<(i64, Price)> = None;
    for pair in rows.windows(2) {
        let g0 = pair[0].net_gex_inr;
        let g1 = pair[1].net_gex_inr;
        if (g0 < 0 && g1 >= 0) || (g0 > 0 && g1 <= 0) {
            let denom = (g1 as f64) - (g0 as f64);
            let frac = if denom.abs() > f64::EPSILON {
                (-(g0 as f64) / denom).clamp(0.0, 1.0)
            } else {
                0.5
            };
            let s0 = pair[0].strike.raw() as f64;
            let s1 = pair[1].strike.raw() as f64;
            let flip = Price::from_raw((s0 + frac * (s1 - s0)).round() as i64);
            let dist = (flip.raw() - spot_price.raw()).abs();
            if best.is_none_or(|(best_dist, _)| dist < best_dist) {
                best = Some((dist, flip));
            }
        }
    }
    best.map(|(_, flip)| flip)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use th_kite::{OptionLeg, OptionStrikeRow};

    #[test]
    fn black_scholes_iv_roundtrip_and_delta_sanity() {
        let spot = 24_500.0;
        let strike = 24_500.0;
        let t = 7.0 / 365.0;
        let r = 0.065;
        let target_sigma = 0.16;

        let call_px = bs_price(spot, strike, t, r, target_sigma, true);
        let recovered_iv = solve_iv(call_px, spot, strike, t, r, true);
        let diff_bps = ((recovered_iv - target_sigma).abs() * 10_000.0).round() as i64;
        assert!(diff_bps <= 5, "IV round-trip error {diff_bps} bps > 5 bps");

        let g = compute_greeks(spot, strike, call_px, 7.0, r, true);
        assert!((4_800..=5_500).contains(&g.delta_e4), "ATM call delta={}", g.delta_e4);
        assert!(g.gamma_e6 > 0);
        assert!(g.vega_e4 > 0);
        assert!(g.theta_e4 < 0);

        let put_px = bs_price(spot, 24_000.0, t, r, 0.18, false);
        let pg = compute_greeks(spot, 24_000.0, put_px, 7.0, r, false);
        assert!(pg.delta_e4 < 0 && pg.delta_e4 > -5_000);
    }

    #[test]
    fn compute_greeks_zero_dte_and_zero_iv_stay_finite_and_bounded() {
        // 0-DTE expiry-day ATM option with 0 premium / 0 DTE / 0 rate must never NaN/Inf or explode.
        let g0 = compute_greeks(25_000.0, 25_000.0, 0.0, 0.0, 0.0, true);
        assert!(g0.iv_bps >= 100 && g0.iv_bps <= 50_000, "g0={g0:?}");
        assert!(g0.gamma_e6 >= 0 && g0.gamma_e6 <= 1_000_000, "g0={g0:?}");
        assert!((-10_000..=10_000).contains(&g0.delta_e4), "g0={g0:?}");

        let g_itm = compute_greeks(25_000.0, 24_900.0, 100.0, 0.0, 0.065, true);
        assert!(g_itm.gamma_e6 >= 0 && g_itm.gamma_e6 <= 1_000_000, "g_itm={g_itm:?}");

        let g_put = compute_greeks(25_000.0, 25_000.0, 0.0, f64::NAN, 0.065, false);
        assert!(g_put.gamma_e6 >= 0 && g_put.gamma_e6 <= 1_000_000, "g_put={g_put:?}");
    }

    #[test]
    fn zero_gamma_flip_interpolates_per_strike_crossover_on_live_nifty_profile() {
        // Exact live NIFTY profile observed on 30 Dec 2026 (spot 25,168.40):
        // lower strikes are heavily negative, flipping from -1,561.8 Cr at 25200
        // to +317.7 Cr at 25250, +1,754.7 Cr at 25300, +1,305.2 Cr at 25350.
        let mk_row = |strike_inr: i64, net_gex_inr: i64| StrikeGexRow {
            strike: Price::from_raw(strike_inr * 10_000),
            expiry: "2026-12-30".to_owned(),
            call_oi: 0,
            put_oi: 0,
            call_price: Price::ZERO,
            put_price: Price::ZERO,
            call_greeks: OptionGreeks::default(),
            put_greeks: OptionGreeks::default(),
            call_gex_inr: net_gex_inr.max(0),
            put_gex_inr: net_gex_inr.min(0),
            net_gex_inr,
        };
        let rows = vec![
            mk_row(25_000, -25_000_000_000),
            mk_row(25_100, -22_000_000_000),
            mk_row(25_150, -18_500_000_000),
            mk_row(25_200, -15_618_000_000), // -₹1,561.8 Cr
            mk_row(25_250, 3_177_000_000),   // +₹317.7 Cr
            mk_row(25_300, 17_547_000_000),  // +₹1,754.7 Cr
            mk_row(25_350, 13_052_000_000),  // +₹1,305.2 Cr
        ];
        let spot = Price::from_raw(251_684_000);
        let flip = solve_gamma_flip(&rows, spot).expect("must find per-strike crossover");
        // Expected: 25200 + (1561.8 / (1561.8 + 317.7)) * 50 = 25241.54828... -> ₹25,241.55
        let flip_paise = (flip.raw() + 50) / 100;
        assert!(
            (flip_paise - 2_524_155).abs() <= 2,
            "expected ~25241.55 (2524155 paise), got raw={} (paise={})",
            flip.raw(),
            flip_paise
        );
    }

    #[test]
    fn zero_gamma_flip_detected_between_put_and_call_walls() {
        let make_row = |strike: i64, c_oi: i64, p_oi: i64, c_px: &str, p_px: &str| OptionStrikeRow {
            strike: Price::from_raw(strike * 10_000),
            expiry: "2026-12-31".to_owned(),
            call: OptionLeg {
                instrument_token: 1,
                tradingsymbol: format!("NIFTY{strike}CE"),
                last_price: Price::from_decimal_str(c_px).unwrap(),
                oi: c_oi,
                oi_change: 0,
                volume: 100,
            },
            put: OptionLeg {
                instrument_token: 2,
                tradingsymbol: format!("NIFTY{strike}PE"),
                last_price: Price::from_decimal_str(p_px).unwrap(),
                oi: p_oi,
                oi_change: 0,
                volume: 100,
            },
        };
        let chain = OptionChain {
            underlying: "NIFTY".to_owned(),
            spot_price: Price::from_raw(24_500 * 10_000),
            expiry: "2026-12-31".to_owned(),
            lot_size: 25,
            strikes: vec![
                make_row(24_300, 10_000, 400_000, "260.00", "60.00"),
                make_row(24_500, 200_000, 200_000, "140.00", "130.00"),
                make_row(24_700, 600_000, 20_000, "55.00", "250.00"),
            ],
        };
        let rep = analyze_option_chain_gex(&chain, 7, 650);
        let rep_lots = analyze_option_chain_gex_with_units(&chain, 7, 650, false);
        // Kite share-quantity OI must NOT be double-multiplied by lot_size (25).
        assert!(
            rep_lots.total_net_gex_inr.abs() > rep.total_net_gex_inr.abs() * 20,
            "expected lot-unit GEX to be ~25x share-qty GEX: qty={}, lots={}",
            rep.total_net_gex_inr,
            rep_lots.total_net_gex_inr
        );
        let flip = rep.gamma_flip_price.expect("expected gamma flip level");
        assert!(flip >= Price::from_raw(24_300 * 10_000) && flip <= Price::from_raw(24_700 * 10_000));
        assert_eq!(rep.top_call_wall.unwrap().0, Price::from_raw(24_700 * 10_000));
        assert_eq!(rep.top_put_wall.unwrap().0, Price::from_raw(24_300 * 10_000));
    }

    #[test]
    fn compute_greeks_guards_zero_negative_and_non_finite_inputs() {
        assert_eq!(
            compute_greeks(0.0, 24_500.0, 100.0, 7.0, 0.065, true),
            OptionGreeks::default()
        );
        assert_eq!(
            compute_greeks(24_500.0, -10.0, 100.0, 7.0, 0.065, false),
            OptionGreeks::default()
        );
        assert_eq!(
            compute_greeks(f64::NAN, 24_500.0, 100.0, 7.0, 0.065, true),
            OptionGreeks::default()
        );
        assert_eq!(
            compute_greeks(24_500.0, f64::INFINITY, 100.0, 7.0, 0.065, false),
            OptionGreeks::default()
        );
    }
}
