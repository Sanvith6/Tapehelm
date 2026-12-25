//! `th-sync`: Pure-Rust ChaCha20-Poly1305 AEAD RPC tunnel (Protocol v2) and deterministic WAL mirror sync.

pub mod crypto;
pub mod mirror;
pub mod protocol;

pub use crypto::{
    ReplayGuard, SessionLruTable, SyncCipher, SyncError, DIR_C2S, DIR_S2C, FRAME_HEADER_LEN,
    SESSION_ID_LEN,
};
pub use mirror::WalMirror;
pub use protocol::{PaperOrderDto, SyncRequest, SyncResponse};
