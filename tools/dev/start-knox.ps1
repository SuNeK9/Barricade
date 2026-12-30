<#
.SYNOPSIS
    Starts the Rust knox-server from the repository root.
.DESCRIPTION
    Builds and runs knox-server with configurable bind address and tracing filter.
#>
[CmdletBinding()]
param(
    [string]$Bind = '127.0.0.1:16261',
    [string]$LogLevel = 'info,knox_server=debug,knox_raknet=debug'
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    throw 'cargo was not found in PATH. Install Rust or open a shell with cargo available.'
}

$repoRoot = [System.IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\..')).TrimEnd('\')

Write-Host '=====================================================================' -ForegroundColor Cyan
Write-Host 'Knoxframe Rust Server (knox-server)' -ForegroundColor Cyan
Write-Host '=====================================================================' -ForegroundColor Cyan
Write-Host "  Bind Addr : $Bind"
Write-Host "  Log Level : $LogLevel"
Write-Host "  Connect   : Clean PZ client -> JOIN -> $Bind. Press Ctrl+C to stop." -ForegroundColor Yellow
Write-Host ''

Push-Location -LiteralPath $repoRoot
try {
    & cargo run -p knox-server -- --bind $Bind --log-level $LogLevel
    if ($LASTEXITCODE -ne 0) {
        exit $LASTEXITCODE
    }
} finally {
    Pop-Location
}
