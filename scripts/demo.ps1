# Tapehelm 45-Second Offline Demo (PowerShell)
# Uses mock-kite + bundled sample_console_tradebook.csv (zero live credentials required).

$ErrorActionPreference = 'Stop'

$Tapehelm = "target\release\tapehelm.exe"
$MockKite = "target\release\mock-kite.exe"

if (-not (Test-Path $Tapehelm) -or -not (Test-Path $MockKite)) {
    Write-Host "[setup] Building release binaries..."
    cargo build --release -p th-cli --bin tapehelm -p th-mock-kite --bin mock-kite
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}

$env:TAPEHELM_KITE_BIN = (Resolve-Path $MockKite).Path
$env:MOCK_KITE_CONFIRM_TRIPWIRE = "1"

Write-Host "`n=== ACT 1 (0:00-0:15): 60-Second Counterfactual Trade Autopsy ==="
& $Tapehelm audit --csv tests/fixtures/sample_console_tradebook.csv

Start-Sleep -Seconds 2

Write-Host "`n=== ACT 2 (0:15-0:30): 300,000-Tick Deterministic Chaos Replay ==="
& $Tapehelm replay --chaos all --ticks 100000

Start-Sleep -Seconds 2

Write-Host "`n=== ACT 3 (0:30-0:45): Live Obsidian Console + OpenAlgo v1 Shim ==="
Write-Host "Open the printed http://127.0.0.1:<port>/#token=... URL in your browser."
Write-Host "Try: L2 Shadow Broker -> SIMULATE BUY -> KILL SWITCH -> retry BUY (BLOCKED)."
Write-Host "Press Ctrl+C to stop cleanly and flush WAL.`n"
& $Tapehelm up --demo-replay --compat openalgo-v1 --csv tests/fixtures/sample_console_tradebook.csv
