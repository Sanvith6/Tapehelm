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

1. **Local AI-Agent Safety Guardrail & L2 Paper Sandbox for `kite-cli`:** Blocks accidental live `kite --confirm` mutations, `kite auth logout`, and `config.json` credential reads while simulating orders against 5-level NSE depth and post-April 2026 Indian statutory charges.
2. **100% Local, Zero-Upload Indian Tradebook Auditor:** Parses Zerodha Console, Dhan, Fyers, and Upstox CSVs locally to measure statutory-fee drag, behavioral tilt, and counterfactual daily-loss-cap savings without uploading trade history anywhere.

Prompt-only `SKILL.md` rules are an honor system that context compaction, bad tool calls, or prompt injection can silently ignore; Tapehelm enforces deterministic `PreToolUse` hooks, a `PATH`-shimmed `agent shell`, and a fail-closed `READ_ONLY`/`PAPER_ONLY` local MCP server before a command ever executes.

<img src="docs/assets/paper-sandbox.png" alt="Tapehelm Paper Sandbox — 5-level L2 depth, live VWAP chart, paper order ticket, and virtual portfolio" width="100%" />

```mermaid
flowchart LR
  A["AI Agent (Antigravity / Claude / Cursor / Codex)"] --> B["PreToolUse Hook / agent shell / Console-Attached MCP"]
  B --> C["Tapehelm (5-Level L2 + Risk Kernel)"]
  C --> D["Read-Only kite-cli"]
  D --> E["Zerodha"]
```

---

## Installation & Supply-Chain Verification

### Option A: Verified Release Binary + SLSA Provenance (Recommended)

Download the archive and `SHA256SUMS.txt` for your platform from [GitHub Releases (`v0.3.3`)](https://github.com/Sanvith6/Tapehelm/releases/tag/v0.3.3) (`linux-x86_64`, `macos-arm64`, `macos-x86_64`, `windows-x86_64`), then verify GitHub build provenance before unpacking:

```sh
gh attestation verify tapehelm-v0.3.3-<platform>.tar.gz \
  --repo Sanvith6/Tapehelm \
  --signer-workflow Sanvith6/Tapehelm/.github/workflows/release.yml
```

### Option B: One-Line Installer (SHA-256 Verified, HTTPS-Only)

```sh
# macOS / Linux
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

### Track 1 — AI-Agent & `kite-cli` Safety + Paper Sandbox

**1-prompt setup (pinned to immutable release tag `v0.3.3`):** Paste this into Antigravity, Claude Code, Cursor, or Codex:

> Fetch `https://raw.githubusercontent.com/Sanvith6/Tapehelm/v0.3.3/skills/prompt.md` and follow it step by step to install Tapehelm, configure the `PreToolUse` safety hook and local MCP server, and run `tapehelm guard test`.

*(Pinning to `v0.3.3` rather than `main` prevents an agent from pulling mutable instructions between releases.)*

Or configure manually in the terminal:

```sh
# 1. Install PreToolUse hook + local stdio MCP server (prints a client-specific MCP reload hint)
tapehelm agent install --client antigravity   # or claude | cursor | codex | all

# 2. Run the 4-check zero-side-effect self-proof (<100 ms, 0 live kite spawns)
tapehelm guard test

# 3. Wrap custom Python/shell scripts so child `kite` calls route through `tapehelm kite`
tapehelm agent shell -- python my_bot.py
```

- **Silent zero-browser mode vs. local console:** `tapehelm hook check`, `tapehelm kite`, `tapehelm agent shell`, and `tapehelm mcp serve` work completely headlessly with zero browser tabs. When you want the live 4-tab UI, run `tapehelm up` (auto-opens your browser unless `--no-open` or `CI=true` is set, and falls back automatically to a free loopback port if `7700` is busy). When `tapehelm up` is running, both `tapehelm kite` and `tapehelm mcp serve` attach automatically via `~/.tapehelm/console.json` (`"routed_to_console": true`, obeying the Kill Switch immediately).
- **Terminal-native controls (no browser required):**

```sh
tapehelm doctor --no-live --json        # Offline config, hook & MCP check (0 network calls)
tapehelm status --json                  # Live console or offline WAL Kill Switch + P&L summary
tapehelm kill --reason "manual halt"    # Immediately latch Kill Switch (console API or offline WAL)
tapehelm unkill                         # Clear paper Kill Switch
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

| Design Dimension | Typical Python Paper Scripts | Tapehelm (`v0.3.3`) |
| --- | --- | --- |
| **Accounting correctness** | IEEE-754 `float` rounding drift | Fixed-point integer paise (`Price(i64)` scaled `×10_000`, `i64` ledger balances, `i128` notional/fee/MTM/FIFO accumulators) — **`0 paise` drift across `1M × 2` differential-fuzzed ops** |
| **Crash safety & replay** | Volatile in-memory state or ad-hoc SQLite | 26-byte CRC32 binary WAL with torn-tail recovery, SHA-256 replay parity, and durable Kill Switch re-latch across restarts |
| **Auditability & supply chain** | Virtualenv + transitive package tree | Single **`18.93 MB`** static binary (`0` Rust `unsafe` lines, `0` disallowed floats, `179` automated tests across `15/15` gates, GitHub SLSA provenance) |
| **India-specific fidelity** | LTP fills / generic or US fee models | 5-level NSE depth + resting `LIMIT`/`SL`/`SL-M`/`TRAILING_SL`, post-April 2026 Indian statutory charges, SEBI 2026 naked-`MARKET` & commodity-`IOC` pre-flight checks (`tapehelm kite` + MCP), and default rate caps (`9/s`, `380/m`, `4,800/d`, `24` mods) intentionally inside `kite-cli` limits (`10/s`, `400/m`, `5,000/d`, `25` mods) |
| **License** | Often GPL / AGPL | **Apache-2.0** |

> **What differential fuzzing actually caught:** An earlier 100k-op differential fuzz run caught a real **2-paisa accounting drift** from rounding `mark * qty` and `avg_entry_price * qty` independently after multi-level sub-paisa VWAP fills. Tracking exact signed integer `cost_basis_paise` in `PaperLedger` eliminated the drift (`max_conservation_drift_paise = 0` across `1M × 2` ops).

*Note on speed:* Local risk/matching hot-path latency (`2.7–5.7 µs` order `p99`, `535–667 MiB/s` cold WAL replay) is secondary in practice because LLM tool calls take seconds and broker REST calls take tens to hundreds of milliseconds. Full reproduction commands and `EveryNFrames(256)` disk `fsync` numbers live in [`docs/BENCHMARKS.md`](docs/BENCHMARKS.md).

---

## Limitations, Non-Goals & Recommended Safe Setup

Tapehelm is intentionally narrow. Do not treat paper fills or audit output as a live execution guarantee:

- **No exchange queue priority:** Resting `LIMIT` orders do not model FIFO position at top-of-book.
- **No hidden or iceberg liquidity:** The matcher sees only the 5 visible depth levels emitted by broker feeds.
- **No broker RMS or margin rejections:** Pre-trade checks enforce local configured caps (`MAX_ORDER_VALUE`, `MAX_SYMBOL_EXPOSURE`, `DAILY_LOSS_KILL_SWITCH`, rate limits, and SEBI 2026 `MARKET`/commodity-`IOC` pre-flight rules), not Zerodha/Dhan SPAN, peak margin, or surveillance blocks.
- **No live order routing or advisory claims:** Zero signals, zero stock/IPO tips, zero telemetry, zero credential/TOTP storage, and zero autonomous live `--confirm` execution.
- **Harness-layer guardrails (not OS/container isolation):** `PreToolUse` hooks and `tapehelm agent shell` `PATH` shims are local agent-harness guardrails — strictly stronger than prompt-only `SKILL.md` rules, but not OS kernel or container isolation against an arbitrary script calling `subprocess.run` on an absolute `kite` path or making direct HTTP requests if Zerodha tokens sit in environment variables or shell history.

### Recommended Safe Setup

1. Run AI-generated or custom Python/shell scripts inside `tapehelm agent shell -- <cmd>` so child `kite` calls route through `tapehelm kite`.
2. Keep Zerodha/Kite API tokens and `config.json` out of shell environment variables, repository `.env` files, and shell history.
3. Separate daily research/agent sessions from live manual trading terminals — never leave an unattended agent inside a shell with unguarded live write credentials.
4. For fully unattended autonomous loops, run the agent under a separate OS user or container with no read access to `~/.config/kite/`.

---

## Documentation & License

- [Advanced Workflows (OpenAlgo, Parquet, Split-VPS, Python SDK)](docs/ADVANCED.md)
- [Architecture & 16-Crate Map](docs/ARCHITECTURE.md)
- [Security Model & Threat Mitigations](docs/SECURITY.md)
- [Benchmarks & Differential Fuzzing](docs/BENCHMARKS.md)
- [Changelog](CHANGELOG.md) · [Contributing](CONTRIBUTING.md)

Licensed under the [Apache License, Version 2.0](LICENSE).
