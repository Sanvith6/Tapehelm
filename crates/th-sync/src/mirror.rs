//! Local WAL mirror validating and appending replicated raw `THWL` frames
//! with byte-identical SHA-256 parity against the remote daemon.

use crate::crypto::SyncError;
use sha2::{Digest, Sha256};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use th_wal::{decode_crc32, decode_header, FRAME_MAGIC, FRAME_VERSION, HEADER_LEN, TRAILER_LEN};

/// Local append-only mirror verifying magic, version, monotonic `seq_id`, and CRC32
/// on every incoming raw frame before persisting it to disk.
pub struct WalMirror {
    path: PathBuf,
    file: File,
    last_seen_seq_id: u64,
    hasher: Sha256,
}

impl WalMirror {
    /// Opens or creates a local `mirror.wal` file, scanning any existing valid frames
    /// to initialize `last_seen_seq_id` and the rolling SHA-256 replay hash.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, SyncError> {
        let p = path.as_ref().to_path_buf();
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).map_err(|e| SyncError::Io(e.to_string()))?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&p)
            .map_err(|e| SyncError::Io(e.to_string()))?;

        let file_len = file
            .metadata()
            .map_err(|e| SyncError::Io(e.to_string()))?
            .len();
        file.seek(SeekFrom::Start(0))
            .map_err(|e| SyncError::Io(e.to_string()))?;

        let mut hasher = Sha256::new();
        let mut offset: u64 = 0;
        let mut expected_seq: u64 = 1;
        let mut last_seen: u64 = 0;
        let mut hdr_buf = [0u8; HEADER_LEN];
        let mut crc_buf = [0u8; TRAILER_LEN];

        while offset < file_len {
            if file_len - offset < HEADER_LEN as u64 {
                return Err(SyncError::InvalidWalFrame("truncated existing header".to_owned()));
            }
            file.read_exact(&mut hdr_buf)
                .map_err(|e| SyncError::Io(e.to_string()))?;
            let hdr = decode_header(&hdr_buf);
            if hdr.magic != FRAME_MAGIC || hdr.version != FRAME_VERSION || hdr.seq_id != expected_seq {
                return Err(SyncError::InvalidWalFrame(format!(
                    "corrupt existing mirror frame at offset {offset}"
                )));
            }
            let payload_len = hdr.payload_len as usize;
            let mut payload = vec![0u8; payload_len];
            file.read_exact(&mut payload)
                .map_err(|e| SyncError::Io(e.to_string()))?;
            file.read_exact(&mut crc_buf)
                .map_err(|e| SyncError::Io(e.to_string()))?;

            let mut c = crc32fast::Hasher::new();
            c.update(&hdr_buf);
            c.update(&payload);
            if c.finalize() != decode_crc32(&crc_buf) {
                return Err(SyncError::InvalidWalFrame("existing mirror CRC mismatch".to_owned()));
            }

            hasher.update(hdr_buf);
            hasher.update(&payload);
            hasher.update(crc_buf);
            last_seen = hdr.seq_id;
            expected_seq = expected_seq.saturating_add(1);
            offset += (HEADER_LEN + payload_len + TRAILER_LEN) as u64;
        }

        Ok(Self {
            path: p,
            file,
            last_seen_seq_id: last_seen,
            hasher,
        })
    }

    /// Validates and appends a batch of raw binary WAL frames, returning the count applied.
    pub fn apply_batch(&mut self, raw_frames: &[Vec<u8>]) -> Result<usize, SyncError> {
        let mut applied = 0usize;
        for raw in raw_frames {
            if raw.len() < HEADER_LEN + TRAILER_LEN {
                return Err(SyncError::InvalidWalFrame("raw frame shorter than header+trailer".to_owned()));
            }
            let hdr_arr: [u8; HEADER_LEN] = raw[..HEADER_LEN]
                .try_into()
                .map_err(|_| SyncError::InvalidWalFrame("header slice error".to_owned()))?;
            let hdr = decode_header(&hdr_arr);
            if hdr.magic != FRAME_MAGIC {
                return Err(SyncError::InvalidWalFrame("bad THWL magic".to_owned()));
            }
            if hdr.version != FRAME_VERSION {
                return Err(SyncError::InvalidWalFrame(format!("unsupported version {}", hdr.version)));
            }
            let expected_len = HEADER_LEN + hdr.payload_len as usize + TRAILER_LEN;
            if raw.len() != expected_len {
                return Err(SyncError::InvalidWalFrame(format!(
                    "length mismatch: expected {expected_len}, got {}",
                    raw.len()
                )));
            }
            let expected_seq = self.last_seen_seq_id.saturating_add(1);
            if hdr.seq_id != expected_seq {
                return Err(SyncError::InvalidWalFrame(format!(
                    "non-monotonic seq_id: expected {expected_seq}, got {}",
                    hdr.seq_id
                )));
            }
            let body_end = HEADER_LEN + hdr.payload_len as usize;
            let crc_arr: [u8; TRAILER_LEN] = raw[body_end..]
                .try_into()
                .map_err(|_| SyncError::InvalidWalFrame("crc slice error".to_owned()))?;
            if crc32fast::hash(&raw[..body_end]) != decode_crc32(&crc_arr) {
                return Err(SyncError::InvalidWalFrame(format!(
                    "CRC32 mismatch on seq_id {}",
                    hdr.seq_id
                )));
            }

            self.file
                .write_all(raw)
                .map_err(|e| SyncError::Io(e.to_string()))?;
            self.hasher.update(raw);
            self.last_seen_seq_id = hdr.seq_id;
            applied = applied.saturating_add(1);
        }
        if applied > 0 {
            self.file
                .flush()
                .map_err(|e| SyncError::Io(e.to_string()))?;
            self.file
                .sync_data()
                .map_err(|e| SyncError::Io(e.to_string()))?;
        }
        Ok(applied)
    }

    /// Returns the filesystem path of the local mirror file.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Returns the highest contiguous `seq_id` mirrored locally.
    #[must_use]
    pub const fn last_seen_seq_id(&self) -> u64 {
        self.last_seen_seq_id
    }

    /// Returns the deterministic SHA-256 digest matching the remote daemon's WAL.
    #[must_use]
    pub fn replay_hash(&self) -> [u8; 32] {
        self.hasher.clone().finalize().into()
    }
}
