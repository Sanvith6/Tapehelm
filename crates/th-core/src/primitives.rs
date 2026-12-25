//! Zero-float fixed-point primitives for Tapehelm.

use core::fmt;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Scaling factor for [`Price`]: `1` rupee = `10_000` ticks, `1` paisa = `100` ticks.
pub const PRICE_SCALE: i64 = 10_000;

/// Number of fractional decimal digits represented by [`PRICE_SCALE`].
pub const PRICE_DECIMALS: usize = 4;

/// Errors produced by fixed-point primitive validation and arithmetic.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CoreError {
    /// Integer arithmetic overflowed the target representation.
    #[error("arithmetic overflow: {0}")]
    Overflow(&'static str),
    /// A decimal price string could not be parsed cleanly.
    #[error("invalid price string '{input}': {reason}")]
    InvalidPrice {
        /// Original raw input string.
        input: String,
        /// Human-readable reason for rejection.
        reason: &'static str,
    },
    /// A quantity failed non-negative or positive validation.
    #[error("invalid quantity {value}: {reason}")]
    InvalidQty {
        /// Rejected quantity value.
        value: i64,
        /// Human-readable reason for rejection.
        reason: &'static str,
    },
    /// A broker adapter operation failed.
    #[error("broker error: {0}")]
    Broker(String),
}

/// Fixed-point price scaled by [`PRICE_SCALE`] (`10_000` units per rupee).
///
/// Negative values are permitted for spreads, basis, or signed P&L deltas.
/// Never uses IEEE-754 floating point.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[repr(transparent)]
pub struct Price(i64);

impl Price {
    /// Zero price (`0.0000`).
    pub const ZERO: Self = Self(0);

    /// Wraps a raw scaled integer value (`10_000` = `1.0000`).
    #[inline]
    #[must_use]
    pub const fn from_raw(raw: i64) -> Self {
        Self(raw)
    }

    /// Returns the underlying raw scaled integer.
    #[inline]
    #[must_use]
    pub const fn raw(self) -> i64 {
        self.0
    }

    /// Constructs a [`Price`] from whole paise (`1` paisa = `100` raw units).
    pub fn from_paise(paise: i64) -> Result<Self, CoreError> {
        paise
            .checked_mul(100)
            .map(Self)
            .ok_or(CoreError::Overflow("price from_paise"))
    }

    /// Parses an exact decimal string such as `"1520.45"` or `"-0.1234"` into [`Price`]
    /// without touching floating-point math.
    ///
    /// Accepts leading/trailing ASCII whitespace, an optional `+`/`-` sign, and up to
    /// [`PRICE_DECIMALS`] (`4`) fractional digits. Rejects empty input, non-digits,
    /// multiple decimal points, exponents, more than 4 fractional digits, and overflow.
    pub fn from_decimal_str(input: &str) -> Result<Self, CoreError> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Err(CoreError::InvalidPrice {
                input: input.to_owned(),
                reason: "empty string",
            });
        }

        let (negative, body) = if let Some(rest) = trimmed.strip_prefix('-') {
            (true, rest)
        } else if let Some(rest) = trimmed.strip_prefix('+') {
            (false, rest)
        } else {
            (false, trimmed)
        };

        if body.is_empty() {
            return Err(CoreError::InvalidPrice {
                input: input.to_owned(),
                reason: "sign with no digits",
            });
        }

        let (int_part, frac_part) = match body.split_once('.') {
            Some((i, f)) => {
                if f.contains('.') {
                    return Err(CoreError::InvalidPrice {
                        input: input.to_owned(),
                        reason: "multiple decimal points",
                    });
                }
                if i.is_empty() && f.is_empty() {
                    return Err(CoreError::InvalidPrice {
                        input: input.to_owned(),
                        reason: "missing digits around decimal point",
                    });
                }
                if f.len() > PRICE_DECIMALS {
                    return Err(CoreError::InvalidPrice {
                        input: input.to_owned(),
                        reason: "more than 4 fractional digits",
                    });
                }
                (i, f)
            }
            None => (body, ""),
        };

        if !int_part.bytes().all(|b| b.is_ascii_digit())
            || !frac_part.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(CoreError::InvalidPrice {
                input: input.to_owned(),
                reason: "non-digit character",
            });
        }

        let mut mag: u128 = 0;
        for b in int_part.bytes() {
            mag = mag
                .checked_mul(10)
                .and_then(|v| v.checked_add(u128::from(b - b'0')))
                .ok_or_else(|| CoreError::InvalidPrice {
                    input: input.to_owned(),
                    reason: "integer overflow",
                })?;
        }
        mag = mag
            .checked_mul(PRICE_SCALE as u128)
            .ok_or_else(|| CoreError::InvalidPrice {
                input: input.to_owned(),
                reason: "scale overflow",
            })?;

        let mut frac_scaled: u128 = 0;
        for b in frac_part.bytes() {
            frac_scaled = frac_scaled * 10 + u128::from(b - b'0');
        }
        let shift = PRICE_DECIMALS - frac_part.len();
        for _ in 0..shift {
            frac_scaled *= 10;
        }

        mag = mag
            .checked_add(frac_scaled)
            .ok_or_else(|| CoreError::InvalidPrice {
                input: input.to_owned(),
                reason: "overflow",
            })?;

        let signed: i64 = if negative {
            if mag == 0 {
                0
            } else {
                let max_neg = (i64::MAX as u128) + 1;
                if mag > max_neg {
                    return Err(CoreError::InvalidPrice {
                        input: input.to_owned(),
                        reason: "underflow below i64::MIN",
                    });
                }
                if mag == max_neg {
                    i64::MIN
                } else {
                    -(mag as i64)
                }
            }
        } else {
            i64::try_from(mag).map_err(|_| CoreError::InvalidPrice {
                input: input.to_owned(),
                reason: "overflow above i64::MAX",
            })?
        };

        Ok(Self(signed))
    }

    /// Checked addition of two prices.
    #[inline]
    pub fn checked_add(self, rhs: Self) -> Result<Self, CoreError> {
        self.0
            .checked_add(rhs.0)
            .map(Self)
            .ok_or(CoreError::Overflow("price add"))
    }

    /// Checked subtraction of two prices.
    #[inline]
    pub fn checked_sub(self, rhs: Self) -> Result<Self, CoreError> {
        self.0
            .checked_sub(rhs.0)
            .map(Self)
            .ok_or(CoreError::Overflow("price sub"))
    }

    /// Computes scaled notional `self.raw() * qty.raw()` in `i128` to avoid 64-bit overflow.
    ///
    /// Divide the result by [`PRICE_SCALE`] (as `i128`) for whole rupees, or by `100` for paise.
    #[inline]
    pub fn checked_mul_qty(self, qty: Qty) -> Result<i128, CoreError> {
        i128::from(self.0)
            .checked_mul(i128::from(qty.raw()))
            .ok_or(CoreError::Overflow("price mul qty"))
    }

    /// Formats the price with exactly 2 decimal digits if exact to whole paise,
    /// otherwise returns an error instead of silently rounding.
    pub fn format_exact_paise(self) -> Result<String, CoreError> {
        if self.0 % 100 != 0 {
            return Err(CoreError::InvalidPrice {
                input: self.to_string(),
                reason: "sub-paisa precision cannot be formatted losslessly as 2 decimals",
            });
        }
        let abs = i128::from(self.0).unsigned_abs() / 100;
        let rupees = abs / 100;
        let paise = abs % 100;
        if self.0 < 0 {
            Ok(format!("-{rupees}.{paise:02}"))
        } else {
            Ok(format!("{rupees}.{paise:02}"))
        }
    }
}

impl fmt::Display for Price {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let abs = i128::from(self.0).unsigned_abs();
        let scale = PRICE_SCALE as u128;
        let whole = abs / scale;
        let frac = abs % scale;
        if self.0 < 0 {
            write!(f, "-{whole}.{frac:04}")
        } else {
            write!(f, "{whole}.{frac:04}")
        }
    }
}

/// Share or contract quantity backed by a signed 64-bit integer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[repr(transparent)]
pub struct Qty(i64);

impl Qty {
    /// Zero quantity.
    pub const ZERO: Self = Self(0);

    /// Wraps a raw quantity integer without validation.
    #[inline]
    #[must_use]
    pub const fn from_raw(raw: i64) -> Self {
        Self(raw)
    }

    /// Constructs a validated non-negative quantity (`value >= 0`).
    pub fn new_non_negative(value: i64) -> Result<Self, CoreError> {
        if value < 0 {
            return Err(CoreError::InvalidQty {
                value,
                reason: "must be non-negative",
            });
        }
        Ok(Self(value))
    }

    /// Constructs a validated strictly positive quantity (`value > 0`).
    pub fn new_positive(value: i64) -> Result<Self, CoreError> {
        if value <= 0 {
            return Err(CoreError::InvalidQty {
                value,
                reason: "must be strictly positive",
            });
        }
        Ok(Self(value))
    }

    /// Returns the underlying integer value.
    #[inline]
    #[must_use]
    pub const fn raw(self) -> i64 {
        self.0
    }

    /// Returns `true` if strictly greater than zero.
    #[inline]
    #[must_use]
    pub const fn is_positive(self) -> bool {
        self.0 > 0
    }

    /// Returns `true` if zero or greater.
    #[inline]
    #[must_use]
    pub const fn is_non_negative(self) -> bool {
        self.0 >= 0
    }

    /// Checked addition of two quantities.
    #[inline]
    pub fn checked_add(self, rhs: Self) -> Result<Self, CoreError> {
        self.0
            .checked_add(rhs.0)
            .map(Self)
            .ok_or(CoreError::Overflow("qty add"))
    }

    /// Checked subtraction of two quantities.
    #[inline]
    pub fn checked_sub(self, rhs: Self) -> Result<Self, CoreError> {
        self.0
            .checked_sub(rhs.0)
            .map(Self)
            .ok_or(CoreError::Overflow("qty sub"))
    }
}

impl fmt::Display for Qty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn price_parse_and_display_exact() {
        assert_eq!(Price::from_decimal_str("1520.45").unwrap(), Price::from_raw(15_204_500));
        assert_eq!(Price::from_decimal_str("  +42.5  ").unwrap(), Price::from_raw(425_000));
        assert_eq!(Price::from_decimal_str("-0.0001").unwrap(), Price::from_raw(-1));
        assert_eq!(Price::from_decimal_str("-0.0000").unwrap(), Price::ZERO);
        assert_eq!(Price::from_decimal_str("100").unwrap().to_string(), "100.0000");
        assert_eq!(Price::from_decimal_str(".25").unwrap(), Price::from_raw(2_500));
        assert_eq!(Price::from_decimal_str("12.").unwrap(), Price::from_raw(120_000));
        assert_eq!(Price::from_raw(-15_204_500).to_string(), "-1520.4500");
        assert_eq!(Price::from_raw(i64::MIN).to_string(), "-922337203685477.5808");
        assert_eq!(
            Price::from_decimal_str("-922337203685477.5808").unwrap(),
            Price::from_raw(i64::MIN)
        );
    }

    #[test]
    fn price_parse_rejects_invalid_inputs() {
        for bad in [
            "",
            "   ",
            "-",
            "+",
            ".",
            "1.2.3",
            "1.12345",
            "1e2",
            "abc",
            "922337203685477.5808",
            "-922337203685477.5809",
        ] {
            assert!(Price::from_decimal_str(bad).is_err(), "expected error for {bad:?}");
        }
    }

    #[test]
    fn price_checked_math_and_paise_format() {
        let p = Price::from_decimal_str("1520.45").unwrap();
        let q = Qty::new_positive(10_000).unwrap();
        assert_eq!(p.checked_mul_qty(q).unwrap(), 152_045_000_000_i128);
        assert_eq!(p.format_exact_paise().unwrap(), "1520.45");
        assert!(Price::from_raw(1).format_exact_paise().is_err());

        let max_p = Price::from_raw(i64::MAX);
        assert!(max_p.checked_add(Price::from_raw(1)).is_err());
        assert!(Price::from_raw(i64::MIN).checked_sub(Price::from_raw(1)).is_err());
        // i128 avoids overflow where i64::MAX * 2 would fail.
        assert_eq!(
            max_p.checked_mul_qty(Qty::from_raw(2)).unwrap(),
            i128::from(i64::MAX) * 2
        );
        assert_eq!(Price::from_paise(12345).unwrap(), Price::from_decimal_str("123.45").unwrap());
    }

    #[test]
    fn qty_validation_and_checked_math() {
        assert!(Qty::new_non_negative(0).is_ok());
        assert!(Qty::new_non_negative(-1).is_err());
        assert!(Qty::new_positive(0).is_err());
        assert!(Qty::new_positive(5).unwrap().is_positive());
        assert!(Qty::from_raw(i64::MAX).checked_add(Qty::from_raw(1)).is_err());
        assert!(Qty::from_raw(i64::MIN).checked_sub(Qty::from_raw(1)).is_err());
    }
}
