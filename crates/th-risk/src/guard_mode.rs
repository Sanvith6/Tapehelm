//! TTY-locked guard-mode configuration persisted at `~/.tapehelm/guard_mode.json`.
//!
//! Defaults and fails closed to [`GuardMode::Paper`] whenever the file is missing,
//! unreadable, or malformed. All monetary caps use strict integer paise (`i64`) — zero floats.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Default human approval window in seconds.
pub const DEFAULT_APPROVAL_TTL_SECS: u64 = 60;
/// Minimum permitted human approval window in seconds.
pub const MIN_APPROVAL_TTL_SECS: u64 = 15;
/// Maximum permitted human approval window in seconds.
pub const MAX_APPROVAL_TTL_SECS: u64 = 300;

/// Active guard execution mode persisted in `~/.tapehelm/guard_mode.json`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GuardMode {
    /// Default fail-closed L2 paper simulation mode.
    #[default]
    Paper,
    /// Two-key human approval mode (Phase 2 approval engine gate).
    Approve,
}

impl GuardMode {
    /// Returns the canonical lowercase CLI/JSON string (`"paper"` or `"approve"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Paper => "paper",
            Self::Approve => "approve",
        }
    }
}

/// Persisted `~/.tapehelm/guard_mode.json` state (strict integer math — zero floats).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuardModeConfig {
    /// Active guard mode (`paper` or `approve`).
    pub mode: GuardMode,
    /// Optional single-order fat-finger cap in paise (`100` paise = `1` INR).
    #[serde(default)]
    pub max_order_value_paise: Option<i64>,
    /// Approval request time-to-live in seconds (`15..=300`, default `60`).
    #[serde(default = "default_approval_ttl_secs")]
    pub approval_ttl_secs: u64,
    /// UTC epoch milliseconds when this configuration was last updated.
    #[serde(default)]
    pub updated_at_epoch_ms: i64,
}

const fn default_approval_ttl_secs() -> u64 {
    DEFAULT_APPROVAL_TTL_SECS
}

impl Default for GuardModeConfig {
    fn default() -> Self {
        Self {
            mode: GuardMode::Paper,
            max_order_value_paise: None,
            approval_ttl_secs: DEFAULT_APPROVAL_TTL_SECS,
            updated_at_epoch_ms: 0,
        }
    }
}

/// Returns current UTC epoch milliseconds.
#[must_use]
pub fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0_i64, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// Parses a whole-rupee CLI string into exact integer paise (`checked_mul(100)`, zero floats).
pub fn parse_inr_to_paise(raw: &str) -> Result<i64, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("max-order-value-inr cannot be empty".to_owned());
    }
    let rupees: i64 = trimmed
        .parse()
        .map_err(|_| format!("invalid whole-rupee integer for --max-order-value-inr: '{raw}'"))?;
    if rupees <= 0 {
        return Err("--max-order-value-inr must be a positive whole-rupee integer".to_owned());
    }
    rupees
        .checked_mul(100)
        .ok_or_else(|| format!("--max-order-value-inr overflows i64 paise: '{raw}'"))
}

/// Validates that `secs` lies strictly within `15..=300`.
pub fn validate_approval_ttl(secs: u64) -> Result<u64, String> {
    if !(MIN_APPROVAL_TTL_SECS..=MAX_APPROVAL_TTL_SECS).contains(&secs) {
        return Err(format!(
            "--ttl must be between {MIN_APPROVAL_TTL_SECS} and {MAX_APPROVAL_TTL_SECS} seconds (got {secs})"
        ));
    }
    Ok(secs)
}

/// Resolves the canonical `~/.tapehelm/guard_mode.json` path using `USERPROFILE` / `HOME`.
#[must_use]
pub fn resolve_guard_mode_path() -> Option<PathBuf> {
    let home = std::env::var_os("USERPROFILE")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("HOME").filter(|v| !v.is_empty()))
        .map(PathBuf::from)?;
    Some(home.join(".tapehelm").join("guard_mode.json"))
}

/// Loads `~/.tapehelm/guard_mode.json`, failing closed to [`GuardMode::Paper`] on any error.
#[must_use]
pub fn load_guard_mode() -> GuardModeConfig {
    let Some(path) = resolve_guard_mode_path() else {
        return GuardModeConfig::default();
    };
    load_guard_mode_from_path(&path)
}

/// Loads [`GuardModeConfig`] from `path`, failing closed to [`GuardMode::Paper`] if missing,
/// unreadable, malformed JSON, or containing out-of-range fields.
#[must_use]
pub fn load_guard_mode_from_path(path: &Path) -> GuardModeConfig {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return GuardModeConfig::default();
    };
    let Ok(cfg) = serde_json::from_str::<GuardModeConfig>(&raw) else {
        return GuardModeConfig::default();
    };
    if validate_approval_ttl(cfg.approval_ttl_secs).is_err() {
        return GuardModeConfig::default();
    }
    if let Some(paise) = cfg.max_order_value_paise {
        if paise <= 0 {
            return GuardModeConfig::default();
        }
    }
    cfg
}

/// Atomically persists `cfg` to `~/.tapehelm/guard_mode.json` via temp-file + rename.
pub fn save_guard_mode_atomic(cfg: &GuardModeConfig) -> Result<PathBuf, String> {
    let path = resolve_guard_mode_path()
        .ok_or_else(|| "could not resolve home directory for ~/.tapehelm/guard_mode.json".to_owned())?;
    save_guard_mode_atomic_to_path(&path, cfg)?;
    Ok(path)
}

/// Atomically persists `cfg` to `path` via sibling temp-file + rename.
pub fn save_guard_mode_atomic_to_path(path: &Path, cfg: &GuardModeConfig) -> Result<(), String> {
    validate_approval_ttl(cfg.approval_ttl_secs)?;
    if let Some(paise) = cfg.max_order_value_paise {
        if paise <= 0 {
            return Err("max_order_value_paise must be positive when set".to_owned());
        }
    }
    let parent = path
        .parent()
        .ok_or_else(|| format!("invalid guard_mode path '{}'", path.display()))?;
    std::fs::create_dir_all(parent)
        .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;

    let encoded = serde_json::to_string_pretty(cfg)
        .map_err(|e| format!("failed to serialize guard_mode.json: {e}"))?;
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0_u128, |d| d.as_nanos());
    let tmp_name = format!(".guard_mode.{}.{nanos}.tmp", std::process::id());
    let tmp_path = parent.join(tmp_name);

    write_private_guard_file(&tmp_path, format!("{encoded}\n").as_bytes())?;
    if let Err(e) = std::fs::rename(&tmp_path, path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(format!("failed to atomically replace {}: {e}", path.display()));
    }
    Ok(())
}

#[cfg(unix)]
fn write_private_guard_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| format!("failed to create {}: {e}", path.display()))?;
    f.set_permissions(std::fs::Permissions::from_mode(0o600))
        .map_err(|e| format!("failed to set 0600 permissions on {}: {e}", path.display()))?;
    f.write_all(bytes)
        .map_err(|e| format!("failed to write {}: {e}", path.display()))?;
    f.sync_all()
        .map_err(|e| format!("failed to sync {}: {e}", path.display()))?;
    Ok(())
}

#[cfg(not(unix))]
fn write_private_guard_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| format!("failed to create {}: {e}", path.display()))?;
    f.write_all(bytes)
        .map_err(|e| format!("failed to write {}: {e}", path.display()))?;
    f.sync_all()
        .map_err(|e| format!("failed to sync {}: {e}", path.display()))?;
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn missing_and_malformed_guard_mode_fail_closed_to_paper() {
        let dir = std::env::temp_dir().join(format!(
            "tapehelm_gm_test_{}_{}",
            std::process::id(),
            now_epoch_ms()
        ));
        let _ = std::fs::create_dir_all(&dir);
        let missing = dir.join("does_not_exist.json");
        assert_eq!(load_guard_mode_from_path(&missing).mode, GuardMode::Paper);
        assert_eq!(
            load_guard_mode_from_path(&missing).approval_ttl_secs,
            DEFAULT_APPROVAL_TTL_SECS
        );

        let bad = dir.join("bad.json");
        std::fs::write(&bad, "{not valid json").unwrap();
        assert_eq!(load_guard_mode_from_path(&bad).mode, GuardMode::Paper);

        let bad_ttl = dir.join("bad_ttl.json");
        std::fs::write(
            &bad_ttl,
            r#"{"mode":"approve","approval_ttl_secs":5,"updated_at_epoch_ms":1}"#,
        )
        .unwrap();
        assert_eq!(load_guard_mode_from_path(&bad_ttl).mode, GuardMode::Paper);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn atomic_save_and_reload_roundtrips_integer_paise() {
        let dir = std::env::temp_dir().join(format!(
            "tapehelm_gm_rt_{}_{}",
            std::process::id(),
            now_epoch_ms()
        ));
        let path = dir.join("guard_mode.json");
        let cfg = GuardModeConfig {
            mode: GuardMode::Approve,
            max_order_value_paise: Some(parse_inr_to_paise("25000").unwrap()),
            approval_ttl_secs: 90,
            updated_at_epoch_ms: 1_760_000_000_000,
        };
        save_guard_mode_atomic_to_path(&path, &cfg).unwrap();
        let loaded = load_guard_mode_from_path(&path);
        assert_eq!(loaded, cfg);
        assert_eq!(loaded.max_order_value_paise, Some(2_500_000));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_inr_to_paise_rejects_floats_nonpositive_and_overflow() {
        assert_eq!(parse_inr_to_paise("1").unwrap(), 100);
        assert_eq!(parse_inr_to_paise("50000").unwrap(), 5_000_000);
        assert!(parse_inr_to_paise("0").is_err());
        assert!(parse_inr_to_paise("-500").is_err());
        assert!(parse_inr_to_paise("100.50").is_err());
        assert!(parse_inr_to_paise("999999999999999999").is_err());
        assert!(validate_approval_ttl(14).is_err());
        assert!(validate_approval_ttl(301).is_err());
        assert_eq!(validate_approval_ttl(15).unwrap(), 15);
        assert_eq!(validate_approval_ttl(300).unwrap(), 300);
    }
}
