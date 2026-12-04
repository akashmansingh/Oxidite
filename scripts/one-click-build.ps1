<#
.SYNOPSIS
    One-click build, test, and package pipeline for Oxidite (web + oxidited.exe + oxidite-console.exe + MSI).
.DESCRIPTION
    Stops any active oxidite-console/oxidited processes holding binary file locks, verifies web and Rust checks,
    builds signed or local release artifacts + per-user MSI via scripts/build-release.ps1, and optionally
    launches oxidite-console-windows-x64.exe for testing.
#>
[CmdletBinding()]
param(
    [ValidatePattern('^\d+\.\d+\.\d+$')]
    [string]$Version = "0.2.0",
    [switch]$FullTests,
    [switch]$SkipMsi,
    [switch]$Launch,
    [string]$CertThumbprint = $env:OXIDITE_SIGN_THUMBPRINT,
    [string]$PfxPath = $env:OXIDITE_SIGN_PFX_PATH,
    [string]$PfxPassword = $env:OXIDITE_SIGN_PFX_PASSWORD
)

$ErrorActionPreference = "Stop"
$RepoRoot = Resolve-Path (Join-Path $PSScriptRoot "..")

Write-Host "=== Oxidite One-Click Build & Test (v$Version) ===" -ForegroundColor Cyan

# Prevent Windows file-lock errors (os error 32) on target\release\*.exe
foreach ($procName in @("oxidite-console", "oxidited")) {
    Get-Process -Name $procName -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
}

# 1. Rust formatting, clippy, and targeted/full tests
Push-Location $RepoRoot
try {
    Write-Host "[1/3] Checking Rust formatting & clippy..." -ForegroundColor Yellow
    & cargo fmt --all -- --check
    if ($LASTEXITCODE -ne 0) { throw "cargo fmt check failed" }

    if ($FullTests) {
        & cargo clippy --offline --locked --workspace --all-targets -- -D warnings
        if ($LASTEXITCODE -ne 0) { throw "cargo clippy (workspace) failed" }
        & cargo test --offline --locked --workspace --all-targets
        if ($LASTEXITCODE -ne 0) { throw "cargo test (workspace) failed" }
    } else {
        & cargo clippy --offline --locked -p oxidite-console -p oxidite-server --all-targets -- -D warnings
        if ($LASTEXITCODE -ne 0) { throw "cargo clippy failed" }
        & cargo test --offline --locked -p oxidite-console
        if ($LASTEXITCODE -ne 0) { throw "oxidite-console tests failed" }
        & cargo test --offline --locked -p oxidite-server --test console_api
        if ($LASTEXITCODE -ne 0) { throw "console_api integration test failed" }
    }
} finally {
    Pop-Location
}

# 2. Build frontend + release binaries + SHA256 + optional WiX MSI
Write-Host "[2/3] Running release build & packaging..." -ForegroundColor Yellow
$ReleaseScript = Join-Path $PSScriptRoot "build-release.ps1"
$ReleaseArgs = @{ Version = $Version }
if (-not $SkipMsi -and (Get-Command wix -ErrorAction SilentlyContinue)) {
    $ReleaseArgs["BuildMsi"] = $true
}
if (-not [string]::IsNullOrWhiteSpace($CertThumbprint)) { $ReleaseArgs["CertThumbprint"] = $CertThumbprint }
if (-not [string]::IsNullOrWhiteSpace($PfxPath)) { $ReleaseArgs["PfxPath"] = $PfxPath }
if (-not [string]::IsNullOrWhiteSpace($PfxPassword)) { $ReleaseArgs["PfxPassword"] = $PfxPassword }

& $ReleaseScript @ReleaseArgs

# 3. Verify output artifacts & optionally launch console
$DistDir = Join-Path $RepoRoot "dist\v$Version"
$ConsoleExe = Join-Path $DistDir "oxidite-console-windows-x64.exe"
$LoaderDll = Join-Path $DistDir "WebView2Loader.dll"
if (-not (Test-Path $LoaderDll)) {
    Write-Warning "WebView2Loader.dll not found next to $ConsoleExe (expected only on MSVC builds)."
}

Write-Host "[3/3] Artifacts ready in $DistDir" -ForegroundColor Green
if ($Launch) {
    Write-Host "Launching $ConsoleExe..." -ForegroundColor Cyan
    Start-Process -FilePath $ConsoleExe -WorkingDirectory $DistDir
}
