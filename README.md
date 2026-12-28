<div align="center">

<img src="docs/assets/banner.svg" alt="Tapehelm — Zero-unsafe Rust AI-agent firewall, 5-level L2 paper sandbox, and tradebook auditor for Zerodha kite-cli" width="100%" />

**Zero-unsafe Rust AI-agent firewall, 5-level L2 paper sandbox, and tradebook auditor for Zerodha `kite-cli`.**

<p>
  <a href="https://github.com/Sanvith6/Tapehelm/actions/workflows/ci.yml"><img src="https://github.com/Sanvith6/Tapehelm/actions/workflows/ci.yml/badge.svg" alt="CI" /></a>
  <a href="https://github.com/Sanvith6/Tapehelm/releases"><img src="https://img.shields.io/github/v/release/Sanvith6/Tapehelm?style=flat-square&color=111114&labelColor=09090B" alt="Release" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-111114?style=flat-square&labelColor=09090B" alt="License" /></a>
  <img src="https://img.shields.io/badge/unsafe-0%20lines-10B981?style=flat-square&labelColor=09090B" alt="Zero unsafe" />
  <img src="https://img.shields.io/badge/gates-15%2F15%20PASS-10B981?style=flat-square&labelColor=09090B" alt="15/15 gates PASS" />
</p>

<p>
  <a href="#quickstart">Quickstart</a> ·
  <a href="#verified-benchmarks">Benchmarks</a> ·
  <a href="#what-tapehelm-cannot-simulate-limitations--non-goals">Limitations</a> ·
  <a href="#workflows">Workflows</a> ·
  <a href="docs/ARCHITECTURE.md">Architecture</a> ·
  <a href="docs/SECURITY.md">Security</a>
</p>

</div>

Scripts and AI coding agents using `kite-cli` can accidentally dispatch live `--confirm` orders or read local session credentials, while naive LTP-based simulators hide L2 depth slippage and post-April 2026 Indian statutory charges.

## Quickstart

```sh
# 1. Install (SHA-256 verified, HTTPS-only) — Windows PowerShell: irm https://raw.githubusercontent.com/Sanvith6/Tapehelm/main/scripts/install.ps1 | iex
curl -fsSL https://raw.githubusercontent.com/Sanvith6/Tapehelm/main/scripts/install.sh | sh

# 2. Verify 4/4 checks: hook blocks, credential protection, paper L2 interception & Antigravity PreToolUse (<100 ms, 0 live kite spawns)
tapehelm guard test

# 3. Start the local console (127.0.0.1 only, per-launch 256-bit bearer token)
tapehelm
```

Verify GitHub build provenance on any release archive:

```sh
gh attestation verify tapehelm-v0.3.1-<platform>.tar.gz --repo Sanvith6/Tapehelm --signer-workflow Sanvith6/Tapehelm/.github/workflows/release.yml
```

Build from source:

```sh
git clone https://github.com/Sanvith6/Tapehelm.git && cd Tapehelm
npm --prefix ui ci && npm --prefix ui run build
cargo build --release -p th-cli
```

---

## Verified Benchmarks

Measured on Windows x86_64 (`rustc`, `--release`, single-machine snapshot for `v0.3.1`; see [docs/BENCHMARKS.md](docs/BENCHMARKS.md) for reproduction commands and `EveryNFrames(256)` disk `fsync` disclosure):

| Metric | Measured Result |
| --- | --- |
| Release binary size (`tapehelm.exe`, embedded UI) | **`18.68 MB`** (`19,585,536` bytes) |
| Rust `unsafe` lines (`scripts/check_invariants.py`) | **`0`** |
| Disallowed floats (`f32`/`f64` outside `th-store/src/greeks.rs`) | **`0`** |
| Isolated order-only `p99` (`SyncPolicy::Never`, 10k orders) | **`5.9 µs`** (`p50 = 1.3 µs`) |
| Cold WAL replay (100k frames / `27.4 MB`, CRC32 + SHA-256) | **`466–577 MiB/s`** (`45.3–56.0 ms`) |
| Differential fuzz (`1,000,000 × 2` ops, `seed=2026`, resting OMS) | **`0 paise` drift**, deterministic SHA-256 match |
| Concurrent soak (8 HTTP clients + OpenAlgo + 4 WS + hostile probes) | `47,742` HTTP reqs, `0` `5xx`, `120,612` WS frames, `relatch=true` |
| Automated tests (`scripts/verify_all.ps1 -Full`) | **`170` total (`15/15` gates)** (`137` Rust + `2` soak + `15` UI + `1` live console + `4` Python + `11` Playwright E2E/WCAG AA) |

> **Fuzzer catch:** An earlier 100k-op differential fuzz run caught a real **2-paisa accounting drift** from rounding `mark * qty` and `avg_entry_price * qty` independently after multi-level sub-paisa VWAP fills. Tracking exact signed integer `cost_basis_paise` in `PaperLedger` eliminated the drift (`max_conservation_drift_paise = 0` across `1M × 2` ops).

---

## What Tapehelm Cannot Simulate (Limitations & Non-Goals)

Tapehelm is intentionally narrow. Do not treat paper fills or audit output as a live execution guarantee:

- **No exchange queue priority:** Resting `LIMIT` orders do not model FIFO position at top-of-book.
- **No hidden or iceberg liquidity:** The matcher sees only the 5 visible depth levels emitted by broker feeds.
- **No broker RMS or margin rejections:** Pre-trade checks enforce local configured caps (`MAX_ORDER_VALUE`, `MAX_SYMBOL_EXPOSURE`, `DAILY_LOSS_KILL_SWITCH`, rate limits, and SEBI 2026 `MARKET`/commodity-`IOC` pre-flight rules), not Zerodha/Dhan SPAN, peak margin, or surveillance blocks.
- **No live network or exchange latency spikes:** Local microsecond timings (`6.0 µs` order `p99`) measure the in-process Rust risk/matching/WAL path, not real internet RTT, Cloudflare challenges, or NSE matching-engine jitter.
- **No live fill or profitability guarantees:** Paper execution exists strictly to test bot plumbing, risk guards, and approximate 5-level slippage plus post-April 2026 statutory fees.
- **Single-user, local, read-only toward Kite, non-advisory:** Zero signals, zero stock or IPO tips, zero telemetry, zero credential/TOTP storage, and zero autonomous live `--confirm` execution.

---

## Comparison Against Common Alternatives

| Capability | Typical Python Monoliths | Raw CLI / MCP Wrappers | Tapehelm (`v0.3.1`) |
| --- | --- | --- | --- |
| Order hot-path `p99` | ~5–50 ms (GIL + ORM) | Network-bound | **`5.9 µs`** (`SyncPolicy::Never`, local) |
| Price & P&L math | IEEE-754 `float` | Pass-through | Fixed-point `Price(i64)` (`0 paise` drift) |
| Paper fill model | LTP / mid-price | None | 5-level L2 depth + resting Limit/SL/Trailing-SL + post-April 2026 fees |
| AI / MCP safety | Prompt instructions | Direct CLI forwarding | Fail-closed `READ_ONLY`/`PAPER_ONLY`, hard `--confirm` & SEBI pre-flight blocks |
| Crash & replay log | SQLite WAL | None | 26-byte CRC32 binary WAL + SHA-256 parity (`466–577 MiB/s`) |
| Historical archive | SQLite / CSV | None | Zstd Parquet + deterministic `replay --parquet` |
| Packaging | Python venv + deps | Runtime scripts | Single `18.68 MB` binary with embedded UI & `rustls` TLS |
| License | Often GPL / AGPL | Varies | **Apache-2.0** |

---

## Workflows

### Tradebook Audit (Read-Only, No Broker Login Required)

```sh
tapehelm audit --csv tests/fixtures/sample_console_tradebook.csv
```

Auto-detects Zerodha Console, Dhan, Fyers, and Upstox CSVs; computes FIFO round-trips, post-April 2026 statutory charges, revenge/size-up flags, IST hourly expectancy, and 3 counterfactual rule deltas (`+₹8,493.25` with `DailyLossCap` on the bundled 18-fill sample).

### AI-Agent Firewall, Hook & Transparent `kite` Proxy

```sh
tapehelm agent install --client antigravity         # Google Antigravity (.agents/hooks.json + global ~/.gemini/config/mcp_config.json)
tapehelm agent install --target claude --dry-run   # Claude Code / Cursor / Codex PreToolUse hook preview
tapehelm hook check --claude-hook --command "kite orders place --symbol INFY --qty 10 --confirm"
tapehelm kite orders place --symbol INFY --exchange NSE --side BUY --qty 10 --order-type MARKET --market-protection -1 --confirm --json
```

See [`skills/prompt.md`](skills/prompt.md) for the agent setup checklist. Naked `MARKET` orders without `--market-protection` (`-1` auto or `1..=100` passes) and commodity-exchange (`MCX`/`NCDEX`/`BCO`) `IOC` orders are blocked with `SEBI_NAKED_MARKET_BLOCKED` / `SEBI_IOC_BLOCKED`.

### Local Console & Read-Only `My Kite` Strip

```sh
# Offline demo console (no kite binary required)
tapehelm up --demo-replay --csv tests/fixtures/sample_console_tradebook.csv

# Opt-in OpenAlgo v1 compatibility shim at /api/v1 (routes strictly to PaperLedger + RiskKernel)
tapehelm up --demo-replay --compat openalgo-v1 --compat-apikey dev-key
```

The console binds strictly to `127.0.0.1` with a 256-bit bearer token and 4 plain-English tabs: **Paper Sandbox** (including read-only **My Kite** margin/holdings/open-orders strip via `GET /api/kite/account`), **Options GEX**, **AI Firewall**, and **Tradebook Audit** (with local PNG summary export and optional rupee masking).

### Chaos & Parquet Replay

```sh
tapehelm replay --chaos all --ticks 100000
tapehelm record --broker dhan --symbols NSE:RELIANCE --out data/
tapehelm replay --parquet data/
```

### MCP Server, Split Daemon/Connect, Config & Python SDK

```sh
# Local stdio MCP server (15 tools, locked to read-only / paper-only)
tapehelm mcp config
tapehelm mcp serve --mode paper-only

# Split VPS / desktop mode (pure-Rust rustls TLS + ChaCha20-Poly1305 AEAD RPC)
tapehelm daemon --bind 0.0.0.0:7700 --broker kite --tls-cert cert.pem --tls-key key.pem --demo-replay
tapehelm connect --remote https://vps.example:7700 --token <hex-token>

# Safe TOML config (rejects credential keys) & read-only P&L watcher
tapehelm init
tapehelm watch --max-daily-loss 3000 --webhook https://hooks.example/alert

# Python SDK (abi3-py310)
uv venv .venv
PYO3_USE_ABI3_FORWARD_COMPATIBILITY=1 uvx maturin develop --manifest-path crates/th-py/Cargo.toml
python examples/python/vwap_reclaim_strategy.py
```

*(Help: `tapehelm <subcommand> --help` · Completions: `tapehelm completions <bash|zsh|fish|powershell>` · Version: `tapehelm --version`)*

---

## Documentation & License

- [Architecture & 16-Crate Map](docs/ARCHITECTURE.md)
- [Security Model & Threat Mitigations](docs/SECURITY.md)
- [Benchmarks & Differential Fuzzing](docs/BENCHMARKS.md)
- [Changelog](CHANGELOG.md) · [Contributing](CONTRIBUTING.md)

Licensed under the [Apache License, Version 2.0](LICENSE).
