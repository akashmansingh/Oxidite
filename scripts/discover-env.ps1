<#
.SYNOPSIS
Discovers installed shells, Linux/WSL distros, cloud CLIs, package managers, and coding agent CLIs
on Windows and outputs structured JSON (plus optionally prints PATH enrichment folders).
#>
param(
    [switch]$WriteAgentsTemplate
)

$ErrorActionPreference = 'SilentlyContinue'

$ExtraPaths = @(
    $(if ($env:ChocolateyInstall) { Join-Path $env:ChocolateyInstall 'bin' } else { 'C:\ProgramData\chocolatey\bin' }),
    $(if ($env:SCOOP) { Join-Path $env:SCOOP 'shims' } else { Join-Path $env:USERPROFILE 'scoop\shims' }),
    $(Join-Path $env:LOCALAPPDATA 'Microsoft\WinGet\Links'),
    $(Join-Path $env:APPDATA 'npm'),
    $(Join-Path $env:USERPROFILE '.cargo\bin'),
    $(Join-Path $env:USERPROFILE '.local\bin'),
    'C:\msys64\usr\bin'
) | Where-Object { $_ -and (Test-Path $_) }

$SearchPath = (($ExtraPaths + ($env:PATH -split ';')) | Select-Object -Unique) -join ';'

function Find-Tool([string]$Name) {
    $oldPath = $env:PATH
    try {
        $env:PATH = $SearchPath
        $cmd = Get-Command $Name -ErrorAction SilentlyContinue | Select-Object -First 1
        if ($cmd) { return $cmd.Source }
        return $null
    } finally {
        $env:PATH = $oldPath
    }
}

$PackageManagers = @('choco', 'scoop', 'winget', 'brew', 'wine', 'npm', 'pnpm', 'cargo', 'pipx', 'uv') | ForEach-Object {
    [pscustomobject]@{ id = $_; path = Find-Tool $_ }
} | Where-Object { $_.path }

$CloudClis = @('az', 'gcloud', 'aws', 'gh') | ForEach-Object {
    [pscustomobject]@{ id = $_; path = Find-Tool $_ }
} | Where-Object { $_.path }

$Agents = @(
    @{ id = 'claude'; label = 'Claude Code'; command = 'claude' },
    @{ id = 'codex'; label = 'Codex'; command = 'codex' },
    @{ id = 'antigravity'; label = 'Antigravity'; command = 'agy' },
    @{ id = 'opencode'; label = 'OpenCode'; command = 'opencode' },
    @{ id = 'hermes'; label = 'Hermes Agent'; command = 'hermes' },
    @{ id = 'aider'; label = 'Aider'; command = 'aider' },
    @{ id = 'cline'; label = 'Cline'; command = 'cline' },
    @{ id = 'goose'; label = 'Goose'; command = 'goose' },
    @{ id = 'amp'; label = 'Amp'; command = 'amp' },
    @{ id = 'gemini'; label = 'Gemini CLI'; command = 'gemini' },
    @{ id = 'qwen'; label = 'Qwen Code'; command = 'qwen' },
    @{ id = 'devin'; label = 'Devin'; command = 'devin' },
    @{ id = 'cursor'; label = 'Cursor Agent'; command = 'cursor-agent' }
) | ForEach-Object {
    $found = Find-Tool $_.command
    [pscustomobject]@{
        id = $_.id
        label = $_.label
        command = $_.command
        installed = [bool]$found
        path = $found
    }
}

$WslDistros = @()
if (Find-Tool 'wsl.exe') {
    $rawWsl = & wsl.exe -l -q 2>$null
    if ($LASTEXITCODE -eq 0) {
        $WslDistros = @($rawWsl | ForEach-Object { ($_ -replace '\x00', '').Trim() } | Where-Object { $_ -and $_ -notmatch '^(Access is denied|Error code:)' })
    }
}

$Result = [pscustomobject]@{
    extra_paths = @($ExtraPaths)
    package_managers = @($PackageManagers)
    cloud_clis = @($CloudClis)
    wsl_distros = @($WslDistros)
    agents = @($Agents)
}

if ($WriteAgentsTemplate) {
    $Target = Join-Path $env:USERPROFILE '.oxidite\agents.json'
    if (-not (Test-Path $Target)) {
        New-Item -ItemType Directory -Force -Path (Split-Path $Target) | Out-Null
        '[]' | Set-Content -Encoding UTF8 $Target
    }
}

$Result | ConvertTo-Json -Depth 4
