## Summary

<!-- Briefly describe what changed and why. -->

## Verification Checklist

- [ ] `python scripts/check_invariants.py` passes (`0` disallowed floats, `0` Rust `unsafe`)
- [ ] `cargo clippy --workspace --all-targets -- -D warnings` passes
- [ ] `cargo test --workspace` passes (new regression tests added if fixing a bug or adding behavior)
- [ ] UI changes (if any): `npm --prefix ui run typecheck`, `node --test ui/scripts/test_ui_helpers.mjs`, and `npm --prefix ui run build` pass
- [ ] No secrets, tokens, TOTP seeds, or live broker credentials added anywhere
- [ ] Docs updated if CLI flags, endpoints, or verified metrics changed
