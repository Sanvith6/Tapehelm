//! Edge-case regression tests for `th-core` fixed-point primitives.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use th_core::{Price, Qty};

#[test]
fn price_overflow_and_underflow_rejected() {
    assert!(Price::from_raw(i64::MAX).checked_add(Price::from_raw(1)).is_err());
    assert!(Price::from_raw(i64::MIN).checked_sub(Price::from_raw(1)).is_err());
    assert!(Price::from_decimal_str("922337203685477.5808").is_err());
    assert!(Price::from_decimal_str("-922337203685477.5809").is_err());
}

#[test]
fn price_rejects_over_four_decimals() {
    assert!(Price::from_decimal_str("100.12345").is_err());
    assert!(Price::from_decimal_str("-0.00001").is_err());
    assert!(Price::from_decimal_str("100.1234").is_ok());
}

#[test]
fn price_normalizes_negative_zero() {
    for z in ["-0", "-0.0", "-0.00", "-0.0000", "+0.0000", " 0 "] {
        assert_eq!(Price::from_decimal_str(z).unwrap(), Price::ZERO);
        assert_eq!(Price::from_decimal_str(z).unwrap().raw(), 0);
    }
}

#[test]
fn price_mul_qty_uses_i128_without_truncation() {
    let p = Price::from_raw(i64::MAX / 2);
    let q = Qty::from_raw(1_000_000);
    let prod = p.checked_mul_qty(q).unwrap();
    assert_eq!(prod, i128::from(i64::MAX / 2) * 1_000_000_i128);
}

#[test]
fn qty_boundary_validations() {
    assert!(Qty::new_non_negative(0).is_ok());
    assert!(Qty::new_non_negative(-1).is_err());
    assert!(Qty::new_positive(0).is_err());
    assert!(Qty::new_positive(-10).is_err());
    assert!(Qty::from_raw(i64::MAX).checked_add(Qty::from_raw(1)).is_err());
    assert!(Qty::from_raw(i64::MIN).checked_sub(Qty::from_raw(1)).is_err());
}

#[test]
fn price_format_exact_paise_handles_negatives_and_sub_paisa() {
    assert_eq!(Price::from_raw(-15_204_500).format_exact_paise().unwrap(), "-1520.45");
    assert!(Price::from_raw(50).format_exact_paise().is_err());
}
