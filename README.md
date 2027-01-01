<div align="center">

<img src="docs/assets/banner.svg" alt="Tapehelm — Zero-unsafe Rust AI-agent safety guardrail, 5-level L2 paper sandbox, and local tradebook auditor for Zerodha kite-cli" width="100%" />

**Zero-unsafe Rust AI-agent safety guardrail, 5-level L2 paper sandbox, and local tradebook auditor for Zerodha `kite-cli`.**

<p>
  <a href="https://github.com/Sanvith6/Tapehelm/actions/workflows/ci.yml"><img src="https://github.com/Sanvith6/Tapehelm/actions/workflows/ci.yml/badge.svg" alt="CI" /></a>
  <a href="https://github.com/Sanvith6/Tapehelm/releases"><img src="https://img.shields.io/github/v/release/Sanvith6/Tapehelm?style=flat-square&color=111114&labelColor=09090B" alt="Release" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-111114?style=flat-square&labelColor=09090B" alt="License" /></a>
  <img src="https://img.shields.io/badge/unsafe-0%20lines-10B981?style=flat-square&labelColor=09090B" alt="Zero unsafe" />
  <img src="https://img.shields.io/badge/gates-15%2F15%20PASS-10B981?style=flat-square&labelColor=09090B" alt="15/15 gates PASS" />
</p>

<p>
  <a href="#installation--supply-chain-verification">Install</a> ·
  <a href="#quickstart">Quickstart</a> ·
  <a href="#why-rust--engineering-design">Why Rust</a> ·
  <a href="#limitations-non-goals--recommended-safe-setup">Limitations</a> ·
  <a href="docs/ADVANCED.md">Advanced</a> ·
  <a href="docs/ARCHITECTURE.md">Architecture</a> ·
  <a href="docs/SECURITY.md">Security</a>
</p>

</div>

Tapehelm solves two concrete local problems for Indian traders and AI coding agents:

1. **Deterministic Safety Firewall, Two-Key Human Approval Gate & L2 Paper Sandbox for `kite-cli`:** Blocks accidental live `kite --confirm` mutations across all 6 official write families, `kite auth login`/`logout`, and `config.json` credential reads; simulates orders in `paper` mode by default against 5-level NSE depth and post-April 2026 Indian statutory charges, or requires an out-of-band 4-character human sign-off (`tapehelm mode approve`) before any single live command executes.
2. **100% Local, Zero-Upload Indian Tradebook Auditor:** Parses Zerodha Console, Dhan, Fyers, and Upstox CSVs locally to measure statutory-fee drag, behavioral tilt, and counterfactual daily-loss-cap savings without uploading trade history anywhere.

Prompt-only `SKILL.md` rules are an honor system that context compaction, bad tool calls, or prompt injection can silently ignore; Tapehelm enforces deterministic `PreToolUse` hooks, a reversible `tapehelm shield` `PATH` shim, anti-self-approval guards, and a fail-closed `READ_ONLY`/`PAPER_ONLY` local MCP server before a command ever executes.

<img src="docs/assets/paper-sandbox.png" alt="Tapehelm Paper Sandbox — 5-level L2 depth, live VWAP chart, paper order ticket, and virtual portfolio" width="100%" />

```mermaid
flowchart LR
  A["AI Agent / Terminal"] --> B["PreToolUse Hook / tapehelm shield"]
  B --> C["Tapehelm (Paper L2 default OR Two-Key Human Approval Gate)"]
  C --> D["Read-Only / Approved kite-cli"]
  D --> E["Zerodha"]
```

---

## Installation & Supply-Chain Verification

### Option A: Verified Release Binary + SLSA Provenance (Recommended)

Download the archive and `SHA256SUMS.txt` for your platform from [GitHub Releases (`v0.5.0`)](https://github.com/Sanvith6/Tapehelm/releases/tag/v0.5.0) (static `linux-x86_64-musl`, static `linux-aarch64-musl`, `macos-arm64`, `macos-x86_64`, `windows-x86_64`), then verify GitHub build provenance before unpacking:

```sh
gh attestation verify tapehelm-v0.5.0-<platform>.tar.gz \
  --repo Sanvith6/Tapehelm \
  --signer-workflow Sanvith6/Tapehelm/.github/workflows/release.yml
```

### Option B: One-Line Installer (SHA-256 Verified, HTTPS-Only)

```sh
# macOS / Linux (strict POSIX /bin/sh — Ubuntu dash compatible)
curl --proto '=https' --tlsv1.2 -sSf https://raw.githubusercontent.com/Sanvith6/Tapehelm/main/scripts/install.sh | sh

# Windows (PowerShell)
irm https://raw.githubusercontent.com/Sanvith6/Tapehelm/main/scripts/install.ps1 | iex
```

<details>
<summary>Windows upgrade note (locked <code>tapehelm.exe</code> while an AI IDE runs MCP)</summary>

`install.ps1` automatically renames a running `tapehelm.exe` to `tapehelm.exe.old` and writes the new binary cleanly into place without failing on file locks. After upgrading, reload MCP in your IDE (Antigravity, Claude Code, Cursor, or Codex) to pick up the new version.

</details>

<details>
<summary>Build from source</summary>

```sh
git clone https://github.com/Sanvith6/Tapehelm.git && cd Tapehelm
npm --prefix ui ci && npm --prefix ui run build
cargo build --release -p th-cli
```

</details>

---

## Quickstart

### Track 1 — `kite-cli` & AI-Agent Protection (Paper Sandbox + Two-Key Human Approval)

**1-prompt setup (pinned to immutable release tag `v0.5.0`):** Paste this into Antigravity, Claude Code, Cursor, or Codex:

> Fetch `https://raw.githubusercontent.com/Sanvith6/Tapehelm/v0.5.0/skills/prompt.md` and follow it step by step to install Tapehelm, run `tapehelm init`, and verify protection.

*(Pinning to `v0.5.0` rather than `main` prevents an agent from pulling mutable instructions between releases.)*

Or run the 1-command onboarding directly in your terminal:

```sh
# 1. Auto-detect AI IDEs (Antigravity, Claude Code, Cursor, Codex), wire hooks + MCP, pick mode, and run 5/5 guard test
tapehelm init

# 2. Restart/reload MCP in your AI IDE, then optionally enable transparent terminal-wide `kite` protection:
tapehelm shield on           # reversible PATH shim (~/.tapehelm/shield/bin); revert anytime with `tapehelm shield off`

# 3. Choose one of three explicit fail-closed execution modes:
tapehelm mode paper                                                   # Default: L2 paper sandbox (0 live orders)
tapehelm mode readonly                                                # Strict: blocks ALL --confirm writes (0 paper fills)
tapehelm mode approve --max-order-value-inr 25000 --for 30m           # Two-Key Human Approval (auto-recaps to paper after 30m)
tapehelm mode approve --max-order-value-inr 25000 --until-close       # Auto-recaps at 15:30 IST NSE close
```

- **Silent zero-browser mode vs. local console:** `tapehelm hook check`, `tapehelm kite`, `tapehelm shield`, and `tapehelm mcp serve` work headlessly in `paper` or `readonly` mode (zero live orders). Run `tapehelm up` for the visual 4-tab desk, Kill Switch, opt-in browser Desktop Notification + chime alerts, and **Pending Live Approval** banner — or stay 100% in the terminal with `tapehelm approve --watch`.
- **Terminal-native controls (no browser required):**

```sh
tapehelm doctor --no-live --json        # Offline config, hook & MCP check (0 network calls)
tapehelm status --json                  # Live console or offline WAL Kill Switch + P&L summary
tapehelm kill --reason "manual halt"    # Immediately latch Kill Switch (console API or offline WAL)
tapehelm unkill                         # Clear paper Kill Switch
tapehelm approvals                      # List pending live approvals + 4-char confirmation codes
tapehelm approve --watch                # Interactive terminal approval queue (TTY-locked, no browser needed)
tapehelm approve APR-000001             # Interactive TTY single-use sign-off (rejects piped stdin)
tapehelm reject APR-000001              # Reject pending live command
tapehelm upgrade --check                # Check GitHub Releases for newer Tapehelm versions (--json supported)
tapehelm completions powershell         # Offline shell completions (powershell|bash|zsh|fish)
```

### Track 2 — Zero-Upload Indian Tradebook Auditor (No Broker Login Needed)

1. Start the local console in offline demo mode: `tapehelm up --mock` (or run headless in the terminal with `tapehelm audit --csv tests/fixtures/sample_console_tradebook.csv`).
2. Open the **Tradebook Audit** tab in the browser (`http://127.0.0.1:7700/#token=...`).
3. Drag-and-drop your Zerodha Console, Dhan, Fyers, or Upstox tradebook CSV to inspect exact post-April 2026 statutory-fee drag, IST hourly expectancy, behavioral tilt flags, counterfactual daily-loss-cap savings (`+₹8,493.25` on the bundled 18-fill sample), and local Proof Card PNG export. Zero trade data leaves your machine.

<img src="docs/assets/tradebook-audit.png" alt="Tapehelm Tradebook Audit — Counterfactual daily-loss equity curve, statutory fees, and IST hourly expectancy" width="100%" />

> **Using OpenAlgo `/api/v1/*`, Parquet historical replay, split-VPS ChaCha20 daemon, or the Python SDK?**
> See [`docs/ADVANCED.md`](docs/ADVANCED.md) for full configuration and command references.

---

## Why Rust / Engineering Design

Tapehelm is written in zero-`unsafe` Rust for **accounting correctness, crash determinism, and single-binary auditability** — not HFT latency marketing.

| Design Dimension | Typical Python Paper Scripts | Tapehelm (`v0.5.0`) |
| --- | --- | --- |
| **Accounting correctness** | IEEE-754 `float` rounding drift | Fixed-point integer paise (`Price(i64)` scaled `×10_000`, `i64` ledger balances, `i128` notional/fee/MTM/FIFO accumulators) — **`0 paise` drift across `1M × 2` differential-fuzzed ops** |
| **Crash safety & replay** | Volatile in-memory state or ad-hoc SQLite | 26-byte CRC32 binary WAL with torn-tail recovery, SHA-256 replay parity, and durable Kill Switch re-latch across restarts |
| **Auditability & supply chain** | Virtualenv + transitive package tree | Single **`~19.5 MB`** static binary (static Linux `musl` x86_64/arm64, macOS universal targets, Windows x64; `0` Rust `unsafe` lines, `0` disallowed floats, `200+` automated tests across `15/15` gates, GitHub SLSA provenance) |
| **India-specific fidelity** | LTP fills / generic or US fee models | 5-level NSE depth + resting `LIMIT`/`SL`/`SL-M`/`TRAILING_SL`, post-April 2026 Indian statutory charges, SEBI 2026 naked-`MARKET`/`SL-M` & commodity-`IOC` pre-flight checks (`tapehelm kite` + MCP), and Zerodha Kite rate caps (`9/s`, `400/m`, `5,000/d`, `25` mods/order) |
| **License** | Often GPL / AGPL | **Apache-2.0** |

> **What differential fuzzing actually caught:** An earlier 100k-op differential fuzz run caught a real **2-paisa accounting drift** from rounding `mark * qty` and `avg_entry_price * qty` independently after multi-level sub-paisa VWAP fills. Tracking exact signed integer `cost_basis_paise` in `PaperLedger` eliminated the drift (`max_conservation_drift_paise = 0` across `1M × 2` ops).

*Note on speed:* Local risk/matching hot-path latency (`2.7–5.7 µs` order `p99`, `535–667 MiB/s` cold WAL replay) is secondary in practice because LLM tool calls take seconds and broker REST calls take tens to hundreds of milliseconds. Full reproduction commands and `EveryNFrames(256)` disk `fsync` numbers live in [`docs/BENCHMARKS.md`](docs/BENCHMARKS.md).

---

## Scope, Boundaries & Recommended Safe Setup

Tapehelm enforces local guardrails on **CLI `--confirm` writes via `tapehelm shield` (`PATH` shim) and AI-agent `PreToolUse` hooks, local stdio MCP tools, and credential-leak commands** (`config.json`, `KITE_ACCESS_TOKEN`, `KITE_CONFIG`, `--config`, `config show --reveal`). What sits **outside** its boundary: interactive `b`/`s` hotkeys inside `kite`'s full-screen TUI, direct full-path binary invocations that bypass `PATH`, and custom scripts calling Zerodha REST APIs directly with raw tokens.

Tapehelm is also intentionally narrow as a simulator — do not treat paper fills or audit output as a live execution guarantee:

- **No exchange queue priority:** Resting `LIMIT` orders do not model FIFO position at top-of-book.
- **No hidden or iceberg liquidity:** The matcher sees only the 5 visible depth levels emitted by broker feeds.
- **No broker RMS or margin rejections:** Pre-trade checks enforce local configured caps (`MAX_ORDER_VALUE`, `MAX_SYMBOL_EXPOSURE`, `DAILY_LOSS_KILL_SWITCH`, rate limits, and SEBI 2026 `MARKET`/commodity-`IOC` pre-flight rules), not Zerodha/Dhan SPAN, peak margin, or surveillance blocks.
- **No auto-approve, batch approvals, or advisory claims:** Every live command in `approve` mode requires an explicit single-use 4-character human confirmation bound to the exact `argv` SHA-256. Zero signals, zero stock/IPO tips, zero telemetry, and zero credential/TOTP storage.
- **Harness-layer guardrails (not OS/container isolation):** `PreToolUse` hooks, `tapehelm shield`, and `tapehelm agent shell` `PATH` shims are local agent-harness guardrails — strictly stronger than prompt-only `SKILL.md` rules, but not OS kernel or container isolation against an arbitrary script calling `subprocess.run` on an absolute `kite` path or making direct HTTP requests if Zerodha tokens sit in environment variables or shell history.
- **CLI subcommand boundary (not full-screen TUI keystrokes):** `tapehelm shield` intercepts CLI write subcommands (`kite orders place ... --confirm`, `kite config show --reveal`, etc.), not interactive keystrokes placed inside `kite`'s full-screen terminal UI (`kite` TUI).

### Recommended Safe Setup

1. Enable `tapehelm shield on` (or run custom scripts inside `tapehelm agent shell -- <cmd>`) so child `kite` invocations route through `tapehelm kite`.
2. Keep Zerodha/Kite API tokens and `config.json` out of shell environment variables, repository `.env` files, and shell history.
3. Keep `paper` mode as your daily default, and only opt into `tapehelm mode approve` alongside `tapehelm up` and an explicit `--max-order-value-inr` fat-finger cap.
4. For fully unattended autonomous loops, run the agent under a separate OS user or container with no read access to `~/.config/kite/`.

---

## Documentation & License

- [Advanced Workflows (OpenAlgo, Parquet, Split-VPS, Python SDK)](docs/ADVANCED.md)
- [Architecture & 16-Crate Map](docs/ARCHITECTURE.md)
- [Security Model & Threat Mitigations](docs/SECURITY.md)
- [Benchmarks & Differential Fuzzing](docs/BENCHMARKS.md)
- [Changelog](CHANGELOG.md) · [Contributing](CONTRIBUTING.md)

Licensed under the [Apache License, Version 2.0](LICENSE).
