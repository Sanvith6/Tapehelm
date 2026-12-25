//! `tapehelm` single-binary CLI entrypoint for Phase 1.

use serde_json::json;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;
use th_audit::{from_kite_trade, parse_console_csv, render_ascii_report, run_audit, AuditConfig};
use th_book::{L2Matcher, PaperLedger};
use th_chaos::{ChaosScenario, ChaosStep, Sequencer, SplitMix64, DEFAULT_TOKEN};
use th_core::{DepthLevel, ExecutionMode, L2Tick, Price, Qty, SimulatedClock};
use th_kite::KiteAdapter;
use th_mcp::{render_mcp_configs, McpServer};
use th_risk::{RiskConfig, RiskKernel};
use th_wal::{hash_to_hex, SyncPolicy, WalWriter};

const START_NS: u64 = 1_700_000_000_000_000_000;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args.iter().any(|a| a == "--help" || a == "-h") {
        print_usage();
        return ExitCode::SUCCESS;
    }

    let res = match args.first().map(String::as_str) {
        Some("doctor") => cmd_doctor(&args[1..]),
        Some("audit") => cmd_audit(&args[1..]),
        Some("replay") => cmd_replay(&args[1..]),
        Some("mcp") => cmd_mcp(&args[1..]),
        Some(other) => Err(format!("unknown subcommand '{other}'")),
        None => Ok(()),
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
        "tapehelm — Deterministic Trading OS (Phase 1)\n\
         Usage:\n\
           tapehelm doctor [--json]\n\
           tapehelm audit [--csv <path>]... [--max-daily-loss <inr>] [--max-trades-per-day <n>] [--cutoff-hhmm <HH:MM>] [--json]\n\
           tapehelm replay --chaos <expiry-gamma-spike|rate-limit-429-storm|ws-blackout-partial-race|all> [--ticks <n>] [--seed <u64>] [--json]\n\
           tapehelm mcp serve [--mode read-only|paper-only]\n\
           tapehelm mcp config"
    );
}

fn cmd_doctor(args: &[String]) -> Result<(), String> {
    let json_mode = args.iter().any(|a| a == "--json");
    let kite = KiteAdapter::from_env(ExecutionMode::ReadOnly);
    let report = kite.doctor(true).map_err(|e| e.to_string())?;
    if json_mode {
        let s = serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?;
        println!("{s}");
    } else {
        println!(
            "ok={} version={} authenticated={} user_id={}",
            report.ok,
            report.version,
            report.authenticated,
            report.user_id.as_deref().unwrap_or("-")
        );
    }
    Ok(())
}

fn cmd_audit(args: &[String]) -> Result<(), String> {
    let mut csv_paths: Vec<PathBuf> = Vec::new();
    let mut cfg = AuditConfig::default();
    let mut json_mode = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--json" => json_mode = true,
            "--csv" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "missing path after --csv".to_owned())?;
                csv_paths.push(PathBuf::from(val));
                i += 1;
            }
            "--max-daily-loss" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "missing INR value after --max-daily-loss".to_owned())?;
                let inr: i64 = val
                    .parse()
                    .map_err(|_| format!("invalid --max-daily-loss '{val}'"))?;
                cfg.max_daily_loss_paise = inr.saturating_mul(100);
                i += 1;
            }
            "--max-trades-per-day" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "missing count after --max-trades-per-day".to_owned())?;
                cfg.max_trades_per_day = val
                    .parse()
                    .map_err(|_| format!("invalid --max-trades-per-day '{val}'"))?;
                i += 1;
            }
            "--cutoff-hhmm" => {
                let val = args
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
    if csv_paths.is_empty() {
        let kite = KiteAdapter::from_env(ExecutionMode::ReadOnly);
        let trades = kite.list_trades().map_err(|e| e.to_string())?;
        for t in &trades {
            fills.push(from_kite_trade(t).map_err(|e| e.to_string())?);
        }
    } else {
        for path in &csv_paths {
            let parsed = parse_console_csv(path).map_err(|e| e.to_string())?;
            fills.extend(parsed);
        }
    }

    let report = run_audit(&fills, cfg);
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
    let mut target_ticks: Option<u64> = None;
    let mut seed: u64 = 20_260_401;
    let mut json_mode = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--json" => json_mode = true,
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
        Some("serve") => {
            let mut mode = ExecutionMode::PaperOnly;
            let mut i = 1;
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
        None => Err("expected `mcp serve` or `mcp config`".to_owned()),
    }
}
