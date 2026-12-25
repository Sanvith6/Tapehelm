//! Determinism clock and broker-agnostic adapter traits.

use crate::primitives::CoreError;
use crate::types::{ExecutionMode, FillEvent, OrderIntent};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Monotonic or simulated nanosecond clock source.
pub trait Clock: Send + Sync {
    /// Returns the current timestamp in nanoseconds.
    fn now_ns(&self) -> u64;
}

/// Deterministic advancing clock for offline simulation and replay.
#[derive(Debug)]
pub struct SimulatedClock {
    now_ns: AtomicU64,
}

impl SimulatedClock {
    /// Creates a new simulated clock initialized at `start_ns`.
    #[must_use]
    pub const fn new(start_ns: u64) -> Self {
        Self {
            now_ns: AtomicU64::new(start_ns),
        }
    }

    /// Advances the clock by `delta_ns` and returns the new timestamp.
    pub fn advance(&self, delta_ns: u64) -> u64 {
        self.now_ns.fetch_add(delta_ns, Ordering::SeqCst).saturating_add(delta_ns)
    }

    /// Sets the clock directly to `ts_ns`.
    pub fn set(&self, ts_ns: u64) {
        self.now_ns.store(ts_ns, Ordering::SeqCst);
    }
}

impl Clock for SimulatedClock {
    fn now_ns(&self) -> u64 {
        self.now_ns.load(Ordering::SeqCst)
    }
}

/// Wall-clock time source backed by [`SystemTime`].
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ns(&self) -> u64 {
        let elapsed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX)
    }
}

/// Health and session status reported by a [`BrokerAdapter`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrokerHealth {
    /// Whether the underlying broker CLI/transport is reachable and healthy.
    pub ok: bool,
    /// Detected CLI or transport version string, if available.
    pub cli_version: Option<String>,
    /// Whether an authenticated trading session is currently active.
    pub session_active: bool,
}

/// Minimal broker-agnostic adapter contract for Sprint 1A.
pub trait BrokerAdapter {
    /// Probes broker CLI availability and authentication state.
    fn health(&self) -> Result<BrokerHealth, CoreError>;

    /// Executes a non-live dry-run preview of `intent` and returns the broker preview string.
    fn dry_run_order(&self, intent: &OrderIntent) -> Result<String, CoreError>;

    /// Lists executed trades for the current trading day.
    fn list_today_trades(&self) -> Result<Vec<FillEvent>, CoreError>;

    /// Reports the operating safety mode of this adapter.
    fn mode(&self) -> ExecutionMode;
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn simulated_clock_advances_deterministically() {
        let clock = SimulatedClock::new(1_000);
        assert_eq!(clock.now_ns(), 1_000);
        assert_eq!(clock.advance(500), 1_500);
        assert_eq!(clock.now_ns(), 1_500);
        clock.set(9_000);
        assert_eq!(clock.now_ns(), 9_000);
    }

    #[test]
    fn system_clock_returns_nonzero() {
        let clock = SystemClock;
        assert!(clock.now_ns() > 0);
    }
}
