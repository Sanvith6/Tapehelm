//! Encrypted Protocol v2 RPC client, `WalMirror` catch-up sync, and [`RemoteForwarder`]
//! implementation for `tapehelm connect`.

use serde_json::{json, Value};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use th_core::{Event, Price, Qty};
use th_server::{
    parse_kill_switch_marker, EngineState, ExtendedOrderMeta, KillSwitchMarkerEvent,
    PaperOrderParams, RemoteForwarder,
};
use th_sync::{
    PaperOrderDto, ReplayGuard, SyncCipher, SyncRequest, SyncResponse, WalMirror, DIR_C2S, DIR_S2C,
    SESSION_ID_LEN,
};
use th_wal::{decode_event_payload, decode_header, HEADER_LEN, TRAILER_LEN};
use tokio::sync::broadcast;

struct SessionInner {
    cipher: SyncCipher,
    tx_counter: u64,
    rx_guard: ReplayGuard,
    mirror: WalMirror,
}

/// Shared encrypted Protocol v2 RPC session powering both background catch-up
/// and immediate write-forwarding from `tapehelm connect`.
#[derive(Clone)]
pub struct RemoteSyncClient {
    sync_url: String,
    http: reqwest::blocking::Client,
    inner: Arc<Mutex<SessionInner>>,
    local_engine: Arc<Mutex<EngineState>>,
    events_tx: broadcast::Sender<String>,
}

impl RemoteSyncClient {
    /// Initializes a new Protocol v2 session with a fresh CSPRNG 64-bit `session_id`.
    pub fn connect(
        remote_base_url: &str,
        shared_token: &str,
        mirror_path: &Path,
        local_engine: Arc<Mutex<EngineState>>,
        events_tx: broadcast::Sender<String>,
    ) -> Result<Self, String> {
        let mut session_id = [0u8; SESSION_ID_LEN];
        getrandom::getrandom(&mut session_id)
            .map_err(|e| format!("failed to generate 64-bit session_id: {e}"))?;
        let cipher = SyncCipher::from_token(shared_token, session_id)
            .map_err(|e| format!("failed to initialize AEAD v2 cipher: {e}"))?;
        let mirror = WalMirror::open(mirror_path)
            .map_err(|e| format!("failed to open mirror WAL '{}': {e}", mirror_path.display()))?;
        let http = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
            .map_err(|e| format!("failed to build HTTP client: {e}"))?;

        Ok(Self {
            sync_url: format!("{}/rpc/v1/sync", remote_base_url.trim_end_matches('/')),
            http,
            inner: Arc::new(Mutex::new(SessionInner {
                cipher,
                tx_counter: 0,
                rx_guard: ReplayGuard::new(),
                mirror,
            })),
            local_engine,
            events_tx,
        })
    }

    /// Sends one encrypted RPC request and returns the verified response.
    fn call(&self, req: &SyncRequest) -> Result<SyncResponse, String> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| "remote sync session lock poisoned".to_owned())?;
        inner.tx_counter = inner.tx_counter.saturating_add(1);
        let counter = inner.tx_counter;
        let pt = serde_json::to_vec(req).map_err(|e| format!("encode error: {e}"))?;
        let frame = inner
            .cipher
            .seal(DIR_C2S, counter, &pt)
            .map_err(|e| format!("seal error: {e}"))?;
        let resp = self
            .http
            .post(&self.sync_url)
            .header("Content-Type", "application/octet-stream")
            .body(frame)
            .send()
            .map_err(|e| format!("RPC transport error ({}): {e}", self.sync_url))?;
        if !resp.status().is_success() {
            return Err(format!("RPC server returned HTTP {}", resp.status()));
        }
        let bytes = resp
            .bytes()
            .map_err(|e| format!("RPC read error: {e}"))?;
        let dec = {
            let SessionInner {
                ref cipher,
                ref mut rx_guard,
                ..
            } = *inner;
            cipher
                .open(DIR_S2C, &bytes, rx_guard)
                .map_err(|e| format!("AEAD verify/decrypt failed: {e}"))?
        };
        serde_json::from_slice::<SyncResponse>(&dec).map_err(|e| format!("RPC decode error: {e}"))
    }

    /// Pulls any missing WAL frames from the remote daemon into `mirror.wal` and local state.
    pub fn catch_up_once(&self) -> Result<usize, String> {
        let after_seq_id = self
            .inner
            .lock()
            .map_err(|_| "remote sync session lock poisoned".to_owned())?
            .mirror
            .last_seen_seq_id();
        match self.call(&SyncRequest::CatchUp {
            after_seq_id,
            max_frames: 256,
        })? {
            SyncResponse::WalBatch { raw_frames, .. } => {
                let applied = self
                    .inner
                    .lock()
                    .map_err(|_| "remote sync session lock poisoned".to_owned())?
                    .mirror
                    .apply_batch(&raw_frames)
                    .map_err(|e| format!("mirror WAL apply failed: {e}"))?;
                if let Ok(mut g) = self.local_engine.lock() {
                    for raw in &raw_frames {
                        if raw.len() >= HEADER_LEN + TRAILER_LEN {
                            if let Ok(hdr_arr) = raw[..HEADER_LEN].try_into() {
                                let hdr = decode_header(&hdr_arr);
                                let body_end = HEADER_LEN + hdr.payload_len as usize;
                                if body_end <= raw.len() {
                                    match decode_event_payload(
                                        hdr.kind,
                                        &raw[HEADER_LEN..body_end],
                                    ) {
                                        Ok(Event::Tick(tick)) => {
                                            let existing_sym = g
                                                .token_symbols
                                                .get(&tick.instrument_token)
                                                .cloned();
                                            g.ingest_tick(existing_sym.as_deref(), tick);
                                        }
                                        Ok(Event::SessionMarker { note }) => {
                                            match parse_kill_switch_marker(&note) {
                                                Some(KillSwitchMarkerEvent::Latched {
                                                    reason,
                                                    latched_at_utc_ms,
                                                }) => {
                                                    g.risk.trigger_manual_kill_switch();
                                                    g.kill_switch_reason = Some(reason);
                                                    g.kill_switch_latched_at_ms = latched_at_utc_ms;
                                                }
                                                Some(KillSwitchMarkerEvent::Reset) => {
                                                    g.risk.reset_manual_kill_switch();
                                                    g.kill_switch_reason = None;
                                                    g.kill_switch_latched_at_ms = None;
                                                }
                                                None => {}
                                            }
                                        }
                                        _ => {}
                                    }
                                }
                            }
                        }
                    }
                }
                if applied > 0 {
                    let _ = self
                        .events_tx
                        .send(json!({ "type": "Tick", "synced": applied }).to_string());
                }
                Ok(applied)
            }
            SyncResponse::Error { code, message } => {
                Err(format!("remote RPC error {code}: {message}"))
            }
            other => Err(format!("unexpected RPC response variant: {other:?}")),
        }
    }

    fn parse_order_result(resp: SyncResponse) -> Result<Value, String> {
        match resp {
            SyncResponse::OrderResult {
                verdict_allowed,
                rule,
                message,
                ..
            } => {
                if let Ok(val) = serde_json::from_str::<Value>(&message) {
                    return Ok(val);
                }
                if !verdict_allowed && rule.as_deref() == Some("ENGINE_ERROR") {
                    return Err(message);
                }
                Ok(json!({
                    "status": if verdict_allowed { "ok" } else { "blocked" },
                    "rule": rule,
                    "message": message
                }))
            }
            SyncResponse::Error { code, message } => {
                Err(format!("remote RPC error {code}: {message}"))
            }
            other => Err(format!("unexpected RPC response variant: {other:?}")),
        }
    }
}

impl RemoteForwarder for RemoteSyncClient {
    fn submit_order(
        &self,
        params: &PaperOrderParams,
        meta: &ExtendedOrderMeta,
    ) -> Result<Value, String> {
        let dto = PaperOrderDto {
            exchange: params.exchange.clone(),
            symbol: params.symbol.clone(),
            side: params.side,
            order_type: params.order_type,
            product: params.product,
            qty: params.qty,
            limit_price: params.limit_price,
            trigger_price: meta.trigger_price,
            trailing_offset: meta.trailing_offset,
            order_type_label: meta.order_type_label.clone(),
            note: meta.note.clone(),
            client_order_id: params.client_order_id.clone(),
        };
        let resp = self.call(&SyncRequest::SubmitPaperOrder(dto))?;
        let val = Self::parse_order_result(resp)?;
        let _ = self.catch_up_once();
        Ok(val)
    }

    fn cancel_order(&self, order_id: &str) -> Result<Value, String> {
        let resp = self.call(&SyncRequest::CancelPaperOrder {
            order_id: order_id.to_owned(),
        })?;
        let val = Self::parse_order_result(resp)?;
        let _ = self.catch_up_once();
        Ok(val)
    }

    fn modify_order(
        &self,
        order_id: &str,
        qty: Option<Qty>,
        limit_price: Option<Price>,
        trigger_price: Option<Price>,
    ) -> Result<Value, String> {
        let to_paise = |p: Price| -> i64 { p.raw() / 100 };
        let resp = self.call(&SyncRequest::ModifyPaperOrder {
            order_id: order_id.to_owned(),
            qty: qty.map(Qty::raw),
            limit_price_paise: limit_price.map(to_paise),
            trigger_price_paise: trigger_price.map(to_paise),
        })?;
        let val = Self::parse_order_result(resp)?;
        let _ = self.catch_up_once();
        Ok(val)
    }

    fn trip_kill_switch(&self) -> Result<(), String> {
        let resp = self.call(&SyncRequest::TripKillSwitch)?;
        let _ = Self::parse_order_result(resp)?;
        if let Ok(mut g) = self.local_engine.lock() {
            g.risk.trigger_manual_kill_switch();
        }
        let _ = self.catch_up_once();
        Ok(())
    }
}
