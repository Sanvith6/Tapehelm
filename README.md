# Tapehelm

**Deterministic Trading OS, 1000x L2 Chaos Engine, Counterfactual Trade Autopsy & Fail-Closed AI Risk Kernel.**

Apache-2.0 · Single `13.21 MB` Rust binary · Built for Zerodha `kite-cli` v0.2.9+ and DhanHQ API v2 · Zero Rust `unsafe` · Zero floats on the hot path.

---

## Why Tapehelm

| Capability | Python Monoliths (Flask/SQLite) | Raw CLI / MCP Wrappers | Tapehelm (`v0.1.0`) |
|---|---|---|---|
| Isolated order hot-path `p99` | ~5–50 ms (GIL + ORM) | Network-bound | **`2.9–4.0 μs`** (`SyncPolicy::Never`) |
| Price & P&L arithmetic | IEEE-754 `float` | Pass-through | Fixed-point `Price(i64)` (`0 paise` drift) |
| Paper fill realism | LTP / mid-price | None | 5-level L2 depth walking + post-April 2026 Zerodha/NSE fees |
| AI / MCP safety model | Prompt discipline | Thin CLI forwarding | Fail-closed `READ_ONLY`/`PAPER_ONLY`, hard `--confirm` block |
| Crash & replay integrity | SQLite WAL | None | 26-byte CRC32 binary WAL + SHA-256 parity (`494–679 MiB/s` replay) |
| Historical warehouse | SQLite / CSV | None | Pure-Rust Zstd Parquet (DuckDB / Polars queryable) |
| Deployment | Python venv + deps | Runtime scripts | Single `13.21 MB` binary w/ embedded obsidian UI |
| License | Varies (often GPL/AGPL) | Varies | **Apache-2.0** |

---

## Verified Numbers (`v0.1.0`, Windows x86_64 `--release` snapshot)

Single-machine release snapshot ranges reflecting normal OS scheduling and storage variance:

- **`2.9–4.0 μs`** isolated order-only `p99` (`10,000` consecutive full orders, `SyncPolicy::Never`; `p50 = 1.0–1.4 μs`, `p99.9 = 25.7–36.5 μs`)
- **`1.48–1.75M ticks/s`** tick-only ingestion (`100,000` L2 ticks, `p99 = 0.5–1.1 μs`)
- **`494–679 MiB/s`** cold WAL replay (`100,000` frames / `27.4 MB` in `38.47–52.86 ms`, `1.89–2.60M frames/s`)
- **`0 paise`** conservation drift across **`100,000` fuzzed ops** + **`13`** torn-tail `SIGKILL` recoveries (`determinism=PASS`)
- **`0`** Rust `unsafe` lines across all 16 crates; **`0`** `f32`/`f64` lines across all 15 hot-path crates
- **`80 / 80`** Rust workspace tests (+ 5 UI + 3 Python SDK = **`88`** total) passing · **`13.21 MB`** single binary (embedded React UI, pure-Rust `rustls-tls`, Arrow/Parquet/Zstd, ChaCha20-Poly1305)

See [docs/BENCHMARKS.md](docs/BENCHMARKS.md) for reproduction commands and raw outputs (including `EveryNFrames(256)` fsync tail latency).

---

## 60-Second Quickstart

### 1. Install
```bash
# Linux / macOS (SHA-256 verified against SHA256SUMS.txt)
curl -fsSL https://raw.githubusercontent.com/tapehelm/tapehelm/main/scripts/install.sh | bash
```
```powershell
# Windows (PowerShell 5.1+, SHA-256 verified)
irm https://raw.githubusercontent.com/tapehelm/tapehelm/main/scripts/install.ps1 | iex
```
Or build from source:
```bash
cargo build --release -p th-cli --bin tapehelm
```

### 2. Counterfactual Trade Autopsy (60 Seconds, Read-Only)
```bash
tapehelm audit --csv tests/fixtures/sample_console_tradebook.csv
```
On the bundled 18-fill NSE Equity / NFO Option fixture, Tapehelm flags **2 revenge size-up trades**, applies post-April 2026 statutory fees (`Rs 481.22`), and quantifies **`Rs 8,493.25` saved** under `DailyLossCap (INR 3000)` and **`Rs 1,864.41` saved** under `MaxDailyTrades (3/day)` and `NoLateEntries (14:30 IST)`.

### 3. 100,000-Tick Chaos Replay
```bash
tapehelm replay --chaos all --ticks 100000
```
Runs `expiry-gamma-spike`, `rate-limit-429-storm`, and `ws-blackout-partial-race` (100k ticks each) in ~51–54 ms per scenario with deterministic SHA-256 state hashes.

### 4. Local Obsidian Console & OpenAlgo v1 Migration Shim
```bash
# Weekend/offline demo with embedded monochrome console on 127.0.0.1
tapehelm up --demo-replay --csv tests/fixtures/sample_console_tradebook.csv

# Mount optional OpenAlgo v1 drop-in shim at /api/v1 (routes strictly to PaperLedger + RiskKernel)
tapehelm up --demo-replay --compat openalgo-v1 --compat-apikey dev-key
```

### 5. Safe MCP Server (Claude Code / Cursor / Codex)
```bash
tapehelm mcp config
tapehelm mcp serve --mode paper-only
```

### 6. Headless VPS Split Mode (Encrypted ChaCha20-Poly1305 RPC + WAL Mirror)
```bash
# On VPS
tapehelm daemon --bind 127.0.0.1:7700 --broker kite --demo-replay

# On local desktop (binds read-only WAL mirror UI strictly to 127.0.0.1:7701, catches up mirror.wal)
tapehelm connect --remote http://127.0.0.1:7700 --token <hex-token>
```

> **`v0.1.0` scope notes:**
> - `tapehelm connect` operates as a **read-only encrypted WAL mirror** in the local UI (local order/kill-switch mutations return `403`; encrypted `/rpc/v1/sync` supports remote RPCs directly, and UI write-forwarding is slated for `v0.2.0`).
> - `--broker dhan` is live on `tapehelm doctor` and verified in `th-dhan`; direct Dhan streaming/console execution on `up`/`daemon` is slated for `v0.2.0` (`up`/`daemon` currently require `--broker kite`).
> - OpenAlgo `POST /api/v1/cancelorder` and `POST /api/v1/cancelallorder` are instant-fill market-shim no-ops (no resting limit order book in `v0.1.0`).

### 7. Python Strategy SDK (`abi3-py310`)
```bash
uv venv .venv && source .venv/bin/activate
PYO3_USE_ABI3_FORWARD_COMPATIBILITY=1 uvx maturin develop --manifest-path crates/th-py/Cargo.toml
python examples/python/vwap_reclaim_strategy.py
```

---

## Documentation
- [Architecture & Crate Map](docs/ARCHITECTURE.md)
- [Security Model & Threat Mitigations](docs/SECURITY.md)
- [Benchmarks & Differential Fuzzing](docs/BENCHMARKS.md)
- [Launch Kit](docs/LAUNCH_KIT.md)

---

## Compliance & Scope Notice

Tapehelm is strictly a **local-first verification engine, realistic paper-trading simulator, and read-only trade forensics tool**.
- No unattended live auto-execution (`READ_ONLY` and `PAPER_ONLY` physically reject live broker mutations and `--confirm`).
- No credential, password, TOTP, or broker session token storage.
- No signal marketplace, advisory claims, or telemetry phone-home.

Licensed under the [Apache License, Version 2.0](LICENSE).
