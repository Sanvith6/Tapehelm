# Tapehelm `v0.1.0` Launch Kit

Every metric below is copied verbatim from verified Sprint 1–4A outputs.

---

## 1. GitHub Release `v0.1.0` Notes

```markdown
## Tapehelm v0.1.0

First public release of **Tapehelm** — an Apache-2.0, single-binary (`13.27 MB`) Rust deterministic trading OS, 1000x L2 chaos engine, counterfactual trade autopsy, and fail-closed AI risk kernel built for Zerodha `kite-cli` v0.2.9+ and DhanHQ API v2.

### Highlights
- **Zero-float hot path & zero Rust `unsafe`:** `Price(i64)` (`PRICE_SCALE = 10_000`), exact `i128` notional math, and `cost_basis_paise` accounting verified at **`0 paise` drift across 100,000 fuzzed ops** (fixed a 2-paisa multi-level VWAP rounding drift caught by our differential fuzzer before tagging).
- **Binary WAL & Replay:** 26-byte little-endian frames with trailing CRC32, `SIGKILL` torn-tail recovery (`13` verified recoveries in fuzz run), and **`494–679 MiB/s`** cold replay throughput (`1.89–2.60M frames/s`).
- **5-Level L2 Matcher & Post-April 2026 Zerodha/NSE Fees:** Exact Futures STT (`0.05%` sell), Options STT (`0.15%` sell on premium), nearest-rupee STT rounding, exchange charges, SEBI fees, stamp duty, and 18% GST.
- **Fail-Closed Risk Kernel & Safe MCP Server:** `READ_ONLY` / `PAPER_ONLY` hard-block `--confirm`, raw mutations, and Dhan `POST`/`PUT`/`DELETE`; 8 MCP tools over stdio JSON-RPC 2.0.
- **Pure-Rust Parquet Time-Machine & Greeks/GEX:** Zstd-compressed daily partitions (`ticks/`, `candles_1m/`, `options_oi/`) + cold-path Black-Scholes IV, Greeks, dealer GEX (using Kite share-quantity OI), and Zero-Gamma Flip level.
- **Embedded Obsidian Console:** Localhost-only (`127.0.0.1`) Axum server with 256-bit CSPRNG token auth, `Host`/`Origin` CSRF/rebinding guards, live L2 depth, GEX SVG profile, AI risk feed, and counterfactual autopsy.
- **OpenAlgo v1 Shim, PyO3 SDK & Split VPS Sync:** Opt-in `--compat openalgo-v1`, excluded `crates/th-py` (`abi3-py310`), direct `th-dhan` (`rustls-tls`), and ChaCha20-Poly1305 AEAD RPC (`daemon` / `connect`) with byte-identical `WalMirror` catch-up.

### Verified Numbers (Windows x86_64 `--release` snapshot, `rustc 1.99.1`)
- Tick-only ingestion: **`1.48–1.75M ticks/s`** (`p99 = 0.5–1.1 μs`)
- Isolated order-only (`SyncPolicy::Never`, 10k orders): **`p50 = 1.0–1.4 μs`**, **`p99 = 2.7–4.0 μs`**, **`p99.9 = 23.7–36.5 μs`**
- Order-only (`EveryNFrames(256)`): `p50 = 1.1–1.4 μs`, `p95 = 2.1–3.1 μs`, `p99 = 316.9–344.0 μs` (1/256 frames trigger OS `fsync`)
- Cold WAL replay: **`38.47–52.86 ms`** for `100,000` frames (`494–679 MiB/s`)
- Automated tests: **`83 / 83` Rust workspace tests** (`93` total: `83` Rust + `5` UI + `3` Python SDK + `2` release soak) · `clippy -D warnings`: clean

### `v0.1.0` Scope Notes
- `tapehelm connect` operates as a **read-only encrypted WAL mirror** in the local UI (`403` on local order/kill-switch writes; encrypted `/rpc/v1/sync` supports remote RPCs directly; UI write-forwarding planned for `v0.2.0`).
- `--broker dhan` is live on `tapehelm doctor` and verified in `th-dhan`; direct Dhan streaming/console execution on `up`/`daemon` is planned for `v0.2.0`.
- OpenAlgo `POST /api/v1/cancelorder` and `POST /api/v1/cancelallorder` are instant-fill market-shim no-ops (no resting limit book in `v0.1.0`).

### Verify Checksums
```bash
sha256sum -c SHA256SUMS.txt
```
```powershell
Get-FileHash .\tapehelm-v0.1.0-x86_64-pc-windows-msvc.zip -Algorithm SHA256
```

*Compliance notice: Tapehelm is strictly for local-first verification, paper simulation, and read-only trade forensics. No unattended live auto-execution, no credential storage.*
```

---

## 2. Show HN Draft

**Title:** `Show HN: Tapehelm – A 13 MB Rust trading OS, WAL chaos engine & fail-closed MCP risk kernel`

**Body:**
> I built Tapehelm (Apache-2.0, single ~13 MB Rust binary) to sit between retail broker CLIs (Zerodha `kite-cli` v0.2.9+ / DhanHQ v2), AI coding agents over MCP, and realistic local testing.
>
> A few design choices that shaped it:
> - **Zero floats on the hot path:** Prices are `Price(i64)` scaled by `10_000`; `f64` exists solely in `crates/th-store/src/greeks.rs` for Black-Scholes `exp`/`ln`/`sqrt` and CI enforces that via `scripts/check_invariants.py`.
> - **26-byte CRC32 WAL:** Append-only LE binary framing with torn-tail `SIGKILL` truncation vs. hard errors on mid-stream corruption. Cold replay hits **494–679 MiB/s** (`38.47–52.86 ms` for 100k frames).
> - **Isolated order latency:** On 10,000 consecutive full orders (`RiskKernel` -> 5-level `L2Matcher` -> `PaperLedger` -> `WalWriter`), `p50` is **1.0–1.4 μs** and `p99` is **2.7–4.0 μs** (`SyncPolicy::Never`). With `fsync` every 256 frames, `p95` stays `2.1–3.1 μs` and `p99` reflects OS disk sync (`316.9–344.0 μs`).
> - **Our 100k-op differential fuzzer actually caught a bug:** After multi-level sub-paisa VWAP fills, rounding `mark * qty` and `avg_entry_price * qty` independently produced a **2-paisa accounting drift**. Switching `PaperLedger` to exact signed integer `cost_basis_paise` brought drift down to **0 paise** across 100,000 ops + 13 simulated `SIGKILL` recoveries.
> - **Fail-closed safety:** `READ_ONLY`/`PAPER_ONLY` reject `--confirm`, raw HTTP mutations, and Dhan `POST`/`PUT`/`DELETE` before spawning a process or opening a socket. The localhost console binds only to `127.0.0.1` with a 256-bit CSPRNG token and `Host`/`Origin` guards.
>
> No unattended live execution, no credential storage. Runs fully offline with a wire-compatible `mock-kite` binary and a bundled Tradebook CSV demonstrating a counterfactual autopsy.
>
> Repo: https://github.com/Sanvith6/Tapehelm

---

## 3. X / Twitter Thread (5 Posts)

1. **Post 1:**
   > Retail trading tools are usually either bloated Python monoliths or thin MCP wrappers that can accidentally send live orders.
   >
   > I built **Tapehelm** — an Apache-2.0, single 13.27 MB Rust binary combining a deterministic L2 chaos engine, 60-second tradebook autopsy, and fail-closed AI risk kernel.
2. **Post 2:**
   > Numbers from `--release` (no tick dilution):
   > - `1.48–1.75M ticks/s` ingestion (`p99 = 0.5–1.1 μs`)
   > - `2.7–4.0 μs` order `p99` (10k consecutive full orders, `SyncPolicy::Never`)
   > - `494–679 MiB/s` cold WAL replay (100k frames in `38.47–52.86 ms`)
   > - `0` Rust `unsafe` lines across 16 crates
3. **Post 3:**
   > Before tagging `v0.1.0`, our 100k-op differential fuzzer caught a real **2-paisa** conservation drift from rounding sub-paisa multi-level VWAP fills independently.
   >
   > Fixed it with exact signed `cost_basis_paise` per position. Re-ran 100,000 ops + 13 `SIGKILL` tail recoveries: **`0 paise` drift**, identical SHA-256 across runs.
4. **Post 4:**
   > Point it at your Zerodha Console CSV (`tapehelm audit --csv tradebook.csv`).
   >
   > It reconstructs FIFO round-trips, applies post-April 2026 Zerodha/NSE fees (0.05% Futures STT, 0.15% Options STT), flags revenge size-ups, and computes exact counterfactual deltas (`DailyLossCap` saved ₹8,493.25 on the sample spiral day).
5. **Post 5:**
   > Also ships with:
   > - Safe MCP server (`READ_ONLY`/`PAPER_ONLY`, `--confirm` blocked)
   > - Opt-in OpenAlgo v1 shim (`--compat openalgo-v1`)
   > - Pure-Rust Zstd Parquet + Black-Scholes Greeks/GEX
   > - ChaCha20-Poly1305 headless VPS sync (`daemon`/`connect`)
   >
   > Apache-2.0 · Zero credential storage: https://github.com/Sanvith6/Tapehelm

---

## 4. r/developersIndia & TradingQ&A Post

**Title:** `I built Tapehelm: open-source (Apache-2.0) Rust paper-trading, L2 chaos engine & Console CSV autopsy for Kite CLI / Dhan v2`

**Body:**
> Most open-source setups around Kite/Dhan either ignore statutory charges, use `float` for prices, or let scripts/MCP agents hit live endpoints way too easily.
>
> **Tapehelm** is a single `13.27 MB` Rust binary aimed specifically at local-first verification and discipline analytics:
> 1. **60-second Console CSV autopsy (`tapehelm audit --csv ...`):** Console tradebook CSVs omit brokerage/STT. Tapehelm runs FIFO matching, adds post-April 2026 Zerodha/NSE charges (Futures STT `0.05%` sell, Options STT `0.15%` sell, nearest-rupee rounding, GST, stamp duty), flags revenge entries opened within 5 min of a loss (and size-ups), and shows how `DailyLossCap`, `MaxDailyTrades`, and `NoLateEntries (14:30 IST)` would have changed your P&L.
> 2. **Fail-closed safety for MCP & OpenAlgo migrations:** Both `tapehelm mcp serve` and `tapehelm up --compat openalgo-v1` route strictly to `RiskKernel` -> 5-level `L2Matcher` -> `PaperLedger` -> binary WAL. `--confirm`, `request post|put|delete`, and Dhan `POST`/`PUT`/`DELETE` are physically blocked in safe modes.
> 3. **Deterministic chaos replay & Parquet Time-Machine:** Replays 100k ticks across expiry gamma spikes, 429 storms, and 12s WS blackouts in ~51–54 ms per scenario, and archives ticks/candles/options OI + Black-Scholes Greeks/GEX as Zstd Parquet (DuckDB-ready).
>
> Strict scope: no unattended live auto-trading, no credential storage, Apache-2.0. Would love feedback from Indian Rust devs and systematic traders: https://github.com/Sanvith6/Tapehelm

---

## 5. 45-Second Demo Video Shotlist (matches `scripts/demo.ps1`)

| Time | Visual | Key Takeaway |
|---|---|---|
| `0:00–0:15` | Terminal runs `tapehelm audit --csv tests/fixtures/sample_console_tradebook.csv` | Highlights `Revenge Flags: 2 (Size-Ups: 2)` and `DailyLossCap` delta **`Rs 8493.25`**. |
| `0:15–0:30` | Terminal runs `tapehelm replay --chaos all --ticks 100000` | 300k ticks across 3 chaos scenarios finish in ~160 ms total with deterministic SHA-256 hashes. |
| `0:30–0:45` | Browser opens `http://127.0.0.1:<port>/#token=...` (obsidian console) | Shows live 5-level depth, `SIMULATE BUY` fill, hitting red **`KILL SWITCH`**, and retry showing **`BLOCKED [DAILY_LOSS_KILL_SWITCH]`**. |
