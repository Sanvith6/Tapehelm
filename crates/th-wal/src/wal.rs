//! Append-only WAL writer, durability sync policies, crash recovery, strict replay,
//! and deterministic SHA-256 replay hashing.

use crate::frame::{
    decode_crc32, decode_event_payload, decode_header, encode_frame_into, WalError, WalRecord,
    FRAME_MAGIC, FRAME_VERSION, HEADER_LEN, MAX_PAYLOAD_LEN, TRAILER_LEN,
};
use crc32fast::Hasher as Crc32Hasher;
use sha2::{Digest, Sha256};
use std::fs::{File, OpenOptions};
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;
use th_core::Event;

/// Durability policy controlling when [`WalWriter`] calls `flush` + `sync_data`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncPolicy {
    /// Flush and `sync_data` after every single appended frame.
    AlwaysFsync,
    /// Flush and `sync_data` every `N` appended frames (`N >= 1`).
    EveryNFrames(usize),
    /// Buffer writes and rely on explicit [`WalWriter::flush_and_sync`].
    Never,
}

/// Summary produced when opening a WAL file with torn-tail recovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecoveryReport {
    /// Number of valid frames retained in the log.
    pub valid_frames: u64,
    /// Highest valid `seq_id` retained (`0` if the log is empty).
    pub last_seq_id: u64,
    /// Trailing incomplete bytes truncated due to an interrupted write.
    pub truncated_bytes: u64,
    /// Deterministic SHA-256 hash over all retained canonical frames.
    pub replay_hash: [u8; 32],
}

/// Output produced by strict full-log replay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayResult {
    /// All validated records in sequence order.
    pub records: Vec<WalRecord>,
    /// Deterministic SHA-256 digest over every canonical frame byte sequence.
    pub replay_hash: [u8; 32],
}

/// Append-only binary Write-Ahead Log writer with configurable [`SyncPolicy`]
/// and rolling SHA-256 replay digest.
pub struct WalWriter {
    path: std::path::PathBuf,
    writer: BufWriter<File>,
    sync_policy: SyncPolicy,
    unsynced_frames: usize,
    next_seq_id: u64,
    hasher: Sha256,
    scratch: Vec<u8>,
}

impl WalWriter {
    /// Opens an existing WAL file (recovering only an incomplete trailing frame)
    /// or creates a new file using [`SyncPolicy::AlwaysFsync`].
    pub fn open_or_recover(path: impl AsRef<Path>) -> Result<(Self, RecoveryReport), WalError> {
        Self::open_or_recover_with_policy(path, SyncPolicy::AlwaysFsync)
    }

    /// Opens or creates a WAL file with an explicit [`SyncPolicy`].
    ///
    /// Trailing incomplete bytes (torn header, torn payload, or torn CRC trailer)
    /// are truncated back to the last valid frame boundary. Any complete frame with
    /// bad magic, version, sequence, CRC32, or payload returns
    /// [`WalError::MidStreamCorruption`].
    pub fn open_or_recover_with_policy(
        path: impl AsRef<Path>,
        sync_policy: SyncPolicy,
    ) -> Result<(Self, RecoveryReport), WalError> {
        if matches!(sync_policy, SyncPolicy::EveryNFrames(0)) {
            return Err(WalError::InvalidConfig("EveryNFrames(0) is invalid"));
        }

        let mut file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(path.as_ref())?;

        let file_len = file.metadata()?.len();
        file.seek(SeekFrom::Start(0))?;

        let (valid_frames, last_seq_id, good_offset, truncated_bytes, hasher) =
            scan_file(&mut file, file_len, true)?;

        if truncated_bytes > 0 {
            file.set_len(good_offset)?;
            file.sync_data()?;
        }
        file.seek(SeekFrom::Start(good_offset))?;

        let replay_hash: [u8; 32] = hasher.clone().finalize().into();
        let next_seq_id = last_seq_id.saturating_add(1);

        Ok((
            Self {
                path: path.as_ref().to_path_buf(),
                writer: BufWriter::with_capacity(256 * 1024, file),
                sync_policy,
                unsynced_frames: 0,
                next_seq_id,
                hasher,
                scratch: Vec::with_capacity(512),
            },
            RecoveryReport {
                valid_frames,
                last_seq_id,
                truncated_bytes,
                replay_hash,
            },
        ))
    }

    /// Appends a single [`Event`] using `event`'s timestamp if it is a `Tick`, or `0` otherwise.
    pub fn append(&mut self, event: &Event) -> Result<u64, WalError> {
        let ts_ns = match event {
            Event::Tick(t) => t.ts_ns,
            _ => 0,
        };
        self.append_at(ts_ns, event)
    }

    /// Appends a single [`Event`] with an explicit nanosecond timestamp, updates the
    /// rolling SHA-256 digest, applies [`SyncPolicy`], and returns the assigned `seq_id`.
    pub fn append_at(&mut self, ts_ns: u64, event: &Event) -> Result<u64, WalError> {
        let seq_id = self.next_seq_id;
        encode_frame_into(seq_id, ts_ns, event, &mut self.scratch)?;
        self.writer.write_all(&self.scratch)?;
        self.hasher.update(&self.scratch);
        self.next_seq_id = seq_id.saturating_add(1);
        self.unsynced_frames = self.unsynced_frames.saturating_add(1);

        match self.sync_policy {
            SyncPolicy::AlwaysFsync => self.flush_and_sync()?,
            SyncPolicy::EveryNFrames(n) if self.unsynced_frames >= n => self.flush_and_sync()?,
            SyncPolicy::EveryNFrames(_) | SyncPolicy::Never => {}
        }
        Ok(seq_id)
    }

    /// Flushes buffered frame bytes to the OS and calls `sync_data` on the underlying file.
    pub fn flush_and_sync(&mut self) -> Result<(), WalError> {
        self.writer.flush()?;
        self.writer.get_ref().sync_data()?;
        self.unsynced_frames = 0;
        Ok(())
    }

    /// Returns the filesystem path of this WAL file.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Returns the next `seq_id` that will be assigned.
    #[must_use]
    pub const fn next_seq_id(&self) -> u64 {
        self.next_seq_id
    }

    /// Returns the current deterministic SHA-256 replay hash without consuming the writer.
    #[must_use]
    pub fn current_hash(&self) -> [u8; 32] {
        self.hasher.clone().finalize().into()
    }
}

/// Reads up to `max_frames` verified raw binary WAL frames with `seq_id > after_seq_id`
/// directly from `path`, returning `(tip_seq_id, raw_frames)`.
pub fn read_raw_frames_after(
    path: impl AsRef<Path>,
    after_seq_id: u64,
    max_frames: usize,
) -> Result<(u64, Vec<Vec<u8>>), WalError> {
    let file = File::open(path.as_ref())?;
    let file_len = file.metadata()?.len();
    let mut reader = BufReader::with_capacity(256 * 1024, file);

    let mut offset: u64 = 0;
    let mut expected_seq: u64 = 1;
    let mut tip_seq_id: u64 = 0;
    let mut hdr_buf = [0u8; HEADER_LEN];
    let mut crc_buf = [0u8; TRAILER_LEN];
    let mut payload = Vec::with_capacity(512);
    let mut out = Vec::new();

    while offset < file_len {
        let remaining = file_len - offset;
        if remaining < HEADER_LEN as u64 {
            return Err(WalError::TruncatedFrame {
                offset,
                remaining: remaining as usize,
            });
        }
        reader.read_exact(&mut hdr_buf)?;
        let hdr = decode_header(&hdr_buf);
        validate_header(&hdr, offset, expected_seq)?;

        let payload_len = hdr.payload_len as usize;
        let frame_size = (HEADER_LEN + payload_len + TRAILER_LEN) as u64;
        if remaining < frame_size {
            return Err(WalError::TruncatedFrame {
                offset,
                remaining: remaining as usize,
            });
        }
        payload.resize(payload_len, 0);
        reader.read_exact(&mut payload)?;
        reader.read_exact(&mut crc_buf)?;

        let stored_crc = decode_crc32(&crc_buf);
        let actual_crc = frame_crc32(&hdr_buf, &payload);
        if actual_crc != stored_crc {
            return Err(WalError::MidStreamCorruption {
                offset,
                seq_id: Some(hdr.seq_id),
                reason: format!(
                    "crc32 mismatch: expected {stored_crc:#010x}, got {actual_crc:#010x}"
                ),
            });
        }

        tip_seq_id = hdr.seq_id;
        if hdr.seq_id > after_seq_id && out.len() < max_frames {
            let mut raw = Vec::with_capacity(HEADER_LEN + payload_len + TRAILER_LEN);
            raw.extend_from_slice(&hdr_buf);
            raw.extend_from_slice(&payload);
            raw.extend_from_slice(&crc_buf);
            out.push(raw);
        }

        offset += frame_size;
        expected_seq = expected_seq.saturating_add(1);
    }

    Ok((tip_seq_id, out))
}

/// Strictly replays an entire WAL file into memory, returning both decoded records
/// and the deterministic SHA-256 digest over canonical frame bytes.
pub fn replay_from_path(path: impl AsRef<Path>) -> Result<ReplayResult, WalError> {
    let mut records = Vec::new();
    let replay_hash = replay_stream(path, |rec| records.push(rec))?;
    Ok(ReplayResult {
        records,
        replay_hash,
    })
}

/// Streams through a WAL file strictly without accumulating all records in memory,
/// invoking `on_record` for each validated frame and returning the SHA-256 replay hash.
pub fn replay_stream(
    path: impl AsRef<Path>,
    mut on_record: impl FnMut(WalRecord),
) -> Result<[u8; 32], WalError> {
    let file = File::open(path.as_ref())?;
    let file_len = file.metadata()?.len();
    let mut reader = BufReader::with_capacity(256 * 1024, file);

    let mut hasher = Sha256::new();
    let mut offset: u64 = 0;
    let mut expected_seq: u64 = 1;
    let mut hdr_buf = [0u8; HEADER_LEN];
    let mut crc_buf = [0u8; TRAILER_LEN];
    let mut payload = Vec::with_capacity(512);

    while offset < file_len {
        let remaining = file_len - offset;
        if remaining < HEADER_LEN as u64 {
            return Err(WalError::TruncatedFrame {
                offset,
                remaining: remaining as usize,
            });
        }

        reader.read_exact(&mut hdr_buf)?;
        let hdr = decode_header(&hdr_buf);
        validate_header(&hdr, offset, expected_seq)?;

        let payload_len = hdr.payload_len as usize;
        let frame_size = (HEADER_LEN + payload_len + TRAILER_LEN) as u64;
        if remaining < frame_size {
            return Err(WalError::TruncatedFrame {
                offset,
                remaining: remaining as usize,
            });
        }

        payload.resize(payload_len, 0);
        reader.read_exact(&mut payload)?;
        reader.read_exact(&mut crc_buf)?;
        let stored_crc = decode_crc32(&crc_buf);

        let actual_crc = frame_crc32(&hdr_buf, &payload);
        if actual_crc != stored_crc {
            return Err(WalError::MidStreamCorruption {
                offset,
                seq_id: Some(hdr.seq_id),
                reason: format!(
                    "crc32 mismatch: expected {stored_crc:#010x}, got {actual_crc:#010x}"
                ),
            });
        }

        let event = decode_event_payload(hdr.kind, &payload).map_err(|e| {
            WalError::MidStreamCorruption {
                offset,
                seq_id: Some(hdr.seq_id),
                reason: e.to_string(),
            }
        })?;

        hasher.update(hdr_buf);
        hasher.update(&payload);
        hasher.update(crc_buf);

        on_record(WalRecord {
            seq_id: hdr.seq_id,
            ts_ns: hdr.ts_ns,
            kind: hdr.kind,
            event,
        });

        offset += frame_size;
        expected_seq = expected_seq.saturating_add(1);
    }

    Ok(hasher.finalize().into())
}

fn scan_file(
    file: &mut File,
    file_len: u64,
    recover_tail: bool,
) -> Result<(u64, u64, u64, u64, Sha256), WalError> {
    let mut reader = BufReader::with_capacity(256 * 1024, file);
    let mut hasher = Sha256::new();
    let mut offset: u64 = 0;
    let mut expected_seq: u64 = 1;
    let mut valid_frames: u64 = 0;
    let mut last_seq_id: u64 = 0;
    let mut truncated_bytes: u64 = 0;
    let mut hdr_buf = [0u8; HEADER_LEN];
    let mut crc_buf = [0u8; TRAILER_LEN];
    let mut payload = Vec::with_capacity(512);

    while offset < file_len {
        let remaining = file_len - offset;
        if remaining < HEADER_LEN as u64 {
            if recover_tail {
                truncated_bytes = remaining;
                break;
            }
            return Err(WalError::TruncatedFrame {
                offset,
                remaining: remaining as usize,
            });
        }

        reader.read_exact(&mut hdr_buf)?;
        let hdr = decode_header(&hdr_buf);
        validate_header(&hdr, offset, expected_seq)?;

        let payload_len = hdr.payload_len as usize;
        let frame_size = (HEADER_LEN + payload_len + TRAILER_LEN) as u64;
        if remaining < frame_size {
            if recover_tail {
                truncated_bytes = remaining;
                break;
            }
            return Err(WalError::TruncatedFrame {
                offset,
                remaining: remaining as usize,
            });
        }

        payload.resize(payload_len, 0);
        reader.read_exact(&mut payload)?;
        reader.read_exact(&mut crc_buf)?;
        let stored_crc = decode_crc32(&crc_buf);

        let actual_crc = frame_crc32(&hdr_buf, &payload);
        if actual_crc != stored_crc {
            return Err(WalError::MidStreamCorruption {
                offset,
                seq_id: Some(hdr.seq_id),
                reason: format!(
                    "crc32 mismatch: expected {stored_crc:#010x}, got {actual_crc:#010x}"
                ),
            });
        }

        let _ = decode_event_payload(hdr.kind, &payload).map_err(|e| {
            WalError::MidStreamCorruption {
                offset,
                seq_id: Some(hdr.seq_id),
                reason: e.to_string(),
            }
        })?;

        hasher.update(hdr_buf);
        hasher.update(&payload);
        hasher.update(crc_buf);

        offset += frame_size;
        last_seq_id = hdr.seq_id;
        expected_seq = expected_seq.saturating_add(1);
        valid_frames = valid_frames.saturating_add(1);
    }

    Ok((valid_frames, last_seq_id, offset, truncated_bytes, hasher))
}

#[inline]
fn validate_header(
    hdr: &crate::frame::FrameHeader,
    offset: u64,
    expected_seq: u64,
) -> Result<(), WalError> {
    if hdr.magic != FRAME_MAGIC {
        return Err(WalError::MidStreamCorruption {
            offset,
            seq_id: None,
            reason: format!("bad magic {:?}", hdr.magic),
        });
    }
    if hdr.version != FRAME_VERSION {
        return Err(WalError::MidStreamCorruption {
            offset,
            seq_id: Some(hdr.seq_id),
            reason: format!("unsupported version {}", hdr.version),
        });
    }
    if (hdr.payload_len as usize) > MAX_PAYLOAD_LEN {
        return Err(WalError::PayloadTooLarge {
            len: hdr.payload_len as usize,
            max: MAX_PAYLOAD_LEN,
        });
    }
    if hdr.seq_id != expected_seq {
        return Err(WalError::MidStreamCorruption {
            offset,
            seq_id: Some(hdr.seq_id),
            reason: format!("sequence mismatch: expected {expected_seq}, got {}", hdr.seq_id),
        });
    }
    Ok(())
}

#[inline]
fn frame_crc32(hdr_buf: &[u8; HEADER_LEN], payload: &[u8]) -> u32 {
    let mut hasher = Crc32Hasher::new();
    hasher.update(hdr_buf);
    hasher.update(payload);
    hasher.finalize()
}

/// Formats a 32-byte SHA-256 digest as lowercase hexadecimal.
#[must_use]
pub fn hash_to_hex(hash: &[u8; 32]) -> String {
    let mut out = String::with_capacity(64);
    for byte in hash {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::frame::encode_frame;
    use std::fs;
    use tempfile::NamedTempFile;
    use th_core::{
        DepthLevel, Exchange, FillEvent, InstrumentToken, L2Tick, OrderIntent, OrderType, Price,
        Product, Qty, RiskVerdict, Side,
    };

    fn all_event_variants() -> Vec<Event> {
        vec![
            Event::SessionMarker {
                note: "session-start".to_owned(),
            },
            Event::Tick(L2Tick {
                instrument_token: InstrumentToken(408_065),
                ts_ns: 1_000_000,
                last_price: Price::from_decimal_str("1520.45").unwrap(),
                last_qty: Qty::new_positive(25).unwrap(),
                volume: 10_000,
                oi: 500,
                bids: [DepthLevel {
                    price: Price::from_decimal_str("1520.40").unwrap(),
                    quantity: Qty::new_positive(100).unwrap(),
                    orders: 3,
                }; 5],
                asks: [DepthLevel {
                    price: Price::from_decimal_str("1520.50").unwrap(),
                    quantity: Qty::new_positive(80).unwrap(),
                    orders: 2,
                }; 5],
            }),
            Event::OrderSubmitted(OrderIntent {
                client_order_id: "ord-1".to_owned(),
                exchange: Exchange::Nse,
                symbol: "INFY".to_owned(),
                side: Side::Buy,
                order_type: OrderType::Limit,
                product: Product::Cnc,
                qty: Qty::new_positive(1).unwrap(),
                limit_price: Some(Price::from_decimal_str("1500.00").unwrap()),
                trigger_price: None,
            }),
            Event::RiskEvaluated {
                client_order_id: "ord-1".to_owned(),
                verdict: RiskVerdict::Blocked {
                    rule: "MAX_POS".to_owned(),
                    reason: "limit breached".to_owned(),
                },
            },
            Event::OrderFilled(FillEvent {
                order_id: "261225000001".to_owned(),
                client_order_id: "ord-1".to_owned(),
                fill_price: Price::from_decimal_str("1500.25").unwrap(),
                fill_qty: Qty::new_positive(1).unwrap(),
                fee_paise: 145,
                is_partial: false,
            }),
            Event::OrderCancelled {
                client_order_id: "ord-1".to_owned(),
                reason: "operator".to_owned(),
            },
            Event::Checkpoint {
                state_hash: [0xAB; 32],
            },
        ]
    }

    #[test]
    fn roundtrip_all_variants_and_sync_policies() {
        let tmp = NamedTempFile::new().unwrap();
        let events = all_event_variants();

        let (mut writer, report) =
            WalWriter::open_or_recover_with_policy(tmp.path(), SyncPolicy::EveryNFrames(3))
                .unwrap();
        assert_eq!(report.valid_frames, 0);
        assert_eq!(report.last_seq_id, 0);
        for (idx, ev) in events.iter().enumerate() {
            assert_eq!(writer.append(ev).unwrap(), (idx + 1) as u64);
        }
        writer.flush_and_sync().unwrap();
        let writer_hash = writer.current_hash();
        drop(writer);

        let replay = replay_from_path(tmp.path()).unwrap();
        assert_eq!(replay.records.len(), events.len());
        assert_eq!(replay.replay_hash, writer_hash);
        for (rec, ev) in replay.records.iter().zip(events.iter()) {
            assert_eq!(&rec.event, ev);
        }

        assert!(matches!(
            WalWriter::open_or_recover_with_policy(tmp.path(), SyncPolicy::EveryNFrames(0)),
            Err(WalError::InvalidConfig(_))
        ));
    }

    #[test]
    fn torn_tail_truncation_and_resume() {
        let tmp = NamedTempFile::new().unwrap();
        let (mut writer, _) =
            WalWriter::open_or_recover_with_policy(tmp.path(), SyncPolicy::Never).unwrap();
        writer
            .append(&Event::SessionMarker {
                note: "one".to_owned(),
            })
            .unwrap();
        writer
            .append(&Event::SessionMarker {
                note: "two".to_owned(),
            })
            .unwrap();
        writer.flush_and_sync().unwrap();
        let good_hash = writer.current_hash();
        drop(writer);

        // Append partial 3rd frame (cut off inside trailing CRC).
        let frame3 = encode_frame(
            3,
            999,
            &Event::SessionMarker {
                note: "three".to_owned(),
            },
        )
        .unwrap();
        let mut raw = fs::read(tmp.path()).unwrap();
        let torn_len = frame3.len() - 2;
        raw.extend_from_slice(&frame3[..torn_len]);
        fs::write(tmp.path(), &raw).unwrap();

        assert!(matches!(
            replay_from_path(tmp.path()),
            Err(WalError::TruncatedFrame { .. })
        ));

        let (mut resumed, report) = WalWriter::open_or_recover(tmp.path()).unwrap();
        assert_eq!(report.valid_frames, 2);
        assert_eq!(report.last_seq_id, 2);
        assert_eq!(report.truncated_bytes, torn_len as u64);
        assert_eq!(report.replay_hash, good_hash);

        let seq3 = resumed
            .append(&Event::SessionMarker {
                note: "resumed-3".to_owned(),
            })
            .unwrap();
        assert_eq!(seq3, 3);
        let final_hash = resumed.current_hash();
        drop(resumed);

        let replay = replay_from_path(tmp.path()).unwrap();
        assert_eq!(replay.records.len(), 3);
        assert_eq!(replay.replay_hash, final_hash);
    }

    #[test]
    fn mid_stream_bit_flip_returns_corruption_error() {
        let tmp = NamedTempFile::new().unwrap();
        let (mut writer, _) = WalWriter::open_or_recover(tmp.path()).unwrap();
        for i in 0..3 {
            writer
                .append(&Event::SessionMarker {
                    note: format!("msg-{i}"),
                })
                .unwrap();
        }
        drop(writer);

        let mut bytes = fs::read(tmp.path()).unwrap();
        // Flip a bit in frame 1's payload.
        bytes[HEADER_LEN + 2] ^= 0x01;
        fs::write(tmp.path(), &bytes).unwrap();

        assert!(matches!(
            WalWriter::open_or_recover(tmp.path()),
            Err(WalError::MidStreamCorruption {
                offset: 0,
                seq_id: Some(1),
                ..
            })
        ));

        // Corrupt magic bytes on frame 1.
        bytes[0] = b'X';
        fs::write(tmp.path(), &bytes).unwrap();
        assert!(matches!(
            replay_from_path(tmp.path()),
            Err(WalError::MidStreamCorruption {
                offset: 0,
                seq_id: None,
                ..
            })
        ));
    }

    #[test]
    fn sequence_gap_returns_mid_stream_corruption() {
        let tmp = NamedTempFile::new().unwrap();
        let f1 = encode_frame(
            1,
            10,
            &Event::SessionMarker {
                note: "a".to_owned(),
            },
        )
        .unwrap();
        let f3 = encode_frame(
            3,
            30,
            &Event::SessionMarker {
                note: "c".to_owned(),
            },
        )
        .unwrap();
        let mut raw = f1;
        raw.extend_from_slice(&f3);
        fs::write(tmp.path(), &raw).unwrap();

        assert!(matches!(
            replay_from_path(tmp.path()),
            Err(WalError::MidStreamCorruption {
                seq_id: Some(3),
                ..
            })
        ));
    }
}
