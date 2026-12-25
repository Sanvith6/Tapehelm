//! `tapehelm` single-binary CLI entrypoint for Phase 1.

use serde_json::json;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;
use th_audit::{from_kite_trade, parse_console_csv, render_ascii_report, run_audit, AuditConfig};
use th_book::{L2Matcher, PaperLedger};
use th_chaos::{ChaosScenario, ChaosStep, Sequencer, SplitMix64, DEFAULT_TOKEN};
use th_core::{BrokerAdapter, DepthLevel, Event, ExecutionMode, L2Tick, Price, Qty, SimulatedClock};
use th_dhan::DhanAdapter;
use th_kite::{session_nudge_message, KiteAdapter, KiteRatePacer, SessionState, StreamHandle};
use th_mcp::{render_mcp_configs, McpServer};
use th_risk::{RiskConfig, RiskKernel};
use th_compat::build_openalgo_router;
use th_server::{
    bind_localhost, build_daemon_router, build_router_with_compat, generate_session_token,
    AppState, EngineState, RpcState,
};
use th_store::{analyze_option_chain_gex, Warehouse};
use th_sync::{ReplayGuard, SyncCipher, SyncRequest, SyncResponse, WalMirror, DIR_C2S, DIR_S2C};
use th_wal::{decode_event_payload, decode_header, hash_to_hex, SyncPolicy, WalWriter, HEADER_LEN, TRAILER_LEN};
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;

const START_NS: u64 = 1_700_000_000_000_000_000;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args.iter().any(|a| a == "--help" || a == "-h") {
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

    let res = match args.first().map(String::as_str) {
        Some("doctor") => cmd_doctor(&args[1..]),
        Some("audit") => cmd_audit(&args[1..]),
        Some("replay") => cmd_replay(&args[1..]),
        Some("record") => cmd_record(&args[1..]),
        Some("archive") => cmd_archive(&args[1..]),
        Some("up") => cmd_up(&args[1..]),
        Some("daemon") => cmd_daemon(&args[1..]),
        Some("connect") => cmd_connect(&args[1..]),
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
        "tapehelm v{} — Deterministic Trading OS\n\
         Usage:\n\
           tapehelm --version | -V | version\n\
           tapehelm doctor [--broker kite|dhan] [--json]\n\
           tapehelm audit [--csv <path>]... [--max-daily-loss <inr>] [--max-trades-per-day <n>] [--cutoff-hhmm <HH:MM>] [--json]\n\
           tapehelm replay --chaos <expiry-gamma-spike|rate-limit-429-storm|ws-blackout-partial-race|all> [--ticks <n>] [--seed <u64>] [--json]\n\
           tapehelm record --symbols <EXCHANGE:SYMBOL,...> [--max-ticks <N>] [--out-dir <path>] [--wal <path>]\n\
           tapehelm archive --underlying <NIFTY|BANKNIFTY> [--expiry <YYYY-MM-DD>] [--strikes <N>] [--candles-token <T> --from <ts> --to <ts>] [--out-dir <path>]\n\
           tapehelm up [--port <7700>] [--broker kite|dhan] [--mode paper-only|read-only] [--symbols <EXCH:SYM,...>] [--underlying <NIFTY>] [--csv <path>] [--demo-replay] [--compat openalgo-v1] [--compat-apikey <key>] [--wal <path>]\n\
           tapehelm daemon [--bind 127.0.0.1:7700] [--broker kite|dhan] [--mode paper-only|read-only] [--compat openalgo-v1] [--compat-apikey <key>] [--demo-replay] [--wal <path>]\n\
           tapehelm connect --remote <url> --token <hex> [--port 7701] [--mirror-wal <path>]\n\
           tapehelm mcp serve [--mode read-only|paper-only]\n\
           tapehelm mcp config",
        env!("CARGO_PKG_VERSION")
    );
}

fn cmd_doctor(args: &[String]) -> Result<(), String> {
    let mut json_mode = false;
    let mut broker = String::from("kite");
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--json" => json_mode = true,
            "--broker" => {
                broker = args
                    .get(i + 1)
                    .ok_or_else(|| "missing value after --broker".to_owned())?
                    .to_ascii_lowercase();
                i += 1;
            }
            other => return Err(format!("unknown doctor flag '{other}'")),
        }
        i += 1;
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

fn cmd_record(args: &[String]) -> Result<(), String> {
    let mut symbols: Vec<String> = Vec::new();
    let mut max_ticks: u64 = 25;
    let mut out_dir = Warehouse::default_path();
    let mut wal_path: Option<PathBuf> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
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

    let kite = KiteAdapter::from_env(ExecutionMode::ReadOnly);
    let wal_file = wal_path.unwrap_or_else(|| out_dir.join("record.wal"));
    if let Some(parent) = wal_file.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let (mut wal, _) = WalWriter::open_or_recover_with_policy(&wal_file, SyncPolicy::EveryNFrames(64))
        .map_err(|e| e.to_string())?;

    let mut stream = StreamHandle::spawn(
        kite.bin_path().clone(),
        ExecutionMode::ReadOnly,
        &symbols,
        1_024,
    )
    .map_err(|e| e.to_string())?;

    let mut captured: Vec<L2Tick> = Vec::with_capacity(max_ticks as usize);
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
    let dropped = stream.dropped_ticks();
    let sess = stream.session_state();
    stream.stop();

    wal.flush_and_sync().map_err(|e| e.to_string())?;
    let wal_hash = hash_to_hex(&wal.current_hash());

    if !matches!(sess, SessionState::Active) {
        return Err(session_nudge_message(sess).to_owned());
    }

    let wh = Warehouse::new(&out_dir);
    let (pq_path, pq_bytes) = wh
        .write_ticks("2026-12-25", "rec001", &captured)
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
    let gex = analyze_option_chain_gex(&chain, 7, 650);

    let wh = Warehouse::new(&out_dir);
    let (opt_path, opt_bytes) = wh
        .write_options_oi("2026-12-25", "snap001", &gex)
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
            .write_candles("2026-12-25", tok, &candles)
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
    let mut port: u16 = 7700;
    let mut broker = String::from("kite");
    let mut mode = ExecutionMode::PaperOnly;
    let mut underlying = String::from("NIFTY");
    let mut csv_path: Option<PathBuf> = None;
    let mut wal_path: Option<PathBuf> = None;
    let mut symbols: Vec<String> = Vec::new();
    let mut demo_replay = false;
    let mut compat: Option<String> = None;
    let mut compat_apikey: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--port" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "missing port after --port".to_owned())?;
                port = val.parse().map_err(|_| format!("invalid --port '{val}'"))?;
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
                    other => {
                        return Err(format!(
                            "unsupported --mode '{other}' (use read-only|paper-only)"
                        ));
                    }
                };
                i += 1;
            }
            "--underlying" => {
                underlying = args
                    .get(i + 1)
                    .ok_or_else(|| "missing value after --underlying".to_owned())?
                    .clone();
                i += 1;
            }
            "--symbols" => {
                let raw = args
                    .get(i + 1)
                    .ok_or_else(|| "missing symbols after --symbols".to_owned())?;
                for s in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                    symbols.push(s.to_owned());
                }
                i += 1;
            }
            "--csv" => {
                csv_path = Some(PathBuf::from(
                    args.get(i + 1)
                        .ok_or_else(|| "missing path after --csv".to_owned())?,
                ));
                i += 1;
            }
            "--wal" => {
                wal_path = Some(PathBuf::from(
                    args.get(i + 1)
                        .ok_or_else(|| "missing path after --wal".to_owned())?,
                ));
                i += 1;
            }
            "--demo-replay" => demo_replay = true,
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
    let mut engine = EngineState::new(mode, kite, wal, Warehouse::new(&wh_root), underlying);

    if let Some(path) = csv_path {
        let fills = parse_console_csv(&path).map_err(|e| e.to_string())?;
        engine.cached_audit = Some(run_audit(&fills, AuditConfig::default()));
    }

    // Seed initial tick immediately so L2 view is populated on first paint.
    let demo_steps = ChaosScenario::ExpiryGammaSpike.generate(20_260_401, START_NS);
    let demo_ticks: Vec<L2Tick> = demo_steps
        .iter()
        .filter_map(|s| match s {
            ChaosStep::Tick(t) => Some(*t),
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
        events_tx: events_tx.clone(),
    };

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;

    let use_demo = demo_replay || symbols.is_empty();
    rt.block_on(async move {
        let listener = bind_localhost(port).await.map_err(|e| e.to_string())?;
        let local_port = listener.local_addr().map_err(|e| e.to_string())?.port();
        println!("TAPEHELM console listening on http://127.0.0.1:{local_port}/#token={token}");
        let _ = std::io::Write::flush(&mut std::io::stdout());

        if use_demo && !demo_ticks.is_empty() {
            let eng = Arc::clone(&shared_engine);
            let tx = events_tx.clone();
            tokio::spawn(async move {
                let mut idx: usize = 1;
                let mut interval = tokio::time::interval(std::time::Duration::from_millis(250));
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

        if let Ok(mut g) = shared_engine.lock() {
            let _ = g.wal.flush_and_sync();
        }
        let _ = broker;
        Ok::<(), String>(())
    })
}

fn cmd_daemon(args: &[String]) -> Result<(), String> {
    let mut bind_addr = String::from("127.0.0.1:7700");
    let mut broker = String::from("kite");
    let mut mode = ExecutionMode::PaperOnly;
    let mut compat: Option<String> = None;
    let mut compat_apikey: Option<String> = None;
    let mut wal_path: Option<PathBuf> = None;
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
            "--demo-replay" => demo_replay = true,
            other => return Err(format!("unknown daemon flag '{other}'")),
        }
        i += 1;
    }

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
        println!("TAPEHELM headless daemon listening on http://{local} (RPC: /rpc/v1/sync)");
        println!("token={token}");
        println!("connect: tapehelm connect --remote http://{local} --token {token}");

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

        let router = build_daemon_router(rpc_state, compat_router);
        axum::serve(listener, router)
            .with_graceful_shutdown(async {
                let _ = tokio::signal::ctrl_c().await;
            })
            .await
            .map_err(|e| e.to_string())?;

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
    let kite = KiteAdapter::from_env(ExecutionMode::PaperOnly);
    let engine = EngineState::new(
        ExecutionMode::PaperOnly,
        kite,
        wal,
        Warehouse::new(&wh_root),
        "NIFTY".to_owned(),
    );

    let local_ui_token = generate_session_token().map_err(|e| e.to_string())?;
    let (events_tx, _) = broadcast::channel(256);
    let shared_engine = Arc::new(Mutex::new(engine));
    let app_state = AppState {
        engine: Arc::clone(&shared_engine),
        token: local_ui_token.clone(),
        events_tx: events_tx.clone(),
    };

    // Spawn background encrypted WAL catch-up thread syncing remote daemon -> mirror.wal.
    let eng_sync = Arc::clone(&shared_engine);
    let sync_url = format!("{remote_url}/rpc/v1/sync");
    std::thread::spawn(move || {
        let mut salt = [0u8; 3];
        let _ = getrandom::getrandom(&mut salt);
        let Ok(cipher) = SyncCipher::from_token(&shared_tok, salt) else {
            return;
        };
        let Ok(mut mirror) = WalMirror::open(&mirror_path) else {
            return;
        };
        let Ok(client) = reqwest::blocking::Client::builder()
            .timeout(std::time::Duration::from_secs(5))
            .build()
        else {
            return;
        };
        let mut tx_counter: u64 = 0;
        let mut rx_guard = ReplayGuard::new();
        loop {
            tx_counter = tx_counter.saturating_add(1);
            let req = SyncRequest::CatchUp {
                after_seq_id: mirror.last_seen_seq_id(),
                max_frames: 256,
            };
            if let Ok(pt) = serde_json::to_vec(&req) {
                if let Ok(frame) = cipher.seal(DIR_C2S, tx_counter, &pt) {
                    if let Ok(resp) = client
                        .post(&sync_url)
                        .header("Content-Type", "application/octet-stream")
                        .body(frame)
                        .send()
                    {
                        if let Ok(bytes) = resp.bytes() {
                            if let Ok(dec) = cipher.open(DIR_S2C, &bytes, &mut rx_guard) {
                                if let Ok(SyncResponse::WalBatch { raw_frames, .. }) =
                                    serde_json::from_slice(&dec)
                                {
                                    if mirror.apply_batch(&raw_frames).is_ok() {
                                        if let Ok(mut g) = eng_sync.lock() {
                                            for raw in &raw_frames {
                                                if raw.len() >= HEADER_LEN + TRAILER_LEN {
                                                    if let Ok(hdr_arr) = raw[..HEADER_LEN].try_into()
                                                    {
                                                        let hdr = decode_header(&hdr_arr);
                                                        let body_end =
                                                            HEADER_LEN + hdr.payload_len as usize;
                                                        if body_end <= raw.len() {
                                                            if let Ok(Event::Tick(tick)) =
                                                                decode_event_payload(
                                                                    hdr.kind,
                                                                    &raw[HEADER_LEN..body_end],
                                                                )
                                                            {
                                                                g.ingest_tick(
                                                                    Some("NIFTY26DECCE"),
                                                                    tick,
                                                                );
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                        if !raw_frames.is_empty() {
                                            let _ = events_tx.send(
                                                json!({ "type": "Tick", "synced": raw_frames.len() })
                                                    .to_string(),
                                            );
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
    });

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    rt.block_on(async move {
        let listener = bind_localhost(port).await.map_err(|e| e.to_string())?;
        let local_port = listener.local_addr().map_err(|e| e.to_string())?.port();
        println!(
            "TAPEHELM local proxy listening on http://127.0.0.1:{local_port}/#token={local_ui_token}"
        );
        axum::serve(listener, build_router_with_compat(app_state, None))
            .with_graceful_shutdown(async {
                let _ = tokio::signal::ctrl_c().await;
            })
            .await
            .map_err(|e| e.to_string())
    })
}
