//! Fee calibration helper comparing `th-book` statutory math against `kite margins charges`.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use th_book::{calculate_fees, notional_raw_to_paise, Segment};
use th_core::{Qty, Side};
use th_kite::{parse_json_price, parse_side, KiteError};

/// Maximum acceptable drift (in paise) before flagging calibration mismatch.
pub const MAX_ALLOWED_DRIFT_PAISE: i64 = 5;

/// Comparison report between `th-book::calculate_fees()` and `kite margins charges`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalibrationReport {
    /// Local `th-book` total fees in paise.
    pub local_total_paise: i64,
    /// Broker `margins charges` total fees in paise.
    pub broker_total_paise: i64,
    /// Signed difference (`local - broker`) in paise.
    pub delta_paise: i64,
    /// `true` if `abs(delta_paise) > MAX_ALLOWED_DRIFT_PAISE`.
    pub drift_flagged: bool,
}

/// Compares the first entry of a `kite margins charges --json` array against `th-book`.
pub fn calibrate_margins_charges(charges_json: &Value) -> Result<CalibrationReport, KiteError> {
    let entry = charges_json
        .as_array()
        .and_then(|a| a.first())
        .ok_or_else(|| KiteError::Parse("margins charges JSON missing array entry".to_owned()))?;

    let side = parse_side(
        entry["transaction_type"]
            .as_str()
            .ok_or_else(|| KiteError::Parse("missing transaction_type".to_owned()))?,
    )?;
    let product = entry["product"].as_str().unwrap_or("CNC").to_ascii_uppercase();
    let qty_i64 = entry["quantity"]
        .as_i64()
        .ok_or_else(|| KiteError::Parse("missing integer quantity".to_owned()))?;
    let price = parse_json_price(&entry["price"])?;

    let segment = match (entry["exchange"].as_str().unwrap_or("NSE"), product.as_str()) {
        ("NFO" | "BFO", _) => {
            let sym = entry["tradingsymbol"].as_str().unwrap_or("");
            if sym.ends_with("CE") || sym.ends_with("PE") {
                Segment::FnoOptions
            } else {
                Segment::FnoFutures
            }
        }
        (_, "MIS") => Segment::EquityIntraday,
        _ => Segment::EquityDelivery,
    };

    let notional_raw = price
        .checked_mul_qty(Qty::from_raw(qty_i64))
        .map_err(|e| KiteError::Parse(e.to_string()))?;
    let turnover_paise =
        notional_raw_to_paise(notional_raw).map_err(|e| KiteError::Parse(e.to_string()))?;
    let local = calculate_fees(segment, side, turnover_paise)
        .map_err(|e| KiteError::Parse(e.to_string()))?;

    let broker_total_price = parse_json_price(&entry["charges"]["total"])?;
    // Price is scaled by 10_000 (100 per paisa).
    let broker_total_paise = broker_total_price.raw() / 100;

    let delta_paise = local.total_paise.saturating_sub(broker_total_paise);
    Ok(CalibrationReport {
        local_total_paise: local.total_paise,
        broker_total_paise,
        delta_paise,
        drift_flagged: delta_paise.abs() > MAX_ALLOWED_DRIFT_PAISE,
    })
}

/// Checks parity for an explicit `(segment, side, turnover_paise, broker_total_paise)` tuple.
#[must_use]
pub fn compare_totals(
    segment: Segment,
    side: Side,
    turnover_paise: i128,
    broker_total_paise: i64,
) -> Option<CalibrationReport> {
    let local = calculate_fees(segment, side, turnover_paise).ok()?;
    let delta_paise = local.total_paise.saturating_sub(broker_total_paise);
    Some(CalibrationReport {
        local_total_paise: local.total_paise,
        broker_total_paise,
        delta_paise,
        drift_flagged: delta_paise.abs() > MAX_ALLOWED_DRIFT_PAISE,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn calibrates_against_mock_kite_margins_charges_within_tolerance() {
        let payload = json!([
            {
                "transaction_type": "BUY",
                "tradingsymbol": "INFY",
                "exchange": "NSE",
                "product": "CNC",
                "quantity": 10,
                "price": 1500,
                "charges": { "total": "17.82" }
            }
        ]);
        let rep = calibrate_margins_charges(&payload).unwrap();
        assert!(!rep.drift_flagged, "unexpected drift: {rep:?}");
        assert!(rep.delta_paise.abs() <= MAX_ALLOWED_DRIFT_PAISE);
    }
}
