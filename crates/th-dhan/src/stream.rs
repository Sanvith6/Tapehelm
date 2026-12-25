//! Supervised read-only DhanHQ v2 depth/quote market-feed streamer.
//!
//! Respects [`DhanRatePacer`] (`DhanBucket::Quote` = 1 req/s), uses strictly read-only
//! `GET /marketfeed/quote` (NEVER `POST /orders`), parses 5-level depth into zero-float
//! [`L2Tick`]s over a bounded channel, and stops cleanly on shutdown without hanging.

use crate::{parse_json_price, DhanAdapter, DhanBucket, DhanError};
use serde_json::Value;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use th_core::{DepthLevel, InstrumentToken, L2Tick, Price, Qty};

/// Lock-free stop handle allowing signal tasks to unblock [`DhanStreamHandle::recv_tick`].
#[derive(Clone)]
pub struct DhanStreamKiller {
    stop: Arc<AtomicBool>,
}

impl DhanStreamKiller {
    /// Signals the background poller thread to exit cleanly.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// Supervised bounded-channel DhanHQ v2 quote/depth stream handle.
pub struct DhanStreamHandle {
    rx: Receiver<L2Tick>,
    stop: Arc<AtomicBool>,
    dropped_ticks: Arc<AtomicU64>,
    thread: Option<JoinHandle<()>>,
}

impl DhanStreamHandle {
    /// Spawns a supervised background poller reading `GET /marketfeed/quote` strictly read-only.
    pub fn spawn(
        adapter: DhanAdapter,
        symbols: &[String],
        capacity: usize,
    ) -> Result<Self, DhanError> {
        if symbols.is_empty() {
            return Err(DhanError::Parse(
                "at least one symbol is required for DhanHQ stream".to_owned(),
            ));
        }
        let (tx, rx): (SyncSender<L2Tick>, Receiver<L2Tick>) = mpsc::sync_channel(capacity.max(1));
        let stop = Arc::new(AtomicBool::new(false));
        let dropped_ticks = Arc::new(AtomicU64::new(0));
        let stop_bg = Arc::clone(&stop);
        let dropped_bg = Arc::clone(&dropped_ticks);
        let syms = symbols.to_vec();

        let thread = thread::spawn(move || {
            let query = syms.join(",");
            let path = format!("/marketfeed/quote?instruments={query}");
            while !stop_bg.load(Ordering::Relaxed) {
                match adapter.get_json(&path, DhanBucket::Quote) {
                    Ok(payload) => {
                        let ticks = parse_dhan_depth_payload(&payload);
                        for tick in ticks {
                            match tx.try_send(tick) {
                                Ok(()) => {}
                                Err(TrySendError::Full(_)) => {
                                    dropped_bg.fetch_add(1, Ordering::Relaxed);
                                }
                                Err(TrySendError::Disconnected(_)) => {
                                    stop_bg.store(true, Ordering::Relaxed);
                                    return;
                                }
                            }
                        }
                    }
                    Err(e) => {
                        eprintln!("dhan stream error: {e}");
                        // Short sleep so we exit promptly on stop().
                        for _ in 0..10 {
                            if stop_bg.load(Ordering::Relaxed) {
                                return;
                            }
                            thread::sleep(Duration::from_millis(50));
                        }
                    }
                }
            }
        });

        Ok(Self {
            rx,
            stop,
            dropped_ticks,
            thread: Some(thread),
        })
    }

    /// Returns a cloneable killer handle that stops the poller immediately.
    #[must_use]
    pub fn kill_handle(&self) -> DhanStreamKiller {
        DhanStreamKiller {
            stop: Arc::clone(&self.stop),
        }
    }

    /// Receives the next parsed [`L2Tick`], or `None` once stopped.
    pub fn recv_tick(&self) -> Option<L2Tick> {
        self.rx.recv().ok()
    }

    /// Number of ticks dropped due to downstream backpressure.
    #[must_use]
    pub fn dropped_ticks(&self) -> u64 {
        self.dropped_ticks.load(Ordering::Relaxed)
    }

    /// Signals stop and joins the background polling thread cleanly.
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(jh) = self.thread.take() {
            let _ = jh.join();
        }
    }
}

impl Drop for DhanStreamHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Parses a DhanHQ v2 depth/quote JSON response into zero-float [`L2Tick`]s.
///
/// Accepts either `{ "data": [ ... ] }`, `{ "data": { "<seg>": { "<id>": { ... } } } }`,
/// or a single quote object `{ "security_id" / "instrument_token", "last_price", "depth": ... }`.
#[must_use]
pub fn parse_dhan_depth_payload(val: &Value) -> Vec<L2Tick> {
    let mut out = Vec::new();
    let now_ns = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX));

    if let Some(data) = val.get("data") {
        if let Some(arr) = data.as_array() {
            for item in arr {
                if let Some(t) = parse_single_quote(item, now_ns) {
                    out.push(t);
                }
            }
            return out;
        }
        if let Some(map) = data.as_object() {
            for (_seg, seg_val) in map {
                if let Some(inner_map) = seg_val.as_object() {
                    for (id_key, q) in inner_map {
                        if let Some(mut t) = parse_single_quote(q, now_ns) {
                            if t.instrument_token.0 == 0 {
                                if let Ok(id) = id_key.parse::<u32>() {
                                    t.instrument_token = InstrumentToken(id);
                                }
                            }
                            out.push(t);
                        }
                    }
                } else if let Some(t) = parse_single_quote(seg_val, now_ns) {
                    out.push(t);
                }
            }
            return out;
        }
    }

    if let Some(t) = parse_single_quote(val, now_ns) {
        out.push(t);
    }
    out
}

fn parse_single_quote(obj: &Value, fallback_ts_ns: u64) -> Option<L2Tick> {
    let ltp_val = obj.get("last_price").or_else(|| obj.get("ltp"))?;
    let last_price = parse_json_price(ltp_val).ok()?;
    let token = obj
        .get("instrument_token")
        .or_else(|| obj.get("security_id"))
        .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
        .and_then(|u| u32::try_from(u).ok())
        .unwrap_or(0);
    let ts_ns = obj
        .get("ts_ns")
        .and_then(Value::as_u64)
        .unwrap_or(fallback_ts_ns);
    let last_qty = obj
        .get("last_quantity")
        .or_else(|| obj.get("last_qty"))
        .and_then(Value::as_i64)
        .map_or(Qty::ZERO, Qty::from_raw);
    let volume = obj.get("volume").and_then(Value::as_u64).unwrap_or(0);
    let oi = obj.get("oi").and_then(Value::as_u64).unwrap_or(0);

    let bids = parse_depth_side(obj.pointer("/depth/buy"), last_price);
    let asks = parse_depth_side(obj.pointer("/depth/sell"), last_price);

    Some(L2Tick {
        instrument_token: InstrumentToken(token),
        ts_ns,
        last_price,
        last_qty,
        volume,
        oi,
        bids,
        asks,
    })
}

fn parse_depth_side(arr_opt: Option<&Value>, fallback_price: Price) -> [DepthLevel; 5] {
    let mut levels = [DepthLevel::default(); 5];
    let Some(arr) = arr_opt.and_then(Value::as_array) else {
        levels[0] = DepthLevel {
            price: fallback_price,
            quantity: Qty::from_raw(1),
            orders: 1,
        };
        return levels;
    };
    for (idx, item) in arr.iter().take(5).enumerate() {
        let price = item
            .get("price")
            .and_then(|v| parse_json_price(v).ok())
            .unwrap_or(Price::ZERO);
        let quantity = item
            .get("quantity")
            .and_then(Value::as_i64)
            .map_or(Qty::ZERO, Qty::from_raw);
        let orders = item
            .get("orders")
            .and_then(Value::as_u64)
            .and_then(|u| u32::try_from(u).ok())
            .unwrap_or(0);
        levels[idx] = DepthLevel {
            price,
            quantity,
            orders,
        };
    }
    levels
}
