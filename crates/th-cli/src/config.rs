//! Zero-dependency, zero-float `tapehelm.toml` configuration loader and initializer.
//!
//! Enforces strict credential hygiene: broker passwords, TOTP secrets, API secrets,
//! and access tokens are forbidden and rejected at load time.

use std::path::{Path, PathBuf};

/// Forbidden credential key names rejected anywhere inside `tapehelm.toml`.
const FORBIDDEN_SECRET_KEYS: &[&str] = &[
    "password",
    "totp",
    "totp_secret",
    "api_secret",
    "access_token",
    "dhan_access_token",
    "request_token",
    "enctoken",
];

/// Validated non-secret Tapehelm configuration loaded from `tapehelm.toml`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct TapehelmConfig {
    /// Preferred broker adapter (`kite` | `dhan`).
    pub broker: Option<String>,
    /// Execution safety mode (`paper-only` | `read-only`).
    pub mode: Option<String>,
    /// Default live-stream symbols (e.g., `["NSE:INFY", "NSE:TCS"]`).
    pub symbols: Option<Vec<String>>,
    /// Default options underlying symbol (e.g., `"NIFTY"`).
    pub underlying: Option<String>,
    /// Localhost console port (`1..=65535`).
    pub port: Option<u16>,
    /// Daily net loss limit in whole INR.
    pub max_daily_loss_inr: Option<i64>,
    /// Single-order value cap in whole INR.
    pub max_order_value_inr: Option<i64>,
    /// Per-symbol gross exposure cap in whole INR.
    pub max_symbol_exposure_inr: Option<i64>,
    /// Optional compatibility shim (`openalgo-v1`).
    pub compat: Option<String>,
    /// Optional HTTPS alert webhook URL for `tapehelm watch`.
    pub webhook_url: Option<String>,
    /// Polling interval in seconds for `tapehelm watch`.
    pub poll_secs: Option<u64>,
}

/// Returns the default OS config path (`%APPDATA%\tapehelm\config.toml` or `~/.config/tapehelm/config.toml`).
#[must_use]
pub fn os_default_config_path() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("APPDATA")
            .filter(|v| !v.is_empty())
            .map(|dir| PathBuf::from(dir).join("tapehelm").join("config.toml"))
    }
    #[cfg(not(windows))]
    {
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
            return Some(PathBuf::from(xdg).join("tapehelm").join("config.toml"));
        }
        std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(|home| PathBuf::from(home).join(".config").join("tapehelm").join("config.toml"))
    }
}

/// Resolves `--config <path>`, `./tapehelm.toml`, or the OS default config path.
pub fn discover_config_path(explicit: Option<&Path>) -> Result<Option<PathBuf>, String> {
    if let Some(p) = explicit {
        if !p.is_file() {
            return Err(format!("config file not found: {}", p.display()));
        }
        return Ok(Some(p.to_path_buf()));
    }
    let cwd = PathBuf::from("tapehelm.toml");
    if cwd.is_file() {
        return Ok(Some(cwd));
    }
    if let Some(os_path) = os_default_config_path() {
        if os_path.is_file() {
            return Ok(Some(os_path));
        }
    }
    Ok(None)
}

/// Discovers and parses `tapehelm.toml` if present (returns defaults if none found).
pub fn load_config(explicit: Option<&Path>) -> Result<(TapehelmConfig, Option<PathBuf>), String> {
    let Some(path) = discover_config_path(explicit)? else {
        return Ok((TapehelmConfig::default(), None));
    };
    let text = std::fs::read_to_string(&path)
        .map_err(|e| format!("failed to read config {}: {e}", path.display()))?;
    let cfg = parse_toml_config(&text)
        .map_err(|e| format!("invalid config {}: {e}", path.display()))?;
    Ok((cfg, Some(path)))
}

/// Strict pure-Rust, zero-float TOML subset parser for [`TapehelmConfig`].
pub fn parse_toml_config(input: &str) -> Result<TapehelmConfig, String> {
    let stripped = input.strip_prefix('\u{feff}').unwrap_or(input);
    let mut cfg = TapehelmConfig::default();

    for (idx, raw_line) in stripped.lines().enumerate() {
        let lineno = idx + 1;
        let line = strip_inline_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            // Allow optional harmless section headers (e.g. [defaults], [risk], [watch]).
            continue;
        }
        let Some((raw_key, raw_val)) = line.split_once('=') else {
            return Err(format!("line {lineno}: expected key = value"));
        };
        let key = raw_key.trim().trim_matches('"').trim_matches('\'');
        let key_lower = key.to_ascii_lowercase();
        let val = raw_val.trim();

        if FORBIDDEN_SECRET_KEYS.contains(&key_lower.as_str()) {
            return Err(format!(
                "line {lineno}: forbidden credential key '{key}' detected — never store passwords, TOTP secrets, API secrets, or access tokens in tapehelm.toml"
            ));
        }

        match key_lower.as_str() {
            "broker" => {
                let s = parse_toml_string(val, lineno)?.to_ascii_lowercase();
                if s != "kite" && s != "dhan" {
                    return Err(format!("line {lineno}: invalid broker '{s}' (use kite|dhan)"));
                }
                cfg.broker = Some(s);
            }
            "mode" => {
                let s = parse_toml_string(val, lineno)?.to_ascii_lowercase();
                if s != "paper-only" && s != "read-only" {
                    return Err(format!(
                        "line {lineno}: invalid mode '{s}' (use paper-only|read-only)"
                    ));
                }
                cfg.mode = Some(s);
            }
            "symbols" => {
                cfg.symbols = Some(parse_toml_string_array(val, lineno)?);
            }
            "underlying" => {
                cfg.underlying = Some(parse_toml_string(val, lineno)?.to_ascii_uppercase());
            }
            "port" => {
                let n = parse_toml_i64(val, lineno)?;
                let port = u16::try_from(n)
                    .ok()
                    .filter(|&p| p > 0)
                    .ok_or_else(|| format!("line {lineno}: port must be 1..=65535"))?;
                cfg.port = Some(port);
            }
            "max_daily_loss_inr" => {
                let n = parse_toml_i64(val, lineno)?;
                if n <= 0 {
                    return Err(format!("line {lineno}: max_daily_loss_inr must be > 0"));
                }
                cfg.max_daily_loss_inr = Some(n);
            }
            "max_order_value_inr" => {
                let n = parse_toml_i64(val, lineno)?;
                if n <= 0 {
                    return Err(format!("line {lineno}: max_order_value_inr must be > 0"));
                }
                cfg.max_order_value_inr = Some(n);
            }
            "max_symbol_exposure_inr" => {
                let n = parse_toml_i64(val, lineno)?;
                if n <= 0 {
                    return Err(format!("line {lineno}: max_symbol_exposure_inr must be > 0"));
                }
                cfg.max_symbol_exposure_inr = Some(n);
            }
            "compat" => {
                let s = parse_toml_string(val, lineno)?;
                if !s.is_empty() {
                    if s != "openalgo-v1" {
                        return Err(format!(
                            "line {lineno}: unsupported compat '{s}' (use openalgo-v1)"
                        ));
                    }
                    cfg.compat = Some(s);
                }
            }
            "webhook_url" => {
                let s = parse_toml_string(val, lineno)?;
                if !s.is_empty() {
                    cfg.webhook_url = Some(s);
                }
            }
            "poll_secs" => {
                let n = parse_toml_i64(val, lineno)?;
                let secs = u64::try_from(n)
                    .ok()
                    .filter(|&p| p > 0)
                    .ok_or_else(|| format!("line {lineno}: poll_secs must be >= 1"))?;
                cfg.poll_secs = Some(secs);
            }
            other => {
                return Err(format!("line {lineno}: unknown config key '{other}'"));
            }
        }
    }
    Ok(cfg)
}

/// Returns the well-commented default `tapehelm.toml` template written by `tapehelm init`.
#[must_use]
pub fn default_config_template() -> &'static str {
    "# Tapehelm configuration (non-secret defaults only).\n\
     # SECURITY: Never put passwords, TOTP secrets, api_secret, access_token,\n\
     # or DHAN_ACCESS_TOKEN in this file. Tapehelm rejects forbidden keys on load.\n\
     \n\
     broker = \"kite\"\n\
     mode = \"paper-only\"\n\
     underlying = \"NIFTY\"\n\
     symbols = [\"NSE:INFY\"]\n\
     port = 7700\n\
     \n\
     # Integer rupee risk caps (zero floating-point values).\n\
     max_daily_loss_inr = 3000\n\
     max_order_value_inr = 500000\n\
     max_symbol_exposure_inr = 1000000\n\
     \n\
     # Optional OpenAlgo v1 compatibility shim (uncomment to enable):\n\
     # compat = \"openalgo-v1\"\n\
     \n\
     # Passive read-only `tapehelm watch` settings:\n\
     poll_secs = 5\n\
     # webhook_url = \"https://discord.com/api/webhooks/...\"\n"
}

fn strip_inline_comment(line: &str) -> &str {
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (i, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' && in_double {
            escaped = true;
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
        } else if ch == '\'' && !in_double {
            in_single = !in_single;
        } else if ch == '#' && !in_double && !in_single {
            return &line[..i];
        }
    }
    line
}

fn parse_toml_string(val: &str, lineno: usize) -> Result<String, String> {
    if val.len() >= 2 && val.starts_with('"') && val.ends_with('"') {
        let inner = &val[1..val.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                match chars.next() {
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    Some(other) => {
                        return Err(format!("line {lineno}: unsupported escape '\\{other}'"));
                    }
                    None => return Err(format!("line {lineno}: dangling backslash in string")),
                }
            } else {
                out.push(ch);
            }
        }
        return Ok(out);
    }
    if val.len() >= 2 && val.starts_with('\'') && val.ends_with('\'') {
        return Ok(val[1..val.len() - 1].to_owned());
    }
    Err(format!("line {lineno}: expected quoted string, got '{val}'"))
}

fn parse_toml_string_array(val: &str, lineno: usize) -> Result<Vec<String>, String> {
    if !(val.starts_with('[') && val.ends_with(']')) {
        return Err(format!("line {lineno}: expected array [...], got '{val}'"));
    }
    let inner = val[1..val.len() - 1].trim();
    if inner.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_double = false;
    let mut in_single = false;
    for ch in inner.chars() {
        if ch == '"' && !in_single {
            in_double = !in_double;
            cur.push(ch);
        } else if ch == '\'' && !in_double {
            in_single = !in_single;
            cur.push(ch);
        } else if ch == ',' && !in_double && !in_single {
            let item = cur.trim();
            if !item.is_empty() {
                out.push(parse_toml_string(item, lineno)?);
            }
            cur.clear();
        } else {
            cur.push(ch);
        }
    }
    let tail = cur.trim();
    if !tail.is_empty() {
        out.push(parse_toml_string(tail, lineno)?);
    }
    Ok(out)
}

fn parse_toml_i64(val: &str, lineno: usize) -> Result<i64, String> {
    if val.contains('.') || val.contains('e') || val.contains('E') {
        return Err(format!(
            "line {lineno}: floating-point values are forbidden in tapehelm.toml (got '{val}')"
        ));
    }
    let clean: String = val.chars().filter(|&c| c != '_').collect();
    clean
        .parse::<i64>()
        .map_err(|_| format!("line {lineno}: expected integer, got '{val}'"))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn parses_default_template_cleanly() {
        let cfg = parse_toml_config(default_config_template()).unwrap();
        assert_eq!(cfg.broker.as_deref(), Some("kite"));
        assert_eq!(cfg.mode.as_deref(), Some("paper-only"));
        assert_eq!(cfg.port, Some(7700));
        assert_eq!(cfg.max_daily_loss_inr, Some(3000));
        assert_eq!(cfg.symbols, Some(vec!["NSE:INFY".to_owned()]));
        assert_eq!(cfg.poll_secs, Some(5));
    }

    #[test]
    fn rejects_forbidden_secret_keys() {
        for key in FORBIDDEN_SECRET_KEYS {
            let sample = format!("{key} = \"should-fail\"\n");
            let err = parse_toml_config(&sample).unwrap_err();
            assert!(
                err.contains("forbidden credential key"),
                "expected credential rejection for {key}, got: {err}"
            );
        }
    }

    #[test]
    fn rejects_floats_and_unknown_keys() {
        assert!(parse_toml_config("max_daily_loss_inr = 3000.50\n").is_err());
        assert!(parse_toml_config("unknown_option = \"abc\"\n").is_err());
    }
}
