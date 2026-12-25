//! Offline fake `kite` CLI binary (`mock-kite`) for Tapehelm integration tests.

use std::io::Write;
use std::process::ExitCode;
use th_mock_kite::{run_cli_with_options, FailMode, RunOptions, EXIT_USAGE};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let fail_raw = std::env::var("MOCK_KITE_FAIL_MODE").ok();
    let fail_mode = match FailMode::parse(fail_raw.as_deref()) {
        Ok(mode) => mode,
        Err(msg) => {
            let _ = writeln!(std::io::stderr(), "error: {msg}");
            return ExitCode::from(EXIT_USAGE as u8);
        }
    };
    let confirm_tripwire = std::env::var("MOCK_KITE_CONFIRM_TRIPWIRE")
        .map(|v| v.trim() == "1")
        .unwrap_or(false);
    let timeout_sleep_ms = std::env::var("MOCK_KITE_SLEEP_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(100);

    let out = run_cli_with_options(
        &args,
        RunOptions {
            fail_mode,
            confirm_tripwire,
            timeout_sleep_ms,
        },
    );
    if !out.stdout.is_empty() {
        let _ = std::io::stdout().write_all(out.stdout.as_bytes());
    }
    if !out.stderr.is_empty() {
        let _ = std::io::stderr().write_all(out.stderr.as_bytes());
    }
    ExitCode::from(out.exit_code as u8)
}
