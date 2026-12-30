<#
.SYNOPSIS
    Inspects the newest .barricadecap capture in <SandboxDir>\captures using barricade-proxy.
.DESCRIPTION
    Finds the most recently modified .barricadecap file and runs
    `cargo run --release -p barricade-proxy -- inspect` with summary or timeline/hex flags.
#>
[CmdletBinding()]
param(
    [string]$SandboxDir = '',
    [switch]$Timeline,
    [switch]$Hex,
    [string]$PacketId = ''
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

if ([string]::IsNullOrWhiteSpace($SandboxDir)) {
    if (-not [string]::IsNullOrWhiteSpace($env:BARRICADE_SANDBOX_DIR)) {
        $SandboxDir = $env:BARRICADE_SANDBOX_DIR
    } else {
        $repoRootForSandbox = [System.IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\..')).TrimEnd('\')
        $repoParent = Split-Path -Parent $repoRootForSandbox
        $legacySibling = if (-not [string]::IsNullOrWhiteSpace($repoParent)) {
            Join-Path $repoParent 'Barricade-pz-clean'
        } else {
            ''
        }
        if (-not [string]::IsNullOrWhiteSpace($legacySibling) -and (Test-Path -LiteralPath (Join-Path $legacySibling 'env.json'))) {
            $SandboxDir = $legacySibling
        } else {
            $SandboxDir = Join-Path $env:LOCALAPPDATA 'barricade-pz-clean'
        }
    }
}

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    throw 'cargo was not found in PATH. Install Rust or open a shell with cargo available.'
}

$repoRoot = [System.IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\..')).TrimEnd('\')
$resolvedSandbox = [System.IO.Path]::GetFullPath($SandboxDir).TrimEnd('\')
$capturesDir = Join-Path $resolvedSandbox 'captures'

if (-not (Test-Path -LiteralPath $capturesDir)) {
    throw "Captures directory does not exist: $capturesDir. Run .\tools\dev\start-proxy.ps1 first to record a capture."
}

$captures = @(Get-ChildItem -LiteralPath $capturesDir -Filter '*.barricadecap' -File | Sort-Object LastWriteTimeUtc -Descending)
if ($captures.Count -eq 0) {
    throw "No .barricadecap files found in $capturesDir. Record a session with .\tools\dev\start-proxy.ps1 first."
}

$latest = $captures[0]

Write-Host '=== Inspecting Latest Barricade Capture ===' -ForegroundColor Cyan
Write-Host ("  File     : {0}" -f $latest.FullName)
Write-Host ("  Size     : {0} bytes" -f $latest.Length)
Write-Host ("  Modified : {0}" -f $latest.LastWriteTime.ToString('yyyy-MM-dd HH:mm:ss'))
Write-Host ''

$cargoArgs = @(
    'run', '--release', '-p', 'barricade-proxy', '--',
    'inspect',
    $latest.FullName
)

if ($Timeline -or $Hex) {
    # --hex renders payload dumps on timeline entries, so enable --timeline automatically.
    $cargoArgs += '--timeline'
    if ($Hex) {
        $cargoArgs += '--hex'
    }
} else {
    $cargoArgs += '--summary'
}

if (-not [string]::IsNullOrWhiteSpace($PacketId)) {
    $cargoArgs += @('--packet-id', $PacketId)
}

Push-Location -LiteralPath $repoRoot
try {
    & cargo @cargoArgs
    if ($LASTEXITCODE -ne 0) {
        exit $LASTEXITCODE
    }
} finally {
    Pop-Location
}
