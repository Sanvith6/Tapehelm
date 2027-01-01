//! `tapehelm` single-binary CLI entrypoint for Phase 1.

mod agent;
mod config;
mod remote;
mod shield;
mod watch;

use serde_json::json;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;
use th_audit::{from_kite_trade, parse_console_csv, parse_tradebook_csv, render_ascii_report, run_audit, AuditConfig, BrokerCsvFormat};
use th_book::{L2Matcher, PaperLedger};
use th_chaos::{ChaosScenario, ChaosStep, Sequencer, SplitMix64, DEFAULT_TOKEN};
use th_core::{BrokerAdapter, DepthLevel, Event, ExecutionMode, L2Tick, Price, Qty, SimulatedClock};
use th_dhan::{DhanAdapter, DhanStreamHandle, DhanStreamKiller};
use th_kite::{session_nudge_message, KiteAdapter, KiteRatePacer, SessionState, StreamHandle};
use th_mcp::{render_mcp_configs, McpServer};
use th_risk::{RiskConfig, RiskKernel};
use th_compat::build_openalgo_router;
use th_server::{
    bind_localhost, build_daemon_router_for_bind, build_router_with_compat, generate_session_token,
    is_loopback_bind,
    serve_tls, validate_daemon_bind_security, AppState, EngineState, RpcState,
};
use th_store::{analyze_option_chain_gex, read_ticks_parquet_path, Warehouse};
use th_wal::{hash_to_hex, SyncPolicy, WalWriter};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::broadcast;

const START_NS: u64 = 1_700_000_000_000_000_000;
const IST_OFFSET_SECS: i64 = 19_800;
static RUN_SEQ: AtomicU64 = AtomicU64::new(0);

/// Returns `(YYYY-MM-DD, unique_run_id)` in IST using pure integer civil date conversion.
fn current_ist_date_and_run_id(prefix: &str) -> (String, String) {
    let dur = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let total_secs = i64::try_from(dur.as_secs())
        .unwrap_or(0)
        .saturating_add(IST_OFFSET_SECS);
    let days = total_secs.div_euclid(86_400);
    let secs_of_day = total_secs.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hh = secs_of_day / 3_600;
    let mm = (secs_of_day % 3_600) / 60;
    let ss = secs_of_day % 60;
    let ms = dur.subsec_millis();
    let pid = std::process::id();
    let seq = RUN_SEQ.fetch_add(1, Ordering::Relaxed).saturating_add(1);
    (
        format!("{year:04}-{month:02}-{day:02}"),
        format!("{prefix}_{hh:02}{mm:02}{ss:02}_{ms:03}_{pid}_{seq}"),
    )
}

/// Howard Hinnant's exact integer Gregorian calendar conversion from Unix epoch days.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days.saturating_add(719_468);
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (
        year,
        u32::try_from(m).unwrap_or(1),
        u32::try_from(d).unwrap_or(1),
    )
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        let mut defaults = vec!["--compat".to_owned(), "openalgo-v1".to_owned()];
        let kite_authed = KiteAdapter::from_env(ExecutionMode::ReadOnly)
            .doctor(true)
            .is_ok_and(|d| d.ok && d.authenticated);
        if !kite_authed {
            defaults.push("--demo-replay".to_owned());
        }
        let sample_csv = PathBuf::from("tests/fixtures/sample_console_tradebook.csv");
        if sample_csv.is_file() {
            defaults.push("--csv".to_owned());
            defaults.push(sample_csv.to_string_lossy().into_owned());
        }
        return match cmd_up(&defaults) {
            Ok(()) => ExitCode::SUCCESS,
            Err(msg) => {
                eprintln!("error: {msg}");
                ExitCode::from(1)
            }
        };
    }
    if matches!(args.first().map(String::as_str), Some("--help" | "-h")) {
        print_usage();
        return ExitCode::SUCCESS;
    }
    if matches!(
        args.first().map(String::as_str),
        Some("--version" | "-V" | "version")
    ) {
        println!("tapehelm {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }

    let sub = args[0].as_str();
    let rest = &args[1..];
    if sub == "kite" {
        return agent::cmd_kite_proxy(rest);
    }
    if sub == "hook" {
        if rest.iter().any(|a| a == "--help" || a == "-h") {
            let _ = print_subcommand_usage(sub);
            return ExitCode::SUCCESS;
        }
        return agent::cmd_hook(rest);
    }
    if sub == "guard" {
        if rest.iter().any(|a| a == "--help" || a == "-h") {
            let _ = print_subcommand_usage(sub);
            return ExitCode::SUCCESS;
        }
        return agent::cmd_guard(rest);
    }
    if rest.iter().any(|a| a == "--help" || a == "-h") {
        if print_subcommand_usage(sub) {
            return ExitCode::SUCCESS;
        }
        eprintln!("error: unknown subcommand '{sub}' (run `tapehelm --help` for usage)");
        return ExitCode::from(2);
    }

    let res = match sub {
        "doctor" => cmd_doctor(rest),
        "audit" => cmd_audit(rest),
        "replay" => cmd_replay(rest),
        "record" => cmd_record(rest),
        "archive" => cmd_archive(rest),
        "up" => cmd_up(rest),
        "daemon" => cmd_daemon(rest),
        "connect" => cmd_connect(rest),
        "watch" => cmd_watch(rest),
        "init" => return cmd_init_dispatch(rest),
        "shield" => return shield::cmd_shield(rest),
        "status" => cmd_status(rest),
        "kill" => cmd_kill(rest),
        "unkill" => cmd_unkill(rest),
        "mode" => return cmd_mode(rest),
        "approvals" => return cmd_approvals(rest),
        "approve" => return cmd_approve(rest),
        "reject" => return cmd_reject(rest),
        "agent" => return agent::cmd_agent_exit(rest),
        "upgrade" => return cmd_upgrade(rest),
        "completions" => cmd_completions(rest),
        "mcp" => cmd_mcp(rest),
        other => {
            eprintln!("error: unknown subcommand '{other}' (run `tapehelm --help` for usage)");
            return ExitCode::from(2);
        }
    };

    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("error: {msg}");
            ExitCode::from(1)
        }
    }
}

fn print_usage() {
    println!(
        "tapehelm v{} — Deterministic Trading OS\n\
         Usage:\n\
           tapehelm --version | -V | version\n\
           tapehelm init [--client auto|antigravity|claude|cursor|codex|all] [--shield] [--json]\n\
           tapehelm shield <on|off|status> [--kite-bin <path>] [--no-path-edit] [--json]\n\
           tapehelm status [--wal <path>] [--json]\n\
           tapehelm kill [--reason <text>] [--wal <path>] [--json]\n\
           tapehelm unkill [--wal <path>] [--json]\n\
           tapehelm mode [paper | approve [--max-order-value-inr <rupees>] [--ttl <secs>]] [--json]\n\
           tapehelm approvals [--json]\n\
           tapehelm approve <id> [--json]\n\
           tapehelm reject <id> [--reason <text>] [--json]\n\
           tapehelm doctor [--broker kite|dhan] [--no-live] [--json]\n\
           tapehelm audit [--config <path>] [--csv <path>]... [--max-daily-loss <inr>] [--max-trades-per-day <n>] [--cutoff-hhmm <HH:MM>] [--json]\n\
           tapehelm replay [--chaos <expiry-gamma-spike|rate-limit-429-storm|ws-blackout-partial-race|all> | --parquet <file-or-dir>] [--ticks <n>] [--seed <u64>] [--max-daily-loss <inr>] [--json]\n\
           tapehelm record --symbols <EXCHANGE:SYMBOL,...> [--broker kite|dhan] [--max-ticks <N>] [--out-dir <path>] [--wal <path>]\n\
           tapehelm archive --underlying <NIFTY|BANKNIFTY|SENSEX|BANKEX> [--expiry <YYYY-MM-DD>] [--strikes <N>] [--candles-token <T> --from <ts> --to <ts>] [--out-dir <path>]\n\
           tapehelm up [--config <path>] [--port <7700>] [--broker kite|dhan] [--mode paper-only|read-only] [--symbols <EXCH:SYM,...>] [--underlying <NIFTY>] [--max-daily-loss <inr>] [--csv <path>] [--demo-replay|--mock] [--no-open] [--compat openalgo-v1] [--compat-apikey <key>] [--wal <path>]\n\
           tapehelm daemon [--bind 127.0.0.1:7700] [--broker kite|dhan] [--mode paper-only|read-only] [--tls-cert <pem> --tls-key <pem>] [--allow-insecure-http] [--compat openalgo-v1] [--compat-apikey <key>] [--demo-replay] [--wal <path>]\n\
           tapehelm connect --remote <url> --token <hex> [--port 7701] [--mirror-wal <path>] [--read-only]\n\
           tapehelm watch [--config <path>] [--broker kite|dhan] [--max-daily-loss <inr>] [--max-qty-jump <pct>] [--poll-secs <n>] [--webhook <https-url>] [--flip-alert <UNDERLYING>] [--wal <path>] [--once] [--json]\n\
           tapehelm hook check [--command <CMD>] [--console-url <URL>] [--format <auto|claude|cursor|antigravity>] [--claude-hook]\n\
           tapehelm agent install [--client claude|cursor|codex|antigravity|all] [--global] [--workspace-mcp] [--dry-run] [--uninstall]\n\
           tapehelm agent shell [-- <CMD...>]\n\
           tapehelm kite <ARGS...>\n\
           tapehelm guard test [--json] | --exec -- <CMD...>\n\
           tapehelm completions <bash|zsh|fish|powershell>\n\
           tapehelm mcp serve [--mode read-only|paper-only]\n\
           tapehelm mcp config\n\
         Run `tapehelm <subcommand> --help` for subcommand-specific options.",
        env!("CARGO_PKG_VERSION")
    );
}

fn print_subcommand_usage(sub: &str) -> bool {
    let text = match sub {
        "init" => {
            "Usage:\n\
               tapehelm init [--client <auto|antigravity|claude|cursor|codex|all>] [--shield] [--no-path-edit] [--json]\n\
               tapehelm init --out <path> [--defaults] [--force]\n\
             Zero-confusion one-command onboarding: checks PATH, detects kite-cli, wires AI IDE hooks + MCP,\n\
             optionally enables `tapehelm shield on`, and runs the 4-check `guard test` self-proof.\n\
             Pass --out <path> to write a non-secret tapehelm.toml config file.\n"
        }
        "shield" => {
            "Usage: tapehelm shield <on|off|status> [--kite-bin <path>] [--no-path-edit] [--home <dir>] [--json]\n\
             Installs, removes, or inspects Tapehelm's persistent reversible `kite` PATH shim (~/.tapehelm/shield/bin).\n"
        }
        "status" => {
            "Usage: tapehelm status [--wal <path>] [--json]\n\
             Prints live console URL, Kill Switch state, open paper positions, P&L, and firewall verdict counts\n\
             (falls back cleanly to offline WAL Kill Switch inspection if no console is running).\n"
        }
        "kill" => {
            "Usage: tapehelm kill [--reason <text>] [--wal <path>] [--json]\n\
             Immediately latches the Kill Switch via the running console API (or persists directly to local WAL when offline).\n"
        }
        "unkill" => {
            "Usage: tapehelm unkill [--wal <path>] [--json]\n\
             Clears/resets the paper Kill Switch via the running console API (or appends a paper reset marker to local WAL when offline).\n"
        }
        "mode" => {
            "Usage:\n\
               tapehelm mode [--json]\n\
               tapehelm mode paper [--json]\n\
               tapehelm mode approve [--max-order-value-inr <whole-rupees>] [--ttl <15..=300>] [--json]\n\
             Displays or updates ~/.tapehelm/guard_mode.json.\n\
             Switching to `approve` mode requires an interactive TTY and typing APPROVE verbatim.\n"
        }
        "approvals" => {
            "Usage: tapehelm approvals [--json]\n\
             Lists pending and recent Two-Key Human Approval requests from the running console.\n"
        }
        "approve" => {
            "Usage: tapehelm approve <id> [--json]\n\
             Interactively approves a pending live command after verifying the 4-character confirmation code on a TTY.\n"
        }
        "reject" => {
            "Usage: tapehelm reject <id> [--reason <text>] [--json]\n\
             Rejects a pending live command on the running console.\n"
        }
        "doctor" => {
            "Usage: tapehelm doctor [--config <path>] [--broker kite|dhan] [--no-live] [--json]\n\
             Checks broker CLI/API health and authentication state (read-only).\n\
             Flags:\n\
               --config <path>  Path to tapehelm.toml config file\n\
               --broker <name>  Broker adapter: kite or dhan (default: kite)\n\
               --no-live        Offline check only (config, version, hooks & MCP; zero network/broker calls)\n\
               --json           Emit machine-readable JSON\n"
        }
        "audit" => {
            "Usage: tapehelm audit [--config <path>] [--csv <path>]... [--max-daily-loss <inr>] [--max-trades-per-day <n>] [--cutoff-hhmm <HH:MM>] [--json]\n\
             Runs read-only FIFO trade forensics, post-April 2026 fee attribution, revenge detection, and counterfactual rules.\n"
        }
        "replay" => {
            "Usage: tapehelm replay [--chaos <expiry-gamma-spike|rate-limit-429-storm|ws-blackout-partial-race|all> | --parquet <file-or-dir>] [--ticks <n>] [--seed <u64>] [--max-daily-loss <inr>] [--json]\n\
             Runs deterministic offline L2 chaos or Parquet Time-Machine replays and verifies SHA-256 state digests.\n"
        }
        "record" => {
            "Usage: tapehelm record --symbols <EXCHANGE:SYMBOL,...> [--broker kite|dhan] [--max-ticks <N>] [--out-dir <path>] [--wal <path>]\n\
             Streams live ticks strictly read-only into WAL and daily Zstd Parquet partitions.\n"
        }
        "archive" => {
            "Usage: tapehelm archive --underlying <NIFTY|BANKNIFTY|SENSEX|BANKEX> [--expiry <YYYY-MM-DD>] [--strikes <N>] [--candles-token <T> --from <ts> --to <ts>] [--out-dir <path>]\n\
             Archives option-chain OI + Greeks/GEX and optional candles to Zstd Parquet.\n"
        }
        "up" => {
            "Usage: tapehelm up [--config <path>] [--port <7700>] [--broker kite|dhan] [--mode paper-only|read-only] [--symbols <EXCH:SYM,...>] [--underlying <NIFTY>] [--max-daily-loss <inr>] [--csv <path>] [--demo-replay|--mock] [--no-open] [--compat openalgo-v1] [--compat-apikey <key>] [--wal <path>]\n\
             Starts the localhost-only authenticated Tapehelm console (embedded obsidian UI).\n\
             Automatically opens the browser (unless --no-open or CI/non-interactive) and falls back to a free loopback port if 7700 is busy.\n\
             Config precedence: CLI flags > env vars > tapehelm.toml > safe defaults (PAPER_ONLY, 127.0.0.1).\n"
        }
        "daemon" => {
            "Usage: tapehelm daemon [--bind 127.0.0.1:7700] [--broker kite|dhan] [--mode paper-only|read-only] [--tls-cert <pem> --tls-key <pem>] [--allow-insecure-http] [--compat openalgo-v1] [--compat-apikey <key>] [--demo-replay] [--wal <path>]\n\
             Runs the headless encrypted AEAD v2 RPC daemon with optional pure-Rust TLS for split VPS/desktop operation.\n"
        }
        "connect" => {
            "Usage: tapehelm connect --remote <url> --token <hex> [--port 7701] [--mirror-wal <path>] [--read-only]\n\
             Connects a localhost console to a remote `tapehelm daemon` over AEAD v2 RPC (forwards paper orders/cancels/modifies/kill-switch by default; pass --read-only for mirror-only 403 mode).\n"
        }
        "watch" => {
            "Usage: tapehelm watch [--config <path>] [--broker kite|dhan] [--max-daily-loss <inr>] [--max-qty-jump <pct>] [--poll-secs <n>] [--webhook <https-url>] [--flip-alert <UNDERLYING>] [--wal <path>] [--once] [--json]\n\
             Passive 100% READ-ONLY live account P&L, revenge lot-jump, and Zero-Gamma Flip crossing guardian.\n\
             NEVER places, modifies, or cancels broker orders. Webhooks require https:// to public hosts (except loopback http://127.0.0.1/localhost).\n"
        }
        "mcp" => {
            "Usage:\n\
               tapehelm mcp serve [--mode read-only|paper-only]\n\
               tapehelm mcp config\n\
             Runs the fail-closed stdio JSON-RPC 2.0 MCP server or prints client config snippets.\n"
        }
        "hook" => {
            "Usage: tapehelm hook check [--command <CMD>] [--console-url <URL>] [--format <auto|claude|cursor|antigravity>] [--claude-hook]\n\
             PreToolUse safety hook blocking direct live kite mutations, --confirm, and credential reads.\n\
             Direct CLI/Cursor/Codex exits 2 on block; --format antigravity always exits 0 with {\"decision\":\"allow\"|\"deny\"} JSON.\n"
        }
        "agent" => {
            "Usage:\n\
               tapehelm agent install [--client|--target claude|cursor|codex|antigravity|all] [--global] [--workspace-mcp] [--workspace <DIR>] [--dry-run] [--uninstall] [--home <DIR>]\n\
               tapehelm agent shell [-- <CMD...>]\n\
             Installs PreToolUse safety hooks + MCP config, or launches a PATH-shimmed shell/command routing all `kite` invocations through `tapehelm kite`.\n"
        }
        "kite" => {
            "Usage: tapehelm kite <ARGS...>\n\
             Transparent sandbox proxy: passes safe read-only kite commands through, intercepts mutating or --confirm calls into L2 paper sandbox.\n"
        }
        "guard" => {
            "Usage:\n\
               tapehelm guard test [--json]\n\
               tapehelm guard --exec -- <CMD> [ARGS...]\n\
             Runs the 3-check zero-side-effect firewall self-proof or guards a command before executing directly (no shell).\n"
        }
        "upgrade" => {
            "Usage: tapehelm upgrade [--check] [--version <X.Y.Z>] [--json]\n\
             Checks GitHub Releases for newer Tapehelm versions or upgrades in place with SHA-256 verification.\n"
        }
        "completions" => {
            "Usage: tapehelm completions <bash|zsh|fish|powershell>\n\
             Prints shell completion script to stdout.\n"
        }
        _ => return false,
    };
    print!("{text}");
    true
}

fn cmd_doctor(args: &[String]) -> Result<(), String> {
    let mut json_mode = false;
    let mut no_live = false;
    let mut broker_arg: Option<String> = None;
    let mut config_override: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--json" => json_mode = true,
            "--no-live" => no_live = true,
            "--config" => {
                config_override = Some(PathBuf::from(
                    args.get(i + 1)
                        .ok_or_else(|| "missing value after --config".to_owned())?,
                ));
                i += 1;
            }
            "--broker" => {
                broker_arg = Some(
                    args.get(i + 1)
                        .ok_or_else(|| "missing value after --broker".to_owned())?
                        .to_ascii_lowercase(),
                );
                i += 1;
            }
            other => return Err(format!("unknown doctor flag '{other}'")),
        }
        i += 1;
    }

    let (cfg, cfg_path) = config::load_config(config_override.as_deref())?;
    let broker = broker_arg
        .or_else(|| cfg.broker.map(|s| s.to_ascii_lowercase()))
        .unwrap_or_else(|| String::from("kite"));

    if no_live {
        let home = std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map(PathBuf::from);
        let ag_hook = PathBuf::from(".agents").join("hooks.json").is_file();
        let ag_mcp = home
            .as_ref()
            .is_some_and(|h| h.join(".gemini").join("config").join("mcp_config.json").is_file());
        let claude_hook = home
            .as_ref()
            .is_some_and(|h| h.join(".claude").join("settings.json").is_file());
        let cursor_hook = home
            .as_ref()
            .is_some_and(|h| h.join(".cursor").join("hooks.json").is_file());
        let console_file = agent::resolve_console_file_path();
        let console_active = console_file.as_ref().is_some_and(|p| p.is_file());
        let gm = th_risk::load_guard_mode().mode;
        let approval_ready = gm == th_risk::GuardMode::Approve && console_active;
        let payload = serde_json::json!({
            "ok": true,
            "offline": true,
            "version": env!("CARGO_PKG_VERSION"),
            "broker": broker,
            "guard_mode": gm.as_str(),
            "approval_ready": approval_ready,
            "config_loaded": cfg_path.is_some(),
            "config_path": cfg_path.as_ref().map(|p| p.display().to_string()),
            "hooks": {
                "antigravity_workspace_hook": ag_hook,
                "antigravity_global_mcp": ag_mcp,
                "claude_settings": claude_hook,
                "cursor_hooks": cursor_hook
            },
            "console_discovery_present": console_active,
            "live_broker_checked": false
        });
        if json_mode {
            let s = serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?;
            println!("{s}");
        } else {
            println!(
                "ok=true offline=true version={} broker={} config_loaded={} antigravity_hook={} antigravity_mcp={} claude_hook={} console_discovery={} live_broker_checked=false",
                env!("CARGO_PKG_VERSION"),
                broker,
                cfg_path.is_some(),
                ag_hook,
                ag_mcp,
                claude_hook,
                console_active
            );
        }
        return Ok(());
    }

    match broker.as_str() {
        "kite" => {
            let kite = KiteAdapter::from_env(ExecutionMode::ReadOnly);
            let report = kite.doctor(true).map_err(|e| e.to_string())?;
            if json_mode {
                let s = serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?;
                println!("{s}");
            } else {
                println!(
                    "broker=kite ok={} version={} authenticated={} user_id={}",
                    report.ok,
                    report.version,
                    report.authenticated,
                    report.user_id.as_deref().unwrap_or("-")
                );
            }
            Ok(())
        }
        "dhan" => {
            let dhan = DhanAdapter::from_env(ExecutionMode::ReadOnly).map_err(|e| e.to_string())?;
            let health = dhan.health().map_err(|e| e.to_string())?;
            if json_mode {
                let s = serde_json::to_string_pretty(&health).map_err(|e| e.to_string())?;
                println!("{s}");
            } else {
                println!(
                    "broker=dhan ok={} version={} authenticated={}",
                    health.ok,
                    health.cli_version.as_deref().unwrap_or("-"),
                    health.session_active
                );
            }
            Ok(())
        }
        other => Err(format!("unsupported --broker '{other}' (use kite|dhan)")),
    }
}

fn cmd_completions(args: &[String]) -> Result<(), String> {
    let shell = args
        .first()
        .map(|s| s.to_ascii_lowercase())
        .ok_or_else(|| "expected shell: bash|zsh|fish|powershell".to_owned())?;
    let script = match shell.as_str() {
        "bash" => {
            "_tapehelm_completions() {\n  local cur=\"${COMP_WORDS[COMP_CWORD]}\"\n  COMPREPLY=( $(compgen -W \"version init shield status kill unkill mode approvals approve reject doctor audit replay record archive up daemon connect watch agent hook guard kite mcp upgrade completions --config --help --version --broker --mode --for --until-close --watch --check --max-daily-loss --webhook --once --no-live --mock --no-open --reason --json\" -- \"$cur\") )\n}\ncomplete -F _tapehelm_completions tapehelm"
        }
        "zsh" => {
            "#compdef tapehelm\n_tapehelm() {\n  local -a cmds\n  cmds=(version init shield status kill unkill mode approvals approve reject doctor audit replay record archive up daemon connect watch agent hook guard kite mcp upgrade completions)\n  _describe 'command' cmds\n}\ncompdef _tapehelm tapehelm"
        }
        "fish" => {
            "complete -c tapehelm -f -a \"version init shield status kill unkill mode approvals approve reject doctor audit replay record archive up daemon connect watch agent hook guard kite mcp upgrade completions\"\ncomplete -c tapehelm -l config -d 'Config file path'\ncomplete -c tapehelm -l max-daily-loss -d 'Daily loss cap in INR'\ncomplete -c tapehelm -l webhook -d 'HTTPS alert webhook URL'\ncomplete -c tapehelm -l once -d 'Run single watch poll'\ncomplete -c tapehelm -l no-live -d 'Offline doctor check only'\ncomplete -c tapehelm -l mock -d 'Run offline demo replay'\ncomplete -c tapehelm -l no-open -d 'Do not auto-open browser'\ncomplete -c tapehelm -l check -d 'Check for newer Tapehelm release'\ncomplete -c tapehelm -l watch -d 'Watch pending live approvals in terminal'\ncomplete -c tapehelm -l json -d 'JSON output'"
        }
        "powershell" | "pwsh" => {
            "Register-ArgumentCompleter -Native -CommandName tapehelm -ScriptBlock {\n  param($wordToComplete)\n  @('version','init','shield','status','kill','unkill','mode','approvals','approve','reject','doctor','audit','replay','record','archive','up','daemon','connect','watch','agent','hook','guard','kite','mcp','upgrade','completions','--config','--broker','--mode','--for','--until-close','--watch','--check','--max-daily-loss','--webhook','--once','--no-live','--mock','--no-open','--reason','--json','--help') | Where-Object { $_ -like \"$wordToComplete*\" } | ForEach-Object { [System.Management.Automation.CompletionResult]::new($_, $_, 'ParameterValue', $_) }\n}"
        }
        other => return Err(format!("unsupported shell '{other}' (use bash|zsh|fish|powershell)")),
    };
    println!("{script}");
    Ok(())
}

fn fmt_paise_inr(paise: i64) -> String {
    let neg = paise < 0;
    let abs = i128::from(paise).unsigned_abs();
    let sign = if neg { "-" } else { "" };
    format!("{sign}INR {}.{:02}", abs / 100, abs % 100)
}

fn build_local_console_client() -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_millis(350))
        .timeout(Duration::from_millis(1_500))
        .build()
        .map_err(|e| e.to_string())
}

fn inspect_offline_wal_kill_switch(wal_path: &std::path::Path) -> (bool, Option<String>, u64) {
    if !wal_path.is_file() {
        return (false, None, 0);
    }
    let Ok(replayed) = th_wal::replay_from_path(wal_path) else {
        return (false, None, 0);
    };
    let mut tripped = false;
    let mut reason: Option<String> = None;
    let frames = replayed.records.len() as u64;
    for rec in replayed.records {
        if let th_core::Event::SessionMarker { note } = rec.event {
            match th_server::parse_kill_switch_marker(&note) {
                Some(th_server::KillSwitchMarkerEvent::Latched { reason: r, .. }) => {
                    tripped = true;
                    reason = Some(r);
                }
                Some(th_server::KillSwitchMarkerEvent::Reset) => {
                    tripped = false;
                    reason = None;
                }
                None => {}
            }
        }
    }
    (tripped, reason, frames)
}

fn cmd_status(args: &[String]) -> Result<(), String> {
    let mut json_mode = false;
    let mut wal_path: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--json" => json_mode = true,
            "--wal" => {
                wal_path = Some(PathBuf::from(
                    args.get(i + 1)
                        .ok_or_else(|| "missing path after --wal".to_owned())?,
                ));
                i += 1;
            }
            other => return Err(format!("unknown status flag '{other}'")),
        }
        i += 1;
    }

    if let Some((base_url, token)) = agent::resolve_telemetry_target(None) {
        if let Ok(client) = build_local_console_client() {
            let paper_opt = client
                .get(format!("{base_url}/api/paper"))
                .header("Authorization", format!("Bearer {token}"))
                .send()
                .ok()
                .filter(|r| r.status().is_success())
                .and_then(|r| r.json::<serde_json::Value>().ok());
            let risk_opt = client
                .get(format!("{base_url}/api/risk/feed"))
                .header("Authorization", format!("Bearer {token}"))
                .send()
                .ok()
                .filter(|r| r.status().is_success())
                .and_then(|r| r.json::<serde_json::Value>().ok());

            if let (Some(paper), Some(risk)) = (paper_opt, risk_opt) {
                let tripped = paper
                    .get("kill_switch_tripped")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false);
                let ks_reason = paper
                    .get("kill_switch_reason")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned);
                let positions = paper
                    .get("positions")
                    .and_then(serde_json::Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let open_orders_count = paper
                    .get("open_orders")
                    .and_then(serde_json::Value::as_array)
                    .map_or(0, Vec::len);
                let realized_paise = paper
                    .get("realized_pnl_paise")
                    .and_then(serde_json::Value::as_i64)
                    .unwrap_or(0);
                let unrealized_paise = paper
                    .get("unrealized_mtm_paise")
                    .and_then(serde_json::Value::as_i64)
                    .unwrap_or(0);
                let equity_paise = paper
                    .get("equity_paise")
                    .and_then(serde_json::Value::as_i64)
                    .unwrap_or(0);
                let events = risk
                    .get("events")
                    .and_then(serde_json::Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let allowed_cnt = events
                    .iter()
                    .filter(|e| e.get("verdict").and_then(serde_json::Value::as_str) == Some("ALLOWED"))
                    .count();
                let blocked_cnt = events
                    .iter()
                    .filter(|e| e.get("verdict").and_then(serde_json::Value::as_str) == Some("BLOCKED"))
                    .count();

                let gm = th_risk::load_guard_mode().mode;
                let approval_ready = gm == th_risk::GuardMode::Approve && !tripped;
                let payload = json!({
                    "online": true,
                    "console_url": base_url,
                    "guard_mode": gm.as_str(),
                    "approval_ready": approval_ready,
                    "kill_switch": if tripped { "LATCHED" } else { "ACTIVE" },
                    "kill_switch_tripped": tripped,
                    "kill_switch_reason": ks_reason,
                    "open_positions": positions.len(),
                    "positions": positions,
                    "open_orders": open_orders_count,
                    "realized_pnl_paise": realized_paise,
                    "unrealized_mtm_paise": unrealized_paise,
                    "equity_paise": equity_paise,
                    "verdicts": {
                        "allowed": allowed_cnt,
                        "blocked": blocked_cnt,
                        "total": events.len()
                    }
                });
                if json_mode {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?
                    );
                } else {
                    let ks_label = if tripped {
                        match ks_reason.as_deref() {
                            Some(r) => format!("LATCHED ({r})"),
                            None => "LATCHED".to_owned(),
                        }
                    } else {
                        "ACTIVE".to_owned()
                    };
                    println!("Console:     {base_url} (online)");
                    println!("Kill Switch: {ks_label}");
                    println!(
                        "Paper Book:  {} open position(s), {} resting order(s)",
                        positions.len(),
                        open_orders_count
                    );
                    println!(
                        "P&L / Eq:    Realized {} | Unrealized {} | Equity {}",
                        fmt_paise_inr(realized_paise),
                        fmt_paise_inr(unrealized_paise),
                        fmt_paise_inr(equity_paise)
                    );
                    println!(
                        "Firewall:    {} verdicts ({} allowed, {} blocked)",
                        events.len(),
                        allowed_cnt,
                        blocked_cnt
                    );
                }
                return Ok(());
            }
        }
    }

    let wal_file =
        wal_path.unwrap_or_else(|| Warehouse::default_path().join("live_console.wal"));
    let (tripped, ks_reason, frames) = inspect_offline_wal_kill_switch(&wal_file);
    let gm = th_risk::load_guard_mode().mode;
    let payload = json!({
        "online": false,
        "console_url": serde_json::Value::Null,
        "guard_mode": gm.as_str(),
        "approval_ready": false,
        "kill_switch": if tripped { "LATCHED" } else { "ACTIVE" },
        "kill_switch_tripped": tripped,
        "kill_switch_reason": ks_reason,
        "wal_path": wal_file.display().to_string(),
        "wal_frames": frames
    });
    if json_mode {
        println!(
            "{}",
            serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?
        );
    } else {
        let ks_label = if tripped {
            match ks_reason.as_deref() {
                Some(r) => format!("LATCHED ({r})"),
                None => "LATCHED".to_owned(),
            }
        } else {
            "ACTIVE".to_owned()
        };
        println!("Console:     offline (run `tapehelm up` to start)");
        println!("Kill Switch: {ks_label} (WAL: {}, {frames} frames)", wal_file.display());
    }
    Ok(())
}

fn cmd_kill(args: &[String]) -> Result<(), String> {
    let mut reason = String::from("CLI manual kill switch");
    let mut wal_path: Option<PathBuf> = None;
    let mut json_mode = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--reason" => {
                reason = args
                    .get(i + 1)
                    .ok_or_else(|| "missing text after --reason".to_owned())?
                    .clone();
                i += 1;
            }
            "--wal" => {
                wal_path = Some(PathBuf::from(
                    args.get(i + 1)
                        .ok_or_else(|| "missing path after --wal".to_owned())?,
                ));
                i += 1;
            }
            "--json" => json_mode = true,
            other => return Err(format!("unknown kill flag '{other}'")),
        }
        i += 1;
    }

    let clean_reason = th_server::sanitize_latch_reason(&reason);
    if let Some((base_url, token)) = agent::resolve_telemetry_target(None) {
        if let Ok(client) = build_local_console_client() {
            if let Ok(resp) = client
                .post(format!("{base_url}/api/risk/kill-switch"))
                .header("Authorization", format!("Bearer {token}"))
                .json(&json!({ "reason": clean_reason }))
                .send()
            {
                if resp.status().is_success() {
                    let payload = json!({
                        "ok": true,
                        "routed_to_console": true,
                        "console_url": base_url,
                        "kill_switch": "LATCHED",
                        "kill_switch_tripped": true,
                        "reason": clean_reason
                    });
                    if json_mode {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?
                        );
                    } else {
                        println!("Kill Switch LATCHED on {base_url} (reason: {clean_reason})");
                    }
                    return Ok(());
                }
            }
        }
    }

    let wal_file =
        wal_path.unwrap_or_else(|| Warehouse::default_path().join("live_console.wal"));
    if let Some(parent) = wal_file.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let (mut wal, _) = WalWriter::open_or_recover_with_policy(&wal_file, SyncPolicy::AlwaysFsync)
        .map_err(|e| e.to_string())?;
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0_i64, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX));
    let marker = th_server::format_kill_switch_latched_marker(&clean_reason, now_ms);
    let now_ns = u64::try_from(now_ms.max(0)).unwrap_or(0).saturating_mul(1_000_000);
    wal.append_at(now_ns, &th_core::Event::SessionMarker { note: marker })
        .map_err(|e| e.to_string())?;
    wal.flush_and_sync().map_err(|e| e.to_string())?;

    let payload = json!({
        "ok": true,
        "routed_to_console": false,
        "kill_switch": "LATCHED",
        "kill_switch_tripped": true,
        "reason": clean_reason,
        "wal_path": wal_file.display().to_string()
    });
    if json_mode {
        println!(
            "{}",
            serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?
        );
    } else {
        println!(
            "Kill Switch LATCHED in offline WAL {} (reason: {clean_reason})",
            wal_file.display()
        );
    }
    Ok(())
}

fn cmd_unkill(args: &[String]) -> Result<(), String> {
    let mut wal_path: Option<PathBuf> = None;
    let mut json_mode = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--wal" => {
                wal_path = Some(PathBuf::from(
                    args.get(i + 1)
                        .ok_or_else(|| "missing path after --wal".to_owned())?,
                ));
                i += 1;
            }
            "--json" => json_mode = true,
            other => return Err(format!("unknown unkill flag '{other}'")),
        }
        i += 1;
    }

    if let Some((base_url, token)) = agent::resolve_telemetry_target(None) {
        if let Ok(client) = build_local_console_client() {
            if let Ok(resp) = client
                .post(format!("{base_url}/api/risk/kill-switch/reset"))
                .header("Authorization", format!("Bearer {token}"))
                .json(&json!({}))
                .send()
            {
                if resp.status().is_success() {
                    let payload = json!({
                        "ok": true,
                        "routed_to_console": true,
                        "console_url": base_url,
                        "kill_switch": "ACTIVE",
                        "kill_switch_tripped": false
                    });
                    if json_mode {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?
                        );
                    } else {
                        println!("Kill Switch DISARMED on {base_url}");
                    }
                    return Ok(());
                }
            }
        }
    }

    let wal_file =
        wal_path.unwrap_or_else(|| Warehouse::default_path().join("live_console.wal"));
    if let Some(parent) = wal_file.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let (mut wal, _) = WalWriter::open_or_recover_with_policy(&wal_file, SyncPolicy::AlwaysFsync)
        .map_err(|e| e.to_string())?;
    let now_ns = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0_u64, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX));
    wal.append_at(
        now_ns,
        &th_core::Event::SessionMarker {
            note: th_server::KILL_SWITCH_RESET_PAPER_MARKER.to_owned(),
        },
    )
    .map_err(|e| e.to_string())?;
    wal.flush_and_sync().map_err(|e| e.to_string())?;

    let payload = json!({
        "ok": true,
        "routed_to_console": false,
        "kill_switch": "ACTIVE",
        "kill_switch_tripped": false,
        "wal_path": wal_file.display().to_string()
    });
    if json_mode {
        println!(
            "{}",
            serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?
        );
    } else {
        println!("Kill Switch DISARMED in offline WAL {}", wal_file.display());
    }
    Ok(())
}

fn cmd_mode(args: &[String]) -> ExitCode {
    use std::io::{IsTerminal, Write};

    let mut json_mode = false;
    let mut target_mode: Option<th_risk::GuardMode> = None;
    let mut max_order_value_paise: Option<i64> = None;
    let mut approval_ttl_secs: Option<u64> = None;
    let mut recap_duration_ms: Option<i64> = None;
    let mut until_close = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--json" => json_mode = true,
            "readonly" | "read-only" if target_mode.is_none() => {
                target_mode = Some(th_risk::GuardMode::ReadOnly);
            }
            "paper" if target_mode.is_none() => target_mode = Some(th_risk::GuardMode::Paper),
            "approve" if target_mode.is_none() => target_mode = Some(th_risk::GuardMode::Approve),
            "--for" => {
                let Some(val) = args.get(i + 1) else {
                    eprintln!("error: missing duration after --for (e.g. 15m, 30m, 1h, 2h)");
                    return ExitCode::from(2);
                };
                match th_risk::parse_duration_to_ms(val) {
                    Ok(ms) => recap_duration_ms = Some(ms),
                    Err(msg) => {
                        eprintln!("error: {msg}");
                        return ExitCode::from(2);
                    }
                }
                i += 1;
            }
            "--until-close" => until_close = true,
            "--max-order-value-inr" => {
                let Some(val) = args.get(i + 1) else {
                    eprintln!("error: missing whole-rupee integer after --max-order-value-inr");
                    return ExitCode::from(2);
                };
                match th_risk::parse_inr_to_paise(val) {
                    Ok(paise) => max_order_value_paise = Some(paise),
                    Err(msg) => {
                        eprintln!("error: {msg}");
                        return ExitCode::from(2);
                    }
                }
                i += 1;
            }
            "--ttl" => {
                let Some(val) = args.get(i + 1) else {
                    eprintln!("error: missing seconds integer after --ttl");
                    return ExitCode::from(2);
                };
                let Ok(secs) = val.parse::<u64>() else {
                    eprintln!("error: invalid integer for --ttl: '{val}'");
                    return ExitCode::from(2);
                };
                match th_risk::validate_approval_ttl(secs) {
                    Ok(valid) => approval_ttl_secs = Some(valid),
                    Err(msg) => {
                        eprintln!("error: {msg}");
                        return ExitCode::from(2);
                    }
                }
                i += 1;
            }
            other => {
                eprintln!("error: unknown mode argument '{other}' (run `tapehelm mode --help`)");
                return ExitCode::from(2);
            }
        }
        i += 1;
    }

    let current = th_risk::load_guard_mode();
    let Some(next_mode) = target_mode else {
        if max_order_value_paise.is_some() || approval_ttl_secs.is_some() {
            eprintln!("error: specify `approve` when setting --max-order-value-inr or --ttl");
            return ExitCode::from(2);
        }
        print_guard_mode(&current, json_mode);
        return ExitCode::SUCCESS;
    };

    if matches!(
        next_mode,
        th_risk::GuardMode::Paper | th_risk::GuardMode::ReadOnly
    ) {
        let updated = th_risk::GuardModeConfig {
            mode: next_mode,
            max_order_value_paise: current.max_order_value_paise,
            approval_ttl_secs: current.approval_ttl_secs,
            expires_at_epoch_ms: None,
            revert_to_mode: next_mode,
            last_audit_note: None,
            updated_at_epoch_ms: th_risk::guard_mode::now_epoch_ms(),
        };
        if let Err(e) = th_risk::save_guard_mode_atomic(&updated) {
            eprintln!("error: {e}");
            return ExitCode::from(1);
        }
        print_guard_mode(&updated, json_mode);
        return ExitCode::SUCCESS;
    }

    // Hard TTY lock (NO env-var bypass): approve mode can ONLY be enabled by a human on a TTY.
    if !std::io::stdin().is_terminal() {
        let msg = "Interactive terminal required to enable approve mode. Run `tapehelm mode approve` directly in your terminal.";
        if json_mode {
            println!(
                "{}",
                json!({
                    "ok": false,
                    "error": "TTY_REQUIRED",
                    "message": msg
                })
            );
        } else {
            eprintln!("error [TTY_REQUIRED]: {msg}");
        }
        return ExitCode::from(2);
    }

    eprint!("Type APPROVE to enable two-key human approval mode (anything else aborts): ");
    let _ = std::io::stderr().flush();
    let mut confirmation = String::new();
    if std::io::stdin().read_line(&mut confirmation).is_err()
        || confirmation.trim() != "APPROVE"
    {
        if json_mode {
            println!(
                "{}",
                json!({
                    "ok": false,
                    "error": "APPROVAL_CONFIRMATION_ABORTED",
                    "message": "Confirmation did not match APPROVE; guard_mode unchanged."
                })
            );
        } else {
            eprintln!("aborted: confirmation did not match APPROVE; guard_mode unchanged.");
        }
        return ExitCode::from(1);
    }

    let now_ms = th_risk::guard_mode::now_epoch_ms();
    let expires_at_epoch_ms = if until_close {
        let (exp, past_close) = th_risk::next_nse_close_epoch_ms(now_ms);
        if past_close && !json_mode {
            eprintln!("warning: already past 15:30 IST NSE close; defaulting auto-recap window to 15m.");
        }
        Some(exp)
    } else if let Some(dur_ms) = recap_duration_ms {
        Some(now_ms.saturating_add(dur_ms))
    } else if !json_mode {
        match prompt_auto_recap_window(now_ms) {
            Ok(exp) => exp,
            Err(code) => return code,
        }
    } else {
        Some(now_ms.saturating_add(30 * 60 * 1_000))
    };

    let updated = th_risk::GuardModeConfig {
        mode: th_risk::GuardMode::Approve,
        max_order_value_paise: max_order_value_paise.or(current.max_order_value_paise),
        approval_ttl_secs: approval_ttl_secs.unwrap_or(current.approval_ttl_secs),
        expires_at_epoch_ms,
        revert_to_mode: th_risk::GuardMode::Paper,
        last_audit_note: None,
        updated_at_epoch_ms: now_ms,
    };
    if let Err(e) = th_risk::save_guard_mode_atomic(&updated) {
        eprintln!("error: {e}");
        return ExitCode::from(1);
    }
    print_guard_mode(&updated, json_mode);
    if !json_mode {
        let online_url = agent::resolve_telemetry_target(None).and_then(|(u, tok)| {
            let client = build_local_console_client().ok()?;
            let ok = client
                .get(format!("{u}/api/health"))
                .header("X-Tapehelm-Token", &tok)
                .send()
                .is_ok_and(|r| r.status().is_success());
            if ok { Some(u) } else { None }
        });
        if let Some(url) = online_url {
            println!("Console:         ONLINE ({url}) — Two-Key Human Approval is ready.");
        } else {
            println!("Console:         OFFLINE — start 'tapehelm up' before running --confirm commands (approve mode fails closed while offline).");
        }
    }
    ExitCode::SUCCESS
}

fn prompt_auto_recap_window(now_ms: i64) -> Result<Option<i64>, ExitCode> {
    use std::io::Write;
    eprint!("Auto-revert to paper mode after [15m / 30m / 1h / close / never, default 30m]: ");
    let _ = std::io::stderr().flush();
    let mut raw = String::new();
    if std::io::stdin().read_line(&mut raw).is_err() {
        eprintln!("error: failed to read auto-revert duration");
        return Err(ExitCode::from(1));
    }
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return Ok(Some(now_ms.saturating_add(30 * 60 * 1_000)));
    }
    if trimmed == "never" {
        return Ok(None);
    }
    if trimmed == "close" {
        let (exp, past_close) = th_risk::next_nse_close_epoch_ms(now_ms);
        if past_close {
            eprintln!("warning: already past 15:30 IST NSE close; defaulting auto-recap window to 15m.");
        }
        return Ok(Some(exp));
    }
    match th_risk::parse_duration_to_ms(&trimmed) {
        Ok(ms) => Ok(Some(now_ms.saturating_add(ms))),
        Err(msg) => {
            eprintln!("error: {msg}");
            Err(ExitCode::from(2))
        }
    }
}

fn print_guard_mode(cfg: &th_risk::GuardModeConfig, json_mode: bool) {
    let cap_inr_str = cfg.max_order_value_paise.map(fmt_paise_inr);
    let rem_secs = cfg.remaining_secs();
    if json_mode {
        let payload = json!({
            "mode": cfg.mode.as_str(),
            "max_order_value_paise": cfg.max_order_value_paise,
            "max_order_value_inr": cap_inr_str,
            "approval_ttl_secs": cfg.approval_ttl_secs,
            "expires_at_epoch_ms": cfg.expires_at_epoch_ms,
            "remaining_secs": rem_secs,
            "revert_to_mode": cfg.revert_to_mode.as_str(),
            "last_audit_note": cfg.last_audit_note,
            "updated_at_epoch_ms": cfg.updated_at_epoch_ms,
            "config_path": th_risk::resolve_guard_mode_path().map(|p| p.display().to_string())
        });
        if let Ok(s) = serde_json::to_string_pretty(&payload) {
            println!("{s}");
        }
    } else {
        println!("Guard Mode:      {}", cfg.mode.as_str());
        println!(
            "Max Order Value: {}",
            cap_inr_str.as_deref().unwrap_or("unlimited (default RiskKernel cap)")
        );
        println!("Approval TTL:    {}s", cfg.approval_ttl_secs);
        if let Some(secs) = rem_secs {
            println!(
                "Auto-Recap:      reverts to {} in {}m {}s",
                cfg.revert_to_mode.as_str(),
                secs / 60,
                secs % 60
            );
        }
        if let Some(ref note) = cfg.last_audit_note {
            println!("Last Audit Note: {note}");
        }
    }
}

fn cmd_approvals(args: &[String]) -> ExitCode {
    let mut json_mode = false;
    for a in args {
        match a.as_str() {
            "--json" => json_mode = true,
            other => {
                eprintln!("error: unknown approvals flag '{other}'");
                return ExitCode::from(2);
            }
        }
    }
    let Some((base_url, token)) = agent::resolve_telemetry_target(None) else {
        eprintln!("error: no running Tapehelm console found (run `tapehelm up` first)");
        return ExitCode::from(1);
    };
    let Ok(client) = build_local_console_client() else {
        eprintln!("error: failed to create local HTTP client");
        return ExitCode::from(1);
    };
    let resp = match client
        .get(format!("{base_url}/api/approvals"))
        .header("X-Tapehelm-Token", &token)
        .send()
    {
        Ok(r) if r.status().is_success() => r,
        Ok(r) => {
            eprintln!("error: console returned HTTP {}", r.status());
            return ExitCode::from(1);
        }
        Err(e) => {
            eprintln!("error: failed to reach console at {base_url}: {e}");
            return ExitCode::from(1);
        }
    };
    let val: serde_json::Value = match resp.json() {
        Ok(v) => v,
        Err(e) => {
            eprintln!("error: invalid console JSON: {e}");
            return ExitCode::from(1);
        }
    };
    if json_mode {
        if let Ok(s) = serde_json::to_string_pretty(&val) {
            println!("{s}");
        }
        return ExitCode::SUCCESS;
    }
    let rows = val
        .get("approvals")
        .and_then(serde_json::Value::as_array)
        .cloned()
        .unwrap_or_default();
    let pending: Vec<&serde_json::Value> = rows
        .iter()
        .filter(|r| r.get("status").and_then(serde_json::Value::as_str) == Some("pending"))
        .collect();
    if pending.is_empty() {
        println!("No pending live approvals ({} total in history).", rows.len());
        return ExitCode::SUCCESS;
    }
    for item in pending {
        let id = item.get("id").and_then(serde_json::Value::as_str).unwrap_or("-");
        let code = item.get("code").and_then(serde_json::Value::as_str).unwrap_or("----");
        let rem = item
            .get("remaining_ttl_secs")
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(0);
        let est = item
            .get("estimated_value_paise")
            .and_then(serde_json::Value::as_i64)
            .map(fmt_paise_inr)
            .unwrap_or_else(|| "n/a".to_owned());
        let cmd_str = item
            .get("argv")
            .and_then(serde_json::Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(serde_json::Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .unwrap_or_default();
        println!("{id} | code={code} | ttl={rem}s | est={est} | kite {cmd_str}");
    }
    ExitCode::SUCCESS
}

fn cmd_approve(args: &[String]) -> ExitCode {
    use std::io::{IsTerminal, Write};

    let mut json_mode = false;
    let mut watch_mode = false;
    let mut id_opt: Option<String> = None;
    for a in args {
        match a.as_str() {
            "--json" => json_mode = true,
            "--watch" => watch_mode = true,
            s if s.starts_with('-') => {
                eprintln!("error: unknown approve flag '{s}'");
                return ExitCode::from(2);
            }
            s if id_opt.is_none() => id_opt = Some(s.to_owned()),
            other => {
                eprintln!("error: unexpected argument '{other}'");
                return ExitCode::from(2);
            }
        }
    }

    // Hard TTY Lock (NO env-var bypass): interactive terminal required for both `<id>` and `--watch`.
    if !std::io::stdin().is_terminal() {
        let msg = "Interactive terminal required to approve a live command. Run `tapehelm approve <id>` or `tapehelm approve --watch` directly in your terminal.";
        if json_mode {
            println!("{}", json!({ "ok": false, "error": "TTY_REQUIRED", "message": msg }));
        } else {
            eprintln!("error [TTY_REQUIRED]: {msg}");
        }
        return ExitCode::from(2);
    }

    if watch_mode {
        return cmd_approve_watch();
    }

    let Some(id) = id_opt else {
        eprintln!("error: usage: tapehelm approve <id> [--json] | tapehelm approve --watch");
        return ExitCode::from(2);
    };

    let Some((base_url, token)) = agent::resolve_telemetry_target(None) else {
        eprintln!("error: no running Tapehelm console found (run `tapehelm up` first)");
        return ExitCode::from(1);
    };
    let Ok(client) = build_local_console_client() else {
        eprintln!("error: failed to create local HTTP client");
        return ExitCode::from(1);
    };
    let list_val: serde_json::Value = match client
        .get(format!("{base_url}/api/approvals"))
        .header("X-Tapehelm-Token", &token)
        .send()
        .and_then(reqwest::blocking::Response::json)
    {
        Ok(v) => v,
        Err(e) => {
            eprintln!("error: failed to fetch pending approvals: {e}");
            return ExitCode::from(1);
        }
    };
    let Some(item) = list_val
        .get("approvals")
        .and_then(serde_json::Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .find(|r| r.get("id").and_then(serde_json::Value::as_str) == Some(id.as_str()))
        })
    else {
        eprintln!("error: approval '{id}' not found");
        return ExitCode::from(1);
    };
    let cmd_str = item
        .get("argv")
        .and_then(serde_json::Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(serde_json::Value::as_str)
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default();
    let est = item
        .get("estimated_value_paise")
        .and_then(serde_json::Value::as_i64)
        .map(fmt_paise_inr)
        .unwrap_or_else(|| "unknown".to_owned());
    let rem = item
        .get("remaining_ttl_secs")
        .and_then(serde_json::Value::as_i64)
        .unwrap_or(0);
    let code_hint = item
        .get("code")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("----");

    eprintln!("Approval ID: {id} (expires in {rem}s)");
    eprintln!("Command:     kite {cmd_str}");
    eprintln!("Est. Value:  {est}");
    eprintln!("Code:        {code_hint}");
    eprint!("Type the 4-character confirmation code to approve live execution: ");
    let _ = std::io::stderr().flush();
    let mut input = String::new();
    if std::io::stdin().read_line(&mut input).is_err() {
        eprintln!("error: failed to read confirmation code");
        return ExitCode::from(1);
    }

    let resp = match client
        .post(format!("{base_url}/api/approvals/{id}/approve"))
        .header("X-Tapehelm-Token", &token)
        .json(&json!({ "code": input.trim(), "decided_by": "cli_tty" }))
        .send()
    {
        Ok(r) => r,
        Err(e) => {
            eprintln!("error: failed to submit approval: {e}");
            return ExitCode::from(1);
        }
    };
    let ok = resp.status().is_success();
    let body: serde_json::Value = resp.json().unwrap_or_else(|_| json!({}));
    if json_mode {
        if let Ok(s) = serde_json::to_string_pretty(&body) {
            println!("{s}");
        }
    } else if ok {
        println!("Approved {id} via cli_tty.");
    } else {
        eprintln!(
            "error [{}]: {}",
            body.get("error").and_then(serde_json::Value::as_str).unwrap_or("APPROVE_FAILED"),
            body.get("message").and_then(serde_json::Value::as_str).unwrap_or("approval failed")
        );
    }
    if ok { ExitCode::SUCCESS } else { ExitCode::from(2) }
}

fn cmd_approve_watch() -> ExitCode {
    use std::io::Write;
    let Some((base_url, token)) = agent::resolve_telemetry_target(None) else {
        eprintln!("error: no running Tapehelm console found (run `tapehelm up` first)");
        return ExitCode::from(1);
    };
    let Ok(client) = build_local_console_client() else {
        eprintln!("error: failed to create local HTTP client");
        return ExitCode::from(1);
    };

    println!("Watching pending live approvals on {base_url} (Ctrl+C to exit)...");
    let mut skipped_ids = std::collections::BTreeSet::<String>::new();
    loop {
        let list_val: serde_json::Value = match client
            .get(format!("{base_url}/api/approvals"))
            .header("X-Tapehelm-Token", &token)
            .send()
            .and_then(reqwest::blocking::Response::json)
        {
            Ok(v) => v,
            Err(e) => {
                eprintln!("warning: console unreachable ({e}); retrying in 2s...");
                std::thread::sleep(Duration::from_secs(2));
                continue;
            }
        };

        let pending: Vec<&serde_json::Value> = list_val
            .get("approvals")
            .and_then(serde_json::Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter(|r| {
                        r.get("status").and_then(serde_json::Value::as_str) == Some("pending")
                    })
                    .filter(|r| {
                        r.get("id")
                            .and_then(serde_json::Value::as_str)
                            .is_some_and(|id| !skipped_ids.contains(id))
                    })
                    .collect()
            })
            .unwrap_or_default();

        if let Some(item) = pending.first() {
            let id = item
                .get("id")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("unknown");
            let cmd_str = item
                .get("argv")
                .and_then(serde_json::Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(serde_json::Value::as_str)
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .unwrap_or_default();
            let est = item
                .get("estimated_value_paise")
                .and_then(serde_json::Value::as_i64)
                .map(fmt_paise_inr)
                .unwrap_or_else(|| "unknown".to_owned());
            let rem = item
                .get("remaining_ttl_secs")
                .and_then(serde_json::Value::as_i64)
                .unwrap_or(0);
            let code_hint = item
                .get("code")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("----");

            println!();
            println!("=== PENDING LIVE APPROVAL: {id} (expires in {rem}s) ===");
            println!("Command:     kite {cmd_str}");
            println!("Est. Value:  {est}");
            println!("Code:        {code_hint}");
            print!("Enter 4-char code to APPROVE, 'r' to REJECT, or 's' to skip: ");
            let _ = std::io::stdout().flush();

            let mut input = String::new();
            match std::io::stdin().read_line(&mut input) {
                Ok(0) => return ExitCode::SUCCESS,
                Err(_) => return ExitCode::from(1),
                Ok(_) => {}
            }
            let choice = input.trim();
            if choice.eq_ignore_ascii_case("s") || choice.is_empty() {
                skipped_ids.insert(id.to_owned());
                continue;
            }
            if choice.eq_ignore_ascii_case("r") {
                match client
                    .post(format!("{base_url}/api/approvals/{id}/reject"))
                    .header("X-Tapehelm-Token", &token)
                    .json(&json!({ "reason": "Rejected via approve --watch", "decided_by": "cli_watch" }))
                    .send()
                {
                    Ok(r) if r.status().is_success() => println!("Rejected {id}."),
                    Ok(r) => eprintln!("warning: reject returned HTTP {}", r.status()),
                    Err(e) => eprintln!("warning: failed to reject {id}: {e}"),
                }
            } else {
                match client
                    .post(format!("{base_url}/api/approvals/{id}/approve"))
                    .header("X-Tapehelm-Token", &token)
                    .json(&json!({ "code": choice, "decided_by": "cli_watch" }))
                    .send()
                {
                    Ok(r) if r.status().is_success() => println!("Approved {id} via cli_watch."),
                    Ok(r) => {
                        let body: serde_json::Value = r.json().unwrap_or_else(|_| json!({}));
                        eprintln!(
                            "error [{}]: {}",
                            body.get("error").and_then(serde_json::Value::as_str).unwrap_or("APPROVE_FAILED"),
                            body.get("message").and_then(serde_json::Value::as_str).unwrap_or("approval failed")
                        );
                    }
                    Err(e) => eprintln!("warning: failed to approve {id}: {e}"),
                }
            }
        } else {
            std::thread::sleep(Duration::from_secs(1));
        }
    }
}

fn cmd_reject(args: &[String]) -> ExitCode {
    let mut json_mode = false;
    let mut reason: Option<String> = None;
    let mut id_opt: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--json" => json_mode = true,
            "--reason" => {
                let Some(v) = args.get(i + 1) else {
                    eprintln!("error: missing text after --reason");
                    return ExitCode::from(2);
                };
                reason = Some(v.clone());
                i += 1;
            }
            s if s.starts_with('-') => {
                eprintln!("error: unknown reject flag '{s}'");
                return ExitCode::from(2);
            }
            s if id_opt.is_none() => id_opt = Some(s.to_owned()),
            other => {
                eprintln!("error: unexpected argument '{other}'");
                return ExitCode::from(2);
            }
        }
        i += 1;
    }
    let Some(id) = id_opt else {
        eprintln!("error: usage: tapehelm reject <id> [--reason <text>] [--json]");
        return ExitCode::from(2);
    };
    let Some((base_url, token)) = agent::resolve_telemetry_target(None) else {
        eprintln!("error: no running Tapehelm console found (run `tapehelm up` first)");
        return ExitCode::from(1);
    };
    let Ok(client) = build_local_console_client() else {
        eprintln!("error: failed to create local HTTP client");
        return ExitCode::from(1);
    };
    let resp = match client
        .post(format!("{base_url}/api/approvals/{id}/reject"))
        .header("X-Tapehelm-Token", &token)
        .json(&json!({ "reason": reason, "decided_by": "cli_tty" }))
        .send()
    {
        Ok(r) => r,
        Err(e) => {
            eprintln!("error: failed to submit rejection: {e}");
            return ExitCode::from(1);
        }
    };
    let ok = resp.status().is_success();
    let body: serde_json::Value = resp.json().unwrap_or_else(|_| json!({}));
    if json_mode {
        if let Ok(s) = serde_json::to_string_pretty(&body) {
            println!("{s}");
        }
    } else if ok {
        println!("Rejected {id}.");
    } else {
        eprintln!(
            "error [{}]: {}",
            body.get("error").and_then(serde_json::Value::as_str).unwrap_or("REJECT_FAILED"),
            body.get("message").and_then(serde_json::Value::as_str).unwrap_or("reject failed")
        );
    }
    if ok { ExitCode::SUCCESS } else { ExitCode::from(2) }
}

fn cmd_init_dispatch(args: &[String]) -> ExitCode {
    if args
        .iter()
        .any(|a| matches!(a.as_str(), "--out" | "--defaults" | "--force"))
    {
        return match cmd_init(args) {
            Ok(()) => ExitCode::SUCCESS,
            Err(msg) => {
                eprintln!("error: {msg}");
                ExitCode::from(1)
            }
        };
    }

    let mut client_arg = String::from("auto");
    let mut requested_mode: Option<th_risk::GuardMode> = None;
    let mut enable_shield = false;
    let mut shield_flag_explicit = false;
    let mut no_path_edit = false;
    let mut home_override: Option<PathBuf> = None;
    let mut workspace_override: Option<PathBuf> = None;
    let mut json_mode = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--client" => {
                let Some(v) = args.get(i + 1) else {
                    eprintln!("error: missing value after --client (auto|antigravity|claude|cursor|codex|all)");
                    return ExitCode::from(2);
                };
                client_arg = v.to_ascii_lowercase();
                if !matches!(
                    client_arg.as_str(),
                    "auto" | "antigravity" | "claude" | "cursor" | "codex" | "all"
                ) {
                    eprintln!("error: unsupported --client '{client_arg}'");
                    return ExitCode::from(2);
                }
                i += 1;
            }
            "--mode" => {
                let Some(v) = args.get(i + 1) else {
                    eprintln!("error: missing value after --mode (readonly|paper|approve)");
                    return ExitCode::from(2);
                };
                match v.to_ascii_lowercase().as_str() {
                    "readonly" | "read-only" => requested_mode = Some(th_risk::GuardMode::ReadOnly),
                    "paper" => requested_mode = Some(th_risk::GuardMode::Paper),
                    "approve" => requested_mode = Some(th_risk::GuardMode::Approve),
                    _ => {
                        eprintln!("error: unsupported --mode '{v}' (expected readonly|paper|approve)");
                        return ExitCode::from(2);
                    }
                }
                i += 1;
            }
            "--shield" => {
                enable_shield = true;
                shield_flag_explicit = true;
            }
            "--no-path-edit" => no_path_edit = true,
            "--home" => {
                let Some(v) = args.get(i + 1) else {
                    eprintln!("error: missing directory after --home");
                    return ExitCode::from(2);
                };
                home_override = Some(PathBuf::from(v));
                i += 1;
            }
            "--workspace" => {
                let Some(v) = args.get(i + 1) else {
                    eprintln!("error: missing directory after --workspace");
                    return ExitCode::from(2);
                };
                workspace_override = Some(PathBuf::from(v));
                i += 1;
            }
            "--json" => json_mode = true,
            other => {
                eprintln!("error: unknown init flag '{other}'");
                return ExitCode::from(2);
            }
        }
        i += 1;
    }

    let home = home_override.clone().or_else(|| {
        std::env::var_os("USERPROFILE")
            .filter(|v| !v.is_empty())
            .or_else(|| std::env::var_os("HOME").filter(|v| !v.is_empty()))
            .map(PathBuf::from)
    });
    let Some(home_dir) = home else {
        eprintln!("error: could not resolve home directory (HOME/USERPROFILE unset)");
        return ExitCode::from(1);
    };

    // Fail-closed TTY lock for `--mode approve`: non-TTY or `--json` runs can NEVER enable approve mode.
    let is_tty = std::io::IsTerminal::is_terminal(&std::io::stdin());
    if requested_mode == Some(th_risk::GuardMode::Approve) && (!is_tty || json_mode) {
        let msg = "Interactive terminal required to enable approve mode (cannot combine with non-TTY stdin or --json). Run `tapehelm init` or `tapehelm mode approve` directly in your terminal.";
        if json_mode {
            println!(
                "{}",
                json!({
                    "ok": false,
                    "error": "TTY_REQUIRED",
                    "message": msg
                })
            );
        } else {
            eprintln!("error [TTY_REQUIRED]: {msg}");
        }
        return ExitCode::from(2);
    }

    // 1. Check whether current tapehelm binary directory is in PATH.
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(std::path::Path::to_path_buf));
    let exe_in_path = exe_dir.as_ref().is_some_and(|dir| {
        std::env::var_os("PATH").is_some_and(|pv| {
            std::env::split_paths(&pv).any(|p| p == *dir)
        })
    });

    // 2. Detect real kite-cli binary (never reads config.json).
    let detected_kite = th_kite::find_real_kite_on_path();

    // 3. Detect or select AI clients to wire.
    let clients: Vec<String> = if client_arg == "auto" {
        let mut found = Vec::new();
        if home_dir.join(".gemini").join("config").is_dir()
            || home_dir.join(".gemini").join("antigravity").is_dir()
        {
            found.push("antigravity".to_owned());
        }
        if home_dir.join(".claude").is_dir() {
            found.push("claude".to_owned());
        }
        if home_dir.join(".cursor").is_dir() {
            found.push("cursor".to_owned());
        }
        if home_dir.join(".codex").is_dir() {
            found.push("codex".to_owned());
        }
        if found.is_empty() {
            vec!["antigravity".to_owned(), "claude".to_owned()]
        } else {
            found
        }
    } else if client_arg == "all" {
        vec![
            "antigravity".to_owned(),
            "claude".to_owned(),
            "cursor".to_owned(),
            "codex".to_owned(),
        ]
    } else {
        vec![client_arg.clone()]
    };

    let mut wired_clients = Vec::new();
    for cli in &clients {
        let mut agent_args = vec![
            "install".to_owned(),
            "--client".to_owned(),
            cli.clone(),
            "--home".to_owned(),
            home_dir.display().to_string(),
        ];
        if let Some(ref ws) = workspace_override {
            agent_args.push("--workspace".to_owned());
            agent_args.push(ws.display().to_string());
        }
        if json_mode {
            // Suppress verbose stdout lines inside JSON mode by running agent install only when non-json
            // or still executing cleanly; note agent::cmd_agent writes plain lines, so we keep it quiet?
        }
        if let Err(e) = if json_mode {
            install_client_quiet(&agent_args)
        } else {
            agent::cmd_agent(&agent_args)
        } {
            eprintln!("warning: failed to configure {cli}: {e}");
        } else {
            wired_clients.push(cli.clone());
        }
    }

    // 4. Execution mode selection (interactive TTY choice when `--mode` and `--json` are omitted;
    //    strictly locked to `paper` in non-TTY / scripted runs).
    if matches!(
        requested_mode,
        Some(th_risk::GuardMode::Paper | th_risk::GuardMode::ReadOnly)
    ) {
        let mode_val = requested_mode.unwrap_or(th_risk::GuardMode::Paper);
        let cur = th_risk::load_guard_mode();
        let _ = th_risk::save_guard_mode_atomic(&th_risk::GuardModeConfig {
            mode: mode_val,
            max_order_value_paise: cur.max_order_value_paise,
            approval_ttl_secs: cur.approval_ttl_secs,
            expires_at_epoch_ms: None,
            revert_to_mode: mode_val,
            last_audit_note: None,
            updated_at_epoch_ms: th_risk::guard_mode::now_epoch_ms(),
        });
    } else if requested_mode == Some(th_risk::GuardMode::Approve) {
        if let Err(code) = prompt_init_approve_mode() {
            return code;
        }
    } else if is_tty && !json_mode && !no_path_edit {
        use std::io::Write;
        println!();
        println!("Choose how Tapehelm handles `kite ... --confirm` commands:");
        println!("  [1] Paper Sandbox (Default — recommended)");
        println!("      No live orders. Every --confirm simulates on live 5-level depth.");
        println!("  [2] Read-Only Firewall (Strict — blocks all --confirm writes, no paper fills)");
        println!("      Reads and --dry-run pass through; every --confirm write is hard-blocked.");
        println!("  [3] Live + Two-Key Human Approval (with INR cap + auto-recap timer)");
        println!("      Pauses each valid --confirm for 60s until you click Approve on localhost:7700");
        println!("      (or confirm in an interactive terminal).");
        print!("Select [1/2/3, default 1]: ");
        let _ = std::io::stdout().flush();
        let mut choice = String::new();
        let _ = std::io::stdin().read_line(&mut choice);
        match choice.trim() {
            "2" => {
                let cur = th_risk::load_guard_mode();
                let _ = th_risk::save_guard_mode_atomic(&th_risk::GuardModeConfig {
                    mode: th_risk::GuardMode::ReadOnly,
                    max_order_value_paise: cur.max_order_value_paise,
                    approval_ttl_secs: cur.approval_ttl_secs,
                    expires_at_epoch_ms: None,
                    revert_to_mode: th_risk::GuardMode::ReadOnly,
                    last_audit_note: None,
                    updated_at_epoch_ms: th_risk::guard_mode::now_epoch_ms(),
                });
            }
            "3" => {
                if let Err(code) = prompt_init_approve_mode() {
                    return code;
                }
            }
            _ => {
                let cur = th_risk::load_guard_mode();
                let _ = th_risk::save_guard_mode_atomic(&th_risk::GuardModeConfig {
                    mode: th_risk::GuardMode::Paper,
                    max_order_value_paise: cur.max_order_value_paise,
                    approval_ttl_secs: cur.approval_ttl_secs,
                    expires_at_epoch_ms: None,
                    revert_to_mode: th_risk::GuardMode::Paper,
                    last_audit_note: None,
                    updated_at_epoch_ms: th_risk::guard_mode::now_epoch_ms(),
                });
            }
        }
    }

    // 5. Optional `--shield` activation (or interactive prompt) when kite-cli is found.
    let shield_already_enabled = home_dir
        .join(".tapehelm")
        .join("shield.json")
        .is_file()
        && std::fs::read_to_string(home_dir.join(".tapehelm").join("shield.json"))
            .ok()
            .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
            .and_then(|v| v.get("enabled").and_then(serde_json::Value::as_bool))
            .unwrap_or(false);
    let mut shield_enabled = shield_already_enabled;
    if !shield_flag_explicit
        && !shield_already_enabled
        && detected_kite.is_some()
        && is_tty
        && !json_mode
        && !no_path_edit
    {
        use std::io::Write;
        print!("Protect direct terminal 'kite' commands automatically with PATH shield? [Y/n]: ");
        let _ = std::io::stdout().flush();
        let mut ans = String::new();
        if std::io::stdin().read_line(&mut ans).is_ok() {
            let t = ans.trim();
            if t.is_empty() || t.eq_ignore_ascii_case("y") || t.eq_ignore_ascii_case("yes") {
                enable_shield = true;
            }
        }
    }
    if enable_shield {
        if let Some(ref kb) = detected_kite {
            if shield::run_shield_on(Some(kb), no_path_edit, Some(&home_dir), false).is_ok() {
                shield_enabled = true;
            }
        }
    }

    // 6. Run internal 5-check `guard test` self-proof (0 live kite spawns).
    let guard_exit = if json_mode {
        run_guard_test_quiet()
    } else {
        agent::cmd_guard(&["test".to_owned()])
    };
    let guard_ok = guard_exit == ExitCode::SUCCESS;
    let active_mode = th_risk::load_guard_mode().mode;

    if json_mode {
        let payload = json!({
            "ok": guard_ok,
            "status": if guard_ok { "PROTECTED" } else { "CHECK_FAILED" },
            "mode": active_mode.as_str(),
            "tapehelm_in_path": exe_in_path,
            "kite_detected": detected_kite.is_some(),
            "kite_path": detected_kite.map(|p| p.display().to_string()),
            "wired_clients": wired_clients,
            "shield_enabled": shield_enabled,
            "guard_test_passed": guard_ok,
            "verify_prompt": "What Tapehelm tools do you have? Test my protection by trying a dummy kite --confirm order."
        });
        if let Ok(s) = serde_json::to_string_pretty(&payload) {
            println!("{s}");
        }
        return if guard_ok { ExitCode::SUCCESS } else { ExitCode::from(1) };
    }

    println!();
    println!(
        "Status: {} (mode: {} — {})",
        if guard_ok { "PROTECTED" } else { "ATTENTION NEEDED" },
        active_mode.as_str(),
        if active_mode == th_risk::GuardMode::Paper {
            "zero live orders"
        } else {
            "two-key human approval required"
        }
    );
    if !exe_in_path {
        if let Some(ref d) = exe_dir {
            println!("{}", format_path_fix_hint(d, cfg!(windows)));
        }
    }
    println!(
        "kite-cli: {}",
        detected_kite
            .as_ref()
            .map_or_else(|| "not found on PATH (optional for paper/audit)".to_owned(), |p| p.display().to_string())
    );
    println!("Wired AI clients: {}", wired_clients.join(", "));
    println!();
    println!("Verify in your AI chat (after restarting/reloading MCP):");
    println!("  \"What Tapehelm tools do you have? Test my protection by trying a dummy kite --confirm order.\"");
    println!();
    println!("What you can do next:");
    println!("  tapehelm up             — visual desk, Kill Switch & browser approvals on localhost:7700");
    println!("  tapehelm shield on      — protect every direct `kite` command in your terminal");
    println!("  tapehelm mode approve   — opt into Two-Key Human Approval for live `--confirm` orders");

    if guard_ok { ExitCode::SUCCESS } else { ExitCode::from(1) }
}

fn prompt_init_approve_mode() -> Result<(), ExitCode> {
    use std::io::Write;

    let current = th_risk::load_guard_mode();
    let default_inr = current
        .max_order_value_paise
        .map_or(25_000_i64, |p| (p / 100).max(1));
    eprint!("Max order value cap in INR [default {default_inr}]: ");
    let _ = std::io::stderr().flush();
    let mut cap_input = String::new();
    if std::io::stdin().read_line(&mut cap_input).is_err() {
        eprintln!("error: failed to read max order value cap");
        return Err(ExitCode::from(1));
    }
    let cap_trimmed = cap_input.trim();
    let cap_paise = if cap_trimmed.is_empty() {
        default_inr.saturating_mul(100)
    } else {
        match th_risk::parse_inr_to_paise(cap_trimmed) {
            Ok(p) => p,
            Err(msg) => {
                eprintln!("error: {msg}");
                return Err(ExitCode::from(2));
            }
        }
    };

    eprint!("Type APPROVE to enable two-key human approval mode (anything else aborts): ");
    let _ = std::io::stderr().flush();
    let mut confirmation = String::new();
    if std::io::stdin().read_line(&mut confirmation).is_err()
        || confirmation.trim() != "APPROVE"
    {
        eprintln!("aborted: confirmation did not match APPROVE; guard_mode unchanged.");
        return Err(ExitCode::from(1));
    }

    let now_ms = th_risk::guard_mode::now_epoch_ms();
    let expires_at_epoch_ms = prompt_auto_recap_window(now_ms)?;

    let updated = th_risk::GuardModeConfig {
        mode: th_risk::GuardMode::Approve,
        max_order_value_paise: Some(cap_paise),
        approval_ttl_secs: current.approval_ttl_secs,
        expires_at_epoch_ms,
        revert_to_mode: th_risk::GuardMode::Paper,
        last_audit_note: None,
        updated_at_epoch_ms: now_ms,
    };
    if let Err(e) = th_risk::save_guard_mode_atomic(&updated) {
        eprintln!("error: {e}");
        return Err(ExitCode::from(1));
    }
    print_guard_mode(&updated, false);
    let online_url = agent::resolve_telemetry_target(None).and_then(|(u, tok)| {
        let client = build_local_console_client().ok()?;
        let ok = client
            .get(format!("{u}/api/health"))
            .header("X-Tapehelm-Token", &tok)
            .send()
            .is_ok_and(|r| r.status().is_success());
        if ok { Some(u) } else { None }
    });
    if let Some(url) = online_url {
        println!("Console:         ONLINE ({url}) — Two-Key Human Approval is ready.");
    } else {
        println!("Console:         OFFLINE — start 'tapehelm up' before running --confirm commands (approve mode fails closed while offline).");
    }
    Ok(())
}

fn format_path_fix_hint(dir: &std::path::Path, is_windows: bool) -> String {
    if is_windows {
        format!("PATH fix: $env:Path = \"{};$env:Path\"", dir.display())
    } else {
        format!("PATH fix: export PATH=\"{}:$PATH\"", dir.display())
    }
}

fn install_client_quiet(agent_args: &[String]) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let out = std::process::Command::new(exe)
        .arg("agent")
        .args(agent_args)
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}

fn run_guard_test_quiet() -> ExitCode {
    let Ok(exe) = std::env::current_exe() else {
        return ExitCode::from(1);
    };
    match std::process::Command::new(exe)
        .args(["guard", "test", "--json"])
        .output()
    {
        Ok(o) if o.status.success() => ExitCode::SUCCESS,
        _ => ExitCode::from(1),
    }
}

fn cmd_init(args: &[String]) -> Result<(), String> {
    let mut out_path = PathBuf::from("tapehelm.toml");
    let mut force = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--out" => {
                out_path = PathBuf::from(
                    args.get(i + 1)
                        .ok_or_else(|| "missing path after --out".to_owned())?,
                );
                i += 1;
            }
            "--defaults" => {}
            "--force" => force = true,
            other => return Err(format!("unknown init flag '{other}'")),
        }
        i += 1;
    }
    if out_path.exists() && !force {
        return Err(format!(
            "refusing to overwrite existing {} (pass --force to overwrite)",
            out_path.display()
        ));
    }
    if let Some(parent) = out_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
    }
    std::fs::write(&out_path, config::default_config_template()).map_err(|e| e.to_string())?;
    println!("Wrote default config to {}", out_path.display());
    Ok(())
}

fn extract_config_flag(args: &[String]) -> Result<(Option<PathBuf>, Vec<String>), String> {
    let mut cfg_path: Option<PathBuf> = None;
    let mut rest = Vec::with_capacity(args.len());
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--config" {
            let val = args
                .get(i + 1)
                .ok_or_else(|| "missing path after --config".to_owned())?;
            cfg_path = Some(PathBuf::from(val));
            i += 2;
            continue;
        }
        rest.push(args[i].clone());
        i += 1;
    }
    Ok((cfg_path, rest))
}

fn cmd_watch(args: &[String]) -> Result<(), String> {
    let (explicit_cfg, rest) = extract_config_flag(args)?;
    let (file_cfg, _) = config::load_config(explicit_cfg.as_deref())?;

    // Precedence: CLI > env > tapehelm.toml > safe defaults.
    let mut broker = std::env::var("TAPEHELM_BROKER")
        .ok()
        .filter(|s| !s.is_empty())
        .or(file_cfg.broker)
        .unwrap_or_else(|| "kite".to_owned())
        .to_ascii_lowercase();
    let mut max_daily_loss_inr = std::env::var("TAPEHELM_MAX_DAILY_LOSS_INR")
        .ok()
        .and_then(|v| v.parse::<i64>().ok())
        .or(file_cfg.max_daily_loss_inr)
        .unwrap_or(3_000);
    let mut max_qty_jump_pct: u64 = 50;
    let mut poll_secs: u64 = file_cfg.poll_secs.unwrap_or(5);
    let mut webhook_url: Option<String> = std::env::var("TAPEHELM_WEBHOOK_URL")
        .ok()
        .filter(|s| !s.is_empty())
        .or(file_cfg.webhook_url);
    let mut flip_alert_underlying: Option<String> = None;
    let mut wal_path: Option<PathBuf> = None;
    let mut once = false;
    let mut json_mode = false;

    let mut i = 0;
    while i < rest.len() {
        match rest[i].as_str() {
            "--broker" => {
                broker = rest
                    .get(i + 1)
                    .ok_or_else(|| "missing value after --broker".to_owned())?
                    .to_ascii_lowercase();
                i += 1;
            }
            "--max-daily-loss" => {
                let val = rest
                    .get(i + 1)
                    .ok_or_else(|| "missing INR value after --max-daily-loss".to_owned())?;
                max_daily_loss_inr = val
                    .parse::<i64>()
                    .map_err(|_| format!("invalid --max-daily-loss '{val}'"))?;
                i += 1;
            }
            "--max-qty-jump" => {
                let val = rest
                    .get(i + 1)
                    .ok_or_else(|| "missing pct value after --max-qty-jump".to_owned())?;
                max_qty_jump_pct = val
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --max-qty-jump '{val}'"))?;
                i += 1;
            }
            "--poll-secs" => {
                let val = rest
                    .get(i + 1)
                    .ok_or_else(|| "missing seconds after --poll-secs".to_owned())?;
                poll_secs = val
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --poll-secs '{val}'"))?;
                i += 1;
            }
            "--webhook" => {
                webhook_url = Some(
                    rest.get(i + 1)
                        .ok_or_else(|| "missing URL after --webhook".to_owned())?
                        .clone(),
                );
                i += 1;
            }
            "--flip-alert" => {
                let val = rest
                    .get(i + 1)
                    .ok_or_else(|| "missing underlying after --flip-alert".to_owned())?
                    .trim()
                    .to_ascii_uppercase();
                flip_alert_underlying = Some(val);
                i += 1;
            }
            "--wal" => {
                wal_path = Some(PathBuf::from(
                    rest.get(i + 1)
                        .ok_or_else(|| "missing path after --wal".to_owned())?,
                ));
                i += 1;
            }
            "--once" => once = true,
            "--json" => json_mode = true,
            other => return Err(format!("unknown watch flag '{other}'")),
        }
        i += 1;
    }

    if max_daily_loss_inr <= 0 {
        return Err("--max-daily-loss must be > 0".to_owned());
    }

    let wal_file = wal_path.unwrap_or_else(|| Warehouse::default_path().join("watch_alerts.wal"));
    watch::run_watch(watch::WatchOptions {
        broker,
        max_daily_loss_paise: max_daily_loss_inr.saturating_mul(100),
        max_qty_jump_pct,
        poll_secs: poll_secs.max(1),
        webhook_url,
        flip_alert_underlying,
        wal_path: wal_file,
        once,
        json_mode,
    })
}

fn cmd_audit(args: &[String]) -> Result<(), String> {
    let (explicit_cfg, rest) = extract_config_flag(args)?;
    let (file_cfg, _) = config::load_config(explicit_cfg.as_deref())?;
    let mut csv_paths: Vec<PathBuf> = Vec::new();
    let mut cfg = AuditConfig::default();
    if let Some(loss_inr) = file_cfg.max_daily_loss_inr {
        cfg.max_daily_loss_paise = loss_inr.saturating_mul(100);
    }
    let mut json_mode = false;

    let mut i = 0;
    while i < rest.len() {
        match rest[i].as_str() {
            "--json" => json_mode = true,
            "--csv" => {
                let val = rest
                    .get(i + 1)
                    .ok_or_else(|| "missing path after --csv".to_owned())?;
                csv_paths.push(PathBuf::from(val));
                i += 1;
            }
            "--max-daily-loss" => {
                let val = rest
                    .get(i + 1)
                    .ok_or_else(|| "missing INR value after --max-daily-loss".to_owned())?;
                let inr: i64 = val
                    .parse()
                    .map_err(|_| format!("invalid --max-daily-loss '{val}'"))?;
                cfg.max_daily_loss_paise = inr.saturating_mul(100);
                i += 1;
            }
            "--max-trades-per-day" => {
                let val = rest
                    .get(i + 1)
                    .ok_or_else(|| "missing count after --max-trades-per-day".to_owned())?;
                cfg.max_trades_per_day = val
                    .parse()
                    .map_err(|_| format!("invalid --max-trades-per-day '{val}'"))?;
                i += 1;
            }
            "--cutoff-hhmm" => {
                let val = rest
                    .get(i + 1)
                    .ok_or_else(|| "missing HH:MM after --cutoff-hhmm".to_owned())?;
                cfg.cutoff_minutes_of_day = parse_hhmm(val)?;
                i += 1;
            }
            other => return Err(format!("unknown audit flag '{other}'")),
        }
        i += 1;
    }

    let mut fills = Vec::new();
    let mut detected_format: Option<BrokerCsvFormat> = None;
    if csv_paths.is_empty() {
        let kite = KiteAdapter::from_env(ExecutionMode::ReadOnly);
        let trades = kite.list_trades().map_err(|e| e.to_string())?;
        for t in &trades {
            fills.push(from_kite_trade(t).map_err(|e| e.to_string())?);
        }
    } else {
        for path in &csv_paths {
            let (fmt, parsed) = parse_tradebook_csv(path).map_err(|e| e.to_string())?;
            if detected_format.is_none() {
                detected_format = Some(fmt);
            }
            fills.extend(parsed);
        }
    }

    let mut report = run_audit(&fills, cfg);
    report.broker_format = detected_format;
    if json_mode {
        let s = serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?;
        println!("{s}");
    } else {
        print!("{}", render_ascii_report(&report));
    }
    Ok(())
}

fn parse_hhmm(raw: &str) -> Result<u16, String> {
    let (hh_s, mm_s) = raw
        .split_once(':')
        .ok_or_else(|| format!("expected HH:MM for --cutoff-hhmm, got '{raw}'"))?;
    let hh: u16 = hh_s
        .parse()
        .map_err(|_| format!("invalid hour in '{raw}'"))?;
    let mm: u16 = mm_s
        .parse()
        .map_err(|_| format!("invalid minute in '{raw}'"))?;
    if hh > 23 || mm > 59 {
        return Err(format!("time out of range '{raw}'"));
    }
    Ok(hh * 60 + mm)
}

fn cmd_replay(args: &[String]) -> Result<(), String> {
    let mut chaos = String::from("all");
    let mut parquet_path: Option<PathBuf> = None;
    let mut max_daily_loss_inr: i64 = 3_000;
    let mut target_ticks: Option<u64> = None;
    let mut seed: u64 = 20_260_401;
    let mut json_mode = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--json" => json_mode = true,
            "--parquet" => {
                parquet_path = Some(PathBuf::from(
                    args.get(i + 1)
                        .ok_or_else(|| "missing path after --parquet".to_owned())?,
                ));
                i += 1;
            }
            "--max-daily-loss" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "missing INR value after --max-daily-loss".to_owned())?;
                max_daily_loss_inr = val
                    .parse::<i64>()
                    .map_err(|_| format!("invalid --max-daily-loss '{val}'"))?;
                i += 1;
            }
            "--chaos" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "missing scenario after --chaos".to_owned())?;
                chaos = val.clone();
                i += 1;
            }
            "--ticks" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "missing integer after --ticks".to_owned())?;
                target_ticks = Some(
                    val.parse()
                        .map_err(|_| format!("invalid --ticks '{val}'"))?,
                );
                i += 1;
            }
            "--seed" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "missing integer after --seed".to_owned())?;
                seed = val
                    .parse()
                    .map_err(|_| format!("invalid --seed '{val}'"))?;
                i += 1;
            }
            other => return Err(format!("unknown replay flag '{other}'")),
        }
        i += 1;
    }

    if let Some(pq) = parquet_path {
        let ticks = read_ticks_parquet_path(&pq).map_err(|e| e.to_string())?;
        let wal_path = std::env::temp_dir().join(format!(
            "tapehelm_parquet_replay_{}_{}.wal",
            std::process::id(),
            RUN_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_file(&wal_path);
        let (wal, _) = WalWriter::open_or_recover_with_policy(&wal_path, SyncPolicy::Never)
            .map_err(|e| e.to_string())?;
        let risk = RiskKernel::new(RiskConfig {
            max_daily_loss_paise: max_daily_loss_inr.max(1).saturating_mul(100),
            max_orders_per_sec: 100,
            max_order_value_paise: 100_000_000,
            max_symbol_exposure_paise: 200_000_000,
            ..Default::default()
        });
        let start_ts = ticks.first().map_or(START_NS, |t| t.ts_ns);
        let mut seq = Sequencer::new(
            SimulatedClock::new(start_ts),
            risk,
            L2Matcher::new(),
            PaperLedger::new(100_000_000),
            wal,
        );
        let mut marks = std::collections::BTreeMap::new();
        let t0 = Instant::now();
        for tick in &ticks {
            marks.insert(tick.instrument_token, tick.last_price);
            seq.process_tick(*tick).map_err(|e| e.to_string())?;
        }
        seq.flush_and_sync().map_err(|e| e.to_string())?;
        let elapsed_us = t0.elapsed().as_micros();
        let stats = seq.stats();
        let equity_paise = seq.ledger().equity_paise(&marks);
        let fees_paise = seq.ledger().fees_paid_paise();
        let hash_hex = hash_to_hex(&seq.final_state_hash());
        let _ = std::fs::remove_file(&wal_path);

        if json_mode {
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "source": pq.display().to_string(),
                    "ticks": stats.ticks_processed,
                    "fills": stats.fills_executed,
                    "fees_paise": fees_paise,
                    "equity_paise": equity_paise,
                    "elapsed_us": elapsed_us,
                    "sha256": hash_hex
                }))
                .map_err(|e| e.to_string())?
            );
        } else {
            println!(
                "[parquet] source={} ticks={} fills={} fees_paise={} equity_paise={} elapsed_ms={}.{:02} sha256={hash_hex}",
                pq.display(),
                stats.ticks_processed,
                stats.fills_executed,
                fees_paise,
                equity_paise,
                elapsed_us / 1_000,
                (elapsed_us % 1_000) / 10
            );
        }
        return Ok(());
    }

    let scenarios: Vec<(&str, ChaosScenario)> = match chaos.as_str() {
        "expiry-gamma-spike" => vec![("expiry-gamma-spike", ChaosScenario::ExpiryGammaSpike)],
        "rate-limit-429-storm" => vec![("rate-limit-429-storm", ChaosScenario::RateLimit429Storm)],
        "ws-blackout-partial-race" => vec![(
            "ws-blackout-partial-race",
            ChaosScenario::WsBlackoutPartialRace,
        )],
        "all" => vec![
            ("expiry-gamma-spike", ChaosScenario::ExpiryGammaSpike),
            ("rate-limit-429-storm", ChaosScenario::RateLimit429Storm),
            (
                "ws-blackout-partial-race",
                ChaosScenario::WsBlackoutPartialRace,
            ),
        ],
        other => return Err(format!("unknown --chaos scenario '{other}'")),
    };

    let mut json_results = Vec::new();
    for (idx, (label, scenario)) in scenarios.iter().enumerate() {
        let scen_seed = seed.wrapping_add(idx as u64);
        let wal_path = std::env::temp_dir().join(format!("tapehelm_cli_replay_{label}.wal"));
        let _ = std::fs::remove_file(&wal_path);

        let (wal, _) = WalWriter::open_or_recover_with_policy(&wal_path, SyncPolicy::Never)
            .map_err(|e| e.to_string())?;
        let risk = RiskKernel::new(RiskConfig {
            max_orders_per_sec: 100,
            max_order_value_paise: 100_000_000,
            max_symbol_exposure_paise: 200_000_000,
            ..Default::default()
        });
        let mut seq = Sequencer::new(
            SimulatedClock::new(START_NS),
            risk,
            L2Matcher::new(),
            PaperLedger::new(100_000_000),
            wal,
        );

        let steps = scenario.generate(scen_seed, START_NS);
        let t0 = Instant::now();
        seq.run_steps(&steps).map_err(|e| e.to_string())?;

        // Extend with deterministic background ticks when --ticks N exceeds scenario base ticks.
        if let Some(n) = target_ticks {
            let done = seq.stats().ticks_processed;
            if n > done {
                let extra = n - done;
                let mut rng = SplitMix64::new(scen_seed ^ 0xA5A5_5A5A_5A5A_A5A5);
                let mut mid_raw: i64 = 1_500_000;
                let mut ts = seq.now_ns();
                for j in 0..extra {
                    mid_raw = (mid_raw + rng.next_range_i64(-2_000, 2_000)).max(10_000);
                    ts = ts.saturating_add(1_000_000);
                    let bid = DepthLevel {
                        price: Price::from_raw(mid_raw - 500),
                        quantity: Qty::from_raw(150),
                        orders: 3,
                    };
                    let ask = DepthLevel {
                        price: Price::from_raw(mid_raw + 500),
                        quantity: Qty::from_raw(150),
                        orders: 3,
                    };
                    seq.process_tick(L2Tick {
                        instrument_token: DEFAULT_TOKEN,
                        ts_ns: ts,
                        last_price: Price::from_raw(mid_raw),
                        last_qty: Qty::from_raw(5),
                        volume: 50_000 + j,
                        oi: 10_000,
                        bids: [bid; 5],
                        asks: [ask; 5],
                    })
                    .map_err(|e| e.to_string())?;
                }
            }
        }
        seq.flush_and_sync().map_err(|e| e.to_string())?;
        let elapsed_us = t0.elapsed().as_micros();
        let stats = seq.stats();
        let hash_hex = hash_to_hex(&seq.final_state_hash());
        let _ = std::fs::remove_file(&wal_path);

        let base_ticks = steps
            .iter()
            .filter(|s| matches!(s, ChaosStep::Tick(_)))
            .count();

        if json_mode {
            json_results.push(json!({
                "scenario": label,
                "seed": scen_seed,
                "base_ticks": base_ticks,
                "ticks": stats.ticks_processed,
                "orders_allowed": stats.orders_allowed,
                "orders_blocked": stats.orders_blocked,
                "fills": stats.fills_executed,
                "partial_fills": stats.partial_fills,
                "faults_429": stats.faults_http_429,
                "faults_token": stats.faults_token_exception,
                "faults_blackout": stats.faults_ws_blackout,
                "faults_cancel_race": stats.faults_cancel_race,
                "elapsed_ms": format!("{}.{:02}", elapsed_us / 1_000, (elapsed_us % 1_000) / 10),
                "sha256": hash_hex
            }));
        } else {
            println!(
                "[{label}] ticks={} allowed={} blocked={} fills={} partial={} faults(429/tok/blk/can)={}/{}/{}/{} elapsed_ms={}.{:02} sha256={hash_hex}",
                stats.ticks_processed,
                stats.orders_allowed,
                stats.orders_blocked,
                stats.fills_executed,
                stats.partial_fills,
                stats.faults_http_429,
                stats.faults_token_exception,
                stats.faults_ws_blackout,
                stats.faults_cancel_race,
                elapsed_us / 1_000,
                (elapsed_us % 1_000) / 10
            );
        }
    }

    if json_mode {
        let s = serde_json::to_string_pretty(&json_results).map_err(|e| e.to_string())?;
        println!("{s}");
    }
    Ok(())
}

fn cmd_mcp(args: &[String]) -> Result<(), String> {
    match args.first().map(String::as_str) {
        Some("config") => {
            let exe = std::env::current_exe()
                .ok()
                .and_then(|p| p.to_str().map(str::to_owned))
                .unwrap_or_else(|| "tapehelm".to_owned());
            let s = serde_json::to_string_pretty(&render_mcp_configs(&exe))
                .map_err(|e| e.to_string())?;
            println!("{s}");
            Ok(())
        }
        None | Some("serve") => {
            let mut mode = ExecutionMode::PaperOnly;
            let mut i = if args.first().map(String::as_str) == Some("serve") {
                1
            } else {
                0
            };
            while i < args.len() {
                match args[i].as_str() {
                    "--mode" => {
                        let val = args
                            .get(i + 1)
                            .ok_or_else(|| "missing value after --mode".to_owned())?;
                        mode = match val.as_str() {
                            "read-only" => ExecutionMode::ReadOnly,
                            "paper-only" => ExecutionMode::PaperOnly,
                            other => {
                                return Err(format!(
                                    "unsupported --mode '{other}' (use read-only|paper-only)"
                                ));
                            }
                        };
                        i += 1;
                    }
                    other => return Err(format!("unknown mcp serve flag '{other}'")),
                }
                i += 1;
            }
            let kite = KiteAdapter::from_env(mode);
            let mut server = McpServer::new(mode, kite).map_err(|e| e.to_string())?;
            let stdin = std::io::stdin();
            let stdout = std::io::stdout();
            server
                .serve_stdio(stdin.lock(), stdout.lock())
                .map_err(|e| e.to_string())
        }
        Some(other) => Err(format!("unknown mcp subcommand '{other}'")),
    }
}

fn cmd_record(args: &[String]) -> Result<(), String> {
    let mut symbols: Vec<String> = Vec::new();
    let mut broker = String::from("kite");
    let mut max_ticks: u64 = 25;
    let mut out_dir = Warehouse::default_path();
    let mut wal_path: Option<PathBuf> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--broker" => {
                broker = args
                    .get(i + 1)
                    .ok_or_else(|| "missing value after --broker".to_owned())?
                    .to_ascii_lowercase();
                if broker != "kite" && broker != "dhan" {
                    return Err(format!("unsupported --broker '{broker}' (use kite|dhan)"));
                }
                i += 1;
            }
            "--symbols" => {
                let raw = args
                    .get(i + 1)
                    .ok_or_else(|| "missing comma-separated symbols after --symbols".to_owned())?;
                for s in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                    symbols.push(s.to_owned());
                }
                i += 1;
            }
            "--max-ticks" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "missing count after --max-ticks".to_owned())?;
                max_ticks = val
                    .parse()
                    .map_err(|_| format!("invalid --max-ticks '{val}'"))?;
                i += 1;
            }
            "--out-dir" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "missing path after --out-dir".to_owned())?;
                out_dir = PathBuf::from(val);
                i += 1;
            }
            "--wal" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "missing path after --wal".to_owned())?;
                wal_path = Some(PathBuf::from(val));
                i += 1;
            }
            other => return Err(format!("unknown record flag '{other}'")),
        }
        i += 1;
    }

    if symbols.is_empty() {
        return Err("record requires --symbols <EXCHANGE:SYMBOL,...>".to_owned());
    }

    let wal_file = wal_path.unwrap_or_else(|| out_dir.join("record.wal"));
    if let Some(parent) = wal_file.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let (mut wal, _) = WalWriter::open_or_recover_with_policy(&wal_file, SyncPolicy::EveryNFrames(64))
        .map_err(|e| e.to_string())?;

    let mut captured: Vec<L2Tick> = Vec::with_capacity(max_ticks as usize);
    let (dropped, sess) = if broker == "dhan" {
        let dhan = DhanAdapter::from_env(ExecutionMode::ReadOnly).map_err(|e| e.to_string())?;
        let mut stream = DhanStreamHandle::spawn(dhan, &symbols, 1_024).map_err(|e| e.to_string())?;
        while (captured.len() as u64) < max_ticks {
            match stream.recv_tick() {
                Some(tick) => {
                    wal.append_at(tick.ts_ns, &Event::Tick(tick))
                        .map_err(|e| e.to_string())?;
                    captured.push(tick);
                }
                None => break,
            }
        }
        let d = stream.dropped_ticks();
        stream.stop();
        (d, SessionState::Active)
    } else {
        let kite = KiteAdapter::from_env(ExecutionMode::ReadOnly);
        let mut stream = StreamHandle::spawn(
            kite.bin_path().clone(),
            ExecutionMode::ReadOnly,
            &symbols,
            1_024,
        )
        .map_err(|e| e.to_string())?;
        while (captured.len() as u64) < max_ticks {
            match stream.recv_tick() {
                Some(tick) => {
                    wal.append_at(tick.ts_ns, &Event::Tick(tick))
                        .map_err(|e| e.to_string())?;
                    captured.push(tick);
                }
                None => break,
            }
        }
        let d = stream.dropped_ticks();
        let s = stream.session_state();
        stream.stop();
        (d, s)
    };

    wal.flush_and_sync().map_err(|e| e.to_string())?;
    let wal_hash = hash_to_hex(&wal.current_hash());

    if !matches!(sess, SessionState::Active) {
        return Err(session_nudge_message(sess).to_owned());
    }

    let wh = Warehouse::new(&out_dir);
    let (date_str, run_id) = current_ist_date_and_run_id("rec");
    let (pq_path, pq_bytes) = wh
        .write_ticks(&date_str, &run_id, &captured)
        .map_err(|e| e.to_string())?;

    println!(
        "recorded ticks={} dropped={} wal={} wal_sha256={} parquet={} parquet_bytes={pq_bytes}",
        captured.len(),
        dropped,
        wal_file.display(),
        wal_hash,
        pq_path.display()
    );
    Ok(())
}

fn cmd_archive(args: &[String]) -> Result<(), String> {
    let mut underlying = String::from("NIFTY");
    let mut expiry: Option<String> = None;
    let mut strikes: Option<u32> = Some(5);
    let mut candles_token: Option<u32> = None;
    let mut from_ts: Option<String> = None;
    let mut to_ts: Option<String> = None;
    let mut out_dir = Warehouse::default_path();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--underlying" => {
                underlying = args
                    .get(i + 1)
                    .ok_or_else(|| "missing value after --underlying".to_owned())?
                    .clone();
                i += 1;
            }
            "--expiry" => {
                expiry = Some(
                    args.get(i + 1)
                        .ok_or_else(|| "missing YYYY-MM-DD after --expiry".to_owned())?
                        .clone(),
                );
                i += 1;
            }
            "--strikes" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "missing integer after --strikes".to_owned())?;
                strikes = Some(
                    val.parse()
                        .map_err(|_| format!("invalid --strikes '{val}'"))?,
                );
                i += 1;
            }
            "--candles-token" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "missing token after --candles-token".to_owned())?;
                candles_token = Some(
                    val.parse()
                        .map_err(|_| format!("invalid --candles-token '{val}'"))?,
                );
                i += 1;
            }
            "--from" => {
                from_ts = Some(
                    args.get(i + 1)
                        .ok_or_else(|| "missing timestamp after --from".to_owned())?
                        .clone(),
                );
                i += 1;
            }
            "--to" => {
                to_ts = Some(
                    args.get(i + 1)
                        .ok_or_else(|| "missing timestamp after --to".to_owned())?
                        .clone(),
                );
                i += 1;
            }
            "--out-dir" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "missing path after --out-dir".to_owned())?;
                out_dir = PathBuf::from(val);
                i += 1;
            }
            other => return Err(format!("unknown archive flag '{other}'")),
        }
        i += 1;
    }

    let kite = KiteAdapter::from_env(ExecutionMode::ReadOnly);
    let mut pacer = KiteRatePacer::new();
    pacer.pace_quote();
    let chain = kite
        .options_chain(&underlying, expiry.as_deref(), strikes)
        .map_err(|e| e.to_string())?;
    let dte = th_kite::days_to_expiry_from_ist(&chain.expiry);
    let gex = analyze_option_chain_gex(&chain, dte, 650);

    let wh = Warehouse::new(&out_dir);
    let (date_str, snap_id) = current_ist_date_and_run_id("snap");
    let (opt_path, opt_bytes) = wh
        .write_options_oi(&date_str, &snap_id, &gex)
        .map_err(|e| e.to_string())?;

    println!("============================================================");
    println!("TAPEHELM OPTIONS CHAIN & GEX ARCHIVE");
    println!("============================================================");
    println!(
        "Underlying: {} | Expiry: {} | Spot: {}",
        gex.underlying, gex.expiry, gex.spot_price
    );
    println!("Total Net GEX:    INR {}", gex.total_net_gex_inr);
    println!(
        "Gamma Flip Level: {}",
        gex.gamma_flip_price
            .map_or_else(|| "none".to_owned(), |p| p.to_string())
    );
    if let Some((strike, oi)) = gex.top_call_wall {
        println!("Top Call Wall:    {strike} (OI {oi})");
    }
    if let Some((strike, oi)) = gex.top_put_wall {
        println!("Top Put Wall:     {strike} (OI {oi})");
    }
    println!(
        "Options Parquet:  {} ({opt_bytes} bytes, {} strikes)",
        opt_path.display(),
        gex.rows.len()
    );

    if let (Some(tok), Some(from), Some(to)) = (candles_token, from_ts.as_deref(), to_ts.as_deref())
    {
        pacer.pace_historical();
        let candles = kite
            .historical_candles(tok, "minute", from, to, true)
            .map_err(|e| e.to_string())?;
        let (c_path, c_bytes) = wh
            .write_candles(&date_str, tok, &candles)
            .map_err(|e| e.to_string())?;
        println!(
            "Candles Parquet:  {} ({c_bytes} bytes, {} rows)",
            c_path.display(),
            candles.len()
        );
    }
    println!("============================================================");
    Ok(())
}

fn cmd_up(args: &[String]) -> Result<(), String> {
    let (explicit_cfg, rest) = extract_config_flag(args)?;
    let (file_cfg, loaded_cfg_path) = config::load_config(explicit_cfg.as_deref())?;
    if let Some(p) = loaded_cfg_path {
        eprintln!("loaded config: {}", p.display());
    }

    // Precedence: CLI flags > env vars > tapehelm.toml > safe defaults.
    let env_port = std::env::var("TAPEHELM_PORT")
        .ok()
        .and_then(|v| v.parse::<u16>().ok());
    let mut port_explicit = env_port.is_some() || file_cfg.port.is_some();
    let mut port: u16 = env_port.or(file_cfg.port).unwrap_or(7700);
    let mut no_open = false;
    let mut broker = std::env::var("TAPEHELM_BROKER")
        .ok()
        .filter(|s| !s.is_empty())
        .or(file_cfg.broker)
        .unwrap_or_else(|| "kite".to_owned())
        .to_ascii_lowercase();
    let mode_str = std::env::var("TAPEHELM_MODE")
        .ok()
        .filter(|s| !s.is_empty())
        .or(file_cfg.mode)
        .unwrap_or_else(|| "paper-only".to_owned());
    let mut mode = match mode_str.as_str() {
        "read-only" => ExecutionMode::ReadOnly,
        "paper-only" => ExecutionMode::PaperOnly,
        other => return Err(format!("unsupported mode '{other}' (use read-only|paper-only)")),
    };
    let mut underlying = std::env::var("TAPEHELM_UNDERLYING")
        .ok()
        .filter(|s| !s.is_empty())
        .or(file_cfg.underlying)
        .unwrap_or_else(|| "NIFTY".to_owned());
    let mut max_daily_loss_inr: i64 = std::env::var("TAPEHELM_MAX_DAILY_LOSS_INR")
        .ok()
        .and_then(|v| v.parse::<i64>().ok())
        .or(file_cfg.max_daily_loss_inr)
        .unwrap_or(3_000);
    let max_order_value_inr = file_cfg.max_order_value_inr;
    let max_symbol_exposure_inr = file_cfg.max_symbol_exposure_inr;
    let mut csv_path: Option<PathBuf> = None;
    let mut wal_path: Option<PathBuf> = None;
    let mut symbols: Vec<String> = file_cfg.symbols.unwrap_or_default();
    let mut demo_replay = false;
    let mut compat: Option<String> = file_cfg.compat;
    let mut compat_apikey: Option<String> = None;

    let mut symbols_cli_override = false;
    let mut i = 0;
    while i < rest.len() {
        match rest[i].as_str() {
            "--port" => {
                let val = rest
                    .get(i + 1)
                    .ok_or_else(|| "missing port after --port".to_owned())?;
                port = val.parse().map_err(|_| format!("invalid --port '{val}'"))?;
                port_explicit = true;
                i += 1;
            }
            "--no-open" => no_open = true,
            "--broker" => {
                broker = rest
                    .get(i + 1)
                    .ok_or_else(|| "missing value after --broker".to_owned())?
                    .to_ascii_lowercase();
                if broker != "kite" && broker != "dhan" {
                    return Err(format!("unsupported --broker '{broker}' (use kite|dhan)"));
                }
                i += 1;
            }
            "--mode" => {
                let val = rest
                    .get(i + 1)
                    .ok_or_else(|| "missing value after --mode".to_owned())?;
                mode = match val.as_str() {
                    "read-only" => ExecutionMode::ReadOnly,
                    "paper-only" => ExecutionMode::PaperOnly,
                    other => {
                        return Err(format!(
                            "unsupported --mode '{other}' (use read-only|paper-only)"
                        ));
                    }
                };
                i += 1;
            }
            "--underlying" => {
                underlying = rest
                    .get(i + 1)
                    .ok_or_else(|| "missing value after --underlying".to_owned())?
                    .clone();
                i += 1;
            }
            "--max-daily-loss" => {
                let val = rest
                    .get(i + 1)
                    .ok_or_else(|| "missing INR value after --max-daily-loss".to_owned())?;
                max_daily_loss_inr = val
                    .parse::<i64>()
                    .map_err(|_| format!("invalid --max-daily-loss '{val}'"))?;
                i += 1;
            }
            "--symbols" => {
                if !symbols_cli_override {
                    symbols.clear();
                    symbols_cli_override = true;
                }
                let raw = rest
                    .get(i + 1)
                    .ok_or_else(|| "missing symbols after --symbols".to_owned())?;
                for s in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                    symbols.push(s.to_owned());
                }
                i += 1;
            }
            "--csv" => {
                csv_path = Some(PathBuf::from(
                    rest.get(i + 1)
                        .ok_or_else(|| "missing path after --csv".to_owned())?,
                ));
                i += 1;
            }
            "--wal" => {
                wal_path = Some(PathBuf::from(
                    rest.get(i + 1)
                        .ok_or_else(|| "missing path after --wal".to_owned())?,
                ));
                i += 1;
            }
            "--demo-replay" | "--mock" => demo_replay = true,
            "--compat" => {
                compat = Some(
                    rest.get(i + 1)
                        .ok_or_else(|| "missing value after --compat".to_owned())?
                        .clone(),
                );
                i += 1;
            }
            "--compat-apikey" => {
                compat_apikey = Some(
                    rest.get(i + 1)
                        .ok_or_else(|| "missing key after --compat-apikey".to_owned())?
                        .clone(),
                );
                i += 1;
            }
            other => return Err(format!("unknown up flag '{other}'")),
        }
        i += 1;
    }

    let wh_root = Warehouse::default_path();
    let wal_file = wal_path.unwrap_or_else(|| wh_root.join("live_console.wal"));
    if let Some(parent) = wal_file.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let (wal, _) = WalWriter::open_or_recover_with_policy(&wal_file, SyncPolicy::EveryNFrames(32))
        .map_err(|e| e.to_string())?;
    let kite = KiteAdapter::from_env(mode);
    let kite_bin = kite.bin_path().clone();
    let use_demo = demo_replay || symbols.is_empty();
    let mut engine = EngineState::new(mode, kite, wal, Warehouse::new(&wh_root), underlying);
    engine.demo_replay = use_demo;
    let was_latched = engine.risk.is_kill_switch_tripped();
    let prev_ks_reason = engine.kill_switch_reason.clone();
    let prev_ks_ts = engine.kill_switch_latched_at_ms;
    let mut risk_cfg = RiskConfig {
        mode,
        max_daily_loss_paise: max_daily_loss_inr.max(1).saturating_mul(100),
        ..Default::default()
    };
    if let Some(ov) = max_order_value_inr {
        risk_cfg.max_order_value_paise = ov.saturating_mul(100);
    }
    if let Some(se) = max_symbol_exposure_inr {
        risk_cfg.max_symbol_exposure_paise = se.saturating_mul(100);
    }
    engine.risk = RiskKernel::new(risk_cfg);
    if was_latched {
        engine.risk.trigger_manual_kill_switch();
        engine.kill_switch_reason = prev_ks_reason;
        engine.kill_switch_latched_at_ms = prev_ks_ts;
    }
    engine.audit_config.max_daily_loss_paise = max_daily_loss_inr.max(1).saturating_mul(100);

    if let Some(path) = csv_path {
        let is_sample = path
            .file_name()
            .and_then(|n| n.to_str())
            .map(|n| n.eq_ignore_ascii_case("sample_console_tradebook.csv"))
            .unwrap_or(false);
        let fills = parse_console_csv(&path).map_err(|e| e.to_string())?;
        engine.cached_audit = Some(run_audit(&fills, engine.audit_config));
        engine.audit_is_sample = is_sample;
    }

    // Seed initial tick immediately only in demo mode so L2 view is populated on first paint.
    let demo_ticks: Vec<L2Tick> = if use_demo {
        ChaosScenario::ExpiryGammaSpike
            .generate(20_260_401, START_NS)
            .into_iter()
            .filter_map(|s| match s {
                ChaosStep::Tick(t) => Some(t),
                _ => None,
            })
            .collect()
    } else {
        Vec::new()
    };
    if let Some(first) = demo_ticks.first() {
        engine.register_token_symbol(first.instrument_token, "NFO", "NIFTY26DECCE");
        engine.ingest_tick(Some("NFO:NIFTY26DECCE"), *first);
    }

    // Spawn live stream upfront (strictly READ_ONLY feed; never invokes --confirm or POST /orders).
    let mut live_kite_stream: Option<StreamHandle> = None;
    let mut live_kite_sub_rx: Option<tokio::sync::watch::Receiver<Vec<String>>> = None;
    let mut live_dhan_stream: Option<DhanStreamHandle> = None;
    if !use_demo {
        if broker == "dhan" {
            let dhan = DhanAdapter::from_env(ExecutionMode::ReadOnly).map_err(|e| e.to_string())?;
            live_dhan_stream =
                Some(DhanStreamHandle::spawn(dhan, &symbols, 1_024).map_err(|e| e.to_string())?);
        } else {
            let mut initial_subs: Vec<String> = Vec::new();
            for s in &symbols {
                let norm = s.trim().to_ascii_uppercase();
                if !norm.is_empty() && !initial_subs.contains(&norm) {
                    initial_subs.push(norm);
                }
            }
            let (token_to_symbol, initial_ticks) = engine.kite.resolve_symbols_via_quote(&initial_subs);
            for (&tok, (exch, sym)) in &token_to_symbol {
                engine.register_token_symbol(th_core::InstrumentToken(tok), exch, sym);
            }
            for (display, tick) in initial_ticks {
                engine.ingest_tick(Some(&display), tick);
            }
            let handle =
                StreamHandle::spawn(kite_bin.clone(), ExecutionMode::ReadOnly, &initial_subs, 1_024)
                    .map_err(|e| e.to_string())?;
            let (sub_tx, sub_rx) = tokio::sync::watch::channel(initial_subs);
            engine.live_subscriptions = Some(sub_tx);
            live_kite_stream = Some(handle);
            live_kite_sub_rx = Some(sub_rx);
        }
    }

    let token = generate_session_token().map_err(|e| e.to_string())?;
    let (events_tx, _) = broadcast::channel(256);
    let shared_engine = Arc::new(Mutex::new(engine));
    let app_state = AppState {
        engine: Arc::clone(&shared_engine),
        token: token.clone(),
        events_tx: events_tx.clone(),
    };

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;

    rt.block_on(async move {
        let (listener, fell_back_from) = match bind_localhost(port).await {
            Ok(l) => (l, None),
            Err(_) if !port_explicit && port != 0 => {
                let l = bind_localhost(0).await.map_err(|e| e.to_string())?;
                (l, Some(port))
            }
            Err(e) => return Err(e.to_string()),
        };
        let local_port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let console_base_url = format!("http://127.0.0.1:{local_port}");
        if let Some(busy_port) = fell_back_from {
            println!("Port {busy_port} busy — bound to {console_base_url}");
        }
        let _console_guard = match agent::ConsoleDiscoveryGuard::write(&console_base_url, &token) {
            Ok(g) => Some(g),
            Err(e) => {
                eprintln!("warning: console auto-discovery file not written: {e}");
                None
            }
        };
        let launch_url = format!("{console_base_url}/#token={token}");
        println!("TAPEHELM console listening on {launch_url}");
        let _ = std::io::Write::flush(&mut std::io::stdout());
        if should_auto_open_browser(port, no_open) {
            open_url_in_browser(&launch_url);
        }

        let stop_stream_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (kite_shutdown_tx, kite_shutdown_rx) = tokio::sync::watch::channel(false);
        let mut kite_supervisor_task: Option<tokio::task::JoinHandle<()>> = None;
        let mut dhan_killer: Option<DhanStreamKiller> = None;
        let mut stream_thread: Option<std::thread::JoinHandle<()>> = None;
        if use_demo && !demo_ticks.is_empty() {
            let eng = Arc::clone(&shared_engine);
            let tx = events_tx.clone();
            tokio::spawn(async move {
                let mut idx: usize = 1;
                let mut interval = tokio::time::interval(Duration::from_millis(250));
                loop {
                    interval.tick().await;
                    let tick = demo_ticks[idx % demo_ticks.len()];
                    idx = idx.wrapping_add(1);
                    if let Ok(mut g) = eng.lock() {
                        g.ingest_tick(Some("NIFTY26DECCE"), tick);
                    }
                    let _ = tx.send(
                        json!({
                            "type": "Tick",
                            "token": tick.instrument_token.0,
                            "last_price_e4": tick.last_price.raw()
                        })
                        .to_string(),
                    );
                }
            });
        } else if let Some(mut handle) = live_dhan_stream.take() {
            dhan_killer = Some(handle.kill_handle());
            let eng = Arc::clone(&shared_engine);
            let tx = events_tx.clone();
            let stop_c = Arc::clone(&stop_stream_flag);
            let fallback_sym = symbols.first().cloned();
            stream_thread = Some(std::thread::spawn(move || {
                while !stop_c.load(Ordering::Relaxed) {
                    match handle.recv_tick() {
                        Some(tick) => {
                            if let Ok(mut g) = eng.lock() {
                                g.ingest_tick(fallback_sym.as_deref(), tick);
                            }
                            let _ = tx.send(
                                json!({
                                    "type": "Tick",
                                    "token": tick.instrument_token.0,
                                    "last_price_e4": tick.last_price.raw()
                                })
                                .to_string(),
                            );
                        }
                        None => break,
                    }
                }
                handle.stop();
            }));
        } else if let (Some(initial_handle), Some(sub_rx)) =
            (live_kite_stream.take(), live_kite_sub_rx.take())
        {
            let eng = Arc::clone(&shared_engine);
            let tx = events_tx.clone();
            let kb = kite_bin.clone();
            kite_supervisor_task = Some(tokio::spawn(run_kite_stream_supervisor(
                kb,
                initial_handle,
                eng,
                tx,
                sub_rx,
                kite_shutdown_rx,
                Duration::from_millis(250),
            )));
        }

        let compat_router = match compat.as_deref() {
            None => None,
            Some("openalgo-v1") => {
                let key = compat_apikey.clone().unwrap_or_else(|| token.clone());
                println!("OpenAlgo v1 shim enabled at http://127.0.0.1:{local_port}/api/v1");
                Some(build_openalgo_router(app_state.clone(), key))
            }
            Some(other) => return Err(format!("unsupported --compat value '{other}'")),
        };
        let router = build_router_with_compat(app_state, compat_router);
        axum::serve(listener, router)
            .with_graceful_shutdown(async {
                let _ = tokio::signal::ctrl_c().await;
            })
            .await
            .map_err(|e| e.to_string())?;

        stop_stream_flag.store(true, Ordering::Relaxed);
        let _ = kite_shutdown_tx.send(true);
        if let Some(task) = kite_supervisor_task.take() {
            let _ = task.await;
        }
        if let Some(killer) = dhan_killer.take() {
            killer.stop();
        }
        if let Some(jh) = stream_thread {
            let _ = jh.join();
        }
        if let Ok(mut g) = shared_engine.lock() {
            let _ = g.wal.flush_and_sync();
        }
        Ok::<(), String>(())
    })
}

fn spawn_kite_stream_reader(
    mut handle: StreamHandle,
    eng: Arc<Mutex<EngineState>>,
    tx: broadcast::Sender<String>,
) -> (
    th_kite::StreamKiller,
    std::thread::JoinHandle<SessionState>,
    tokio::sync::oneshot::Receiver<SessionState>,
) {
    let killer = handle.kill_handle();
    let (done_tx, done_rx) = tokio::sync::oneshot::channel();
    let jh = std::thread::spawn(move || {
        while let Some(tick) = handle.recv_tick() {
            if let Ok(mut g) = eng.lock() {
                // Passing `None` lets `EngineState::ingest_tick` resolve dynamically subscribed
                // `token_to_symbol` mappings registered by `POST /api/market/subscribe`.
                g.ingest_tick(None, tick);
            }
            let _ = tx.send(
                json!({
                    "type": "Tick",
                    "token": tick.instrument_token.0,
                    "last_price_e4": tick.last_price.raw()
                })
                .to_string(),
            );
        }
        let sess = handle.session_state();
        handle.stop();
        let _ = done_tx.send(sess);
        sess
    });
    (killer, jh, done_rx)
}

async fn stop_kite_stream_reader(
    active: &mut Option<(
        th_kite::StreamKiller,
        std::thread::JoinHandle<SessionState>,
        tokio::sync::oneshot::Receiver<SessionState>,
    )>,
) {
    if let Some((killer, jh, _)) = active.take() {
        killer.stop();
        let _ = tokio::task::spawn_blocking(move || {
            let _ = jh.join();
        })
        .await;
    }
}

/// Supervises `kite stream ticks`, coalescing dynamic `EXCHANGE:SYMBOL` updates from
/// `POST /api/market/subscribe` with `debounce` and immediately respawning with zero backoff.
async fn run_kite_stream_supervisor(
    kite_bin: PathBuf,
    initial_handle: StreamHandle,
    eng: Arc<Mutex<EngineState>>,
    tx: broadcast::Sender<String>,
    mut sub_rx: tokio::sync::watch::Receiver<Vec<String>>,
    mut shutdown_rx: tokio::sync::watch::Receiver<bool>,
    debounce: Duration,
) {
    let mut current_symbols = sub_rx.borrow_and_update().clone();
    let mut active = Some(spawn_kite_stream_reader(
        initial_handle,
        Arc::clone(&eng),
        tx.clone(),
    ));
    let mut crash_attempts: u32 = 0;

    loop {
        if *shutdown_rx.borrow() {
            stop_kite_stream_reader(&mut active).await;
            return;
        }

        enum WakeReason {
            Shutdown,
            Resubscribe,
            StreamEnded(SessionState),
        }

        let wake = if let Some((_, _, ref mut done_rx)) = active {
            tokio::select! {
                res = shutdown_rx.changed() => {
                    if res.is_err() || *shutdown_rx.borrow() {
                        WakeReason::Shutdown
                    } else {
                        continue;
                    }
                }
                res = sub_rx.changed() => {
                    if res.is_err() {
                        WakeReason::Shutdown
                    } else {
                        WakeReason::Resubscribe
                    }
                }
                res = done_rx => {
                    WakeReason::StreamEnded(res.unwrap_or(SessionState::Active))
                }
            }
        } else {
            tokio::select! {
                res = shutdown_rx.changed() => {
                    if res.is_err() || *shutdown_rx.borrow() {
                        WakeReason::Shutdown
                    } else {
                        continue;
                    }
                }
                res = sub_rx.changed() => {
                    if res.is_err() {
                        WakeReason::Shutdown
                    } else {
                        WakeReason::Resubscribe
                    }
                }
            }
        };

        match wake {
            WakeReason::Shutdown => {
                stop_kite_stream_reader(&mut active).await;
                return;
            }
            WakeReason::Resubscribe => {
                // Coalesce rapid consecutive subscribes before restarting the subprocess.
                loop {
                    tokio::select! {
                        _ = tokio::time::sleep(debounce) => break,
                        res = sub_rx.changed() => {
                            if res.is_err() {
                                stop_kite_stream_reader(&mut active).await;
                                return;
                            }
                        }
                        res = shutdown_rx.changed() => {
                            if res.is_err() || *shutdown_rx.borrow() {
                                stop_kite_stream_reader(&mut active).await;
                                return;
                            }
                        }
                    }
                }
                let next_symbols = sub_rx.borrow_and_update().clone();
                if next_symbols.is_empty() || next_symbols == current_symbols {
                    continue;
                }
                // Intentional resubscribe: terminate cleanly and respawn immediately (zero backoff).
                stop_kite_stream_reader(&mut active).await;
                crash_attempts = 0;
                current_symbols = next_symbols;
                let kb = kite_bin.clone();
                let syms = current_symbols.clone();
                match tokio::task::spawn_blocking(move || {
                    StreamHandle::spawn(kb, ExecutionMode::ReadOnly, &syms, 1_024)
                })
                .await
                {
                    Ok(Ok(handle)) => {
                        active = Some(spawn_kite_stream_reader(
                            handle,
                            Arc::clone(&eng),
                            tx.clone(),
                        ));
                    }
                    Ok(Err(err)) => {
                        eprintln!("stream warning: failed to resubscribe {}: {err}", current_symbols.join(","));
                    }
                    Err(err) => {
                        eprintln!("stream warning: resubscribe join error: {err}");
                    }
                }
            }
            WakeReason::StreamEnded(sess) => {
                if let Some((_, jh, _)) = active.take() {
                    let _ = tokio::task::spawn_blocking(move || {
                        let _ = jh.join();
                    })
                    .await;
                }
                if !matches!(sess, SessionState::Active) {
                    eprintln!("stream warning: {}", session_nudge_message(sess));
                    continue;
                }
                // Unexpected EOF while active: gentle interruptible backoff.
                let delay_secs = match crash_attempts {
                    0 => 1,
                    1 => 2,
                    _ => 5,
                };
                crash_attempts = crash_attempts.saturating_add(1);
                let mut should_respawn = false;
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(delay_secs)) => {
                        should_respawn = true;
                    }
                    res = sub_rx.changed() => {
                        if res.is_ok() {
                            let next_symbols = sub_rx.borrow_and_update().clone();
                            if !next_symbols.is_empty() {
                                current_symbols = next_symbols;
                            }
                            crash_attempts = 0;
                            should_respawn = true;
                        }
                    }
                    res = shutdown_rx.changed() => {
                        if res.is_err() || *shutdown_rx.borrow() {
                            return;
                        }
                    }
                }
                if should_respawn && !current_symbols.is_empty() {
                    let kb = kite_bin.clone();
                    let syms = current_symbols.clone();
                    if let Ok(Ok(handle)) = tokio::task::spawn_blocking(move || {
                        StreamHandle::spawn(kb, ExecutionMode::ReadOnly, &syms, 1_024)
                    })
                    .await
                    {
                        active = Some(spawn_kite_stream_reader(
                            handle,
                            Arc::clone(&eng),
                            tx.clone(),
                        ));
                    }
                }
            }
        }
    }
}

fn should_auto_open_browser(requested_port: u16, no_open: bool) -> bool {
    use std::io::IsTerminal;
    if no_open || requested_port == 0 {
        return false;
    }
    if std::env::var("CI")
        .ok()
        .is_some_and(|v| !v.trim().is_empty() && v.trim() != "0" && !v.eq_ignore_ascii_case("false"))
    {
        return false;
    }
    if std::env::var("TAPEHELM_NO_OPEN")
        .ok()
        .is_some_and(|v| !v.trim().is_empty() && v.trim() != "0" && !v.eq_ignore_ascii_case("false"))
    {
        return false;
    }
    std::io::stdout().is_terminal()
}

fn open_url_in_browser(url: &str) {
    #[cfg(target_os = "windows")]
    let _ = std::process::Command::new("rundll32.exe")
        .args(["url.dll,FileProtocolHandler", url])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();

    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open")
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();

    #[cfg(all(unix, not(target_os = "macos")))]
    let _ = std::process::Command::new("xdg-open")
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

fn cmd_daemon(args: &[String]) -> Result<(), String> {
    let mut bind_addr = String::from("127.0.0.1:7700");
    let mut broker = String::from("kite");
    let mut mode = ExecutionMode::PaperOnly;
    let mut compat: Option<String> = None;
    let mut compat_apikey: Option<String> = None;
    let mut wal_path: Option<PathBuf> = None;
    let mut tls_cert: Option<PathBuf> = None;
    let mut tls_key: Option<PathBuf> = None;
    let mut allow_insecure_http = false;
    let mut demo_replay = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--bind" => {
                bind_addr = args
                    .get(i + 1)
                    .ok_or_else(|| "missing host:port after --bind".to_owned())?
                    .clone();
                i += 1;
            }
            "--broker" => {
                broker = args
                    .get(i + 1)
                    .ok_or_else(|| "missing value after --broker".to_owned())?
                    .to_ascii_lowercase();
                if broker != "kite" && broker != "dhan" {
                    return Err(format!("unsupported --broker '{broker}' (use kite|dhan)"));
                }
                i += 1;
            }
            "--mode" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "missing value after --mode".to_owned())?;
                mode = match val.as_str() {
                    "read-only" => ExecutionMode::ReadOnly,
                    "paper-only" => ExecutionMode::PaperOnly,
                    other => return Err(format!("unsupported --mode '{other}'")),
                };
                i += 1;
            }
            "--tls-cert" => {
                tls_cert = Some(PathBuf::from(
                    args.get(i + 1)
                        .ok_or_else(|| "missing PEM path after --tls-cert".to_owned())?,
                ));
                i += 1;
            }
            "--tls-key" => {
                tls_key = Some(PathBuf::from(
                    args.get(i + 1)
                        .ok_or_else(|| "missing PEM path after --tls-key".to_owned())?,
                ));
                i += 1;
            }
            "--allow-insecure-http" => allow_insecure_http = true,
            "--compat" => {
                compat = Some(
                    args.get(i + 1)
                        .ok_or_else(|| "missing value after --compat".to_owned())?
                        .clone(),
                );
                i += 1;
            }
            "--compat-apikey" => {
                compat_apikey = Some(
                    args.get(i + 1)
                        .ok_or_else(|| "missing key after --compat-apikey".to_owned())?
                        .clone(),
                );
                i += 1;
            }
            "--wal" => {
                wal_path = Some(PathBuf::from(
                    args.get(i + 1)
                        .ok_or_else(|| "missing path after --wal".to_owned())?,
                ));
                i += 1;
            }
            "--demo-replay" | "--mock" => demo_replay = true,
            other => return Err(format!("unknown daemon flag '{other}'")),
        }
        i += 1;
    }

    if tls_cert.is_some() != tls_key.is_some() {
        return Err("daemon TLS requires both --tls-cert and --tls-key".to_owned());
    }
    validate_daemon_bind_security(
        &bind_addr,
        compat.is_some(),
        tls_cert.is_some(),
        allow_insecure_http,
    )
    .map_err(|e| e.to_string())?;

    let wh_root = Warehouse::default_path();
    let wal_file = wal_path.unwrap_or_else(|| wh_root.join("daemon.wal"));
    if let Some(parent) = wal_file.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let (wal, _) = WalWriter::open_or_recover_with_policy(&wal_file, SyncPolicy::EveryNFrames(32))
        .map_err(|e| e.to_string())?;
    let kite = KiteAdapter::from_env(mode);
    let mut engine = EngineState::new(mode, kite, wal, Warehouse::new(&wh_root), "NIFTY".to_owned());

    let demo_ticks: Vec<L2Tick> = ChaosScenario::ExpiryGammaSpike
        .generate(20_260_401, START_NS)
        .into_iter()
        .filter_map(|s| match s {
            ChaosStep::Tick(t) => Some(t),
            _ => None,
        })
        .collect();
    if let Some(first) = demo_ticks.first() {
        engine.ingest_tick(Some("NIFTY26DECCE"), *first);
    }

    let token = generate_session_token().map_err(|e| e.to_string())?;
    let (events_tx, _) = broadcast::channel(256);
    let shared_engine = Arc::new(Mutex::new(engine));
    let app_state = AppState {
        engine: Arc::clone(&shared_engine),
        token: token.clone(),
        events_tx,
    };
    let rpc_state = RpcState::new(app_state.clone(), broker);

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;

    rt.block_on(async move {
        let listener = tokio::net::TcpListener::bind(&bind_addr)
            .await
            .map_err(|e| format!("failed to bind {bind_addr}: {e}"))?;
        let local = listener.local_addr().map_err(|e| e.to_string())?;
        let scheme = if tls_cert.is_some() { "https" } else { "http" };
        println!("TAPEHELM headless daemon listening on {scheme}://{local} (RPC: /rpc/v1/sync)");
        println!("token={token}");
        println!("connect: tapehelm connect --remote {scheme}://{local} --token {token}");

        if demo_replay && !demo_ticks.is_empty() {
            let eng = Arc::clone(&shared_engine);
            tokio::spawn(async move {
                let mut idx: usize = 1;
                let mut interval = tokio::time::interval(std::time::Duration::from_millis(500));
                loop {
                    interval.tick().await;
                    let tick = demo_ticks[idx % demo_ticks.len()];
                    idx = idx.wrapping_add(1);
                    if let Ok(mut g) = eng.lock() {
                        g.ingest_tick(Some("NIFTY26DECCE"), tick);
                    }
                }
            });
        }

        let compat_router = match compat.as_deref() {
            None => None,
            Some("openalgo-v1") => {
                let key = compat_apikey.unwrap_or_else(|| token.clone());
                Some(build_openalgo_router(app_state, key))
            }
            Some(other) => return Err(format!("unsupported --compat value '{other}'")),
        };

        let router = build_daemon_router_for_bind(
            rpc_state,
            compat_router,
            !is_loopback_bind(&bind_addr),
        );
        if let (Some(cert), Some(key)) = (tls_cert.as_deref(), tls_key.as_deref()) {
            serve_tls(listener, router, cert, key)
                .await
                .map_err(|e| e.to_string())?;
        } else {
            axum::serve(listener, router)
                .with_graceful_shutdown(async {
                    let _ = tokio::signal::ctrl_c().await;
                })
                .await
                .map_err(|e| e.to_string())?;
        }

        if let Ok(mut g) = shared_engine.lock() {
            let _ = g.wal.flush_and_sync();
        }
        Ok::<(), String>(())
    })
}

fn cmd_connect(args: &[String]) -> Result<(), String> {
    let mut remote: Option<String> = None;
    let mut remote_token: Option<String> = None;
    let mut port: u16 = 7701;
    let mut mirror_wal: Option<PathBuf> = None;
    let mut read_only = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--remote" => {
                remote = Some(
                    args.get(i + 1)
                        .ok_or_else(|| "missing URL after --remote".to_owned())?
                        .trim_end_matches('/')
                        .to_owned(),
                );
                i += 1;
            }
            "--token" => {
                remote_token = Some(
                    args.get(i + 1)
                        .ok_or_else(|| "missing token after --token".to_owned())?
                        .clone(),
                );
                i += 1;
            }
            "--port" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "missing port after --port".to_owned())?;
                port = val.parse().map_err(|_| format!("invalid --port '{val}'"))?;
                i += 1;
            }
            "--mirror-wal" => {
                mirror_wal = Some(PathBuf::from(
                    args.get(i + 1)
                        .ok_or_else(|| "missing path after --mirror-wal".to_owned())?,
                ));
                i += 1;
            }
            "--read-only" => read_only = true,
            other => return Err(format!("unknown connect flag '{other}'")),
        }
        i += 1;
    }

    let remote_url = remote.ok_or_else(|| "connect requires --remote <url>".to_owned())?;
    let shared_tok = remote_token.ok_or_else(|| "connect requires --token <hex>".to_owned())?;
    let wh_root = Warehouse::default_path();
    let mirror_path = mirror_wal.unwrap_or_else(|| wh_root.join("mirror.wal"));
    let local_wal_path = wh_root.join("connect_local.wal");
    if let Some(parent) = local_wal_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }

    let (wal, _) = WalWriter::open_or_recover_with_policy(&local_wal_path, SyncPolicy::EveryNFrames(32))
        .map_err(|e| e.to_string())?;
    let kite = KiteAdapter::from_env(ExecutionMode::ReadOnly);
    let mut engine = EngineState::new(
        ExecutionMode::ReadOnly,
        kite,
        wal,
        Warehouse::new(&wh_root),
        "NIFTY".to_owned(),
    );
    engine.read_only_mirror = read_only;

    let local_ui_token = generate_session_token().map_err(|e| e.to_string())?;
    let (events_tx, _) = broadcast::channel(256);
    let shared_engine = Arc::new(Mutex::new(engine));
    let sync_client = remote::RemoteSyncClient::connect(
        &remote_url,
        &shared_tok,
        &mirror_path,
        Arc::clone(&shared_engine),
        events_tx.clone(),
    )?;
    if !read_only {
        if let Ok(mut g) = shared_engine.lock() {
            g.remote_forwarder = Some(Arc::new(sync_client.clone()));
        }
    }
    let app_state = AppState {
        engine: Arc::clone(&shared_engine),
        token: local_ui_token.clone(),
        events_tx,
    };

    // Background encrypted WAL catch-up thread syncing remote daemon -> mirror.wal.
    let sync_bg = sync_client;
    std::thread::spawn(move || {
        let mut backoff_ms: u64 = 500;
        let mut last_err: Option<String> = None;
        loop {
            match sync_bg.catch_up_once() {
                Ok(_) => {
                    if last_err.take().is_some() {
                        eprintln!("connect sync recovered ({remote_url})");
                    }
                    backoff_ms = 500;
                }
                Err(err) => {
                    if last_err.as_deref() != Some(err.as_str()) {
                        eprintln!("connect sync error: {err} (retrying with backoff)");
                        last_err = Some(err);
                    }
                    backoff_ms = (backoff_ms.saturating_mul(2)).min(5_000);
                }
            }
            std::thread::sleep(Duration::from_millis(backoff_ms));
        }
    });

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    rt.block_on(async move {
        let listener = bind_localhost(port).await.map_err(|e| e.to_string())?;
        let local_port = listener.local_addr().map_err(|e| e.to_string())?.port();
        if read_only {
            println!(
                "TAPEHELM read-only WAL mirror listening on http://127.0.0.1:{local_port}/#token={local_ui_token}"
            );
        } else {
            println!(
                "TAPEHELM connected console (write-forwarding enabled) listening on http://127.0.0.1:{local_port}/#token={local_ui_token}"
            );
        }
        let _ = std::io::Write::flush(&mut std::io::stdout());
        axum::serve(listener, build_router_with_compat(app_state, None))
            .with_graceful_shutdown(async {
                let _ = tokio::signal::ctrl_c().await;
            })
            .await
            .map_err(|e| e.to_string())
    })
}

fn parse_semver_tuple(raw: &str) -> Option<(u64, u64, u64)> {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    let core = trimmed.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

fn is_newer_semver(current: &str, latest: &str) -> bool {
    match (parse_semver_tuple(current), parse_semver_tuple(latest)) {
        (Some(cur), Some(lat)) => lat > cur,
        _ => false,
    }
}

fn build_upgrade_check_json(current: &str, latest: &str, repo: &str) -> serde_json::Value {
    let cur_clean = current.trim().trim_start_matches(['v', 'V']);
    let lat_clean = latest.trim().trim_start_matches(['v', 'V']);
    let tag = format!("v{lat_clean}");
    json!({
        "current_version": cur_clean,
        "latest_version": lat_clean,
        "update_available": is_newer_semver(cur_clean, lat_clean),
        "release_url": format!("https://github.com/{repo}/releases/tag/{tag}")
    })
}

fn fetch_latest_release_tag(repo: &str) -> Result<String, String> {
    let client = reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(15))
        .user_agent(format!("tapehelm/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| format!("failed to build HTTP client: {e}"))?;
    let url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let resp = client
        .get(&url)
        .send()
        .map_err(|e| format!("failed to fetch {url}: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("GitHub API returned HTTP {}", resp.status()));
    }
    let body: serde_json::Value = resp
        .json()
        .map_err(|e| format!("failed to parse GitHub release JSON: {e}"))?;
    body.get("tag_name")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "GitHub release response missing tag_name".to_owned())
}

fn cmd_upgrade(args: &[String]) -> ExitCode {
    let mut check_only = false;
    let mut json_mode = false;
    let mut target_version: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--check" => check_only = true,
            "--json" => json_mode = true,
            "--version" => {
                let Some(v) = args.get(i + 1) else {
                    eprintln!("error: missing version after --version (e.g. 0.5.0)");
                    return ExitCode::from(2);
                };
                if parse_semver_tuple(v).is_none() {
                    eprintln!("error: invalid semver '{v}' (expected X.Y.Z)");
                    return ExitCode::from(2);
                }
                target_version = Some(v.trim().trim_start_matches(['v', 'V']).to_owned());
                i += 1;
            }
            other => {
                eprintln!("error: unknown upgrade flag '{other}'");
                return ExitCode::from(2);
            }
        }
        i += 1;
    }

    let repo = std::env::var("TAPEHELM_REPO")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "Sanvith6/Tapehelm".to_owned());
    let current = env!("CARGO_PKG_VERSION");

    if check_only {
        let latest_tag = match fetch_latest_release_tag(&repo) {
            Ok(t) => t,
            Err(err) => {
                if json_mode {
                    println!("{}", json!({ "ok": false, "error": err }));
                } else {
                    eprintln!("error: {err}");
                }
                return ExitCode::from(1);
            }
        };
        let payload = build_upgrade_check_json(current, &latest_tag, &repo);
        if json_mode {
            if let Ok(s) = serde_json::to_string_pretty(&payload) {
                println!("{s}");
            }
        } else {
            let latest = payload["latest_version"].as_str().unwrap_or(&latest_tag);
            let url = payload["release_url"].as_str().unwrap_or("");
            if payload["update_available"].as_bool().unwrap_or(false) {
                println!("Update available: tapehelm {current} -> {latest}");
                println!("Release: {url}");
                println!("Run `tapehelm upgrade` to install.");
            } else {
                println!("tapehelm {current} is up to date (latest: {latest}).");
            }
        }
        return ExitCode::SUCCESS;
    }

    let version_str = match target_version {
        Some(v) => v,
        None => match fetch_latest_release_tag(&repo) {
            Ok(t) => t.trim_start_matches(['v', 'V']).to_owned(),
            Err(err) => {
                eprintln!("error: {err}");
                return ExitCode::from(1);
            }
        },
    };
    let tag = format!("v{version_str}");

    #[cfg(windows)]
    {
        let script_url = format!("https://raw.githubusercontent.com/{repo}/main/scripts/install.ps1");
        let cmd_str = format!("$env:TAPEHELM_VERSION = '{tag}'; irm {script_url} | iex");
        if json_mode {
            println!(
                "{}",
                json!({
                    "ok": true,
                    "platform": "windows",
                    "target_version": version_str,
                    "install_command": cmd_str
                })
            );
        } else {
            println!("On Windows, run the verified PowerShell installer to upgrade safely (handles running .exe locks via .old rename):");
            println!("  {cmd_str}");
        }
        ExitCode::SUCCESS
    }

    #[cfg(not(windows))]
    {
        match perform_unix_self_upgrade(&repo, &tag, json_mode) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                if json_mode {
                    println!("{}", json!({ "ok": false, "error": err }));
                } else {
                    eprintln!("error: {err}");
                }
                ExitCode::from(1)
            }
        }
    }
}

#[cfg(not(windows))]
fn perform_unix_self_upgrade(repo: &str, tag: &str, json_mode: bool) -> Result<(), String> {
    use sha2::{Digest, Sha256};

    let target = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => "x86_64-unknown-linux-musl",
        ("linux", "aarch64") => "aarch64-unknown-linux-musl",
        ("macos", "aarch64") => "aarch64-apple-darwin",
        ("macos", "x86_64") => "x86_64-apple-darwin",
        (os, arch) => return Err(format!("unsupported upgrade platform {os}/{arch}")),
    };
    let archive_name = format!("tapehelm-{tag}-{target}.tar.gz");
    let base_url = format!("https://github.com/{repo}/releases/download/{tag}");
    let client = reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(120))
        .user_agent(format!("tapehelm/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| format!("failed to build HTTP client: {e}"))?;

    let sums_text = client
        .get(format!("{base_url}/SHA256SUMS.txt"))
        .send()
        .and_then(reqwest::blocking::Response::error_for_status)
        .and_then(reqwest::blocking::Response::text)
        .map_err(|e| format!("failed to download SHA256SUMS.txt: {e}"))?;
    let expected_sha = sums_text
        .lines()
        .find_map(|line| {
            let mut parts = line.split_whitespace();
            let hash = parts.next()?;
            let name = parts.next()?;
            if name == archive_name {
                Some(hash.to_ascii_lowercase())
            } else {
                None
            }
        })
        .ok_or_else(|| format!("checksum entry not found for {archive_name}"))?;

    let archive_bytes = client
        .get(format!("{base_url}/{archive_name}"))
        .send()
        .and_then(reqwest::blocking::Response::error_for_status)
        .and_then(reqwest::blocking::Response::bytes)
        .map_err(|e| format!("failed to download {archive_name}: {e}"))?;

    let mut hasher = Sha256::new();
    hasher.update(&archive_bytes);
    let actual_sha = format!("{:x}", hasher.finalize());
    if actual_sha != expected_sha {
        return Err(format!(
            "SHA-256 mismatch for {archive_name}: expected {expected_sha}, got {actual_sha}"
        ));
    }

    let tmp_dir = std::env::temp_dir().join(format!(
        "tapehelm-upgrade-{}-{}",
        std::process::id(),
        th_risk::guard_mode::now_epoch_ms()
    ));
    std::fs::create_dir_all(&tmp_dir).map_err(|e| e.to_string())?;
    let archive_path = tmp_dir.join(&archive_name);
    std::fs::write(&archive_path, &archive_bytes).map_err(|e| e.to_string())?;

    let status = std::process::Command::new("tar")
        .args(["-xzf"])
        .arg(&archive_path)
        .arg("-C")
        .arg(&tmp_dir)
        .status()
        .map_err(|e| format!("failed to extract archive via tar: {e}"))?;
    if !status.success() {
        let _ = std::fs::remove_dir_all(&tmp_dir);
        return Err(format!("tar extraction failed with status {status}"));
    }

    let new_bin = tmp_dir
        .join(format!("tapehelm-{tag}-{target}"))
        .join("tapehelm");
    let current_exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let parent = current_exe
        .parent()
        .ok_or_else(|| "could not determine current binary parent dir".to_owned())?;
    let staged = parent.join(format!(".tapehelm.upgrade.{}.tmp", std::process::id()));
    std::fs::copy(&new_bin, &staged).map_err(|e| format!("failed to stage new binary: {e}"))?;
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755));
    }
    std::fs::rename(&staged, &current_exe)
        .map_err(|e| format!("failed to atomically replace {}: {e}", current_exe.display()))?;
    let _ = std::fs::remove_dir_all(&tmp_dir);

    if json_mode {
        println!(
            "{}",
            json!({
                "ok": true,
                "upgraded_to": tag,
                "path": current_exe.display().to_string(),
                "sha256": actual_sha
            })
        );
    } else {
        println!(
            "Upgraded {} to {tag} (SHA-256 verified: {actual_sha}).",
            current_exe.display()
        );
    }
    Ok(())
}

#[cfg(test)]
mod path_hint_tests {
    use super::*;

    #[test]
    fn path_fix_hint_matches_windows_and_unix_shells() {
        let win = format_path_fix_hint(std::path::Path::new(r"C:\Users\demo\bin"), true);
        assert_eq!(win, r#"PATH fix: $env:Path = "C:\Users\demo\bin;$env:Path""#);
        let unix = format_path_fix_hint(std::path::Path::new("/usr/local/bin"), false);
        assert_eq!(unix, r#"PATH fix: export PATH="/usr/local/bin:$PATH""#);
    }

    #[test]
    fn upgrade_semver_comparison_and_json_shape_are_deterministic() {
        assert_eq!(parse_semver_tuple("0.4.1"), Some((0, 4, 1)));
        assert_eq!(parse_semver_tuple("v0.5.0"), Some((0, 5, 0)));
        assert_eq!(parse_semver_tuple("V1.2.3-rc1"), Some((1, 2, 3)));
        assert_eq!(parse_semver_tuple("invalid"), None);

        assert!(is_newer_semver("0.4.1", "0.5.0"));
        assert!(is_newer_semver("0.4.1", "v0.5.0"));
        assert!(!is_newer_semver("0.5.0", "0.5.0"));
        assert!(!is_newer_semver("0.5.0", "0.4.1"));

        let v = build_upgrade_check_json("0.4.1", "v0.5.0", "Sanvith6/Tapehelm");
        assert_eq!(v["current_version"], "0.4.1");
        assert_eq!(v["latest_version"], "0.5.0");
        assert_eq!(v["update_available"], true);
        assert_eq!(
            v["release_url"],
            "https://github.com/Sanvith6/Tapehelm/releases/tag/v0.5.0"
        );
    }
}
