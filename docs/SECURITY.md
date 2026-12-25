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

- **Zero Credential Config Guard (`tapehelm.toml`):** The config loader rejects forbidden credential keys (`password`, `totp`, `api_secret`, `access_token`, `dhan_access_token`) and fails closed on parse errors or float values.
- **Webhook Egress Guard (`tapehelm watch`):** Webhook URLs are restricted to `https://` or explicit loopback addresses (`http://127.0.0.1` / `http://localhost`).

### 4. Headless Split-Mode Transport (`th-sync` Protocol v2 + Pure-Rust TLS)
- **AEAD encryption & per-session subkeys:** Derives a per-session 256-bit ChaCha20-Poly1305 subkey from the shared session token via HKDF-SHA256 (`salt = b"tapehelm-sync-v2"`, `info = b"tapehelm-sync-v2" || session_id`).
- **Wire frame (17-byte header):** `[direction: u8 (1=C2S, 2=S2C) | session_id: [u8; 8] | counter: u64 LE | ciphertext_and_tag]`. Nonce is `[direction, 0, 0, 0, counter_le]` (12 bytes), and the full 17-byte header is bound as associated data (AAD).
- **Replay & DoS protection:** Server maintains a bounded **`SessionLruTable`** keyed by 64-bit `session_id` with true LRU eviction so floods of spoofed sessions cannot evict active sessions, and per-session `ReplayGuard`s rejecting out-of-order or replayed counters (`SyncError::ReplayDetected`). Failed decrypts never advance the replay watermark or LRU recency.
- **Native pure-Rust TLS:** `tapehelm daemon --tls-cert <pem> --tls-key <pem>` serves HTTPS via `tokio-rustls` (`ring`, zero OpenSSL/C dependencies); `reqwest` also uses `rustls-tls` (`default-features = false`).
- **Fail-closed non-loopback `--compat openalgo-v1` guard:** Binding `daemon` to a non-loopback address with `--compat openalgo-v1` is **hard-rejected** unless `--tls-cert`/`--tls-key` are supplied or `--allow-insecure-http` is explicitly passed, preventing plaintext transmission of OpenAlgo body `apikey` values.

### 5. Supply-Chain & Memory Safety
- Workspace lints enforce `unsafe_code = "deny"`, `clippy::unwrap_used = "deny"`, `clippy::expect_used = "deny"`, and `clippy::panic = "deny"`.
- `scripts/check_invariants.py` runs in CI across Linux, Windows, and macOS.
- Install scripts (`install.sh`, `install.ps1`) verify downloaded archive SHA-256 hashes against `SHA256SUMS.txt` and fail closed on mismatch.

---

## Reporting Vulnerabilities

If you discover a security issue in Tapehelm, please do **not** open a public issue containing exploit details or live broker payloads. Use GitHub Security Advisories (private vulnerability reporting) on the repository with reproduction steps and affected commit/tag. We aim to acknowledge reports within 48 hours and coordinate a fix before disclosure.
