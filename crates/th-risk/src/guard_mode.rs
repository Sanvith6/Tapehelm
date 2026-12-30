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
    /// Strict read-only firewall: blocks EVERY mutating `--confirm` write with zero paper fills and zero live spawns.
    ReadOnly,
    /// Default fail-closed L2 paper simulation mode.
    #[default]
    Paper,
    /// Two-key human approval mode (Phase 2 approval engine gate).
    Approve,
}

impl GuardMode {
    /// Returns the canonical lowercase CLI/JSON string (`"readonly"`, `"paper"`, or `"approve"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "readonly",
            Self::Paper => "paper",
            Self::Approve => "approve",
        }
    }
}

/// Maximum permitted auto-recap duration (24 hours in milliseconds).
pub const MAX_RECAP_DURATION_MS: i64 = 24 * 60 * 60 * 1_000;
/// IST UTC offset in milliseconds (`+05:30` = `19_800_000` ms).
const IST_OFFSET_MS: i64 = 19_800_000;
/// Milliseconds in one day (`86_400_000` ms).
const MS_PER_DAY: i64 = 86_400_000;
/// NSE regular market close (`15:30:00 IST` = `55_800_000` ms since IST midnight).
const NSE_CLOSE_IST_MS: i64 = (15 * 3_600 + 30 * 60) * 1_000;
/// Fallback window (`15m`) when `--until-close` is invoked after `15:30:00 IST`.
const PAST_CLOSE_FALLBACK_MS: i64 = 15 * 60 * 1_000;

/// Persisted `~/.tapehelm/guard_mode.json` state (strict integer math — zero floats).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuardModeConfig {
    /// Active guard mode (`readonly`, `paper`, or `approve`).
    pub mode: GuardMode,
    /// Optional single-order fat-finger cap in paise (`100` paise = `1` INR).
    #[serde(default)]
    pub max_order_value_paise: Option<i64>,
    /// Approval request time-to-live in seconds (`15..=300`, default `60`).
    #[serde(default = "default_approval_ttl_secs")]
    pub approval_ttl_secs: u64,
    /// Optional UTC epoch milliseconds when `approve` mode automatically reverts to `revert_to_mode`.
    #[serde(default)]
    pub expires_at_epoch_ms: Option<i64>,
    /// Target safe mode when `approve` mode auto-recaps on expiry (defaults to `paper`).
    #[serde(default)]
    pub revert_to_mode: GuardMode,
    /// Optional audit note (e.g., `"AUTO_RECAPPED_EXPIRED"`).
    #[serde(default)]
    pub last_audit_note: Option<String>,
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
            expires_at_epoch_ms: None,
            revert_to_mode: GuardMode::Paper,
            last_audit_note: None,
            updated_at_epoch_ms: 0,
        }
    }
}

impl GuardModeConfig {
    /// Returns remaining seconds until auto-recap at `now_ms`, or `None` if no timer is active.
    #[must_use]
    pub fn remaining_secs_at(&self, now_ms: i64) -> Option<u64> {
        if self.mode != GuardMode::Approve {
            return None;
        }
        let exp = self.expires_at_epoch_ms?;
        let rem_ms = exp.saturating_sub(now_ms).max(0);
        Some(u64::try_from(rem_ms / 1_000).unwrap_or(0))
    }

    /// Returns remaining seconds until auto-recap using current wall-clock time.
    #[must_use]
    pub fn remaining_secs(&self) -> Option<u64> {
        self.remaining_secs_at(now_epoch_ms())
    }
}

/// Parses a deterministic integer duration (`15m`, `30m`, `1h`, `2h`, `45s`) into milliseconds.
pub fn parse_duration_to_ms(raw: &str) -> Result<i64, String> {
    let s = raw.trim().to_ascii_lowercase();
    if s.len() < 2 {
        return Err(format!(
            "invalid duration '{raw}' (expected e.g. 15m, 30m, 1h, 2h)"
        ));
    }
    let (num_str, unit) = s.split_at(s.len() - 1);
    let val: i64 = num_str.parse().map_err(|_| {
        format!("invalid integer duration '{raw}' (expected e.g. 15m, 30m, 1h, 2h)")
    })?;
    if val <= 0 {
        return Err(format!("duration must be positive (got '{raw}')"));
    }
    let mult_ms: i64 = match unit {
        "s" => 1_000,
        "m" => 60_000,
        "h" => 3_600_000,
        _ => {
            return Err(format!(
                "unsupported duration unit in '{raw}' (use s, m, or h — e.g. 15m, 1h)"
            ));
        }
    };
    let ms = val
        .checked_mul(mult_ms)
        .ok_or_else(|| format!("duration overflows i64 ms: '{raw}'"))?;
    if ms > MAX_RECAP_DURATION_MS {
        return Err(format!(
            "duration '{raw}' exceeds maximum 24h auto-recap window"
        ));
    }
    Ok(ms)
}

/// Computes the exact UTC epoch milliseconds for today's `15:30:00 IST` NSE market close.
/// Returns `(expires_at_epoch_ms, past_close_fallback)`. If `now_utc_ms` is already at or past
/// `15:30:00 IST`, falls back to a 15-minute window and sets `past_close_fallback = true`.
#[must_use]
pub fn next_nse_close_epoch_ms(now_utc_ms: i64) -> (i64, bool) {
    let ist_ms = now_utc_ms.saturating_add(IST_OFFSET_MS);
    let ms_of_day = ist_ms.rem_euclid(MS_PER_DAY);
    if ms_of_day < NSE_CLOSE_IST_MS {
        (now_utc_ms.saturating_add(NSE_CLOSE_IST_MS - ms_of_day), false)
    } else {
        (now_utc_ms.saturating_add(PAST_CLOSE_FALLBACK_MS), true)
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
/// Automatically reverts expired `approve` windows to `revert_to_mode` and persists the recap.
#[must_use]
pub fn load_guard_mode_from_path(path: &Path) -> GuardModeConfig {
    load_guard_mode_from_path_at(path, now_epoch_ms())
}

/// Deterministic clock-injectable variant of [`load_guard_mode_from_path`].
#[must_use]
pub fn load_guard_mode_from_path_at(path: &Path, now_ms: i64) -> GuardModeConfig {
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
    if cfg.mode == GuardMode::Approve {
        if let Some(exp_ms) = cfg.expires_at_epoch_ms {
            if now_ms >= exp_ms {
                let target = if cfg.revert_to_mode == GuardMode::Approve {
                    GuardMode::Paper
                } else {
                    cfg.revert_to_mode
                };
                let reverted = GuardModeConfig {
                    mode: target,
                    max_order_value_paise: cfg.max_order_value_paise,
                    approval_ttl_secs: cfg.approval_ttl_secs,
                    expires_at_epoch_ms: None,
                    revert_to_mode: target,
                    last_audit_note: Some("AUTO_RECAPPED_EXPIRED".to_owned()),
                    updated_at_epoch_ms: now_ms,
                };
                let _ = save_guard_mode_atomic_to_path(path, &reverted);
                return reverted;
            }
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
            expires_at_epoch_ms: None,
            revert_to_mode: GuardMode::Paper,
            last_audit_note: None,
            updated_at_epoch_ms: 1_760_000_000_000,
        };
        save_guard_mode_atomic_to_path(&path, &cfg).unwrap();
        let loaded = load_guard_mode_from_path(&path);
        assert_eq!(loaded, cfg);
        assert_eq!(loaded.max_order_value_paise, Some(2_500_000));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn approve_mode_auto_recaps_on_expiry_and_persists_audit_note() {
        let dir = std::env::temp_dir().join(format!(
            "tapehelm_gm_exp_{}_{}",
            std::process::id(),
            now_epoch_ms()
        ));
        let path = dir.join("guard_mode.json");
        let start_ms = 1_760_000_000_000_i64;
        let dur_ms = parse_duration_to_ms("1m").unwrap();
        assert_eq!(dur_ms, 60_000);
        let cfg = GuardModeConfig {
            mode: GuardMode::Approve,
            max_order_value_paise: Some(2_500_000),
            approval_ttl_secs: 60,
            expires_at_epoch_ms: Some(start_ms + dur_ms),
            revert_to_mode: GuardMode::Paper,
            last_audit_note: None,
            updated_at_epoch_ms: start_ms,
        };
        save_guard_mode_atomic_to_path(&path, &cfg).unwrap();

        // Before expiry: still Approve with remaining seconds.
        let active = load_guard_mode_from_path_at(&path, start_ms + 25_000);
        assert_eq!(active.mode, GuardMode::Approve);
        assert_eq!(active.remaining_secs_at(start_ms + 25_000), Some(35));

        // At/after expiry: auto-recaps to Paper and persists AUTO_RECAPPED_EXPIRED.
        let expired = load_guard_mode_from_path_at(&path, start_ms + 60_000);
        assert_eq!(expired.mode, GuardMode::Paper);
        assert_eq!(expired.expires_at_epoch_ms, None);
        assert_eq!(expired.last_audit_note.as_deref(), Some("AUTO_RECAPPED_EXPIRED"));

        // Subsequent load sees persisted Paper mode.
        let reloaded = load_guard_mode_from_path_at(&path, start_ms + 90_000);
        assert_eq!(reloaded.mode, GuardMode::Paper);
        assert_eq!(reloaded.last_audit_note.as_deref(), Some("AUTO_RECAPPED_EXPIRED"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn duration_and_nse_close_helpers_are_deterministic() {
        assert_eq!(parse_duration_to_ms("15m").unwrap(), 900_000);
        assert_eq!(parse_duration_to_ms("30m").unwrap(), 1_800_000);
        assert_eq!(parse_duration_to_ms("1h").unwrap(), 3_600_000);
        assert_eq!(parse_duration_to_ms("2h").unwrap(), 7_200_000);
        assert!(parse_duration_to_ms("0m").is_err());
        assert!(parse_duration_to_ms("25h").is_err());
        assert!(parse_duration_to_ms("1.5h").is_err());

        // 14:00:00 IST == 08:30:00 UTC -> 90 minutes before 15:30:00 IST
        let ist_1400_utc_ms = 1_767_052_800_000_i64 + (8 * 3_600 + 30 * 60) * 1_000;
        let (close_ms, fallback) = next_nse_close_epoch_ms(ist_1400_utc_ms);
        assert!(!fallback);
        assert_eq!(close_ms - ist_1400_utc_ms, 90 * 60 * 1_000);

        // 16:00:00 IST == 10:30:00 UTC -> past close, 15m fallback
        let ist_1600_utc_ms = 1_767_052_800_000_i64 + (10 * 3_600 + 30 * 60) * 1_000;
        let (fb_ms, fallback2) = next_nse_close_epoch_ms(ist_1600_utc_ms);
        assert!(fallback2);
        assert_eq!(fb_ms - ist_1600_utc_ms, 15 * 60 * 1_000);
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
