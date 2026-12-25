# Tapehelm Architecture

Tapehelm is structured as a single-writer deterministic core surrounded by strictly isolated I/O adapters and read-only projections.

```mermaid
flowchart LR
    subgraph Inputs["Market & Broker Inputs"]
        K["th-kite (kite-cli subprocess)"]
        D["th-dhan (DhanHQ v2 rustls)"]
        OA["th-compat (OpenAlgo v1 /api/v1)"]
        MCP["th-mcp (stdio JSON-RPC 2.0)"]
        PY["th-py (PyO3 abi3-py310 SDK)"]
    end

    subgraph Core["Single-Writer Deterministic Sequencer"]
        R["th-risk (Fail-Closed RiskKernel)"]
        B["th-book (5-Level L2Matcher + PaperLedger + Fees)"]
        W["th-wal (26B LE Header + CRC32 + SHA-256)"]
        R --> B --> W
    end

    subgraph Out["Off-Hot-Path Projections & Control"]
        S["th-store (Zstd Parquet + Cold-Path Greeks/GEX)"]
        A["th-audit (FIFO Autopsy + Counterfactuals)"]
        SRV["th-server (127.0.0.1 Axum + Embedded UI)"]
        SYN["th-sync (ChaCha20-Poly1305 RPC + WalMirror)"]
    end

    Inputs --> R
    W --> S
    W --> A
    W --> SRV
    W --> SYN
```

---

## Crate Map (16 Crates: 15 Workspace + Excluded `th-py`)

| Crate | Responsibility | Floats Permitted |
|---|---|---|
| `th-core` | Fixed-point `Price(i64)`, `Qty(i64)`, `Copy` 5-level `L2Tick`, `Event`, `Clock`, `BrokerAdapter` | No |
| `th-wal` | Append-only binary WAL, CRC32 framing, `SIGKILL` tail recovery, `SyncPolicy`, SHA-256 hash, raw frame extractor | No |
| `th-mock-kite` | Wire-compatible offline `kite-cli` v0.2.9 / v0.2.10 fake binary (`mock-kite`: `portfolio summary`, `--mtf`, `session_expired`, `SENSEX`/`BANKEX`), fault injection, exit `99` `--confirm` tripwire | No |
| `th-book` | 5-level `L2Matcher`, post-April 2026 Zerodha/NSE statutory fee calculator (`i128`), `PaperLedger` | No |
| `th-risk` | Synchronous fail-closed `RiskKernel` (mode lock, kill switch, idempotency, caps, anti-revenge, rate shaper) | No |
| `th-chaos` | `SplitMix64` PRNG, 3 chaos scenarios, single-writer `Sequencer`, `Strategy` trait, `BarAggregator`, fuzz & latency benches | No |
| `th-kite` | Fail-closed `kite-cli` subprocess adapter, safe-mode arg guard, `StreamHandle` NDJSON supervisor, `KiteRatePacer` | No |
| `th-audit` | Read-only Console CSV + live fill FIFO round-trip engine, tilt/revenge detector, 3 counterfactual simulators | No |
| `th-mcp` | Safe stdio JSON-RPC 2.0 MCP server locked to `ReadOnly`/`PaperOnly` (8 tools + client config generator) | No |
| `th-store` | Pure-Rust Zstd Parquet warehouse (`ticks/`, `candles_1m/`, `options_oi/`), fee calibrator, Black-Scholes Greeks/GEX | **`greeks.rs` only** |
| `th-compat` | Wire-exact OpenAlgo v1 Axum sub-router (`/api/v1/*`) routed strictly to `EngineState` paper execution | No |
| `th-dhan` | Direct DhanHQ v2 `BrokerAdapter` (`rustls-tls`, redacted `Debug`, `DhanRatePacer`, mutation lock) | No |
| `th-sync` | HKDF-SHA256 + ChaCha20-Poly1305 AEAD RPC codec, `ReplayGuard`, and `WalMirror` | No |
| `th-server` | Localhost-only authenticated Axum server, `rust-embed` UI, WebSocket stream, headless `/rpc/v1/sync` | No |
| `th-cli` | Single-binary `tapehelm` CLI (`--version`/`-V`/`version`, `doctor`, `audit`, `replay`, `record`, `archive`, `up`, `daemon`, `connect`, `completions`, `mcp`) | No |
| `th-py` *(excluded)* | PyO3 `0.23` `abi3-py310` Python Strategy SDK (`maturin` build) wrapping `th-chaos` & `th-audit` | No |

---

## Core Systems Invariants

### 1. Fixed-Point Arithmetic & Exact `0`-Paise Conservation
- `Price(i64)` uses `PRICE_SCALE = 10_000` (`1` rupee = `10_000`, `1` paisa = `100`). Notional multiplies promote to `i128` (`checked_mul_qty`) to prevent 64-bit overflow.
- `PaperLedger` stores an exact signed integer `cost_basis_paise` per open position alongside `cash_paise`, `realized_pnl_paise`, and `fees_paid_paise`.
- **Pre-`v0.1.0` fuzzer catch:** During Sprint 4A, our 100k-op differential fuzzer uncovered a 2-paisa drift (`actual=499953962`, `expected=499953960`) caused by independently rounding `mark * qty` and `avg_entry_price * qty` after multi-level sub-paisa VWAP fills. Moving realization and MTM to exact integer `cost_basis_paise` eliminated the drift completely (**`max_conservation_drift_paise = 0`** across 100,000 ops).

### 2. Binary Write-Ahead Log Frame Layout (Little-Endian)
| Offset | Size | Field |
|---|---|---|
| `0..4` | `4` | `magic` = `*b"THWL"` |
| `4` | `1` | `version` = `1` |
| `5` | `1` | `kind` (`1=Tick`, `2=OrderSubmitted`, `3=RiskEvaluated`, `4=OrderFilled`, `5=OrderCancelled`, `6=SessionMarker`, `7=Checkpoint`) |
| `6..14` | `8` | `seq_id: u64` (strictly monotonic, starts at `1`) |
| `14..22` | `8` | `ts_ns: u64` |
| `22..26` | `4` | `payload_len: u32` (`N`, capped at `16 MiB`) |
| `26..26+N` | `N` | Compact manual LE binary encoding of `Event` |
| `26+N..30+N` | `4` | `crc32: u32` (IEEE CRC-32 over `[0..26+N]`) |

- **Torn-tail recovery:** Incomplete trailing bytes at EOF (short header, short payload, or short CRC trailer) are truncated back to the last valid frame boundary and reported in `RecoveryReport`.
- **Mid-stream corruption:** Any complete frame with bad magic, version, sequence gap, CRC32 mismatch, or decode failure returns `WalError::MidStreamCorruption` — valid history is never silently dropped.

### 3. Cold-Path Float Boundary
Transcendental math (`exp`, `ln`, `sqrt`) for Black-Scholes IV/Greeks and Dealer GEX lives exclusively in `crates/th-store/src/greeks.rs`. All outputs are returned immediately as scaled integers (`iv_bps`, `delta_e4`, `gamma_e6`, `net_gex_inr`, `gamma_flip_price: Price`). `scripts/check_invariants.py` fails CI on any `f32`/`f64` or Rust `unsafe` violation elsewhere.

### 4. OI Unit Convention (Kite Share Quantity)
Zerodha Kite reports NFO `oi` in **share quantity** rather than lot count. `analyze_option_chain_gex()` defaults to `oi_is_quantity = true` (`contract_multiplier = 1`) so Net GEX is never double-multiplied by `lot_size`.

### 5. `v0.1.0` Scope Boundaries
- **`tapehelm connect`:** Operates as a **read-only encrypted WAL mirror** in the local UI (local `POST /api/paper/order` and `POST /api/risk/kill-switch` return `403`). Encrypted `/rpc/v1/sync` supports remote RPCs directly; UI write-forwarding is slated for `v0.2.0`.
- **Multi-broker CLI wiring:** `--broker dhan` is live on `tapehelm doctor` and verified in `th-dhan`. Direct Dhan streaming/console execution on `up`/`daemon` is slated for `v0.2.0`; both commands explicitly reject `--broker dhan` in `v0.1.0` and use `--broker kite`.
- **OpenAlgo v1 shim (`th-compat`):** `POST /api/v1/cancelorder` and `POST /api/v1/cancelallorder` are instant-fill market-shim no-ops because `v0.1.0` does not maintain a resting limit order book.
- **Unique Parquet partitions:** `record` and `archive` generate IST `YYYY-MM-DD` partition directories and unique `<prefix>_<HHMMSS>_<mmm>_<pid>_<seq>` identifiers so back-to-back runs never overwrite earlier captures.
