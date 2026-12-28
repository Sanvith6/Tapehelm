//! Two-Key Human-in-the-Loop Approval Engine with canonical SHA-256 payload binding,
//! CSPRNG 4-character confirmation codes, strict single-use atomic claims, and WAL audit hooks.

use crate::security::constant_time_eq;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::VecDeque;

const MAX_APPROVAL_HISTORY: usize = 200;
/// Unambiguous 32-char alphabet (omits 0/O, 1/I/L) for human 4-char confirmation codes.
const CODE_ALPHABET: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

/// Lifecycle state of a single-use human approval request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalStatus {
    /// Waiting for human confirmation in browser UI or interactive TTY.
    Pending,
    /// Approved by human with matching 4-char code; awaiting single-use atomic claim.
    Approved,
    /// Explicitly rejected by human operator.
    Rejected,
    /// TTL elapsed before approval/claim.
    Expired,
    /// Atomically claimed by `tapehelm kite` for single-use direct execution.
    Consumed,
    /// Real `kite` subprocess completed with exit code `0`.
    Executed,
    /// Real `kite` subprocess exited non-zero or failed to spawn.
    ExecutionFailed,
}

impl ApprovalStatus {
    /// Returns the canonical snake_case string label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Approved => "approved",
            Self::Rejected => "rejected",
            Self::Expired => "expired",
            Self::Consumed => "consumed",
            Self::Executed => "executed",
            Self::ExecutionFailed => "execution_failed",
        }
    }
}

/// Complete record of a single human-approval request (zero floats; integer paise only).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingApproval {
    /// Unique approval ID (e.g. `APR-000001`).
    pub id: String,
    /// 4-character CSPRNG uppercase confirmation code (NEVER returned by `POST /api/approvals` or `/status`).
    pub code: String,
    /// Exact argument vector for `kite` (never shell-concatenated).
    pub argv: Vec<String>,
    /// Official `kite-cli` write family (`orders`, `gtt`, `portfolio`, `alerts`, `watchlist`, `request`, `mf`, `baskets`).
    pub command_family: String,
    /// Length-prefixed canonical SHA-256 hex digest of `argv`.
    pub payload_sha256: String,
    /// Optional parsed trading symbol for display.
    pub symbol: Option<String>,
    /// Optional parsed side (`BUY`/`SELL`) for display.
    pub side: Option<String>,
    /// Optional parsed integer quantity for display.
    pub quantity: Option<i64>,
    /// Optional estimated order value in integer paise (`i64`).
    pub estimated_value_paise: Option<i64>,
    /// Current lifecycle state.
    pub status: ApprovalStatus,
    /// Creation timestamp in UTC epoch milliseconds.
    pub created_at_epoch_ms: i64,
    /// Hard expiry timestamp in UTC epoch milliseconds.
    pub expires_at_epoch_ms: i64,
    /// Decision timestamp in UTC epoch milliseconds, if decided.
    pub decided_at_epoch_ms: Option<i64>,
    /// Decision channel (`"console_ui"` or `"cli_tty"`), if decided.
    pub decided_by: Option<String>,
    /// Optional human rejection reason.
    pub reject_reason: Option<String>,
    /// Strict single-use consumption lock.
    pub consumed: bool,
    /// Optional final exit code after execution.
    pub exit_code: Option<i32>,
}

/// Structured error returned by [`ApprovalQueue`] state transitions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalError {
    /// Machine-readable stable rule/error code.
    pub code: &'static str,
    /// Human-readable explanation.
    pub message: String,
}

impl ApprovalError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

/// Computes a collision-free length-prefixed canonical SHA-256 hex digest over `argv`.
#[must_use]
pub fn canonical_argv_sha256(argv: &[String]) -> String {
    let mut hasher = Sha256::new();
    let count = u32::try_from(argv.len()).unwrap_or(u32::MAX);
    hasher.update(count.to_le_bytes());
    for arg in argv {
        let len = u32::try_from(arg.len()).unwrap_or(u32::MAX);
        hasher.update(len.to_le_bytes());
        hasher.update(arg.as_bytes());
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        hex.push_str(&format!("{b:02x}"));
    }
    hex
}

/// Generates a 4-character CSPRNG confirmation code from [`CODE_ALPHABET`].
pub fn generate_confirmation_code() -> Result<String, ApprovalError> {
    let mut bytes = [0u8; 4];
    getrandom::getrandom(&mut bytes)
        .map_err(|e| ApprovalError::new("CSPRNG_ERROR", format!("failed to generate code: {e}")))?;
    let mut code = String::with_capacity(4);
    for b in bytes {
        let idx = usize::from(b & 0x1F);
        code.push(char::from(CODE_ALPHABET[idx]));
    }
    Ok(code)
}

/// Parameters for queuing a new human-approval request.
#[derive(Debug, Clone)]
pub struct QueueApprovalParams {
    /// Exact `kite` argument vector.
    pub argv: Vec<String>,
    /// Command family label.
    pub command_family: String,
    /// Optional symbol for UI/CLI display.
    pub symbol: Option<String>,
    /// Optional side for UI/CLI display.
    pub side: Option<String>,
    /// Optional quantity for UI/CLI display.
    pub quantity: Option<i64>,
    /// Optional estimated order value in paise (`i64`).
    pub estimated_value_paise: Option<i64>,
    /// TTL window in seconds (`15..=300`).
    pub ttl_secs: u64,
}

/// In-memory bounded approval queue with strict single-use claims and fail-closed expiry.
#[derive(Debug, Default)]
pub struct ApprovalQueue {
    seq: u64,
    items: VecDeque<PendingApproval>,
}

impl ApprovalQueue {
    /// Creates an empty approval queue.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Marks any `Pending` or unconsumed `Approved` entries past `expires_at_epoch_ms` as `Expired`.
    /// Returns the IDs newly transitioned to `Expired` so callers can append WAL markers.
    pub fn expire_stale(&mut self, now_ms: i64) -> Vec<String> {
        let mut expired = Vec::new();
        for item in &mut self.items {
            if matches!(item.status, ApprovalStatus::Pending | ApprovalStatus::Approved)
                && !item.consumed
                && now_ms > item.expires_at_epoch_ms
            {
                item.status = ApprovalStatus::Expired;
                expired.push(item.id.clone());
            }
        }
        expired
    }

    /// Queues a new pending approval (rejects if `kill_switch_tripped` or `argv` is empty).
    pub fn queue(
        &mut self,
        params: QueueApprovalParams,
        kill_switch_tripped: bool,
        now_ms: i64,
    ) -> Result<PendingApproval, ApprovalError> {
        if kill_switch_tripped {
            return Err(ApprovalError::new(
                "KILL_SWITCH_LATCHED",
                "Kill Switch is latched; refusing to queue live approval.",
            ));
        }
        if params.argv.is_empty() {
            return Err(ApprovalError::new(
                "EMPTY_ARGV",
                "Approval argv cannot be empty.",
            ));
        }
        let ttl_clamped = params.ttl_secs.clamp(
            th_risk::MIN_APPROVAL_TTL_SECS,
            th_risk::MAX_APPROVAL_TTL_SECS,
        );
        let ttl_ms = i64::try_from(ttl_clamped).unwrap_or(60).saturating_mul(1_000);
        let code = generate_confirmation_code()?;
        self.seq = self.seq.saturating_add(1);
        let id = format!("APR-{:06}", self.seq);
        let payload_sha256 = canonical_argv_sha256(&params.argv);

        let record = PendingApproval {
            id,
            code,
            argv: params.argv,
            command_family: params.command_family,
            payload_sha256,
            symbol: params.symbol,
            side: params.side,
            quantity: params.quantity,
            estimated_value_paise: params.estimated_value_paise,
            status: ApprovalStatus::Pending,
            created_at_epoch_ms: now_ms,
            expires_at_epoch_ms: now_ms.saturating_add(ttl_ms),
            decided_at_epoch_ms: None,
            decided_by: None,
            reject_reason: None,
            consumed: false,
            exit_code: None,
        };
        self.items.push_front(record.clone());
        while self.items.len() > MAX_APPROVAL_HISTORY {
            let _ = self.items.pop_back();
        }
        Ok(record)
    }

    /// Lists all recent approvals (newest first) after expiring stale entries.
    pub fn list(&mut self, now_ms: i64) -> (Vec<PendingApproval>, Vec<String>) {
        let expired = self.expire_stale(now_ms);
        (self.items.iter().cloned().collect(), expired)
    }

    /// Looks up a single approval by ID after expiring stale entries.
    pub fn get(&mut self, id: &str, now_ms: i64) -> (Option<PendingApproval>, Vec<String>) {
        let expired = self.expire_stale(now_ms);
        let found = self.items.iter().find(|i| i.id == id).cloned();
        (found, expired)
    }

    /// Approves a pending item ONLY if Kill Switch is active, unexpired, and `code` matches.
    pub fn approve(
        &mut self,
        id: &str,
        supplied_code: &str,
        decided_by: &str,
        kill_switch_tripped: bool,
        now_ms: i64,
    ) -> Result<(PendingApproval, Vec<String>), ApprovalError> {
        let expired = self.expire_stale(now_ms);
        if kill_switch_tripped {
            return Err(ApprovalError::new(
                "KILL_SWITCH_LATCHED",
                "Cannot approve while Kill Switch is latched.",
            ));
        }
        let Some(item) = self.items.iter_mut().find(|i| i.id == id) else {
            return Err(ApprovalError::new(
                "APPROVAL_NOT_FOUND",
                format!("Approval '{id}' not found."),
            ));
        };
        match item.status {
            ApprovalStatus::Expired => {
                return Err(ApprovalError::new(
                    "APPROVAL_EXPIRED",
                    format!("Approval '{id}' has expired."),
                ));
            }
            ApprovalStatus::Pending => {}
            other => {
                return Err(ApprovalError::new(
                    "APPROVAL_NOT_PENDING",
                    format!("Approval '{id}' is already in state '{}'.", other.as_str()),
                ));
            }
        }
        let normalized = supplied_code.trim().to_ascii_uppercase();
        if !constant_time_eq(normalized.as_bytes(), item.code.as_bytes()) {
            return Err(ApprovalError::new(
                "INVALID_CONFIRMATION_CODE",
                "Confirmation code does not match.",
            ));
        }
        item.status = ApprovalStatus::Approved;
        item.decided_at_epoch_ms = Some(now_ms);
        item.decided_by = Some(decided_by.to_owned());
        Ok((item.clone(), expired))
    }

    /// Rejects a `Pending` (or unconsumed `Approved`) approval.
    pub fn reject(
        &mut self,
        id: &str,
        reason: Option<String>,
        decided_by: &str,
        now_ms: i64,
    ) -> Result<(PendingApproval, Vec<String>), ApprovalError> {
        let expired = self.expire_stale(now_ms);
        let Some(item) = self.items.iter_mut().find(|i| i.id == id) else {
            return Err(ApprovalError::new(
                "APPROVAL_NOT_FOUND",
                format!("Approval '{id}' not found."),
            ));
        };
        if item.consumed {
            return Err(ApprovalError::new(
                "APPROVAL_ALREADY_CONSUMED",
                format!("Approval '{id}' was already consumed for execution."),
            ));
        }
        if !matches!(item.status, ApprovalStatus::Pending | ApprovalStatus::Approved) {
            return Err(ApprovalError::new(
                "APPROVAL_NOT_REJECTABLE",
                format!("Approval '{id}' is in state '{}'.", item.status.as_str()),
            ));
        }
        item.status = ApprovalStatus::Rejected;
        item.decided_at_epoch_ms = Some(now_ms);
        item.decided_by = Some(decided_by.to_owned());
        item.reject_reason = reason.filter(|r| !r.trim().is_empty());
        Ok((item.clone(), expired))
    }

    /// Atomically claims an approved item for strict single-use execution.
    pub fn claim(
        &mut self,
        id: &str,
        expected_payload_sha256: &str,
        kill_switch_tripped: bool,
        now_ms: i64,
    ) -> Result<(PendingApproval, Vec<String>), ApprovalError> {
        let expired = self.expire_stale(now_ms);
        if kill_switch_tripped {
            return Err(ApprovalError::new(
                "KILL_SWITCH_LATCHED",
                "Kill Switch latched before execution claim; aborting.",
            ));
        }
        let Some(item) = self.items.iter_mut().find(|i| i.id == id) else {
            return Err(ApprovalError::new(
                "APPROVAL_NOT_FOUND",
                format!("Approval '{id}' not found."),
            ));
        };
        if item.consumed {
            return Err(ApprovalError::new(
                "APPROVAL_ALREADY_CONSUMED",
                format!("Approval '{id}' has already been consumed."),
            ));
        }
        match item.status {
            ApprovalStatus::Expired => {
                return Err(ApprovalError::new(
                    "APPROVAL_EXPIRED",
                    format!("Approval '{id}' expired before claim."),
                ));
            }
            ApprovalStatus::Approved => {}
            other => {
                return Err(ApprovalError::new(
                    "APPROVAL_NOT_APPROVED",
                    format!("Approval '{id}' is in state '{}', not approved.", other.as_str()),
                ));
            }
        }
        let supplied_hash = expected_payload_sha256.trim().to_ascii_lowercase();
        if !constant_time_eq(supplied_hash.as_bytes(), item.payload_sha256.as_bytes()) {
            return Err(ApprovalError::new(
                "PAYLOAD_HASH_MISMATCH",
                "Claimed payload SHA-256 does not match the approved argv.",
            ));
        }
        item.consumed = true;
        item.status = ApprovalStatus::Consumed;
        Ok((item.clone(), expired))
    }

    /// Records final subprocess outcome (`Consumed -> Executed | ExecutionFailed`).
    pub fn complete(
        &mut self,
        id: &str,
        success: bool,
        exit_code: i32,
    ) -> Result<PendingApproval, ApprovalError> {
        let Some(item) = self.items.iter_mut().find(|i| i.id == id) else {
            return Err(ApprovalError::new(
                "APPROVAL_NOT_FOUND",
                format!("Approval '{id}' not found."),
            ));
        };
        if item.status != ApprovalStatus::Consumed {
            return Err(ApprovalError::new(
                "APPROVAL_NOT_CONSUMED",
                format!("Approval '{id}' is in state '{}', expected consumed.", item.status.as_str()),
            ));
        }
        item.status = if success {
            ApprovalStatus::Executed
        } else {
            ApprovalStatus::ExecutionFailed
        };
        item.exit_code = Some(exit_code);
        Ok(item.clone())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn sample_params() -> QueueApprovalParams {
        QueueApprovalParams {
            argv: vec![
                "orders".into(),
                "place".into(),
                "--tradingsymbol".into(),
                "INFY".into(),
                "--confirm".into(),
            ],
            command_family: "orders".into(),
            symbol: Some("INFY".into()),
            side: Some("BUY".into()),
            quantity: Some(10),
            estimated_value_paise: Some(1_500_000),
            ttl_secs: 60,
        }
    }

    #[test]
    fn canonical_sha256_prevents_boundary_collisions() {
        let a = vec!["ab".to_owned(), "c".to_owned()];
        let b = vec!["a".to_owned(), "bc".to_owned()];
        assert_ne!(canonical_argv_sha256(&a), canonical_argv_sha256(&b));
        assert_eq!(canonical_argv_sha256(&a).len(), 64);
    }

    #[test]
    fn approve_claim_replay_wrong_code_tamper_and_expiry() {
        let mut q = ApprovalQueue::new();
        let now = 1_000_000_i64;
        let rec = q.queue(sample_params(), false, now).unwrap();
        assert_eq!(rec.code.len(), 4);
        assert_eq!(rec.status, ApprovalStatus::Pending);

        // Wrong code fails
        let bad_code = q.approve(&rec.id, "ZZZZ", "cli_tty", false, now + 1000);
        if rec.code != "ZZZZ" {
            assert_eq!(bad_code.unwrap_err().code, "INVALID_CONFIRMATION_CODE");
        }

        // Kill switch latched blocks approve
        let ks = q.approve(&rec.id, &rec.code, "cli_tty", true, now + 1000);
        assert_eq!(ks.unwrap_err().code, "KILL_SWITCH_LATCHED");

        // Valid case-insensitive approve succeeds
        let (approved, _) = q
            .approve(&rec.id, &rec.code.to_ascii_lowercase(), "console_ui", false, now + 2000)
            .unwrap();
        assert_eq!(approved.status, ApprovalStatus::Approved);

        // Tampered payload hash fails claim
        let bad_hash = q.claim(&rec.id, "0000", false, now + 3000);
        assert_eq!(bad_hash.unwrap_err().code, "PAYLOAD_HASH_MISMATCH");

        // Valid single-use claim succeeds
        let (claimed, _) = q.claim(&rec.id, &rec.payload_sha256, false, now + 3000).unwrap();
        assert_eq!(claimed.status, ApprovalStatus::Consumed);
        assert!(claimed.consumed);

        // Second claim MUST fail with APPROVAL_ALREADY_CONSUMED
        let replay = q.claim(&rec.id, &rec.payload_sha256, false, now + 3500);
        assert_eq!(replay.unwrap_err().code, "APPROVAL_ALREADY_CONSUMED");

        // Complete transitions to Executed
        let done = q.complete(&rec.id, true, 0).unwrap();
        assert_eq!(done.status, ApprovalStatus::Executed);

        // Expiry check
        let rec2 = q.queue(sample_params(), false, now).unwrap();
        let exp = q.approve(&rec2.id, &rec2.code, "cli_tty", false, now + 61_000);
        assert_eq!(exp.unwrap_err().code, "APPROVAL_EXPIRED");
    }
}
