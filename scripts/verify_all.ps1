# Master Sprint 4C / Release Verification Gate (Windows PowerShell 5.1+)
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

Invoke-Gate 'Invariants (zero-float/zero-unsafe)' {
    $global:LASTEXITCODE = 0
    python scripts/check_invariants.py
}

Invoke-Gate 'Clippy (-D warnings)' {
    $global:LASTEXITCODE = 0
    cargo clippy --workspace --all-targets -- -D warnings
}

Invoke-Gate 'Workspace Tests (unit + red-team + E2E)' {
    $global:LASTEXITCODE = 0
    cargo test --workspace
}

Invoke-Gate '100k Differential Fuzzer' {
    $global:LASTEXITCODE = 0
    cargo run --release -p th-chaos --example diff_fuzz -- --ops 100000 --seed 42
}

Invoke-Gate 'Isolated Latency Benchmark' {
    $global:LASTEXITCODE = 0
    cargo run --release -p th-chaos --example bench_latency
}

Invoke-Gate 'UI Typecheck + Unit + Build' {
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

Invoke-Gate 'th-py Cargo Check' {
    $global:LASTEXITCODE = 0
    cargo check --manifest-path crates/th-py/Cargo.toml --features pyo3/extension-module
}

Invoke-Gate 'YAML Syntax Check' {
    $global:LASTEXITCODE = 0
    @'
import pathlib, sys, yaml
files = [
    ".github/workflows/ci.yml",
    ".github/workflows/release.yml",
    "packaging/winget/tapehelm.yaml",
]
for f in files:
    data = yaml.safe_load(pathlib.Path(f).read_text(encoding="utf-8"))
    if not isinstance(data, dict):
        sys.exit(f"invalid YAML object in {f}")
print("YAML OK:", ", ".join(files))
'@ | uvx --with pyyaml python -
}

Invoke-Gate 'PowerShell AST Check' {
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

Invoke-Gate 'Release Build & Version' {
    $global:LASTEXITCODE = 0
    cargo build --release -p th-cli -p th-mock-kite
    if ($LASTEXITCODE -ne 0) { return }
    $ver = & 'target\release\tapehelm.exe' --version
    $size = (Get-Item 'target\release\tapehelm.exe').Length
    Write-Host "$ver | $size bytes ($([math]::Round($size / 1MB, 2)) MB)"
    $mkSize = (Get-Item 'target\release\mock-kite.exe').Length
    Write-Host "mock-kite | $mkSize bytes ($([math]::Round($mkSize / 1MB, 2)) MB)"
}

Write-Host "`n================ VERIFICATION SCORECARD ================" -ForegroundColor Yellow
$results | Format-Table -AutoSize
$failed = ($results | Where-Object { $_.Status -eq 'FAIL' }).Count
if ($failed -gt 0) {
    Write-Host "OVERALL: FAIL ($failed gate(s) failed)" -ForegroundColor Red
    exit 1
}
Write-Host "OVERALL: PASS ($($results.Count)/$($results.Count) gates passed)" -ForegroundColor Green
exit 0
