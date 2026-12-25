#!/usr/bin/env bash
set -euo pipefail

FULL_MODE=0
if [[ "${1:-}" == "--full" ]]; then
  FULL_MODE=1
fi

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

run_python_sdk_e2e() (
  set -euo pipefail
  local tmp_venv
  tmp_venv="$(mktemp -d)"
  trap 'rm -rf "${tmp_venv}"' EXIT
  if command -v uv >/dev/null 2>&1; then
    uv venv --python 3.12 "${tmp_venv}"
    uv pip install --python "${tmp_venv}/bin/python" maturin
  else
    python3 -m venv "${tmp_venv}"
    "${tmp_venv}/bin/python" -m pip install --upgrade pip maturin
  fi
  VIRTUAL_ENV="${tmp_venv}" "${tmp_venv}/bin/python" -m maturin develop --manifest-path crates/th-py/Cargo.toml
  "${tmp_venv}/bin/python" -m unittest examples/python/test_sdk.py
  "${tmp_venv}/bin/python" examples/python/vwap_reclaim_strategy.py
)

run_yaml_svg_shell() {
  python3 - <<'PY'
import pathlib, sys, xml.etree.ElementTree as ET, yaml

yaml_files = sorted(
    [
        *pathlib.Path(".github").rglob("*.yml"),
        *pathlib.Path(".github").rglob("*.yaml"),
        *pathlib.Path("packaging").rglob("*.yml"),
        *pathlib.Path("packaging").rglob("*.yaml"),
    ]
)
for f in yaml_files:
    data = yaml.safe_load(f.read_text(encoding="utf-8"))
    if not isinstance(data, dict):
        sys.exit(f"invalid YAML object in {f}")
print("YAML OK:", ", ".join(str(f) for f in yaml_files))

svg = pathlib.Path("docs/assets/banner.svg")
ET.parse(svg)
print(f"SVG XML OK: {svg}")
PY
  bash -n scripts/*.sh .githooks/pre-push
}

run_release_live_demo() {
  cargo build --release -p th-cli -p th-mock-kite
  ./target/release/tapehelm --version
  test -x ./target/release/mock-kite
  node --test ui/scripts/test_live_console.mjs
  bash scripts/demo.sh --check
}

run_gate "1. Invariants (zero-float/zero-unsafe)" python3 scripts/check_invariants.py
run_gate "2. Clippy (-D warnings)" cargo clippy --workspace --all-targets -- -D warnings
run_gate "3. Workspace Tests (unit + red-team + E2E)" cargo test --workspace
run_gate "4. 100k Differential Fuzzer" cargo run --release -p th-chaos --example diff_fuzz -- --ops 100000 --seed 42
run_gate "5. Isolated Latency Benchmark" cargo run --release -p th-chaos --example bench_latency
run_gate "6. UI Typecheck + Unit + Build" bash -c 'cd ui && npm run typecheck && node --test scripts/test_ui_helpers.mjs && npm run build'
run_gate "7. th-py Cargo Check" cargo check --manifest-path crates/th-py/Cargo.toml --features pyo3/extension-module
run_gate "8. Python SDK E2E (test_sdk + vwap_reclaim)" run_python_sdk_e2e
run_gate "9. Installer Parity & Tamper Test" python3 scripts/test_installers.py
run_gate "10. YAML, SVG & Shell Syntax Check" run_yaml_svg_shell
run_gate "11. Release Build & Version" bash -c 'cargo build --release -p th-cli -p th-mock-kite && ./target/release/tapehelm --version && test -x ./target/release/mock-kite'
run_gate "12. Live Console & Demo Check" run_release_live_demo

if [[ "${FULL_MODE}" -eq 1 ]]; then
  run_gate "13. 1M Differential Fuzzer (seed 2026)" cargo run --release -p th-chaos --example diff_fuzz -- --ops 1000000 --seed 2026
  run_gate "14. Release Soak Torture Suite" cargo test --release -p th-cli --test soak_torture -- --ignored --nocapture
fi

echo
echo "================ VERIFICATION SCORECARD ================"
printf "%b\n" "${SCORECARD}"
if [ "${FAIL}" -gt 0 ]; then
  echo "OVERALL: FAIL (${FAIL} failed, ${PASS} passed)"
  exit 1
fi
echo "OVERALL: PASS (${PASS}/${PASS} gates passed)"
