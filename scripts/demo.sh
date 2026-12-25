#!/usr/bin/env bash
set -euo pipefail

CHECK_MODE=0
if [[ "${1:-}" == "--check" ]]; then
  CHECK_MODE=1
fi

TAPEHELM="target/release/tapehelm"
MOCK_KITE="target/release/mock-kite"

if [[ ! -x "${TAPEHELM}" || ! -x "${MOCK_KITE}" ]]; then
  echo "[setup] Building release binaries..."
  cargo build --release -p th-cli --bin tapehelm -p th-mock-kite --bin mock-kite
fi

export TAPEHELM_KITE_BIN="$(pwd)/${MOCK_KITE}"
export MOCK_KITE_CONFIRM_TRIPWIRE=1

echo ""
echo "=== ACT 1 (0:00-0:15): 60-Second Counterfactual Trade Autopsy ==="
"${TAPEHELM}" audit --csv tests/fixtures/sample_console_tradebook.csv

if [[ "${CHECK_MODE}" -eq 0 ]]; then sleep 2; fi

echo ""
echo "=== ACT 2 (0:15-0:30): 300,000-Tick Deterministic Chaos Replay ==="
"${TAPEHELM}" replay --chaos all --ticks 100000

if [[ "${CHECK_MODE}" -eq 0 ]]; then sleep 2; fi

echo ""
echo "=== ACT 3 (0:30-0:45): Live Obsidian Console + OpenAlgo v1 Shim ==="
if [[ "${CHECK_MODE}" -eq 0 ]]; then
  echo "Open the printed http://127.0.0.1:<port>/#token=... URL in your browser."
  echo "Try: L2 Shadow Broker -> SIMULATE BUY -> KILL SWITCH -> retry BUY (BLOCKED)."
  echo "Press Ctrl+C to stop cleanly and flush WAL."
  echo ""
  exec "${TAPEHELM}" up --demo-replay --compat openalgo-v1 --csv tests/fixtures/sample_console_tradebook.csv
fi

TMP_DIR="$(mktemp -d)"
OUT_LOG="${TMP_DIR}/stdout.log"
ERR_LOG="${TMP_DIR}/stderr.log"
WAL_PATH="${TMP_DIR}/demo.wal"
"${TAPEHELM}" up --port 0 --demo-replay --compat openalgo-v1 --csv tests/fixtures/sample_console_tradebook.csv --wal "${WAL_PATH}" >"${OUT_LOG}" 2>"${ERR_LOG}" &
PID=$!
cleanup() {
  if kill -0 "${PID}" 2>/dev/null; then
    kill "${PID}" 2>/dev/null || true
    wait "${PID}" 2>/dev/null || true
  fi
  rm -rf "${TMP_DIR}"
}
trap cleanup EXIT

URL=""
TOKEN=""
for _ in $(seq 1 100); do
  if ! kill -0 "${PID}" 2>/dev/null; then
    echo "error: tapehelm exited early:" >&2
    cat "${ERR_LOG}" >&2
    exit 1
  fi
  if grep -qE 'http://127\.0\.0\.1:[0-9]+/#token=[0-9a-fA-F]+' "${OUT_LOG}"; then
    LINE="$(grep -oE 'http://127\.0\.0\.1:[0-9]+/#token=[0-9a-fA-F]+' "${OUT_LOG}" | head -n1)"
    URL="${LINE%%/#token=*}"
    TOKEN="${LINE##*#token=}"
    break
  fi
  sleep 0.15
done

if [[ -z "${URL}" || -z "${TOKEN}" ]]; then
  echo "error: timed out waiting for tapehelm console URL" >&2
  exit 1
fi

curl -fsS --max-time 5 -H "Authorization: Bearer ${TOKEN}" "${URL}/api/health" | grep -q '"kite_ok":true'
curl -fsS --max-time 5 -X POST -H "Authorization: Bearer ${TOKEN}" -H "Content-Type: application/json" \
  -d '{"exchange":"NFO","symbol":"NIFTY26DECCE","side":"BUY","order_type":"MARKET","product":"NRML","quantity":1,"client_order_id":"demo-check-buy-1"}' \
  "${URL}/api/paper/order" | grep -q '"status":"simulated"'
curl -fsS --max-time 5 -X POST -H "Authorization: Bearer ${TOKEN}" "${URL}/api/risk/kill-switch" | grep -q '"kill_switch_tripped":true'
curl -fsS --max-time 5 -X POST -H "Authorization: Bearer ${TOKEN}" -H "Content-Type: application/json" \
  -d '{"exchange":"NFO","symbol":"NIFTY26DECCE","side":"BUY","order_type":"MARKET","product":"NRML","quantity":1,"client_order_id":"demo-check-buy-2"}' \
  "${URL}/api/paper/order" | grep -q '"status":"blocked"'

echo "DEMO CHECK OK: Act 1 audit + Act 2 replay + Act 3 /api/health, /api/paper/order, /api/risk/kill-switch (post-latch blocked)."
