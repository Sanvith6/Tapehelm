//! Supervised NDJSON tick streaming from `kite-cli stream ticks` with bounded backpressure.

use crate::adapter::parse_ndjson_tick;
use crate::guard::{map_spawn_error, validate_args, validate_param, KiteError};
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use th_core::{ExecutionMode, L2Tick};

/// Detected broker authentication/edge session state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionState {
    /// Session is active and streaming/API reads are permitted.
    Active,
    /// Daily 06:00 IST session expired or missing (`kite auth login` required).
    MissingSession,
    /// Request blocked by Cloudflare challenge.
    CloudflareBlocked,
}

/// Returns an actionable login/remediation message for non-active session states.
#[must_use]
pub const fn session_nudge_message(state: SessionState) -> &'static str {
    match state {
        SessionState::Active => "session active",
        SessionState::MissingSession => {
            "Zerodha session expired (06:00 IST daily reset). Run `kite auth login` and retry."
        }
        SessionState::CloudflareBlocked => {
            "Cloudflare blocked the request. Stop retrying, wait briefly, and verify `kite doctor`."
        }
    }
}

/// Cloneable kill handle that terminates the supervised child process to unblock `recv_tick()`.
#[derive(Clone)]
pub struct StreamKiller {
    child: Arc<Mutex<Option<Child>>>,
    stop_flag: Arc<AtomicBool>,
}

impl StreamKiller {
    /// Signals stop and kills/waits the underlying `kite` subprocess immediately.
    pub fn stop(&self) {
        self.stop_flag.store(true, Ordering::Release);
        if let Ok(mut guard) = self.child.lock() {
            if let Some(mut child) = guard.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}

/// Handle supervising a live `kite --json stream ticks` subprocess.
pub struct StreamHandle {
    child: Arc<Mutex<Option<Child>>>,
    receiver: Receiver<L2Tick>,
    dropped_ticks: Arc<AtomicU64>,
    received_ticks: Arc<AtomicU64>,
    session_state: Arc<Mutex<SessionState>>,
    stop_flag: Arc<AtomicBool>,
    stderr_lines: Arc<Mutex<Vec<String>>>,
    stdout_thread: Option<JoinHandle<()>>,
    stderr_thread: Option<JoinHandle<()>>,
}

impl StreamHandle {
    /// Spawns `kite --json stream ticks <instruments...> --mode full --limit 0 --timeout-seconds 0`
    /// directly via `Command::new` (never via a shell) with a bounded `channel_capacity`.
    pub fn spawn(
        bin: PathBuf,
        mode: ExecutionMode,
        instruments: &[String],
        channel_capacity: usize,
    ) -> Result<Self, KiteError> {
        if instruments.is_empty() {
            return Err(KiteError::InvalidParam {
                name: "instruments",
                reason: "at least one symbol is required",
            });
        }
        let mut args = vec![
            "--json".to_owned(),
            "stream".to_owned(),
            "ticks".to_owned(),
        ];
        for inst in instruments {
            validate_param("instrument", inst)?;
            args.push(inst.clone());
        }
        args.extend([
            "--mode".to_owned(),
            "full".to_owned(),
            "--limit".to_owned(),
            "0".to_owned(),
            "--timeout-seconds".to_owned(),
            "0".to_owned(),
        ]);
        validate_args(mode, &args)?;

        let mut child = Command::new(&bin)
            .args(&args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| map_spawn_error(&bin, &e))?;

        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| KiteError::Spawn("failed to capture stream stdout".to_owned()))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| KiteError::Spawn("failed to capture stream stderr".to_owned()))?;

        let (tx, rx): (SyncSender<L2Tick>, Receiver<L2Tick>) =
            mpsc::sync_channel(channel_capacity.max(1));
        let dropped_ticks = Arc::new(AtomicU64::new(0));
        let received_ticks = Arc::new(AtomicU64::new(0));
        let session_state = Arc::new(Mutex::new(SessionState::Active));
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stderr_lines = Arc::new(Mutex::new(Vec::new()));

        let dropped_c = Arc::clone(&dropped_ticks);
        let received_c = Arc::clone(&received_ticks);
        let sess_out = Arc::clone(&session_state);
        let stop_out = Arc::clone(&stop_flag);
        let stdout_thread = thread::spawn(move || {
            let reader = BufReader::new(stdout);
            let mut seq_ts: u64 = 1;
            for line_res in reader.lines() {
                if stop_out.load(Ordering::Acquire) {
                    break;
                }
                let Ok(line) = line_res else { break };
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                // Detect fail-mode JSON error envelope on stdout and stop immediately.
                if let Some(detected) = detect_session_state(trimmed) {
                    if let Ok(mut st) = sess_out.lock() {
                        *st = detected;
                    }
                    break;
                }
                if let Ok(mut tick) = parse_ndjson_tick(trimmed) {
                    if tick.ts_ns == 0 {
                        tick.ts_ns = seq_ts;
                    }
                    seq_ts = seq_ts.saturating_add(1);
                    received_c.fetch_add(1, Ordering::Relaxed);
                    match tx.try_send(tick) {
                        Ok(()) => {}
                        Err(TrySendError::Full(_)) => {
                            dropped_c.fetch_add(1, Ordering::Relaxed);
                        }
                        Err(TrySendError::Disconnected(_)) => break,
                    }
                }
            }
        });

        let sess_err = Arc::clone(&session_state);
        let lines_err = Arc::clone(&stderr_lines);
        let stderr_thread = thread::spawn(move || {
            let reader = BufReader::new(stderr);
            for line_res in reader.lines() {
                let Ok(line) = line_res else { break };
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Some(detected) = detect_session_state(trimmed) {
                    if let Ok(mut st) = sess_err.lock() {
                        *st = detected;
                    }
                }
                if let Ok(mut log) = lines_err.lock() {
                    if log.len() < 128 {
                        log.push(trimmed.to_owned());
                    }
                }
            }
        });

        Ok(Self {
            child: Arc::new(Mutex::new(Some(child))),
            receiver: rx,
            dropped_ticks,
            received_ticks,
            session_state,
            stop_flag,
            stderr_lines,
            stdout_thread: Some(stdout_thread),
            stderr_thread: Some(stderr_thread),
        })
    }

    /// Receives the next parsed [`L2Tick`] from the bounded channel (blocking until EOF or tick).
    pub fn recv_tick(&self) -> Option<L2Tick> {
        self.receiver.recv().ok()
    }

    /// Attempts to receive a tick without blocking.
    pub fn try_recv_tick(&self) -> Option<L2Tick> {
        self.receiver.try_recv().ok()
    }

    /// Returns the number of ticks dropped due to bounded-channel backpressure.
    #[must_use]
    pub fn dropped_ticks(&self) -> u64 {
        self.dropped_ticks.load(Ordering::Relaxed)
    }

    /// Returns the total number of ticks parsed from stdout.
    #[must_use]
    pub fn received_ticks(&self) -> u64 {
        self.received_ticks.load(Ordering::Relaxed)
    }

    /// Returns the detected [`SessionState`].
    #[must_use]
    pub fn session_state(&self) -> SessionState {
        self.session_state
            .lock()
            .map(|g| *g)
            .unwrap_or(SessionState::Active)
    }

    /// Returns captured stderr status banners.
    #[must_use]
    pub fn stderr_banners(&self) -> Vec<String> {
        self.stderr_lines
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    /// Returns a cloneable [`StreamKiller`] for interrupting a blocked `recv_tick()` on shutdown.
    #[must_use]
    pub fn kill_handle(&self) -> StreamKiller {
        StreamKiller {
            child: Arc::clone(&self.child),
            stop_flag: Arc::clone(&self.stop_flag),
        }
    }

    /// Gracefully terminates the child process and joins reader threads.
    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        if let Ok(mut guard) = self.child.lock() {
            if let Some(mut child) = guard.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
        if let Some(h) = self.stdout_thread.take() {
            let _ = h.join();
        }
        if let Some(h) = self.stderr_thread.take() {
            let _ = h.join();
        }
    }
}

impl Drop for StreamHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

fn detect_session_state(line: &str) -> Option<SessionState> {
    let lower = line.to_ascii_lowercase();
    if line.contains("MissingSession")
        || lower.contains("no active kite session")
        || lower.contains("session expired")
    {
        return Some(SessionState::MissingSession);
    }
    if line.contains("CloudflareBlocked") || lower.contains("cloudflare") {
        return Some(SessionState::CloudflareBlocked);
    }
    None
}
