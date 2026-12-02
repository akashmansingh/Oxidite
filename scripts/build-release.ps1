<#
.SYNOPSIS
    Builds a single-file Oxidite release (`oxidited-windows-x64.exe` with embedded web/dist),
    generates SHA-256 checksums, stamps WinGet 1.10.0 manifests, and optionally builds an MSI via WiX.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [ValidatePattern('^\d+\.\d+\.\d+$')]
    [string]$Version,
    [switch]$BuildMsi
)

$ErrorActionPreference = "Stop"
$RepoRoot = Resolve-Path (Join-Path $PSScriptRoot "..")
$DistDir = Join-Path $RepoRoot "dist\v$Version"
$WingetOut = Join-Path $DistDir "winget"

New-Item -ItemType Directory -Path $DistDir, $WingetOut -Force | Out-Null

# 1. Build frontend bundle first (embedded at compile time by rust-embed)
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
    if ($LASTEXITCODE -ne 0) { throw "Frontend build failed" }
} finally { Pop-Location }

# 2. Build single-file release oxidited.exe
Write-Host "[2/4] Building release oxidited.exe (with embedded web/dist)..." -ForegroundColor Cyan
Push-Location $RepoRoot
try {
    & cargo build --release -p oxidite-server --bin oxidited
    if ($LASTEXITCODE -ne 0) { throw "Cargo release build failed" }
} finally { Pop-Location }

$BuiltExe = Join-Path $RepoRoot "target\release\oxidited.exe"
$OutExe = Join-Path $DistDir "oxidited-windows-x64.exe"
Copy-Item -Path $BuiltExe -Destination $OutExe -Force

$sha256 = (Get-FileHash -Path $OutExe -Algorithm SHA256).Hash
Set-Content -Path (Join-Path $DistDir "SHA256SUMS.txt") -Value "$sha256  oxidited-windows-x64.exe" -Encoding UTF8
$sizeMb = [Math]::Round((Get-Item $OutExe).Length / 1MB, 2)
Write-Host "    Built $OutExe ($sizeMb MB, SHA256: $sha256)" -ForegroundColor Green

# 3. Stamp WinGet 1.10.0 manifests
Write-Host "[3/4] Generating WinGet 1.10.0 manifests..." -ForegroundColor Cyan
$TemplateDir = Join-Path $RepoRoot "packaging\winget"
foreach ($file in Get-ChildItem -Path $TemplateDir -Filter "*.yaml") {
    $content = Get-Content -Path $file.FullName -Raw
    $content = $content.Replace("__VERSION__", $Version).Replace("__SHA256__", $sha256)
    Set-Content -Path (Join-Path $WingetOut $file.Name) -Value $content -Encoding UTF8 -NoNewline
}

# 4. Optional MSI build via WiX Toolset v5/v6/v7 (`wix` CLI)
if ($BuildMsi) {
    if (-not (Get-Command wix -ErrorAction SilentlyContinue)) {
        throw "WiX CLI ('wix') not found. Install via: dotnet tool install --global wix"
    }
    Write-Host "[4/4] Building MSI installer via WiX..." -ForegroundColor Cyan
    $WxsPath = Join-Path $RepoRoot "packaging\wix\Oxidite.wxs"
    $MsiOut = Join-Path $DistDir "oxidite-$Version-x64.msi"
    & wix build $WxsPath -d "Version=$Version" -d "BinPath=$BuiltExe" -o $MsiOut
    if ($LASTEXITCODE -ne 0) { throw "WiX MSI build failed" }
    $msiSha = (Get-FileHash -Path $MsiOut -Algorithm SHA256).Hash
    Add-Content -Path (Join-Path $DistDir "SHA256SUMS.txt") -Value "$msiSha  oxidite-$Version-x64.msi" -Encoding UTF8
    Write-Host "    Built $MsiOut (SHA256: $msiSha)" -ForegroundColor Green
} else {
    Write-Host "[4/4] Skipping MSI build (pass -BuildMsi to include WiX MSI)." -ForegroundColor DarkGray
}

Write-Host "`nRelease artifacts ready in $DistDir" -ForegroundColor Green
