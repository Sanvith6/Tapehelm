<div align="center">

<img src="docs/assets/banner.svg" alt="Tapehelm — Open-Source Safety Firewall, 5-Level L2 Paper Exchange & Behavioral Risk Auditor" width="100%" />

**The Open-Source Safety Firewall, 5-Level L2 Paper Exchange & Behavioral Risk Auditor for AI Agents and `kite-cli` / OpenAlgo Traders in India.**

<p>
  <a href="https://github.com/Sanvith6/Tapehelm/actions/workflows/ci.yml"><img src="https://github.com/Sanvith6/Tapehelm/actions/workflows/ci.yml/badge.svg" alt="CI" /></a>
  <a href="https://github.com/Sanvith6/Tapehelm/releases"><img src="https://img.shields.io/github/v/release/Sanvith6/Tapehelm?style=flat-square&color=111114&labelColor=09090B" alt="Release" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-111114?style=flat-square&labelColor=09090B" alt="License" /></a>
  <img src="https://img.shields.io/badge/unsafe-0%20lines-10B981?style=flat-square&labelColor=09090B" alt="Zero unsafe" />
  <img src="https://img.shields.io/badge/gates-15%2F15%20PASS-10B981?style=flat-square&labelColor=09090B" alt="15/15 gates PASS" />
</p>

<p>
  <a href="#installation">Install</a> ·
  <a href="#60-second-quickstart">60s Quickstart</a> ·
  <a href="skills/prompt.md">1-Paste Agent Setup</a> ·
  <a href="#verified-benchmarks">Benchmarks</a> ·
  <a href="docs/ARCHITECTURE.md">Architecture</a> ·
  <a href="docs/SECURITY.md">Security</a>
</p>

</div>

**1-paste setup for Claude Code / Cursor / Codex:** copy [`skills/prompt.md`](skills/prompt.md) into your AI agent, then verify in under 100 ms:

```text
$ tapehelm guard test
[PASS] 1/3 OS Hook Block (--confirm): direct exit 2 + --claude-hook deny (LIVE_CONFIRM_BLOCKED)
[PASS] 2/3 Credential Protection: blocked config.json (CREDENTIAL_FILE_BLOCKED) & token env (CREDENTIAL_ENV_BLOCKED)
[PASS] 3/3 Transparent Paper L2 Interception: paper=true live_confirm_blocked=true market_protection=-1 fees_paise=642 real_kite_spawns=0
$ tapehelm kite orders place --symbol INFY --qty 10 --market-protection -1 --confirm --json
{"paper":true,"intercepted_by":"tapehelm","live_confirm_blocked":true,"verdict":"ALLOWED",...}
```

---

## The Problem & Why Tapehelm

Indian retail systematic traders face two bad defaults: Python monoliths that suffer GIL and SQLite jitter while simulating fills at naive mid-prices without realistic statutory charges, and thin CLI/MCP wrappers that let scripts or AI agents accidentally dispatch live `--confirm` orders with no hard pre-trade risk kernel.

**Tapehelm** replaces both with a single **`18.42 MB`** Apache-2.0 Rust binary built around Zerodha `kite-cli` v0.2.9–v0.3.0+ and DhanHQ API v2: fixed-point integer math (zero floats on the hot path), 5-level L2 depth slippage with resting Limit/SL/Trailing-SL orders, post-April 2026 NSE/Zerodha statutory fees, a 26-byte CRC32 Write-Ahead Log, an embedded dual-theme obsidian/alabaster console, and a fail-closed AI risk kernel that physically blocks live mutations in safe modes.

| Capability | Python Monoliths (e.g. OpenAlgo) | Raw CLI / MCP Wrappers | Tapehelm (`v0.3.0`) |
| --- | --- | --- | --- |
| Isolated order hot-path `p99` | ~5–50 ms (GIL + ORM) | Network-bound | **`2.5–6.2 μs`** (`SyncPolicy::Never`) |
| Price & P&L arithmetic | IEEE-754 `float` | Pass-through | Fixed-point `Price(i64)` (`0 paise` drift) |
| Paper fill realism | LTP / mid-price | None | 5-level L2 depth + resting Limit/SL/Trailing-SL + post-April 2026 fees |
| AI / MCP safety model | Prompt discipline | Thin CLI forwarding | Fail-closed `READ_ONLY`/`PAPER_ONLY`, hard `--confirm` block |
| Crash & replay integrity | SQLite WAL | None | 26-byte CRC32 binary WAL + SHA-256 parity (`494–679 MiB/s`) |
| Historical warehouse | SQLite / CSV | None | Pure-Rust Zstd Parquet + deterministic `replay --parquet` |
| Deployment | Python venv + deps | Runtime scripts | Single `18.42 MB` binary w/ embedded dual-theme UI & pure-Rust TLS |
| License | Often GPL / AGPL | Varies | **Apache-2.0** |

---

## Installation

### One-Line Binary Install (SHA-256 Verified, HTTPS-Only)

```sh
# Linux / macOS
curl -fsSL https://raw.githubusercontent.com/Sanvith6/Tapehelm/main/scripts/install.sh | sh
```

```powershell
# Windows (PowerShell 5.1+)
irm https://raw.githubusercontent.com/Sanvith6/Tapehelm/main/scripts/install.ps1 | iex
```

Verify GitHub build provenance on any release archive:

```sh
gh attestation verify tapehelm-*.tar.gz --repo Sanvith6/Tapehelm
```

### Build from Source

```sh
git clone https://github.com/Sanvith6/Tapehelm.git
cd Tapehelm
npm --prefix ui ci && npm --prefix ui run build
cargo build --release -p th-cli
```

---

## 60-Second Quickstart

### 1. Counterfactual Trade Autopsy (Read-Only, Zero Broker Login Needed)

```sh
tapehelm audit --csv tests/fixtures/sample_console_tradebook.csv
```

<details>
<summary>Sample terminal output (bundled 18-fill NSE Equity / NFO Option fixture)</summary>

```text
============================================================
TAPEHELM 60-SECOND COUNTERFACTUAL TRADE AUTOPSY (READ-ONLY)
============================================================
Fills: 18 | Round-Trips: 9 | Open Lots: 0
Gross P&L:      -Rs 9710.00
Statutory Fees: Rs 481.22 (4.95% of |gross|)
Net P&L:        -Rs 10191.22
Win Rate:       44.44% | Profit Factor: 0.15
Max Drawdown:   Rs 12051.51
Revenge Flags:  2 (Size-Ups: 2)

--- Hourly Expectancy (IST) ---
Hour   Trades   Net P&L          Expectancy
09:00  4        -Rs 6353.22      -Rs 1588.30
10:00  2        -Rs 3157.76      -Rs 1578.88
11:00  1        Rs 1184.17       Rs 1184.17
14:00  1        -Rs 1071.37      -Rs 1071.37
15:00  1        -Rs 793.04       -Rs 793.04

--- Counterfactual Rules ---
Rule             Threshold    Kept/Skip  Sim Net P&L      Delta
DailyLossCap     INR 3000     5/4       -Rs 1697.97      Rs 8493.25
MaxDailyTrades   3/day        7/2       -Rs 8326.81      Rs 1864.41
NoLateEntries    14:30 IST    7/2       -Rs 8326.81      Rs 1864.41
============================================================
```

</details>

### 2. 100,000-Tick Chaos & Parquet Time-Machine Replay

```sh
tapehelm replay --chaos all --ticks 100000
tapehelm record --broker dhan --symbols NSE:RELIANCE --out data/
tapehelm replay --parquet data/
```

Runs `expiry-gamma-spike`, `rate-limit-429-storm`, and `ws-blackout-partial-race` (100k ticks each) in ~64–68 ms per scenario with deterministic SHA-256 state hashes, or replays any recorded Zstd Parquet file/partition directory byte-for-byte.

### 3. Local Obsidian Console & Opt-In OpenAlgo v1 Shim

```sh
# Offline demo console strictly bound to 127.0.0.1 with 256-bit per-launch token auth
tapehelm up --demo-replay --csv tests/fixtures/sample_console_tradebook.csv

# Mount opt-in OpenAlgo v1 compatibility shim at /api/v1 (routes strictly to PaperLedger + RiskKernel)
tapehelm up --demo-replay --compat openalgo-v1 --compat-apikey dev-key
```

### 4. Fail-Closed MCP Server (Claude Code / Cursor / Codex)

```sh
tapehelm mcp config
tapehelm mcp serve --mode paper-only
```

### 5. Headless Split Mode (Encrypted ChaCha20-Poly1305 RPC + Pure-Rust TLS)

```sh
# On VPS (pure-Rust rustls TLS + Protocol v2 AEAD RPC at /rpc/v1/sync)
tapehelm daemon --bind 0.0.0.0:7700 --broker kite --tls-cert cert.pem --tls-key key.pem --demo-replay

# On local desktop (encrypted remote write-forwarding by default; add --read-only for mirror-only 403 mode)
tapehelm connect --remote https://vps.example:7700 --token <hex-token>
```

### 6. Persistent Config (`tapehelm.toml`), Passive Guardian & Python SDK (`abi3-py310`)

```sh
# Generate a safe commented config (rejects forbidden secret keys) & run read-only P&L guardian
tapehelm init
tapehelm watch --max-daily-loss 3000 --webhook https://hooks.example/alert

# Python SDK (including Parquet Time-Machine replay)
uv venv .venv
PYO3_USE_ABI3_FORWARD_COMPATIBILITY=1 uvx maturin develop --manifest-path crates/th-py/Cargo.toml
python examples/python/vwap_reclaim_strategy.py
```

*(Subcommand help: `tapehelm <subcommand> --help` · Shell completions: `tapehelm completions <bash|zsh|fish|powershell>` · Version: `tapehelm --version`)*

---

## Verified Benchmarks

Measured on Windows x86_64 (`rustc 1.99.1`, `--release`, single-machine snapshots — see [docs/BENCHMARKS.md](docs/BENCHMARKS.md) for reproduction commands and `EveryNFrames(256)` disk `fsync` disclosure):

| Metric | Measured Result |
| --- | --- |
| Isolated order-only `p99` (`SyncPolicy::Never`, 10k consecutive orders) | **`2.5–6.2 μs`** (`p50 = 1.0–1.4 μs`) |
| Tick-only ingestion (100k L2 ticks) | **`1.09–1.97M ticks/s`** (`p99 = 0.4–1.1 μs`) |
| Cold WAL replay (100k frames / `27.4 MB`, CRC32 + SHA-256) | **`494–679 MiB/s`** (`38.47–52.86 ms`) |
| Differential fuzz endurance (`1,000,000 × 2` ops, `seed=2026`, resting OMS) | **`0 paise` drift** · `25,592` resting orders · `sha256` match |
| 15s concurrent soak (8 HTTP clients + OpenAlgo + 4 WS + hostile probes) | **`73,945` HTTP reqs**, **`0` `5xx`**, **`183,504` WS frames**, `relatch=true` |
| Dual-process `daemon` + `connect` burst (200 RPCs + mid-stream kill/restart) | **`314 / 314` frames**, byte-identical WAL SHA-256 |
| Automated tests (`scripts/verify_all.ps1 -Full`) | **`162` total (`15/15` gates)** (`129` Rust + `15` UI + `1` live console + `4` Python + `2` soak + `11` Playwright E2E/WCAG AA) |
| Safety invariants & binary footprint | **`0` Rust `unsafe`** · **`0` hot-path floats** · **`0` WCAG AA violations** · **`18.42 MB`** single binary |

> **Pre-`v0.1.0` fuzzer catch:** Our differential fuzzer caught a real **2-paisa accounting drift** caused by rounding `mark * qty` and `avg_entry_price * qty` independently after multi-level sub-paisa VWAP fills. Switching `PaperLedger` to exact signed integer `cost_basis_paise` eliminated the drift completely (**`0 paise` across 1M×2 fuzzed ops including resting `Limit`/`SL`/`SL-M`/`TrailingSL` modify & cancel**). See [docs/BENCHMARKS.md](docs/BENCHMARKS.md).

---

## What Shipped in `v0.3.0`

- **Hard OS-Level AI-Agent Firewall & Transparent `kite` Proxy (`th-risk`, `th-cli`):** `tapehelm hook check` (direct exit `2` + Claude Code `--claude-hook` `PreToolUse` JSON deny), `tapehelm agent install`, `tapehelm guard test`, and transparent `tapehelm kite` L2 paper interception covering `gtt place`, `watchlist`, `portfolio authorise`, `--market-protection`, live console Kill Switch routing, and case-preserving positional `cancel`/`modify` IDs.
- **Resting OMS Hardening & WAL Recovery (`th-book`, `th-server`):** Empty-depth market-closed `LIMIT`/`SL`/`SL-M` parking, honest `BLOCKED (NO_LIQUIDITY)` for empty-depth `MARKET` orders, backwards-compatible WAL open-order recovery across restarts, and collision-free synthetic subscription tokens (`910_000+`).
- **15-Tool MCP, Auto-Discovery & Agent Mission Control (`th-mcp`, `th-server`, `ui/`):** Zero-OAuth local `tapehelm mcp`, `~/.tapehelm/console.json` live auto-discovery, Tab 3 Agent Mission Control + 3-tab setup modal, nearest-rank latency percentiles, and WAL Kill Switch latch reason + IST timestamp.
- **Zero-Flag UX, Live `kite 0.3.0` & 11-Test Playwright Suite:** Bare `tapehelm` startup, in-browser symbol search, Entry Thesis memory, local HTML5 Canvas Viral Proof Cards (`Mask ₹`), `Demo · Paper` vs `Live · Paper` status pill, SSRF-guarded `tapehelm watch --webhook`, live authenticated `NSE:INFY` / `NIFTY` Crores GEX verification, and 11 Chromium Playwright + `@axe-core/playwright` WCAG 2.1 AA suites.

---

## Documentation

- [Architecture & 16-Crate Map](docs/ARCHITECTURE.md)
- [Security Model & Threat Mitigations](docs/SECURITY.md)
- [Benchmarks & Differential Fuzzing](docs/BENCHMARKS.md)
- [Changelog](CHANGELOG.md) · [Contributing](CONTRIBUTING.md) · [Launch Kit](docs/LAUNCH_KIT.md)

---

## Safety, Compliance & License

Tapehelm is strictly a **local-first verification engine, realistic paper-trading simulator, and read-only trade forensics tool**.
- No unattended live auto-execution (`READ_ONLY` and `PAPER_ONLY` physically reject live broker mutations and `--confirm`).
- No credential, password, TOTP, or broker session token storage.
- No signal marketplace, advisory claims, or telemetry phone-home.

Licensed under the [Apache License, Version 2.0](LICENSE).
