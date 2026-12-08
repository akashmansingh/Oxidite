<#
.SYNOPSIS
    Installs Oxidite on Windows x64 from GitHub Releases with SHA-256 verification.

.DESCRIPTION
    By default, downloads the self-contained oxidited.exe, oxidite-console.exe, and
    WebView2Loader.dll into %LOCALAPPDATA%\Oxidite\bin and adds that directory to the
    current user's PATH (no administrator elevation required).

    Pass -Msi to download and launch the per-user Windows MSI installer instead.

.EXAMPLE
    irm https://raw.githubusercontent.com/akashmansingh/Oxidite/main/scripts/install.ps1 | iex

.EXAMPLE
    & ([scriptblock]::Create((irm https://raw.githubusercontent.com/akashmansingh/Oxidite/main/scripts/install.ps1))) -Version v0.2.0 -Msi
#>
[CmdletBinding()]
param(
    [string]$Version = "latest",
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA "Oxidite\bin"),
    [switch]$Msi,
    [switch]$SkipConsole,
    [switch]$Uninstall
)

$ErrorActionPreference = "Stop"
$Repo = "akashmansingh/Oxidite"

function Write-Step([string]$Message) {
    Write-Host "[oxidite-install] $Message" -ForegroundColor Cyan
}

function Write-Ok([string]$Message) {
    Write-Host "[oxidite-install] $Message" -ForegroundColor Green
}

if ($Uninstall) {
    foreach ($proc in @("oxidite-console", "oxidited")) {
        Get-Process -Name $proc -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    }
    if (Test-Path $InstallDir) {
        Remove-Item -Path $InstallDir -Recurse -Force
        Write-Ok "Removed $InstallDir"
    } else {
        Write-Step "Nothing installed at $InstallDir"
    }
    $userPath = [Environment]::GetEnvironmentVariable("Path", "User")
    if ($userPath) {
        $filtered = ($userPath -split ';' | Where-Object { $_ -and ($_.TrimEnd('\') -ine $InstallDir.TrimEnd('\')) }) -join ';'
        [Environment]::SetEnvironmentVariable("Path", $filtered, "User")
        Write-Ok "Cleaned user PATH entry."
    }
    return
}

if (-not [Environment]::Is64BitOperatingSystem) {
    throw "Prebuilt Oxidite Windows binaries require 64-bit Windows (x64)."
}

# Resolve release metadata from GitHub Releases API
if ($Version -eq "latest") {
    $apiUrl = "https://api.github.com/repos/$Repo/releases/latest"
} else {
    $tag = if ($Version.StartsWith("v")) { $Version } else { "v$Version" }
    $apiUrl = "https://api.github.com/repos/$Repo/releases/tags/$tag"
}

Write-Step "Fetching release metadata from $apiUrl..."
$headers = @{
    "Accept"     = "application/vnd.github+json"
    "User-Agent" = "oxidite-installer"
}
$release = Invoke-RestMethod -Uri $apiUrl -Headers $headers
$releaseTag = $release.tag_name
if (-not $releaseTag) {
    throw "Could not determine release tag from GitHub API response."
}

$assetsByName = @{}
foreach ($a in $release.assets) {
    $assetsByName[$a.name] = $a.browser_download_url
}

# Download SHA256SUMS.txt if published in the release
$expectedHashes = @{}
$tmpDir = Join-Path ([System.IO.Path]::GetTempPath()) ("oxidite-install-" + [Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $tmpDir -Force | Out-Null

try {
    if ($assetsByName.ContainsKey("SHA256SUMS.txt")) {
        $sumsPath = Join-Path $tmpDir "SHA256SUMS.txt"
        Invoke-WebRequest -Uri $assetsByName["SHA256SUMS.txt"] -OutFile $sumsPath -UseBasicParsing
        foreach ($line in Get-Content -Path $sumsPath) {
            if ($line -match '^\s*([A-Fa-f0-9]{64})\s+\*?(.+?)\s*$') {
                $expectedHashes[$Matches[2].Trim()] = $Matches[1].ToUpperInvariant()
            }
        }
    }

    function Download-VerifiedAsset([string]$AssetName, [string]$DestPath) {
        if (-not $assetsByName.ContainsKey($AssetName)) {
            throw "Release $releaseTag does not contain expected asset '$AssetName'."
        }
        Write-Step "Downloading $AssetName ($releaseTag)..."
        Invoke-WebRequest -Uri $assetsByName[$AssetName] -OutFile $DestPath -UseBasicParsing

        if ($expectedHashes.ContainsKey($AssetName)) {
            $actual = (Get-FileHash -Path $DestPath -Algorithm SHA256).Hash.ToUpperInvariant()
            $expected = $expectedHashes[$AssetName]
            if ($actual -ne $expected) {
                throw "SHA-256 mismatch for $AssetName (expected $expected, got $actual)."
            }
            Write-Step "Verified SHA-256 for $AssetName."
        }
    }

    if ($Msi) {
        $msiAsset = $assetsByName.Keys | Where-Object { $_ -like "oxidite-*-x64.msi" } | Select-Object -First 1
        if (-not $msiAsset) {
            throw "No x64 MSI asset found in release $releaseTag."
        }
        $msiPath = Join-Path $tmpDir $msiAsset
        Download-VerifiedAsset -AssetName $msiAsset -DestPath $msiPath
        Write-Step "Launching per-user MSI installer ($msiAsset)..."
        $proc = Start-Process -FilePath "msiexec.exe" -ArgumentList @("/i", "`"$msiPath`"") -Wait -PassThru
        if ($proc.ExitCode -ne 0) {
            throw "MSI installer exited with code $($proc.ExitCode)."
        }
        Write-Ok "Oxidite $releaseTag installed via MSI."
        return
    }

    # Stop running Oxidite binaries if upgrading in place
    foreach ($proc in @("oxidite-console", "oxidited")) {
        Get-Process -Name $proc -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    }

    New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null

    $gwTmp = Join-Path $tmpDir "oxidited.exe"
    Download-VerifiedAsset -AssetName "oxidited-windows-x64.exe" -DestPath $gwTmp
    Copy-Item -Path $gwTmp -Destination (Join-Path $InstallDir "oxidited.exe") -Force

    if (-not $SkipConsole -and $assetsByName.ContainsKey("oxidite-console-windows-x64.exe")) {
        $conTmp = Join-Path $tmpDir "oxidite-console.exe"
        Download-VerifiedAsset -AssetName "oxidite-console-windows-x64.exe" -DestPath $conTmp
        Copy-Item -Path $conTmp -Destination (Join-Path $InstallDir "oxidite-console.exe") -Force

        if ($assetsByName.ContainsKey("WebView2Loader.dll")) {
            $wvTmp = Join-Path $tmpDir "WebView2Loader.dll"
            Download-VerifiedAsset -AssetName "WebView2Loader.dll" -DestPath $wvTmp
            Copy-Item -Path $wvTmp -Destination (Join-Path $InstallDir "WebView2Loader.dll") -Force
        }
    }

    # Add InstallDir to user PATH idempotently
    $currentUserPath = [Environment]::GetEnvironmentVariable("Path", "User")
    $segments = @()
    if ($currentUserPath) {
        $segments = $currentUserPath -split ';' | Where-Object { $_ -and $_.Trim() -ne "" }
    }
    $alreadyInPath = $segments | Where-Object { $_.TrimEnd('\') -ieq $InstallDir.TrimEnd('\') }
    if (-not $alreadyInPath) {
        $newPath = (@($segments) + $InstallDir) -join ';'
        [Environment]::SetEnvironmentVariable("Path", $newPath, "User")
        $env:Path = "$env:Path;$InstallDir"
        Write-Step "Added $InstallDir to user PATH."
    }

    Write-Ok "Installed Oxidite $releaseTag to $InstallDir"
    Write-Host "  Run 'oxidite-console' to open the desktop control panel, or 'oxidited' to start the gateway on http://127.0.0.1:3030" -ForegroundColor White
} finally {
    if (Test-Path $tmpDir) {
        Remove-Item -Path $tmpDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}
