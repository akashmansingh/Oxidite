<#
.SYNOPSIS
    Guided one-line installer for Oxidite on Windows x64 (for both technical and non-technical users).

.DESCRIPTION
    1. Checks recommended prerequisites (Tailscale for private remote access) and optionally installs
       via winget (the app is pure Rust with no WebView2 dependency).
    2. Downloads SHA-256-verified release binaries (oxidite.exe, oxidited.exe)
       into %LOCALAPPDATA%\Oxidite\bin and adds them to your user PATH (no Administrator prompt needed),
       OR downloads and runs the per-user Windows MSI installer when -Msi is specified.
    3. Creates Start Menu and Desktop shortcuts for Oxidite and can launch the app immediately.

.EXAMPLE
    irm https://raw.githubusercontent.com/akashmansingh/Oxidite/main/scripts/install.ps1 | iex

.EXAMPLE
    & ([scriptblock]::Create((irm https://raw.githubusercontent.com/akashmansingh/Oxidite/main/scripts/install.ps1))) -Msi -InstallPrereqs -Launch
#>
[CmdletBinding()]
param(
    [string]$Version = "latest",
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA "Oxidite\bin"),
    [switch]$Msi,
    [switch]$PreRelease,
    [switch]$Beta,
    [switch]$SkipConsole, # ignored: kept so existing commands keep working
    [switch]$InstallPrereqs,
    [switch]$SkipPrereqs,
    [switch]$NoShortcuts,
    [switch]$Launch,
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

function Write-Warn([string]$Message) {
    Write-Host "[oxidite-install] $Message" -ForegroundColor Yellow
}

function Test-TailscaleInstalled {
    if (Get-Command tailscale -ErrorAction SilentlyContinue) { return $true }
    return (Test-Path "C:\Program Files\Tailscale\tailscale.exe")
}

function Ensure-Prerequisites {
    if ($SkipPrereqs) { return }
    $missing = @()
    if (-not (Test-TailscaleInstalled)) {
        $missing += [PSCustomObject]@{ Name = "Tailscale (for secure remote access)"; Id = "Tailscale.Tailscale"; Required = $false }
    }
    if ($missing.Count -eq 0) {
        Write-Ok "All recommended prerequisites (Tailscale) are installed."
        return
    }

    Write-Step "Missing prerequisites detected:"
    foreach ($m in $missing) {
        $tag = if ($m.Required) { "required" } else { "recommended" }
        Write-Host "  - $($m.Name) [$tag] ($($m.Id))" -ForegroundColor White
    }

    if (-not (Get-Command winget -ErrorAction SilentlyContinue)) {
        Write-Warn "winget is not available. You can install missing prerequisites from Oxidite -> Settings later."
        return
    }

    $shouldInstall = $InstallPrereqs.IsPresent
    if (-not $shouldInstall -and [Environment]::UserInteractive) {
        try {
            $ans = Read-Host "Install missing prerequisites via winget now? [Y/n]"
            if ([string]::IsNullOrWhiteSpace($ans) -or $ans.Trim().ToLowerInvariant().StartsWith("y")) {
                $shouldInstall = $true
            }
        } catch {
            $shouldInstall = $false
        }
    }

    if (-not $shouldInstall) {
        Write-Step "Skipping prerequisite installation (re-run with -InstallPrereqs or use Settings inside Oxidite)."
        return
    }

    foreach ($m in $missing) {
        Write-Step "Installing $($m.Name) via winget..."
        & winget install --id $m.Id -e --accept-package-agreements --accept-source-agreements
        if ($LASTEXITCODE -ne 0) {
            Write-Warn "winget returned exit code $LASTEXITCODE for $($m.Name). Continuing Oxidite installation."
        }
    }
}

function New-AppShortcut([string]$ShortcutPath, [string]$TargetPath, [string]$WorkingDir, [string]$Description) {
    $shell = New-Object -ComObject WScript.Shell
    $sc = $shell.CreateShortcut($ShortcutPath)
    $sc.TargetPath = $TargetPath
    $sc.WorkingDirectory = $WorkingDir
    $sc.Description = $Description
    $sc.Save()
}

$ExplorerMenuKeys = @(
    "HKCU:\Software\Classes\Directory\shell\Oxidite",
    "HKCU:\Software\Classes\Directory\Background\shell\Oxidite"
)

if ($Uninstall) {
    foreach ($key in $ExplorerMenuKeys) {
        if (Test-Path $key) { Remove-Item -Path $key -Recurse -Force -ErrorAction SilentlyContinue }
    }
    schtasks.exe /Delete /TN "OxiditeGateway" /F 2>$null | Out-Null
    Remove-ItemProperty -Path "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run" -Name "Oxidite" -ErrorAction SilentlyContinue
    foreach ($proc in @("oxidite", "oxidite-console", "oxidited")) {
        Get-Process -Name $proc -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    }
    foreach ($scPath in @(
        (Join-Path ([Environment]::GetFolderPath("Desktop")) "Oxidite.lnk"),
        (Join-Path ([Environment]::GetFolderPath("Desktop")) "Oxidite Console.lnk"),
        (Join-Path ([Environment]::GetFolderPath("Programs")) "Oxidite\Oxidite.lnk"),
        (Join-Path ([Environment]::GetFolderPath("Programs")) "Oxidite\Oxidite Console.lnk")
    )) {
        if (Test-Path $scPath) { Remove-Item -Path $scPath -Force -ErrorAction SilentlyContinue }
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

Ensure-Prerequisites

# Resolve release metadata from GitHub Releases API (supports stable & beta pre-releases)
$headers = @{
    "Accept"     = "application/vnd.github+json"
    "User-Agent" = "oxidite-installer"
}
$wantPre = $PreRelease.IsPresent -or $Beta.IsPresent
if ($Version -eq "latest" -and -not $wantPre) {
    $apiUrl = "https://api.github.com/repos/$Repo/releases/latest"
    Write-Step "Fetching latest stable release from $apiUrl..."
    try {
        $release = Invoke-RestMethod -Uri $apiUrl -Headers $headers
    } catch {
        Write-Warn "No stable release found yet; falling back to latest pre-release beta..."
        $all = Invoke-RestMethod -Uri "https://api.github.com/repos/$Repo/releases?per_page=10" -Headers $headers
        $release = $all | Where-Object { -not $_.draft } | Select-Object -First 1
        if (-not $release) { throw "No published releases found at https://github.com/$Repo/releases." }
    }
} elseif ($Version -eq "latest" -and $wantPre) {
    $apiUrl = "https://api.github.com/repos/$Repo/releases?per_page=10"
    Write-Step "Fetching latest pre-release beta from $apiUrl..."
    $all = Invoke-RestMethod -Uri $apiUrl -Headers $headers
    $release = $all | Where-Object { -not $_.draft } | Select-Object -First 1
    if (-not $release) { throw "No published releases found at https://github.com/$Repo/releases." }
} else {
    $tag = if ($Version.StartsWith("v")) { $Version } else { "v$Version" }
    $apiUrl = "https://api.github.com/repos/$Repo/releases/tags/$tag"
    Write-Step "Fetching release metadata from $apiUrl..."
    $release = Invoke-RestMethod -Uri $apiUrl -Headers $headers
}
$releaseTag = $release.tag_name
if (-not $releaseTag) {
    throw "Could not determine release tag from GitHub API response."
}

$assetsByName = @{}
foreach ($a in $release.assets) {
    $assetsByName[$a.name] = $a.browser_download_url
}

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

        if (-not $expectedHashes.ContainsKey($AssetName)) {
            throw "No SHA-256 checksum entry found for $AssetName in SHA256SUMS.txt."
        }
        $actual = (Get-FileHash -Path $DestPath -Algorithm SHA256).Hash.ToUpperInvariant()
        $expected = $expectedHashes[$AssetName]
        if ($actual -ne $expected) {
            throw "SHA-256 mismatch for $AssetName (expected $expected, got $actual)."
        }
        Write-Step "Verified SHA-256 for $AssetName."
    }

    # Stop running Oxidite binaries cleanly before MSI or portable binary upgrade
    foreach ($proc in @("oxidite", "oxidite-console", "oxidited")) {
        Get-Process -Name $proc -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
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
        $installedApp = Join-Path $env:LOCALAPPDATA "Oxidite\bin\oxidite.exe"
        if ($Launch -and (Test-Path $installedApp)) {
            Start-Process -FilePath $installedApp
        }
        return
    }

    New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null

    $gwTmp = Join-Path $tmpDir "oxidited.exe"
    Download-VerifiedAsset -AssetName "oxidited-windows-x64.exe" -DestPath $gwTmp
    Copy-Item -Path $gwTmp -Destination (Join-Path $InstallDir "oxidited.exe") -Force

    # The native desktop app. Releases built before it existed only publish oxidited and the console.
    $appDest = Join-Path $InstallDir "oxidite.exe"
    $installedApp = $false
    if ($assetsByName.ContainsKey("oxidite-windows-x64.exe")) {
        $appTmp = Join-Path $tmpDir "oxidite.exe"
        Download-VerifiedAsset -AssetName "oxidite-windows-x64.exe" -DestPath $appTmp
        Copy-Item -Path $appTmp -Destination $appDest -Force
        $installedApp = $true
    } else {
        Write-Warn "Release $releaseTag does not include the Oxidite desktop app (oxidite-windows-x64.exe); installing the gateway only."
    }

    # The control panel was folded into the app; drop what an older install left behind.
    if ($installedApp) {
        foreach ($stale in @(
            (Join-Path $InstallDir "oxidite-console.exe"),
            (Join-Path $InstallDir "WebView2Loader.dll"),
            (Join-Path ([Environment]::GetFolderPath("Desktop")) "Oxidite Console.lnk"),
            (Join-Path ([Environment]::GetFolderPath("Programs")) "Oxidite\Oxidite Console.lnk")
        )) {
            if (Test-Path $stale) { Remove-Item -Path $stale -Force -ErrorAction SilentlyContinue }
        }
    }

    # Create Start Menu & Desktop shortcuts for effortless 1-click launch
    if ($installedApp -and -not $NoShortcuts) {
        try {
            $startDir = Join-Path ([Environment]::GetFolderPath("Programs")) "Oxidite"
            New-Item -ItemType Directory -Path $startDir -Force | Out-Null
            New-AppShortcut `
                -ShortcutPath (Join-Path $startDir "Oxidite.lnk") `
                -TargetPath $appDest `
                -WorkingDir $InstallDir `
                -Description "Oxidite native terminal"
            New-AppShortcut `
                -ShortcutPath (Join-Path ([Environment]::GetFolderPath("Desktop")) "Oxidite.lnk") `
                -TargetPath $appDest `
                -WorkingDir $InstallDir `
                -Description "Oxidite native terminal"
            Write-Step "Created Start Menu and Desktop shortcuts."
            foreach ($key in $ExplorerMenuKeys) {
                New-Item -Path "$key\command" -Force | Out-Null
                Set-ItemProperty -Path $key -Name "(default)" -Value "Open in Oxidite"
                Set-ItemProperty -Path $key -Name "Icon" -Value $appDest
                Set-ItemProperty -Path "$key\command" -Name "(default)" -Value "`"$appDest`" --cwd `"%V`""
            }
            Write-Step "Added 'Open in Oxidite' to the Explorer folder menu."
        } catch {
            Write-Warn "Could not create shortcuts: $_"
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
    Write-Host "  Open 'Oxidite' from your Desktop/Start Menu, or run 'oxidite' in a terminal (it starts the gateway for you)." -ForegroundColor White

    if ($installedApp -and $Launch) {
        Write-Step "Launching Oxidite..."
        Start-Process -FilePath $appDest -WorkingDirectory $InstallDir
    }
} finally {
    if (Test-Path $tmpDir) {
        Remove-Item -Path $tmpDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}
