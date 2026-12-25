//! `th-sync`: Pure-Rust ChaCha20-Poly1305 AEAD RPC tunnel and deterministic WAL mirror sync.

pub mod crypto;
pub mod mirror;
pub mod protocol;

pub use crypto::{ReplayGuard, SyncCipher, SyncError, DIR_C2S, DIR_S2C, NONCE_HEADER_LEN};
pub use mirror::WalMirror;
pub use protocol::{PaperOrderDto, SyncRequest, SyncResponse};
