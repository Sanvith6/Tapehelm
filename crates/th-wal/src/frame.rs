//! Little-endian binary frame codec with trailing CRC32 for `th-wal`.
//!
//! Frame layout (all integers little-endian):
//!
//! | Offset | Size | Field |
//! |--------|------|-------|
//! | `0..4` | 4 | `magic` = `*b"THWL"` |
//! | `4` | 1 | `version` = `1` |
//! | `5` | 1 | `kind` (`Event` discriminator: `1..=7`) |
//! | `6..14` | 8 | `seq_id: u64` (strictly monotonic, starting at `1`) |
//! | `14..22` | 8 | `ts_ns: u64` |
//! | `22..26` | 4 | `payload_len: u32` (`N`, capped at [`MAX_PAYLOAD_LEN`]) |
//! | `26..26+N` | `N` | `payload` (compact deterministic LE binary encoding of [`Event`]) |
//! | `26+N..30+N` | 4 | `crc32: u32` (IEEE CRC-32 over `[0..26+N]`) |

use th_core::{
    DepthLevel, Event, Exchange, FillEvent, InstrumentToken, L2Tick, OrderIntent, OrderType, Price,
    Product, Qty, RiskVerdict, Side,
};
use thiserror::Error;

/// 4-byte magic prefix identifying a Tapehelm WAL frame.
pub const FRAME_MAGIC: [u8; 4] = *b"THWL";

/// Current binary WAL frame format version.
pub const FRAME_VERSION: u8 = 1;

/// Fixed header byte length before payload bytes (`4 + 1 + 1 + 8 + 8 + 4`).
pub const HEADER_LEN: usize = 26;

/// Trailing CRC32 checksum byte length after payload bytes.
pub const TRAILER_LEN: usize = 4;

/// Maximum accepted frame payload size (16 MiB) to guard against corrupt lengths.
pub const MAX_PAYLOAD_LEN: usize = 16 * 1024 * 1024;

/// Deterministic event variant discriminator stored in header byte `5`.
pub const KIND_TICK: u8 = 1;
/// Discriminator for [`Event::OrderSubmitted`].
pub const KIND_ORDER_SUBMITTED: u8 = 2;
/// Discriminator for [`Event::RiskEvaluated`].
pub const KIND_RISK_EVALUATED: u8 = 3;
/// Discriminator for [`Event::OrderFilled`].
pub const KIND_ORDER_FILLED: u8 = 4;
/// Discriminator for [`Event::OrderCancelled`].
pub const KIND_ORDER_CANCELLED: u8 = 5;
/// Discriminator for [`Event::SessionMarker`].
pub const KIND_SESSION_MARKER: u8 = 6;
/// Discriminator for [`Event::Checkpoint`].
pub const KIND_CHECKPOINT: u8 = 7;

/// Errors returned by WAL frame encoding, decoding, recovery, and replay.
#[derive(Debug, Error)]
pub enum WalError {
    /// Underlying filesystem I/O error.
    #[error("wal io error: {0}")]
    Io(#[from] std::io::Error),
    /// Binary payload encoding or decoding error.
    #[error("wal codec error: {0}")]
    Codec(String),
    /// Payload or string length exceeded configured limit.
    #[error("payload length {len} exceeds maximum {max}")]
    PayloadTooLarge {
        /// Actual or declared payload length.
        len: usize,
        /// Configured upper bound.
        max: usize,
    },
    /// Non-final or complete frame failed magic, version, sequence, CRC32, or decode validation.
    #[error("mid-stream corruption at offset {offset} (seq {seq_id:?}): {reason}")]
    MidStreamCorruption {
        /// Byte offset of the corrupted frame start.
        offset: u64,
        /// Sequence number read from the header, if available.
        seq_id: Option<u64>,
        /// Specific integrity failure reason.
        reason: String,
    },
    /// Truncated frame encountered during strict (non-recovering) replay.
    #[error("truncated frame at offset {offset}: remaining {remaining} bytes")]
    TruncatedFrame {
        /// Byte offset where the truncated frame begins.
        offset: u64,
        /// Number of incomplete trailing bytes present.
        remaining: usize,
    },
    /// Invalid sync policy configuration.
    #[error("invalid sync policy: {0}")]
    InvalidConfig(&'static str),
}

/// Decoded WAL record header paired with its event payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalRecord {
    /// Monotonic frame sequence number (starts at `1`).
    pub seq_id: u64,
    /// Frame timestamp in nanoseconds.
    pub ts_ns: u64,
    /// Event kind discriminator byte.
    pub kind: u8,
    /// Decoded domain event.
    pub event: Event,
}

/// Parsed raw 26-byte frame header fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameHeader {
    /// Magic prefix (`*b"THWL"`).
    pub magic: [u8; 4],
    /// Format version (`1`).
    pub version: u8,
    /// Event variant discriminator (`1..=7`).
    pub kind: u8,
    /// Monotonic sequence number.
    pub seq_id: u64,
    /// Frame timestamp in nanoseconds.
    pub ts_ns: u64,
    /// Payload length in bytes.
    pub payload_len: u32,
}

/// Returns the deterministic `kind` discriminator for `event`.
#[must_use]
pub const fn event_kind(event: &Event) -> u8 {
    match event {
        Event::Tick(_) => KIND_TICK,
        Event::OrderSubmitted(_) => KIND_ORDER_SUBMITTED,
        Event::RiskEvaluated { .. } => KIND_RISK_EVALUATED,
        Event::OrderFilled(_) => KIND_ORDER_FILLED,
        Event::OrderCancelled { .. } => KIND_ORDER_CANCELLED,
        Event::SessionMarker { .. } => KIND_SESSION_MARKER,
        Event::Checkpoint { .. } => KIND_CHECKPOINT,
    }
}

/// Encodes an [`Event`] into a complete little-endian binary WAL frame inside `out`
/// (clearing `out` first so callers can reuse buffers without per-frame allocation).
pub fn encode_frame_into(
    seq_id: u64,
    ts_ns: u64,
    event: &Event,
    out: &mut Vec<u8>,
) -> Result<(), WalError> {
    out.clear();
    out.resize(HEADER_LEN, 0);

    encode_event_payload(event, out)?;
    let payload_len = out.len() - HEADER_LEN;
    if payload_len > MAX_PAYLOAD_LEN {
        return Err(WalError::PayloadTooLarge {
            len: payload_len,
            max: MAX_PAYLOAD_LEN,
        });
    }
    let payload_len_u32 = u32::try_from(payload_len).map_err(|_| WalError::PayloadTooLarge {
        len: payload_len,
        max: MAX_PAYLOAD_LEN,
    })?;

    out[0..4].copy_from_slice(&FRAME_MAGIC);
    out[4] = FRAME_VERSION;
    out[5] = event_kind(event);
    out[6..14].copy_from_slice(&seq_id.to_le_bytes());
    out[14..22].copy_from_slice(&ts_ns.to_le_bytes());
    out[22..26].copy_from_slice(&payload_len_u32.to_le_bytes());

    let crc = crc32fast::hash(out);
    out.extend_from_slice(&crc.to_le_bytes());
    Ok(())
}

/// Allocates and returns a complete encoded WAL frame.
pub fn encode_frame(seq_id: u64, ts_ns: u64, event: &Event) -> Result<Vec<u8>, WalError> {
    let mut out = Vec::with_capacity(HEADER_LEN + 256 + TRAILER_LEN);
    encode_frame_into(seq_id, ts_ns, event, &mut out)?;
    Ok(out)
}

/// Decodes a fixed-size 26-byte frame header from `buf`.
#[must_use]
pub fn decode_header(buf: &[u8; HEADER_LEN]) -> FrameHeader {
    let magic = [buf[0], buf[1], buf[2], buf[3]];
    let version = buf[4];
    let kind = buf[5];
    let seq_id = u64::from_le_bytes([
        buf[6], buf[7], buf[8], buf[9], buf[10], buf[11], buf[12], buf[13],
    ]);
    let ts_ns = u64::from_le_bytes([
        buf[14], buf[15], buf[16], buf[17], buf[18], buf[19], buf[20], buf[21],
    ]);
    let payload_len = u32::from_le_bytes([buf[22], buf[23], buf[24], buf[25]]);
    FrameHeader {
        magic,
        version,
        kind,
        seq_id,
        ts_ns,
        payload_len,
    }
}

/// Decodes a 4-byte little-endian CRC32 trailer.
#[must_use]
pub fn decode_crc32(buf: &[u8; TRAILER_LEN]) -> u32 {
    u32::from_le_bytes(*buf)
}

/// Decodes a compact binary payload according to the header `kind` discriminator.
pub fn decode_event_payload(kind: u8, payload: &[u8]) -> Result<Event, WalError> {
    let mut r = Reader::new(payload);
    let event = match kind {
        KIND_TICK => Event::Tick(read_l2_tick(&mut r)?),
        KIND_ORDER_SUBMITTED => Event::OrderSubmitted(OrderIntent {
            client_order_id: r.read_string()?,
            exchange: decode_exchange(r.read_u8()?)?,
            symbol: r.read_string()?,
            side: decode_side(r.read_u8()?)?,
            order_type: decode_order_type(r.read_u8()?)?,
            product: decode_product(r.read_u8()?)?,
            qty: Qty::from_raw(r.read_i64()?),
            limit_price: r.read_opt_price()?,
            trigger_price: r.read_opt_price()?,
        }),
        KIND_RISK_EVALUATED => {
            let client_order_id = r.read_string()?;
            let verdict = match r.read_u8()? {
                0 => RiskVerdict::Allowed,
                1 => RiskVerdict::Blocked {
                    rule: r.read_string()?,
                    reason: r.read_string()?,
                },
                other => return Err(WalError::Codec(format!("unknown risk verdict tag {other}"))),
            };
            Event::RiskEvaluated {
                client_order_id,
                verdict,
            }
        }
        KIND_ORDER_FILLED => Event::OrderFilled(FillEvent {
            order_id: r.read_string()?,
            client_order_id: r.read_string()?,
            fill_price: Price::from_raw(r.read_i64()?),
            fill_qty: Qty::from_raw(r.read_i64()?),
            fee_paise: r.read_i64()?,
            is_partial: r.read_bool()?,
        }),
        KIND_ORDER_CANCELLED => Event::OrderCancelled {
            client_order_id: r.read_string()?,
            reason: r.read_string()?,
        },
        KIND_SESSION_MARKER => Event::SessionMarker {
            note: r.read_string()?,
        },
        KIND_CHECKPOINT => Event::Checkpoint {
            state_hash: r.read_bytes::<32>()?,
        },
        other => return Err(WalError::Codec(format!("unknown event kind {other}"))),
    };
    if !r.is_empty() {
        return Err(WalError::Codec(format!(
            "trailing unconsumed payload bytes: {}",
            r.remaining()
        )));
    }
    Ok(event)
}

fn encode_event_payload(event: &Event, out: &mut Vec<u8>) -> Result<(), WalError> {
    match event {
        Event::Tick(t) => write_l2_tick(t, out),
        Event::OrderSubmitted(o) => {
            write_string(&o.client_order_id, out)?;
            out.push(encode_exchange(o.exchange));
            write_string(&o.symbol, out)?;
            out.push(encode_side(o.side));
            out.push(encode_order_type(o.order_type));
            out.push(encode_product(o.product));
            out.extend_from_slice(&o.qty.raw().to_le_bytes());
            write_opt_price(o.limit_price, out);
            write_opt_price(o.trigger_price, out);
        }
        Event::RiskEvaluated {
            client_order_id,
            verdict,
        } => {
            write_string(client_order_id, out)?;
            match verdict {
                RiskVerdict::Allowed => out.push(0),
                RiskVerdict::Blocked { rule, reason } => {
                    out.push(1);
                    write_string(rule, out)?;
                    write_string(reason, out)?;
                }
            }
        }
        Event::OrderFilled(f) => {
            write_string(&f.order_id, out)?;
            write_string(&f.client_order_id, out)?;
            out.extend_from_slice(&f.fill_price.raw().to_le_bytes());
            out.extend_from_slice(&f.fill_qty.raw().to_le_bytes());
            out.extend_from_slice(&f.fee_paise.to_le_bytes());
            out.push(u8::from(f.is_partial));
        }
        Event::OrderCancelled {
            client_order_id,
            reason,
        } => {
            write_string(client_order_id, out)?;
            write_string(reason, out)?;
        }
        Event::SessionMarker { note } => write_string(note, out)?,
        Event::Checkpoint { state_hash } => out.extend_from_slice(state_hash),
    }
    Ok(())
}

#[inline]
fn write_l2_tick(t: &L2Tick, out: &mut Vec<u8>) {
    out.reserve(4 + 8 + 8 + 8 + 8 + 8 + 10 * 20);
    out.extend_from_slice(&t.instrument_token.0.to_le_bytes());
    out.extend_from_slice(&t.ts_ns.to_le_bytes());
    out.extend_from_slice(&t.last_price.raw().to_le_bytes());
    out.extend_from_slice(&t.last_qty.raw().to_le_bytes());
    out.extend_from_slice(&t.volume.to_le_bytes());
    out.extend_from_slice(&t.oi.to_le_bytes());
    for lvl in t.bids {
        write_depth(lvl, out);
    }
    for lvl in t.asks {
        write_depth(lvl, out);
    }
}

#[inline]
fn write_depth(lvl: DepthLevel, out: &mut Vec<u8>) {
    out.extend_from_slice(&lvl.price.raw().to_le_bytes());
    out.extend_from_slice(&lvl.quantity.raw().to_le_bytes());
    out.extend_from_slice(&lvl.orders.to_le_bytes());
}

#[inline]
fn read_l2_tick(r: &mut Reader<'_>) -> Result<L2Tick, WalError> {
    let instrument_token = InstrumentToken(r.read_u32()?);
    let ts_ns = r.read_u64()?;
    let last_price = Price::from_raw(r.read_i64()?);
    let last_qty = Qty::from_raw(r.read_i64()?);
    let volume = r.read_u64()?;
    let oi = r.read_u64()?;
    let mut bids = [DepthLevel::default(); 5];
    for slot in &mut bids {
        *slot = read_depth(r)?;
    }
    let mut asks = [DepthLevel::default(); 5];
    for slot in &mut asks {
        *slot = read_depth(r)?;
    }
    Ok(L2Tick {
        instrument_token,
        ts_ns,
        last_price,
        last_qty,
        volume,
        oi,
        bids,
        asks,
    })
}

#[inline]
fn read_depth(r: &mut Reader<'_>) -> Result<DepthLevel, WalError> {
    Ok(DepthLevel {
        price: Price::from_raw(r.read_i64()?),
        quantity: Qty::from_raw(r.read_i64()?),
        orders: r.read_u32()?,
    })
}

#[inline]
fn write_string(s: &str, out: &mut Vec<u8>) -> Result<(), WalError> {
    let len = u32::try_from(s.len()).map_err(|_| WalError::PayloadTooLarge {
        len: s.len(),
        max: MAX_PAYLOAD_LEN,
    })?;
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(s.as_bytes());
    Ok(())
}

#[inline]
fn write_opt_price(p: Option<Price>, out: &mut Vec<u8>) {
    match p {
        None => out.push(0),
        Some(price) => {
            out.push(1);
            out.extend_from_slice(&price.raw().to_le_bytes());
        }
    }
}

const fn encode_exchange(e: Exchange) -> u8 {
    match e {
        Exchange::Nse => 0,
        Exchange::Bse => 1,
        Exchange::Nfo => 2,
        Exchange::Bfo => 3,
        Exchange::Mcx => 4,
        Exchange::Cds => 5,
    }
}

fn decode_exchange(v: u8) -> Result<Exchange, WalError> {
    match v {
        0 => Ok(Exchange::Nse),
        1 => Ok(Exchange::Bse),
        2 => Ok(Exchange::Nfo),
        3 => Ok(Exchange::Bfo),
        4 => Ok(Exchange::Mcx),
        5 => Ok(Exchange::Cds),
        _ => Err(WalError::Codec(format!("unknown exchange tag {v}"))),
    }
}

const fn encode_side(s: Side) -> u8 {
    match s {
        Side::Buy => 0,
        Side::Sell => 1,
    }
}

fn decode_side(v: u8) -> Result<Side, WalError> {
    match v {
        0 => Ok(Side::Buy),
        1 => Ok(Side::Sell),
        _ => Err(WalError::Codec(format!("unknown side tag {v}"))),
    }
}

const fn encode_order_type(o: OrderType) -> u8 {
    match o {
        OrderType::Market => 0,
        OrderType::Limit => 1,
        OrderType::Sl => 2,
        OrderType::Slm => 3,
    }
}

fn decode_order_type(v: u8) -> Result<OrderType, WalError> {
    match v {
        0 => Ok(OrderType::Market),
        1 => Ok(OrderType::Limit),
        2 => Ok(OrderType::Sl),
        3 => Ok(OrderType::Slm),
        _ => Err(WalError::Codec(format!("unknown order_type tag {v}"))),
    }
}

const fn encode_product(p: Product) -> u8 {
    match p {
        Product::Cnc => 0,
        Product::Mis => 1,
        Product::Nrml => 2,
        Product::Mtf => 3,
    }
}

fn decode_product(v: u8) -> Result<Product, WalError> {
    match v {
        0 => Ok(Product::Cnc),
        1 => Ok(Product::Mis),
        2 => Ok(Product::Nrml),
        3 => Ok(Product::Mtf),
        _ => Err(WalError::Codec(format!("unknown product tag {v}"))),
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    #[inline]
    const fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    #[inline]
    const fn is_empty(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    #[inline]
    const fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.pos)
    }

    #[inline]
    fn take(&mut self, n: usize) -> Result<&'a [u8], WalError> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or_else(|| WalError::Codec("cursor overflow".to_owned()))?;
        let slice = self
            .bytes
            .get(self.pos..end)
            .ok_or_else(|| WalError::Codec(format!("unexpected EOF reading {n} bytes")))?;
        self.pos = end;
        Ok(slice)
    }

    #[inline]
    fn read_bytes<const N: usize>(&mut self) -> Result<[u8; N], WalError> {
        let s = self.take(N)?;
        s.try_into()
            .map_err(|_| WalError::Codec(format!("failed slice conversion to {N} bytes")))
    }

    #[inline]
    fn read_u8(&mut self) -> Result<u8, WalError> {
        Ok(self.read_bytes::<1>()?[0])
    }

    #[inline]
    fn read_bool(&mut self) -> Result<bool, WalError> {
        match self.read_u8()? {
            0 => Ok(false),
            1 => Ok(true),
            v => Err(WalError::Codec(format!("invalid bool tag {v}"))),
        }
    }

    #[inline]
    fn read_u32(&mut self) -> Result<u32, WalError> {
        Ok(u32::from_le_bytes(self.read_bytes::<4>()?))
    }

    #[inline]
    fn read_u64(&mut self) -> Result<u64, WalError> {
        Ok(u64::from_le_bytes(self.read_bytes::<8>()?))
    }

    #[inline]
    fn read_i64(&mut self) -> Result<i64, WalError> {
        Ok(i64::from_le_bytes(self.read_bytes::<8>()?))
    }

    #[inline]
    fn read_opt_price(&mut self) -> Result<Option<Price>, WalError> {
        match self.read_u8()? {
            0 => Ok(None),
            1 => Ok(Some(Price::from_raw(self.read_i64()?))),
            v => Err(WalError::Codec(format!("invalid Option<Price> tag {v}"))),
        }
    }

    #[inline]
    fn read_string(&mut self) -> Result<String, WalError> {
        let len = self.read_u32()? as usize;
        if len > MAX_PAYLOAD_LEN {
            return Err(WalError::PayloadTooLarge {
                len,
                max: MAX_PAYLOAD_LEN,
            });
        }
        let raw = self.take(len)?;
        std::str::from_utf8(raw)
            .map(str::to_owned)
            .map_err(|e| WalError::Codec(format!("invalid utf8 string: {e}")))
    }
}
