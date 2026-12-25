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
    Copy-Item -Path $SrcExe -Destination $DestExe -Force

    Write-Host "Installed $DestExe"
    & $DestExe --help | Select-Object -First 1
} finally {
    Remove-Item -Path $TmpDir -Recurse -Force -ErrorAction SilentlyContinue
}
