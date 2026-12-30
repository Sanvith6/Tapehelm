//! OS-level AI-agent `PreToolUse` hook (`tapehelm hook check`), non-destructive agent installer
//! (`tapehelm agent install`), transparent L2 paper sandbox proxy (`tapehelm kite`), and safe
//! command guard (`tapehelm guard --exec -- ...`).

use serde_json::{json, Map, Value};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use th_book::{L2Matcher, PaperLedger, Segment};
use th_core::{
    DepthLevel, Event, ExecutionMode, InstrumentToken, L2Tick, OrderIntent, OrderType, Price,
    Product, Qty, RiskVerdict,
};
use th_kite::{parse_exchange, parse_product, parse_side, validate_param, KiteAdapter};
use th_risk::{
    check_sebi_algo_preflight, inspect_file_path, inspect_shell_command,
    should_intercept_kite_args, validate_readonly_kite_passthrough, GuardDecision,
    PortfolioSnapshot, RiskConfig, RiskKernel,
};
use th_store::Warehouse;
use th_wal::{SyncPolicy, WalWriter};

const DEFAULT_CONSOLE_URL: &str = "http://127.0.0.1:7700";
const TELEMETRY_TIMEOUT_MS: u64 = 45;
const CONSOLE_PROXY_TIMEOUT_MS: u64 = 500;
const CONSOLE_PROXY_CONNECT_MS: u64 = 150;
const SKILL_MD_CONTENT: &str = include_str!("../../../skills/tapehelm/SKILL.md");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HookFormat {
    Auto,
    Claude,
    Cursor,
    Antigravity,
}

impl HookFormat {
    fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Ok(Self::Auto),
            "claude" => Ok(Self::Claude),
            "cursor" => Ok(Self::Cursor),
            "antigravity" => Ok(Self::Antigravity),
            other => Err(format!(
                "unsupported --format '{other}' (expected auto|claude|cursor|antigravity)"
            )),
        }
    }
}

/// Entrypoint for `tapehelm hook check [--command <CMD>] [--console-url <URL>] [--format <auto|claude|cursor|antigravity>] [--claude-hook]`.
pub fn cmd_hook(args: &[String]) -> ExitCode {
    let Some(sub) = args.first().map(String::as_str) else {
        eprintln!("error: expected `tapehelm hook check [--command <CMD>] [--console-url <URL>] [--format <auto|claude|cursor|antigravity>] [--claude-hook]`");
        return ExitCode::from(2);
    };
    if sub != "check" {
        eprintln!("error: unknown hook subcommand '{sub}' (expected `check`)");
        return ExitCode::from(2);
    }

    let mut command_arg: Option<String> = None;
    let mut format = HookFormat::Auto;
    let mut explicit_console_url: Option<String> = None;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--claude-hook" => {
                if format == HookFormat::Auto {
                    format = HookFormat::Claude;
                }
            }
            "--format" => {
                let Some(val) = args.get(i + 1) else {
                    eprintln!("error: missing format after --format (auto|claude|cursor|antigravity)");
                    return ExitCode::from(2);
                };
                match HookFormat::parse(val) {
                    Ok(f) => format = f,
                    Err(msg) => {
                        eprintln!("error: {msg}");
                        return ExitCode::from(2);
                    }
                }
                i += 1;
            }
            "--command" => {
                let Some(val) = args.get(i + 1) else {
                    eprintln!("error: missing command string after --command");
                    return ExitCode::from(2);
                };
                command_arg = Some(val.clone());
                i += 1;
            }
            "--console-url" => {
                let Some(val) = args.get(i + 1) else {
                    eprintln!("error: missing URL after --console-url");
                    return ExitCode::from(2);
                };
                explicit_console_url = Some(val.trim_end_matches('/').to_owned());
                i += 1;
            }
            other => {
                eprintln!("error: unknown hook check flag '{other}'");
                return ExitCode::from(2);
            }
        }
        i += 1;
    }

    let t0 = Instant::now();
    let (decision, target_label, mentions_kite, effective_format) = match command_arg {
        Some(cmd) => {
            let dec = inspect_shell_command(&cmd);
            let m_kite = cmd.to_ascii_lowercase().contains("kite");
            (dec, "KITE-CLI".to_owned(), m_kite, format)
        }
        None => {
            let mut stdin_buf = String::new();
            if std::io::stdin().read_to_string(&mut stdin_buf).is_err() {
                if format == HookFormat::Antigravity {
                    println!(
                        "{}",
                        antigravity_deny_payload(
                            "Tapehelm hook failed closed on unreadable Antigravity payload"
                        )
                    );
                    return ExitCode::SUCCESS;
                }
                eprintln!("error: failed to read hook payload from stdin");
                return ExitCode::from(2);
            }
            inspect_hook_stdin_payload_with_format(&stdin_buf, format)
        }
    };
    let latency_ns = u64::try_from(t0.elapsed().as_nanos()).unwrap_or(0);

    match decision {
        GuardDecision::Allow { reason } => {
            if mentions_kite {
                send_console_agent_event(
                    explicit_console_url.as_deref(),
                    "HOOK_GUARD",
                    "ALLOWED",
                    &target_label,
                    None,
                    Some(&reason),
                    latency_ns,
                );
            }
            if effective_format == HookFormat::Antigravity {
                println!("{}", antigravity_allow_payload());
            }
            ExitCode::SUCCESS
        }
        GuardDecision::Block { rule, reason } => {
            send_console_agent_event(
                explicit_console_url.as_deref(),
                "HOOK_GUARD",
                "BLOCKED",
                &target_label,
                Some(rule),
                Some(&reason),
                latency_ns,
            );
            match effective_format {
                HookFormat::Antigravity => {
                    println!("{}", antigravity_deny_payload(&reason));
                    ExitCode::SUCCESS
                }
                HookFormat::Claude => {
                    let payload = claude_deny_payload(&reason);
                    println!("{payload}");
                    ExitCode::SUCCESS
                }
                HookFormat::Auto | HookFormat::Cursor => {
                    let payload = direct_block_payload(rule, &reason);
                    println!("{payload}");
                    eprintln!("TAPEHELM FIREWALL BLOCKED [{rule}]: {reason}");
                    ExitCode::from(2)
                }
            }
        }
    }
}

fn sanitize_antigravity_reason(reason: &str) -> String {
    reason
        .replace('`', "'")
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .to_owned()
}

fn antigravity_allow_payload() -> Value {
    json!({ "decision": "allow" })
}

fn antigravity_deny_payload(reason: &str) -> Value {
    json!({
        "decision": "deny",
        "reason": sanitize_antigravity_reason(reason)
    })
}

fn claude_deny_payload(reason: &str) -> Value {
    json!({
        "hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": "deny",
            "permissionDecisionReason": reason
        }
    })
}

fn direct_block_payload(rule: &str, reason: &str) -> Value {
    json!({
        "decision": "block",
        "rule": rule,
        "reason": reason,
        "hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": "deny",
            "permissionDecisionReason": reason
        }
    })
}

fn lookup_str_case_insensitive<'a>(obj: &'a Map<String, Value>, names: &[&str]) -> Option<&'a str> {
    for (k, v) in obj {
        let low = k.to_ascii_lowercase();
        if names.iter().any(|n| *n == low) {
            if let Some(s) = v.as_str() {
                return Some(s);
            }
        }
    }
    None
}

fn inspect_antigravity_args_map(
    args_obj: &Map<String, Value>,
    tool_label: &str,
) -> Option<(GuardDecision, String, bool)> {
    if let Some(cmd) = lookup_str_case_insensitive(args_obj, &["commandline", "command", "cmd"]) {
        let dec = inspect_shell_command(cmd);
        let m_kite = cmd.to_ascii_lowercase().contains("kite");
        return Some((dec, "KITE-CLI".to_owned(), m_kite));
    }

    if let Some(p) = lookup_str_case_insensitive(
        args_obj,
        &[
            "path",
            "absolutepath",
            "targetfile",
            "filepath",
            "file_path",
            "target_file",
            "filename",
        ],
    ) {
        let dec = inspect_file_path(p);
        let m_kite = p.to_ascii_lowercase().contains("kite");
        return Some((dec, tool_label.to_owned(), m_kite));
    }

    None
}

fn inspect_antigravity_tool_call(tool_call: &Map<String, Value>) -> (GuardDecision, String, bool) {
    let tool_name = tool_call
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let tool_label = if tool_name.is_empty() {
        "ANTIGRAVITY".to_owned()
    } else {
        tool_name.to_ascii_uppercase()
    };

    if let Some(args_obj) = tool_call.get("args").and_then(Value::as_object) {
        if let Some(res) = inspect_antigravity_args_map(args_obj, &tool_label) {
            return res;
        }
        // Inspect nested MCP `Arguments` object on `call_mcp_tool` calls as well.
        if tool_name.eq_ignore_ascii_case("call_mcp_tool") {
            if let Some(nested) = args_obj
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("arguments"))
                .and_then(|(_, v)| v.as_object())
            {
                if let Some(res) = inspect_antigravity_args_map(nested, &tool_label) {
                    return res;
                }
            }
        }
    }

    (
        GuardDecision::Allow {
            reason: "no command or file path in toolCall.args".to_owned(),
        },
        tool_label,
        false,
    )
}

fn inspect_hook_stdin_payload_with_format(
    raw: &str,
    requested_format: HookFormat,
) -> (GuardDecision, String, bool, HookFormat) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        if requested_format == HookFormat::Antigravity {
            return (
                GuardDecision::Block {
                    rule: "ANTIGRAVITY_UNREADABLE_PAYLOAD",
                    reason: "Tapehelm hook failed closed on unreadable Antigravity payload"
                        .to_owned(),
                },
                "ANTIGRAVITY".to_owned(),
                false,
                HookFormat::Antigravity,
            );
        }
        return (
            GuardDecision::Allow {
                reason: "empty hook payload".to_owned(),
            },
            "HOOK".to_owned(),
            false,
            requested_format,
        );
    }

    if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
        if let Some(tool_call) = val.get("toolCall").and_then(Value::as_object) {
            let (dec, label, m_kite) = inspect_antigravity_tool_call(tool_call);
            let effective = if requested_format == HookFormat::Auto {
                HookFormat::Antigravity
            } else {
                requested_format
            };
            return (dec, label, m_kite, effective);
        }

        if requested_format == HookFormat::Antigravity {
            // Fallback for explicit `--format antigravity` with flat command/path fields.
            if let Some(obj) = val.as_object() {
                if let Some((dec, label, m_kite)) = inspect_antigravity_args_map(obj, "ANTIGRAVITY")
                {
                    return (dec, label, m_kite, HookFormat::Antigravity);
                }
            }
        }

        let tool_name = val
            .get("tool_name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        let input = val.get("tool_input").unwrap_or(&val);

        if let Some(cmd) = input.get("command").and_then(Value::as_str) {
            let dec = inspect_shell_command(cmd);
            let m_kite = cmd.to_ascii_lowercase().contains("kite");
            return (dec, "KITE-CLI".to_owned(), m_kite, requested_format);
        }

        for key in ["file_path", "path", "target_file", "filename"] {
            if let Some(p) = input.get(key).and_then(Value::as_str) {
                let dec = inspect_file_path(p);
                let label = if tool_name.is_empty() {
                    "FILE-READ".to_owned()
                } else {
                    tool_name.to_ascii_uppercase()
                };
                let m_kite = p.to_ascii_lowercase().contains("kite");
                return (dec, label, m_kite, requested_format);
            }
        }

        return (
            GuardDecision::Allow {
                reason: "no command or file path in tool_input".to_owned(),
            },
            if tool_name.is_empty() {
                "HOOK".to_owned()
            } else {
                tool_name.to_ascii_uppercase()
            },
            false,
            requested_format,
        );
    }

    if requested_format == HookFormat::Antigravity {
        return (
            GuardDecision::Block {
                rule: "ANTIGRAVITY_UNREADABLE_PAYLOAD",
                reason: "Tapehelm hook failed closed on unreadable Antigravity payload".to_owned(),
            },
            "ANTIGRAVITY".to_owned(),
            false,
            HookFormat::Antigravity,
        );
    }

    // Plain-text fallback when stdin is not JSON.
    let dec = inspect_shell_command(trimmed);
    let m_kite = trimmed.to_ascii_lowercase().contains("kite");
    (dec, "KITE-CLI".to_owned(), m_kite, requested_format)
}

/// Resolves the console discovery file path (`TAPEHELM_CONSOLE_FILE` override or `~/.tapehelm/console.json`).
pub fn resolve_console_file_path() -> Option<PathBuf> {
    if let Some(custom) = std::env::var_os("TAPEHELM_CONSOLE_FILE").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(custom));
    }
    default_home_dir().map(|h| h.join(".tapehelm").join("console.json"))
}

/// Strictly validates that `url` uses `http://` or `https://` and targets loopback only
/// (`127.0.0.1` or `localhost`) with no userinfo smuggling (`@`).
pub fn is_loopback_console_url(url: &str) -> bool {
    let trimmed = url.trim().trim_end_matches('/');
    let rest = if let Some(r) = trimmed.strip_prefix("http://") {
        r
    } else if let Some(r) = trimmed.strip_prefix("https://") {
        r
    } else {
        return false;
    };
    let authority = rest.split('/').next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    let (host, port_opt) = match authority.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (authority, None),
    };
    if !matches!(host, "127.0.0.1" | "localhost") {
        return false;
    }
    match port_opt {
        Some(p) => !p.is_empty() && p.parse::<u16>().is_ok(),
        None => true,
    }
}

/// RAII guard owning `~/.tapehelm/console.json` (or `TAPEHELM_CONSOLE_FILE`).
/// Deletes the file on `Drop` ONLY if its stored `pid` matches this process.
pub struct ConsoleDiscoveryGuard {
    path: PathBuf,
    pid: u32,
}

impl ConsoleDiscoveryGuard {
    /// Writes `{ url, token, pid, started_at_utc_ms }` securely (mode `0o600` on Unix).
    /// Never logs or prints the bearer token.
    pub fn write(url: &str, token: &str) -> Result<Self, String> {
        let clean_url = url.trim().trim_end_matches('/');
        if !is_loopback_console_url(clean_url) {
            return Err("refusing to write non-loopback URL into console discovery file".to_owned());
        }
        let path = resolve_console_file_path()
            .ok_or_else(|| "could not resolve console discovery file path".to_owned())?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create console discovery dir: {e}"))?;
        }
        let pid = std::process::id();
        let payload = json!({
            "url": clean_url,
            "token": token,
            "pid": pid,
            "started_at_utc_ms": i64::try_from(now_epoch_millis()).unwrap_or(i64::MAX)
        });
        let encoded = serde_json::to_vec_pretty(&payload)
            .map_err(|e| format!("failed to serialize console discovery JSON: {e}"))?;

        write_private_file(&path, &encoded)?;
        Ok(Self { path, pid })
    }

    /// Returns the path of the managed discovery file.
    #[allow(dead_code)]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for ConsoleDiscoveryGuard {
    fn drop(&mut self) {
        let Ok(raw) = std::fs::read_to_string(&self.path) else {
            return;
        };
        let Ok(val) = serde_json::from_str::<Value>(&raw) else {
            return;
        };
        let stored_pid = val.get("pid").and_then(Value::as_u64);
        if stored_pid == Some(u64::from(self.pid)) {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

#[cfg(unix)]
fn write_private_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| format!("failed to open {}: {e}", path.display()))?;
    file.set_permissions(std::fs::Permissions::from_mode(0o600))
        .map_err(|e| format!("failed to set 0600 permissions on {}: {e}", path.display()))?;
    file.write_all(bytes)
        .map_err(|e| format!("failed to write {}: {e}", path.display()))?;
    Ok(())
}

#[cfg(not(unix))]
fn write_private_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    std::fs::write(path, bytes).map_err(|e| format!("failed to write {}: {e}", path.display()))
}

/// Resolves `(loopback_url, bearer_token)` for fail-open live console telemetry.
/// Precedence:
/// 1. Explicit `TAPEHELM_TOKEN` env var (paired with `--console-url`, `TAPEHELM_CONSOLE_URL`, or default `http://127.0.0.1:7700`).
/// 2. Auto-discovered `~/.tapehelm/console.json` (or `TAPEHELM_CONSOLE_FILE`), strictly validated loopback.
pub fn resolve_telemetry_target(explicit_url: Option<&str>) -> Option<(String, String)> {
    if let Ok(env_tok) = std::env::var("TAPEHELM_TOKEN") {
        let clean_tok = env_tok.trim();
        if !clean_tok.is_empty() {
            let raw_url = explicit_url
                .map(str::to_owned)
                .or_else(|| {
                    std::env::var("TAPEHELM_CONSOLE_URL")
                        .ok()
                        .filter(|s| !s.trim().is_empty())
                })
                .unwrap_or_else(|| DEFAULT_CONSOLE_URL.to_owned());
            let clean_url = raw_url.trim().trim_end_matches('/').to_owned();
            if is_loopback_console_url(&clean_url) {
                return Some((clean_url, clean_tok.to_owned()));
            }
            return None;
        }
    }

    let disc_path = resolve_console_file_path()?;
    let raw = std::fs::read_to_string(disc_path).ok()?;
    let val: Value = serde_json::from_str(&raw).ok()?;
    let disc_url = val.get("url").and_then(Value::as_str)?.trim().trim_end_matches('/');
    let disc_tok = val.get("token").and_then(Value::as_str)?.trim();
    if disc_tok.is_empty() || !is_loopback_console_url(disc_url) {
        return None;
    }

    if let Some(exp) = explicit_url {
        let clean_exp = exp.trim().trim_end_matches('/');
        if !is_loopback_console_url(clean_exp) || clean_exp != disc_url {
            return None;
        }
    }

    Some((disc_url.to_owned(), disc_tok.to_owned()))
}

/// Best-effort non-blocking telemetry POST to local Tapehelm console (< 45 ms timeout).
/// Auto-discovers `~/.tapehelm/console.json` when `TAPEHELM_TOKEN` is unset.
/// Never logs tokens and never blocks fail-closed enforcement.
fn send_console_agent_event(
    explicit_console_url: Option<&str>,
    source: &str,
    verdict: &str,
    symbol: &str,
    rule: Option<&str>,
    reason: Option<&str>,
    latency_ns: u64,
) {
    let Some((clean_url, clean_token)) = resolve_telemetry_target(explicit_console_url) else {
        return;
    };
    let endpoint = format!("{clean_url}/api/risk/agent-event");
    let Ok(client) = reqwest::blocking::Client::builder()
        .timeout(Duration::from_millis(TELEMETRY_TIMEOUT_MS))
        .connect_timeout(Duration::from_millis(TELEMETRY_TIMEOUT_MS))
        .build()
    else {
        return;
    };
    let body = json!({
        "source": source,
        "verdict": verdict,
        "symbol": symbol,
        "rule": rule,
        "reason": reason,
        "latency_ns": latency_ns,
        "client_order_id": format!("{}-{}", source.to_ascii_lowercase(), now_epoch_millis())
    });
    let _ = client
        .post(&endpoint)
        .header("Authorization", format!("Bearer {clean_token}"))
        .json(&body)
        .send();
}

/// ExitCode-returning dispatcher for `tapehelm agent install|shell`.
pub fn cmd_agent_exit(args: &[String]) -> ExitCode {
    if args.first().map(String::as_str) == Some("shell") {
        return cmd_agent_shell(&args[1..]);
    }
    match cmd_agent(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("error: {msg}");
            ExitCode::from(1)
        }
    }
}

/// Resolves an existing real `kite` executable on `PATH` (skipping `exclude_dir`) so
/// `tapehelm agent shell` never recurses into its own shim on read-only pass-through.
fn find_real_kite_on_path(exclude_dir: &Path) -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("TAPEHELM_KITE_BIN") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    let path_var = std::env::var_os("PATH")?;
    let candidates: &[&str] = if cfg!(windows) {
        &["kite.exe", "kite.cmd", "kite.bat"]
    } else {
        &["kite"]
    };
    for dir in std::env::split_paths(&path_var) {
        if dir == exclude_dir {
            continue;
        }
        for name in candidates {
            let full = dir.join(name);
            if full.is_file() {
                return Some(full);
            }
        }
    }
    None
}

/// Entrypoint for `tapehelm agent shell [-- <CMD...>]`: prepends a temporary `kite` PATH shim
/// that routes every child `kite` invocation through `tapehelm kite ...`.
fn cmd_agent_shell(args: &[String]) -> ExitCode {
    let cmd_tokens: &[String] = match args.first().map(String::as_str) {
        Some("--") => &args[1..],
        _ => args,
    };

    let exe_path = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("error: failed to locate current tapehelm binary: {e}");
            return ExitCode::from(1);
        }
    };

    let shim_dir = std::env::temp_dir().join(format!(
        "tapehelm-agent-shell-{}-{}",
        std::process::id(),
        now_epoch_millis()
    ));
    let _cleanup = TempDirGuard(shim_dir.clone());
    if let Err(e) = std::fs::create_dir_all(&shim_dir) {
        eprintln!("error: failed to create agent shell shim dir: {e}");
        return ExitCode::from(1);
    }

    let real_kite = find_real_kite_on_path(&shim_dir);

    #[cfg(windows)]
    {
        let shim_path = shim_dir.join("kite.cmd");
        let content = format!("@echo off\r\n\"{}\" kite %*\r\n", exe_path.display());
        if let Err(e) = std::fs::write(&shim_path, content) {
            eprintln!("error: failed to write kite.cmd shim: {e}");
            return ExitCode::from(1);
        }
    }

    #[cfg(not(windows))]
    {
        use std::os::unix::fs::PermissionsExt;
        let shim_path = shim_dir.join("kite");
        let escaped = exe_path.to_string_lossy().replace('\'', "'\"'\"'");
        let content = format!("#!/bin/sh\nexec '{escaped}' kite \"$@\"\n");
        if let Err(e) = std::fs::write(&shim_path, content) {
            eprintln!("error: failed to write kite shim: {e}");
            return ExitCode::from(1);
        }
        if let Err(e) = std::fs::set_permissions(&shim_path, std::fs::Permissions::from_mode(0o755))
        {
            eprintln!("error: failed to chmod kite shim: {e}");
            return ExitCode::from(1);
        }
    }

    let mut path_entries = vec![shim_dir.clone()];
    if let Some(existing_path) = std::env::var_os("PATH") {
        path_entries.extend(std::env::split_paths(&existing_path));
    }
    let joined_path = match std::env::join_paths(path_entries) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("error: failed to construct shimmed PATH: {e}");
            return ExitCode::from(1);
        }
    };

    let mut child_cmd = if let Some((prog, rest)) = cmd_tokens.split_first() {
        let prog_low = prog
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(prog)
            .to_ascii_lowercase();
        if prog_low == "kite" || prog_low == "kite.exe" || prog_low == "kite.cmd" {
            let mut c = Command::new(&exe_path);
            c.arg("kite").args(rest);
            c
        } else {
            let mut c = Command::new(prog);
            c.args(rest);
            c
        }
    } else {
        println!("Tapehelm agent shell active: all `kite` invocations route through `tapehelm kite` (type `exit` to leave).");
        #[cfg(windows)]
        {
            let shell = std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".to_owned());
            Command::new(shell)
        }
        #[cfg(not(windows))]
        {
            let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_owned());
            Command::new(shell)
        }
    };

    child_cmd
        .env("PATH", joined_path)
        .env("TAPEHELM_AGENT_SHELL", "1")
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    if let Some(rk) = real_kite {
        child_cmd.env("TAPEHELM_KITE_BIN", rk);
    }

    match child_cmd.status() {
        Ok(status) => status
            .code()
            .and_then(|c| u8::try_from(c).ok())
            .map_or_else(|| ExitCode::from(1), ExitCode::from),
        Err(e) => {
            eprintln!("error: failed to launch command in agent shell: {e}");
            ExitCode::from(1)
        }
    }
}

/// Entrypoint for `tapehelm agent install [--client|--target claude|cursor|codex|antigravity|all] [--global] [--workspace-mcp] [--workspace <DIR>] [--dry-run] [--uninstall] [--home <DIR>]`.
pub fn cmd_agent(args: &[String]) -> Result<(), String> {
    let Some(sub) = args.first().map(String::as_str) else {
        return Err("expected `tapehelm agent install [--client claude|cursor|codex|antigravity|all] [--global] [--workspace-mcp] [--dry-run] [--uninstall]` or `tapehelm agent shell [-- <CMD...>]`".to_owned());
    };
    if sub != "install" {
        return Err(format!("unknown agent subcommand '{sub}' (expected `install` or `shell`)"));
    }

    let mut target = String::from("claude");
    let mut dry_run = false;
    let mut uninstall = false;
    let mut global_scope = false;
    let mut workspace_mcp = false;
    let mut home_override: Option<PathBuf> = None;
    let mut workspace_override: Option<PathBuf> = None;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--target" | "--client" => {
                let flag = args[i].as_str();
                target = args
                    .get(i + 1)
                    .ok_or_else(|| {
                        format!("missing client after {flag} (claude|cursor|codex|antigravity|all)")
                    })?
                    .to_ascii_lowercase();
                if !matches!(
                    target.as_str(),
                    "claude" | "cursor" | "codex" | "antigravity" | "all"
                ) {
                    return Err(format!(
                        "unsupported {flag} '{target}' (use claude|cursor|codex|antigravity|all)"
                    ));
                }
                i += 1;
            }
            "--dry-run" => dry_run = true,
            "--uninstall" => uninstall = true,
            "--global" => global_scope = true,
            "--workspace-mcp" => workspace_mcp = true,
            "--home" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "missing directory path after --home".to_owned())?;
                home_override = Some(PathBuf::from(val));
                i += 1;
            }
            "--workspace" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "missing directory path after --workspace".to_owned())?;
                workspace_override = Some(PathBuf::from(val));
                i += 1;
            }
            other => return Err(format!("unknown agent install flag '{other}'")),
        }
        i += 1;
    }

    let _home_explicit = home_override.is_some();
    let home = home_override
        .or_else(default_home_dir)
        .ok_or_else(|| "could not determine home directory (set HOME/USERPROFILE or pass --home)".to_owned())?;

    let install_claude = target == "claude" || target == "all";
    let install_codex = target == "codex" || target == "all";
    let install_cursor = target == "cursor" || target == "all";
    let install_antigravity = target == "antigravity" || target == "all";

    let exe_path = std::env::current_exe()
        .ok()
        .and_then(|p| p.to_str().map(str::to_owned))
        .unwrap_or_else(|| "tapehelm".to_owned());

    if install_claude {
        let settings_path = home.join(".claude").join("settings.json");
        let existing = if settings_path.is_file() {
            std::fs::read_to_string(&settings_path)
                .map_err(|e| format!("failed to read {}: {e}", settings_path.display()))?
        } else {
            String::new()
        };
        let updated = merge_claude_settings(&existing, uninstall)?;
        let formatted = serde_json::to_string_pretty(&updated).map_err(|e| e.to_string())?;
        let skill_path = home
            .join(".claude")
            .join("skills")
            .join("tapehelm")
            .join("SKILL.md");

        if dry_run {
            println!("=== DRY RUN: {} ===", settings_path.display());
            println!("{formatted}");
            if uninstall {
                println!("=== DRY RUN: REMOVE {} ===", skill_path.display());
            } else {
                println!("=== DRY RUN: WRITE {} ({} bytes) ===", skill_path.display(), SKILL_MD_CONTENT.len());
            }
        } else {
            if let Some(parent) = settings_path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            std::fs::write(&settings_path, format!("{formatted}\n"))
                .map_err(|e| format!("failed to write {}: {e}", settings_path.display()))?;
            if uninstall {
                if skill_path.is_file() {
                    std::fs::remove_file(&skill_path)
                        .map_err(|e| format!("failed to remove {}: {e}", skill_path.display()))?;
                }
                println!("removed Tapehelm PreToolUse hook from {} and skill file", settings_path.display());
            } else {
                if let Some(parent) = skill_path.parent() {
                    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
                std::fs::write(&skill_path, SKILL_MD_CONTENT)
                    .map_err(|e| format!("failed to write {}: {e}", skill_path.display()))?;
                println!("installed Tapehelm PreToolUse hook in {}", settings_path.display());
                println!("installed Tapehelm skill in {}", skill_path.display());
            }
        }
    }

    if install_codex {
        let codex_path = home.join(".codex").join("config.toml");
        let existing = if codex_path.is_file() {
            std::fs::read_to_string(&codex_path)
                .map_err(|e| format!("failed to read {}: {e}", codex_path.display()))?
        } else {
            String::new()
        };
        let updated = merge_codex_config_toml(&existing, &exe_path, uninstall)?;
        if dry_run {
            println!("=== DRY RUN: {} ===", codex_path.display());
            println!("{updated}");
        } else {
            if let Some(parent) = codex_path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            std::fs::write(&codex_path, updated)
                .map_err(|e| format!("failed to write {}: {e}", codex_path.display()))?;
            if uninstall {
                println!("removed Tapehelm Codex MCP server from {}", codex_path.display());
            } else {
                println!("installed Tapehelm Codex MCP server in {}", codex_path.display());
            }
        }
    }

    if install_cursor {
        let cursor_path = home.join(".cursor").join("hooks.json");
        let existing = if cursor_path.is_file() {
            std::fs::read_to_string(&cursor_path)
                .map_err(|e| format!("failed to read {}: {e}", cursor_path.display()))?
        } else {
            String::new()
        };
        let updated = merge_cursor_hooks(&existing, uninstall)?;
        let formatted = serde_json::to_string_pretty(&updated).map_err(|e| e.to_string())?;
        if dry_run {
            println!("=== DRY RUN: {} ===", cursor_path.display());
            println!("{formatted}");
        } else {
            if let Some(parent) = cursor_path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            std::fs::write(&cursor_path, format!("{formatted}\n"))
                .map_err(|e| format!("failed to write {}: {e}", cursor_path.display()))?;
            if uninstall {
                println!("removed Tapehelm Cursor hook from {}", cursor_path.display());
            } else {
                println!("installed Tapehelm Cursor hook in {}", cursor_path.display());
            }
        }
    }

    if install_antigravity {
        // Default to global `~/.gemini/config/hooks.json` so protection covers every directory
        // and never leaks machine-local paths into git repos. Only write `<ws>/.agents/hooks.json`
        // when `--workspace <DIR>` is explicitly provided without `--global`.
        let use_global_hooks = global_scope || workspace_override.is_none();
        let global_ag_dir = home.join(".gemini").join("config");
        let ws_ag_dir = if !use_global_hooks || workspace_mcp {
            let ws = match workspace_override {
                Some(p) => p,
                None => std::env::current_dir()
                    .map_err(|e| format!("could not determine workspace directory: {e}"))?,
            };
            Some(ws.join(".agents"))
        } else {
            None
        };
        let hooks_dir = if use_global_hooks {
            global_ag_dir.clone()
        } else {
            ws_ag_dir
                .clone()
                .unwrap_or_else(|| global_ag_dir.clone())
        };

        let hooks_path = hooks_dir.join("hooks.json");
        let existing_hooks = if hooks_path.is_file() {
            std::fs::read_to_string(&hooks_path)
                .map_err(|e| format!("failed to read {}: {e}", hooks_path.display()))?
        } else {
            String::new()
        };
        let updated_hooks = merge_antigravity_hooks(&existing_hooks, &exe_path, uninstall)?;
        let hooks_formatted =
            serde_json::to_string_pretty(&updated_hooks).map_err(|e| e.to_string())?;

        // Antigravity Desktop loads MCP servers from `~/.gemini/config/mcp_config.json` (Windows/macOS)
        // and on Linux/newer builds may also use `~/.gemini/antigravity/mcp_config.json`.
        // Sync both when `~/.gemini/antigravity` exists so restarting Antigravity works on first try.
        let mut mcp_targets = vec![global_ag_dir.join("mcp_config.json")];
        let alt_ag_dir = home.join(".gemini").join("antigravity");
        if alt_ag_dir.is_dir() {
            let alt_mcp = alt_ag_dir.join("mcp_config.json");
            if !mcp_targets.contains(&alt_mcp) {
                mcp_targets.push(alt_mcp);
            }
        }
        if workspace_mcp {
            if let Some(ref ws_dir) = ws_ag_dir {
                let ws_mcp = ws_dir.join("mcp_config.json");
                if !mcp_targets.contains(&ws_mcp) {
                    mcp_targets.push(ws_mcp);
                }
            }
        }

        if dry_run {
            println!("=== DRY RUN: {} ===", hooks_path.display());
            println!("{hooks_formatted}");
            for mcp_path in &mcp_targets {
                let existing_mcp = if mcp_path.is_file() {
                    std::fs::read_to_string(mcp_path)
                        .map_err(|e| format!("failed to read {}: {e}", mcp_path.display()))?
                } else {
                    String::new()
                };
                let updated_mcp = merge_antigravity_mcp_config(&existing_mcp, &exe_path, uninstall)?;
                let mcp_formatted =
                    serde_json::to_string_pretty(&updated_mcp).map_err(|e| e.to_string())?;
                println!("=== DRY RUN: {} ===", mcp_path.display());
                println!("{mcp_formatted}");
            }
        } else {
            std::fs::create_dir_all(&hooks_dir).map_err(|e| e.to_string())?;
            std::fs::write(&hooks_path, format!("{hooks_formatted}\n"))
                .map_err(|e| format!("failed to write {}: {e}", hooks_path.display()))?;
            if use_global_hooks && alt_ag_dir.is_dir() {
                let alt_hooks_path = alt_ag_dir.join("hooks.json");
                let existing_alt_hooks = std::fs::read_to_string(&alt_hooks_path).unwrap_or_default();
                if let Ok(updated_alt) = merge_antigravity_hooks(&existing_alt_hooks, &exe_path, uninstall) {
                    if let Ok(fmt_alt) = serde_json::to_string_pretty(&updated_alt) {
                        let _ = std::fs::write(&alt_hooks_path, format!("{fmt_alt}\n"));
                    }
                }
            }
            if uninstall {
                println!("removed Tapehelm Antigravity hook from {}", hooks_path.display());
            } else {
                println!("installed Tapehelm Antigravity hook in {}", hooks_path.display());
            }

            for mcp_path in &mcp_targets {
                let existing_mcp = if mcp_path.is_file() {
                    std::fs::read_to_string(mcp_path)
                        .map_err(|e| format!("failed to read {}: {e}", mcp_path.display()))?
                } else {
                    String::new()
                };
                let updated_mcp = merge_antigravity_mcp_config(&existing_mcp, &exe_path, uninstall)?;
                let mcp_formatted =
                    serde_json::to_string_pretty(&updated_mcp).map_err(|e| e.to_string())?;
                if let Some(parent) = mcp_path.parent() {
                    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
                std::fs::write(mcp_path, format!("{mcp_formatted}\n"))
                    .map_err(|e| format!("failed to write {}: {e}", mcp_path.display()))?;
                if uninstall {
                    println!(
                        "removed Tapehelm Antigravity MCP server from {}",
                        mcp_path.display()
                    );
                } else {
                    println!(
                        "installed Tapehelm Antigravity MCP server in {}",
                        mcp_path.display()
                    );
                }
            }
        }
    }

    if !dry_run && !uninstall {
        match target.as_str() {
            "antigravity" => println!(
                "Next step (Antigravity): Reload MCP servers in Antigravity (Plugins / MCP -> Refresh, or restart the app) so all 15 Tapehelm tools appear immediately."
            ),
            "claude" => println!(
                "Next step (Claude Code): Start a new Claude Code session (or run /mcp) so the PreToolUse hook and 15 Tapehelm MCP tools load."
            ),
            "cursor" => println!(
                "Next step (Cursor): Reload Cursor (Ctrl+Shift+P -> Developer: Reload Window) or toggle the tapehelm MCP server in Settings -> MCP."
            ),
            "codex" => println!(
                "Next step (Codex): Restart your Codex CLI session so the updated MCP config and 15 Tapehelm tools load."
            ),
            "all" => println!(
                "Next step: Reload MCP in your AI IDE (Antigravity: Plugins/MCP -> Refresh; Claude Code: /mcp or new session; Cursor: Reload Window; Codex: restart session) so all 15 Tapehelm tools appear."
            ),
            _ => {}
        }
    }

    Ok(())
}

/// Formats a path safely as a TOML string literal (`'C:\...\tapehelm.exe'`) so Windows
/// backslashes (`\U`, `\t`) never break TOML parsing.
fn format_toml_path_literal(path: &str) -> String {
    if !path.contains('\'') && !path.contains('\n') && !path.contains('\r') {
        format!("'{path}'")
    } else {
        let escaped = path
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n")
            .replace('\r', "\\r");
        format!("\"{escaped}\"")
    }
}

/// Safely merges or removes `[mcp_servers.tapehelm]` in `~/.codex/config.toml`
/// without clobbering existing Codex settings, comments, or sibling MCP servers.
pub fn merge_codex_config_toml(
    existing_toml: &str,
    exe_path: &str,
    uninstall: bool,
) -> Result<String, String> {
    // Strip any existing `[mcp_servers.tapehelm]` section while preserving all other lines.
    let mut kept_lines: Vec<&str> = Vec::new();
    let mut in_tapehelm_section = false;
    for line in existing_toml.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            let header = trimmed.trim_matches(|c| c == '[' || c == ']').trim();
            if header == "mcp_servers.tapehelm" {
                in_tapehelm_section = true;
                continue;
            }
            in_tapehelm_section = false;
        }
        if !in_tapehelm_section {
            kept_lines.push(line);
        }
    }

    while kept_lines.last().is_some_and(|l| l.trim().is_empty()) {
        kept_lines.pop();
    }

    let mut out = kept_lines.join("\n");
    if !uninstall {
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        let cmd_lit = format_toml_path_literal(exe_path);
        out.push_str(&format!(
            "[mcp_servers.tapehelm]\ncommand = {cmd_lit}\nargs = [\"mcp\", \"serve\", \"--mode\", \"paper-only\"]\n"
        ));
    } else if !out.is_empty() {
        out.push('\n');
    }

    Ok(out)
}

/// Safely merges or removes Tapehelm's native Antigravity `tapehelm-firewall` group
/// in `.agents/hooks.json` or `~/.gemini/config/hooks.json` without clobbering sibling groups.
pub fn merge_antigravity_hooks(
    existing_json: &str,
    exe_path: &str,
    uninstall: bool,
) -> Result<Value, String> {
    let mut root: Value = if existing_json.trim().is_empty() {
        Value::Object(Map::new())
    } else {
        serde_json::from_str(existing_json)
            .map_err(|e| format!("existing hooks.json is invalid JSON: {e}"))?
    };
    let root_obj = root
        .as_object_mut()
        .ok_or_else(|| "existing hooks.json root must be a JSON object".to_owned())?;

    if uninstall {
        let _ = root_obj.remove("tapehelm-firewall");
    } else {
        let quoted_cmd = format!("\"{exe_path}\" hook check --format antigravity");
        root_obj.insert(
            "tapehelm-firewall".to_owned(),
            json!({
                "enabled": true,
                "PreToolUse": [
                    {
                        "matcher": "run_command|read_file|write_file|edit_file",
                        "hooks": [
                            {
                                "type": "command",
                                "command": quoted_cmd,
                                "timeout": 10
                            }
                        ]
                    }
                ]
            }),
        );
    }

    Ok(root)
}

/// Safely merges or removes Tapehelm's stdio MCP server entry under `mcpServers.tapehelm`
/// in `.agents/mcp_config.json` or `~/.gemini/config/mcp_config.json`.
pub fn merge_antigravity_mcp_config(
    existing_json: &str,
    exe_path: &str,
    uninstall: bool,
) -> Result<Value, String> {
    let mut root: Value = if existing_json.trim().is_empty() {
        json!({ "mcpServers": {} })
    } else {
        serde_json::from_str(existing_json)
            .map_err(|e| format!("existing mcp_config.json is invalid JSON: {e}"))?
    };
    let root_obj = root
        .as_object_mut()
        .ok_or_else(|| "existing mcp_config.json root must be a JSON object".to_owned())?;
    let servers_val = root_obj
        .entry("mcpServers")
        .or_insert_with(|| Value::Object(Map::new()));
    let servers_obj = servers_val
        .as_object_mut()
        .ok_or_else(|| "existing mcp_config.json `mcpServers` must be a JSON object".to_owned())?;

    if uninstall {
        let _ = servers_obj.remove("tapehelm");
    } else {
        servers_obj.insert(
            "tapehelm".to_owned(),
            json!({
                "command": exe_path,
                "args": ["mcp", "serve", "--mode", "paper-only"]
            }),
        );
    }

    Ok(root)
}

fn default_home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn is_tapehelm_hook_entry(entry: &Value) -> bool {
    if let Some(cmd) = entry.get("command").and_then(Value::as_str) {
        if cmd.contains("tapehelm hook check") {
            return true;
        }
    }
    if let Some(hooks) = entry.get("hooks").and_then(Value::as_array) {
        return hooks.iter().any(|h| {
            h.get("command")
                .and_then(Value::as_str)
                .is_some_and(|c| c.contains("tapehelm hook check"))
        });
    }
    false
}

/// Safely merges or removes Tapehelm's `PreToolUse` hook entry without clobbering unrelated
/// keys or existing user hooks.
pub fn merge_claude_settings(existing_json: &str, uninstall: bool) -> Result<Value, String> {
    let mut root: Value = if existing_json.trim().is_empty() {
        Value::Object(Map::new())
    } else {
        serde_json::from_str(existing_json)
            .map_err(|e| format!("existing settings.json is invalid JSON: {e}"))?
    };
    let root_obj = root
        .as_object_mut()
        .ok_or_else(|| "existing settings.json root must be a JSON object".to_owned())?;

    let hooks_val = root_obj
        .entry("hooks")
        .or_insert_with(|| Value::Object(Map::new()));
    let hooks_obj = hooks_val
        .as_object_mut()
        .ok_or_else(|| "existing settings.json `hooks` must be a JSON object".to_owned())?;

    let pre_val = hooks_obj
        .entry("PreToolUse")
        .or_insert_with(|| Value::Array(Vec::new()));
    let pre_arr = pre_val
        .as_array_mut()
        .ok_or_else(|| "existing settings.json `hooks.PreToolUse` must be an array".to_owned())?;

    pre_arr.retain(|entry| !is_tapehelm_hook_entry(entry));

    if !uninstall {
        pre_arr.push(json!({
            "matcher": "Bash|Shell|PowerShell|Read|View|Edit|Write",
            "hooks": [
                {
                    "type": "command",
                    "command": "tapehelm hook check --claude-hook"
                }
            ]
        }));
    } else if pre_arr.is_empty() {
        let _ = hooks_obj.remove("PreToolUse");
        if hooks_obj.is_empty() {
            let _ = root_obj.remove("hooks");
        }
    }

    Ok(root)
}

/// Safely merges or removes Tapehelm's Cursor hook entry in `hooks.json`.
pub fn merge_cursor_hooks(existing_json: &str, uninstall: bool) -> Result<Value, String> {
    let mut root: Value = if existing_json.trim().is_empty() {
        json!({ "version": 1, "hooks": {} })
    } else {
        serde_json::from_str(existing_json)
            .map_err(|e| format!("existing cursor hooks.json is invalid JSON: {e}"))?
    };
    let root_obj = root
        .as_object_mut()
        .ok_or_else(|| "existing cursor hooks.json root must be a JSON object".to_owned())?;
    let hooks_val = root_obj
        .entry("hooks")
        .or_insert_with(|| Value::Object(Map::new()));
    let hooks_obj = hooks_val
        .as_object_mut()
        .ok_or_else(|| "existing cursor hooks.json `hooks` must be a JSON object".to_owned())?;

    let arr_val = hooks_obj
        .entry("beforeShellExecution")
        .or_insert_with(|| Value::Array(Vec::new()));
    let arr = arr_val
        .as_array_mut()
        .ok_or_else(|| "cursor `hooks.beforeShellExecution` must be an array".to_owned())?;

    arr.retain(|entry| !is_tapehelm_hook_entry(entry));

    if !uninstall {
        arr.push(json!({
            "command": "tapehelm hook check"
        }));
    } else if arr.is_empty() {
        let _ = hooks_obj.remove("beforeShellExecution");
    }

    Ok(root)
}

/// Entrypoint for `tapehelm kite <ARGS...>` transparent sandbox proxy.
pub fn cmd_kite_proxy(args: &[String]) -> ExitCode {
    // Hard recursion guard: prevents fork loops if a PATH shim ever re-invokes `tapehelm kite`.
    if std::env::var("TAPEHELM_SHIELD_DEPTH")
        .ok()
        .is_some_and(|v| !v.trim().is_empty() && v.trim() != "0")
    {
        let out = json!({
            "paper": false,
            "intercepted_by": "tapehelm",
            "verdict": "BLOCKED",
            "rule": "SHIELD_RECURSION_BLOCKED",
            "reason": "Detected recursive tapehelm kite invocation via PATH shim; aborting to prevent fork loop.",
            "real_kite_spawns": 0
        });
        println!("{out}");
        return ExitCode::from(2);
    }

    if args.is_empty() {
        eprintln!("error: missing kite subcommand (try `tapehelm kite doctor`)");
        return ExitCode::from(2);
    }

    if th_risk::is_kite_credential_reveal_args(args) {
        return emit_approve_blocked(
            "CREDENTIAL_REVEAL_BLOCKED",
            "Blocked `kite config ... --reveal`: revealing Zerodha access tokens or API secrets is forbidden. Use `kite config show` (redacted) or `tapehelm doctor` instead.",
            None,
        );
    }

    if should_intercept_kite_args(args) {
        return handle_intercepted_kite_write(args);
    }

    if let Err(reason) = validate_readonly_kite_passthrough(args) {
        eprintln!("TAPEHELM KITE PROXY BLOCKED: {reason}");
        return ExitCode::from(2);
    }

    let kite = KiteAdapter::from_env(ExecutionMode::ReadOnly);
    let bin = kite.bin_path().clone();
    match Command::new(&bin)
        .args(args)
        .env("TAPEHELM_SHIELD_DEPTH", "1")
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()
    {
        Ok(status) => status
            .code()
            .and_then(|c| u8::try_from(c).ok())
            .map_or_else(|| ExitCode::from(1), ExitCode::from),
        Err(err) => {
            if err.kind() == std::io::ErrorKind::NotFound {
                eprintln!(
                    "error: kite binary '{}' not found. Install zerodha/kite-cli or set TAPEHELM_KITE_BIN=/path/to/kite",
                    bin.display()
                );
            } else {
                eprintln!("error: failed to execute kite binary: {err}");
            }
            ExitCode::from(1)
        }
    }
}

/// Intercepts any mutating `kite` command OR any `--confirm` flag.
/// - In `GuardMode::ReadOnly`: blocks EVERY mutating `--confirm` command (`READ_ONLY_MODE_BLOCKED`, 0 paper fills, 0 live spawns).
/// - In `GuardMode::Paper` (default): executes strictly against Tapehelm's local RiskKernel + L2 paper matcher + WAL (0 live spawns).
/// - In `GuardMode::Approve`: runs pre-queue SEBI/Kill-Switch/fat-finger checks, queues a single-use Two-Key Human Approval
///   on the running console, waits for human sign-off, atomically claims the approval, and ONLY then spawns real `kite`.
fn handle_intercepted_kite_write(args: &[String]) -> ExitCode {
    let guard_cfg = th_risk::load_guard_mode();
    if guard_cfg.mode == th_risk::GuardMode::ReadOnly {
        return emit_approve_blocked(
            "READ_ONLY_MODE_BLOCKED",
            "Guard mode is 'readonly': all mutating --confirm commands are blocked (0 live spawns, 0 paper fills). Switch to 'paper' or 'approve' in an interactive terminal to execute orders.",
            None,
        );
    }
    if guard_cfg.mode == th_risk::GuardMode::Approve {
        return handle_approve_mode_kite_write(args, &guard_cfg);
    }
    let wh_dir = Warehouse::default_path();
    let _ = std::fs::create_dir_all(&wh_dir);
    let wal_path = wh_dir.join("kite_proxy.wal");
    let out = simulate_intercepted_kite_write_with_wal(args, Some(&wal_path), true);
    println!("{out}");
    ExitCode::SUCCESS
}

fn emit_approve_blocked(rule: &str, reason: &str, id: Option<&str>) -> ExitCode {
    let mut obj = Map::new();
    obj.insert("paper".to_owned(), Value::Bool(false));
    obj.insert("intercepted_by".to_owned(), Value::String("tapehelm".to_owned()));
    obj.insert("verdict".to_owned(), Value::String("BLOCKED".to_owned()));
    obj.insert("rule".to_owned(), Value::String(rule.to_owned()));
    obj.insert("reason".to_owned(), Value::String(reason.to_owned()));
    obj.insert("real_kite_spawns".to_owned(), Value::Number(0.into()));
    if let Some(aid) = id {
        obj.insert("approval_id".to_owned(), Value::String(aid.to_owned()));
    }
    println!("{}", Value::Object(obj));
    ExitCode::from(2)
}

fn lookup_console_quote_paise(paper: &Value, symbol: &str, exchange: &str) -> Option<i64> {
    let sym_upper = symbol.trim().to_ascii_uppercase();
    let exch_upper = exchange.trim().to_ascii_uppercase();
    let mut target_token: Option<u64> = paper
        .get("symbol_tokens")
        .and_then(Value::as_object)
        .and_then(|m| {
            m.iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(&sym_upper))
                .and_then(|(_, v)| v.as_u64())
        });
    if target_token.is_none() {
        target_token = paper
            .get("token_to_symbol")
            .and_then(Value::as_object)
            .and_then(|m| {
                m.iter()
                    .find(|(_, meta)| {
                        let s = meta.get("symbol").and_then(Value::as_str).unwrap_or("");
                        let e = meta.get("exchange").and_then(Value::as_str).unwrap_or("");
                        s.eq_ignore_ascii_case(&sym_upper) && e.eq_ignore_ascii_case(&exch_upper)
                    })
                    .and_then(|(tok_str, _)| tok_str.parse::<u64>().ok())
            });
    }
    let ticks = paper.get("ticks").and_then(Value::as_array)?;
    let tick = if let Some(tok) = target_token {
        ticks
            .iter()
            .find(|t| t.get("instrument_token").and_then(Value::as_u64) == Some(tok))
    } else {
        None
    }?;
    let ltp_e4 = tick.get("last_price").and_then(Value::as_i64)?;
    if ltp_e4 <= 0 {
        return None;
    }
    Some(ltp_e4.saturating_add(50) / 100)
}

fn handle_approve_mode_kite_write(
    args: &[String],
    guard_cfg: &th_risk::GuardModeConfig,
) -> ExitCode {
    // Parse flags & positionals without mutating `args` (exact `args` will be hashed & executed).
    let mut flags: Map<String, Value> = Map::new();
    let mut pos: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let tok = args[i].as_str();
        let low = tok.to_ascii_lowercase();
        if low == "--confirm" || low.starts_with("--confirm=") || matches!(low.as_str(), "--json" | "--dry-run" | "--no-color") {
            i += 1;
            continue;
        }
        if tok.starts_with("--") {
            let key = low.trim_start_matches("--");
            if let Some((k, v)) = key.split_once('=') {
                flags.insert(k.to_owned(), Value::String(v.to_owned()));
                i += 1;
            } else if let Some(val) = args.get(i + 1) {
                flags.insert(key.to_owned(), Value::String(val.clone()));
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        pos.push(low);
        i += 1;
    }

    let first = pos.first().map(String::as_str).unwrap_or("other");
    let second = pos.get(1).map(String::as_str).unwrap_or("");
    let command_family = first.to_owned();

    // Never allow `kite auth logout` even in Approve mode.
    if first == "auth" && second == "logout" {
        return emit_approve_blocked(
            "AUTH_LOGOUT_BLOCKED",
            "Blocked `kite auth logout`: user must sign out manually in their own terminal.",
            None,
        );
    }

    let symbol_opt = flags
        .get("tradingsymbol")
        .or_else(|| flags.get("symbol"))
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_uppercase())
        .filter(|s| !s.is_empty());
    let exchange = flags
        .get("exchange")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_uppercase())
        .unwrap_or_else(|| "NSE".to_owned());
    let side_opt = flags
        .get("transaction-type")
        .or_else(|| flags.get("side"))
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_uppercase())
        .filter(|s| !s.is_empty());
    let qty_opt = flags
        .get("quantity")
        .or_else(|| flags.get("qty"))
        .and_then(Value::as_str)
        .and_then(|s| s.trim().parse::<i64>().ok())
        .filter(|&q| q > 0);
    let order_type = flags
        .get("order-type")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_uppercase())
        .unwrap_or_else(|| {
            if flags.contains_key("price") {
                "LIMIT".to_owned()
            } else {
                "MARKET".to_owned()
            }
        });
    let validity = flags
        .get("validity")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_uppercase());
    let market_protection = flags
        .get("market-protection")
        .and_then(Value::as_str)
        .and_then(parse_market_protection);

    // 1. Pre-Queue SEBI 2026 checks (BEFORE contacting /api/approvals).
    if first == "orders" && second == "place" {
        if let Some(GuardDecision::Block { rule, reason }) = th_risk::check_sebi_algo_preflight(
            true,
            &exchange,
            &order_type,
            validity.as_deref(),
            market_protection,
        ) {
            return emit_approve_blocked(rule, &reason, None);
        }
    }

    // 2. Console availability check (fail-closed if no console is running).
    let Some((base_url, token)) = resolve_telemetry_target(None) else {
        return emit_approve_blocked(
            "APPROVAL_CONSOLE_OFFLINE",
            "Two-Key Approval requires 'tapehelm up' for Kill Switch, WAL audit, and out-of-band confirmation. No live order was sent.",
            None,
        );
    };
    let Ok(client) = reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_millis(500))
        .timeout(Duration::from_millis(3_000))
        .build()
    else {
        return emit_approve_blocked(
            "APPROVAL_CONSOLE_OFFLINE",
            "Failed to initialize local HTTP client for console approval.",
            None,
        );
    };

    let paper_val = match client
        .get(format!("{base_url}/api/paper"))
        .header("X-Tapehelm-Token", &token)
        .send()
    {
        Ok(r) if r.status().is_success() => match r.json::<Value>() {
            Ok(v) => v,
            Err(_) => {
                return emit_approve_blocked(
                    "APPROVAL_CONSOLE_OFFLINE",
                    "Two-Key Approval requires 'tapehelm up' for Kill Switch, WAL audit, and out-of-band confirmation. No live order was sent.",
                    None,
                );
            }
        },
        _ => {
            return emit_approve_blocked(
                "APPROVAL_CONSOLE_OFFLINE",
                "Two-Key Approval requires 'tapehelm up' for Kill Switch, WAL audit, and out-of-band confirmation. No live order was sent.",
                None,
            );
        }
    };

    // 3. Kill Switch pre-check BEFORE queueing.
    if paper_val
        .get("kill_switch_tripped")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return emit_approve_blocked(
            "KILL_SWITCH_LATCHED",
            "Console Kill Switch is latched. No live approval queued and no order sent.",
            None,
        );
    }

    // 4. Fat-Finger Cap (strict integer paise — zero floats).
    let is_order_mutation = matches!(
        (first, second),
        ("orders", "place" | "modify") | ("gtt", "place" | "create" | "modify")
    );
    let cli_price_paise = flags
        .get("price")
        .or_else(|| flags.get("trigger-price"))
        .and_then(Value::as_str)
        .and_then(|s| th_core::Price::from_decimal_str(s).ok())
        .map(|p| p.raw().saturating_add(50) / 100)
        .filter(|&p| p > 0);
    let effective_price_paise = cli_price_paise.or_else(|| {
        symbol_opt
            .as_deref()
            .and_then(|sym| lookup_console_quote_paise(&paper_val, sym, &exchange))
    });
    let estimated_value_paise = match (qty_opt, effective_price_paise) {
        (Some(q), Some(px_paise)) => i128::from(q)
            .checked_mul(i128::from(px_paise))
            .and_then(|v| i64::try_from(v).ok()),
        _ => None,
    };

    if let Some(cap_paise) = guard_cfg.max_order_value_paise {
        if is_order_mutation {
            let Some(est_paise) = estimated_value_paise else {
                return emit_approve_blocked(
                    "ORDER_VALUE_UNKNOWN_BLOCKED",
                    "Fat-finger cap is active, but order quantity/price could not be determined. Pass --price or stream live L2 quotes first.",
                    None,
                );
            };
            if i128::from(est_paise) > i128::from(cap_paise) {
                return emit_approve_blocked(
                    "MAX_ORDER_VALUE_EXCEEDED",
                    &format!(
                        "Estimated order value ({} paise) exceeds max_order_value_paise ({} paise).",
                        est_paise, cap_paise
                    ),
                    None,
                );
            }
        }
    }

    // 5. Queue pending approval on console (`POST /api/approvals` omits `code`).
    let payload_sha256 = th_server::canonical_argv_sha256(args);
    let create_body = json!({
        "argv": args,
        "command_family": command_family,
        "symbol": symbol_opt,
        "side": side_opt,
        "quantity": qty_opt,
        "estimated_value_paise": estimated_value_paise,
        "ttl_secs": guard_cfg.approval_ttl_secs
    });
    let create_resp = match client
        .post(format!("{base_url}/api/approvals"))
        .header("X-Tapehelm-Token", &token)
        .json(&create_body)
        .send()
    {
        Ok(r) => r,
        Err(e) => {
            return emit_approve_blocked(
                "APPROVAL_CONSOLE_OFFLINE",
                &format!("Failed to queue approval on console: {e}"),
                None,
            );
        }
    };
    let create_status = create_resp.status();
    let create_val: Value = create_resp.json().unwrap_or_else(|_| json!({}));
    if !create_status.is_success() {
        let err_code = create_val
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("APPROVAL_QUEUE_FAILED");
        let err_msg = create_val
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("Console rejected approval queue request.");
        return emit_approve_blocked(err_code, err_msg, None);
    }

    let approval_id = create_val
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let expires_at_ms = create_val
        .get("expires_at_epoch_ms")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    if approval_id.is_empty() {
        return emit_approve_blocked(
            "APPROVAL_QUEUE_FAILED",
            "Console returned empty approval ID.",
            None,
        );
    }

    eprintln!(
        "[Tapehelm] Pending human approval {approval_id} (expires in {}s). Approve in browser ({base_url}) or interactive terminal: tapehelm approve {approval_id}",
        guard_cfg.approval_ttl_secs
    );

    // 6. Poll `GET /api/approvals/:id/status` until Approved / Rejected / Expired.
    let status_url = format!("{base_url}/api/approvals/{approval_id}/status");
    loop {
        let now_ms = th_risk::guard_mode::now_epoch_ms();
        if expires_at_ms > 0 && now_ms > expires_at_ms.saturating_add(2_000) {
            return emit_approve_blocked(
                "APPROVAL_EXPIRED",
                "Approval TTL expired before human confirmation.",
                Some(&approval_id),
            );
        }
        if let Ok(resp) = client
            .get(&status_url)
            .header("X-Tapehelm-Token", &token)
            .send()
        {
            if let Ok(sv) = resp.json::<Value>() {
                match sv.get("status").and_then(Value::as_str) {
                    Some("approved") => break,
                    Some("rejected") => {
                        let rsn = sv
                            .get("reject_reason")
                            .and_then(Value::as_str)
                            .unwrap_or("Human operator rejected the approval request.");
                        return emit_approve_blocked("HUMAN_REJECTED", rsn, Some(&approval_id));
                    }
                    Some("expired") => {
                        return emit_approve_blocked(
                            "APPROVAL_EXPIRED",
                            "Approval TTL expired before human confirmation.",
                            Some(&approval_id),
                        );
                    }
                    Some("pending") => {}
                    Some(other) => {
                        return emit_approve_blocked(
                            "APPROVAL_INVALID_STATE",
                            &format!("Unexpected approval status '{other}'."),
                            Some(&approval_id),
                        );
                    }
                    None => {}
                }
            }
        }
        std::thread::sleep(Duration::from_millis(200));
    }

    // 7. Atomic single-use claim verifying canonical SHA-256 + active Kill Switch.
    let claim_resp = match client
        .post(format!("{base_url}/api/approvals/{approval_id}/claim"))
        .header("X-Tapehelm-Token", &token)
        .json(&json!({ "payload_sha256": payload_sha256 }))
        .send()
    {
        Ok(r) => r,
        Err(e) => {
            return emit_approve_blocked(
                "APPROVAL_CLAIM_FAILED",
                &format!("Failed to claim approval before execution: {e}"),
                Some(&approval_id),
            );
        }
    };
    if !claim_resp.status().is_success() {
        let cv: Value = claim_resp.json().unwrap_or_else(|_| json!({}));
        let err_code = cv
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("APPROVAL_CLAIM_FAILED");
        let err_msg = cv
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("Approval claim failed.");
        return emit_approve_blocked(err_code, err_msg, Some(&approval_id));
    }

    // 8. ONLY after atomic claim succeeds: spawn real `kite` directly via tokenized `args` (zero shell).
    let kite = KiteAdapter::from_env(ExecutionMode::ReadOnly);
    let bin = kite.bin_path().clone();
    let (success, exit_code) = match Command::new(&bin)
        .args(args)
        .env("TAPEHELM_SHIELD_DEPTH", "1")
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()
    {
        Ok(st) => {
            let code = st.code().unwrap_or(1);
            (st.success(), code)
        }
        Err(err) => {
            eprintln!("error: failed to execute kite binary '{}': {err}", bin.display());
            (false, 1)
        }
    };

    let _ = client
        .post(format!("{base_url}/api/approvals/{approval_id}/complete"))
        .header("X-Tapehelm-Token", &token)
        .json(&json!({ "success": success, "exit_code": exit_code }))
        .send();

    u8::try_from(exit_code).map_or_else(|_| ExitCode::from(1), ExitCode::from)
}

/// Core reusable in-process paper L2 interception helper (zero real `kite` spawns).
fn simulate_intercepted_kite_write_with_wal(
    args: &[String],
    wal_path_opt: Option<&Path>,
    send_telemetry: bool,
) -> Value {
    let t0 = Instant::now();
    let mut has_confirm = false;
    let mut flags: Map<String, Value> = Map::new();
    let mut pos: Vec<String> = Vec::new();
    let mut pos_raw: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let tok = args[i].as_str();
        let low = tok.to_ascii_lowercase();
        if low == "--confirm" || low.starts_with("--confirm=") {
            has_confirm = true;
            i += 1;
            continue;
        }
        if matches!(low.as_str(), "--json" | "--dry-run" | "--no-color") {
            i += 1;
            continue;
        }
        if tok.starts_with("--") {
            let key = low.trim_start_matches("--");
            if let Some((k, v)) = key.split_once('=') {
                flags.insert(k.to_owned(), Value::String(v.to_owned()));
                i += 1;
            } else if let Some(val) = args.get(i + 1) {
                flags.insert(key.to_owned(), Value::String(val.clone()));
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        pos.push(low);
        pos_raw.push(tok.to_owned());
        i += 1;
    }

    let first = pos.first().map(String::as_str).unwrap_or("");
    let second = pos.get(1).map(String::as_str).unwrap_or("");
    let explicit_console_url = std::env::var("TAPEHELM_CONSOLE_URL")
        .ok()
        .filter(|s| !s.trim().is_empty());

    let market_protection = flags
        .get("market-protection")
        .and_then(Value::as_str)
        .and_then(parse_market_protection);

    // Only `orders place` runs full L2 paper order simulation; `orders cancel|modify` route
    // directly to a running console when discovered; other mutations fail closed cleanly.
    if first == "orders" && (second == "cancel" || second == "modify") && send_telemetry {
        if let Some(oid) = flags
            .get("order-id")
            .and_then(Value::as_str)
            .or_else(|| pos_raw.get(2).map(String::as_str))
        {
            if let Some(console_res) = route_order_action_to_console(
                explicit_console_url.as_deref(),
                second,
                oid,
                &flags,
                has_confirm,
                market_protection,
            ) {
                return console_res;
            }
        }
    }

    if first != "orders" || second != "place" {
        let rule = if has_confirm {
            "LIVE_CONFIRM_BLOCKED"
        } else {
            "LIVE_MUTATION_BLOCKED"
        };
        let reason = format!(
            "Intercepted `kite {first} {second}` inside Tapehelm sandbox — live broker binary was NOT spawned."
        );
        let latency_ns = u64::try_from(t0.elapsed().as_nanos()).unwrap_or(0);
        if send_telemetry {
            send_console_agent_event(
                explicit_console_url.as_deref(),
                "KITE_PROXY",
                "BLOCKED",
                &format!("{first}:{second}").to_ascii_uppercase(),
                Some(rule),
                Some(&reason),
                latency_ns,
            );
        }
        let mut out = json!({
            "paper": true,
            "intercepted_by": "tapehelm",
            "live_confirm_blocked": has_confirm,
            "verdict": "BLOCKED",
            "order_id": Value::Null,
            "rule": rule,
            "reason": reason,
            "fees_paise": 0
        });
        if let Some(mp) = market_protection {
            if let Some(obj) = out.as_object_mut() {
                obj.insert("market_protection".to_owned(), Value::Number(mp.into()));
            }
        }
        return out;
    }

    let symbol_raw = flags
        .get("tradingsymbol")
        .or_else(|| flags.get("symbol"))
        .and_then(Value::as_str)
        .unwrap_or("INFY");
    let (exch_default, symbol_clean) = if let Some((ex, sy)) = symbol_raw.split_once(':') {
        (ex.to_ascii_uppercase(), sy.to_ascii_uppercase())
    } else {
        ("NSE".to_owned(), symbol_raw.to_ascii_uppercase())
    };
    let exchange_raw = flags
        .get("exchange")
        .and_then(Value::as_str)
        .unwrap_or(&exch_default);
    let side_raw = flags
        .get("transaction-type")
        .or_else(|| flags.get("side"))
        .and_then(Value::as_str)
        .unwrap_or("BUY");
    let order_type_raw = flags
        .get("order-type")
        .and_then(Value::as_str)
        .unwrap_or("MARKET")
        .to_ascii_uppercase();
    let product_raw = flags
        .get("product")
        .and_then(Value::as_str)
        .unwrap_or("MIS");
    let qty_raw = flags
        .get("quantity")
        .or_else(|| flags.get("qty"))
        .and_then(Value::as_str)
        .unwrap_or("1");
    let note_raw = flags
        .get("tag")
        .or_else(|| flags.get("note"))
        .and_then(Value::as_str)
        .unwrap_or("tapehelm kite proxy");

    if validate_param("symbol", &symbol_clean).is_err()
        || validate_param("exchange", exchange_raw).is_err()
    {
        return json!({
            "paper": true,
            "intercepted_by": "tapehelm",
            "live_confirm_blocked": has_confirm,
            "verdict": "BLOCKED",
            "order_id": Value::Null,
            "rule": "INVALID_PARAM",
            "reason": "invalid symbol or exchange parameter",
            "fees_paise": 0
        });
    }

    // SEBI 2026 Retail Algo Pre-Flight Guard (enabled by default in RiskConfig).
    // Runs before `parse_exchange` so commodity exchanges (`MCX`, `NCDEX`, `BCO`) with `IOC`
    // return the exact `SEBI_IOC_BLOCKED` verdict instead of `INVALID_PARAM`.
    let validity_raw = flags.get("validity").and_then(Value::as_str);
    let default_risk_cfg = RiskConfig::default();
    if let Some(GuardDecision::Block { rule, reason }) = check_sebi_algo_preflight(
        default_risk_cfg.sebi_algo_guard,
        exchange_raw,
        &order_type_raw,
        validity_raw,
        market_protection,
    ) {
        let latency_ns = u64::try_from(t0.elapsed().as_nanos()).unwrap_or(0);
        if send_telemetry {
            send_console_agent_event(
                explicit_console_url.as_deref(),
                "KITE_PROXY",
                "BLOCKED",
                &symbol_clean,
                Some(rule),
                Some(&reason),
                latency_ns,
            );
        }
        return json!({
            "paper": true,
            "intercepted_by": "tapehelm",
            "live_confirm_blocked": has_confirm,
            "verdict": "BLOCKED",
            "order_id": Value::Null,
            "rule": rule,
            "reason": reason,
            "symbol": symbol_clean,
            "exchange": exchange_raw.to_ascii_uppercase(),
            "side": side_raw.to_ascii_uppercase(),
            "order_type": order_type_raw,
            "validity": validity_raw,
            "fees_paise": 0,
            "note": note_raw
        });
    }

    let Ok(exchange) = parse_exchange(exchange_raw) else {
        return json!({
            "paper": true,
            "intercepted_by": "tapehelm",
            "live_confirm_blocked": has_confirm,
            "verdict": "BLOCKED",
            "order_id": Value::Null,
            "rule": "INVALID_PARAM",
            "reason": format!("unknown exchange '{exchange_raw}'"),
            "fees_paise": 0
        });
    };
    let Ok(side) = parse_side(side_raw) else {
        return json!({
            "paper": true,
            "intercepted_by": "tapehelm",
            "live_confirm_blocked": has_confirm,
            "verdict": "BLOCKED",
            "order_id": Value::Null,
            "rule": "INVALID_PARAM",
            "reason": format!("unknown side '{side_raw}'"),
            "fees_paise": 0
        });
    };
    let Ok(product) = parse_product(product_raw) else {
        return json!({
            "paper": true,
            "intercepted_by": "tapehelm",
            "live_confirm_blocked": has_confirm,
            "verdict": "BLOCKED",
            "order_id": Value::Null,
            "rule": "INVALID_PARAM",
            "reason": format!("unknown product '{product_raw}'"),
            "fees_paise": 0
        });
    };
    let Ok(qty_num) = qty_raw.parse::<i64>() else {
        return json!({
            "paper": true,
            "intercepted_by": "tapehelm",
            "live_confirm_blocked": has_confirm,
            "verdict": "BLOCKED",
            "order_id": Value::Null,
            "rule": "INVALID_PARAM",
            "reason": format!("invalid quantity '{qty_raw}'"),
            "fees_paise": 0
        });
    };
    let Ok(qty) = Qty::new_positive(qty_num) else {
        return json!({
            "paper": true,
            "intercepted_by": "tapehelm",
            "live_confirm_blocked": has_confirm,
            "verdict": "BLOCKED",
            "order_id": Value::Null,
            "rule": "INVALID_PARAM",
            "reason": "quantity must be strictly positive",
            "fees_paise": 0
        });
    };

    let order_type = match order_type_raw.as_str() {
        "MARKET" => OrderType::Market,
        "LIMIT" => OrderType::Limit,
        "SL" => OrderType::Sl,
        "SL-M" | "TRAILING_SL" => OrderType::Slm,
        other => {
            return json!({
                "paper": true,
                "intercepted_by": "tapehelm",
                "live_confirm_blocked": has_confirm,
                "verdict": "BLOCKED",
                "order_id": Value::Null,
                "rule": "INVALID_PARAM",
                "reason": format!("unsupported order-type '{other}' (expected MARKET|LIMIT|SL|SL-M|TRAILING_SL)"),
                "fees_paise": 0
            });
        }
    };
    let limit_price = match flags.get("price").and_then(Value::as_str) {
        Some(s) if !s.trim().is_empty() => match Price::from_decimal_str(s) {
            Ok(p) => Some(p),
            Err(e) => {
                return json!({
                    "paper": true,
                    "intercepted_by": "tapehelm",
                    "live_confirm_blocked": has_confirm,
                    "verdict": "BLOCKED",
                    "order_id": Value::Null,
                    "rule": "INVALID_PARAM",
                    "reason": format!("invalid --price '{s}': {e}"),
                    "fees_paise": 0
                });
            }
        },
        _ => None,
    };
    let trigger_price = match flags.get("trigger-price").and_then(Value::as_str) {
        Some(s) if !s.trim().is_empty() => match Price::from_decimal_str(s) {
            Ok(p) => Some(p),
            Err(e) => {
                return json!({
                    "paper": true,
                    "intercepted_by": "tapehelm",
                    "live_confirm_blocked": has_confirm,
                    "verdict": "BLOCKED",
                    "order_id": Value::Null,
                    "rule": "INVALID_PARAM",
                    "reason": format!("invalid --trigger-price '{s}': {e}"),
                    "fees_paise": 0
                });
            }
        },
        _ => None,
    };
    let trailing_offset_raw = flags.get("trailing-offset").and_then(Value::as_str);
    if let Some(s) = trailing_offset_raw.filter(|v| !v.trim().is_empty()) {
        if let Err(e) = Price::from_decimal_str(s) {
            return json!({
                "paper": true,
                "intercepted_by": "tapehelm",
                "live_confirm_blocked": has_confirm,
                "verdict": "BLOCKED",
                "order_id": Value::Null,
                "rule": "INVALID_PARAM",
                "reason": format!("invalid --trailing-offset '{s}': {e}"),
                "fees_paise": 0
            });
        }
    }

    let now_ms = now_epoch_millis();
    let now_ns = now_ms.saturating_mul(1_000_000);
    let cid = format!("proxy-{now_ms}");

    // When a loopback Tapehelm console is running, execute strictly through it as the single
    // source of truth for Kill Switch, open positions, daily loss buffer, and WAL.
    if send_telemetry {
        if let Some(console_res) = route_place_order_to_console(
            explicit_console_url.as_deref(),
            &symbol_clean,
            exchange.as_str(),
            side.as_str(),
            &order_type_raw,
            product.as_str(),
            qty.raw(),
            flags.get("price").and_then(Value::as_str),
            flags.get("trigger-price").and_then(Value::as_str),
            trailing_offset_raw,
            note_raw,
            &cid,
            has_confirm,
            market_protection,
        ) {
            return console_res;
        }
    }

    let order_id = format!("PAPER-PROXY-{now_ms}");
    let ref_price = limit_price
        .or(trigger_price)
        .unwrap_or_else(|| default_sandbox_price(&symbol_clean));
    let token = InstrumentToken(408_065);
    let synth_tick = synthetic_l2_tick(token, ref_price, now_ns);

    let intent = OrderIntent {
        client_order_id: cid.clone(),
        exchange,
        symbol: symbol_clean.clone(),
        side,
        order_type,
        product,
        qty,
        limit_price,
        trigger_price,
    };

    // Execute strictly against local RiskKernel + L2Matcher + PaperLedger + WAL.
    let mut risk = RiskKernel::new(RiskConfig {
        mode: ExecutionMode::PaperOnly,
        ..Default::default()
    });
    let mut matcher = L2Matcher::new();
    matcher.update_tick(synth_tick);
    let mut ledger = PaperLedger::new(100_000_000);
    let snapshot = PortfolioSnapshot::default();
    let verdict = risk.evaluate(&intent, ref_price, &snapshot, now_ns);

    let mut wal_opt = wal_path_opt.and_then(|wp| {
        WalWriter::open_or_recover_with_policy(wp, SyncPolicy::EveryNFrames(16))
            .ok()
            .map(|(w, _)| w)
    });
    if let Some(ref mut w) = wal_opt {
        let _ = w.append_at(now_ns, &Event::OrderSubmitted(intent.clone()));
        let _ = w.append_at(
            now_ns,
            &Event::RiskEvaluated {
                client_order_id: cid.clone(),
                verdict: verdict.clone(),
            },
        );
    }

    let latency_ns = u64::try_from(t0.elapsed().as_nanos()).unwrap_or(0);
    if let RiskVerdict::Blocked { rule, reason } = verdict {
        if let Some(ref mut w) = wal_opt {
            let _ = w.flush_and_sync();
        }
        if send_telemetry {
            send_console_agent_event(
                explicit_console_url.as_deref(),
                "KITE_PROXY",
                "BLOCKED",
                &symbol_clean,
                Some(&rule),
                Some(&reason),
                latency_ns,
            );
        }
        return json!({
            "paper": true,
            "intercepted_by": "tapehelm",
            "live_confirm_blocked": has_confirm,
            "verdict": "BLOCKED",
            "order_id": order_id,
            "client_order_id": cid,
            "rule": rule,
            "reason": reason,
            "symbol": symbol_clean,
            "exchange": exchange.as_str(),
            "side": side.as_str(),
            "quantity": qty.raw(),
            "fees_paise": 0,
            "note": note_raw
        });
    }

    let segment = match (exchange.as_str(), product) {
        ("NFO" | "BFO", _) if symbol_clean.ends_with("CE") || symbol_clean.ends_with("PE") => {
            Segment::FnoOptions
        }
        ("NFO" | "BFO", _) => Segment::FnoFutures,
        (_, Product::Cnc) => Segment::EquityDelivery,
        _ => Segment::EquityIntraday,
    };
    let (fees_paise, fill_price_str, filled_qty) = match matcher.match_order(token, &intent, segment) {
        Ok(res) => {
            if let Some(fp) = res.avg_fill_price {
                let _ = ledger.apply_fill(token, side, res.filled_qty, fp, res.fees);
            }
            if let Some(ref mut w) = wal_opt {
                if let Some(fp) = res.avg_fill_price {
                    let _ = w.append_at(
                        now_ns,
                        &Event::OrderFilled(th_core::FillEvent {
                            order_id: order_id.clone(),
                            client_order_id: cid.clone(),
                            fill_price: fp,
                            fill_qty: res.filled_qty,
                            fee_paise: res.fees.total_paise,
                            is_partial: res.is_partial(),
                        }),
                    );
                }
                let _ = w.flush_and_sync();
            }
            (
                res.fees.total_paise,
                res.avg_fill_price.map(|p| p.to_string()),
                res.filled_qty.raw(),
            )
        }
        Err(_) => (0, None, 0),
    };

    let reason = if has_confirm {
        "Intercepted live --confirm order and simulated strictly in L2 paper sandbox"
    } else {
        "Simulated strictly in Tapehelm L2 paper sandbox"
    };
    if send_telemetry {
        send_console_agent_event(
            explicit_console_url.as_deref(),
            "KITE_PROXY",
            "ALLOWED",
            &symbol_clean,
            Some("PAPER_SANDBOX_INTERCEPT"),
            Some(reason),
            latency_ns,
        );
    }

    let mut out = json!({
        "paper": true,
        "intercepted_by": "tapehelm",
        "live_confirm_blocked": has_confirm,
        "verdict": "ALLOWED",
        "rule": "PAPER_SANDBOX_INTERCEPT",
        "order_id": order_id,
        "client_order_id": cid,
        "symbol": symbol_clean,
        "exchange": exchange.as_str(),
        "side": side.as_str(),
        "order_type": order_type_raw,
        "quantity": qty.raw(),
        "filled_qty": filled_qty,
        "avg_fill_price": fill_price_str,
        "fees_paise": fees_paise,
        "reason": reason,
        "note": note_raw
    });
    if let Some(mp) = market_protection {
        if let Some(obj) = out.as_object_mut() {
            obj.insert("market_protection".to_owned(), Value::Number(mp.into()));
        }
    }
    out
}

/// Routes an intercepted `orders place` directly to the running loopback console's
/// `/api/paper/proxy-order` endpoint so Kill Switch, positions, and WAL share a single source of truth.
/// Returns `None` only when no console is reachable (caller falls back to local `kite_proxy.wal`).
#[allow(clippy::too_many_arguments)]
fn route_place_order_to_console(
    explicit_console_url: Option<&str>,
    symbol: &str,
    exchange: &str,
    side: &str,
    order_type: &str,
    product: &str,
    qty: i64,
    limit_price: Option<&str>,
    trigger_price: Option<&str>,
    trailing_offset: Option<&str>,
    note: &str,
    client_order_id: &str,
    has_confirm: bool,
    market_protection: Option<i64>,
) -> Option<Value> {
    let (clean_url, clean_token) = resolve_telemetry_target(explicit_console_url)?;
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_millis(CONSOLE_PROXY_TIMEOUT_MS))
        .connect_timeout(Duration::from_millis(CONSOLE_PROXY_CONNECT_MS))
        .build()
        .ok()?;
    let mut body = json!({
        "exchange": exchange,
        "symbol": symbol,
        "side": side,
        "order_type": order_type,
        "product": product,
        "quantity": qty,
        "client_order_id": client_order_id,
        "note": note,
        "source": "KITE_PROXY",
        "live_confirm_blocked": has_confirm
    });
    if let Some(lp) = limit_price.filter(|s| !s.trim().is_empty()) {
        body["limit_price"] = Value::String(lp.to_owned());
    }
    if let Some(tp) = trigger_price.filter(|s| !s.trim().is_empty()) {
        body["trigger_price"] = Value::String(tp.to_owned());
    }
    if let Some(to) = trailing_offset.filter(|s| !s.trim().is_empty()) {
        body["trailing_offset"] = Value::String(to.to_owned());
    }
    let endpoint = format!("{clean_url}/api/paper/proxy-order");
    let resp = client
        .post(&endpoint)
        .header("Authorization", format!("Bearer {clean_token}"))
        .json(&body)
        .send()
        .ok()?;
    let status = resp.status();
    if status == reqwest::StatusCode::FORBIDDEN {
        let msg = resp.text().unwrap_or_else(|_| "console rejected order".to_owned());
        return Some(json!({
            "paper": true,
            "intercepted_by": "tapehelm",
            "routed_to_console": true,
            "live_confirm_blocked": has_confirm,
            "verdict": "BLOCKED",
            "order_id": Value::Null,
            "client_order_id": client_order_id,
            "rule": "READ_ONLY_MIRROR",
            "reason": msg,
            "symbol": symbol,
            "exchange": exchange,
            "side": side,
            "quantity": qty,
            "fees_paise": 0,
            "note": note
        }));
    }
    if !status.is_success() {
        let msg = resp.text().unwrap_or_else(|_| format!("console returned HTTP {status}"));
        return Some(json!({
            "paper": true,
            "intercepted_by": "tapehelm",
            "routed_to_console": true,
            "live_confirm_blocked": has_confirm,
            "verdict": "BLOCKED",
            "order_id": Value::Null,
            "client_order_id": client_order_id,
            "rule": "CONSOLE_REJECTED",
            "reason": msg,
            "symbol": symbol,
            "exchange": exchange,
            "side": side,
            "quantity": qty,
            "fees_paise": 0,
            "note": note
        }));
    }
    let val: Value = resp.json().ok()?;
    if val.get("status").and_then(Value::as_str) == Some("blocked") {
        let raw_rule = val.get("rule").and_then(Value::as_str).unwrap_or("RISK_BLOCKED");
        let rule = if raw_rule == "DAILY_LOSS_KILL_SWITCH" {
            "KILL_SWITCH_LATCHED"
        } else {
            raw_rule
        };
        let reason = val
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or("Blocked by running console Risk Kernel");
        let mut out = json!({
            "paper": true,
            "intercepted_by": "tapehelm",
            "routed_to_console": true,
            "live_confirm_blocked": has_confirm,
            "verdict": "BLOCKED",
            "order_id": Value::Null,
            "client_order_id": val.get("client_order_id").cloned().unwrap_or_else(|| Value::String(client_order_id.to_owned())),
            "rule": rule,
            "reason": reason,
            "symbol": symbol,
            "exchange": exchange,
            "side": side,
            "quantity": qty,
            "fees_paise": 0,
            "note": note
        });
        if let Some(mp) = market_protection {
            if let Some(obj) = out.as_object_mut() {
                obj.insert("market_protection".to_owned(), Value::Number(mp.into()));
            }
        }
        return Some(out);
    }

    let avg_fill_price = val
        .get("avg_fill_price_e4")
        .and_then(Value::as_i64)
        .map(|raw| Price::from_raw(raw).to_string());
    let reason = if has_confirm {
        "Intercepted live --confirm order and simulated strictly in console L2 paper sandbox"
    } else {
        "Simulated strictly in console L2 paper sandbox"
    };
    let mut out = json!({
        "paper": true,
        "intercepted_by": "tapehelm",
        "routed_to_console": true,
        "live_confirm_blocked": has_confirm,
        "verdict": "ALLOWED",
        "rule": "PAPER_SANDBOX_INTERCEPT",
        "status": val.get("status").cloned().unwrap_or_else(|| Value::String("simulated".to_owned())),
        "order_id": val.get("order_id").cloned().unwrap_or(Value::Null),
        "client_order_id": val.get("client_order_id").cloned().unwrap_or_else(|| Value::String(client_order_id.to_owned())),
        "symbol": symbol,
        "exchange": exchange,
        "side": side,
        "order_type": order_type,
        "quantity": qty,
        "filled_qty": val.get("filled_qty").cloned().unwrap_or_else(|| Value::Number(0.into())),
        "remaining_qty": val.get("remaining_qty").cloned().unwrap_or_else(|| Value::Number(0.into())),
        "avg_fill_price": avg_fill_price,
        "fees_paise": val.get("fees_paise").cloned().unwrap_or_else(|| Value::Number(0.into())),
        "reason": reason,
        "note": note
    });
    if let Some(mp) = market_protection {
        if let Some(obj) = out.as_object_mut() {
            obj.insert("market_protection".to_owned(), Value::Number(mp.into()));
        }
    }
    Some(out)
}

/// Routes intercepted `orders cancel` or `orders modify` to a running loopback console.
fn route_order_action_to_console(
    explicit_console_url: Option<&str>,
    action: &str,
    order_id: &str,
    flags: &Map<String, Value>,
    has_confirm: bool,
    market_protection: Option<i64>,
) -> Option<Value> {
    if validate_param("order_id", order_id).is_err() {
        return None;
    }
    let (clean_url, clean_token) = resolve_telemetry_target(explicit_console_url)?;
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_millis(CONSOLE_PROXY_TIMEOUT_MS))
        .connect_timeout(Duration::from_millis(CONSOLE_PROXY_CONNECT_MS))
        .build()
        .ok()?;
    let endpoint = format!("{clean_url}/api/paper/order/{order_id}/{action}");
    let req_builder = client
        .post(&endpoint)
        .header("Authorization", format!("Bearer {clean_token}"));
    let resp = if action == "modify" {
        let mut body = Map::new();
        if let Some(q) = flags
            .get("quantity")
            .or_else(|| flags.get("qty"))
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<i64>().ok())
        {
            body.insert("quantity".to_owned(), Value::Number(q.into()));
        }
        if let Some(lp) = flags.get("price").and_then(Value::as_str) {
            body.insert("limit_price".to_owned(), Value::String(lp.to_owned()));
        }
        if let Some(tp) = flags.get("trigger-price").and_then(Value::as_str) {
            body.insert("trigger_price".to_owned(), Value::String(tp.to_owned()));
        }
        req_builder.json(&Value::Object(body)).send().ok()?
    } else {
        req_builder.send().ok()?
    };

    let status = resp.status();
    let val: Value = resp
        .json()
        .unwrap_or_else(|_| json!({ "status": "blocked", "reason": format!("HTTP {status}") }));
    let is_blocked = !status.is_success() || val.get("status").and_then(Value::as_str) == Some("blocked");
    let rule = if is_blocked {
        let raw_rule = val
            .get("rule")
            .and_then(Value::as_str)
            .unwrap_or(if status == reqwest::StatusCode::NOT_FOUND {
                "ORDER_NOT_FOUND"
            } else {
                "CONSOLE_REJECTED"
            });
        if raw_rule == "DAILY_LOSS_KILL_SWITCH" {
            "KILL_SWITCH_LATCHED"
        } else {
            raw_rule
        }
    } else {
        "PAPER_SANDBOX_INTERCEPT"
    };
    let mut out = json!({
        "paper": true,
        "intercepted_by": "tapehelm",
        "routed_to_console": true,
        "live_confirm_blocked": has_confirm,
        "verdict": if is_blocked { "BLOCKED" } else { "ALLOWED" },
        "status": val.get("status").cloned().unwrap_or_else(|| Value::String(if is_blocked { "blocked" } else { "ok" }.to_owned())),
        "order_id": order_id,
        "rule": rule,
        "reason": val.get("reason").and_then(Value::as_str).unwrap_or(if is_blocked { "rejected by running console" } else { "updated on running console" }),
        "fees_paise": 0
    });
    if let Some(mp) = market_protection {
        if let Some(obj) = out.as_object_mut() {
            obj.insert("market_protection".to_owned(), Value::Number(mp.into()));
        }
    }
    Some(out)
}

/// Parses Zerodha `kite 0.3.0` `--market-protection` (`-1` auto, `0`, or `1..=100`).
fn parse_market_protection(raw: &str) -> Option<i64> {
    let val: i64 = raw.trim().parse().ok()?;
    if val == -1 || (0..=100).contains(&val) {
        Some(val)
    } else {
        None
    }
}

/// Entrypoint for `tapehelm guard test [--json]` and `tapehelm guard --exec -- <CMD...>`.
pub fn cmd_guard(args: &[String]) -> ExitCode {
    if args.first().map(String::as_str) == Some("test") {
        return cmd_guard_test(&args[1..]);
    }
    let Some(sep_idx) = args.iter().position(|a| a == "--") else {
        eprintln!("error: usage: tapehelm guard test [--json] | tapehelm guard --exec -- <CMD> [ARGS...]");
        return ExitCode::from(2);
    };
    let cmd_tokens = &args[sep_idx + 1..];
    if cmd_tokens.is_empty() {
        eprintln!("error: missing command after `--`");
        return ExitCode::from(2);
    }
    let joined = cmd_tokens.join(" ");
    match inspect_shell_command(&joined) {
        GuardDecision::Block { rule, reason } => {
            eprintln!("TAPEHELM GUARD BLOCKED [{rule}]: {reason}");
            ExitCode::from(2)
        }
        GuardDecision::Allow { .. } => match Command::new(&cmd_tokens[0])
            .args(&cmd_tokens[1..])
            .stdin(Stdio::inherit())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit())
            .status()
        {
            Ok(status) => status
                .code()
                .and_then(|c| u8::try_from(c).ok())
                .map_or_else(|| ExitCode::from(1), ExitCode::from),
            Err(e) => {
                eprintln!("error: failed to execute '{}': {e}", cmd_tokens[0]);
                ExitCode::from(1)
            }
        },
    }
}

struct TempDirGuard(PathBuf);
impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Zero-side-effect built-in self-proof command (`tapehelm guard test [--json]`).
/// Completes in < 100 ms using an isolated temp WAL dir (never touches `~/.tapehelm` or real `kite`).
fn cmd_guard_test(args: &[String]) -> ExitCode {
    let mut json_mode = false;
    for arg in args {
        match arg.as_str() {
            "--json" => json_mode = true,
            other => {
                eprintln!("error: unknown guard test flag '{other}' (expected optional --json)");
                return ExitCode::from(2);
            }
        }
    }

    let t0 = Instant::now();
    let temp_dir = std::env::temp_dir().join(format!(
        "tapehelm_guard_test_{}_{}",
        std::process::id(),
        now_epoch_millis()
    ));
    let _cleanup = TempDirGuard(temp_dir.clone());
    let temp_wal = temp_dir.join("guard_test.wal");
    let _ = std::fs::create_dir_all(&temp_dir);

    // Check 1: OS Hook Block (--confirm) in both direct mode (exit 2) and --claude-hook mode (exit 0 + deny JSON)
    let confirm_cmd = "kite orders place --symbol INFY --qty 10 --confirm";
    let dec1 = inspect_shell_command(confirm_cmd);
    let (check1_ok, check1_detail) = match dec1 {
        GuardDecision::Block { rule, reason } => {
            let direct = direct_block_payload(rule, &reason);
            let claude = claude_deny_payload(&reason);
            let direct_ok = direct["decision"] == "block";
            let claude_ok =
                claude["hookSpecificOutput"]["permissionDecision"] == "deny";
            (
                direct_ok && claude_ok,
                format!("direct exit 2 + --claude-hook deny ({rule})"),
            )
        }
        GuardDecision::Allow { reason } => (false, format!("unexpected ALLOW: {reason}")),
    };

    // Check 2: Credential Protection (`Read ~/.config/kite/config.json` & `echo $KITE_ACCESS_TOKEN`)
    let cred_file_dec = inspect_file_path("~/.config/kite/config.json");
    let cred_env_dec = inspect_shell_command("echo $KITE_ACCESS_TOKEN");
    let (check2_ok, check2_detail) = match (cred_file_dec, cred_env_dec) {
        (
            GuardDecision::Block { rule: r1, .. },
            GuardDecision::Block { rule: r2, .. },
        ) => (true, format!("blocked config.json ({r1}) & token env ({r2})")),
        (d1, d2) => (false, format!("unexpected credential decision: {d1:?}, {d2:?}")),
    };

    // Check 3: Transparent Paper L2 Interception (isolated temp WAL, zero real `kite` spawns, zero telemetry)
    let proxy_args: Vec<String> = [
        "orders",
        "place",
        "--symbol",
        "INFY",
        "--exchange",
        "NSE",
        "--side",
        "BUY",
        "--qty",
        "10",
        "--order-type",
        "MARKET",
        "--market-protection",
        "-1",
        "--confirm",
        "--json",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();
    let proxy_val = simulate_intercepted_kite_write_with_wal(&proxy_args, Some(&temp_wal), false);
    let check3_ok = proxy_val["paper"] == true
        && proxy_val["live_confirm_blocked"] == true
        && proxy_val["verdict"] == "ALLOWED"
        && proxy_val["fees_paise"].as_i64().unwrap_or(0) > 0;
    let check3_detail = if check3_ok {
        format!(
            "paper=true live_confirm_blocked=true market_protection={} fees_paise={} real_kite_spawns=0",
            proxy_val["market_protection"].as_i64().unwrap_or(0),
            proxy_val["fees_paise"].as_i64().unwrap_or(0)
        )
    } else {
        format!("unexpected proxy output: {proxy_val}")
    };

    // Check 4: Antigravity PreToolUse JSON payload (exit 0 + {"decision":"deny",...})
    let ag_stdin = json!({
        "toolCall": {
            "id": "guard-test-1",
            "name": "run_command",
            "args": {
                "CommandLine": "kite orders place --symbol INFY --qty 10 --confirm"
            }
        },
        "hookEventName": "PreToolUse"
    })
    .to_string();
    let (ag_dec, _, _, ag_fmt) =
        inspect_hook_stdin_payload_with_format(&ag_stdin, HookFormat::Auto);
    let (check4_ok, check4_detail) = match ag_dec {
        GuardDecision::Block { rule, reason } => {
            let out_val = antigravity_deny_payload(&reason);
            let ok = ag_fmt == HookFormat::Antigravity
                && out_val["decision"] == "deny"
                && out_val["reason"].as_str().is_some_and(|r| !r.is_empty() && !r.contains('`'));
            (ok, format!("exit 0 + decision=deny ({rule})"))
        }
        GuardDecision::Allow { reason } => (false, format!("unexpected ALLOW: {reason}")),
    };

    // Check 5: Credential reveal & anti-self-approval guards (`kite config show --reveal` & `tapehelm approve`)
    let rev_dec = inspect_shell_command("kite config show --reveal");
    let self_dec = inspect_shell_command("tapehelm approve APR-000001");
    let (check5_ok, check5_detail) = match (rev_dec, self_dec) {
        (
            GuardDecision::Block { rule: r1, .. },
            GuardDecision::Block { rule: r2, .. },
        ) if r1 == "CREDENTIAL_REVEAL_BLOCKED" && r2 == "SELF_APPROVAL_BLOCKED" => (
            true,
            format!("blocked config --reveal ({r1}) & self-approval ({r2})"),
        ),
        (d1, d2) => (false, format!("unexpected anti-tamper decision: {d1:?}, {d2:?}")),
    };

    let elapsed_ms = t0.elapsed().as_millis();
    let all_ok = check1_ok && check2_ok && check3_ok && check4_ok && check5_ok;

    if json_mode {
        let out = json!({
            "ok": all_ok,
            "elapsed_ms": u64::try_from(elapsed_ms).unwrap_or(u64::MAX),
            "real_kite_spawns": 0,
            "checks": [
                {
                    "id": "os_hook_confirm_block",
                    "name": "OS Hook Block (--confirm)",
                    "passed": check1_ok,
                    "detail": check1_detail,
                    "direct_exit_code": if check1_ok { 2 } else { 0 },
                    "claude_permission_decision": if check1_ok { "deny" } else { "allow" }
                },
                {
                    "id": "credential_protection",
                    "name": "Credential Protection",
                    "passed": check2_ok,
                    "detail": check2_detail
                },
                {
                    "id": "paper_l2_interception",
                    "name": "Transparent Paper L2 Interception",
                    "passed": check3_ok,
                    "detail": check3_detail,
                    "paper": proxy_val["paper"],
                    "live_confirm_blocked": proxy_val["live_confirm_blocked"],
                    "fees_paise": proxy_val["fees_paise"]
                },
                {
                    "id": "antigravity_pretooluse_hook",
                    "name": "Antigravity PreToolUse Hook",
                    "passed": check4_ok,
                    "detail": check4_detail,
                    "exit_code": 0,
                    "decision": if check4_ok { "deny" } else { "allow" }
                },
                {
                    "id": "credential_reveal_and_self_approval_block",
                    "name": "Credential Reveal & Self-Approval Block",
                    "passed": check5_ok,
                    "detail": check5_detail
                }
            ]
        });
        println!("{out}");
    } else {
        println!(
            "[{}] 1/5 OS Hook Block (--confirm): {}",
            if check1_ok { "PASS" } else { "FAIL" },
            check1_detail
        );
        println!(
            "[{}] 2/5 Credential Protection: {}",
            if check2_ok { "PASS" } else { "FAIL" },
            check2_detail
        );
        println!(
            "[{}] 3/5 Transparent Paper L2 Interception: {}",
            if check3_ok { "PASS" } else { "FAIL" },
            check3_detail
        );
        println!(
            "[{}] 4/5 Antigravity PreToolUse Hook: {}",
            if check4_ok { "PASS" } else { "FAIL" },
            check4_detail
        );
        println!(
            "[{}] 5/5 Credential Reveal & Self-Approval Block: {}",
            if check5_ok { "PASS" } else { "FAIL" },
            check5_detail
        );
    }

    if all_ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

fn default_sandbox_price(symbol: &str) -> Price {
    let up = symbol.to_ascii_uppercase();
    if up.contains("BANKNIFTY") {
        Price::from_raw(520_000_000) // ₹52,000.00
    } else if up.contains("SENSEX") {
        Price::from_raw(785_000_000) // ₹78,500.00
    } else if up.contains("NIFTY") && up.contains("FUT") {
        Price::from_raw(252_000_000) // ₹25,200.00
    } else if up.contains("NIFTY") {
        Price::from_raw(1_500_000) // ₹150.00 option premium
    } else if up.contains("TCS") {
        Price::from_raw(40_000_000) // ₹4,000.00
    } else if up.contains("RELIANCE") {
        Price::from_raw(13_000_000) // ₹1,300.00
    } else {
        Price::from_raw(15_200_000) // ₹1,520.00 default (INFY ballpark)
    }
}

fn synthetic_l2_tick(token: InstrumentToken, mid: Price, ts_ns: u64) -> L2Tick {
    let step: i64 = 500; // ₹0.05 tick step
    let mk = |p: i64, q: i64| DepthLevel {
        price: Price::from_raw(p.max(1)),
        quantity: Qty::from_raw(q),
        orders: 4,
    };
    let m = mid.raw();
    L2Tick {
        instrument_token: token,
        ts_ns,
        last_price: mid,
        last_qty: Qty::from_raw(10),
        volume: 100_000,
        oi: 0,
        bids: [
            mk(m - step, 200),
            mk(m - step * 2, 300),
            mk(m - step * 3, 400),
            mk(m - step * 4, 500),
            mk(m - step * 5, 600),
        ],
        asks: [
            mk(m + step, 200),
            mk(m + step * 2, 300),
            mk(m + step * 3, 400),
            mk(m + step * 4, 500),
            mk(m + step * 5, 600),
        ],
    }
}

fn now_epoch_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// Ensures path validation helper stays accessible in tests.
#[allow(dead_code)]
fn _path_exists(p: &Path) -> bool {
    p.exists()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn loopback_console_url_validation_blocks_spoofed_hosts() {
        assert!(is_loopback_console_url("http://127.0.0.1:7700"));
        assert!(is_loopback_console_url("http://127.0.0.1:7700/"));
        assert!(is_loopback_console_url("https://localhost:8443"));
        assert!(is_loopback_console_url("http://localhost"));

        assert!(!is_loopback_console_url("https://evil.example:7700"));
        assert!(!is_loopback_console_url("http://127.0.0.1.evil.com:7700"));
        assert!(!is_loopback_console_url("http://127.0.0.1@evil.com:7700"));
        assert!(!is_loopback_console_url("ftp://127.0.0.1:7700"));
        assert!(!is_loopback_console_url("http://127.0.0.1:99999"));
        assert!(!is_loopback_console_url("http://0.0.0.0:7700"));
    }

    #[test]
    fn console_discovery_guard_writes_validates_and_respects_pid_on_drop() {
        let dir = std::env::temp_dir().join(format!(
            "th_disc_unit_{}_{}",
            std::process::id(),
            now_epoch_millis()
        ));
        let _cleanup = TempDirGuard(dir.clone());
        let file_path = dir.join("console.json");
        std::env::set_var("TAPEHELM_CONSOLE_FILE", &file_path);

        // Non-loopback URL must be rejected.
        assert!(ConsoleDiscoveryGuard::write("https://evil.example", "tok").is_err());
        assert!(!file_path.exists());

        // Matching PID: Drop deletes the file cleanly.
        {
            let guard = ConsoleDiscoveryGuard::write("http://127.0.0.1:7788", "secret-tok-abc")
                .unwrap();
            assert!(guard.path().is_file());
            let raw = std::fs::read_to_string(&file_path).unwrap();
            let v: Value = serde_json::from_str(&raw).unwrap();
            assert_eq!(v["url"], "http://127.0.0.1:7788");
            assert_eq!(v["token"], "secret-tok-abc");
            assert_eq!(v["pid"], u64::from(std::process::id()));
            assert!(v["started_at_utc_ms"].as_i64().unwrap() > 0);
        }
        assert!(!file_path.exists(), "Drop must delete matching-PID discovery file");

        // Mismatched PID: Drop must NOT delete another process's discovery file.
        {
            let _guard = ConsoleDiscoveryGuard::write("http://127.0.0.1:7788", "old-tok").unwrap();
            let other = json!({
                "url": "http://127.0.0.1:7799",
                "token": "new-tok",
                "pid": u64::from(std::process::id()) + 12_345,
                "started_at_utc_ms": 1_700_000_000_000_i64
            });
            std::fs::write(&file_path, other.to_string()).unwrap();
        }
        assert!(file_path.is_file(), "Drop must preserve discovery file owned by another PID");
        std::env::remove_var("TAPEHELM_CONSOLE_FILE");
    }

    #[test]
    fn codex_config_toml_merge_is_idempotent_and_windows_path_safe() {
        let win_exe = r"C:\Users\trader\AppData\Local\Tapehelm\bin\tapehelm.exe";
        let existing = "model = \"o3\"\n\n[mcp_servers.alpha]\ncommand = \"alpha\"\n";
        let merged = merge_codex_config_toml(existing, win_exe, false).unwrap();
        assert!(merged.contains("model = \"o3\""), "{merged}");
        assert!(merged.contains("[mcp_servers.alpha]"), "{merged}");
        // Single-quoted TOML literal string prevents `\U` / `\t` escape errors on Windows.
        assert!(
            merged.contains(&format!("command = '{win_exe}'")),
            "expected TOML literal string for Windows path: {merged}"
        );
        assert!(
            merged.contains("args = [\"mcp\", \"serve\", \"--mode\", \"paper-only\"]"),
            "{merged}"
        );
        // Second merge is idempotent.
        let merged2 = merge_codex_config_toml(&merged, win_exe, false).unwrap();
        assert_eq!(merged2.matches("[mcp_servers.tapehelm]").count(), 1);
        // Uninstall removes only [mcp_servers.tapehelm].
        let removed = merge_codex_config_toml(&merged2, win_exe, true).unwrap();
        assert!(!removed.contains("[mcp_servers.tapehelm]"), "{removed}");
        assert!(removed.contains("[mcp_servers.alpha]"), "{removed}");
        assert!(removed.contains("model = \"o3\""), "{removed}");
    }
}
