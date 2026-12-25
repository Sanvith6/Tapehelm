# Benchmarks & Differential Fuzzing

All figures below are single-machine snapshot measurements from `--release` builds (`lto = "thin"`, `codegen-units = 1`, `opt-level = 3`) on **Windows (x86_64 MSVC), `rustc 1.99.1`**. Across repeated runs on the same machine, observed ranges were: `order_only:never` `p99 = 2.5–6.2 μs` (`p50 = 1.0–1.4 μs`), `tick_only` `1.09–1.97M ticks/s` (`p99 = 0.4–1.1 μs`), and cold WAL replay `494–679 MiB/s` (`38.47–52.86 ms`). Numbers will vary by CPU and storage device; re-run the commands below on your own hardware.

---

## Reproduction Commands

```bash
# Isolated tick-only, order-only (Never & EveryNFrames(256)), and cold WAL replay
cargo run --release -p th-chaos --example bench_latency

# JSON output for automated tracking
cargo run --release -p th-chaos --example bench_latency -- --json

# 100,000-op deterministic differential fuzzer (runs twice & asserts identical SHA-256)
cargo run --release -p th-chaos --example diff_fuzz -- --ops 100000 --seed 42

# 1,000,000-op endurance differential fuzzer (seed 2026)
cargo run --release -p th-chaos --example diff_fuzz -- --ops 1000000 --seed 2026

# 100,000-frame WAL write + double replay check
cargo run --release -p th-wal --example bench_100k

# Full CLI chaos replay (300,000 ticks across 3 scenarios)
cargo run --release -p th-cli -- replay --chaos all --ticks 100000
```

---

## Isolated Hot-Path Latency & Throughput (`bench_latency` `v0.2.0` Gate 5)

Measuring tick ingestion and full order dispatch separately avoids diluting order latency with cheaper tick updates:

| Workload | Count | Total Time | `p50` | `p95` | `p99` | `p99.9` | Throughput |
|---|---|---|---|---|---|---|---|
| Tick-only (`L2Matcher` + `WalWriter`, `Never`) | `100,000` | `92.04 ms` | `300 ns` | `500 ns` | `600 ns` | `61,400 ns` | **`1,086,472 ticks/s`** |
| Order-only (`RiskKernel` -> `L2Matcher` -> `PaperLedger` -> `WalWriter`, `Never`) | `10,000` | `22.32 ms` | `1,100 ns` | `2,200 ns` | **`6,200 ns`** | `46,300 ns` | `448,029 orders/s` |
| Order-only (`EveryNFrames(256)`) | `10,000` | `270.12 ms` | `1,100 ns` | `4,300 ns` | `1,863,300 ns` | `2,406,800 ns` | `37,021 orders/s` |
| Cold WAL replay (strict CRC32 + SHA-256) | `100,000` (`27.4 MB`) | `46.46 ms` | — | — | — | — | **`2,151,972 frames/s` (`562 MiB/s`)** |

> **Why `order_only:s256` `p99` is `1.86 ms`:** With `SyncPolicy::EveryNFrames(256)`, 1 out of every 256 frames (0.39% of orders) blocks on OS `sync_data` (`fsync`) to commit to NTFS storage (disk sync jitter varies from `0.3–2.4 ms` under Windows Defender/background I/O). The remaining 99.6% complete in `1.1–4.3 μs`. The `SyncPolicy::Never` run isolates pure CPU/engine hot-path latency (`p50 = 1.1 μs`, `p99 = 6.2 μs`; `2.5–4.0 μs` on quiet runs).

Verified replay SHA-256 (`bench_latency` cold replay):
`94cfce6b6affdb18314314650a545b407ddc718e110fb48e28daa7b3abe1699f`

---

## 3-Scenario Chaos Replay (`tapehelm replay --chaos all --ticks 100000`)

| Scenario | Ticks | Allowed | Blocked | Fills (Partial) | Faults (429/Tok/Blk/Cancel) | Elapsed | State SHA-256 (prefix) |
|---|---|---|---|---|---|---|---|
| `expiry-gamma-spike` | `100,000` | `4` | `0` | `4 (0)` | `0/0/0/0` | `67.80 ms` | `b62f72b995084e7e` |
| `rate-limit-429-storm` | `100,000` | `9` | `1` | `9 (0)` | `1/1/0/0` | `64.14 ms` | `1ccda0f02c6929bc` |
| `ws-blackout-partial-race` | `100,000` | `1` | `0` | `1 (1)` | `0/0/1/1` | `65.41 ms` | `c3d73c77849e9423` |

---

## Differential Fuzzing (with Resting `LIMIT`/`SL`/`SL-M`/`TRAILING_SL` Orders)

### 100,000-Op Run (`diff_fuzz --ops 100000 --seed 42`)

| Metric | Observed Value |
|---|---|
| Total operations per run (×2 identical seeded runs) | `100,000` |
| L2 ticks processed | `53,908` |
| Orders allowed / executed fills / partial fills | `157` / `652` / `1` |
| Resting orders (`placed / trig_fills / modified / cancelled`) | `3,062 / 519 / 2,505 / 2,529` |
| Orders blocked (total) | `510,075` |
| — `ANTI_REVENGE_COOLDOWN` | `394,855` |
| — `RATE_LIMIT_SHAPER` | `106,255` |
| — `DUPLICATE_CLIENT_ORDER_ID` (all `7,023` dup retries caught) | `7,023` |
| — `MAX_ORDER_VALUE` | `1,942` |
| Torn-tail `SIGKILL` recoveries verified | `14` (100% SHA-256 preserved) |
| Mid-run strict WAL replay verifications | `10` |
| Max accounting conservation drift (`equity` vs formula) | **`0 paise`** |
| Determinism (`run1 == run2`) | **`PASS`** |
| Final state SHA-256 | `2937ac57f00bf325cf0a4a54a30b2cb7aaf2430f8cf86c961a046b18b3552018` |

### 1,000,000-Op Endurance Run (`diff_fuzz --ops 1000000 --seed 2026`)

| Metric | Observed Value |
|---|---|
| Total operations per run (×2 identical seeded runs) | `1,000,000` |
| L2 ticks processed | `540,174` |
| Orders allowed / executed fills / partial fills | `195` / `603` / `4` |
| Resting orders (`placed / trig_fills / modified / cancelled`) | `25,592 / 454 / 24,610 / 25,124` |
| Orders blocked (total) | `5,440,139` |
| — `RATE_LIMIT_SHAPER` | `5,043,443` |
| — `ANTI_REVENGE_COOLDOWN` | `308,272` |
| — `DUPLICATE_CLIENT_ORDER_ID` (all `69,843` dup retries caught) | `69,843` |
| — `MAX_ORDER_VALUE` | `18,581` |
| Mid-run strict WAL replay verifications | `2` |
| Max accounting conservation drift (`equity` vs formula) | **`0 paise`** |
| Determinism (`run1 == run2`) | **`PASS`** |
| Final state SHA-256 | `eec7fd6d8d3f937d98efac5a50fce0f02fece54a67e016d20a39e61923eaee7c` |

---

## Release Soak Torture Suite (`v0.2.0` Gate 14)

- **Concurrent HTTP + OpenAlgo + 4 WebSockets + Hostile Probes (15s):**
  - `total_http_reqs=56,278` · `server_5xx=0` · `ws_frames=141,100` · `wal_frames=76,877` · `truncated_bytes=0` · `relatch=true` · `drift_paise=0` · `hostile=4/4` · `post_ks_allowed=0` · `http_order_us=p50:832 / p95:2,793 / p99:4,487`
- **Dual-Process `daemon` + `connect` Burst (200 RPCs + Mid-Stream Kill/Restart):**
  - `ok_rpcs=200` · `mirror_frames=314` · `daemon_frames=314` · `mirror_sha256=99cd64be5326c7f2529ef0dd280543033a42e2de68bc8eea15ea8b236e1a8231`

### Engineering Postmortem: The 2-Paisa VWAP Rounding Catch
On the first execution of `diff_fuzz` (pre-`v0.1.0`), the independent conservation oracle failed with:
```text
Error: "oracle violation: accounting drift 2 paise (actual=499953962, expected=499953960)"
```
**Root cause:** `PaperLedger` previously stored only `avg_entry_price: Price` (scaled by `10_000`) and computed unrealized MTM from `(mark - avg_entry_price) * qty` while `cash_paise` had accumulated rounded `notional_paise` per fill. After repeated multi-level sub-paisa VWAP fills and partial closes, rounding diverged by ±1–2 paise.

**Fix:** `PaperLedger` (`crates/th-book/src/ledger.rs`) now tracks an internal signed integer `cost_basis_paise` per open position updated identically to `cash_paise`, releasing exact proportional cost basis on partial closes and zeroing on full closes. Subsequent 100,000-op and 1,000,000-op differential fuzz runs achieved **`max_conservation_drift_paise = 0`**.
