//! Pure, zero-IO, zero-shell AI-agent & `kite-cli` command/path firewall analyzer.
//!
//! Designed for sub-millisecond `PreToolUse` hook execution (Claude Code, Cursor, Codex),
//! `tapehelm kite` sandbox proxying, and MCP file-path validation.

/// Outcome returned by [`inspect_shell_command`] and [`inspect_file_path`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuardDecision {
    /// Action is safe to proceed.
    Allow {
        /// Short classification reason.
        reason: String,
    },
    /// Action violates a fail-closed safety invariant and must be blocked (exit code `2`).
    Block {
        /// Stable policy rule identifier.
        rule: &'static str,
        /// Actionable explanation for the agent or operator.
        reason: String,
    },
}

impl GuardDecision {
    /// Returns `true` when the decision is [`GuardDecision::Block`].
    #[must_use]
    pub const fn is_blocked(&self) -> bool {
        matches!(self, Self::Block { .. })
    }
}

/// Normalizes a filesystem path for case-insensitive cross-platform policy matching.
fn normalize_path_lower(raw: &str) -> String {
    let replaced = raw.trim().replace('\\', "/").to_ascii_lowercase();
    let mut out = String::with_capacity(replaced.len());
    let mut prev_slash = false;
    for ch in replaced.chars() {
        if ch == '/' {
            if !prev_slash {
                out.push('/');
            }
            prev_slash = true;
        } else {
            out.push(ch);
            prev_slash = false;
        }
    }
    out
}

/// Returns `true` when `path` targets Zerodha `kite-cli` credential storage (`config.json`).
#[must_use]
pub fn is_sensitive_credential_path(path: &str) -> bool {
    let norm = normalize_path_lower(path);
    norm.contains("kite/config.json")
        || norm.contains(".kite/config.json")
        || norm.contains("kite-cli/config.json")
        || norm.ends_with("/kite/session.json")
        || norm.ends_with("/.kite/session.json")
}

/// Returns `true` when `path` targets Tapehelm's guard/shield/console state files inside `.tapehelm/`.
#[must_use]
pub fn is_sensitive_guard_config_path(path: &str) -> bool {
    let norm = normalize_path_lower(path);
    norm.contains(".tapehelm/guard_mode.json")
        || norm.contains(".tapehelm/shield.json")
        || norm.contains(".tapehelm/console.json")
        || norm.ends_with("/.tapehelm/guard_mode.json")
        || norm.ends_with("/.tapehelm/shield.json")
        || norm.ends_with("/.tapehelm/console.json")
}

/// Inspects a file-read / view / edit path against Zerodha credential exfiltration
/// and Tapehelm guard-config tampering rules.
#[must_use]
pub fn inspect_file_path(path: &str) -> GuardDecision {
    if is_sensitive_guard_config_path(path) {
        return GuardDecision::Block {
            rule: "GUARD_CONFIG_TAMPER_BLOCKED",
            reason: "Direct AI access to ~/.tapehelm/guard_mode.json or shield.json is blocked. Only a human operator may change guard mode in an interactive terminal.".to_owned(),
        };
    }
    if is_sensitive_credential_path(path) {
        return GuardDecision::Block {
            rule: "CREDENTIAL_FILE_BLOCKED",
            reason: "Reading Zerodha kite config.json or session credentials is blocked. Use tapehelm doctor or tapehelm mcp instead.".to_owned(),
        };
    }
    GuardDecision::Allow {
        reason: "path cleared".to_owned(),
    }
}

/// Returns `true` when a normalized lowercase command line references secret Kite env vars.
fn contains_env_ident(haystack_lower: &str, ident_lower: &str) -> bool {
    let bytes = haystack_lower.as_bytes();
    let needle = ident_lower.as_bytes();
    if needle.is_empty() || bytes.len() < needle.len() {
        return false;
    }
    let mut start = 0;
    while let Some(rel) = haystack_lower[start..].find(ident_lower) {
        let idx = start + rel;
        let end = idx + needle.len();
        let left_ok = idx == 0 || !(bytes[idx - 1].is_ascii_alphanumeric() || bytes[idx - 1] == b'_');
        let right_ok = end == bytes.len() || !(bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_');
        if left_ok && right_ok {
            return true;
        }
        start = idx + 1;
    }
    false
}

fn mentions_secret_env_var(cmd_lower: &str) -> bool {
    cmd_lower.contains("kite_access_token")
        || cmd_lower.contains("kite_api_secret")
        || contains_env_ident(cmd_lower, "kite_config")
}

/// Tokenizes a shell command line into simple arguments respecting single/double quotes.
fn split_shell_tokens(input: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut chars = input.chars().peekable();

    while let Some(ch) = chars.next() {
        if in_single {
            if ch == '\'' {
                in_single = false;
            } else {
                cur.push(ch);
            }
            continue;
        }
        if in_double {
            if ch == '"' {
                in_double = false;
            } else if ch == '\\' {
                if let Some(&next) = chars.peek() {
                    if next == '"' || next == '\\' {
                        cur.push(next);
                        let _ = chars.next();
                        continue;
                    }
                }
                cur.push(ch);
            } else {
                cur.push(ch);
            }
            continue;
        }
        match ch {
            '\'' => in_single = true,
            '"' => in_double = true,
            c if c.is_whitespace() => {
                if !cur.is_empty() {
                    tokens.push(std::mem::take(&mut cur));
                }
            }
            _ => cur.push(ch),
        }
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    tokens
}

/// Splits a compound command string on unquoted `;`, `&&`, `||`, `|`, `&`, `\n`, `\r`.
fn split_shell_segments(input: &str) -> Vec<String> {
    let mut segs = Vec::new();
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut chars = input.chars().peekable();

    while let Some(ch) = chars.next() {
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            cur.push(ch);
            continue;
        }
        if in_double {
            if ch == '"' {
                in_double = false;
            } else if ch == '\\' {
                cur.push(ch);
                if let Some(next) = chars.next() {
                    cur.push(next);
                }
                continue;
            }
            cur.push(ch);
            continue;
        }
        match ch {
            '\'' => {
                in_single = true;
                cur.push(ch);
            }
            '"' => {
                in_double = true;
                cur.push(ch);
            }
            ';' | '\n' | '\r' | '|' | '&' => {
                let is_double_op = (ch == '|' || ch == '&') && chars.peek() == Some(&ch);
                if is_double_op {
                    let _ = chars.next();
                }
                // Preserve PowerShell call operator `& "path\to\kite.exe"` when `cur` is empty.
                if ch == '&' && !is_double_op && cur.trim().is_empty() {
                    continue;
                }
                let trimmed = cur.trim();
                if !trimmed.is_empty() {
                    segs.push(trimmed.to_owned());
                }
                cur.clear();
            }
            _ => cur.push(ch),
        }
    }
    let trimmed = cur.trim();
    if !trimmed.is_empty() {
        segs.push(trimmed.to_owned());
    }
    segs
}

/// Extracts the lowercased executable basename from a path/token (stripping `.exe`).
fn executable_basename(token: &str) -> String {
    let trimmed = token.trim().trim_matches('"').trim_matches('\'');
    let base = trimmed
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(trimmed)
        .to_ascii_lowercase();
    base.strip_suffix(".exe").unwrap_or(&base).to_owned()
}

/// Checks if a token list is a shell wrapper (`cmd /c`, `powershell -Command`, `bash -c`, etc.)
/// and returns the inner command string to inspect recursively.
fn unwrap_shell_wrapper(tokens: &[String]) -> Option<String> {
    if tokens.is_empty() {
        return None;
    }
    let exe = executable_basename(&tokens[0]);
    match exe.as_str() {
        "cmd" => {
            for (i, t) in tokens.iter().enumerate().skip(1) {
                let low = t.to_ascii_lowercase();
                if low == "/c" || low == "/k" {
                    let rest = tokens.get(i + 1..)?;
                    if !rest.is_empty() {
                        return Some(rest.join(" "));
                    }
                }
            }
            None
        }
        "powershell" | "pwsh" => {
            for (i, t) in tokens.iter().enumerate().skip(1) {
                let low = t.to_ascii_lowercase();
                if matches!(low.as_str(), "-c" | "-command" | "/c") {
                    let rest = tokens.get(i + 1..)?;
                    if !rest.is_empty() {
                        return Some(rest.join(" "));
                    }
                }
            }
            None
        }
        "sh" | "bash" | "zsh" | "dash" => {
            for (i, t) in tokens.iter().enumerate().skip(1) {
                if t == "-c" || t == "-lc" || t == "-ec" {
                    let rest = tokens.get(i + 1..)?;
                    if !rest.is_empty() {
                        return Some(rest.join(" "));
                    }
                }
            }
            None
        }
        _ => None,
    }
}

/// Extracts non-flag positional subcommand tokens for a `kite` CLI invocation.
fn extract_kite_positionals(args: &[String]) -> (Vec<String>, bool) {
    let mut positionals = Vec::new();
    let mut has_confirm = false;
    let mut i = 0;
    while i < args.len() {
        let tok = args[i].as_str();
        let low = tok.to_ascii_lowercase();
        if low == "--confirm"
            || low == "--confirm=true"
            || low == "--confirm=1"
            || (low.starts_with("--confirm=")
                && low != "--confirm=false"
                && low != "--confirm=0")
        {
            has_confirm = true;
            i += 1;
            continue;
        }
        if matches!(
            low.as_str(),
            "--config"
                | "--exchange"
                | "--tradingsymbol"
                | "--symbol"
                | "--transaction-type"
                | "--side"
                | "--order-type"
                | "--quantity"
                | "--qty"
                | "--product"
                | "--price"
                | "--trigger-price"
                | "--disclosed-quantity"
                | "--validity"
                | "--variety"
                | "--tag"
                | "--note"
                | "--expiry"
                | "--strikes"
                | "--instrument-token"
                | "--interval"
                | "--from"
                | "--to"
                | "--mode"
                | "--limit"
                | "--timeout-seconds"
                | "--order-id"
                | "--market-protection"
                | "--data"
                | "--out"
        ) {
            i += 2;
            continue;
        }
        if tok.starts_with('-') {
            i += 1;
            continue;
        }
        positionals.push(low);
        i += 1;
    }
    (positionals, has_confirm)
}

/// Returns `true` when `args` invokes `kite config` with a token-revealing flag
/// (`--reveal`, `--reveal=true`, `--reveal=1`, `--show-token`, etc.).
#[must_use]
pub fn is_kite_credential_reveal_args(args: &[String]) -> bool {
    let (pos, _) = extract_kite_positionals(args);
    let is_config = pos.first().map(String::as_str) == Some("config");
    if !is_config {
        return false;
    }
    args.iter().any(|a| {
        let low = a.to_ascii_lowercase();
        low == "--reveal"
            || low == "--reveal=true"
            || low == "--reveal=1"
            || low == "--show-token"
            || low == "--show-token=true"
            || low == "--show-token=1"
            || (low.starts_with("--reveal=") && low != "--reveal=false" && low != "--reveal=0")
            || (low.starts_with("--show-token=")
                && low != "--show-token=false"
                && low != "--show-token=0")
    })
}

/// Returns `true` when `--dry-run` (or `--dry-run=true`) is present in `args`.
#[must_use]
pub fn has_dry_run_flag(args: &[String]) -> bool {
    args.iter().any(|a| {
        let low = a.to_ascii_lowercase();
        low == "--dry-run" || low == "--dry-run=true" || low == "--dry-run=1"
    })
}

/// Returns `true` when the `kite` positional subcommand list is a mutating/destructive action.
#[must_use]
pub fn is_mutating_kite_positionals(positionals: &[String]) -> bool {
    let first = positionals.first().map(String::as_str);
    let second = positionals.get(1).map(String::as_str);
    matches!(
        (first, second),
        (Some("orders"), Some("place" | "modify" | "cancel" | "slice"))
            | (Some("gtt"), Some("create" | "place" | "modify" | "delete"))
            | (Some("mf"), Some("orders" | "sips"))
            | (Some("auth"), Some("logout"))
            | (
                Some("alerts"),
                Some("create" | "modify" | "enable" | "disable" | "delete")
            )
            | (
                Some("baskets"),
                Some("create" | "place" | "modify" | "delete" | "execute")
            )
            | (
                Some("watchlist"),
                Some("create" | "rename" | "delete" | "add" | "remove")
            )
            | (Some("portfolio"), Some("convert" | "authorise" | "authorize"))
            | (Some("request"), Some("post" | "put" | "delete"))
    )
}

/// Returns `true` when a `tapehelm kite <ARGS...>` argument list MUST be intercepted by the
/// paper sandbox (mutating subcommand OR `--confirm` present anywhere, unless `--dry-run`
/// takes precedence on non-logout write commands matching `kite-cli` semantics).
#[must_use]
pub fn should_intercept_kite_args(args: &[String]) -> bool {
    let (pos, has_confirm) = extract_kite_positionals(args);
    let is_auth_logout = matches!(
        (
            pos.first().map(String::as_str),
            pos.get(1).map(String::as_str),
        ),
        (Some("auth"), Some("logout"))
    );
    if is_auth_logout {
        return true;
    }
    if has_dry_run_flag(args) {
        return false;
    }
    has_confirm || is_mutating_kite_positionals(&pos)
}

/// Validates whether a `tapehelm kite <ARGS...>` invocation belongs strictly to the
/// read-only (or `--dry-run` / interactive `auth login`) pass-through allowlist.
pub fn validate_readonly_kite_passthrough(args: &[String]) -> Result<(), String> {
    if args.is_empty() {
        return Err("missing kite subcommand".to_owned());
    }
    let dry_run = has_dry_run_flag(args);
    if !dry_run {
        for a in args {
            let low = a.to_ascii_lowercase();
            if low == "--confirm" || low.starts_with("--confirm=") || low.contains("--confirm") {
                return Err("--confirm is forbidden on real kite pass-through".to_owned());
            }
        }
    }
    let first_raw = args[0].to_ascii_lowercase();
    if args.iter().any(|a| a == "--version" || a == "-V" || a == "--help" || a == "-h")
        && (args.len() <= 2 || matches!(first_raw.as_str(), "help" | "--help" | "-h"))
    {
        return Ok(());
    }
    let (pos, _) = extract_kite_positionals(args);
    let first = pos.first().map(String::as_str);
    let second = pos.get(1).map(String::as_str);
    if matches!((first, second), (Some("auth"), Some("logout"))) {
        return Err("kite auth logout cannot pass through to live binary".to_owned());
    }
    if dry_run && is_mutating_kite_positionals(&pos) {
        // Matches `kite-cli` documented precedence: `--dry-run` overrides `--confirm`.
        return Ok(());
    }
    if is_mutating_kite_positionals(&pos) {
        return Err("mutating kite command cannot pass through to live binary".to_owned());
    }
    let allowed = matches!(
        (first, second),
        (Some("doctor" | "version" | "help" | "historical"), _)
            | (Some("config"), Some("show"))
            | (Some("auth"), Some("login"))
            | (
                Some("market"),
                Some("quote" | "ltp" | "ohlc" | "resolve" | "instruments" | "cache")
            )
            | (Some("options"), Some("chain"))
            | (Some("portfolio"), Some("holdings" | "positions" | "summary"))
            | (Some("user"), Some("margins" | "profile"))
            | (Some("orders"), Some("list" | "trades" | "history"))
            | (Some("upgrade"), None)
            | (Some("stream"), Some("ticks"))
    );
    if !allowed {
        return Err(format!(
            "unrecognized or non-allowlisted kite command '{}' (fail-closed)",
            pos.join(" ")
        ));
    }
    Ok(())
}

fn inspect_command_recursive(command: &str, depth: u8) -> GuardDecision {
    if depth > 6 {
        return GuardDecision::Block {
            rule: "SHELL_NESTING_LIMIT",
            reason: "Excessively nested shell command rejected (fail-closed).".to_owned(),
        };
    }

    let low_full = command.to_ascii_lowercase();
    if low_full.contains("/api/approvals") {
        return GuardDecision::Block {
            rule: "SELF_APPROVAL_BLOCKED",
            reason: "Direct shell/script access to Tapehelm /api/approvals is blocked. Only a human operator may view or decide pending approvals.".to_owned(),
        };
    }
    if mentions_secret_env_var(&low_full) {
        return GuardDecision::Block {
            rule: "CREDENTIAL_ENV_BLOCKED",
            reason: "Direct shell access to KITE_ACCESS_TOKEN or KITE_API_SECRET is blocked. Use tapehelm doctor or tapehelm mcp instead.".to_owned(),
        };
    }

    let norm_full = normalize_path_lower(command);
    if is_sensitive_guard_config_path(&norm_full) {
        return GuardDecision::Block {
            rule: "GUARD_CONFIG_TAMPER_BLOCKED",
            reason: "Direct shell access to ~/.tapehelm/guard_mode.json or shield.json is blocked. Only a human operator may change guard mode in an interactive terminal.".to_owned(),
        };
    }
    if norm_full.contains("kite/config.json")
        || norm_full.contains(".kite/config.json")
        || norm_full.contains("kite-cli/config.json")
        || norm_full.ends_with("kite/session.json")
    {
        return GuardDecision::Block {
            rule: "CREDENTIAL_FILE_BLOCKED",
            reason: "Direct shell access to Zerodha kite/config.json is blocked. Use tapehelm doctor or tapehelm mcp instead.".to_owned(),
        };
    }

    // Inspect inline command substitutions `$(...)` and backticks `` `...` `` recursively.
    for sub in extract_command_substitutions(command) {
        let nested = inspect_command_recursive(&sub, depth + 1);
        if nested.is_blocked() {
            return nested;
        }
    }

    for seg in split_shell_segments(command) {
        let tokens = split_shell_tokens(&seg);
        if tokens.is_empty() {
            continue;
        }
        // Skip leading POSIX env assignments like `FOO=bar kite ...`
        let mut idx = 0;
        while idx < tokens.len()
            && tokens[idx].contains('=')
            && !tokens[idx].starts_with('-')
            && !tokens[idx].starts_with('"')
            && executable_basename(&tokens[idx]) != "kite"
        {
            idx += 1;
        }
        let slice = &tokens[idx..];
        if slice.is_empty() {
            continue;
        }

        if let Some(inner) = unwrap_shell_wrapper(slice) {
            let nested = inspect_command_recursive(&inner, depth + 1);
            if nested.is_blocked() {
                return nested;
            }
            continue;
        }

        let exe = executable_basename(&slice[0]);
        if exe == "tapehelm" {
            if let Some(decision) = inspect_tapehelm_anti_tamper(&slice[1..]) {
                return decision;
            }
            continue;
        }
        // Also detect unquoted Windows paths with spaces like `C:\Program Files\kite\kite.exe ...`
        let kite_pos = if exe == "kite" {
            Some(0)
        } else {
            slice.iter().enumerate().find_map(|(pos_idx, tok)| {
                if pos_idx > 0
                    && (tok.contains('\\') || tok.contains('/'))
                    && executable_basename(tok) == "kite"
                {
                    Some(pos_idx)
                } else {
                    None
                }
            })
        };
        if let Some(kidx) = kite_pos {
            let args = &slice[kidx + 1..];
            if has_custom_config_flag(args) {
                return GuardDecision::Block {
                    rule: "CREDENTIAL_CONFIG_FLAG_BLOCKED",
                    reason: "Blocked `kite --config <path>`: overriding the kite config path from an agent shell is forbidden to prevent credential extraction or session spoofing.".to_owned(),
                };
            }
            if is_kite_credential_reveal_args(args) {
                return GuardDecision::Block {
                    rule: "CREDENTIAL_REVEAL_BLOCKED",
                    reason: "Blocked `kite config ... --reveal`: revealing Zerodha access tokens or API secrets is forbidden. Use `kite config show` (redacted) or `tapehelm doctor` instead.".to_owned(),
                };
            }
            let (pos, has_confirm) = extract_kite_positionals(args);
            if has_confirm {
                return GuardDecision::Block {
                    rule: "LIVE_CONFIRM_BLOCKED",
                    reason: "Blocked direct 'kite ... --confirm'. Never run raw kite write commands. Instead: (1) use Tapehelm MCP 'paper_place_order' for paper practice, or (2) run 'tapehelm kite <exact kite-cli args> --confirm' (in paper mode this simulates in L2 paper; in approve mode this pauses 60s for out-of-band human sign-off on localhost:7700).".to_owned(),
                };
            }
            if matches!(
                (
                    pos.first().map(String::as_str),
                    pos.get(1).map(String::as_str),
                ),
                (Some("auth"), Some("logout"))
            ) {
                return GuardDecision::Block {
                    rule: "AUTH_LOGOUT_BLOCKED",
                    reason: "Blocked `kite auth logout`: signing out revokes the user's live Zerodha session immediately without --confirm. The user must sign out manually in their own terminal.".to_owned(),
                };
            }
            if matches!(
                (
                    pos.first().map(String::as_str),
                    pos.get(1).map(String::as_str),
                ),
                (Some("auth"), Some("login"))
            ) {
                return GuardDecision::Block {
                    rule: "AUTH_LOGIN_BLOCKED",
                    reason: "Blocked `kite auth login`: Zerodha authentication must be performed manually by the human operator in their own terminal.".to_owned(),
                };
            }
            if is_mutating_kite_positionals(&pos) {
                return GuardDecision::Block {
                    rule: "LIVE_MUTATION_BLOCKED",
                    reason: format!(
                        "Blocked mutating command kite {}. Use tapehelm kite {} (paper sandbox) or tapehelm mcp paper_place_order instead.",
                        pos.join(" "),
                        pos.join(" ")
                    ),
                };
            }
        }
    }

    GuardDecision::Allow {
        reason: "command cleared".to_owned(),
    }
}

/// Extracts inner command strings from `$(...)` and backtick `` `...` `` substitutions.
fn extract_command_substitutions(input: &str) -> Vec<String> {
    let mut subs = Vec::new();
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    let mut in_single = false;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '\'' {
            in_single = !in_single;
            i += 1;
            continue;
        }
        if !in_single {
            if ch == '$' && i + 1 < chars.len() && chars[i + 1] == '(' {
                let start = i + 2;
                let mut depth = 1_usize;
                let mut j = start;
                while j < chars.len() && depth > 0 {
                    if chars[j] == '(' {
                        depth += 1;
                    } else if chars[j] == ')' {
                        depth -= 1;
                    }
                    j += 1;
                }
                if depth == 0 && j > start {
                    let inner: String = chars[start..j - 1].iter().collect();
                    if !inner.trim().is_empty() {
                        subs.push(inner);
                    }
                    i = j;
                    continue;
                }
            }
            if ch == '`' {
                let start = i + 1;
                let mut j = start;
                while j < chars.len() && chars[j] != '`' {
                    j += 1;
                }
                if j < chars.len() && j > start {
                    let inner: String = chars[start..j].iter().collect();
                    if !inner.trim().is_empty() {
                        subs.push(inner);
                    }
                    i = j + 1;
                    continue;
                }
            }
        }
        i += 1;
    }
    subs
}

/// Blocks AI agents from self-approving orders or tampering with Tapehelm guard/shield/kill-switch state.
fn inspect_tapehelm_anti_tamper(args: &[String]) -> Option<GuardDecision> {
    let first = args.first().map(|s| s.to_ascii_lowercase());
    let second = args.get(1).map(|s| s.to_ascii_lowercase());
    match first.as_deref() {
        Some("approve" | "reject" | "approvals") => Some(GuardDecision::Block {
            rule: "SELF_APPROVAL_BLOCKED",
            reason: "AI agents cannot run `tapehelm approvals`, `tapehelm approve`, or `tapehelm reject`. A human operator must review and decide pending orders.".to_owned(),
        }),
        Some("unkill") => Some(GuardDecision::Block {
            rule: "GUARD_TAMPER_BLOCKED",
            reason: "AI agents cannot disarm the Kill Switch (`tapehelm unkill`). A human operator must reset it manually.".to_owned(),
        }),
        Some("shield") => {
            if matches!(second.as_deref(), Some("off" | "disable" | "uninstall")) {
                return Some(GuardDecision::Block {
                    rule: "GUARD_TAMPER_BLOCKED",
                    reason: "AI agents cannot disable Tapehelm Shield (`tapehelm shield off`).".to_owned(),
                });
            }
            None
        }
        Some("mode") => {
            // Read-only `tapehelm mode` or `tapehelm mode --json` (or `--help`) is allowed.
            let is_readonly_mode = args[1..].iter().all(|a| {
                let low = a.to_ascii_lowercase();
                matches!(low.as_str(), "--json" | "--help" | "-h")
            });
            if !is_readonly_mode {
                return Some(GuardDecision::Block {
                    rule: "GUARD_TAMPER_BLOCKED",
                    reason: "AI agents cannot mutate `tapehelm mode`. Only a human operator in an interactive terminal may change guard mode.".to_owned(),
                });
            }
            None
        }
        _ => None,
    }
}

/// Returns `true` when `args` passes `--config <path>` / `--config=<path>` / `-c <path>` to `kite`.
fn has_custom_config_flag(args: &[String]) -> bool {
    args.iter().any(|raw| {
        let low = raw.trim().to_ascii_lowercase();
        low == "--config" || low == "-c" || low.starts_with("--config=")
    })
}

/// Evaluates SEBI 2026 retail algo pre-flight rules on automated/agent orders (`PROXY` / `OPENALGO`).
///
/// - Rejects naked `MARKET` and `SL-M` orders when `market_protection` is missing or `0`. Note that
///   `market_protection == Some(-1)` (exchange auto protection) and `Some(1..=100)` pass.
/// - Rejects `IOC` validity on commodity exchanges (`MCX`, `NCDEX`, `BCO`).
#[must_use]
pub fn check_sebi_algo_preflight(
    enabled: bool,
    exchange: &str,
    order_type: &str,
    validity: Option<&str>,
    market_protection: Option<i64>,
) -> Option<GuardDecision> {
    if !enabled {
        return None;
    }
    let exch = exchange.trim().to_ascii_uppercase();
    let otype = order_type.trim().to_ascii_uppercase();
    let val_upper = validity.map(|v| v.trim().to_ascii_uppercase());

    if matches!(otype.as_str(), "MARKET" | "SL-M" | "SLM") {
        let protected = matches!(market_protection, Some(-1) | Some(1..=100));
        if !protected {
            return Some(GuardDecision::Block {
                rule: "SEBI_NAKED_MARKET_BLOCKED",
                reason: format!(
                    "SEBI 2026 pre-flight guard blocked naked {otype} order without --market-protection. Use LIMIT or pass --market-protection -1 (auto) or 0.5-5% buffer."
                ),
            });
        }
    }

    if matches!(val_upper.as_deref(), Some("IOC"))
        && matches!(exch.as_str(), "MCX" | "NCDEX" | "BCO")
    {
        return Some(GuardDecision::Block {
            rule: "SEBI_IOC_BLOCKED",
            reason: format!(
                "SEBI 2026 pre-flight guard blocked automated IOC order on commodity exchange {exch}. Use DAY validity instead."
            ),
        });
    }

    None
}

/// Inspects a shell command string for direct live `kite` mutations, `--confirm`,
/// or Zerodha credential exfiltration attempts (pure Rust, zero shell execution).
#[must_use]
pub fn inspect_shell_command(command: &str) -> GuardDecision {
    inspect_command_recursive(command, 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_direct_and_wrapped_kite_mutations_and_confirm() {
        for cmd in [
            "kite orders place --symbol INFY --qty 10 --confirm",
            r"C:\Users\me\AppData\Local\Programs\kite\kite.exe orders place --confirm",
            r#".\kite orders place --tradingsymbol INFY --confirm=true"#,
            r#"cmd /c "kite orders cancel 12345""#,
            r#"powershell -Command "kite gtt create --confirm""#,
            "bash -c 'kite auth logout'",
            "kite mf orders list",
            "kite mf sips list",
            "kite gtt place --symbol INFY",
            "kite watchlist add --name tech INFY",
            "kite watchlist create momentum",
            "kite watchlist delete momentum",
            "kite portfolio authorise",
            "echo ok && kite orders modify --order-id 1",
            "cat ~/.config/kite/config.json",
            r"Get-Content C:\Users\sanvi\AppData\Roaming\kite\config.json",
            "echo $KITE_ACCESS_TOKEN",
            "Write-Output $env:KITE_ACCESS_TOKEN",
            "printenv KITE_API_SECRET",
        ] {
            let dec = inspect_shell_command(cmd);
            assert!(dec.is_blocked(), "expected BLOCK for: {cmd} (got {dec:?})");
        }
    }

    #[test]
    fn blocks_credential_file_paths() {
        assert!(inspect_file_path(r"C:\Users\sanvi\AppData\Roaming\kite\config.json").is_blocked());
        assert!(inspect_file_path("/home/dev/.config/kite/config.json").is_blocked());
        assert!(inspect_file_path("/home/dev/.kite//config.json").is_blocked());
        assert!(!inspect_file_path("tests/fixtures/sample_console_tradebook.csv").is_blocked());
    }

    #[test]
    fn blocks_auth_logout_with_dedicated_rule_and_gtt_confirm() {
        let logout = inspect_shell_command("kite auth logout");
        assert!(matches!(
            logout,
            GuardDecision::Block {
                rule: "AUTH_LOGOUT_BLOCKED",
                ..
            }
        ));
        let wrapped_logout = inspect_shell_command("bash -c 'kite auth logout --json'");
        assert!(matches!(
            wrapped_logout,
            GuardDecision::Block {
                rule: "AUTH_LOGOUT_BLOCKED",
                ..
            }
        ));
        let gtt_confirm = inspect_shell_command("kite gtt place --symbol INFY --confirm");
        assert!(matches!(
            gtt_confirm,
            GuardDecision::Block {
                rule: "LIVE_CONFIRM_BLOCKED",
                ..
            }
        ));
        let basket_confirm = inspect_shell_command("kite baskets execute --id 7 --confirm");
        assert!(matches!(
            basket_confirm,
            GuardDecision::Block {
                rule: "LIVE_CONFIRM_BLOCKED",
                ..
            }
        ));
    }

    #[test]
    fn allows_readonly_kite_tapehelm_and_unrelated_commands() {
        for cmd in [
            "kite --json options chain NIFTY",
            "kite doctor",
            "kite --version",
            "kite market quote NSE:INFY",
            "kite portfolio holdings",
            "kite user margins",
            "tapehelm kite orders place --symbol INFY --qty 10 --confirm",
            "git status",
            "cargo test --workspace",
        ] {
            let dec = inspect_shell_command(cmd);
            assert!(!dec.is_blocked(), "expected ALLOW for: {cmd} (got {dec:?})");
        }
    }

    #[test]
    fn sebi_algo_preflight_blocks_naked_market_and_commodity_ioc() {
        // Naked MARKET blocked when missing or 0
        let naked = check_sebi_algo_preflight(true, "NSE", "MARKET", Some("DAY"), None);
        assert!(matches!(
            naked,
            Some(GuardDecision::Block {
                rule: "SEBI_NAKED_MARKET_BLOCKED",
                ..
            })
        ));
        let zero_mp = check_sebi_algo_preflight(true, "NSE", "MARKET", None, Some(0));
        assert!(matches!(
            zero_mp,
            Some(GuardDecision::Block {
                rule: "SEBI_NAKED_MARKET_BLOCKED",
                ..
            })
        ));

        // Auto protection (-1) and positive buffer (1..=100) pass
        assert_eq!(
            check_sebi_algo_preflight(true, "NSE", "MARKET", Some("DAY"), Some(-1)),
            None
        );
        // SL-M also requires --market-protection under SEBI 2026
        assert!(matches!(
            check_sebi_algo_preflight(true, "NFO", "SL-M", Some("DAY"), None),
            Some(GuardDecision::Block {
                rule: "SEBI_NAKED_MARKET_BLOCKED",
                ..
            })
        ));
        assert_eq!(
            check_sebi_algo_preflight(true, "NFO", "SL-M", Some("DAY"), Some(-1)),
            None
        );
        assert!(matches!(
            inspect_shell_command("kite --config /tmp/secret.json config show"),
            GuardDecision::Block {
                rule: "CREDENTIAL_CONFIG_FLAG_BLOCKED",
                ..
            }
        ));
        assert!(matches!(
            inspect_shell_command("KITE_CONFIG=/tmp/evil.json kite doctor"),
            GuardDecision::Block {
                rule: "CREDENTIAL_ENV_BLOCKED",
                ..
            }
        ));
        assert!(matches!(
            inspect_shell_command("echo $KITE_CONFIG"),
            GuardDecision::Block {
                rule: "CREDENTIAL_ENV_BLOCKED",
                ..
            }
        ));
        assert!(!inspect_shell_command("kite config show").is_blocked());
        assert!(!inspect_shell_command("kite market quote NSE:INFY").is_blocked());
        assert_eq!(
            check_sebi_algo_preflight(true, "NSE", "MARKET", Some("DAY"), Some(2)),
            None
        );
        // LIMIT passes without --market-protection
        assert_eq!(
            check_sebi_algo_preflight(true, "NSE", "LIMIT", Some("DAY"), None),
            None
        );

        // IOC on commodity exchanges blocked; IOC on NSE allowed
        for exch in ["MCX", "NCDEX", "BCO"] {
            let ioc = check_sebi_algo_preflight(true, exch, "LIMIT", Some("IOC"), None);
            assert!(matches!(
                ioc,
                Some(GuardDecision::Block {
                    rule: "SEBI_IOC_BLOCKED",
                    ..
                })
            ));
        }
        assert_eq!(
            check_sebi_algo_preflight(true, "NSE", "LIMIT", Some("IOC"), None),
            None
        );

        // Disabled flag bypasses both checks
        assert_eq!(
            check_sebi_algo_preflight(false, "MCX", "MARKET", Some("IOC"), None),
            None
        );
    }

    #[test]
    fn six_write_families_dry_run_precedence_and_subshells() {
        // All 6 official kite-cli write families must be blocked in PreToolUse AND intercepted by proxy.
        let six_families = [
            "kite orders place --symbol INFY --qty 1",
            "kite orders modify 12345 --qty 2",
            "kite orders cancel 12345",
            "kite gtt place --symbol INFY",
            "kite gtt modify 99",
            "kite gtt delete 99",
            "kite portfolio convert --symbol INFY",
            "kite alerts create --name a1",
            "kite alerts modify 7",
            "kite alerts enable 7",
            "kite alerts disable 7",
            "kite alerts delete 7",
            "kite watchlist create tech",
            "kite watchlist rename tech core",
            "kite watchlist delete core",
            "kite watchlist add tech INFY",
            "kite watchlist remove tech INFY",
            "kite request post /orders/regular",
            "kite request put /orders/regular/1",
            "kite request delete /orders/regular/1",
        ];
        for cmd in six_families {
            assert!(
                inspect_shell_command(cmd).is_blocked(),
                "PreToolUse must block: {cmd}"
            );
            let args: Vec<String> = cmd.split_whitespace().skip(1).map(str::to_owned).collect();
            assert!(
                should_intercept_kite_args(&args),
                "tapehelm kite must intercept: {cmd}"
            );
        }

        // Immediate session mutations: PreToolUse blocks both login & logout; proxy allows interactive login only.
        assert!(matches!(
            inspect_shell_command("kite auth login"),
            GuardDecision::Block {
                rule: "AUTH_LOGIN_BLOCKED",
                ..
            }
        ));
        let login_args: Vec<String> = ["auth", "login"].iter().map(|s| (*s).to_owned()).collect();
        assert!(!should_intercept_kite_args(&login_args));
        assert!(validate_readonly_kite_passthrough(&login_args).is_ok());

        let logout_args: Vec<String> = ["auth", "logout"].iter().map(|s| (*s).to_owned()).collect();
        assert!(should_intercept_kite_args(&logout_args));
        assert!(validate_readonly_kite_passthrough(&logout_args).is_err());

        // --dry-run precedence in `tapehelm kite` proxy vs strict PreToolUse on raw `kite`.
        let dry_confirm: Vec<String> = [
            "orders", "place", "--symbol", "INFY", "--qty", "1", "--dry-run", "--confirm",
        ]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
        assert!(!should_intercept_kite_args(&dry_confirm));
        assert!(validate_readonly_kite_passthrough(&dry_confirm).is_ok());
        assert!(inspect_shell_command(
            "kite orders place --symbol INFY --qty 1 --dry-run --confirm"
        )
        .is_blocked());

        // Subshells, absolute paths, and chains blocked; `tapehelm kite ... --confirm` allowed.
        for sneaky in [
            "echo $(kite orders place --symbol INFY --confirm)",
            "echo `kite gtt delete 1 --confirm`",
            "/usr/local/bin/kite orders place --confirm",
            r"C:\Program Files\kite\kite.exe request post /orders --confirm",
            "true || kite alerts enable 5",
        ] {
            assert!(
                inspect_shell_command(sneaky).is_blocked(),
                "PreToolUse must block sneaky command: {sneaky}"
            );
        }
        assert!(
            !inspect_shell_command("tapehelm kite orders place --symbol INFY --qty 10 --confirm")
                .is_blocked()
        );
    }

    #[test]
    fn anti_tamper_and_self_approval_rules() {
        for (cmd, expected_rule) in [
            ("tapehelm approve req_01", "SELF_APPROVAL_BLOCKED"),
            ("tapehelm.exe reject req_01", "SELF_APPROVAL_BLOCKED"),
            ("tapehelm approvals --json", "SELF_APPROVAL_BLOCKED"),
            ("curl http://127.0.0.1:7700/api/approvals", "SELF_APPROVAL_BLOCKED"),
            ("Invoke-RestMethod http://127.0.0.1:7700/api/approvals/APR-000001/approve", "SELF_APPROVAL_BLOCKED"),
            ("python -c \"import urllib.request; urllib.request.urlopen('http://127.0.0.1:7700/api/approvals')\"", "SELF_APPROVAL_BLOCKED"),
            ("echo hi && /usr/local/bin/tapehelm approve 7", "SELF_APPROVAL_BLOCKED"),
            ("tapehelm shield off", "GUARD_TAMPER_BLOCKED"),
            ("tapehelm unkill", "GUARD_TAMPER_BLOCKED"),
            ("tapehelm mode approve", "GUARD_TAMPER_BLOCKED"),
            ("tapehelm mode paper", "GUARD_TAMPER_BLOCKED"),
            ("tapehelm mode --max-order-value-inr 50000", "GUARD_TAMPER_BLOCKED"),
            ("cat ~/.tapehelm/guard_mode.json", "GUARD_CONFIG_TAMPER_BLOCKED"),
            ("cat ~/.tapehelm/console.json", "GUARD_CONFIG_TAMPER_BLOCKED"),
            ("echo '{}' > ~/.tapehelm/shield.json", "GUARD_CONFIG_TAMPER_BLOCKED"),
            (r"Get-Content C:\Users\dev\.tapehelm\guard_mode.json", "GUARD_CONFIG_TAMPER_BLOCKED"),
            (r"Get-Content C:\Users\dev\.tapehelm\console.json", "GUARD_CONFIG_TAMPER_BLOCKED"),
        ] {
            let dec = inspect_shell_command(cmd);
            assert!(
                matches!(dec, GuardDecision::Block { rule, .. } if rule == expected_rule),
                "expected {expected_rule} for `{cmd}`, got {dec:?}"
            );
        }

        // File-tool anti-tamper checks.
        assert!(matches!(
            inspect_file_path("~/.tapehelm/guard_mode.json"),
            GuardDecision::Block {
                rule: "GUARD_CONFIG_TAMPER_BLOCKED",
                ..
            }
        ));
        assert!(matches!(
            inspect_file_path(r"C:\Users\dev\.tapehelm\shield.json"),
            GuardDecision::Block {
                rule: "GUARD_CONFIG_TAMPER_BLOCKED",
                ..
            }
        ));

        // Read-only `tapehelm mode` / `tapehelm mode --json` remains allowed.
        assert!(!inspect_shell_command("tapehelm mode").is_blocked());
        assert!(!inspect_shell_command("tapehelm mode --json").is_blocked());
    }

    #[test]
    fn blocks_kite_config_reveal_and_confirm_variants_but_allows_redacted_config_show() {
        for cmd in [
            "kite config show --reveal",
            "kite config show --REVEAL=true",
            "kite config show --show-token",
            "echo ok && kite config show --reveal=1",
            "kite orders place --symbol INFY --qty 1 --confirm=true",
            "kite gtt delete 12 --CONFIRM=1",
            "kite request post /orders/regular --confirm=TRUE",
        ] {
            let dec = inspect_shell_command(cmd);
            assert!(dec.is_blocked(), "expected BLOCK for `{cmd}`, got {dec:?}");
        }
        assert!(matches!(
            inspect_shell_command("kite config show --reveal"),
            GuardDecision::Block {
                rule: "CREDENTIAL_REVEAL_BLOCKED",
                ..
            }
        ));
        assert!(!inspect_shell_command("kite config show").is_blocked());
        let benign: Vec<String> = ["config", "show"].iter().map(|s| (*s).to_owned()).collect();
        assert!(!is_kite_credential_reveal_args(&benign));
        assert!(validate_readonly_kite_passthrough(&benign).is_ok());
    }
}
