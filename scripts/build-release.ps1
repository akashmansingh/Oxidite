<#
.SYNOPSIS
    Builds release artifacts for Oxidite:
      1. web/dist (including console.html + index.html)
      2. oxidited.exe (single-file gateway with embedded web/dist)
      3. oxidite-console.exe (ultra-low-RAM Tauri v2 wry control panel)
      4. SHA256SUMS.txt, WinGet 1.10.0 manifests, and per-user WiX .msi bundling both executables
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [ValidatePattern('^\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$')]
    [string]$Version,
    [switch]$BuildMsi,
    [string]$CertThumbprint = $env:OXIDITE_SIGN_THUMBPRINT,
    [string]$PfxPath = $env:OXIDITE_SIGN_PFX_PATH,
    [string]$PfxPassword = $env:OXIDITE_SIGN_PFX_PASSWORD,
    [string]$TimestampUrl = "http://timestamp.digicert.com"
)

$ErrorActionPreference = "Stop"
$RepoRoot = Resolve-Path (Join-Path $PSScriptRoot "..")
$DistDir = Join-Path $RepoRoot "dist\v$Version"
$WingetOut = Join-Path $DistDir "winget"
$ChecksumFile = Join-Path $DistDir "SHA256SUMS.txt"

New-Item -ItemType Directory -Path $DistDir, $WingetOut -Force | Out-Null
if (Test-Path $ChecksumFile) { Remove-Item $ChecksumFile -Force }

# 1. Build frontend bundle (web/dist with index.html & console.html)
Write-Host "[1/4] Building web/dist..." -ForegroundColor Cyan
Push-Location (Join-Path $RepoRoot "web")
try {
    if (Get-Command bun -ErrorAction SilentlyContinue) {
        & bun install --frozen-lockfile
        & bun test
        & bun run build
    } else {
        & npm ci
        & npm run build
    }
    if ($LASTEXITCODE -ne 0) { throw "Frontend build failed (exit $LASTEXITCODE)" }
} finally {
    Pop-Location
}

$ConsoleHtmlDist = Join-Path $RepoRoot "web\dist\console.html"
if (-not (Test-Path $ConsoleHtmlDist)) {
    throw "web/dist/console.html was not emitted by Vite. Ensure vite.config.ts rollupOptions.input includes console.html."
}

# 2. Build release oxidited.exe and oxidite-console.exe
Write-Host "[2/4] Building release oxidited.exe and oxidite-console.exe..." -ForegroundColor Cyan
Push-Location $RepoRoot
try {
    & cargo build --release -p oxidite-server --bin oxidited
    if ($LASTEXITCODE -ne 0) { throw "oxidited build failed (exit $LASTEXITCODE)" }

    & cargo build --release -p oxidite-console --bin oxidite-console
    if ($LASTEXITCODE -ne 0) { throw "oxidite-console build failed (exit $LASTEXITCODE)" }
} finally {
    Pop-Location
}

$GatewayBuilt = Join-Path $RepoRoot "target\release\oxidited.exe"
$ConsoleBuilt = Join-Path $RepoRoot "target\release\oxidite-console.exe"
if (-not (Test-Path $GatewayBuilt)) { throw "Missing built binary: $GatewayBuilt" }
if (-not (Test-Path $ConsoleBuilt)) { throw "Missing built binary: $ConsoleBuilt" }

# `webview2-com-sys` copies the loader DLL into target\release on a clean build, but a restored
# CI build cache can skip that copy and leave only the per-architecture build output. Fall back to
# the cached x64 loader so the portable launcher and the MSI still ship it.
$WebView2LoaderBuilt = Join-Path $RepoRoot "target\release\WebView2Loader.dll"
if (-not (Test-Path $WebView2LoaderBuilt)) {
    $cachedLoader = Get-ChildItem -Path (Join-Path $RepoRoot "target\release\build") `
        -Filter "WebView2Loader.dll" -Recurse -ErrorAction SilentlyContinue |
        Where-Object { $_.FullName -match '\\out\\x64\\' } |
        Sort-Object LastWriteTime -Descending |
        Select-Object -First 1
    if ($cachedLoader) {
        $WebView2LoaderBuilt = $cachedLoader.FullName
        Write-Host "    Using cached x64 loader: $WebView2LoaderBuilt" -ForegroundColor DarkGray
    } else {
        Write-Warning "WebView2Loader.dll not found. The portable console launcher will need the WebView2 Runtime installed; the MSI will omit the loader."
    }
}

function Invoke-AuthenticodeSign {
    param([string]$FilePath)
    if ([string]::IsNullOrWhiteSpace($CertThumbprint) -and [string]::IsNullOrWhiteSpace($PfxPath)) {
        return
    }
    $signTool = (Get-Command signtool.exe -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty Source)
    if (-not $signTool) {
        $sdkTool = Get-ChildItem "C:\Program Files (x86)\Windows Kits\10\bin\*\x64\signtool.exe" -ErrorAction SilentlyContinue |
            Sort-Object FullName -Descending | Select-Object -First 1 -ExpandProperty FullName
        $signTool = $sdkTool
    }
    if (-not $signTool) {
        throw "Code signing requested but signtool.exe was not found. Install the Windows 10/11 SDK."
    }
    $argsList = @("sign", "/fd", "SHA256", "/tr", $TimestampUrl, "/td", "SHA256")
    if (-not [string]::IsNullOrWhiteSpace($PfxPath)) {
        $argsList += @("/f", $PfxPath)
        if (-not [string]::IsNullOrWhiteSpace($PfxPassword)) {
            $argsList += @("/p", $PfxPassword)
        }
    } else {
        $argsList += @("/sha1", $CertThumbprint.Trim())
    }
    $argsList += $FilePath
    & $signTool @argsList
    if ($LASTEXITCODE -ne 0) { throw "signtool failed for $FilePath (exit $LASTEXITCODE)" }
    $sig = Get-AuthenticodeSignature -FilePath $FilePath
    Write-Host "    Signed $(Split-Path -Leaf $FilePath): $($sig.Status)" -ForegroundColor Cyan
}

if (Test-Path $WebView2LoaderBuilt) { Invoke-AuthenticodeSign -FilePath $WebView2LoaderBuilt }
Invoke-AuthenticodeSign -FilePath $GatewayBuilt
Invoke-AuthenticodeSign -FilePath $ConsoleBuilt

# 3. Copy standalone .exe release artifacts, compute SHA-256, and stamp WinGet 1.10.0 manifests
Write-Host "[3/4] Packaging standalone executables, checksums, and WinGet manifests..." -ForegroundColor Cyan
$OutGateway = Join-Path $DistDir "oxidited-windows-x64.exe"
$OutConsole = Join-Path $DistDir "oxidite-console-windows-x64.exe"
Copy-Item -Path $GatewayBuilt -Destination $OutGateway -Force
Copy-Item -Path $ConsoleBuilt -Destination $OutConsole -Force

$DistArtifacts = @($OutGateway, $OutConsole)
if (Test-Path $WebView2LoaderBuilt) {
    $OutLoader = Join-Path $DistDir "WebView2Loader.dll"
    Copy-Item -Path $WebView2LoaderBuilt -Destination $OutLoader -Force
    $DistArtifacts += $OutLoader
}

$GatewaySha = ""
foreach ($artifact in $DistArtifacts) {
    $hash = (Get-FileHash -Path $artifact -Algorithm SHA256).Hash
    if ($artifact -eq $OutGateway) { $GatewaySha = $hash }
    $name = Split-Path -Leaf $artifact
    $mb = [Math]::Round((Get-Item $artifact).Length / 1MB, 2)
    Add-Content -Path $ChecksumFile -Value "$hash  $name" -Encoding UTF8
    Write-Host "    $name ($mb MB) — $hash" -ForegroundColor Green
}

$TemplateDir = Join-Path $RepoRoot "packaging\winget"
if (Test-Path $TemplateDir) {
    foreach ($file in Get-ChildItem -Path $TemplateDir -Filter "*.yaml") {
        $content = Get-Content -Path $file.FullName -Raw
        $content = $content.Replace("__VERSION__", $Version).Replace("__SHA256__", $GatewaySha)
        Set-Content -Path (Join-Path $WingetOut $file.Name) -Value $content -Encoding UTF8 -NoNewline
    }
}

# 4. Optional per-user WiX MSI bundling both binaries + Start Menu & Desktop shortcuts
if ($BuildMsi) {
    if (-not (Get-Command wix -ErrorAction SilentlyContinue)) {
        throw "WiX CLI ('wix') not found. Install via: dotnet tool install --global wix"
    }
    Write-Host "[4/4] Building per-user MSI installer via WiX..." -ForegroundColor Cyan
    # Windows Installer MSI Package/@Version requires 3- or 4-part numeric values (no '-beta.1' suffix).
    # Map e.g. '0.2.0-beta.1' -> '0.2.0.1' and '0.2.0' -> '0.2.0.0' while keeping the full SemVer in the filename.
    $baseVer = ($Version -split '-')[0]
    $preNum = 0
    if ($Version -match '-.*?(\d+)$') {
        $parsedPre = [int]$Matches[1]
        if ($parsedPre -ge 1 -and $parsedPre -le 65534) { $preNum = $parsedPre }
    }
    $MsiNumericVersion = "$baseVer.$preNum"

    $WxsPath = Join-Path $RepoRoot "packaging\wix\Oxidite.wxs"
    $MsiOut = Join-Path $DistDir "oxidite-$Version-x64.msi"
    $WixArgs = @(
        "build", $WxsPath,
        "-d", "Version=$MsiNumericVersion",
        "-d", "GatewayBinPath=$GatewayBuilt",
        "-d", "ConsoleBinPath=$ConsoleBuilt",
        "-o", $MsiOut
    )
    if (Test-Path $WebView2LoaderBuilt) {
        $WixArgs += @("-d", "WebView2LoaderPath=$WebView2LoaderBuilt")
    }
    $AppIconPath = Join-Path $RepoRoot "crates\oxidite-console\icons\icon.ico"
    if (Test-Path $AppIconPath) {
        $WixArgs += @("-d", "IconPath=$AppIconPath")
    }
    & wix @WixArgs
    if ($LASTEXITCODE -ne 0) { throw "WiX MSI build failed" }

    Invoke-AuthenticodeSign -FilePath $MsiOut
    $msiSha = (Get-FileHash -Path $MsiOut -Algorithm SHA256).Hash
    $msiName = Split-Path -Leaf $MsiOut
    Add-Content -Path $ChecksumFile -Value "$msiSha  $msiName" -Encoding UTF8
    Write-Host "    $msiName — $msiSha" -ForegroundColor Green
} else {
    Write-Host "[4/4] Skipping MSI build (pass -BuildMsi to include WiX MSI)." -ForegroundColor DarkGray
}

if ([string]::IsNullOrWhiteSpace($CertThumbprint) -and [string]::IsNullOrWhiteSpace($PfxPath)) {
    Write-Warning "Artifacts are unsigned (no -CertThumbprint / -PfxPath provided). If downloaded over a network, run 'Unblock-File' on the .msi/.exe or sign with an Authenticode cert for SmartScreen."
}

Write-Host "`nRelease bundle ready in $DistDir" -ForegroundColor Green
