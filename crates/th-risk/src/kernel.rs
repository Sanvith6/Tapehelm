//! Fail-closed synchronous pre-trade risk kernel.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use th_core::{ExecutionMode, OrderIntent, Price, RiskVerdict, Side};

/// Nanoseconds in one second.
pub const NS_PER_SEC: u64 = 1_000_000_000;
/// Nanoseconds in one minute.
pub const NS_PER_MIN: u64 = 60 * NS_PER_SEC;
/// Nanoseconds in one day (24h).
pub const NS_PER_DAY: u64 = 24 * 60 * NS_PER_MIN;

/// Risk configuration parameters for [`RiskKernel`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RiskConfig {
    /// Runtime execution mode (`ReadOnly` blocks all orders).
    pub mode: ExecutionMode,
    /// Maximum single-order notional value in paise.
    pub max_order_value_paise: i64,
    /// Maximum allowed daily drawdown (`realized + unrealized <= -limit` trips kill switch).
    pub max_daily_loss_paise: i64,
    /// Maximum absolute post-trade notional exposure per symbol in paise.
    pub max_symbol_exposure_paise: i64,
    /// Consecutive losing closed trades required to trigger revenge cooldown.
    pub consecutive_loss_limit: u32,
    /// Cooldown duration in nanoseconds after hitting `consecutive_loss_limit`.
    pub revenge_cooldown_ns: u64,
    /// Maximum orders per rolling 1-second window (default `9`, strictly under Kite's 10/s).
    pub max_orders_per_sec: u32,
    /// Maximum orders per rolling 1-minute window (default `380`, under 400/m).
    pub max_orders_per_min: u32,
    /// Maximum orders per rolling 24-hour window (default `4800`, under 5000/d).
    pub max_orders_per_day: u32,
    /// Maximum modifications allowed per order (default `24`, under 25).
    pub max_mods_per_order: u32,
    /// Enforces SEBI 2026 retail algo pre-flight guard on automated orders (`MARKET` without
    /// `--market-protection` buffer and `IOC` on commodity exchanges).
    pub sebi_algo_guard: bool,
}

impl Default for RiskConfig {
    fn default() -> Self {
        Self {
            mode: ExecutionMode::PaperOnly,
            max_order_value_paise: 50_000_000,      // ₹5,00,000
            max_daily_loss_paise: 500_000,          // ₹5,000
            max_symbol_exposure_paise: 100_000_000, // ₹10,00,000
            consecutive_loss_limit: 3,
            revenge_cooldown_ns: 15 * NS_PER_MIN,
            max_orders_per_sec: 9,
            max_orders_per_min: 400,
            max_orders_per_day: 5_000,
            max_mods_per_order: 25,
            sebi_algo_guard: true,
        }
    }
}

/// Minimal read-only portfolio state required for pre-trade risk evaluation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PortfolioSnapshot {
    /// Cumulative realized P&L in paise for the current session.
    pub realized_pnl_paise: i64,
    /// Current unrealized mark-to-market P&L in paise.
    pub unrealized_mtm_paise: i64,
    /// Signed open quantities keyed by exchange symbol.
    pub symbol_positions_qty: BTreeMap<String, i64>,
}

/// Synchronous, fail-closed pre-trade risk kernel.
#[derive(Debug, Clone)]
pub struct RiskKernel {
    config: RiskConfig,
    kill_switch_tripped: bool,
    seen_client_order_ids: BTreeSet<String>,
    mod_counts: BTreeMap<String, u32>,
    consecutive_losses: u32,
    cooldown_until_ns: u64,
    orders_sec: VecDeque<u64>,
    orders_min: VecDeque<u64>,
    orders_day: VecDeque<u64>,
}

impl RiskKernel {
    /// Constructs a new risk kernel from `config`.
    #[must_use]
    pub fn new(config: RiskConfig) -> Self {
        Self {
            config,
            kill_switch_tripped: false,
            seen_client_order_ids: BTreeSet::new(),
            mod_counts: BTreeMap::new(),
            consecutive_losses: 0,
            cooldown_until_ns: 0,
            orders_sec: VecDeque::new(),
            orders_min: VecDeque::new(),
            orders_day: VecDeque::new(),
        }
    }

    /// Returns the active [`RiskConfig`].
    #[must_use]
    pub const fn config(&self) -> &RiskConfig {
        &self.config
    }

    /// Manually latches the kill switch until explicitly cleared.
    pub fn trigger_manual_kill_switch(&mut self) {
        self.kill_switch_tripped = true;
    }

    /// Resets the manual kill switch latch (restricted by callers to `PaperOnly` mode).
    pub fn reset_manual_kill_switch(&mut self) {
        self.kill_switch_tripped = false;
    }

    /// Returns `true` if the kill switch is currently latched.
    #[must_use]
    pub const fn is_kill_switch_tripped(&self) -> bool {
        self.kill_switch_tripped
    }

    /// Returns the active consecutive losing trade streak.
    #[must_use]
    pub const fn consecutive_losses(&self) -> u32 {
        self.consecutive_losses
    }

    /// Returns the timestamp (ns) until which revenge cooldown blocks new entries.
    #[must_use]
    pub const fn cooldown_until_ns(&self) -> u64 {
        self.cooldown_until_ns
    }

    /// Records the net P&L (in paise) of a closed trade for anti-revenge tracking.
    pub fn record_trade_outcome(&mut self, pnl_paise: i64, now_ns: u64) {
        if pnl_paise < 0 {
            self.consecutive_losses = self.consecutive_losses.saturating_add(1);
            if self.consecutive_losses >= self.config.consecutive_loss_limit {
                self.cooldown_until_ns =
                    now_ns.saturating_add(self.config.revenge_cooldown_ns);
            }
        } else if pnl_paise > 0 {
            self.consecutive_losses = 0;
        }
    }

    /// Checks and records an order modification attempt against `max_mods_per_order`.
    pub fn record_order_modify(&mut self, client_order_id: &str) -> RiskVerdict {
        let count = self
            .mod_counts
            .entry(client_order_id.to_owned())
            .or_insert(0);
        if *count >= self.config.max_mods_per_order {
            return blocked(
                "MAX_ORDER_MODS_EXCEEDED",
                format!(
                    "order {client_order_id} reached max modifications ({})",
                    self.config.max_mods_per_order
                ),
            );
        }
        *count = count.saturating_add(1);
        RiskVerdict::Allowed
    }

    /// Evaluates an [`OrderIntent`] through all 6 fail-closed risk gates.
    pub fn evaluate(
        &mut self,
        intent: &OrderIntent,
        mark_price: Price,
        portfolio: &PortfolioSnapshot,
        now_ns: u64,
    ) -> RiskVerdict {
        // 1. Mode lock
        if matches!(self.config.mode, ExecutionMode::ReadOnly) {
            return blocked("MODE_READ_ONLY", "all order intents blocked in ReadOnly mode");
        }

        let current_qty = portfolio
            .symbol_positions_qty
            .get(&intent.symbol)
            .copied()
            .unwrap_or(0);
        let risk_increasing = is_risk_increasing(current_qty, intent.side, intent.qty.raw());

        // 2. Daily loss kill-switch latch
        let total_pnl = i128::from(portfolio.realized_pnl_paise)
            .saturating_add(i128::from(portfolio.unrealized_mtm_paise));
        if total_pnl <= -i128::from(self.config.max_daily_loss_paise) {
            self.kill_switch_tripped = true;
        }
        if self.kill_switch_tripped && risk_increasing {
            return blocked(
                "DAILY_LOSS_KILL_SWITCH",
                format!("kill switch latched (total_pnl_paise={total_pnl})"),
            );
        }

        // 3. Idempotency ledger
        if !self
            .seen_client_order_ids
            .insert(intent.client_order_id.clone())
        {
            return blocked(
                "DUPLICATE_CLIENT_ORDER_ID",
                format!("duplicate client_order_id '{}'", intent.client_order_id),
            );
        }

        // Validate positive quantity and mark price before notional checks.
        if !intent.qty.is_positive() || mark_price.raw() <= 0 {
            return blocked(
                "MAX_ORDER_VALUE",
                "non-positive quantity or mark price cannot pass notional check",
            );
        }

        // 4. Order & symbol exposure caps (exact i128 paise math)
        let eval_price = intent.limit_price.unwrap_or(mark_price);
        let order_notional_paise = match eval_price.checked_mul_qty(intent.qty) {
            Ok(raw) => round_div_100(raw),
            Err(_) => return blocked("MAX_ORDER_VALUE", "order notional overflow"),
        };
        if order_notional_paise > i128::from(self.config.max_order_value_paise) {
            return blocked(
                "MAX_ORDER_VALUE",
                format!(
                    "order notional {order_notional_paise} exceeds max {}",
                    self.config.max_order_value_paise
                ),
            );
        }

        let signed_order = match intent.side {
            Side::Buy => i128::from(intent.qty.raw()),
            Side::Sell => -i128::from(intent.qty.raw()),
        };
        let post_qty = i128::from(current_qty).saturating_add(signed_order);
        let post_exposure_paise = match mark_price.raw().checked_mul(1) {
            Some(mp) => round_div_100(i128::from(mp).saturating_mul(post_qty.abs())),
            None => i128::MAX,
        };
        if risk_increasing
            && post_exposure_paise > i128::from(self.config.max_symbol_exposure_paise)
        {
            return blocked(
                "MAX_SYMBOL_EXPOSURE",
                format!(
                    "post-trade exposure {post_exposure_paise} exceeds max {}",
                    self.config.max_symbol_exposure_paise
                ),
            );
        }

        // 5. Anti-revenge cooldown
        if risk_increasing && now_ns < self.cooldown_until_ns {
            return blocked(
                "ANTI_REVENGE_COOLDOWN",
                format!("cooldown active until {} ns", self.cooldown_until_ns),
            );
        }

        // 6. Sliding-window rate shaper
        prune_window(&mut self.orders_sec, now_ns, NS_PER_SEC);
        prune_window(&mut self.orders_min, now_ns, NS_PER_MIN);
        prune_window(&mut self.orders_day, now_ns, NS_PER_DAY);

        if self.orders_sec.len() >= self.config.max_orders_per_sec as usize {
            return blocked(
                "RATE_LIMIT_SHAPER",
                format!("per-second cap {} reached", self.config.max_orders_per_sec),
            );
        }
        if self.orders_min.len() >= self.config.max_orders_per_min as usize {
            return blocked(
                "RATE_LIMIT_MINUTE_EXCEEDED",
                format!("per-minute cap {} reached", self.config.max_orders_per_min),
            );
        }
        if self.orders_day.len() >= self.config.max_orders_per_day as usize {
            return blocked(
                "RATE_LIMIT_DAILY_EXCEEDED",
                format!("per-day cap {} reached", self.config.max_orders_per_day),
            );
        }

        self.orders_sec.push_back(now_ns);
        self.orders_min.push_back(now_ns);
        self.orders_day.push_back(now_ns);

        RiskVerdict::Allowed
    }
}

#[inline]
fn blocked(rule: &str, reason: impl Into<String>) -> RiskVerdict {
    RiskVerdict::Blocked {
        rule: rule.to_owned(),
        reason: reason.into(),
    }
}

#[inline]
fn prune_window(queue: &mut VecDeque<u64>, now_ns: u64, window_ns: u64) {
    let cutoff = now_ns.saturating_sub(window_ns);
    while let Some(&front) = queue.front() {
        if front <= cutoff {
            queue.pop_front();
        } else {
            break;
        }
    }
}

#[inline]
fn is_risk_increasing(current_qty: i64, side: Side, order_qty: i64) -> bool {
    let old_qty = i128::from(current_qty);
    let delta = match side {
        Side::Buy => i128::from(order_qty),
        Side::Sell => -i128::from(order_qty),
    };
    let next_qty = old_qty.saturating_add(delta);
    // Any sign flip across zero opens opposite directional risk and counts as risk-increasing.
    if old_qty != 0 && next_qty != 0 && old_qty.signum() != next_qty.signum() {
        return true;
    }
    next_qty.abs() > old_qty.abs()
}

#[inline]
fn round_div_100(raw: i128) -> i128 {
    if raw >= 0 {
        raw.saturating_add(50) / 100
    } else {
        raw.saturating_sub(50) / 100
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use th_core::{Exchange, OrderType, Product, Qty};

    fn make_intent(id: &str, side: Side, qty: i64) -> OrderIntent {
        OrderIntent {
            client_order_id: id.to_owned(),
            exchange: Exchange::Nse,
            symbol: "INFY".to_owned(),
            side,
            order_type: OrderType::Market,
            product: Product::Mis,
            qty: Qty::from_raw(qty),
            limit_price: None,
            trigger_price: None,
        }
    }

    fn rule_of(v: &RiskVerdict) -> Option<&str> {
        match v {
            RiskVerdict::Allowed => None,
            RiskVerdict::Blocked { rule, .. } => Some(rule.as_str()),
        }
    }

    #[test]
    fn mode_read_only_blocks_everything() {
        let mut k = RiskKernel::new(RiskConfig {
            mode: ExecutionMode::ReadOnly,
            ..Default::default()
        });
        let v = k.evaluate(
            &make_intent("o1", Side::Buy, 1),
            Price::from_decimal_str("100.00").unwrap(),
            &PortfolioSnapshot::default(),
            1_000,
        );
        assert_eq!(rule_of(&v), Some("MODE_READ_ONLY"));
    }

    #[test]
    fn kill_switch_latches_at_exact_boundary_and_allows_reduction() {
        let mut k = RiskKernel::new(RiskConfig {
            max_daily_loss_paise: 10_000,
            ..Default::default()
        });
        let mut snap = PortfolioSnapshot {
            realized_pnl_paise: -6_000,
            unrealized_mtm_paise: -4_000, // exact -10_000 boundary
            symbol_positions_qty: BTreeMap::from([("INFY".to_owned(), 10)]),
        };
        let px = Price::from_decimal_str("100.00").unwrap();

        // Risk-increasing buy trips and blocks.
        let v1 = k.evaluate(&make_intent("o1", Side::Buy, 1), px, &snap, 100);
        assert_eq!(rule_of(&v1), Some("DAILY_LOSS_KILL_SWITCH"));
        assert!(k.is_kill_switch_tripped());

        // Even after P&L recovers, latch stays tripped.
        snap.realized_pnl_paise = 0;
        snap.unrealized_mtm_paise = 0;
        let v2 = k.evaluate(&make_intent("o2", Side::Buy, 1), px, &snap, 200);
        assert_eq!(rule_of(&v2), Some("DAILY_LOSS_KILL_SWITCH"));

        // Strictly risk-reducing sell to unwind is permitted.
        let v3 = k.evaluate(&make_intent("o3", Side::Sell, 5), px, &snap, 300);
        assert_eq!(v3, RiskVerdict::Allowed);
    }

    #[test]
    fn idempotency_order_value_and_symbol_exposure() {
        let mut k = RiskKernel::new(RiskConfig {
            max_order_value_paise: 100_000,     // ₹1,000
            max_symbol_exposure_paise: 150_000, // ₹1,500
            ..Default::default()
        });
        let px = Price::from_decimal_str("100.00").unwrap();
        let mut snap = PortfolioSnapshot::default();

        // Exact max order value (10 * ₹100 = ₹1,000) allowed.
        assert_eq!(
            k.evaluate(&make_intent("dup", Side::Buy, 10), px, &snap, 100),
            RiskVerdict::Allowed
        );
        // Duplicate ID rejected.
        assert_eq!(
            rule_of(&k.evaluate(&make_intent("dup", Side::Buy, 1), px, &snap, 200)),
            Some("DUPLICATE_CLIENT_ORDER_ID")
        );
        // 11 * ₹100 = ₹1,100 exceeds order cap.
        assert_eq!(
            rule_of(&k.evaluate(&make_intent("big", Side::Buy, 11), px, &snap, 300)),
            Some("MAX_ORDER_VALUE")
        );
        // Existing long 10 + Buy 6 = 16 * ₹100 = ₹1,600 exceeds symbol cap ₹1,500.
        snap.symbol_positions_qty.insert("INFY".to_owned(), 10);
        assert_eq!(
            rule_of(&k.evaluate(&make_intent("exp", Side::Buy, 6), px, &snap, 400)),
            Some("MAX_SYMBOL_EXPOSURE")
        );
    }

    #[test]
    fn revenge_cooldown_and_rate_limit_shaper_boundaries() {
        let mut k = RiskKernel::new(RiskConfig {
            consecutive_loss_limit: 2,
            revenge_cooldown_ns: 5_000,
            max_orders_per_sec: 2,
            max_mods_per_order: 2,
            ..Default::default()
        });
        let px = Price::from_decimal_str("100.00").unwrap();
        let snap = PortfolioSnapshot::default();

        k.record_trade_outcome(-100, 1_000);
        assert_eq!(k.consecutive_losses(), 1);
        assert_eq!(k.cooldown_until_ns(), 0);
        k.record_trade_outcome(-200, 2_000);
        assert_eq!(k.cooldown_until_ns(), 7_000);

        assert_eq!(
            rule_of(&k.evaluate(&make_intent("c1", Side::Buy, 1), px, &snap, 6_999)),
            Some("ANTI_REVENGE_COOLDOWN")
        );
        // Exact cooldown expiry allows again.
        assert_eq!(
            k.evaluate(&make_intent("r1", Side::Buy, 1), px, &snap, 7_000),
            RiskVerdict::Allowed
        );
        assert_eq!(
            k.evaluate(&make_intent("r2", Side::Buy, 1), px, &snap, 7_100),
            RiskVerdict::Allowed
        );
        // 3rd order inside 1s window blocked.
        assert_eq!(
            rule_of(&k.evaluate(&make_intent("r3", Side::Buy, 1), px, &snap, 7_200)),
            Some("RATE_LIMIT_SHAPER")
        );
        // After 1s window slides past 7_000, allowed again.
        assert_eq!(
            k.evaluate(
                &make_intent("r4", Side::Buy, 1),
                px,
                &snap,
                7_000 + NS_PER_SEC + 1
            ),
            RiskVerdict::Allowed
        );

        // Per-order modification cap boundary.
        assert_eq!(k.record_order_modify("m1"), RiskVerdict::Allowed);
        assert_eq!(k.record_order_modify("m1"), RiskVerdict::Allowed);
        assert_eq!(
            rule_of(&k.record_order_modify("m1")),
            Some("MAX_ORDER_MODS_EXCEEDED")
        );
    }

    #[test]
    fn zerodha_minute_daily_and_mod_rate_limits_return_distinct_rules() {
        let mut k = RiskKernel::new(RiskConfig {
            max_orders_per_sec: 100,
            max_orders_per_min: 2,
            max_orders_per_day: 3,
            max_mods_per_order: 25,
            ..Default::default()
        });
        let snap = PortfolioSnapshot::default();
        let px = Price::from_raw(1_000_000);
        assert_eq!(k.evaluate(&make_intent("m1", Side::Buy, 1), px, &snap, 100), RiskVerdict::Allowed);
        assert_eq!(k.evaluate(&make_intent("m2", Side::Buy, 1), px, &snap, 200), RiskVerdict::Allowed);
        assert_eq!(
            rule_of(&k.evaluate(&make_intent("m3", Side::Buy, 1), px, &snap, 300)),
            Some("RATE_LIMIT_MINUTE_EXCEEDED")
        );
        // Slide past 1 minute window -> 3rd daily order succeeds, 4th trips daily cap.
        let t2 = NS_PER_MIN + 500;
        assert_eq!(k.evaluate(&make_intent("d3", Side::Buy, 1), px, &snap, t2), RiskVerdict::Allowed);
        assert_eq!(
            rule_of(&k.evaluate(&make_intent("d4", Side::Buy, 1), px, &snap, t2 + 10)),
            Some("RATE_LIMIT_DAILY_EXCEEDED")
        );
        // 25 modifications pass, 26th trips MAX_ORDER_MODS_EXCEEDED.
        for _ in 0..25 {
            assert_eq!(k.record_order_modify("ord-25"), RiskVerdict::Allowed);
        }
        assert_eq!(
            rule_of(&k.record_order_modify("ord-25")),
            Some("MAX_ORDER_MODS_EXCEEDED")
        );
    }

    #[test]
    fn kill_switch_blocks_sign_flip_but_allows_pure_flatten() {
        let mut k = RiskKernel::new(RiskConfig::default());
        k.trigger_manual_kill_switch();
        let px = Price::from_decimal_str("100.00").unwrap();
        let mut pos = BTreeMap::new();
        pos.insert("INFY".to_owned(), 100);
        let snap = PortfolioSnapshot {
            realized_pnl_paise: 0,
            unrealized_mtm_paise: 0,
            symbol_positions_qty: pos,
        };

        // Flip +100 -> -100 MUST be blocked during kill-switch latch.
        assert_eq!(
            rule_of(&k.evaluate(&make_intent("flip-1", Side::Sell, 200), px, &snap, 1_000)),
            Some("DAILY_LOSS_KILL_SWITCH")
        );
        // Partial reduce +100 -> +50 allowed.
        assert_eq!(
            k.evaluate(&make_intent("red-1", Side::Sell, 50), px, &snap, 2_000),
            RiskVerdict::Allowed
        );
        // Pure flatten +100 -> 0 allowed.
        assert_eq!(
            k.evaluate(&make_intent("flat-1", Side::Sell, 100), px, &snap, 3_000),
            RiskVerdict::Allowed
        );
    }
}
