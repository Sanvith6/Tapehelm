# Benchmarks & Differential Fuzzing

All figures below are single-machine snapshot measurements from `--release` builds (`lto = "thin"`, `codegen-units = 1`, `opt-level = 3`) on **Windows (x86_64 MSVC), `rustc 1.99.1`**. Across repeated runs on the same machine, observed ranges were: `order_only:never` `p99 = 2.7–4.0 μs` (`p50 = 1.0–1.4 μs`), `tick_only` `1.48–1.75M ticks/s` (`p99 = 0.5–1.1 μs`), and cold WAL replay `494–679 MiB/s` (`38.47–52.86 ms`). Numbers will vary by CPU and storage device; re-run the commands below on your own hardware.

---

## Reproduction Commands

```bash
# Isolated tick-only, order-only (Never & EveryNFrames(256)), and cold WAL replay
cargo run --release -p th-chaos --example bench_latency

# JSON output for automated tracking
cargo run --release -p th-chaos --example bench_latency -- --json

# 100,000-op deterministic differential fuzzer (runs twice & asserts identical SHA-256)
cargo run --release -p th-chaos --example diff_fuzz -- --ops 100000 --seed 42

# 100,000-frame WAL write + double replay check
cargo run --release -p th-wal --example bench_100k

# Full CLI chaos replay (300,000 ticks across 3 scenarios)
cargo run --release -p th-cli -- replay --chaos all --ticks 100000
```

---

## Isolated Hot-Path Latency & Throughput (`bench_latency`)

Measuring tick ingestion and full order dispatch separately avoids diluting order latency with cheaper tick updates:

| Workload | Count | Total Time | `p50` | `p95` | `p99` | `p99.9` | Throughput |
|---|---|---|---|---|---|---|---|
| Tick-only (`L2Matcher` + `WalWriter`, `Never`) | `100,000` | `61.27 ms` | `300 ns` | `400 ns` | `500 ns` | `63,600 ns` | **`1,631,880 ticks/s`** |
| Order-only (`RiskKernel` -> `L2Matcher` -> `PaperLedger` -> `WalWriter`, `Never`) | `10,000` | `17.38 ms` | `1,100 ns` | `2,000 ns` | **`2,900 ns`** | `30,500 ns` | `575,374 orders/s` |
| Order-only (`EveryNFrames(256)`) | `10,000` | `71.80 ms` | `1,400 ns` | `3,100 ns` | `329,200 ns` | `610,600 ns` | `139,276 orders/s` |
| Cold WAL replay (strict CRC32 + SHA-256) | `100,000` (`27.4 MB`) | `38.47 ms` | — | — | — | — | **`2,599,022 frames/s` (`679 MiB/s`)** |

> **Why `order_only:s256` `p99` is `329.2 μs`:** With `SyncPolicy::EveryNFrames(256)`, 1 out of every 256 frames (0.39% of orders) blocks on OS `sync_data` (`fsync`) to commit to NTFS storage. The remaining 99.6% complete in `1.4–3.1 μs`. The `SyncPolicy::Never` run isolates pure CPU/engine hot-path latency (`p99 = 2.9 μs`).

Verified replay SHA-256 (`bench_latency` cold replay):
`94cfce6b6affdb18314314650a545b407ddc718e110fb48e28daa7b3abe1699f`

---

## 3-Scenario Chaos Replay (`tapehelm replay --chaos all --ticks 100000`)

| Scenario | Ticks | Allowed | Blocked | Fills (Partial) | Faults (429/Tok/Blk/Cancel) | Elapsed | State SHA-256 (prefix) |
|---|---|---|---|---|---|---|---|
| `expiry-gamma-spike` | `100,000` | `4` | `0` | `4 (0)` | `0/0/0/0` | `51.81 ms` | `b62f72b995084e7e` |
| `rate-limit-429-storm` | `100,000` | `9` | `1` | `9 (0)` | `1/1/0/0` | `51.29 ms` | `1ccda0f02c6929bc` |
| `ws-blackout-partial-race` | `100,000` | `1` | `0` | `1 (1)` | `0/0/1/1` | `54.39 ms` | `c3d73c77849e9423` |

---

## 100,000-Op Differential Fuzzing (`diff_fuzz --ops 100000 --seed 42`)

| Metric | Observed Value |
|---|---|
| Total operations per run (×2 identical seeded runs) | `100,000` |
| L2 ticks processed | `59,553` |
| Orders allowed / executed fills / partial fills | `2,222` / `1,841` / `8` |
| Orders blocked (total) | `31,201` |
| — `ANTI_REVENGE_COOLDOWN` | `20,607` |
| — `DUPLICATE_CLIENT_ORDER_ID` (all `8,036` dup retries caught) | `8,036` |
| — `MAX_ORDER_VALUE` | `2,532` |
| — `RATE_LIMIT_SHAPER` | `26` |
| Torn-tail `SIGKILL` recoveries verified | `13` (100% SHA-256 preserved) |
| Mid-run strict WAL replay verifications | `6` |
| Max accounting conservation drift (`equity` vs formula) | **`0 paise`** |
| Determinism (`run1 == run2`) | **`PASS`** |
| Final state SHA-256 *(with kill-switch sign-flip protection)* | `d5686569163b1ff60444f7d981ddd4397131b7773e7844cdbf49663722f59e46` |

### Engineering Postmortem: The 2-Paisa VWAP Rounding Catch
On the first execution of `diff_fuzz`, the independent conservation oracle failed with:
```text
Error: "oracle violation: accounting drift 2 paise (actual=499953962, expected=499953960)"
```
**Root cause:** `PaperLedger` previously stored only `avg_entry_price: Price` (scaled by `10_000`) and computed unrealized MTM from `(mark - avg_entry_price) * qty` while `cash_paise` had accumulated rounded `notional_paise` per fill. After repeated multi-level sub-paisa VWAP fills and partial closes, rounding diverged by ±1–2 paise.

**Fix:** `PaperLedger` (`crates/th-book/src/ledger.rs`) now tracks an internal signed integer `cost_basis_paise` per open position updated identically to `cash_paise`, releasing exact proportional cost basis on partial closes and zeroing on full closes. Subsequent 100,000-op differential fuzzing achieved **`max_conservation_drift_paise = 0`**.
