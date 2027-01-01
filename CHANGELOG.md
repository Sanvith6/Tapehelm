# Changelog

All notable changes to **Tapehelm** are documented in this file.
Format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.5.0] - 2026-12-30

Core "Pen Cap" completion: 3-mode guard engine (`readonly` / `paper` / `approve`) with deterministic auto-recap timers, terminal-only `tapehelm approve --watch`, opt-in browser Desktop Notification + chime alerts, exact Zerodha rate limits + `SL-M` protection, 0-DTE GEX safety, `tapehelm upgrade`, and static Linux `musl` (`x86_64` + `aarch64`) release binaries.

### Added
- **Three-Mode Guard Engine & Auto-Recap Timer (`th-risk`, `th-cli`, `th-server`, `th-mcp`):**
  - Added strict `GuardMode::ReadOnly` (`tapehelm mode readonly`) blocking every mutating `--confirm` write with `READ_ONLY_MODE_BLOCKED` (`paper: false`, `real_kite_spawns: 0`) while allowing reads and `--dry-run`.
  - Added `--for <DURATION>` (`15m`, `30m`, `1h`, `2h`) and `--until-close` (`15:30:00 IST` NSE close with `15m` post-close fallback) to `tapehelm mode approve` plus an interactive auto-recap prompt (default `30m`). Expired `approve` windows fail closed to `paper` on load and persist `AUTO_RECAPPED_EXPIRED`.
  - Updated interactive `tapehelm init` with the 3-mode picker (`Paper` / `Read-Only` / `Live + Two-Key Approval`) and exposed `expires_at_epoch_ms` / `remaining_secs` across `mode --json`, `/api/health`, and MCP `check_risk_status`.
- **Unmissable Approval UX & Terminal Watch Mode (`th-cli`, `ui/`):**
  - Added TTY-locked `tapehelm approve --watch` for browserless terminal approval queues.
  - Added opt-in **Alerts: Off / On** toggle (`localStorage`-persisted) firing OS `Notification` + subtle two-tone Web Audio API chime for new pending live approvals, plus TopBar `READ-ONLY`, live countdown `LIVE · 2-KEY (<timer>)`, and IST NSE session state (`NSE: Pre-Open` / `NSE Feed: Live` / `NSE: Closed (Last Tick)`) indicators.
- **`tapehelm upgrade` & Static Linux `musl` Releases (`th-cli`, `.github/workflows/`, `scripts/install.sh`):**
  - Added `tapehelm upgrade [--check] [--version <X.Y.Z>] [--json]` with SHA-256 verification on Unix and PowerShell installer guidance on Windows, plus updated `tapehelm completions <bash|zsh|fish|powershell>`.
  - Upgraded Linux release binaries to statically linked `x86_64-unknown-linux-musl` and `aarch64-unknown-linux-musl` (verified zero `glibc` dependency in CI & Release), added Apple Silicon Rosetta 2 detection and `TAPEHELM_VERSION` normalization in POSIX `scripts/install.sh`.

### Fixed
- **Zerodha Rate Limits, `SL-M` Protection & Credential Hardening (`th-risk`):**
  - Added distinct deterministic rate-limit rules (`RATE_LIMIT_MINUTE_EXCEEDED` at `400/min`, `RATE_LIMIT_DAILY_EXCEEDED` at `5,000/day`, `MAX_ORDER_MODS_EXCEEDED` at `25` mods/order).
  - Extended SEBI 2026 `SEBI_NAKED_MARKET_BLOCKED` to cover naked `SL-M` orders without `--market-protection`.
  - Blocked `kite --config <path>` (`CREDENTIAL_CONFIG_FLAG_BLOCKED`) and `$KITE_CONFIG` (`CREDENTIAL_ENV_BLOCKED`) exfiltration attempts.
- **0-DTE GEX Safety & Kite Session-Expiry Recovery (`th-store`, `th-server`, `ui/`):**
  - Clamped 0-DTE time-to-expiry to a `>= 1 minute` floor (`1 / 525_600` years) and guarded denominators so expiry-day options never produce `NaN`/`Inf`.
  - Exposed `kite_session_status: "active" | "expired" | "mock"` in `/api/health` and rendered a calm inline recovery banner in `My Kite` when the daily Zerodha session expires.

## [0.4.1] - 2026-12-30

Institutional Obsidian Desk / Kite Studio UI overhaul, credential-reveal & `--confirm` variant hardening (`5/5` guard test), interactive `tapehelm init` mode & PATH shield onboarding, per-strike GEX Zero-Gamma Flip + directional wall badges, Codex TOML & global Antigravity hooks, and always-visible Two-Key Approval UX.

### Added
- **Interactive First-Run Onboarding (`th-cli`):**
  - Added `--mode paper|approve` (fail-closed `TTY_REQUIRED` on non-TTY or `--json`) and interactive TTY mode & PATH shield prompts to `tapehelm init`.
  - Added OS-aware `PATH fix:` output (`$env:Path = ...` on Windows PowerShell, `export PATH=...` on Unix).
- **Institutional UI & Two-Key Approval UX (`ui/`, `th-server`, `th-mcp`):**
  - Refined Obsidian Desk (Dark) and Kite Studio (Light) themes with stepped hairline surfaces, 50px underline-tab TopBar, separate `Feed` vs. clickable read-only Execution Mode popover (`PAPER ONLY` / `LIVE · 2-KEY APPROVAL`), dynamic `document.title` pending-approval alerts, and always-visible **Two-Key Live Approvals** + **Recent Approval History** table in `AI Firewall`.
  - Exposed `guard_mode`, `max_order_value_paise`, `approval_ttl_secs`, `approval_ready`, and `live_order_workflow` in MCP `check_risk_status` (with clean fallback to `risk_config.max_order_value_paise` on fresh hosts) and actionable `LIVE_CONFIRM_BLOCKED` guidance.

### Fixed
- **Credential Reveal & `--confirm` Hardening (`th-risk`, `th-cli`):**
  - Hard-blocked `kite config show --reveal` / `--reveal=true` / `--show-token` (`CREDENTIAL_REVEAL_BLOCKED`) and `--confirm=true` / `--confirm=1` variants while keeping redacted `kite config show` allowed; upgraded `tapehelm guard test` to `5/5` checks.
- **Options GEX Zero-Gamma Flip & Directional Wall Badges (`th-store`, `th-mcp`, `ui/`):**
  - Replaced cumulative-sum flip detection with per-strike `net_gex_inr` sign-crossover interpolation nearest to spot (`solve_gamma_flip`).
  - Fixed inverted Put/Call OI wall badges and regime summary copy (`OVERHEAD PUT OI` when `put_wall > spot`, `BELOW SPOT CALL OI` when `call_wall < spot`) across both the browser UI and MCP `get_gex_regime`.
- **Codex & Antigravity Installers (`th-cli`):**
  - Fixed `--client codex` to write Windows-safe single-quoted TOML `[mcp_servers.tapehelm]` into `~/.codex/config.toml` without touching `~/.claude/*`.
  - Switched Antigravity's default hook location to global `~/.gemini/config/hooks.json` instead of workspace-local `.agents/hooks.json`.

## [0.4.0] - 2026-12-28

Two-Key Human-in-the-Loop Approval Gate, transparent reversible `tapehelm shield`, one-command `tapehelm init`, full 6-family `kite-cli` write parity, anti-tamper hooks, and strict POSIX `install.sh` (`19.36 MB` single binary, `15/15` gates PASS, `192` automated tests).

### Added
- **Two-Key Human Approval Engine (`th-risk::guard_mode`, `th-server::approvals`, `th-cli`, `ui/`):**
  - Added TTY-locked `~/.tapehelm/guard_mode.json` (`GuardMode::Paper` default, `GuardMode::Approve` opt-in via interactive TTY `tapehelm mode approve --max-order-value-inr <rupees> --ttl <15..=300>` requiring verbatim `APPROVE`).
  - Added 7 authenticated `/api/approvals/*` endpoints (`X-Tapehelm-Token` & `Authorization: Bearer`) with length-prefixed canonical `argv` SHA-256, CSPRNG 4-char confirmation codes (omitted from `POST /api/approvals` and `/status`), strict single-use atomic `claim` (`APPROVAL_ALREADY_CONSUMED`), and WAL `SessionMarker` audit trail.
  - Added interactive TTY CLI (`tapehelm approvals`, `tapehelm approve <id>`, `tapehelm reject <id>`) and browser **Pending Live Approval** banner + Tab 3 approval history panel (WCAG 2.1 AA verified).
- **Transparent Reversible `tapehelm shield` (`th-kite`, `th-cli`):**
  - Added `tapehelm shield on | off | status` managing `~/.tapehelm/shield/bin` (`kite.cmd` / POSIX `kite`) and `~/.tapehelm/shield.json`, plus central anti-recursion real-`kite` resolution in `KiteAdapter::from_env` and a hard `TAPEHELM_SHIELD_DEPTH` recursion guard.
- **One-Command Onboarding (`tapehelm init`):**
  - Upgraded `tapehelm init [--client auto|antigravity|claude|cursor|codex|all] [--shield] [--json]` to check `PATH`, detect `kite-cli`, sync dual Antigravity directories (`~/.gemini/config/` & `~/.gemini/antigravity/`), run `4/4 guard test`, and print plain-English next steps (preserving `--out`/`--defaults`/`--force` for `tapehelm.toml`).
- **Full 6-Family Write Parity & Anti-Tamper Hooks (`th-risk`):**
  - Covered all 6 official `kite-cli` write families (`orders`, `gtt`, `portfolio convert`, `alerts create|modify|enable|disable|delete`, `watchlist`, `request post|put|delete`), `AUTH_LOGIN_BLOCKED` & `AUTH_LOGOUT_BLOCKED`, `--dry-run` precedence in `tapehelm kite`, `$(...)`/backtick/Windows-path subshells, and anti-self-approval rules (`SELF_APPROVAL_BLOCKED`, `GUARD_TAMPER_BLOCKED`, `GUARD_CONFIG_TAMPER_BLOCKED`).

### Fixed
- **Strict POSIX `scripts/install.sh` (`dash` on Ubuntu/Debian):**
  - Removed all bashisms (`#!/bin/sh`, `set -eu`, `[ ... ]`, `=`, no `pipefail`/`[[`), added fail-closed `latest` tag validation, and added a permanent POSIX linter in `scripts/test_installers.py`.

## [0.3.3] - 2026-12-28

Terminal-native `status`/`kill`/`unkill` controls, zero-friction `tapehelm up` (auto-open + smart port fallback), `tapehelm agent shell` subprocess `PATH` shim, and client-specific MCP reload hints (`18.93 MB` single binary, `15/15` gates PASS, `179` automated tests).

### Added
- **Terminal-Native `kite-cli` Controls (`th-cli`):**
  - Added `tapehelm status [--wal <path>] [--json]` reporting live console URL, Kill Switch state, open positions, realized/unrealized P&L, equity, and firewall verdicts (falling back cleanly to offline WAL Kill Switch inspection).
  - Added `tapehelm kill [--reason "..."] [--wal <path>] [--json]` and `tapehelm unkill [--wal <path>] [--json]` operating live via the console API or durably via offline WAL `SessionMarker` records.
  - Updated `tapehelm completions <powershell|bash|zsh|fish>` with all `v0.3.3` subcommands and flags (zero login required).
- **Zero-Friction `tapehelm up` (`th-cli`):**
  - Automatically opens the console URL in the default browser on interactive runs (skipped with `--no-open`, `CI=true`, `TAPEHELM_NO_OPEN=1`, `--port 0`, or non-TTY stdout).
  - Automatically falls back to a free loopback port (`127.0.0.1:0`) when default port `7700` is busy (unless `--port` / `TAPEHELM_PORT` / config port is explicitly pinned), writing the actual bound URL to `~/.tapehelm/console.json`.
- **Subprocess-Level Protection (`th-cli`):**
  - Added `tapehelm agent shell [-- <cmd...>]` creating a temporary `kite` PATH shim (`kite.cmd` on Windows, `kite` on Unix) that routes every child `kite` invocation through `tapehelm kite` while pinning `TAPEHELM_KITE_BIN` to prevent recursion.
- **Client-Specific MCP Reload Hints (`th-cli`):**
  - `tapehelm agent install --client <antigravity|claude|cursor|codex|all>` now prints a tailored 1-line MCP reload step after installation.

## [0.3.2] - 2026-12-28

Console-attached MCP state sharing, clean MCP quote/GEX schemas, idiomatic `kite-cli` parity, OpenAlgo `MIS` product tracking, and lock-free Windows upgrades (`18.83 MB` single binary, `15/15` gates PASS, `176` automated tests).

### Added
- **Console-Attached MCP (`th-mcp`, `th-server`):**
  - `tapehelm mcp serve` now auto-discovers a running loopback console via `~/.tapehelm/console.json` (`TAPEHELM_CONSOLE_FILE` / `TAPEHELM_TOKEN`) and routes `paper_place_order`, `simulate_paper_order`, `paper_modify_order`, `paper_cancel_order`, `get_paper_portfolio`, `get_portfolio`, and `check_risk_status` through the live console (`routed_to_console: true`, `Source: MCP`, immediate browser Kill Switch enforcement), with graceful standalone fallback (`routed_to_console: false`) when no console is running.
- **Unified SEBI 2026 Pre-Flight Guard & `kite auth logout` Protection (`th-risk`, `th-mcp`):**
  - Enforced `SEBI_NAKED_MARKET_BLOCKED` (`market_protection`: `-1` auto or `0.5-5%` buffer) and `SEBI_IOC_BLOCKED` on MCP `paper_place_order` / `simulate_paper_order` alongside `tapehelm kite`.
  - Added dedicated `AUTH_LOGOUT_BLOCKED` firewall rule in `PreToolUse` blocking AI agents from revoking live Zerodha sessions via `kite auth logout` (plus `baskets` mutation coverage).
- **`kite-cli`-Native Ergonomics & OpenAlgo `MIS` Parity (`th-cli`, `th-server`, `th-compat`):**
  - Added `--mock` alias for `--demo-replay` on `tapehelm up` and offline `tapehelm doctor --no-live` (validates local config, version, hooks, and MCP without spawning `kite`).
  - Tracked per-position `Product` (`MIS` / `CNC` / `NRML` / `MTF`) in `EngineState` so OpenAlgo `POST /api/v1/positionbook` preserves `"product": "MIS"`.
- **Lock-Free Windows Upgrades (`scripts/install.ps1`):**
  - Automatically renames a running/locked `tapehelm.exe` to `tapehelm.exe.old` before writing the upgraded binary, with AST + rename verification in `scripts/test_installers.py`.

### Fixed
- **Clean MCP JSON Schemas (`th-mcp`):**
  - Eliminated Rust `Option` debug leaks (`Some(...)` / `None`) from `get_gex_regime.regime_summary`.
  - Added formatted 4-decimal rupee strings (`last_price`, `price`) alongside exact integer `_e4` fields (`last_price_e4`, `price_e4`) in `get_quote`.

## [0.3.1] - 2026-12-28

Read-only `My Kite` account strip, plain-English UI clarity, SEBI 2026 retail algo pre-flight guard, dynamic live symbol resubscription, native Google Antigravity hook/MCP support, and signed release provenance (`18.68 MB` single binary, `15/15` gates PASS, `170` automated tests).

### Added
- **Read-Only `My Kite` Account Summary (`th-kite`, `th-server`, `ui/`):**
  - Added timeout-bounded `KiteAdapter::account_snapshot` (`user margins`, `portfolio holdings`, `orders list`) with exact `i128` paise reconciliation across `CNC + t1_quantity + collateral_quantity + MTF` holdings and top-5 summary sorting.
  - Added authenticated `GET /api/kite/account` (15s TTL cache, `?refresh=1`, `4s` per-command timeout via `spawn_blocking`, stale-snapshot preservation, and `200 OK` disconnected fallback in demo/unauthenticated mode) wired to a compact read-only strip + expandable holdings drawer on Tab 1.
- **SEBI 2026 Retail Algo Pre-Flight Guard (`th-risk`, `th-cli`, `ui/`):**
  - Added `sebi_algo_guard: bool` (default `true`) on `RiskConfig` and pure `check_sebi_algo_preflight` blocking naked `MARKET` orders lacking `--market-protection` (`-1` auto and `1..=100` pass) with `SEBI_NAKED_MARKET_BLOCKED`, and commodity-exchange (`MCX`/`NCDEX`/`BCO`) `IOC` orders with `SEBI_IOC_BLOCKED`.
- **Dynamic Live `kite stream ticks` Resubscription (`th-server`, `th-cli`, `th-mock-kite`):**
  - Added `live_subscriptions` watch channel (`MAX_LIVE_SUBSCRIPTIONS = 25`, case-insensitive dedup preserving `NSE:`/`BSE:` prefixes) on `EngineState` and `run_kite_stream_supervisor` (`250 ms` debounce coalescing, clean child termination, and immediate zero-backoff respawn on `POST /api/market/subscribe`).
- **Native Google Antigravity Hook & Global MCP Support (`th-cli`, `skills/`):**
  - Added `--format <auto|claude|cursor|antigravity>` to `tapehelm hook check` with auto-detection of `toolCall` `PreToolUse` payloads and strict exit `0` fail-closed JSON output (`{"decision":"allow"}` / `{"decision":"deny","reason":"..."}`).
  - Extended `tapehelm agent install --client <claude|cursor|codex|antigravity|all>` to merge workspace `.agents/hooks.json` + global `~/.gemini/config/mcp_config.json` (`["mcp", "serve", "--mode", "paper-only"]`, optional `--workspace-mcp`), expanded `tapehelm guard test` to 4/4 checks, and aligned `skills/prompt.md` + `skills/tapehelm/SKILL.md`.
- **Signed Release Build Provenance (`.github/workflows/release.yml`, `README.md`):**
  - Added `id-token: write` / `attestations: write` and `actions/attest-build-provenance@v4` over `*.tar.gz`, `*.zip`, and `SHA256SUMS.txt` with pinned `gh attestation verify` instructions.

### Changed
- **Plain-English UI Clarity & Polish (`ui/`):**
  - Renamed workspace tabs to **Paper Sandbox**, **Options GEX**, **AI Firewall**, and **Tradebook Audit**, replaced `WAL #` with `Log #` (with tooltip), added `Virtual Cash` / `5-level depth + NSE fees` subtitles, GEX glossary strip, `Beyond Range` zero-gamma wording, wrapped Verdict Log `Reason` cells (`.th-cell-wrap`), unambiguous sample tradebook badge, and updated `<title>` to `Tapehelm — AI Firewall & L2 Paper Sandbox`.
- **Documentation De-Hype (`README.md`, `docs/ARCHITECTURE.md`):**
  - Replaced marketing phrasing with direct systems-engineering language, synced crate/CLI/MCP architecture truth, and added an explicit **What Tapehelm Cannot Simulate (Limitations & Non-Goals)** section.

## [0.3.0] - 2026-12-27

AI-agent OS safety firewall, transparent `kite` L2 paper sandbox, resting OMS hardening, and live `kite 0.3.0` end-to-end verification (`18.42 MB` single binary, `15/15` gates PASS, `162` automated tests).

### Added
- **Hard OS-Level AI-Agent Firewall (`th-risk`, `th-cli`):**
  - `tapehelm hook check` (direct exit `2` + Claude Code `--claude-hook` `PreToolUse` JSON `permissionDecision: "deny"` exit `0`), `tapehelm agent install` (non-destructive Claude Code / Cursor hook + skill installer), and zero-side-effect `tapehelm guard test [--json]`.
- **Transparent `tapehelm kite` L2 Paper Sandbox Proxy (`th-risk`, `th-cli`):**
  - Full `kite 0.3.0` mutation interception (including `gtt place`, `watchlist`, `portfolio authorise`, `--market-protection`), live running console Kill Switch routing (`/api/paper/proxy-order`), strict `--order-type` / fixed-point price validation, and case-preserving positional `orders cancel|modify <order_id>` routing.
- **Zero-OAuth MCP, Auto-Discovery & Agent Mission Control (`th-mcp`, `th-server`, `ui/`):**
  - 15-tool zero-OAuth local `tapehelm mcp` server, `~/.tapehelm/console.json` (`TAPEHELM_CONSOLE_FILE`) live loopback auto-discovery, Tab 3 Agent Mission Control with 3-tab setup modal, nearest-rank latency percentiles, and WAL-persisted Kill Switch latch reason + IST timestamp.
- **Zero-Flag UX, Search, Proof Cards & Webhook Guard (`th-cli`, `th-server`, `ui/`):**
  - Bare zero-flag `tapehelm` startup, in-browser live symbol search (`GET /api/market/search`, `POST /api/market/subscribe`), Entry Thesis position memory, local HTML5 Canvas Viral Proof Cards (`Mask ₹`), `Demo · Paper` vs `Live · Paper` TopBar status pill, and SSRF-guarded `tapehelm watch --webhook`.
- **Verification & Live Parity (`ui/e2e/`, `th-cli/tests/`, `th-server/tests/`):**
  - Live `kite 0.3.0` authenticated verification (`NSE:INFY`, live `NIFTY` Crores GEX chain) and 11-test Playwright Chromium E2E + `axe-core` WCAG 2.1 AA suite including live CLI-to-browser reload verification (`162` total automated tests, `73,945` soak HTTP reqs, `0` `5xx`).

### Fixed
- **Resting OMS Hardening (`th-book`, `th-server`):** Empty-depth market-closed `LIMIT`/`SL`/`SL-M` orders now park cleanly in `open_orders` instead of aborting with `NoLiquidity`; empty-depth `MARKET` orders honestly record `BLOCKED (NO_LIQUIDITY)` instead of a misleading `ALLOWED` verdict.
- **WAL Open-Order Recovery (`th-server`):** Added backwards-compatible `PAPER_ORDER_OPEN|`, `PAPER_ORDER_MODIFIED|`, and `PAPER_ORDER_CLOSED|` `SessionMarker` recovery preserving resting orders, notes, and `order_seq` across restarts with zero binary WAL format changes.
- **Collision-Free Synthetic Subscription Tokens (`th-server`):** `api_market_subscribe` allocates non-colliding synthetic tokens (`910_000+`) when a catalog token (e.g., `408_065`) is already bound to a different active symbol such as demo-replay `NFO:NIFTY26DECCE`.
- **Test Console Isolation (`th-cli/tests/`, `ui/e2e/`, `ui/scripts/`, `scripts/`):** Isolated `TAPEHELM_CONSOLE_FILE` across automated tests so test suites never mutate or discover a user's live `~/.tapehelm/console.json`.

## [0.2.3] - 2026-12-26

Live Zerodha `kite 0.3.0` production wire compatibility, guided terminal UX, and quant-display precision (`17.64 MB` single binary, `15/15` gates PASS, `138` automated tests).

### Added
- **Live Zerodha `kite 0.3.0` Wire Compatibility (`th-kite`, `th-server`, `th-cli`, `th-mock-kite`):**
  - `doctor` parser supporting `kite 0.3.0` (`ok`, `api.ok`, `auth.access_token.present`, redacted `auth.user_id`) and mapping non-zero logged-out responses cleanly to `KiteError::MissingSession`.
  - Zero-float `options chain` parser supporting `kite 0.3.0` `rows`/`spot` schemas, decimal-encoded `oi` (`1901380.0`), dynamic IST `days_to_expiry`, and default NSE/BSE lot sizes (`NIFTY=65`, `BANKNIFTY=30`, `FINNIFTY=60`, `MIDCPNIFTY=120`, `SENSEX=20`, `BANKEX=30`).
  - Batch `kite --json market quote <SYMBOLS...>` startup resolution (`resolve_symbols_via_quote` + `kite 0.3.0` `matches[0]` fallback) populating `token_to_symbol` (`408065 -> NSE:INFY`) and auto-syncing the Paper Order Ticket `Symbol` + `Exchange`.
- **Guided Terminal UX & Quant-Display Precision (`ui/`, `th-server`, `th-risk`):**
  - Pure `BigInt` Crores formatter (`formatCompactInr`: `+₹19,315.8 Cr` with exact rupee `title` tooltips), 4-regime Spot-vs-Flip directional summary banner (`buildGexRegimeSummary`), accessible `?` KPI tooltips, explicit `Gamma (×10⁻⁶)` + `Call Θ` units, and live `/api/gex?underlying=` selector (`NIFTY`, `BANKNIFTY`, `FINNIFTY`, `SENSEX`).
  - Paper-only WAL-audited `POST /api/risk/kill-switch/reset` (`KILL_SWITCH:RESET_PAPER`, `403` outside `PAPER_ONLY`) wired to a single canonical `TopBar` `Disarm (Paper)` control.
  - Calm NSE market-closed L2 depth notice fitting cleanly above the fold, interactive Risk Kernel empty state (`Fire Test Order` / `Test Firewall Block` + accessible `Connect Bot / MCP` modal), and `Sample Tradebook — upload your CSV` → `Uploaded CSV` source pill.

## [0.2.2] - 2026-12-26

Dual-theme UI elevation, WCAG 2.1 AA compliance, and real-browser Playwright E2E suite (`15/15` gates PASS, `131` automated tests).

### Added
- **Dual-Theme Engine (`ui/`):** Obsidian Dark & Alabaster Daylight (`data-theme="dark" | "light"`), persisted in `localStorage` before first paint, Sun/Moon toggle + `Alt+T` shortcut, and `1`–`4` global workspace tab shortcuts.
- **Playwright + `@axe-core/playwright` Browser E2E Suite (`ui/e2e/`):** 10 end-to-end tests against the real compiled `tapehelm` binary covering auth hash stripping, Dark/Light persistence, live chart sync, full order lifecycle (`Limit` → `Modify` → `Cancel` → `Market` → `Flatten`), 2-step Kill Switch firewall block, synthetic GEX, 4-broker CSV uploads, 4-viewport mobile/desktop overflow checks, and zero critical/serious WCAG 2.1 AA violations. Wired into `scripts/verify_all.ps1` (`-Browser` / `-Full`) and `.github/workflows/ci.yml` (`ui-browser-e2e`).

### Fixed
- **Synthetic NIFTY Lot Size (`th-server`):** Updated `build_demo_option_chain` NIFTY `lot_size` to `65` (current NSE F&O spec).
- **L2 Chart Legend Sync & GEX Put Wall (`ui/`):** Synchronized non-hovering chart readout via `resolveChartReadout` and added matching `SUPPORT` badge on `Top Put OI Wall`.
- **Multi-Broker CSV Badge & Mobile/WCAG Polish (`ui/`):** Fixed spaced Dhan/Upstox CSV header detection (`DHAN HQ` / `UPSTOX`), fixed `390px` mobile topbar overflow, and deepened Dark/Light semantic tokens for `>= 4.5:1` WCAG 2.1 AA contrast.

## [0.2.1] - 2026-12-25

Patch release polishing the embedded obsidian trading terminal (`ui/`), offline demo GEX rendering, and Windows installer UX (`17.54 MB` single binary, `12/12` standard gates, `120` total automated tests).

### Added
- **Institutional Obsidian Terminal UI Overhaul (`ui/`):**
  - Replaced wireframe views with stepped obsidian modular components: `TopBar` (sticky command bar, inline geometric SVG icons, accessible `tablist` keyboard nav, contextual `DEMO REPLAY` vs `KITE LIVE`/`KITE OFFLINE` pill, 2-step `CONFIRM LATCH?` kill switch), `L2Workspace` (proportional 5-level depth bars, bid/ask imbalance meter, click-to-load Limit Price, synced intraday LTP + dashed VWAP SVG chart with wrap-around reset, unified tabbed blotter with inline `Modify`/`Cancel`/`Flatten`, amber/crimson firewall-test submit state when kill switch is latched), `GexWorkspace` (diverging signed GEX SVG bars, `SPOT`/`FLIP` badges, keyboard/hover strike inspector), `RiskWorkspace` (`—` empty latency state, filterable verdict feed), and `AuditWorkspace` (full-width `ResizeObserver` dual-curve counterfactual equity SVG + above-the-fold hourly IST expectancy profile).
- **Offline Demo Synthetic GEX Fallback (`th-server`, `th-cli`):**
  - In `--demo-replay` mode when live `kite` is absent or offline, `GET /api/gex` now returns a deterministic 11-strike integer-only Black-76 synthetic option chain (`is_synthetic: true`, rendered with a `DEMO SYNTHETIC` badge). Non-demo mode continues returning `502 Bad Gateway` untouched.

### Fixed
- Fixed Windows `scripts/install.ps1` to refresh the active PowerShell session `$env:Path` immediately after updating User `PATH` and normalized non-ASCII punctuation to plain ASCII to prevent PowerShell 5.1 mojibake.

## [0.2.0] - 2026-12-25

Major feature and hardening release closing Phase 5 (`17.47 MB` single binary with pure-Rust TLS, `14/14` verification gates, `115` total automated tests).

### Added
- **Resting Order Book & Real OpenAlgo v1 OMS (`th-book`, `th-server`, `th-compat`):**
  - Full resting order lifecycle (`MARKET`, `LIMIT`, `SL`, `SL-M`, `TRAILING_SL`) with order notes and `POST /api/paper/order/:order_id/cancel` and `POST /api/paper/order/:order_id/modify`.
  - Real OpenAlgo v1 `placeorder` (`complete`/`open`/`trigger pending`), `modifyorder` (risk-revalidated against `RiskKernel` and `KILL_SWITCH:LATCHED`), `cancelorder` (`404` on unknown ID), `cancelallorder` (real count/IDs), and `orderbook`.
  - Added `Segment::FnoOptionsExercise` applying post-April 1, 2026 **`0.15%` STT** on exercised ITM option settlement value (nearest-rupee integer rounding).
- **4-Broker Auto-Detect Tradebook CSV Audit (`th-audit`):**
  - Automatic header detection for `ZerodhaConsole`, `Dhan`, `Fyers`, and `Upstox` CSV formats with UTF-8 BOM safety, flexible Indian timestamp parsing, and `broker_format` in `AuditReport`.
- **Parquet Time-Machine Replay (`th-store`, `th-cli`, `th-py`):**
  - Added `read_ticks_parquet_path` (single file or sorted directory tree) and `tapehelm replay --parquet <file-or-dir>`.
  - Exposed `ReplayRunner.run_parquet(path, strategy)` in the Python SDK with deterministic replay test coverage.
- **Encrypted Remote Write-Forwarding (`th-sync`, `th-server`, `th-cli`):**
  - Added `CancelPaperOrder` and `ModifyPaperOrder` RPC variants alongside `SubmitPaperOrder` and `TripKillSwitch`.
  - `tapehelm connect` now forwards local UI orders, cancels, modifies, and kill-switch trips over encrypted `/rpc/v1/sync` by default (with `--read-only` opt-in for mirror-only `403` mode).
- **Live DhanHQ v2 Read-Only Market Feed (`th-dhan`, `th-cli`):**
  - Added supervised `DhanStreamHandle` / `DhanStreamKiller` polling strictly read-only `GET /marketfeed/quote` under `DhanRatePacer` (`0` live `POST /orders`), wired into `up --symbols` and `record`.
- **Production VPS Hardening (`th-sync`, `th-server`, `th-cli`):**
  - Upgraded `th-sync` to **Protocol v2** (`17`-byte header `[dir:1 | session_id:8 | counter:8]`, per-session HKDF-SHA256 subkey `info = b"tapehelm-sync-v2" || session_id`, and true `SessionLruTable` LRU eviction).
  - Added pure-Rust `tokio-rustls` (`ring`, zero OpenSSL) TLS support on `daemon` (`--tls-cert` / `--tls-key`) and a fail-closed guard blocking non-loopback `--compat openalgo-v1` without TLS or explicit `--allow-insecure-http`.
- **Persistent Config, Guardian & UI (`th-cli`, `ui/`):**
  - Zero-float `tapehelm.toml` loader (fails closed on forbidden secret keys), `tapehelm init`, subcommand-aware `--help`, and passive read-only `tapehelm watch` with HTTPS/loopback webhook guard.
  - Multi-symbol L2 selector, order-type/trigger/trailing-offset/note ticket controls, Open Orders table with one-click cancel, 120-tick monochrome SVG LTP/VWAP sparkline, and dynamic `audit.max_daily_loss_paise` curve.

### Changed
- Extended `diff_fuzz` to exercise resting `LIMIT`, `SL`, `SL-M`, `TRAILING_SL`, modify, and cancel paths (`0 paise` drift across 100k and 1M×2 runs).
- Verified **`14/14`** gates in `scripts/verify_all.ps1 -Full` (`101` Rust workspace + `7` UI + `1` live console + `4` Python SDK + `2` release soak = `115` tests).

### Fixed
- Fixed `scripts/verify_all.ps1` PowerShell 5.1 single-failure `.Count` handling.
- Fixed Upstox ISO-8601 `Trade Time` detection in `th-audit`.
- Upgraded `arrow-array`, `arrow-schema`, and `parquet` to `60.2.0` (removing `thrift` and updating `zstd 0.14.6` / `zstd-safe 8.5.0` / `zstd-sys 2.2.1`), setting **MSRV `1.88+`** to resolve all RustSec advisories cleanly.

### Hardening Patch (Post-Audit `v0.2.0`)
- **F1 (`th-server` / `th-sync`):** Authenticate AEAD Poly1305 tag + full header AAD on a peeked/ephemeral `ReplayGuard` **before** calling `SessionLruTable::touch_or_insert` (zero unauthenticated LRU eviction).
- **F4 (`th-server` / `th-cli`):** Support `https://` loopback `Origin`s and direct non-loopback VPS `Host` headers on `build_daemon_router_for_bind(..., true)` while keeping strict loopback-only `Host` on console routers and rejecting missing/malformed `Host` or cross-site `Origin` (`403`).
- **F5 (`th-cli`):** Added `--config <path>` support to `tapehelm doctor` (fails closed on forbidden secret keys).
- **F7 (`th-server`):** `sanitize_note` now strips all ASCII/Unicode control characters (`\x00`, `\r`, `\n`, `\x1b` ANSI escapes) before trimming and capping at 160 chars.
- **F8 (`th-server`):** Offloaded `api_audit_csv` parsing and audit computation to `tokio::task::spawn_blocking`.

## [0.1.0] - 2026-12-25

Initial public release of **Tapehelm** — a single-binary (`13.27 MB`) Apache-2.0 Rust Deterministic Trading OS, 1000x L2 Chaos Engine, Counterfactual Trade Autopsy, and Fail-Closed AI Risk Kernel.

### Added
- **Deterministic Core (`th-core`, `th-wal`, `th-book`, `th-risk`, `th-chaos`):**
  - Fixed-point `Price(i64)` (`PRICE_SCALE = 10_000`), `Qty(i64)`, `i128` checked notional math, zero-allocation 5-level `L2Tick`, `Clock`, and `BrokerAdapter` traits.
  - Append-only 26-byte little-endian binary WAL with IEEE CRC32 trailers, `SIGKILL` torn-tail recovery, hard `MidStreamCorruption` errors, `SyncPolicy`, and deterministic SHA-256 replay hashing.
  - 5-level L2 matching engine, post-April 2026 Zerodha/NSE statutory fee calculator (Futures STT `0.05%` sell, Options STT `0.15%` sell, nearest-rupee rounding, GST, stamp duty), and `PaperLedger` with exact `cost_basis_paise` accounting.
  - Synchronous fail-closed `RiskKernel` (mode lock, kill-switch latch, idempotency ledger, order/symbol caps, anti-revenge cooldown, sliding-window rate shaper).
  - `SplitMix64` PRNG, 3 chaos scenarios (`expiry-gamma-spike`, `rate-limit-429-storm`, `ws-blackout-partial-race`), `Sequencer`, `Strategy` trait, `BarAggregator`, differential fuzzer (`diff_fuzz`), and isolated latency benchmark (`bench_latency`).
- **Broker Adapters, Safety & Audit (`th-kite`, `th-mock-kite`, `th-dhan`, `th-audit`, `th-mcp`):**
  - Fail-closed `kite-cli` v0.2.9/v0.2.10+ subprocess adapter (`Command::new` only, no shell) with supervised NDJSON streaming (`StreamHandle`), `KiteRatePacer`, and `kite auth login` session nudges.
  - Offline wire-compatible `mock-kite` binary (`portfolio summary`, `--mtf`, `session_expired`, `SENSEX`/`BANKEX`, fault injection, exit `99` `--confirm` tripwire).
  - Direct DhanHQ v2 read-only `BrokerAdapter` (`rustls-tls`, redacted `Debug`, `DhanRatePacer`, fail-closed mutation lock).
  - Read-only FIFO counterfactual trade autopsy (`th-audit`) with UTF-8 BOM CSV handling, revenge size-up detection, and `DailyLossCap` / `MaxDailyTrades` / `NoLateEntries` simulators.
  - Safe stdio JSON-RPC 2.0 MCP server (`th-mcp`) with 8 tools locked to `ReadOnly` / `PaperOnly`.
- **Storage, Console, Compat, Python SDK & Split Sync (`th-store`, `th-server`, `th-compat`, `th-py`, `th-sync`, `th-cli`, `ui/`):**
  - Pure-Rust Zstd Parquet warehouse (`ticks/`, `candles_1m/`, `options_oi/`) with IST dynamic date partitions and unique run IDs, plus cold-path Black-Scholes Greeks/GEX (Kite share-quantity OI convention).
  - Localhost-only (`127.0.0.1`) Axum server embedding the monochrome obsidian React/Tailwind UI (`ui/dist`) with 256-bit CSPRNG token auth, constant-time compare, CSP, and WebSocket streaming.
  - Opt-in OpenAlgo v1 compatibility shim (`--compat openalgo-v1`), excluded PyO3 `abi3-py310` Python SDK (`crates/th-py`), and HKDF-SHA256 + ChaCha20-Poly1305 AEAD split-mode RPC (`daemon` / `connect` read-only WAL mirror).
  - Single-binary `tapehelm` CLI with `--version`/`-V`/`version`, `doctor`, `audit`, `replay`, `record`, `archive`, `up`, `daemon`, `connect`, `completions`, and `mcp`.
- **Security Hardening & Verification:**
  - Fail-closed explicit flag allowlist in `th-kite::guard` (eliminating unknown-flag skip masking).
  - Durable WAL-persisted manual kill-switch latch (`KILL_SWITCH:LATCHED`) re-latched automatically on restart.
  - Fail-closed `Host`/`Origin` enforcement (`403` on missing/non-UTF-8/non-loopback) on both console and daemon routers.
  - HTTPS-only SHA-256-verified installers (`scripts/install.sh`, `scripts/install.ps1`), cross-platform CI/release workflows, and winget manifest template.
  - Verified against 1M-op × 2 differential fuzz (`0 paise` drift), 15s concurrent HTTP+OpenAlgo+4-WS soak (`39,553` reqs, `0` `5xx`, `100,968` WS frames), 200-RPC dual-process burst soak, and `93` total tests (`83` Rust + `5` UI + `3` Python SDK + `2` release soak).

### Fixed
- Eliminated a **2-paisa multi-level VWAP rounding drift** caught by `diff_fuzz` by tracking exact signed integer `cost_basis_paise` per position in `PaperLedger`.
- Added UTF-8 BOM stripping in `th-audit` CSV header parsing.
- Replaced hardcoded `"2026-12-25"` / `"rec001"` / `"snap001"` Parquet partition names with IST dates and unique run IDs.
- Fixed `kite login` → `kite auth login` session nudge text to match `zerodha/kite-cli`.
