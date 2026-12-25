//! Pure-Rust HKDF-SHA256 + ChaCha20-Poly1305 AEAD wire codec with replay protection.
//!
//! Wire frame layout:
//! `[direction: u8 (1=C2S, 2=S2C) | session_salt: [u8; 3] | counter: u64 LE | ciphertext_and_tag]`
//! The 12-byte prefix `[0..12]` serves as both the AEAD nonce and associated data (AAD).

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Nonce};
use hkdf::Hkdf;
use sha2::Sha256;
use thiserror::Error;

/// Client-to-server direction byte.
pub const DIR_C2S: u8 = 1;
/// Server-to-client direction byte.
pub const DIR_S2C: u8 = 2;
/// Fixed length of the nonce/AAD frame header (`1 + 3 + 8`).
pub const NONCE_HEADER_LEN: usize = 12;

/// Errors raised by encrypted sync framing, replay detection, or WAL mirroring.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SyncError {
    /// AEAD key derivation failed.
    #[error("key derivation error: {0}")]
    KeyDerivation(&'static str),
    /// Frame shorter than nonce header + Poly1305 tag.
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

/// AEAD cipher session derived from a shared 256-bit token via HKDF-SHA256.
pub struct SyncCipher {
    cipher: ChaCha20Poly1305,
    session_salt: [u8; 3],
}

impl SyncCipher {
    /// Derives a ChaCha20-Poly1305 key from `shared_token` using HKDF-SHA256.
    pub fn from_token(shared_token: &str, session_salt: [u8; 3]) -> Result<Self, SyncError> {
        let hk = Hkdf::<Sha256>::new(Some(b"tapehelm-sync-v1"), shared_token.as_bytes());
        let mut key = [0u8; 32];
        hk.expand(b"aead-key", &mut key)
            .map_err(|_| SyncError::KeyDerivation("hkdf expand failed"))?;
        let cipher = ChaCha20Poly1305::new_from_slice(&key)
            .map_err(|_| SyncError::KeyDerivation("invalid key length"))?;
        Ok(Self {
            cipher,
            session_salt,
        })
    }

    /// Encrypts `plaintext` with `direction` and strictly monotonic `counter`.
    pub fn seal(
        &self,
        direction: u8,
        counter: u64,
        plaintext: &[u8],
    ) -> Result<Vec<u8>, SyncError> {
        let mut prefix = [0u8; NONCE_HEADER_LEN];
        prefix[0] = direction;
        prefix[1..4].copy_from_slice(&self.session_salt);
        prefix[4..12].copy_from_slice(&counter.to_le_bytes());

        let nonce = Nonce::from_slice(&prefix);
        let ciphertext = self
            .cipher
            .encrypt(
                nonce,
                Payload {
                    msg: plaintext,
                    aad: &prefix,
                },
            )
            .map_err(|_| SyncError::DecryptionFailed)?;

        let mut frame = Vec::with_capacity(NONCE_HEADER_LEN + ciphertext.len());
        frame.extend_from_slice(&prefix);
        frame.extend_from_slice(&ciphertext);
        Ok(frame)
    }

    /// Decrypts and authenticates `frame`, enforcing `expected_direction` and `replay_guard`.
    pub fn open(
        &self,
        expected_direction: u8,
        frame: &[u8],
        replay_guard: &mut ReplayGuard,
    ) -> Result<Vec<u8>, SyncError> {
        if frame.len() < NONCE_HEADER_LEN + 16 {
            return Err(SyncError::FrameTooShort(frame.len()));
        }
        let prefix: &[u8; NONCE_HEADER_LEN] = frame[..NONCE_HEADER_LEN]
            .try_into()
            .map_err(|_| SyncError::FrameTooShort(frame.len()))?;
        let dir = prefix[0];
        if dir != expected_direction {
            return Err(SyncError::InvalidDirection {
                expected: expected_direction,
                got: dir,
            });
        }
        let counter = u64::from_le_bytes([
            prefix[4], prefix[5], prefix[6], prefix[7], prefix[8], prefix[9], prefix[10],
            prefix[11],
        ]);
        replay_guard.check_pre(counter)?;

        let nonce = Nonce::from_slice(prefix);
        let plaintext = self
            .cipher
            .decrypt(
                nonce,
                Payload {
                    msg: &frame[NONCE_HEADER_LEN..],
                    aad: prefix,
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
    /// Creates a new replay guard accepting any first counter `>= 1` (or `>= 0`).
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

    /// Returns the highest authenticated counter seen so far.
    #[must_use]
    pub const fn last_seen(&self) -> Option<u64> {
        self.last_seen
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn aead_roundtrip_tamper_replay_and_wrong_token() {
        let c_tx = SyncCipher::from_token("shared-256-bit-token", [1, 2, 3]).unwrap();
        let s_rx = SyncCipher::from_token("shared-256-bit-token", [1, 2, 3]).unwrap();
        let wrong = SyncCipher::from_token("wrong-token", [1, 2, 3]).unwrap();
        let mut guard = ReplayGuard::new();

        let frame1 = c_tx.seal(DIR_C2S, 1, b"hello-tapehelm").unwrap();
        let pt1 = s_rx.open(DIR_C2S, &frame1, &mut guard).unwrap();
        assert_eq!(pt1, b"hello-tapehelm");

        // Replaying counter 1 must fail with ReplayDetected.
        assert!(matches!(
            s_rx.open(DIR_C2S, &frame1, &mut guard),
            Err(SyncError::ReplayDetected {
                got: 1,
                last_seen: 1
            })
        ));

        // 1-bit ciphertext flip must fail with DecryptionFailed.
        let mut tampered = c_tx.seal(DIR_C2S, 2, b"payload").unwrap();
        let last = tampered.len() - 1;
        tampered[last] ^= 0x01;
        assert!(matches!(
            s_rx.open(DIR_C2S, &tampered, &mut guard),
            Err(SyncError::DecryptionFailed)
        ));

        // Wrong token must fail with DecryptionFailed.
        let frame2 = c_tx.seal(DIR_C2S, 2, b"secret").unwrap();
        assert!(matches!(
            wrong.open(DIR_C2S, &frame2, &mut guard),
            Err(SyncError::DecryptionFailed)
        ));

        // Valid counter 2 still works because failed decrypts never advanced the guard.
        assert_eq!(s_rx.open(DIR_C2S, &frame2, &mut guard).unwrap(), b"secret");
    }
}
