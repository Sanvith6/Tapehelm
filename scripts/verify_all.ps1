# Master Verification Gate for Tapehelm (Windows PowerShell 5.1+)
# Standard mode: 12 gates. Pass -Browser to add Playwright E2E; pass -Full to run all 15 gates
# (adds 1M diff_fuzz + release soak_torture + Playwright browser E2E).

param(
    [switch]$Full,
    [switch]$Browser
)

$ErrorActionPreference = 'Stop'

$results = [System.Collections.Generic.List[PSCustomObject]]::new()

function Invoke-Gate {
    param(
        [string]$Name,
        [scriptblock]$Action
    )
    Write-Host "`n=== [$Name] ===" -ForegroundColor Cyan
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    try {
        & $Action
        if ($LASTEXITCODE -ne 0) {
            throw "exit code $LASTEXITCODE"
        }
        $sw.Stop()
        $results.Add([PSCustomObject]@{ Gate = $Name; Status = 'PASS'; Detail = ('{0:N1}s' -f $sw.Elapsed.TotalSeconds) })
        Write-Host "PASS ($($Name))" -ForegroundColor Green
    } catch {
        $sw.Stop()
        $results.Add([PSCustomObject]@{ Gate = $Name; Status = 'FAIL'; Detail = $_.Exception.Message })
        Write-Host "FAIL ($($Name)): $($_.Exception.Message)" -ForegroundColor Red
    }
}

$env:PYO3_USE_ABI3_FORWARD_COMPATIBILITY = '1'
$env:MOCK_KITE_CONFIRM_TRIPWIRE = '1'
$verifyConsoleTmp = Join-Path $env:TEMP ('tapehelm-verify-console-' + [Guid]::NewGuid().ToString('N'))
$env:TAPEHELM_CONSOLE_FILE = Join-Path $verifyConsoleTmp 'console.json'

Invoke-Gate '1. Invariants (zero-float/zero-unsafe)' {
    $global:LASTEXITCODE = 0
    python scripts/check_invariants.py
}

Invoke-Gate '2. Clippy (-D warnings)' {
    $global:LASTEXITCODE = 0
    cargo clippy --workspace --all-targets -- -D warnings
}

Invoke-Gate '3. Workspace Tests (unit + red-team + E2E)' {
    $global:LASTEXITCODE = 0
    cargo test --workspace
}

Invoke-Gate '4. 100k Differential Fuzzer' {
    $global:LASTEXITCODE = 0
    cargo run --release -p th-chaos --example diff_fuzz -- --ops 100000 --seed 42
}

Invoke-Gate '5. Isolated Latency Benchmark' {
    $global:LASTEXITCODE = 0
    cargo run --release -p th-chaos --example bench_latency
}

Invoke-Gate '6. UI Typecheck + Unit + Build' {
    Push-Location ui
    try {
        $global:LASTEXITCODE = 0
        npm run typecheck
        if ($LASTEXITCODE -ne 0) { return }
        node --test scripts/test_ui_helpers.mjs
        if ($LASTEXITCODE -ne 0) { return }
        npm run build
    } finally {
        Pop-Location
    }
}

Invoke-Gate '7. th-py Cargo Check' {
    $global:LASTEXITCODE = 0
    cargo check --manifest-path crates/th-py/Cargo.toml --features pyo3/extension-module
}

Invoke-Gate '8. Python SDK E2E (test_sdk + vwap_reclaim)' {
    $global:LASTEXITCODE = 0
    $tmpVenv = Join-Path $env:TEMP ("tapehelm-py-venv-" + [Guid]::NewGuid().ToString('N'))
    $prevVirtualEnv = $env:VIRTUAL_ENV
    try {
        uv venv --python 3.12 $tmpVenv
        if ($LASTEXITCODE -ne 0) { return }
        $venvPy = Join-Path $tmpVenv 'Scripts\python.exe'
        uv pip install --python $venvPy maturin
        if ($LASTEXITCODE -ne 0) { return }
        $env:VIRTUAL_ENV = $tmpVenv
        & $venvPy -m maturin develop --manifest-path crates/th-py/Cargo.toml
        if ($LASTEXITCODE -ne 0) { return }
        & $venvPy -m unittest examples/python/test_sdk.py
        if ($LASTEXITCODE -ne 0) { return }
        & $venvPy examples/python/vwap_reclaim_strategy.py
    } finally {
        if ($null -eq $prevVirtualEnv) {
            Remove-Item Env:VIRTUAL_ENV -ErrorAction SilentlyContinue
        } else {
            $env:VIRTUAL_ENV = $prevVirtualEnv
        }
        Remove-Item -Path $tmpVenv -Recurse -Force -ErrorAction SilentlyContinue
    }
}

Invoke-Gate '9. Installer Parity & Tamper Test' {
    $global:LASTEXITCODE = 0
    python scripts/test_installers.py
}

Invoke-Gate '10. YAML, SVG & Shell Syntax Check' {
    $global:LASTEXITCODE = 0
    @'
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
'@ | uvx --with pyyaml python -
    if ($LASTEXITCODE -ne 0) { return }
    $bashCmd = Get-Command bash -ErrorAction SilentlyContinue
    if ($bashCmd) {
        $shFiles = @(Get-ChildItem scripts -Filter '*.sh' | ForEach-Object { "scripts/$($_.Name)" }) + '.githooks/pre-push'
        foreach ($sf in $shFiles) {
            & $bashCmd.Source -n $sf
            if ($LASTEXITCODE -ne 0) { return }
        }
        Write-Host "BASH -N OK: $($shFiles.Count) file(s)"
    } else {
        Write-Host "NOTE: bash not found on PATH; skipped bash -n"
    }
}

Invoke-Gate '11. PowerShell AST Check' {
    $global:LASTEXITCODE = 0
    $psFiles = @('scripts/install.ps1', 'scripts/demo.ps1', 'scripts/verify_all.ps1')
    foreach ($f in $psFiles) {
        $tokens = $null
        $errors = $null
        [void][System.Management.Automation.Language.Parser]::ParseFile((Resolve-Path $f).Path, [ref]$tokens, [ref]$errors)
        if ($errors -and $errors.Count -gt 0) {
            throw "Parse error in ${f}: $($errors[0].Message)"
        }
    }
    Write-Host "PS1 AST OK: $($psFiles -join ', ')"
}

Invoke-Gate '12. Release Build, Live Console & Demo Check' {
    $global:LASTEXITCODE = 0
    cargo build --release -p th-cli -p th-mock-kite
    if ($LASTEXITCODE -ne 0) { return }
    $ver = & 'target\release\tapehelm.exe' --version
    $size = (Get-Item 'target\release\tapehelm.exe').Length
    Write-Host "$ver | $size bytes ($([math]::Round($size / 1MB, 2)) MB)"
    $mkSize = (Get-Item 'target\release\mock-kite.exe').Length
    Write-Host "mock-kite | $mkSize bytes ($([math]::Round($mkSize / 1MB, 2)) MB)"
    node --test ui/scripts/test_live_console.mjs
    if ($LASTEXITCODE -ne 0) { return }
    powershell -NoProfile -ExecutionPolicy Bypass -File scripts/demo.ps1 -Check
}

if ($Full) {
    Invoke-Gate '13. 1M Differential Fuzzer (seed 2026)' {
        $global:LASTEXITCODE = 0
        cargo run --release -p th-chaos --example diff_fuzz -- --ops 1000000 --seed 2026
    }

    Invoke-Gate '14. Release Soak Torture Suite' {
        $global:LASTEXITCODE = 0
        cargo test --release -p th-cli --test soak_torture -- --ignored --nocapture
    }
}

if ($Full -or $Browser) {
    Invoke-Gate '15. Playwright Real-Browser E2E & WCAG AA Suite' {
        Push-Location ui
        try {
            $global:LASTEXITCODE = 0
            npm run test:e2e
        } finally {
            Pop-Location
        }
    }
}

Write-Host "`n================ VERIFICATION SCORECARD ================" -ForegroundColor Yellow
$results | Format-Table -AutoSize
$failed = @($results | Where-Object { $_.Status -eq 'FAIL' }).Count
if ($failed -gt 0) {
    Write-Host "OVERALL: FAIL ($failed gate(s) failed)" -ForegroundColor Red
    exit 1
}
Write-Host "OVERALL: PASS ($($results.Count)/$($results.Count) gates passed)" -ForegroundColor Green
exit 0
