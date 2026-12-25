//! `th-wal`: Append-only binary Write-Ahead Log with 26-byte LE header, trailing CRC32,
//! torn-frame recovery, configurable sync policy, and deterministic SHA-256 replay hashing.

pub mod frame;
pub mod wal;

pub use frame::{
    decode_crc32, decode_event_payload, decode_header, encode_frame, encode_frame_into,
    event_kind, FrameHeader, WalError, WalRecord, FRAME_MAGIC, FRAME_VERSION, HEADER_LEN,
    KIND_CHECKPOINT, KIND_ORDER_CANCELLED, KIND_ORDER_FILLED, KIND_ORDER_SUBMITTED,
    KIND_RISK_EVALUATED, KIND_SESSION_MARKER, KIND_TICK, MAX_PAYLOAD_LEN, TRAILER_LEN,
};
pub use wal::{
    hash_to_hex, read_raw_frames_after, replay_from_path, replay_stream, RecoveryReport,
    ReplayResult, SyncPolicy, WalWriter,
};
