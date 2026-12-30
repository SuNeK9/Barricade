<#
.SYNOPSIS
    Starts barricade-proxy to transparently relay and record PZ 42.23 traffic to .barricadecap.
.DESCRIPTION
    Runs barricade-proxy in release mode from the repository root and writes captures
    under <SandboxDir>\captures.
#>
[CmdletBinding()]
param(
    [string]$Name = 'b4223_capture',
    [string]$SandboxDir = '',
    [string]$Listen = '127.0.0.1:16265',
    [string]$Upstream = '127.0.0.1:16261',
    [string]$AuxListen = '127.0.0.1:16266',
    [string]$AuxUpstream = '127.0.0.1:16262'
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
    New-Item -ItemType Directory -Path $capturesDir -Force | Out-Null
}

$listenHost = $Listen
$listenPort = ''
if ($Listen -match '^(.+):(\d+)$') {
    $listenHost = $Matches[1]
    $listenPort = $Matches[2]
}
$auxPort = ''
if ($AuxListen -match ':(\d+)$') {
    $auxPort = $Matches[1]
}

Write-Host '=====================================================================' -ForegroundColor Cyan
Write-Host 'Barricade Transparent Capture Proxy (barricade-proxy)' -ForegroundColor Cyan
Write-Host '=====================================================================' -ForegroundColor Cyan
Write-Host "  Primary Relay : $Listen -> $Upstream"
if (-not [string]::IsNullOrWhiteSpace($AuxListen) -and -not [string]::IsNullOrWhiteSpace($AuxUpstream)) {
    Write-Host "  Aux UDP Relay : $AuxListen -> $AuxUpstream"
}
Write-Host "  Capture Dir   : $capturesDir"
Write-Host "  Capture Name  : $Name"
Write-Host ''
if ($listenPort -and $auxPort) {
    Write-Host "Connect clean PZ client to $listenHost, Port $listenPort (Direct/UDP Port $auxPort if prompted). Press Ctrl+C when done to save capture." -ForegroundColor Yellow
} else {
    Write-Host "Connect clean PZ client to $Listen (Direct/UDP $AuxListen if prompted). Press Ctrl+C when done to save capture." -ForegroundColor Yellow
}
Write-Host ''

$cargoArgs = @(
    'run', '--release', '-p', 'barricade-proxy', '--',
    'run',
    '--listen', $Listen,
    '--upstream', $Upstream
)
if (-not [string]::IsNullOrWhiteSpace($AuxListen) -and -not [string]::IsNullOrWhiteSpace($AuxUpstream)) {
    $cargoArgs += @('--aux-listen', $AuxListen, '--aux-upstream', $AuxUpstream)
}
$cargoArgs += @('--capture-dir', $capturesDir, '--name', $Name)

Push-Location -LiteralPath $repoRoot
try {
    & cargo @cargoArgs
    if ($LASTEXITCODE -ne 0) {
        exit $LASTEXITCODE
    }
} finally {
    Pop-Location
}
