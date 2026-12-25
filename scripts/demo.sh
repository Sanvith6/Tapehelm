#!/usr/bin/env bash
set -euo pipefail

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

sleep 2

echo ""
echo "=== ACT 2 (0:15-0:30): 300,000-Tick Deterministic Chaos Replay ==="
"${TAPEHELM}" replay --chaos all --ticks 100000

sleep 2

echo ""
echo "=== ACT 3 (0:30-0:45): Live Obsidian Console + OpenAlgo v1 Shim ==="
echo "Open the printed http://127.0.0.1:<port>/#token=... URL in your browser."
echo "Try: L2 Shadow Broker -> SIMULATE BUY -> KILL SWITCH -> retry BUY (BLOCKED)."
echo "Press Ctrl+C to stop cleanly and flush WAL."
echo ""
"${TAPEHELM}" up --demo-replay --compat openalgo-v1 --csv tests/fixtures/sample_console_tradebook.csv
