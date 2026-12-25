# Tapehelm 45-Second Offline Demo (PowerShell)
# Uses mock-kite + bundled sample_console_tradebook.csv (zero live credentials required).
# Pass -Check for non-interactive automated verification of all 3 acts.

param(
    [switch]$Check
)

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
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

if (-not $Check) { Start-Sleep -Seconds 2 }

Write-Host "`n=== ACT 2 (0:15-0:30): 300,000-Tick Deterministic Chaos Replay ==="
& $Tapehelm replay --chaos all --ticks 100000
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

if (-not $Check) { Start-Sleep -Seconds 2 }

Write-Host "`n=== ACT 3 (0:30-0:45): Live Obsidian Console + OpenAlgo v1 Shim ==="
if (-not $Check) {
    Write-Host "Open the printed http://127.0.0.1:<port>/#token=... URL in your browser."
    Write-Host "Try: L2 Shadow Broker -> SIMULATE BUY -> KILL SWITCH -> retry BUY (BLOCKED)."
    Write-Host "Press Ctrl+C to stop cleanly and flush WAL.`n"
    & $Tapehelm up --demo-replay --compat openalgo-v1 --csv tests/fixtures/sample_console_tradebook.csv
    exit $LASTEXITCODE
}

$outLog = Join-Path $env:TEMP ("tapehelm-demo-out-" + [Guid]::NewGuid().ToString('N') + ".log")
$errLog = Join-Path $env:TEMP ("tapehelm-demo-err-" + [Guid]::NewGuid().ToString('N') + ".log")
$walPath = Join-Path $env:TEMP ("tapehelm-demo-" + [Guid]::NewGuid().ToString('N') + ".wal")
$proc = Start-Process -FilePath (Resolve-Path $Tapehelm).Path `
    -ArgumentList @('up', '--port', '0', '--demo-replay', '--compat', 'openalgo-v1', '--csv', 'tests/fixtures/sample_console_tradebook.csv', '--wal', $walPath) `
    -RedirectStandardOutput $outLog -RedirectStandardError $errLog -NoNewWindow -PassThru

try {
    $url = $null
    $token = $null
    $deadline = (Get-Date).AddSeconds(15)
    while ((Get-Date) -lt $deadline) {
        if ($proc.HasExited) {
            $errText = if (Test-Path $errLog) { Get-Content $errLog -Raw } else { '' }
            throw "tapehelm exited early (code=$($proc.ExitCode)): $errText"
        }
        if (Test-Path $outLog) {
            $content = Get-Content $outLog -Raw
            if ($content -match 'http://127\.0\.0\.1:(\d+)/#token=([0-9a-fA-F]+)') {
                $url = "http://127.0.0.1:$($Matches[1])"
                $token = $Matches[2]
                break
            }
        }
        Start-Sleep -Milliseconds 150
    }
    if (-not $url -or -not $token) {
        throw "Timed out waiting for tapehelm console URL"
    }

    $headers = @{ Authorization = "Bearer $token" }
    $health = Invoke-RestMethod -Uri "$url/api/health" -Headers $headers -TimeoutSec 5
    if (-not $health.kite_ok) { throw "/api/health kite_ok was false" }

    $orderPayload = @{
        exchange = 'NFO'
        symbol = 'NIFTY26DECCE'
        side = 'BUY'
        order_type = 'MARKET'
        product = 'NRML'
        quantity = 1
        client_order_id = 'demo-check-buy-1'
    } | ConvertTo-Json
    $order = Invoke-RestMethod -Method Post -Uri "$url/api/paper/order" -Headers $headers -ContentType 'application/json' -Body $orderPayload -TimeoutSec 5
    if ($order.status -ne 'simulated') { throw "expected simulated order, got $($order.status)" }

    $ks = Invoke-RestMethod -Method Post -Uri "$url/api/risk/kill-switch" -Headers $headers -TimeoutSec 5
    if (-not $ks.kill_switch_tripped) { throw "kill switch did not latch" }

    $blockedPayload = @{
        exchange = 'NFO'
        symbol = 'NIFTY26DECCE'
        side = 'BUY'
        order_type = 'MARKET'
        product = 'NRML'
        quantity = 1
        client_order_id = 'demo-check-buy-2'
    } | ConvertTo-Json
    $blocked = Invoke-RestMethod -Method Post -Uri "$url/api/paper/order" -Headers $headers -ContentType 'application/json' -Body $blockedPayload -TimeoutSec 5
    if ($blocked.status -ne 'blocked') { throw "expected post-kill-switch order blocked, got $($blocked.status)" }

    Write-Host "DEMO CHECK OK: Act 1 audit + Act 2 replay + Act 3 /api/health, /api/paper/order, /api/risk/kill-switch (post-latch blocked)." -ForegroundColor Green
} finally {
    if ($proc -and -not $proc.HasExited) {
        Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
        $proc.WaitForExit(3000) | Out-Null
    }
    Remove-Item $outLog, $errLog, $walPath -Force -ErrorAction SilentlyContinue
}
