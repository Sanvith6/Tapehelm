//! Passive, strictly read-only live account P&L guardian (`tapehelm watch`).
//!
//! NEVER places, modifies, or cancels broker orders. Enforces `https://` webhooks
//! (allowing explicit loopback `http://127.0.0.1` / `http://localhost` for offline tests).

use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::Duration;
use th_audit::{from_kite_trade, run_audit, AuditConfig};
use th_core::{Clock, Event, ExecutionMode, SystemClock};
use th_dhan::DhanAdapter;
use th_kite::KiteAdapter;
use th_wal::{SyncPolicy, WalWriter};

/// Options for [`run_watch`].
#[derive(Debug, Clone)]
pub struct WatchOptions {
    /// Broker adapter (`"kite"` or `"dhan"`).
    pub broker: String,
    /// Max daily loss threshold in paise (positive magnitude).
    pub max_daily_loss_paise: i64,
    /// Percentage jump in lot/trade quantity after a losing round-trip that triggers an alert.
    pub max_qty_jump_pct: u64,
    /// Poll interval in seconds.
    pub poll_secs: u64,
    /// Optional validated webhook URL.
    pub webhook_url: Option<String>,
    /// Local WAL path used to record deduplicated alert markers.
    pub wal_path: PathBuf,
    /// Run a single poll cycle and exit.
    pub once: bool,
    /// Emit JSON lines to stdout.
    pub json_mode: bool,
}

/// Validates that a webhook URL uses `https://` (or explicit loopback `http://` for tests).
pub fn validate_webhook_url(raw: &str) -> Result<(), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("webhook URL cannot be empty".to_owned());
    }
    if let Some(rest) = trimmed.strip_prefix("https://") {
        let host = rest.split('/').next().unwrap_or("");
        if host.is_empty() {
            return Err("webhook URL missing host".to_owned());
        }
        return Ok(());
    }
    if let Some(rest) = trimmed.strip_prefix("http://") {
        let host_port = rest.split('/').next().unwrap_or("");
        let is_loopback = host_port == "127.0.0.1"
            || host_port.starts_with("127.0.0.1:")
            || host_port == "localhost"
            || host_port.starts_with("localhost:")
            || host_port == "[::1]"
            || host_port.starts_with("[::1]:");
        if is_loopback {
            return Ok(());
        }
        return Err(
            "insecure webhook URL rejected: plain HTTP is forbidden except on 127.0.0.1/localhost; use https://"
                .to_owned(),
        );
    }
    Err("invalid webhook URL scheme: must start with https:// (or loopback http:// for tests)".to_owned())
}

/// Executes the read-only live P&L guardian loop.
pub fn run_watch(opts: WatchOptions) -> Result<(), String> {
    if let Some(ref url) = opts.webhook_url {
        validate_webhook_url(url)?;
    }
    if let Some(parent) = opts.wal_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let (mut wal, _) =
        WalWriter::open_or_recover_with_policy(&opts.wal_path, SyncPolicy::AlwaysFsync)
            .map_err(|e| e.to_string())?;
    let mut seen_alerts: BTreeSet<String> = BTreeSet::new();
    let clock = SystemClock;

    let http = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|e| format!("failed to build webhook HTTP client: {e}"))?;

    loop {
        let (pnl_paise, alerts) = match opts.broker.as_str() {
            "kite" => poll_kite_read_only(opts.max_daily_loss_paise, opts.max_qty_jump_pct)?,
            "dhan" => poll_dhan_read_only(opts.max_daily_loss_paise, opts.max_qty_jump_pct)?,
            other => return Err(format!("unsupported watch --broker '{other}' (use kite|dhan)")),
        };

        let mut emitted = Vec::new();
        for alert in alerts {
            if seen_alerts.insert(alert.dedup_key.clone()) {
                let marker = format!("WATCH_ALERT:{}:{}", alert.dedup_key, alert.summary);
                let _ = wal.append_at(clock.now_ns(), &Event::SessionMarker { note: marker });
                let _ = wal.flush_and_sync();

                eprintln!("!!! TAPEHELM WATCH ALERT [{}] {}", alert.kind, alert.summary);

                if let Some(ref url) = opts.webhook_url {
                    let payload = json!({
                        "content": format!("TAPEHELM WATCH ALERT [{}]: {}", alert.kind, alert.summary),
                        "text": format!("TAPEHELM WATCH ALERT [{}]: {}", alert.kind, alert.summary),
                        "tapehelm_alert": {
                            "broker": opts.broker,
                            "kind": alert.kind,
                            "dedup_key": alert.dedup_key,
                            "summary": alert.summary,
                            "pnl_paise": pnl_paise,
                            "max_daily_loss_paise": opts.max_daily_loss_paise,
                            "read_only": true
                        }
                    });
                    if let Err(e) = http.post(url).json(&payload).send() {
                        eprintln!("watch webhook delivery error: {e}");
                    }
                }
                emitted.push(alert);
            }
        }

        if opts.json_mode {
            let out = json!({
                "broker": opts.broker,
                "mode": "READ_ONLY",
                "pnl_paise": pnl_paise,
                "max_daily_loss_paise": opts.max_daily_loss_paise,
                "breached": pnl_paise <= -opts.max_daily_loss_paise,
                "new_alerts": emitted.iter().map(|a| json!({
                    "kind": a.kind,
                    "dedup_key": a.dedup_key,
                    "summary": a.summary
                })).collect::<Vec<_>>()
            });
            println!("{out}");
        } else {
            let status = if pnl_paise <= -opts.max_daily_loss_paise {
                "BREACHED"
            } else {
                "OK"
            };
            println!(
                "watch broker={} mode=READ_ONLY pnl_paise={} limit_paise=-{} status={} new_alerts={}",
                opts.broker,
                pnl_paise,
                opts.max_daily_loss_paise,
                status,
                emitted.len()
            );
        }

        if opts.once {
            break;
        }
        std::thread::sleep(Duration::from_secs(opts.poll_secs.max(1)));
    }

    Ok(())
}

#[derive(Debug, Clone)]
struct WatchAlert {
    kind: &'static str,
    dedup_key: String,
    summary: String,
}

fn poll_kite_read_only(
    max_daily_loss_paise: i64,
    max_qty_jump_pct: u64,
) -> Result<(i64, Vec<WatchAlert>), String> {
    let kite = KiteAdapter::from_env(ExecutionMode::ReadOnly);
    let positions = kite.portfolio_positions().map_err(|e| e.to_string())?;
    let pnl_paise = sum_kite_positions_pnl_paise(&positions);

    let mut alerts = Vec::new();
    if pnl_paise <= -max_daily_loss_paise {
        alerts.push(WatchAlert {
            kind: "DAILY_LOSS_BREACH",
            dedup_key: format!("DAILY_LOSS:kite:{max_daily_loss_paise}"),
            summary: format!(
                "daily P&L {} paise breached limit -{} paise (READ_ONLY guardian)",
                pnl_paise, max_daily_loss_paise
            ),
        });
    }

    if let Ok(trades) = kite.list_trades() {
        let mut fills = Vec::with_capacity(trades.len());
        for t in &trades {
            if let Ok(f) = from_kite_trade(t) {
                fills.push(f);
            }
        }
        let report = run_audit(&fills, AuditConfig::default());
        alerts.extend(detect_qty_jumps(&report.round_trips, max_qty_jump_pct));
    }

    Ok((pnl_paise, alerts))
}

fn poll_dhan_read_only(
    max_daily_loss_paise: i64,
    _max_qty_jump_pct: u64,
) -> Result<(i64, Vec<WatchAlert>), String> {
    let dhan = DhanAdapter::from_env(ExecutionMode::ReadOnly).map_err(|e| e.to_string())?;
    let positions = dhan.positions().map_err(|e| e.to_string())?;
    let pnl_paise = sum_dhan_positions_pnl_paise(&positions);

    let mut alerts = Vec::new();
    if pnl_paise <= -max_daily_loss_paise {
        alerts.push(WatchAlert {
            kind: "DAILY_LOSS_BREACH",
            dedup_key: format!("DAILY_LOSS:dhan:{max_daily_loss_paise}"),
            summary: format!(
                "daily P&L {} paise breached limit -{} paise (READ_ONLY guardian)",
                pnl_paise, max_daily_loss_paise
            ),
        });
    }
    Ok((pnl_paise, alerts))
}

fn sum_kite_positions_pnl_paise(val: &Value) -> i64 {
    let rows = val
        .get("net")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .or_else(|| val.get("day").and_then(Value::as_array));
    let Some(arr) = rows else {
        return 0;
    };
    let mut total: i64 = 0;
    for row in arr {
        if let Some(p) = row.get("pnl") {
            if let Ok(price) = th_kite::parse_json_price(p) {
                total = total.saturating_add(raw_e4_to_paise(price.raw()));
                continue;
            }
        }
        let realized = row
            .get("realised")
            .and_then(|v| th_kite::parse_json_price(v).ok())
            .map_or(0, |p| raw_e4_to_paise(p.raw()));
        let unrealized = row
            .get("unrealised")
            .and_then(|v| th_kite::parse_json_price(v).ok())
            .map_or(0, |p| raw_e4_to_paise(p.raw()));
        total = total.saturating_add(realized.saturating_add(unrealized));
    }
    total
}

fn sum_dhan_positions_pnl_paise(val: &Value) -> i64 {
    let Some(arr) = val.as_array() else {
        return 0;
    };
    let mut total: i64 = 0;
    for row in arr {
        let realized = row
            .get("realizedProfit")
            .and_then(|v| th_dhan::parse_json_price(v).ok())
            .map_or(0, |p| raw_e4_to_paise(p.raw()));
        let unrealized = row
            .get("unrealizedProfit")
            .and_then(|v| th_dhan::parse_json_price(v).ok())
            .map_or(0, |p| raw_e4_to_paise(p.raw()));
        total = total.saturating_add(realized.saturating_add(unrealized));
    }
    total
}

fn raw_e4_to_paise(raw: i64) -> i64 {
    // 1 rupee = 10_000 raw = 100 paise -> divide by 100 (round half away from zero).
    if raw >= 0 {
        raw.saturating_add(50) / 100
    } else {
        raw.saturating_sub(50) / 100
    }
}

fn detect_qty_jumps(round_trips: &[th_audit::RoundTrip], max_qty_jump_pct: u64) -> Vec<WatchAlert> {
    let mut alerts = Vec::new();
    let mut prev_loss_qty: Option<i64> = None;
    let threshold_num = 100_i128.saturating_add(i128::from(max_qty_jump_pct));
    for rt in round_trips {
        if let Some(loss_qty) = prev_loss_qty {
            if i128::from(rt.qty).saturating_mul(100)
                >= i128::from(loss_qty).saturating_mul(threshold_num)
            {
                alerts.push(WatchAlert {
                    kind: "REVENGE_QTY_JUMP",
                    dedup_key: format!("QTY_JUMP:{}:{}", rt.symbol, rt.exit_ts_secs),
                    summary: format!(
                        "{} qty jumped from {} to {} after losing trade (>= +{}%)",
                        rt.symbol, loss_qty, rt.qty, max_qty_jump_pct
                    ),
                });
            }
        }
        if rt.net_pnl_paise < 0 {
            prev_loss_qty = Some(rt.qty);
        } else {
            prev_loss_qty = None;
        }
    }
    alerts
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn webhook_url_allows_https_and_loopback_only() {
        assert!(validate_webhook_url("https://discord.com/api/webhooks/123/abc").is_ok());
        assert!(validate_webhook_url("http://127.0.0.1:9999/hook").is_ok());
        assert!(validate_webhook_url("http://localhost:8080/hook").is_ok());
        assert!(validate_webhook_url("http://example.com/hook").is_err());
        assert!(validate_webhook_url("ftp://example.com/hook").is_err());
        assert!(validate_webhook_url("").is_err());
    }
}
