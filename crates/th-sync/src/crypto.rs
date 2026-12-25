//! Pure-Rust HKDF-SHA256 + ChaCha20-Poly1305 AEAD wire codec (Protocol v2).
//!
//! Wire frame layout (`FRAME_HEADER_LEN = 17`):
//! `[direction: u8 (1=C2S, 2=S2C) | session_id: [u8; 8] | counter: u64 LE | ciphertext_and_tag]`
//!
//! Per-session subkey derivation:
//! `HKDF-SHA256(salt = b"tapehelm-sync-v2", ikm = shared_token, info = b"tapehelm-sync-v2" || session_id)`
//!
//! AEAD nonce (12 bytes): `[direction, 0, 0, 0, counter_le[0..8]]`.
//! Associated data (AAD): full 17-byte frame header `[0..17]`.

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Nonce};
use hkdf::Hkdf;
use sha2::Sha256;
use std::collections::BTreeMap;
use thiserror::Error;

/// Client-to-server direction byte.
pub const DIR_C2S: u8 = 1;
/// Server-to-client direction byte.
pub const DIR_S2C: u8 = 2;
/// Fixed length of the Protocol v2 frame header (`1 + 8 + 8`).
pub const FRAME_HEADER_LEN: usize = 17;
/// Length of the 64-bit random session identifier.
pub const SESSION_ID_LEN: usize = 8;
/// Protocol v2 HKDF domain separation label.
pub const SYNC_V2_DOMAIN: &[u8] = b"tapehelm-sync-v2";

/// Errors raised by encrypted sync framing, replay detection, or WAL mirroring.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SyncError {
    /// AEAD key derivation failed.
    #[error("key derivation error: {0}")]
    KeyDerivation(&'static str),
    /// Frame shorter than v2 header + Poly1305 tag.
    #[error("frame too short: {0} bytes")]
    FrameTooShort(usize),
    /// Unexpected direction byte on incoming encrypted frame.
    #[error("invalid direction byte: expected {expected}, got {got}")]
    InvalidDirection {
        /// Expected direction byte.
        expected: u8,
        /// Observed direction byte.
        got: u8,
    },
    /// Ciphertext authentication failed (tampered frame or wrong session token).
    #[error("AEAD decryption failed")]
    DecryptionFailed,
    /// Replayed or out-of-order monotonic counter rejected.
    #[error("replay detected: counter {got} <= last_seen {last_seen}")]
    ReplayDetected {
        /// Observed frame counter.
        got: u64,
        /// Highest previously accepted counter.
        last_seen: u64,
    },
    /// JSON payload serialization/deserialization failed.
    #[error("protocol codec error: {0}")]
    Codec(String),
    /// Mirrored raw WAL frame failed magic, version, sequence, or CRC32 check.
    #[error("invalid mirrored WAL frame: {0}")]
    InvalidWalFrame(String),
    /// Underlying filesystem error.
    #[error("mirror io error: {0}")]
    Io(String),
}

/// AEAD cipher session derived from a shared 256-bit token and 64-bit `session_id` via HKDF-SHA256.
pub struct SyncCipher {
    cipher: ChaCha20Poly1305,
    session_id: [u8; SESSION_ID_LEN],
}

impl SyncCipher {
    /// Derives a unique per-session ChaCha20-Poly1305 subkey via HKDF-SHA256 (Protocol v2).
    pub fn from_token(
        shared_token: &str,
        session_id: [u8; SESSION_ID_LEN],
    ) -> Result<Self, SyncError> {
        let hk = Hkdf::<Sha256>::new(Some(SYNC_V2_DOMAIN), shared_token.as_bytes());
        let mut info = [0u8; 16 + SESSION_ID_LEN];
        info[..16].copy_from_slice(SYNC_V2_DOMAIN);
        info[16..].copy_from_slice(&session_id);
        let mut key = [0u8; 32];
        hk.expand(&info, &mut key)
            .map_err(|_| SyncError::KeyDerivation("hkdf expand failed"))?;
        let cipher = ChaCha20Poly1305::new_from_slice(&key)
            .map_err(|_| SyncError::KeyDerivation("invalid key length"))?;
        Ok(Self { cipher, session_id })
    }

    /// Returns this cipher's 64-bit session identifier.
    #[must_use]
    pub const fn session_id(&self) -> [u8; SESSION_ID_LEN] {
        self.session_id
    }

    /// Encrypts `plaintext` with `direction` and strictly monotonic `counter`.
    pub fn seal(
        &self,
        direction: u8,
        counter: u64,
        plaintext: &[u8],
    ) -> Result<Vec<u8>, SyncError> {
        let counter_le = counter.to_le_bytes();
        let mut header = [0u8; FRAME_HEADER_LEN];
        header[0] = direction;
        header[1..9].copy_from_slice(&self.session_id);
        header[9..17].copy_from_slice(&counter_le);

        let mut nonce_bytes = [0u8; 12];
        nonce_bytes[0] = direction;
        nonce_bytes[4..12].copy_from_slice(&counter_le);
        let nonce = Nonce::from_slice(&nonce_bytes);

        let ciphertext = self
            .cipher
            .encrypt(
                nonce,
                Payload {
                    msg: plaintext,
                    aad: &header,
                },
            )
            .map_err(|_| SyncError::DecryptionFailed)?;

        let mut frame = Vec::with_capacity(FRAME_HEADER_LEN + ciphertext.len());
        frame.extend_from_slice(&header);
        frame.extend_from_slice(&ciphertext);
        Ok(frame)
    }

    /// Decrypts and authenticates `frame`, enforcing `expected_direction`, matching `session_id`,
    /// and `replay_guard`.
    pub fn open(
        &self,
        expected_direction: u8,
        frame: &[u8],
        replay_guard: &mut ReplayGuard,
    ) -> Result<Vec<u8>, SyncError> {
        if frame.len() < FRAME_HEADER_LEN + 16 {
            return Err(SyncError::FrameTooShort(frame.len()));
        }
        let header: &[u8; FRAME_HEADER_LEN] = frame[..FRAME_HEADER_LEN]
            .try_into()
            .map_err(|_| SyncError::FrameTooShort(frame.len()))?;
        let dir = header[0];
        if dir != expected_direction {
            return Err(SyncError::InvalidDirection {
                expected: expected_direction,
                got: dir,
            });
        }
        if header[1..9] != self.session_id {
            return Err(SyncError::DecryptionFailed);
        }
        let counter_le: [u8; 8] = [
            header[9], header[10], header[11], header[12], header[13], header[14], header[15],
            header[16],
        ];
        let counter = u64::from_le_bytes(counter_le);
        replay_guard.check_pre(counter)?;

        let mut nonce_bytes = [0u8; 12];
        nonce_bytes[0] = dir;
        nonce_bytes[4..12].copy_from_slice(&counter_le);
        let nonce = Nonce::from_slice(&nonce_bytes);

        let plaintext = self
            .cipher
            .decrypt(
                nonce,
                Payload {
                    msg: &frame[FRAME_HEADER_LEN..],
                    aad: header,
                },
            )
            .map_err(|_| SyncError::DecryptionFailed)?;

        // Only advance the replay watermark after AEAD authentication succeeds.
        replay_guard.commit(counter);
        Ok(plaintext)
    }
}

/// Strictly monotonic counter guard rejecting replayed or out-of-order frames.
#[derive(Debug, Clone, Copy, Default)]
pub struct ReplayGuard {
    last_seen: Option<u64>,
}

impl ReplayGuard {
    /// Creates a new replay guard accepting any first counter.
    #[must_use]
    pub const fn new() -> Self {
        Self { last_seen: None }
    }

    fn check_pre(&self, counter: u64) -> Result<(), SyncError> {
        if let Some(prev) = self.last_seen {
            if counter <= prev {
                return Err(SyncError::ReplayDetected {
                    got: counter,
                    last_seen: prev,
                });
            }
        }
        Ok(())
    }

    fn commit(&mut self, counter: u64) {
        self.last_seen = Some(counter);
    }

    /// Validates that `counter` strictly exceeds the last authenticated counter, then commits it.
    pub fn accept_counter(&mut self, counter: u64) -> Result<(), SyncError> {
        self.check_pre(counter)?;
        self.commit(counter);
        Ok(())
    }

    /// Returns the highest authenticated counter seen so far.
    #[must_use]
    pub const fn last_seen(&self) -> Option<u64> {
        self.last_seen
    }
}

/// Bounded session table with true LRU eviction keyed by 64-bit `session_id`.
///
/// Prevents a reconnect flood from evicting an actively heartbeating desktop session.
#[derive(Debug)]
pub struct SessionLruTable<T> {
    max_sessions: usize,
    tick: u64,
    entries: BTreeMap<[u8; SESSION_ID_LEN], (u64, T)>,
}

impl<T: Default> SessionLruTable<T> {
    /// Creates a bounded LRU session table holding at most `max_sessions` entries.
    #[must_use]
    pub fn new(max_sessions: usize) -> Self {
        Self {
            max_sessions: max_sessions.max(1),
            tick: 0,
            entries: BTreeMap::new(),
        }
    }

    /// Returns the active session count.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` if no sessions are stored.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Returns `true` if `session_id` is currently resident.
    #[must_use]
    pub fn contains(&self, session_id: &[u8; SESSION_ID_LEN]) -> bool {
        self.entries.contains_key(session_id)
    }

    /// Looks up `session_id` without mutating LRU recency or inserting an entry.
    #[must_use]
    pub fn get(&self, session_id: &[u8; SESSION_ID_LEN]) -> Option<&T> {
        self.entries.get(session_id).map(|(_, v)| v)
    }

    /// Retrieves (or inserts default for) `session_id`, refreshing its LRU timestamp
    /// and evicting the least-recently-used session only when over capacity.
    pub fn touch_or_insert(&mut self, session_id: [u8; SESSION_ID_LEN]) -> &mut T {
        self.tick = self.tick.saturating_add(1);
        let now_tick = self.tick;
        if !self.entries.contains_key(&session_id) && self.entries.len() >= self.max_sessions {
            if let Some(victim) = self
                .entries
                .iter()
                .min_by_key(|(_, (last_seen, _))| *last_seen)
                .map(|(k, _)| *k)
            {
                self.entries.remove(&victim);
            }
        }
        let slot = self
            .entries
            .entry(session_id)
            .or_insert_with(|| (now_tick, T::default()));
        slot.0 = now_tick;
        &mut slot.1
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn aead_v2_roundtrip_tamper_replay_and_subkey_isolation() {
        let sid_a = [1, 2, 3, 4, 5, 6, 7, 8];
        let sid_b = [9, 2, 3, 4, 5, 6, 7, 8];
        let c_tx = SyncCipher::from_token("shared-256-bit-token", sid_a).unwrap();
        let s_rx = SyncCipher::from_token("shared-256-bit-token", sid_a).unwrap();
        let other_sid = SyncCipher::from_token("shared-256-bit-token", sid_b).unwrap();
        let wrong = SyncCipher::from_token("wrong-token", sid_a).unwrap();
        let mut guard = ReplayGuard::new();

        let frame1 = c_tx.seal(DIR_C2S, 1, b"hello-tapehelm-v2").unwrap();
        let pt1 = s_rx.open(DIR_C2S, &frame1, &mut guard).unwrap();
        assert_eq!(pt1, b"hello-tapehelm-v2");

        // Replaying counter 1 fails with ReplayDetected.
        assert!(matches!(
            s_rx.open(DIR_C2S, &frame1, &mut guard),
            Err(SyncError::ReplayDetected {
                got: 1,
                last_seen: 1
            })
        ));

        // Cross-session replay rejected.
        assert!(matches!(
            other_sid.open(DIR_C2S, &frame1, &mut guard),
            Err(SyncError::DecryptionFailed)
        ));

        // 1-bit ciphertext flip fails with DecryptionFailed.
        let mut tampered = c_tx.seal(DIR_C2S, 2, b"payload").unwrap();
        let last = tampered.len() - 1;
        tampered[last] ^= 0x01;
        assert!(matches!(
            s_rx.open(DIR_C2S, &tampered, &mut guard),
            Err(SyncError::DecryptionFailed)
        ));

        // Wrong token fails.
        let frame2 = c_tx.seal(DIR_C2S, 2, b"secret").unwrap();
        assert!(matches!(
            wrong.open(DIR_C2S, &frame2, &mut guard),
            Err(SyncError::DecryptionFailed)
        ));

        // Valid counter 2 still accepted.
        assert_eq!(s_rx.open(DIR_C2S, &frame2, &mut guard).unwrap(), b"secret");
    }

    #[test]
    fn lru_eviction_protects_active_session_under_flood() {
        let mut table: SessionLruTable<ReplayGuard> = SessionLruTable::new(16);
        let active_sid = [0u8; SESSION_ID_LEN]; // lowest lexicographic ID!
        table.touch_or_insert(active_sid).commit(42);

        // Flood with 200 distinct sessions while periodically refreshing active_sid.
        for i in 1u64..=200 {
            let flood_sid = i.to_be_bytes();
            let _ = table.touch_or_insert(flood_sid);
            if i % 8 == 0 {
                // Keep active session warm.
                let g = table.touch_or_insert(active_sid);
                assert_eq!(g.last_seen(), Some(42));
            }
        }
        assert_eq!(table.len(), 16);
        assert!(
            table.contains(&active_sid),
            "active lowest-ID session must NOT be evicted by LRU flood"
        );
        assert_eq!(table.touch_or_insert(active_sid).last_seen(), Some(42));
    }
}
