<#
.SYNOPSIS
    Starts oxidited and the native Oxidite app together, and cleanly stops oxidited on exit.
    Shares %USERPROFILE%\.oxidite\oxidite.db and gateway.token by default so paired devices
    and Local Vault PINs work seamlessly across dev runs, oxidited.exe, and the oxidite app.
#>
[CmdletBinding()]
param(
    [string]$BindHost = "127.0.0.1",
    [int]$Port = 3030,
    [int]$IdleSuspendSecs = 21600,
    [switch]$IsolatedDb
)

$ErrorActionPreference = "Stop"
$RepoRoot = Resolve-Path (Join-Path $PSScriptRoot "..")
$OxiditeDir = Join-Path $env:USERPROFILE ".oxidite"
$DbName = if ($IsolatedDb) { "oxidite-dev.db" } else { "oxidite.db" }
$DbPath = Join-Path $OxiditeDir $DbName
$TokenFile = Join-Path $OxiditeDir "gateway.token"
$KnownHostsFile = Join-Path $OxiditeDir "known_hosts"

New-Item -ItemType Directory -Path $OxiditeDir -Force | Out-Null

# Load optional .env from repo root or ~/.oxidite/.env without overwriting explicit shell env vars.
foreach ($envFile in @((Join-Path $RepoRoot ".env"), (Join-Path $OxiditeDir ".env"))) {
    if (Test-Path $envFile) {
        foreach ($line in Get-Content -Path $envFile) {
            $t = $line.Trim()
            if (-not $t -or $t.StartsWith("#")) { continue }
            if ($t.StartsWith("export ")) { $t = $t.Substring(7).Trim() }
            $idx = $t.IndexOf("=")
            if ($idx -le 0) { continue }
            $k = $t.Substring(0, $idx).Trim()
            $v = $t.Substring($idx + 1).Trim().Trim('"').Trim("'")
            if ($k -match '^[A-Za-z0-9_]+$' -and -not (Test-Path "Env:$k")) {
                Set-Item -Path "Env:$k" -Value $v
            }
        }
    }
}

$env:OXIDITE_HOST = $BindHost
$env:OXIDITE_PORT = "$Port"
$env:OXIDITE_DB_PATH = $DbPath
$env:OXIDITE_TOKEN_FILE = $TokenFile
$env:OXIDITE_KNOWN_HOSTS = $KnownHostsFile
$env:OXIDITE_IDLE_SUSPEND_SECS = "$IdleSuspendSecs"

Write-Host "[dev] Building oxidited and the oxidite app..." -ForegroundColor Cyan
Push-Location $RepoRoot
try {
    & cargo build -p oxidite-server --bin oxidited
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build failed with exit code $LASTEXITCODE"
    }
    & cargo build -p oxidite-app --bin oxidite
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build failed with exit code $LASTEXITCODE"
    }
} finally {
    Pop-Location
}

$Binary = Join-Path $RepoRoot "target\debug\oxidited.exe"
if (-not (Test-Path $Binary)) {
    throw "Expected binary not found at $Binary"
}

Write-Host "[dev] Starting oxidited on http://${BindHost}:${Port} (DB: $DbPath)" -ForegroundColor Green
$ServerProc = Start-Process -FilePath $Binary -WorkingDirectory $RepoRoot -NoNewWindow -PassThru

try {
    $ready = $false
    for ($i = 0; $i -lt 30; $i++) {
        if ($ServerProc.HasExited) {
            throw "oxidited exited unexpectedly with code $($ServerProc.ExitCode)"
        }
        try {
            $client = New-Object System.Net.Sockets.TcpClient
            $client.Connect($BindHost, $Port)
            $client.Close()
            $ready = $true
            break
        } catch {
            Start-Sleep -Milliseconds 200
        }
    }
    if (-not $ready) {
        Write-Warning "[dev] oxidited did not open port $Port within 6s; continuing to launch the app."
    }

    $AppBinary = Join-Path $RepoRoot "target\debug\oxidite.exe"
    Write-Host "[dev] Launching the Oxidite app (close its window to stop the gateway)..." -ForegroundColor Cyan
    Start-Process -FilePath $AppBinary -WorkingDirectory $RepoRoot -Wait
} finally {
    if ($ServerProc -and -not $ServerProc.HasExited) {
        Write-Host "`n[dev] Gracefully stopping oxidited (PID $($ServerProc.Id))..." -ForegroundColor Yellow
        $stoppedCleanly = $false
        $shutdownToken = if ($env:OXIDITE_TOKEN) { $env:OXIDITE_TOKEN.Trim() } elseif (Test-Path $TokenFile) { (Get-Content -Path $TokenFile -Raw).Trim() } else { "" }
        if ($shutdownToken) {
            try {
                Invoke-WebRequest -Method Post -Uri "http://${BindHost}:${Port}/api/admin/shutdown" `
                    -Headers @{ Authorization = "Bearer $shutdownToken" } -TimeoutSec 2 -UseBasicParsing | Out-Null
                $stoppedCleanly = $ServerProc.WaitForExit(3000)
            } catch {
                $stoppedCleanly = $false
            }
        }
        if (-not $stoppedCleanly -and -not $ServerProc.HasExited) {
            try {
                Stop-Process -Id $ServerProc.Id -Force -ErrorAction SilentlyContinue
                $ServerProc.WaitForExit(3000) | Out-Null
            } catch {
                # Ignore already exited
            }
        }
    }
}
