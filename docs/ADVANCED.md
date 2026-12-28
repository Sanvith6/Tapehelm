# Tapehelm — Advanced Workflows & Power-User Reference

This guide covers power-user and infrastructure workflows that live outside the core front-door quickstarts in [`README.md`](../README.md). Every command and flag below matches `tapehelm v0.4.0`.

---

## 1. OpenAlgo v1 Compatibility Shim (`/api/v1/*`)

Start the local paper sandbox with the opt-in OpenAlgo v1 router mounted at `/api/v1`:

```sh
tapehelm up --mock --no-open --compat openalgo-v1 --compat-apikey dev-key
```

- **Authentication contract:** All `/api/v1/*` endpoints expect `"apikey"` inside the JSON request body (validated via constant-time comparison). Native console `/api/*` endpoints use `Authorization: Bearer <token>`.
- **Product tracking:** Paper positions preserve the submitted `product` (`MIS`, `CNC`, `NRML`, `MTF`) so `POST /api/v1/placeorder` with `"product": "MIS"` reports `"product": "MIS"` in `POST /api/v1/positionbook`.
- **Resting OMS:** Supports real `MARKET`, `LIMIT`, `SL`, `SL-M`, and `TRAILING_SL` orders with live `modifyorder`, `cancelorder` (`404` on unknown order ID), `cancelallorder`, `closeposition`, `orderbook`, `tradebook`, `positionbook`, `funds`, `quotes`, and `depth`.
- **SEBI compatibility note:** OpenAlgo `/api/v1/placeorder` preserves standard OpenAlgo client compatibility (existing bots without `market_protection` continue to run in paper analyze mode). Every order still passes through `RiskKernel` -> `L2Matcher` -> `PaperLedger` -> `WalWriter` and never invokes live `kite --confirm`.

Example order placement:

```sh
curl -s http://127.0.0.1:7700/api/v1/placeorder \
  -H "Content-Type: application/json" \
  -d '{"apikey":"dev-key","strategy":"vwap","symbol":"NIFTY26DECCE","exchange":"NFO","action":"BUY","product":"MIS","pricetype":"MARKET","quantity":"10"}'
```

---

## 2. Console-Attached vs. Standalone MCP (`tapehelm mcp`)

Tapehelm ships a zero-OAuth local stdio JSON-RPC 2.0 MCP server (`15` tools, locked strictly to `read-only` or `paper-only`):

```sh
tapehelm mcp config
tapehelm mcp serve --mode paper-only
```

- **Auto-discovery (`v0.3.2+`):** When `tapehelm up` is running, it writes its loopback URL and per-launch 256-bit bearer token to `~/.tapehelm/console.json` (mode `0o600` on Unix). `tapehelm mcp serve` automatically discovers that file and routes `paper_place_order`, `simulate_paper_order`, `paper_modify_order`, `paper_cancel_order`, `get_paper_portfolio`, `get_portfolio`, and `check_risk_status` straight through the running console (`"routed_to_console": true`, `Source: MCP`, immediately obeying the browser or CLI Kill Switch).
- **Standalone fallback:** If no console is running (or reachable), `tapehelm mcp serve` falls back cleanly to its in-memory paper engine (`"routed_to_console": false`).
- **Environment overrides:**
  - `TAPEHELM_CONSOLE_FILE=/path/to/console.json` — isolate discovery per test or workspace.
  - `TAPEHELM_CONSOLE_URL=http://127.0.0.1:7700` + `TAPEHELM_TOKEN=<hex>` — explicitly target a loopback console without reading `~/.tapehelm/console.json`.
- **Schema clarity:** `get_quote` returns both formatted 4-decimal rupee strings (`"last_price"`, `"price"`) and exact scaled integers (`"last_price_e4"`, `"price_e4"`). `paper_place_order` and `simulate_paper_order` enforce SEBI 2026 `SEBI_NAKED_MARKET_BLOCKED` (pass `market_protection: -1` or `0.5`–`5`) and `SEBI_IOC_BLOCKED` on commodity exchanges (`MCX`/`NCDEX`/`BCO`).

---

## 3. Historical Parquet Capture & Deterministic Chaos Replay

Record strictly read-only live market ticks into daily IST-partitioned Zstd Parquet files and a CRC32 binary WAL, then replay deterministically offline:

```sh
# Record live read-only ticks (supports --broker kite or --broker dhan; 0 live POST /orders)
tapehelm record --broker dhan --symbols NSE:RELIANCE --out-dir data/

# Archive option-chain OI + Black-76 Greeks/GEX snapshot to Zstd Parquet
tapehelm archive --underlying NIFTY --strikes 6 --out-dir data/

# Replay recorded Parquet file or partition directory through the full Risk + L2 + Ledger engine
tapehelm replay --parquet data/

# Run 3 deterministic offline L2 chaos scenarios (300,000 ticks total)
tapehelm replay --chaos all --ticks 100000
```

Each `record` and `archive` invocation writes unique IST `YYYY-MM-DD` partition directories and collision-free run IDs so back-to-back captures never overwrite prior files.

---

## 4. Split-VPS Encrypted Daemon & Desktop Connect

Run a headless engine on a VPS over pure-Rust `rustls` TLS + ChaCha20-Poly1305 AEAD v2 RPC (with HKDF-SHA256 session keys, 64-bit session IDs, and pre-auth Poly1305 verification), and attach a localhost desktop console to it:

```sh
# On the VPS (pure-Rust rustls TLS; zero OpenSSL C dependencies)
tapehelm daemon --bind 0.0.0.0:7700 --broker kite --tls-cert cert.pem --tls-key key.pem --demo-replay

# On your local desktop (forwards paper orders, cancels, modifies & kill-switch by default)
tapehelm connect --remote https://vps.example:7700 --token <hex-token>

# Read-only desktop mirror (rejects local mutations with HTTP 403)
tapehelm connect --remote https://vps.example:7700 --token <hex-token> --read-only
```

---

## 5. PyO3 Python Strategy SDK (`th-py`)

Build the `abi3-py310` native Python extension for deterministic offline backtesting and tradebook auditing without Python floating-point drift:

```sh
uv venv .venv
PYO3_USE_ABI3_FORWARD_COMPATIBILITY=1 uvx maturin develop --manifest-path crates/th-py/Cargo.toml
python examples/python/vwap_reclaim_strategy.py
```

See [`examples/python/vwap_reclaim_strategy.py`](../examples/python/vwap_reclaim_strategy.py) for a complete working strategy example.

---

## 6. Safe TOML Config, Read-Only P&L Watcher, Offline Doctor & Completions

```sh
# Generate a well-commented non-secret tapehelm.toml (rejects credential keys on load)
tapehelm init

# Passive 100% read-only P&L and GEX-flip watcher (never places/modifies/cancels orders)
tapehelm watch --max-daily-loss 3000 --webhook https://hooks.example/alert

# Validate local config, version, hooks, and MCP registration offline (zero network/broker calls)
tapehelm doctor --no-live --json

# Generate shell tab completions offline (no broker login required)
tapehelm completions powershell   # or bash | zsh | fish
```

---

## Further Reading

- [Architecture & 16-Crate Map](ARCHITECTURE.md)
- [Security Model & Threat Mitigations](SECURITY.md)
- [Benchmarks & Differential Fuzzing](BENCHMARKS.md)
- [Changelog](../CHANGELOG.md)
