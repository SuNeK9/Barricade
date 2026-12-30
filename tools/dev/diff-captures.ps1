<#
.SYNOPSIS
    Compares a Reference .barricadecap capture against a Candidate .barricadecap capture using barricade-proxy diff.
.DESCRIPTION
    Thin PowerShell wrapper around `cargo run --release -p barricade-proxy -- diff` for Java-vs-Rust
    wire parity analysis.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true, Position = 0)]
    [string]$Reference,
    [Parameter(Mandatory = $true, Position = 1)]
    [string]$Candidate,
    [ValidateSet('both', 'c2s', 's2c')]
    [string]$Direction = 'both',
    [int]$Limit = 50,
    [switch]$Redact
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    throw 'cargo was not found in PATH. Install Rust or open a shell with cargo available.'
}

$resolvedRef = [System.IO.Path]::GetFullPath($Reference)
$resolvedCand = [System.IO.Path]::GetFullPath($Candidate)

if (-not (Test-Path -LiteralPath $resolvedRef)) {
    throw "Reference capture not found: $resolvedRef"
}
if (-not (Test-Path -LiteralPath $resolvedCand)) {
    throw "Candidate capture not found: $resolvedCand"
}

$repoRoot = [System.IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\..')).TrimEnd('\')

$cargoArgs = @(
    'run', '--release', '-p', 'barricade-proxy', '--',
    'diff',
    $resolvedRef,
    $resolvedCand,
    '--direction', $Direction,
    '--limit', $Limit.ToString()
)
if ($Redact) {
    $cargoArgs += '--redact'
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
