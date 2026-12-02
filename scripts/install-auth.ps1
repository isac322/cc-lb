[CmdletBinding()]
param(
    [string]$Version = $env:CC_LB_AUTH_VERSION,
    [string]$InstallDir = $env:CC_LB_AUTH_INSTALL_DIR,
    [string]$Repo = $(if ($env:CC_LB_AUTH_REPO) { $env:CC_LB_AUTH_REPO } else { "isac322/cc-lb" }),
    [string]$BaseUrl = $env:CC_LB_AUTH_BASE_URL
)

$ErrorActionPreference = "Stop"

if ($Repo -notmatch "^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+$") {
    throw "Invalid repo '$Repo' (expected OWNER/REPO)"
}

if ([string]::IsNullOrWhiteSpace($InstallDir)) {
    if ([string]::IsNullOrWhiteSpace($env:LOCALAPPDATA)) {
        throw "LOCALAPPDATA is unset; pass -InstallDir explicitly"
    }
    $InstallDir = Join-Path $env:LOCALAPPDATA "cc-lb-auth\bin"
}

if ([string]::IsNullOrWhiteSpace($Version)) {
    $releasesUrl = "https://api.github.com/repos/$Repo/releases?per_page=30"
    $releases = Invoke-RestMethod -Uri $releasesUrl -Headers @{ "User-Agent" = "cc-lb-auth-installer" }
    $match = $releases | Where-Object {
        (-not $_.draft) -and (-not $_.prerelease) -and ($_.tag_name -like "cc-lb-v*")
    } | Select-Object -First 1
    if (-not $match) {
        throw "Could not find a published cc-lb-v* release in $Repo"
    }
    $Version = $match.tag_name.Substring("cc-lb-v".Length)
}
else {
    if ($Version.StartsWith("cc-lb-v")) {
        $Version = $Version.Substring("cc-lb-v".Length)
    }
    elseif ($Version.StartsWith("v")) {
        $Version = $Version.Substring(1)
    }
}

if ($Version -notmatch "^[0-9][0-9A-Za-z.+-]*$") {
    throw "Invalid version '$Version'"
}

$arch = [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture
if ($arch -ne [System.Runtime.InteropServices.Architecture]::X64) {
    throw "Unsupported Windows architecture '$arch' (only x86_64/X64 prebuilt archive is published)"
}
$target = "x86_64-pc-windows-msvc"

if ([string]::IsNullOrWhiteSpace($BaseUrl)) {
    $BaseUrl = "https://github.com/$Repo/releases/download"
}
$BaseUrl = $BaseUrl.TrimEnd("/")

$tag = "cc-lb-v$Version"
$archive = "cc-lb-auth-v$Version-$target.zip"
$sumsFile = "cc-lb-auth-v$Version-SHA256SUMS.txt"

$tmpDir = Join-Path ([System.IO.Path]::GetTempPath()) ("cc-lb-auth-install-" + [System.Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $tmpDir | Out-Null

try {
    $archivePath = Join-Path $tmpDir $archive
    $sumsPath = Join-Path $tmpDir $sumsFile

    Write-Host "Installing cc-lb-auth v$Version ($target)..."
    Invoke-WebRequest -Uri "$BaseUrl/$tag/$archive" -OutFile $archivePath
    Invoke-WebRequest -Uri "$BaseUrl/$tag/$sumsFile" -OutFile $sumsPath

    $expectedLine = Get-Content -Path $sumsPath | Where-Object {
        $parts = ($_ -split "\s+", 2)
        $parts.Count -eq 2 -and ($parts[1].TrimStart("*") -eq $archive)
    } | Select-Object -First 1

    if (-not $expectedLine) {
        throw "Checksum entry for $archive not found in $sumsFile"
    }

    $expectedSha = (($expectedLine -split "\s+", 2)[0]).ToLowerInvariant()
    if ($expectedSha -notmatch "^[0-9a-f]{64}$") {
        throw "Malformed SHA-256 digest in ${sumsFile}: $expectedSha"
    }

    $actualSha = (Get-FileHash -Path $archivePath -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actualSha -ne $expectedSha) {
        throw "SHA-256 mismatch for ${archive}: expected $expectedSha, got $actualSha"
    }

    $extractDir = Join-Path $tmpDir "extract"
    Expand-Archive -Path $archivePath -DestinationPath $extractDir -Force
    $extractedBin = Join-Path $extractDir "cc-lb-auth.exe"
    if (-not (Test-Path $extractedBin)) {
        throw "Extracted archive did not contain cc-lb-auth.exe"
    }

    New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
    $destBin = Join-Path $InstallDir "cc-lb-auth.exe"
    Copy-Item -Path $extractedBin -Destination $destBin -Force

    $verOut = & $destBin --version
    if ($LASTEXITCODE -ne 0) {
        throw "Installed binary failed --version check"
    }
    Write-Host "Installed $verOut -> $destBin"

    $userPath = [Environment]::GetEnvironmentVariable("Path", "User")
    $normalizedTarget = $InstallDir.TrimEnd("\")
    $hasPath = ($env:PATH -split ";") + ($userPath -split ";") | Where-Object {
        $_.TrimEnd("\") -ieq $normalizedTarget
    }
    if (-not $hasPath) {
        Write-Host "Note: add $InstallDir to your PATH, e.g.:"
        Write-Host "  `$env:PATH = `"$InstallDir;`$env:PATH`""
    }
}
finally {
    if (Test-Path $tmpDir) {
        Remove-Item -Recurse -Force $tmpDir
    }
}
