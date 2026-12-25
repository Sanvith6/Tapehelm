//! Bundled offline deterministic stress scenarios and fault events.

use crate::prng::SplitMix64;
use th_book::Segment;
use th_core::{
    DepthLevel, Exchange, InstrumentToken, L2Tick, OrderIntent, OrderType, Price, Product, Qty,
    Side,
};

/// Default instrument token used by synthetic stress scenarios.
pub const DEFAULT_TOKEN: InstrumentToken = InstrumentToken(408_065);
/// Default trading symbol used by synthetic stress scenarios.
pub const DEFAULT_SYMBOL: &str = "NIFTY26DECCE";

/// Deterministic injected broker/feed fault events.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FaultEvent {
    /// Simulated HTTP 429 rate-limit burst requiring backoff.
    Http429 {
        /// Suggested retry backoff duration in milliseconds.
        retry_after_ms: u64,
    },
    /// Simulated broker `TokenException` / expired session error.
    TokenException {
        /// Diagnostic message.
        message: String,
    },
    /// Simulated WebSocket feed blackout advancing the simulated clock without ticks.
    WsBlackout {
        /// Gap duration in nanoseconds.
        duration_ns: u64,
    },
    /// Simulated cancel race arriving after partial fill.
    CancelRace {
        /// Target client order identifier.
        client_order_id: String,
    },
}

/// Single step in a deterministic chaos replay tape.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChaosStep {
    /// Deliver an L2 market depth tick.
    Tick(L2Tick),
    /// Submit an order intent through the risk kernel and matcher.
    Order {
        /// Target instrument token.
        token: InstrumentToken,
        /// Order intent payload.
        intent: OrderIntent,
        /// Fee calculation segment.
        segment: Segment,
    },
    /// Inject a fault event into the sequencer.
    Fault(FaultEvent),
}

/// Bundled offline stress test scenarios.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChaosScenario {
    /// Rapid directional option premium spike + widening spread + thinning L2 depth.
    ExpiryGammaSpike,
    /// Burst of HTTP 429 and TokenException faults mid-order flow (including duplicate IDs).
    RateLimit429Storm,
    /// 12-second simulated WS blackout followed by partial-fill-then-cancel race on thin depth.
    WsBlackoutPartialRace,
}

impl ChaosScenario {
    /// Generates a deterministic sequence of [`ChaosStep`] events from `seed`.
    #[must_use]
    pub fn generate(self, seed: u64, start_ns: u64) -> Vec<ChaosStep> {
        let mut rng = SplitMix64::new(seed);
        match self {
            Self::ExpiryGammaSpike => gen_expiry_gamma_spike(&mut rng, start_ns),
            Self::RateLimit429Storm => gen_rate_limit_429_storm(&mut rng, start_ns),
            Self::WsBlackoutPartialRace => gen_ws_blackout_partial_race(&mut rng, start_ns),
        }
    }
}

fn build_tick(
    token: InstrumentToken,
    ts_ns: u64,
    mid_raw: i64,
    half_spread_raw: i64,
    step_raw: i64,
    base_qty: i64,
    volume: u64,
) -> L2Tick {
    let mut bids = [DepthLevel::default(); 5];
    let mut asks = [DepthLevel::default(); 5];
    for i in 0..5usize {
        let idx = i as i64;
        let qty = (base_qty - idx * (base_qty / 6)).max(1);
        bids[i] = DepthLevel {
            price: Price::from_raw((mid_raw - half_spread_raw - idx * step_raw).max(100)),
            quantity: Qty::from_raw(qty),
            orders: (5 - i) as u32,
        };
        asks[i] = DepthLevel {
            price: Price::from_raw((mid_raw + half_spread_raw + idx * step_raw).max(200)),
            quantity: Qty::from_raw(qty),
            orders: (5 - i) as u32,
        };
    }
    L2Tick {
        instrument_token: token,
        ts_ns,
        last_price: Price::from_raw(mid_raw.max(100)),
        last_qty: Qty::from_raw(10),
        volume,
        oi: 50_000,
        bids,
        asks,
    }
}

fn make_order(id: String, side: Side, order_type: OrderType, qty: i64, limit: Option<i64>) -> ChaosStep {
    ChaosStep::Order {
        token: DEFAULT_TOKEN,
        intent: OrderIntent {
            client_order_id: id,
            exchange: Exchange::Nfo,
            symbol: DEFAULT_SYMBOL.to_owned(),
            side,
            order_type,
            product: Product::Nrml,
            qty: Qty::from_raw(qty),
            limit_price: limit.map(Price::from_raw),
            trigger_price: None,
        },
        segment: Segment::FnoOptions,
    }
}

fn gen_expiry_gamma_spike(rng: &mut SplitMix64, start_ns: u64) -> Vec<ChaosStep> {
    let mut steps = Vec::with_capacity(48);
    let mut mid_raw = 1_200_000_i64; // ₹120.00
    let mut ts = start_ns;
    for i in 0..30u64 {
        let spike = if (10..22).contains(&i) {
            rng.next_range_i64(40_000, 120_000)
        } else {
            rng.next_range_i64(-15_000, 15_000)
        };
        mid_raw = (mid_raw + spike).max(10_000);
        let spread = if (10..22).contains(&i) { 15_000 } else { 2_500 };
        let depth = if (10..22).contains(&i) { 15 } else { 150 };
        ts += 50_000_000;
        steps.push(ChaosStep::Tick(build_tick(
            DEFAULT_TOKEN,
            ts,
            mid_raw,
            spread,
            5_000,
            depth,
            100_000 + i * 500,
        )));
        if i == 5 || i == 12 || i == 18 || i == 25 {
            let side = if i < 20 { Side::Buy } else { Side::Sell };
            steps.push(make_order(format!("gamma-{i}"), side, OrderType::Market, 25, None));
        }
    }
    steps
}

fn gen_rate_limit_429_storm(rng: &mut SplitMix64, start_ns: u64) -> Vec<ChaosStep> {
    let mut steps = Vec::with_capacity(40);
    let mut ts = start_ns;
    let base_mid = 1_500_000_i64;
    for i in 0..10u64 {
        ts += 20_000_000;
        let jitter = rng.next_range_i64(-5_000, 5_000);
        steps.push(ChaosStep::Tick(build_tick(
            DEFAULT_TOKEN,
            ts,
            base_mid + jitter,
            2_500,
            2_500,
            200,
            50_000 + i * 100,
        )));
        if i == 3 {
            steps.push(ChaosStep::Fault(FaultEvent::Http429 {
                retry_after_ms: 1_000,
            }));
        }
        if i == 6 {
            steps.push(ChaosStep::Fault(FaultEvent::TokenException {
                message: "simulated expired access_token".to_owned(),
            }));
        }
        // Intentionally submit a duplicate client_order_id on i==4 to prove idempotency.
        let oid = if i == 4 {
            "storm-2".to_owned()
        } else {
            format!("storm-{i}")
        };
        steps.push(make_order(oid, Side::Buy, OrderType::Market, 5, None));
    }
    steps
}

fn gen_ws_blackout_partial_race(rng: &mut SplitMix64, start_ns: u64) -> Vec<ChaosStep> {
    let mut steps = Vec::new();
    let mut ts = start_ns;
    let mut mid = 2_000_000_i64;

    for i in 0..5u64 {
        ts += 100_000_000;
        mid += rng.next_range_i64(-10_000, 10_000);
        steps.push(ChaosStep::Tick(build_tick(
            DEFAULT_TOKEN,
            ts,
            mid,
            2_000,
            5_000,
            100,
            10_000 + i * 50,
        )));
    }

    // 12-second simulated WebSocket blackout.
    steps.push(ChaosStep::Fault(FaultEvent::WsBlackout {
        duration_ns: 12_000_000_000,
    }));
    ts += 12_000_000_000;

    // Post-blackout thin book: total depth across 5 levels is much less than order qty 80.
    steps.push(ChaosStep::Tick(build_tick(
        DEFAULT_TOKEN,
        ts,
        mid + 80_000,
        10_000,
        10_000,
        10,
        20_000,
    )));
    // Limit buy at best ask + 20_000 (fills only top 3 thin levels, leaves remainder open).
    steps.push(make_order(
        "race-1".to_owned(),
        Side::Buy,
        OrderType::Limit,
        80,
        Some(mid + 110_000),
    ));
    // Cancel race arrives immediately for the partially filled remainder.
    steps.push(ChaosStep::Fault(FaultEvent::CancelRace {
        client_order_id: "race-1".to_owned(),
    }));

    steps
}
