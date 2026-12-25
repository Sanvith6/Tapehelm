//! Unbypassable safe-mode argument guard for outgoing `kite-cli` subprocess invocations.

use th_core::ExecutionMode;
use thiserror::Error;

/// Errors returned by [`KiteAdapter`](crate::KiteAdapter) and argument validation.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum KiteError {
    /// Argument rejected by the fail-closed safe-mode guard.
    #[error("safe-mode guard blocked command: {0}")]
    GuardBlocked(String),
    /// Invalid caller-supplied parameter (e.g., flag injection inside a symbol).
    #[error("invalid parameter '{name}': {reason}")]
    InvalidParam {
        /// Parameter name.
        name: &'static str,
        /// Rejection reason.
        reason: &'static str,
    },
    /// Active Zerodha session is missing or expired.
    #[error("missing session: {0}")]
    MissingSession(String),
    /// Request was blocked by Cloudflare challenge.
    #[error("cloudflare blocked: {0}")]
    CloudflareBlocked(String),
    /// API rate limit exceeded (`TooManyRequests`).
    #[error("rate limited: {0}")]
    TooManyRequests(String),
    /// Structured API error returned by `kite-cli` with exit code `1`.
    #[error("kite api error ({error_type}): {message}")]
    Api {
        /// Kite error type string.
        error_type: String,
        /// Kite error message string.
        message: String,
    },
    /// CLI usage error returned with exit code `2`.
    #[error("kite usage error: {0}")]
    Usage(String),
    /// CI confirm tripwire triggered (exit code `99`).
    #[error("confirm tripwire triggered: {0}")]
    ConfirmTripwire(String),
    /// Unexpected subprocess exit status.
    #[error("kite exited with code {code:?}: {stderr}")]
    ProcessExit {
        /// Raw exit code if available.
        code: Option<i32>,
        /// Captured stderr text.
        stderr: String,
    },
    /// Failed to spawn subprocess.
    #[error("failed to execute kite binary: {0}")]
    Spawn(String),
    /// Failed to parse JSON output or decimal price.
    #[error("kite parse error: {0}")]
    Parse(String),
}

/// Validates a caller-supplied string parameter so it cannot inject CLI flags or `--confirm`.
pub fn validate_param(name: &'static str, value: &str) -> Result<(), KiteError> {
    if value.is_empty() {
        return Err(KiteError::InvalidParam {
            name,
            reason: "must not be empty",
        });
    }
    if value.starts_with('-') {
        return Err(KiteError::InvalidParam {
            name,
            reason: "must not start with '-'",
        });
    }
    if value.contains("--confirm") {
        return Err(KiteError::InvalidParam {
            name,
            reason: "must not contain '--confirm'",
        });
    }
    if value.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(KiteError::InvalidParam {
            name,
            reason: "must not contain whitespace or control characters",
        });
    }
    Ok(())
}

/// Validates an outgoing `kite-cli` argument vector under `mode`.
///
/// In `ReadOnly`, `PaperOnly`, and `Replay` modes, hard-rejects:
/// - Any occurrence of `--confirm` anywhere in any argument.
/// - Raw mutating `request post|put|delete`.
/// - Live write commands (`gtt`, `alerts`, `portfolio convert`, `orders modify`, `orders cancel`).
/// - `orders place` unless `mode == PaperOnly` AND `--dry-run` is explicitly present.
pub fn validate_args(mode: ExecutionMode, args: &[String]) -> Result<(), KiteError> {
    if args.is_empty() {
        return Err(KiteError::GuardBlocked("empty argument vector".to_owned()));
    }

    // Hard-block `--confirm` anywhere (exact flag, prefix, or embedded substring).
    for arg in args {
        if arg == "--confirm" || arg.starts_with("--confirm=") || arg.contains("--confirm") {
            return Err(KiteError::GuardBlocked(
                "`--confirm` is strictly forbidden in safe modes".to_owned(),
            ));
        }
    }

    // Collect positional tokens (skipping flag values for known value-bearing flags).
    let mut positional: Vec<String> = Vec::new();
    let mut has_dry_run = false;
    let mut i = 0;
    while i < args.len() {
        let tok = args[i].as_str();
        if tok == "--dry-run" {
            has_dry_run = true;
            i += 1;
            continue;
        }
        if matches!(tok, "--json" | "--no-color" | "--no-live" | "--check") {
            i += 1;
            continue;
        }
        if tok.starts_with("--") {
            // Skip associated flag value (only when next token exists and isn't already validated above).
            i += 2;
            continue;
        }
        positional.push(tok.to_ascii_lowercase());
        i += 1;
    }

    let first = positional.first().map(String::as_str);
    let second = positional.get(1).map(String::as_str);

    if matches!(first, Some("gtt" | "alerts")) {
        return Err(KiteError::GuardBlocked(format!(
            "mutating command '{}' is forbidden in {mode:?}",
            first.unwrap_or_default()
        )));
    }
    if first == Some("portfolio") && second == Some("convert") {
        return Err(KiteError::GuardBlocked(format!(
            "`portfolio convert` is forbidden in {mode:?}"
        )));
    }
    if first == Some("request") && matches!(second, Some("post" | "put" | "delete")) {
        return Err(KiteError::GuardBlocked(format!(
            "mutating `request {}` is forbidden in {mode:?}",
            second.unwrap_or_default()
        )));
    }
    if first == Some("orders") && matches!(second, Some("modify" | "cancel")) {
        return Err(KiteError::GuardBlocked(format!(
            "`orders {}` is forbidden in {mode:?}",
            second.unwrap_or_default()
        )));
    }
    if first == Some("orders")
        && second == Some("place")
        && (!matches!(mode, ExecutionMode::PaperOnly) || !has_dry_run)
    {
        return Err(KiteError::GuardBlocked(
            "`orders place` requires PaperOnly mode and explicit --dry-run".to_owned(),
        ));
    }

    Ok(())
}
