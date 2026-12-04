[CmdletBinding()]
param(
    [string]$Version = $env:CC_LB_AUTH_VERSION,
    [string]$InstallDir = $env:CC_LB_AUTH_INSTALL_DIR,
    [string]$Repo = $(if ($env:CC_LB_AUTH_REPO) { $env:CC_LB_AUTH_REPO } else { "isac322/cc-lb" }),
    [string]$BaseUrl = $env:CC_LB_AUTH_BASE_URL
)

$ErrorActionPreference = "Stop"

try {
    [System.Net.ServicePointManager]::SecurityProtocol = [System.Net.ServicePointManager]::SecurityProtocol -bor [System.Net.SecurityProtocolType]::Tls12
}
catch {
    # Ignore on platforms where ServicePointManager security protocol flags are unavailable.
}

function Invoke-SafeDownload {
    param(
        [Parameter(Mandatory = $true)][string]$Uri,
        [Parameter(Mandatory = $true)][string]$OutFile
    )

    $current = [Uri]$Uri
    for ($hop = 0; $hop -lt 8; $hop++) {
        if ($current.IsUnc) {
            throw "Refusing UNC network share URL: $current"
        }
        if ($current.IsFile) {
            if (-not (Test-Path -LiteralPath $current.LocalPath -PathType Leaf)) {
                throw "Local artifact not found: $($current.LocalPath)"
            }
            Copy-Item -LiteralPath $current.LocalPath -Destination $OutFile -Force
            return
        }
        if ($current.Scheme -ne "https") {
            throw "Refusing non-HTTPS URL: $current"
        }

        $req = [System.Net.HttpWebRequest]::Create($current)
        $req.AllowAutoRedirect = $false
        $req.Method = "GET"
        $req.UserAgent = "cc-lb-auth-installer"

        $resp = $null
        try {
            $resp = [System.Net.HttpWebResponse]$req.GetResponse()
        }
        catch [System.Net.WebException] {
            if ($null -eq $_.Exception.Response) {
                throw
            }
            $resp = [System.Net.HttpWebResponse]$_.Exception.Response
        }

        try {
            $code = [int]$resp.StatusCode
            if ($code -in @(301, 302, 303, 307, 308)) {
                $loc = $resp.Headers["Location"]
                if (-not $loc) {
                    throw "Redirect ($code) missing Location header from $current"
                }
                $nextUri = [Uri]::new($current, [string]$loc)
                if ($nextUri.IsUnc -or $nextUri.Scheme -ne "https") {
                    throw "Refusing redirect downgrade from HTTPS to '$($nextUri.Scheme)': $nextUri"
                }
                $current = $nextUri
                continue
            }
            if ($code -lt 200 -or $code -ge 300) {
                throw "HTTP $code downloading $current"
            }

            $inStream = $resp.GetResponseStream()
            $outStream = [System.IO.File]::Create($OutFile)
            try {
                $inStream.CopyTo($outStream)
            }
            finally {
                $outStream.Dispose()
                $inStream.Dispose()
            }
            return
        }
        finally {
            if ($null -ne $resp) {
                $resp.Dispose()
            }
        }
    }

    throw "Exceeded maximum HTTPS redirects downloading $Uri"
}

if ($Repo -notmatch "^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+$") {
    throw "Invalid repo '$Repo' (expected OWNER/REPO)"
}

if ([string]::IsNullOrWhiteSpace($InstallDir)) {
    if ([string]::IsNullOrWhiteSpace($env:LOCALAPPDATA)) {
        throw "LOCALAPPDATA is unset; pass -InstallDir explicitly"
    }
    $InstallDir = Join-Path $env:LOCALAPPDATA "cc-lb-auth\bin"
}

$tmpDir = Join-Path ([System.IO.Path]::GetTempPath()) ("cc-lb-auth-install-" + [System.Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $tmpDir | Out-Null
$tmpDest = $null

try {
    if ([string]::IsNullOrWhiteSpace($Version)) {
        $releasesJsonPath = Join-Path $tmpDir "releases.json"
        $releasesUrl = "https://api.github.com/repos/$Repo/releases?per_page=30"
        Invoke-SafeDownload -Uri $releasesUrl -OutFile $releasesJsonPath
        $releases = Get-Content -LiteralPath $releasesJsonPath -Raw -Encoding UTF8 | ConvertFrom-Json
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
    else {
        $parsedBase = [Uri]$BaseUrl
        if ($parsedBase.IsUnc) {
            throw "BaseUrl must not point to a UNC network share: $BaseUrl"
        }
        if (-not $parsedBase.IsFile -and $parsedBase.Scheme -ne "https") {
            throw "BaseUrl must use https:// (or local file:// for testing): $BaseUrl"
        }
    }
    $BaseUrl = $BaseUrl.TrimEnd("/")

    $tag = "cc-lb-v$Version"
    $archive = "cc-lb-auth-v$Version-$target.zip"
    $sumsFile = "cc-lb-auth-v$Version-SHA256SUMS.txt"

    $archivePath = Join-Path $tmpDir $archive
    $sumsPath = Join-Path $tmpDir $sumsFile

    Write-Host "Installing cc-lb-auth v$Version ($target)..."
    Invoke-SafeDownload -Uri "$BaseUrl/$tag/$archive" -OutFile $archivePath
    Invoke-SafeDownload -Uri "$BaseUrl/$tag/$sumsFile" -OutFile $sumsPath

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
    if (-not (Test-Path -LiteralPath $extractedBin -PathType Leaf)) {
        throw "Extracted archive did not contain cc-lb-auth.exe"
    }

    New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
    $resolvedInstallDir = (Resolve-Path -LiteralPath $InstallDir).ProviderPath
    $destBin = Join-Path $resolvedInstallDir "cc-lb-auth.exe"
    if (Test-Path -LiteralPath $destBin -PathType Container) {
        throw "Destination path is a directory, not a file: $destBin"
    }

    $tmpDest = Join-Path $resolvedInstallDir (".cc-lb-auth.tmp." + [System.Guid]::NewGuid().ToString("N") + ".exe")
    Copy-Item -LiteralPath $extractedBin -Destination $tmpDest -Force

    # Verify staged executable on destination filesystem before replacing any existing binary.
    $verOut = & $tmpDest --version
    if ($LASTEXITCODE -ne 0) {
        throw "Staged binary failed --version check"
    }

    if (Test-Path -LiteralPath $destBin -PathType Leaf) {
        [System.IO.File]::Replace($tmpDest, $destBin, [NullString]::Value)
    }
    else {
        [System.IO.File]::Move($tmpDest, $destBin)
    }
    $tmpDest = $null
    Write-Host "Installed $verOut -> $destBin"

    $userPath = [Environment]::GetEnvironmentVariable("Path", "User")
    $normalizedTarget = $resolvedInstallDir.TrimEnd("\")
    $hasPath = ($env:PATH -split ";") + ($userPath -split ";") | Where-Object {
        $_.TrimEnd("\") -ieq $normalizedTarget
    }
    if (-not $hasPath) {
        Write-Host "Note: add $resolvedInstallDir to your PATH, e.g.:"
        Write-Host "  `$env:PATH = `"$resolvedInstallDir;`$env:PATH`""
    }
}
finally {
    if ($tmpDest -and (Test-Path -LiteralPath $tmpDest)) {
        Remove-Item -LiteralPath $tmpDest -Force -ErrorAction SilentlyContinue
    }
    if (Test-Path -LiteralPath $tmpDir) {
        Remove-Item -LiteralPath $tmpDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}
