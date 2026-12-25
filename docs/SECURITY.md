# Security Model & Threat Mitigations

Tapehelm is built fail-closed around one rule: **neither an AI agent, nor a migrated script, nor a malformed network request may trigger an unintended live broker order or exfiltrate broker credentials.**

---

## Security Controls

### 1. Zero Credential Storage & Redaction
- **Zerodha (`th-kite`):** Delegates authentication exclusively to the user's local `kite-cli` binary. Tapehelm never reads, parses, logs, or writes Zerodha passwords, TOTP seeds, API secrets, or `kite-cli`'s `config.json`.
- **DhanHQ (`th-dhan`):** Reads `DHAN_ACCESS_TOKEN` strictly from environment variables into memory. `DhanAdapter`'s `Debug` implementation prints `"[REDACTED]"`; tokens are never written to WAL frames, Parquet files, logs, or API responses.

### 2. Fail-Closed Execution Locks & Subprocess Hygiene
- **Direct execution only:** `th-kite` spawns `kite-cli` solely via `std::process::Command::new(&bin).args(&args)` (never `sh -c` or `cmd /C`), eliminating shell injection.
- **Unbypassable argument guard (`th-kite::guard`):** In `READ_ONLY`, `PAPER_ONLY`, and `REPLAY` modes, rejects any outgoing argv containing `--confirm` (exact, prefix, or embedded substring), `request post|put|delete`, `gtt`, `alerts`, `portfolio convert`, `orders modify`, `orders cancel`, or `orders place` without explicit `--dry-run`. Uses an explicit fail-closed flag allowlist (boolean and value-bearing flags): unknown `-*`/`--*` flags, missing flag values, and flag-like values starting with `-` are hard-rejected so no flag can mask a mutating subcommand. Parameters such as symbols are separately rejected if empty, leading `-`, containing `--confirm`, or containing whitespace/control characters.
- **Durable kill-switch latch:** Manual kill-switch trips (`POST /api/risk/kill-switch` and RPC `TripKillSwitch`) append `SessionMarker { note: "KILL_SWITCH:LATCHED" }` and `flush_and_sync()` the WAL. Reopening a WAL whose latest kill-switch marker is latched automatically re-latches `RiskKernel` on startup so restarts cannot silently disarm it.
- **DhanHQ mutation lock (`th-dhan`):** `POST`/`PUT`/`DELETE` mutations return `DhanError::BlockedByMode` before any HTTP socket call is attempted. `dry_run_order()` constructs a strictly local JSON preview.
- **CI tripwire (`th-mock-kite`):** When `MOCK_KITE_CONFIRM_TRIPWIRE=1`, any `--confirm` without `--dry-run` aborts immediately with exit code `99`.

### 3. Localhost Console Hardening (`th-server`)
- **Loopback bind only:** `bind_localhost` binds strictly to `127.0.0.1:<port>` (never `0.0.0.0`).
- **Per-launch 256-bit bearer token:** Generated from OS CSPRNG via `getrandom` (`64` lowercase hex chars). Verified with constant-time byte comparison; missing/invalid tokens return `401 Unauthorized` on all `/api/*` and `/ws/*` routes.
- **Hash token hygiene:** The UI reads `#token=` from `window.location.hash` on boot and strips it from the address bar immediately via `history.replaceState`.
- **DNS rebinding & CSRF protection:** Middleware applied to **both** the local console router and the headless daemon router fails closed (`403 Forbidden`) on missing, non-UTF-8, or non-loopback `Host` headers and on non-UTF-8 or non-localhost `Origin` headers.
- **Browser headers:** Every response carries `X-Frame-Options: DENY`, `X-Content-Type-Options: nosniff`, and a restrictive `Content-Security-Policy`.
- **Upload cap:** `POST /api/audit/csv` enforces a `10 MiB` body limit.
- **Opt-in compatibility shim:** OpenAlgo v1 (`/api/v1/*`) returns `404` unless `--compat openalgo-v1` is explicitly passed, requires constant-time body `apikey` verification (`403` on mismatch), and routes strictly to paper execution.

### 4. Headless Split-Mode Transport (`th-sync`)
- **AEAD encryption:** Derives a 256-bit ChaCha20-Poly1305 key from the shared session token via HKDF-SHA256 (`salt = b"tapehelm-sync-v1"`, `info = b"aead-key"`).
- **Wire frame:** `[direction: u8 (1=C2S, 2=S2C) | session_salt: [u8; 3] | counter: u64 LE | ciphertext_and_tag]`. The 12-byte prefix serves as both the AEAD nonce and associated data (AAD).
- **Replay protection:** Server maintains per-`session_salt` `ReplayGuard`s rejecting out-of-order or replayed counters (`SyncError::ReplayDetected`). Failed decrypts never advance the replay watermark.
- **Pure-Rust TLS:** `reqwest` uses `rustls-tls` (`default-features = false`), avoiding OpenSSL C vulnerabilities.
- **Deployment guidance for `--compat openalgo-v1`:** `/rpc/v1/sync` is end-to-end AEAD-encrypted, but OpenAlgo v1 clients send `"apikey"` inside JSON request bodies. If running `daemon --bind 0.0.0.0 --compat openalgo-v1`, place it behind a TLS reverse proxy or WireGuard tunnel so OpenAlgo `apikey` values never traverse plaintext HTTP.

### 5. Supply-Chain & Memory Safety
- Workspace lints enforce `unsafe_code = "deny"`, `clippy::unwrap_used = "deny"`, `clippy::expect_used = "deny"`, and `clippy::panic = "deny"`.
- `scripts/check_invariants.py` runs in CI across Linux, Windows, and macOS.
- Install scripts (`install.sh`, `install.ps1`) verify downloaded archive SHA-256 hashes against `SHA256SUMS.txt` and fail closed on mismatch.

---

## Reporting Vulnerabilities

If you discover a security issue in Tapehelm, please do **not** open a public issue containing exploit details or live broker payloads. Use GitHub Security Advisories (private vulnerability reporting) on the repository with reproduction steps and affected commit/tag. We aim to acknowledge reports within 48 hours and coordinate a fix before disclosure.
