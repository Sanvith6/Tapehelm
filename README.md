<div align="center">

# Tapehelm

**A fail-closed local safety firewall, two-key human approval gate, and 5-level L2 paper sandbox for Zerodha `kite-cli` and AI coding agents.**

<p>
  <a href="https://github.com/Sanvith6/Tapehelm/releases/tag/v0.5.0"><img src="https://img.shields.io/badge/release-v0.5.0-111114?style=flat-square&labelColor=09090B" alt="Release v0.5.0" /></a>
  <a href="https://github.com/Sanvith6/Tapehelm/actions/workflows/ci.yml"><img src="https://github.com/Sanvith6/Tapehelm/actions/workflows/ci.yml/badge.svg" alt="CI" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-111114?style=flat-square&labelColor=09090B" alt="Apache-2.0 License" /></a>
  <img src="https://img.shields.io/badge/unsafe%20Rust-0%20lines-10B981?style=flat-square&labelColor=09090B" alt="0 unsafe Rust" />
  <a href="https://github.com/Sanvith6/Tapehelm/attestations"><img src="https://img.shields.io/badge/provenance-SLSA%20v1-10B981?style=flat-square&labelColor=09090B" alt="SLSA v1 Provenance" /></a>
</p>

<p>
  <a href="#60-second-quickstart">Quickstart</a> ·
  <a href="#execution-modes">Modes</a> ·
  <a href="#architecture">Architecture</a> ·
  <a href="#engineering-guarantees--verifiable-trust">Verification</a> ·
  <a href="#scope--security-boundaries">Boundaries</a> ·
  <a href="docs/ADVANCED.md">Advanced</a>
</p>

</div>

<img src="docs/assets/two-key-approval.png" alt="Tapehelm Two-Key Human Approval banner and 5-level L2 Paper Sandbox in mock mode" width="100%" />

---

## Why Tapehelm

Prompt rules in a `SKILL.md` file are an honor system that context compaction, malformed tool calls, or prompt injection can ignore. Tapehelm sits locally between your terminal or AI agent and `kite-cli`:

- **Reads stay native:** `kite` market quotes, holdings, positions, `orders list`, `doctor`, and `--dry-run` pass straight through untouched.
- **Writes fail closed:** Every `--confirm` mutation across all 6 `kite-cli` write families (`orders`, `gtt`, `mf`, `portfolio authorise`, `watchlist`, `auth`) is intercepted before reaching Zerodha — simulated in `paper` mode by default, blocked in `readonly` mode, or gated behind an out-of-band human sign-off in `approve` mode.
- **Zero credential custody:** Tapehelm never reads, logs, or stores Zerodha passwords, TOTP seeds, or session tokens, and actively blocks agents from reading `config.json`, running `kite config show --reveal`, or exfiltrating `$KITE_CONFIG` / `$KITE_ACCESS_TOKEN`.
- **Zero telemetry, single binary:** One self-contained `~19.5 MB` Rust binary with an embedded UI and zero cloud uploads.

---

## Execution Modes

| Mode | Command | What happens on `kite ... --confirm` | Auto-Recap & Alerts |
| --- | --- | --- | --- |
| **`paper`** *(Default)* | `tapehelm mode paper` | Intercepts valid writes into the local 5-level L2 Paper Sandbox with post-April 2026 Indian statutory fees (`0` live orders). | Always safe default on clean hosts. |
| **`readonly`** *(Strict Firewall)* | `tapehelm mode readonly` | Hard-blocks every `--confirm` mutation across all 6 write families (`0` paper fills, `0` live orders). | Reads & `--dry-run` remain native. |
| **`approve`** *(Two-Key Human Gate)* | `tapehelm mode approve --max-order-value-inr 25000 --for 30m` | Pauses each valid command for 15–300s (default 60s) with a single-use 4-char code bound to exact `argv` SHA-256. Requires an interactive TTY to enable. | `--for <dur>` or `--until-close` (15:30 IST NSE close) auto-recaps back to `paper`. Approve via `localhost:7700` (opt-in browser Desktop Notification + chime) or terminal-only `tapehelm approve --watch`. |

---

## 60-Second Quickstart

### 1. Install (HTTPS-only, SHA-256 verified)

```sh
# Linux (static zero-glibc musl: x86_64 & aarch64) / macOS (Apple Silicon Rosetta 2 aware)
curl --proto '=https' --tlsv1.2 -sSf https://raw.githubusercontent.com/Sanvith6/Tapehelm/main/scripts/install.sh | sh
```

```powershell
# Windows (PowerShell)
irm https://raw.githubusercontent.com/Sanvith6/Tapehelm/main/scripts/install.ps1 | iex
```

<details>
<summary>Windows locked-binary upgrade note &amp; build from source</summary>

- **Windows MCP lock handling:** If an AI IDE is holding `tapehelm.exe` open via MCP, `install.ps1` safely renames the running file to `tapehelm.exe.old` and writes the new binary cleanly. Reload MCP in your IDE afterward.
- **Build from source:**

```sh
git clone https://github.com/Sanvith6/Tapehelm.git && cd Tapehelm
npm --prefix ui ci && npm --prefix ui run build
cargo build --release -p th-cli
```

</details>

### 2. Initialize, Shield & Launch

```sh
tapehelm init        # Auto-detect AI IDEs (Claude Code, Codex, Cursor, Antigravity), wire hooks + MCP, pick mode, run 5/5 self-test
tapehelm shield on   # Enable transparent, reversible PATH shim (~/.tapehelm/shield/bin); disable anytime with `tapehelm shield off`
tapehelm up          # Start the local console on http://127.0.0.1:7700 (or `tapehelm up --mock` for zero-login offline mode)
```

---

## Architecture

```mermaid
flowchart LR
  Caller["AI Agent / Terminal"] --> Entry["PreToolUse Hook / tapehelm shield"]
  Entry -- "reads / --dry-run" --> Kite["Real kite-cli (passthrough)"]
  Entry -- "--confirm writes" --> Guard["Guard Engine\nKill Switch · Zerodha 9/s 400/m 5000/d 25 mods\nSEBI 2026 MARKET/SL-M · INR Cap"]
  Guard -- "paper (default)" --> Paper["5-Level L2 Paper Sandbox + WAL"]
  Guard -- "readonly" --> Block["BLOCKED (0 fills, 0 live)"]
  Guard -- "approve (TTY-locked)" --> Gate["Two-Key Human Gate\n4-char code · exact argv SHA-256"]
  Gate -- "human approves" --> Kite
  Gate -- "reject / timeout" --> Block
```

---

## Highlights

### For AI Agent Users (Claude Code, Codex, Cursor, Antigravity)
- **Deterministic `PreToolUse` hooks:** `tapehelm agent install` wires native hooks (`exit 2` for Claude/Cursor/Codex; structured JSON `permissionDecision: "deny"` for Antigravity and `--claude-hook`).
- **15 local stdio MCP tools:** `tapehelm mcp serve` runs strictly `READ_ONLY` / `PAPER_ONLY` and shares live ledger and Kill Switch state with `tapehelm up` when running.
- **Credential & self-approval guards:** Blocks `kite/config.json` reads, `kite config show --reveal`, `$KITE_CONFIG` / `$KITE_ACCESS_TOKEN` overrides, and any piped/agent attempt to call `tapehelm approve` (`SELF_APPROVAL_BLOCKED`).
- **One-prompt pinned setup:** Paste into your agent using the immutable release tag:
  > Fetch `https://raw.githubusercontent.com/Sanvith6/Tapehelm/v0.5.0/skills/prompt.md` and follow it step by step to install Tapehelm, run `tapehelm init`, and verify protection.

### For `kite-cli` & NSE Traders
- **Transparent, reversible PATH shield:** `tapehelm shield on | off | status` wraps `kite` without aliases or wrapper habits; revert cleanly in one command.
- **5-level L2 Paper Sandbox:** Simulates `MARKET`, resting `LIMIT`, `SL`, `SL-M`, and `TRAILING_SL` orders against live 5-level depth with exact post-April 2026 Indian statutory fees (brokerage, STT, exchange txn, SEBI turnover, stamp duty, GST).
- **0-DTE-safe NIFTY Options GEX:** Computes strike-level dealer Gamma Exposure, Call/Put Walls, and Zero-Gamma Flip with a 1-minute floor on expiry day so Black-76 Greeks never blow up into `NaN`/`Inf`.
- **Zero-upload Tradebook Audit:** Parse Zerodha Console, Dhan, Fyers, and Upstox CSVs locally (`tapehelm audit --csv <file>` or drag-and-drop in the browser) for fee drag, IST hourly expectancy, tilt flags, and counterfactual daily-loss-cap savings.
- **Terminal-first daily ergonomics:** Clean 06:00 IST Kite session-expiry recovery banner, `tapehelm status`, `tapehelm kill` / `unkill`, `tapehelm approve --watch`, `tapehelm upgrade --check`, and `tapehelm completions <powershell|bash|zsh|fish>`.

<table>
  <tr>
    <td width="50%"><img src="docs/assets/paper-sandbox.png" alt="Tapehelm 5-Level L2 Paper Sandbox" width="100%" /><br /><sub><b>Paper Sandbox:</b> 5-level NSE depth, VWAP chart, virtual portfolio &amp; fee ledger.</sub></td>
    <td width="50%"><img src="docs/assets/tradebook-audit.png" alt="Tapehelm Zero-Upload Tradebook Audit" width="100%" /><br /><sub><b>Tradebook Audit:</b> Counterfactual daily-loss equity curve &amp; IST expectancy.</sub></td>
  </tr>
</table>

---

## Engineering Guarantees & Verifiable Trust

- **Memory & math invariants:** `0` lines of Rust `unsafe` across the workspace; strict fixed-point integer paise (`Price(i64)` scaled `×10_000`, `i64` balances, `i128` fee/notional/MTM/FIFO accumulators) with `f64` isolated strictly inside `crates/th-store/src/greeks.rs`.
- **Crash determinism:** 26-byte CRC32 binary WAL with torn-tail recovery, durable Kill Switch re-latch across restarts, and **`0 paise` accounting drift** across `1,000,000 × 2` seeded differential-fuzzed operations.
- **Automated verification:** **`208` automated tests** across `15/15` CI gates (`171` Rust workspace tests, `2` release soak tests, `17` UI unit tests, `1` live console contract test, `4` Python SDK tests, `13` Playwright Chromium E2E + `axe-core` WCAG 2.1 AA tests in Dark and Light themes).
- **5-check local self-test:** Run `tapehelm guard test` anytime to verify all 5 firewall invariants live on your machine (`5/5 [PASS]`).
- **Signed SLSA v1 provenance:** Verify any official `v0.5.0` release archive before unpacking:

```sh
gh attestation verify tapehelm-v0.5.0-<platform>.tar.gz \
  --repo Sanvith6/Tapehelm \
  --signer-workflow Sanvith6/Tapehelm/.github/workflows/release.yml
```

*(Replace `<platform>.tar.gz` with `x86_64-unknown-linux-musl.tar.gz`, `aarch64-unknown-linux-musl.tar.gz`, `aarch64-apple-darwin.tar.gz`, `x86_64-apple-darwin.tar.gz`, or `x86_64-pc-windows-msvc.zip`.)*

---

## Scope & Security Boundaries

Tapehelm is a local CLI and agent-harness guardrail, **not** an OS kernel sandbox or an exchange matching-engine replica.

**Outside Tapehelm's enforcement boundary:**
- Interactive `b` / `s` order hotkeys pressed inside `kite`'s full-screen terminal UI (`kite` TUI).
- Direct full-path binary invocations (e.g., `/usr/local/bin/kite ...`) that intentionally bypass the `tapehelm shield` `PATH` shim.
- Custom scripts or processes calling Zerodha/Dhan REST APIs directly using raw API tokens. For unattended autonomous agents, run the agent under a separate OS user or container without read access to `~/.config/kite/`.

**Paper simulator non-goals:**
- Does not model exchange top-of-book FIFO queue priority, hidden/iceberg liquidity, or broker RMS / SPAN / peak-margin rejections.
- Never offers auto-approve rules, batch approvals, trading signals, or return claims.

---

## Further Documentation

- [`docs/ADVANCED.md`](docs/ADVANCED.md) — OpenAlgo `/api/v1/*` adapter, Parquet historical replay, split-VPS ChaCha20 daemon, and Python SDK (`th-py`)
- [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) — 16-crate workspace map, WAL binary format, and thread/lock model
- [`docs/SECURITY.md`](docs/SECURITY.md) — Threat model, constant-time auth, CSP, and credential redaction
- [`docs/BENCHMARKS.md`](docs/BENCHMARKS.md) — Reproducible latency, WAL replay throughput, and 1M-op differential fuzzing numbers
- [`CHANGELOG.md`](CHANGELOG.md) — Release history (`v0.1.0` through `v0.5.0`)

Licensed under the [Apache License, Version 2.0](LICENSE).
