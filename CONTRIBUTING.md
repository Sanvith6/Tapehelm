# Contributing to Tapehelm

Thanks for your interest in contributing to Tapehelm. Please keep pull requests focused, deterministic, and strictly aligned with the repository invariants below.

## Architecture Overview

See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for the 16-crate map (15 workspace crates + excluded `crates/th-py`) and data-flow diagram.

## Local Setup

Prerequisites:
- Rust `1.88+` (`rustup`, `clippy`)
- Node.js `22+` (`npm`) for `ui/`
- Python `3.10+` (`uv` recommended for `crates/th-py`)

```sh
# 1. Build embedded UI first (rust-embed reads ui/dist)
npm --prefix ui ci
npm --prefix ui run build

# 2. Optional: enable local pre-push hook (invariants + clippy -D warnings)
git config core.hooksPath .githooks

# 3. Run all verification gates
# Windows (PowerShell 5.1+)
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/verify_all.ps1

# Linux / macOS
bash scripts/verify_all.sh
```

## Non-Negotiable Engineering Invariants

1. **Zero `unsafe` Rust** anywhere in the workspace (`unsafe_code = "deny"`).
2. **Zero floating-point (`f32`/`f64`)** on the hot path. Floating-point transcendental math is isolated strictly inside `crates/th-store/src/greeks.rs` and immediately converted to fixed-point integers. Enforced by `python scripts/check_invariants.py`.
3. **No `unwrap`/`expect`/`panic`** in library or binary production code (tests may explicitly allow `clippy::unwrap_used` / `clippy::expect_used`).
4. **Fail-closed safety:** Never weaken `READ_ONLY`/`PAPER_ONLY` guards, never invoke shell wrappers (`sh -c`, `cmd /C`), and never commit or log broker credentials, TOTP codes, `config.json`, or `DHAN_ACCESS_TOKEN`.
5. **Zero Clippy warnings** under `cargo clippy --workspace --all-targets -- -D warnings`.

## Pull Request & Commit Conventions

- Use [Conventional Commits](https://www.conventionalcommits.org/) (`feat:`, `fix:`, `docs:`, `test:`, `chore:`).
- Add regression tests for every bug fix (unit, red-team, or E2E as appropriate).
- Update docs when changing CLI flags, HTTP/RPC endpoints, or verified metrics.
- Run `scripts/verify_all.ps1` (or `scripts/verify_all.sh`) and include the result in your PR description.

## Security Issues

Do **not** report security vulnerabilities in public issues. See [docs/SECURITY.md](docs/SECURITY.md#reporting-vulnerabilities).
