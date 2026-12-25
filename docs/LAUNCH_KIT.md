# Tapehelm `v0.2.0` Launch Kit

Every metric below is copied verbatim from verified `scripts/verify_all.ps1 -Full` (`14/14` gates) outputs.

---

## 1. GitHub Release `v0.2.0` Notes

```markdown
## Tapehelm v0.2.0

Phase 5 release of **Tapehelm** — an Apache-2.0, single-binary (`17.47 MB`) Rust deterministic trading OS, 1000x L2 chaos engine, counterfactual trade autopsy, and fail-closed AI risk kernel built for Zerodha `kite-cli` v0.2.9/v0.2.10+ and DhanHQ API v2.

### Highlights
- **Real Resting Order Book & OpenAlgo v1 OMS:** `MARKET`, `LIMIT`, `SL`, `SL-M`, and `TRAILING_SL` resting orders with real `modifyorder`, `cancelorder` (`404` on unknown ID), `cancelallorder`, and `orderbook` states (`open`, `trigger pending`, `complete`, `cancelled`).
- **4-Broker Auto-Detect CSV Audit & Exercised Options STT:** Automatic detection of Zerodha Console, Dhan, Fyers, and Upstox CSVs; post-April 1, 2026 **`0.15%` exercised options STT** (`FnoOptionsExercise`).
- **Parquet Time-Machine Replay:** `tapehelm replay --parquet <file-or-dir>` and Python `ReplayRunner.run_parquet()` with deterministic SHA-256 parity.
- **Encrypted Remote Write-Forwarding & Pure-Rust TLS (`th-sync` Protocol v2):** 64-bit `session_id` + per-session HKDF-SHA256 subkeys + true LRU eviction; `tapehelm connect` forwards UI orders/modifies/cancels/kill-switch over AEAD `/rpc/v1/sync` (`--read-only` opt-in); `daemon` supports native `tokio-rustls` (`ring`, zero OpenSSL) via `--tls-cert`/`--tls-key` and blocks non-loopback `--compat openalgo-v1` without TLS or `--allow-insecure-http`.
- **Live DhanHQ v2 Read-Only Feed:** `--broker dhan` live polling feed on `up --symbols` and `record` (strictly `READ_ONLY`/`PAPER_ONLY`, `0` live `POST /orders`).
- **Config, Guardian & UI Polish:** Zero-float `tapehelm.toml` (rejects secret keys), `tapehelm init`, subcommand `--help`, passive read-only `tapehelm watch`, multi-symbol L2 selector, 120-tick LTP/VWAP sparkline, and dynamic audit threshold curve.

### Verified Numbers (Windows x86_64 `--release`, `rustc 1.99.1`)
- Tick-only ingestion: **`1.09–1.97M ticks/s`** (`p99 = 0.4–1.1 μs`)
- Isolated order-only (`SyncPolicy::Never`, 10k orders): **`p50 = 1.0–1.4 μs`**, **`p99 = 2.5–6.2 μs`**
- Cold WAL replay: **`38.47–52.86 ms`** for `100,000` frames (`494–679 MiB/s`)
- Differential fuzz (with resting orders): `100k` (`seed=42`) & `1M × 2` (`seed=2026`) → **`0 paise` drift**, `determinism=PASS`
- 15s concurrent soak: **`56,278` HTTP reqs**, **`0` `5xx`**, **`141,100` WS frames**, `relatch=true`, `http_order_us=p50:832/p95:2793/p99:4487`
- Dual-process `daemon` + `connect` burst: `200` RPCs, `314/314` frames, byte-identical WAL SHA-256
- Automated tests: **`115` total (`14/14` gates PASS)** (`101` Rust + `7` UI + `1` live console + `4` Python SDK + `2` release soak) · `clippy -D warnings`: clean

### Verify Checksums
```bash
sha256sum -c SHA256SUMS.txt
```
```powershell
Get-FileHash .\tapehelm-v0.2.0-x86_64-pc-windows-msvc.zip -Algorithm SHA256
```

*Compliance notice: Tapehelm is strictly for local-first verification, paper simulation, and read-only trade forensics. No unattended live auto-execution, no credential storage.*
```

---

## 2. Show HN Draft

**Title:** `Show HN: Tapehelm – A 17 MB Rust trading OS, WAL chaos engine & fail-closed MCP risk kernel`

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
   > I built **Tapehelm** — an Apache-2.0, single 17.47 MB Rust binary combining a deterministic L2 chaos engine, 60-second tradebook autopsy, and fail-closed AI risk kernel.
2. **Post 2:**
   > Numbers from `--release` (no tick dilution):
   > - `1.09–1.97M ticks/s` ingestion (`p99 = 0.4–1.1 μs`)
   > - `2.5–6.2 μs` order `p99` (10k consecutive full orders, `SyncPolicy::Never`)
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
> **Tapehelm** is a single `17.47 MB` Rust binary aimed specifically at local-first verification and discipline analytics:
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
