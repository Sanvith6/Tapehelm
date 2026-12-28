# Tapehelm Windows installer (PowerShell 5.1+)
# Fetches the release zip, verifies SHA-256 against SHA256SUMS.txt (fail-closed),
# and installs to %LOCALAPPDATA%\Tapehelm\bin\tapehelm.exe.

$ErrorActionPreference = 'Stop'

$Repo = if ($env:TAPEHELM_REPO) { $env:TAPEHELM_REPO } else { 'Sanvith6/Tapehelm' }
$Version = if ($env:TAPEHELM_VERSION) { $env:TAPEHELM_VERSION } else { 'latest' }
$InstallDir = if ($env:TAPEHELM_INSTALL_DIR) {
    $env:TAPEHELM_INSTALL_DIR
} else {
    Join-Path $env:LOCALAPPDATA 'Tapehelm\bin'
}
$Target = 'x86_64-pc-windows-msvc'

[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

function Assert-HttpsUrl {
    param([Parameter(Mandatory=$true)][string]$Url)
    $parsed = [Uri]$Url
    if ($parsed.Scheme -ne 'https') {
        throw "Refusing non-HTTPS URL (downgrade blocked): $Url"
    }
}

$ApiUrl = "https://api.github.com/repos/$Repo/releases/latest"
Assert-HttpsUrl $ApiUrl

if ($Version -eq 'latest') {
    $release = Invoke-RestMethod -Uri $ApiUrl -UseBasicParsing -MaximumRedirection 5
    $Tag = $release.tag_name
} else {
    $Tag = $Version
}

if ([string]::IsNullOrWhiteSpace($Tag)) {
    throw "Failed to resolve release tag for $Repo"
}

$Archive = "tapehelm-$Tag-$Target.zip"
$BaseUrl = "https://github.com/$Repo/releases/download/$Tag"
$ZipUrl = "$BaseUrl/$Archive"
$SumsUrl = "$BaseUrl/SHA256SUMS.txt"
Assert-HttpsUrl $ZipUrl
Assert-HttpsUrl $SumsUrl

$TmpDir = Join-Path $env:TEMP ("tapehelm-install-" + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $TmpDir -Force | Out-Null

try {
    $ZipPath = Join-Path $TmpDir $Archive
    $SumsPath = Join-Path $TmpDir 'SHA256SUMS.txt'

    Write-Host "Downloading $Archive from $Repo..."
    $zipResp = Invoke-WebRequest -Uri $ZipUrl -OutFile $ZipPath -UseBasicParsing -PassThru -MaximumRedirection 5
    if ($zipResp.BaseResponse.ResponseUri -and $zipResp.BaseResponse.ResponseUri.Scheme -ne 'https') {
        throw "Refused non-HTTPS redirect for archive: $($zipResp.BaseResponse.ResponseUri)"
    }
    $sumResp = Invoke-WebRequest -Uri $SumsUrl -OutFile $SumsPath -UseBasicParsing -PassThru -MaximumRedirection 5
    if ($sumResp.BaseResponse.ResponseUri -and $sumResp.BaseResponse.ResponseUri.Scheme -ne 'https') {
        throw "Refused non-HTTPS redirect for checksums: $($sumResp.BaseResponse.ResponseUri)"
    }

    $sumLine = Get-Content -Path $SumsPath | Where-Object { $_ -match "\s$([regex]::Escape($Archive))$" } | Select-Object -First 1
    if (-not $sumLine) {
        throw "Checksum entry not found for $Archive in SHA256SUMS.txt"
    }
    $ExpectedSha = ($sumLine -split '\s+')[0].ToLowerInvariant()
    $ActualSha = (Get-FileHash -Path $ZipPath -Algorithm SHA256).Hash.ToLowerInvariant()

    if ($ActualSha -ne $ExpectedSha) {
        throw "SHA256 mismatch! expected=$ExpectedSha actual=$ActualSha"
    }

    $ExtractDir = Join-Path $TmpDir 'extracted'
    Expand-Archive -Path $ZipPath -DestinationPath $ExtractDir -Force

    $SrcExe = Join-Path $ExtractDir 'tapehelm.exe'
    if (-not (Test-Path $SrcExe)) {
        throw "tapehelm.exe not found inside $Archive"
    }

    New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null
    $DestExe = Join-Path $InstallDir 'tapehelm.exe'
    $OldExe = Join-Path $InstallDir 'tapehelm.exe.old'
    if (Test-Path $OldExe) {
        try {
            Remove-Item -Path $OldExe -Force -ErrorAction Stop
        } catch {
            # Ignore if an older background process still holds tapehelm.exe.old.
        }
    }

    $RenamedRunning = $false
    try {
        Copy-Item -Path $SrcExe -Destination $DestExe -Force -ErrorAction Stop
    } catch {
        if (-not (Test-Path $DestExe)) {
            throw
        }
        $BackupExe = if (Test-Path $OldExe) {
            Join-Path $InstallDir ("tapehelm.exe.old." + [Guid]::NewGuid().ToString('N').Substring(0, 8))
        } else {
            $OldExe
        }
        Move-Item -Path $DestExe -Destination $BackupExe -Force -ErrorAction Stop
        Copy-Item -Path $SrcExe -Destination $DestExe -Force -ErrorAction Stop
        $RenamedRunning = $true
    }
    if ($RenamedRunning) {
        Write-Host "Note: Replaced a running tapehelm.exe via rename (tapehelm.exe.old). Reload MCP in your IDE to pick up the new version."
    }

    # Add InstallDir to persistent User PATH and current session PATH (idempotent).
    $NormDir = $InstallDir.TrimEnd('\')
    $UserPath = [Environment]::GetEnvironmentVariable('Path', 'User')
    $UserEntries = if ($UserPath) { $UserPath -split ';' | Where-Object { $_ } } else { @() }
    $InUserPath = $UserEntries | Where-Object { $_.TrimEnd('\') -ieq $NormDir }
    if (-not $InUserPath) {
        $NewUserPath = if ($UserEntries.Count -gt 0) {
            ($UserEntries + $InstallDir) -join ';'
        } else {
            $InstallDir
        }
        [Environment]::SetEnvironmentVariable('Path', $NewUserPath, 'User')
        Write-Host "Added $InstallDir to User PATH."
    }

    $SessEntries = if ($env:Path) { $env:Path -split ';' | Where-Object { $_ } } else { @() }
    $InSessPath = $SessEntries | Where-Object { $_.TrimEnd('\') -ieq $NormDir }
    if (-not $InSessPath) {
        $env:Path = if ($env:Path) { "$InstallDir;$env:Path" } else { $InstallDir }
        Write-Host "Updated current session PATH (tapehelm is ready to run immediately)."
    }

    Write-Host "Installed $DestExe"
    $OrigOutEnc = [Console]::OutputEncoding
    try {
        [Console]::OutputEncoding = [System.Text.Encoding]::UTF8
        $FirstLine = (& $DestExe --help | Select-Object -First 1)
        if ($FirstLine) {
            Write-Host ($FirstLine -replace [char]0x2014, '-')
        }
    } finally {
        [Console]::OutputEncoding = $OrigOutEnc
    }
} finally {
    Remove-Item -Path $TmpDir -Recurse -Force -ErrorAction SilentlyContinue
}
