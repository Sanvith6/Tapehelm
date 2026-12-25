#!/usr/bin/env bash
set -euo pipefail

export PYO3_USE_ABI3_FORWARD_COMPATIBILITY=1
export MOCK_KITE_CONFIRM_TRIPWIRE=1

PASS=0
FAIL=0
SCORECARD=""

run_gate() {
  local name="$1"
  shift
  echo
  echo "=== [${name}] ==="
  if "$@"; then
    echo "PASS (${name})"
    PASS=$((PASS + 1))
    SCORECARD="${SCORECARD}\nPASS  ${name}"
  else
    echo "FAIL (${name})"
    FAIL=$((FAIL + 1))
    SCORECARD="${SCORECARD}\nFAIL  ${name}"
  fi
}

run_gate "Invariants (zero-float/zero-unsafe)" python3 scripts/check_invariants.py
run_gate "Clippy (-D warnings)" cargo clippy --workspace --all-targets -- -D warnings
run_gate "Workspace Tests" cargo test --workspace
run_gate "100k Differential Fuzzer" cargo run --release -p th-chaos --example diff_fuzz -- --ops 100000 --seed 42
run_gate "Isolated Latency Benchmark" cargo run --release -p th-chaos --example bench_latency
run_gate "UI Typecheck + Unit + Build" bash -c 'cd ui && npm run typecheck && node --test scripts/test_ui_helpers.mjs && npm run build'
run_gate "th-py Cargo Check" cargo check --manifest-path crates/th-py/Cargo.toml --features pyo3/extension-module
run_gate "YAML Syntax Check" python3 -c '
import pathlib, yaml
for f in [".github/workflows/ci.yml", ".github/workflows/release.yml", "packaging/winget/tapehelm.yaml"]:
    assert isinstance(yaml.safe_load(pathlib.Path(f).read_text(encoding="utf-8")), dict), f
print("YAML OK")
'
run_gate "Release Build & Version" bash -c 'cargo build --release -p th-cli -p th-mock-kite && ./target/release/tapehelm --version && test -x ./target/release/mock-kite'

echo
echo "================ VERIFICATION SCORECARD ================"
printf "%b\n" "${SCORECARD}"
if [ "${FAIL}" -gt 0 ]; then
  echo "OVERALL: FAIL (${FAIL} failed, ${PASS} passed)"
  exit 1
fi
echo "OVERALL: PASS (${PASS}/${PASS} gates passed)"
