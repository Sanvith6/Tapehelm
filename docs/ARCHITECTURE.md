# Tapehelm Architecture

Tapehelm is structured as a single-writer deterministic core surrounded by isolated I/O adapters, a fail-closed command/path guard, and read-only projections.

```mermaid
flowchart LR
    subgraph Inputs["Market & Broker Inputs"]
        K["th-kite (kite-cli subprocess + read-only account)"]
        D["th-dhan (DhanHQ v2 rustls)"]
        OA["th-compat (OpenAlgo v1 /api/v1)"]
        MCP["th-mcp (stdio JSON-RPC 2.0, 15 tools)"]
        PY["th-py (PyO3 abi3-py310 SDK)"]
    end

    subgraph Core["Single-Writer Deterministic Sequencer"]
        R["th-risk (RiskKernel + Agent/SEBI Guard)"]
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
| --- | --- | --- |
| `th-core` | Fixed-point `Price(i64)`, `Qty(i64)`, `Copy` 5-level `L2Tick`, `Event`, `Clock`, `BrokerAdapter` | No |
| `th-wal` | Append-only binary WAL, CRC32 framing, `SIGKILL` tail recovery, `SyncPolicy`, SHA-256 hash, raw frame extractor | No |
| `th-mock-kite` | Wire-compatible offline `kite-cli` v0.2.9 / v0.2.10 fake binary (`mock-kite`: `portfolio summary`, `--mtf`, `session_expired`, `SENSEX`/`BANKEX`), fault injection, exit `99` `--confirm` tripwire | No |
| `th-book` | 5-level `L2Matcher` (empty-depth `Market` rejection, resting `Limit`/`SL`/`SL-M`/`TrailingSL` parking), post-April 2026 Zerodha/NSE fees (`i128`, incl. `FnoOptionsExercise` `0.15%` STT), `PaperLedger` | No |
| `th-risk` | Synchronous fail-closed `RiskKernel` (mode lock, kill switch, idempotency, caps, anti-revenge, rate shaper, `sebi_algo_guard`) + zero-shell `guard.rs` (`inspect_shell_command`, `inspect_file_path`, `check_sebi_algo_preflight`) | No |
| `th-chaos` | `SplitMix64` PRNG, 3 chaos scenarios, single-writer `Sequencer`, `Strategy` trait, `BarAggregator`, fuzz (with resting OMS) & latency benches | No |
| `th-kite` | Fail-closed `kite-cli` subprocess adapter, safe-mode arg allowlist guard, timeout-bounded `run_checked_with_timeout`, read-only `account_snapshot` (`user margins`, `portfolio holdings`, `orders list`), `StreamHandle` NDJSON supervisor, `KiteRatePacer` | No |
| `th-audit` | Read-only auto-detect 4-broker CSV (`ZerodhaConsole`, `Dhan`, `Fyers`, `Upstox`) + live fill FIFO round-trip engine, tilt/revenge detector, 3 counterfactual simulators | No |
| `th-mcp` | Local stdio JSON-RPC 2.0 MCP server locked to `ReadOnly`/`PaperOnly` (15 tools: 8 primary + 7 aliases/read helpers + client config generator) | No |
| `th-store` | Pure-Rust Zstd Parquet warehouse (`ticks/`, `candles_1m/`, `options_oi/`), `read_ticks_parquet_path`, fee calibrator, Black-Scholes Greeks/GEX | **`greeks.rs` only** |
| `th-compat` | Wire-exact OpenAlgo v1 Axum sub-router (`/api/v1/*`) with real resting OMS (`placeorder`, `modifyorder`, `cancelorder`, `cancelallorder`, `orderbook`) routed strictly to `EngineState` | No |
| `th-dhan` | Direct DhanHQ v2 `BrokerAdapter` (`rustls-tls`, redacted `Debug`, `DhanRatePacer`, mutation lock) + supervised read-only `DhanStreamHandle` | No |
| `th-sync` | Protocol v2 HKDF-SHA256 per-session subkeys (`64`-bit `session_id`) + ChaCha20-Poly1305 AEAD RPC codec, `SessionLruTable`, `ReplayGuard`, and `WalMirror` | No |
| `th-server` | Localhost-only authenticated Axum server, `rust-embed` UI, `GET /api/kite/account` (15s TTL cache), WebSocket stream, `RemoteForwarder` proxy, pure-Rust `tokio-rustls` (`ring`) daemon TLS, headless `/rpc/v1/sync`, WAL-backed kill-switch & resting-order recovery | No |
| `th-cli` | Single-binary `tapehelm` CLI (`--version`/`-V`/`version`, `init`, `doctor`, `audit`, `replay` incl. `--parquet`, `record`, `archive`, `watch`, `up`, `daemon`, `connect`, `hook`, `agent`, `guard`, `kite`, `completions`, `mcp`) | No |
| `th-py` *(excluded)* | PyO3 `0.23` `abi3-py310` Python Strategy SDK (`maturin` build) wrapping `th-chaos`, `th-store` (`run_parquet`), & `th-audit` | No |

---

## Core Systems Invariants

### 1. Fixed-Point Arithmetic & Exact `0`-Paise Conservation
- `Price(i64)` uses `PRICE_SCALE = 10_000` (`1` rupee = `10_000`, `1` paisa = `100`). Notional multiplies promote to `i128` (`checked_mul_qty`) to prevent 64-bit overflow.
- `PaperLedger` stores an exact signed integer `cost_basis_paise` per open position alongside `cash_paise`, `realized_pnl_paise`, and `fees_paid_paise`.
- **Fuzzer catch:** During Sprint 4A, our 100k-op differential fuzzer uncovered a 2-paisa drift (`actual=499953962`, `expected=499953960`) caused by independently rounding `mark * qty` and `avg_entry_price * qty` after multi-level sub-paisa VWAP fills. Moving realization and MTM to exact integer `cost_basis_paise` eliminated the drift completely (**`max_conservation_drift_paise = 0`** across `1,000,000 × 2` fuzzed ops).

### 2. Binary Write-Ahead Log Frame Layout (Little-Endian)
| Offset | Size | Field |
| --- | --- | --- |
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
- **Durable runtime markers:** `SessionMarker` notes persist kill-switch latch state/reason/timestamp (`KILL_SWITCH:LATCHED|...` / `KILL_SWITCH:RESET_PAPER`) and resting paper order lifecycle (`PAPER_ORDER_OPEN|`, `PAPER_ORDER_MODIFIED|`, `PAPER_ORDER_CLOSED|`) across restarts.

### 3. Cold-Path Float Boundary
Transcendental math (`exp`, `ln`, `sqrt`) for Black-Scholes IV/Greeks and Dealer GEX lives exclusively in `crates/th-store/src/greeks.rs`. All outputs are returned immediately as scaled integers (`iv_bps`, `delta_e4`, `gamma_e6`, `net_gex_inr`, `gamma_flip_price: Price`). `scripts/check_invariants.py` fails CI on any `f32`/`f64` or Rust `unsafe` violation elsewhere.

### 4. OI Unit Convention (Kite Share Quantity)
Zerodha Kite reports NFO `oi` in **share quantity** rather than lot count. `analyze_option_chain_gex()` defaults to `oi_is_quantity = true` (`contract_multiplier = 1`) so Net GEX is never double-multiplied by `lot_size`.

### 5. `v0.4.0` Runtime Behavior
- **Two-Key Human Approval Gate (`th-risk::guard_mode`, `th-server::approvals`, `th-cli`):** `~/.tapehelm/guard_mode.json` defaults and fails closed to `GuardMode::Paper`. Enabling `GuardMode::Approve` (`tapehelm mode approve --max-order-value-inr <rupees> --ttl <15..=300>`) requires an interactive TTY and typing `APPROVE` verbatim. Pending live commands are bound to a length-prefixed canonical `argv` SHA-256 and CSPRNG 4-char code (never returned to `POST /api/approvals` or `/status`), enforced by atomic single-use `POST /api/approvals/:id/claim`, WAL `SessionMarker` audit records, interactive TTY `tapehelm approve <id>`, and the browser **Pending Live Approval** banner.
- **Transparent `tapehelm shield` & One-Command `tapehelm init` (`th-kite`, `th-cli`):** `tapehelm shield on|off|status` manages a reversible `~/.tapehelm/shield/bin` `kite` shim with `~/.tapehelm/shield.json`, central anti-recursion real-`kite` resolution in `KiteAdapter::from_env`, and a hard `TAPEHELM_SHIELD_DEPTH` recursion guard. `tapehelm init` checks `PATH`, detects `kite-cli`, wires dual Antigravity paths (`~/.gemini/config/` and `~/.gemini/antigravity/`) plus Claude/Cursor/Codex, and runs the 5/5 `guard test` self-proof.
- **Full 6-Family Write Parity & Anti-Tamper Hooks (`th-risk`, `th-cli`):** `PreToolUse` hooks block all 6 official `kite-cli` write families (`orders`, `gtt`, `portfolio convert`, `alerts create|modify|enable|disable|delete`, `watchlist`, `request post|put|delete`), `kite auth login`/`logout`, `$(...)`/backtick/Windows-path subshells, `tapehelm approve`/`reject`/`approvals`/`shield off`/`mode <write>`/`unkill`, `/api/approvals` shell calls, and `.tapehelm/{guard_mode,shield,console}.json` reads/writes. `tapehelm kite` preserves `kite-cli` `--dry-run` precedence and interactive `auth login`.
- **Terminal-native controls & zero-friction `up` (`th-cli`):** `tapehelm status [--json]`, `tapehelm kill [--reason ...]`, and `tapehelm unkill` operate live against a running console discovered via `~/.tapehelm/console.json` or fall back cleanly to offline WAL inspection/append. `tapehelm up` auto-opens the browser on interactive terminals (opt out via `--no-open` or `CI=true`) and automatically falls back to a free loopback port if default `7700` is occupied. `tapehelm completions <powershell|bash|zsh|fish>` generates shell completions offline.
- **Console-attached MCP (`th-mcp`, `th-server`):** `tapehelm mcp serve` auto-discovers a running loopback console via `~/.tapehelm/console.json` (`TAPEHELM_CONSOLE_FILE` / `TAPEHELM_TOKEN` override) and routes `paper_place_order`, `simulate_paper_order`, `paper_modify_order`, `paper_cancel_order`, `get_paper_portfolio`, `get_portfolio`, and `check_risk_status` directly through the console (`routed_to_console: true`, `Source: MCP`, immediate browser Kill Switch enforcement), falling back cleanly to the standalone in-memory engine (`routed_to_console: false`) when no console is running. `get_quote` returns both formatted 4-decimal rupee strings (`last_price`, `price`) and exact `_e4` integers (`last_price_e4`, `price_e4`).
- **Dynamic live symbol resubscription (`th-server`, `th-cli`):** `POST /api/market/subscribe` seeds an instant one-shot quote and pushes deduplicated `EXCHANGE:SYMBOL` additions (capped at 25, preserving `NSE:`/`BSE:` prefixes) over a watch channel to `run_kite_stream_supervisor`, which coalesces updates with a `250 ms` debounce and respawns `kite stream ticks` with zero backoff.
- **Unified SEBI 2026 pre-flight guard (`th-risk`, `th-cli`, `th-mcp`):** `check_sebi_algo_preflight` runs on both `tapehelm kite orders place` and MCP `paper_place_order` / `simulate_paper_order`, rejecting naked `MARKET` orders missing `market_protection` (`-1` auto or `0.5-5%` / `1..=100`) with `SEBI_NAKED_MARKET_BLOCKED`, and rejecting `IOC` validity on `MCX`/`NCDEX`/`BCO` with `SEBI_IOC_BLOCKED`.
- **Read-only Kite account summary (`th-kite`, `th-server`):** `GET /api/kite/account` aggregates `user margins`, `portfolio holdings` (CNC + `t1_quantity` + `collateral_quantity` + MTF in `i128` paise), and `orders list` open count under a 15s TTL cache and 4s per-command timeout outside the engine mutex.
- **`tapehelm connect` & CLI ergonomics:** `connect` forwards local UI orders, modifies, cancels, and kill-switch trips over AEAD `/rpc/v1/sync` by default (pass `--read-only` to opt into mirror-only `403` mode). `tapehelm up --mock` aliases `--demo-replay`, and `tapehelm doctor --no-live` validates local config, version, and hook/MCP presence offline with zero broker calls.
- **Multi-broker CLI wiring:** `--broker dhan` is wired on `tapehelm doctor`, `tapehelm up --symbols`, and `tapehelm record` via supervised read-only `GET /marketfeed/quote` polling (`0` live `POST /orders`).
- **OpenAlgo v1 resting OMS (`th-compat`):** Real `LIMIT`, `SL`, `SL-M`, and `TRAILING_SL` resting orders with live `modifyorder`, `cancelorder` (`404` on unknown ID), `cancelallorder`, `orderbook` states, and per-position `MIS`/`CNC`/`NRML` product tracking in `positionbook`.
- **Unique Parquet partitions:** `record` and `archive` generate IST `YYYY-MM-DD` partition directories and unique `<prefix>_<HHMMSS>_<mmm>_<pid>_<seq>` identifiers so back-to-back runs never overwrite earlier captures.
- **Pure-Rust TLS & provenance:** `tapehelm daemon --tls-cert <pem> --tls-key <pem>` serves HTTPS via `tokio-rustls` (`ring`, zero OpenSSL C dependencies). Release workflow attests `*.tar.gz`, `*.zip`, and `SHA256SUMS.txt` with `actions/attest-build-provenance@v4`.

---

## Explicit Non-Goals

- Exchange FIFO queue priority, hidden/iceberg order modeling, broker RMS/SPAN margin simulation, and live exchange latency modeling are out of scope.
- Tapehelm does not store broker credentials/TOTP secrets, generate trade signals or advisory recommendations, or submit live `--confirm` orders autonomously.
