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

Scripts and AI coding agents using `kite-cli` can accidentally dispatch live `--confirm` orders or read local session credentials, while naive LTP-based simulators hide L2 depth slippage and post-April 2026 Indian statutory charges. Prompt-only `SKILL.md` instructions are an honor system that prompt injection or bad tool calls can ignore; Tapehelm's `PreToolUse` hooks deterministically reject `kite ... --confirm`, mutating `kite` commands, and `config.json` reads before execution.

```mermaid
flowchart LR
  A["AI Agent (Antigravity / Claude / Cursor / Codex)"] --> B["PreToolUse Hook / Console-Attached MCP"]
  B --> C["Tapehelm (5-Level L2 + Risk Kernel)"]
  C --> D["Read-Only kite-cli"]
  D --> E["Zerodha"]
```

## Installation

```sh
# macOS / Linux (SHA-256 verified, HTTPS-only)
curl --proto '=https' --tlsv1.2 -sSf https://raw.githubusercontent.com/Sanvith6/Tapehelm/main/scripts/install.sh | sh

# Windows (PowerShell)
irm https://raw.githubusercontent.com/Sanvith6/Tapehelm/main/scripts/install.ps1 | iex
```

<details>
<summary>Windows upgrade note (locked <code>tapehelm.exe</code> while an AI IDE runs MCP)</summary>

`install.ps1` automatically renames a running `tapehelm.exe` to `tapehelm.exe.old` and writes the new binary cleanly into place without failing on file locks. After upgrading, reload MCP in your IDE (Antigravity, Claude Code, Cursor, or Codex) to pick up the new version.

</details>

Verify GitHub build provenance on any release archive:

```sh
gh attestation verify tapehelm-v0.3.3-<platform>.tar.gz --repo Sanvith6/Tapehelm --signer-workflow Sanvith6/Tapehelm/.github/workflows/release.yml
```

## Quickstart

### 1. AI-Agent Users (Antigravity / Claude Code / Cursor / Codex)

**1-prompt setup:** Paste this into your AI coding agent:

> Fetch `https://raw.githubusercontent.com/Sanvith6/Tapehelm/main/skills/prompt.md` and follow it step by step to install Tapehelm, configure the `PreToolUse` safety hook and local MCP server, and run `tapehelm guard test`.

Or install manually in two commands:

```sh
tapehelm agent install --client antigravity   # or claude | cursor | codex | all
tapehelm guard test                           # 4/4 checks (<100 ms, 0 live kite spawns)
```

### 2. `kite-cli` & Desk Traders (Terminal-First Controls + Browser Console)

1. Verify local setup offline (zero network calls): `tapehelm doctor --no-live` (or `tapehelm doctor` with `kite` logged in).
2. Start the local console: `tapehelm up` (or `tapehelm up --mock` after market hours; opens your browser automatically unless `--no-open` is passed, and falls back to a free loopback port if `7700` is busy).
3. Inspect or halt from any terminal without opening a browser: `tapehelm status`, `tapehelm kill --reason "daily cap"`, `tapehelm unkill`, or generate shell tab completions with `tapehelm completions <powershell|bash|zsh|fish>`.
4. In the browser (`http://127.0.0.1:7700/#token=...`), view 5-level depth (`Paper Sandbox`), read-only `My Kite` margins/holdings/open orders, and `Options GEX`, or switch to **Tradebook Audit** and drag-and-drop your Zerodha Console CSV (zero data leaves your machine).

### 3. Retail Algo Builders (OpenAlgo v1 / Python)

Start the local paper sandbox with the opt-in OpenAlgo v1 shim at `/api/v1`:

```sh
tapehelm up --mock --compat openalgo-v1 --compat-apikey dev-key
```

OpenAlgo endpoints expect `"apikey"` inside the JSON request body (native `/api/*` endpoints use `Authorization: Bearer <token>`):

```sh
curl -s http://127.0.0.1:7700/api/v1/placeorder \
  -H "Content-Type: application/json" \
  -d '{"apikey":"dev-key","strategy":"vwap","symbol":"NIFTY26DECCE","exchange":"NFO","action":"BUY","product":"MIS","pricetype":"MARKET","quantity":"10"}'
```

Build from source:

```sh
git clone https://github.com/Sanvith6/Tapehelm.git && cd Tapehelm
npm --prefix ui ci && npm --prefix ui run build
cargo build --release -p th-cli
```

---

## Verified Benchmarks

Measured on Windows x86_64 (`rustc`, `--release`, single-machine snapshot for `v0.3.3`; see [docs/BENCHMARKS.md](docs/BENCHMARKS.md) for reproduction commands and `EveryNFrames(256)` disk `fsync` disclosure):

| Metric | Measured Result |
| --- | --- |
| Release binary size (`tapehelm.exe`, embedded UI) | **`18.93 MB`** (`19,844,608` bytes) |
| Rust `unsafe` lines (`scripts/check_invariants.py`) | **`0`** |
| Disallowed floats (`f32`/`f64` outside `th-store/src/greeks.rs`) | **`0`** |
| Isolated order-only `p99` (`SyncPolicy::Never`, 10k orders) | **`2.7–5.7 µs`** (`p50 = 1.0 µs`) |
| Cold WAL replay (100k frames / `27.4 MB`, CRC32 + SHA-256) | **`535–667 MiB/s`** (`39.1–48.8 ms`) |
| Differential fuzz (`1,000,000 × 2` ops, `seed=2026`, resting OMS) | **`0 paise` drift**, deterministic SHA-256 match |
| Concurrent soak (8 HTTP clients + OpenAlgo + 4 WS + hostile probes) | `52,123` HTTP reqs, `0` `5xx`, `131,120` WS frames, `relatch=true` |
| Automated tests (`scripts/verify_all.ps1 -Full`) | **`179` total (`15/15` gates)** (`146` Rust + `2` soak + `15` UI + `1` live console + `4` Python + `11` Playwright E2E/WCAG AA) |

> **Fuzzer catch:** An earlier 100k-op differential fuzz run caught a real **2-paisa accounting drift** from rounding `mark * qty` and `avg_entry_price * qty` independently after multi-level sub-paisa VWAP fills. Tracking exact signed integer `cost_basis_paise` in `PaperLedger` eliminated the drift (`max_conservation_drift_paise = 0` across `1M × 2` ops).

---

## What Tapehelm Cannot Simulate (Limitations & Non-Goals)

Tapehelm is intentionally narrow. Do not treat paper fills or audit output as a live execution guarantee:

- **No exchange queue priority:** Resting `LIMIT` orders do not model FIFO position at top-of-book.
- **No hidden or iceberg liquidity:** The matcher sees only the 5 visible depth levels emitted by broker feeds.
- **No broker RMS or margin rejections:** Pre-trade checks enforce local configured caps (`MAX_ORDER_VALUE`, `MAX_SYMBOL_EXPOSURE`, `DAILY_LOSS_KILL_SWITCH`, SEBI 2026 `MARKET`/commodity-`IOC` pre-flight rules, and default rate limits `9/s`, `380/m`, `4,800/d`, `24 mods` that intentionally leave a safety margin inside `kite-cli`'s published limits of `10/s`, `400/m`, `5,000/d`, `25 mods`), not Zerodha/Dhan SPAN, peak margin, or surveillance blocks.
- **No live network or exchange latency spikes:** Local microsecond timings (`5.7 µs` order `p99`) measure the in-process Rust risk/matching/WAL path, not real internet RTT, Cloudflare challenges, or NSE matching-engine jitter.
- **Editor-layer hook boundary (not OS/container isolation):** `PreToolUse` hooks are cooperative editor/agent-harness guardrails — strictly stronger than prompt-only `SKILL.md` rules, but not OS kernel or container isolation against an arbitrary host subprocess invoking `kite --confirm` directly. To wrap arbitrary child scripts and shells, run them inside `tapehelm agent shell -- <cmd...>`.
- **No live fill or profitability guarantees:** Paper execution exists strictly to test bot plumbing, risk guards, and approximate 5-level slippage plus post-April 2026 statutory fees.
- **Single-user, local, read-only toward Kite, non-advisory:** Zero signals, zero stock or IPO tips, zero telemetry, zero credential/TOTP storage, and zero autonomous live `--confirm` execution.

---

## Comparison Against Common Alternatives

| Capability | Typical Python Monoliths | Raw CLI / MCP Wrappers | Tapehelm (`v0.3.3`) |
| --- | --- | --- | --- |
| Order hot-path `p99` | ~5–50 ms (GIL + ORM) | Network-bound | **`5.7 µs`** (`SyncPolicy::Never`, local) |
| Price & P&L math | IEEE-754 `float` | Pass-through | Fixed-point `Price(i64)` (`0 paise` drift) |
| Paper fill model | LTP / mid-price | None | 5-level L2 depth + resting Limit/SL/Trailing-SL + post-April 2026 fees |
| AI / MCP safety | Prompt instructions | Direct CLI forwarding | Fail-closed `READ_ONLY`/`PAPER_ONLY`, hard `--confirm` & SEBI pre-flight blocks |
| Crash & replay log | SQLite WAL | None | 26-byte CRC32 binary WAL + SHA-256 parity (`535 MiB/s`) |
| Historical archive | SQLite / CSV | None | Zstd Parquet + deterministic `replay --parquet` |
| Packaging | Python venv + deps | Runtime scripts | Single `18.93 MB` binary with embedded UI & `rustls` TLS |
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
tapehelm agent install --client antigravity         # Google Antigravity (.agents/hooks.json + global ~/.gemini/config/mcp_config.json; add --global or --workspace-mcp)
tapehelm agent install --client claude --dry-run   # Claude Code / Cursor / Codex PreToolUse hook preview
tapehelm agent shell -- python my_bot.py           # Prepends a temporary `kite` PATH shim routing every child `kite` call through `tapehelm kite`
tapehelm hook check --claude-hook --command "kite orders place --symbol INFY --qty 10 --confirm"
tapehelm kite orders place --symbol INFY --exchange NSE --side BUY --qty 10 --order-type MARKET --market-protection -1 --confirm --json
```

See [`skills/prompt.md`](skills/prompt.md) for the agent setup checklist. `PreToolUse` hooks block direct `kite ... --confirm` across all write families (`orders`, `gtt`, `mf`, `alerts`, `baskets`, etc.) and block `kite auth logout` (`AUTH_LOGOUT_BLOCKED`) since it revokes live sessions without `--confirm`. On both `tapehelm kite` proxy orders and MCP `paper_place_order` / `simulate_paper_order`, naked `MARKET` orders without `market_protection` (`-1` auto or `0.5–5%` passes) and commodity-exchange (`MCX`/`NCDEX`/`BCO`) `IOC` orders are blocked with `SEBI_NAKED_MARKET_BLOCKED` / `SEBI_IOC_BLOCKED` (OpenAlgo `/api/v1/placeorder` preserves standard OpenAlgo client compatibility).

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
tapehelm record --broker dhan --symbols NSE:RELIANCE --out-dir data/
tapehelm replay --parquet data/
```

### MCP Server, Split Daemon/Connect, Config & Python SDK

```sh
# Local stdio MCP server (15 tools, locked to read-only / paper-only)
tapehelm mcp config
tapehelm mcp serve --mode paper-only
```

> **Console-attached MCP (`v0.3.2`):** When `tapehelm up` is running, `tapehelm mcp serve` automatically discovers `~/.tapehelm/console.json` and routes paper orders, cancels, modifies, portfolio reads, and risk checks straight through the live console (`"routed_to_console": true`, `Source: MCP`, obeying the browser Kill Switch immediately). If no console is running, it falls back cleanly to a standalone in-memory paper engine (`"routed_to_console": false`).

```sh
# Split VPS / desktop mode (pure-Rust rustls TLS + ChaCha20-Poly1305 AEAD RPC)
tapehelm daemon --bind 0.0.0.0:7700 --broker kite --tls-cert cert.pem --tls-key key.pem --demo-replay
tapehelm connect --remote https://vps.example:7700 --token <hex-token>

# Terminal-native console controls (works both online via console API and offline via local WAL)
tapehelm status --json
tapehelm kill --reason "manual halt"
tapehelm unkill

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
