<#
.SYNOPSIS
    Starts the official clean vanilla Project Zomboid Reference Server on localhost.
.DESCRIPTION
    Launches zombie.network.GameServer in isolated -nosteam mode using the bundled
    jre64\bin\java.exe and the clean server-ref cachedir under SandboxDir.
#>
[CmdletBinding()]
param(
    [string]$SandboxDir = '',
    [ValidateRange(1, 64)][int]$RamGb = 4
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

$resolvedSandbox = [System.IO.Path]::GetFullPath($SandboxDir).TrimEnd('\')
$envJsonPath = Join-Path $resolvedSandbox 'env.json'
if (-not (Test-Path -LiteralPath $envJsonPath)) {
    Write-Host "Sandbox metadata not found at $envJsonPath. Running setup-clean-pz.ps1 first..." -ForegroundColor Yellow
    & (Join-Path $PSScriptRoot 'setup-clean-pz.ps1') -SandboxDir $resolvedSandbox
}

$envData = Get-Content -LiteralPath $envJsonPath -Raw | ConvertFrom-Json
$serverCacheDir = Join-Path $resolvedSandbox 'server-ref'
if (-not (Test-Path -LiteralPath $serverCacheDir)) {
    New-Item -ItemType Directory -Path $serverCacheDir -Force | Out-Null
}

$useDedicated = $false
$workingDir = $null
$javaExe = $null
$classpath = $null
$libraryPath = $null

if ($null -ne $envData.PSObject.Properties['serverDir'] -and -not [string]::IsNullOrWhiteSpace([string]$envData.serverDir)) {
    $dediDir = [string]$envData.serverDir
    $dediJava = Join-Path $dediDir 'jre64\bin\java.exe'
    $dediJar = Join-Path $dediDir 'java\projectzomboid.jar'
    if ((Test-Path -LiteralPath $dediJava) -and (Test-Path -LiteralPath $dediJar)) {
        $useDedicated = $true
        $workingDir = $dediDir
        $javaExe = $dediJava
        $classpath = 'java/;java/projectzomboid.jar'
        $libraryPath = 'natives/'
    }
}

if (-not $useDedicated) {
    $clientDir = [string]$envData.clientDir
    $clientJava = Join-Path $clientDir 'jre64\bin\java.exe'
    $clientJar = Join-Path $clientDir 'projectzomboid.jar'
    if (-not (Test-Path -LiteralPath $clientJava) -or -not (Test-Path -LiteralPath $clientJar)) {
        throw "Could not find bundled Java or projectzomboid.jar in '$clientDir'. Re-run setup-clean-pz.ps1."
    }
    $workingDir = $clientDir
    $javaExe = $clientJava
    $classpath = './;projectzomboid.jar'
    $libraryPath = './natives/;./natives/win64/;./win64/;./'
}

$xmsGb = [Math]::Min(2, $RamGb)

$javaArgs = @(
    '-Djava.awt.headless=true',
    '--enable-native-access=ALL-UNNAMED',
    '--add-exports=java.base/jdk.internal.misc=ALL-UNNAMED',
    '-Dzomboid.steam=0',
    '-Dzomboid.znetlog=1',
    '-XX:+UseZGC',
    '-XX:-CreateCoredumpOnCrash',
    '-XX:-OmitStackTraceInFastThrow',
    "-Xms${xmsGb}g",
    "-Xmx${RamGb}g",
    "-Djava.library.path=$libraryPath",
    '-cp', $classpath,
    'zombie.network.GameServer',
    '-nosteam',
    "-cachedir=$serverCacheDir",
    '-servername', 'barricade_ref',
    '-adminusername', 'admin',
    '-adminpassword', 'barricadedev',
    '-ip', '127.0.0.1'
)

Write-Host '=====================================================================' -ForegroundColor Green
Write-Host 'Official Vanilla PZ Server running on 127.0.0.1:16261 (UDP 16262) | ZERO MODS' -ForegroundColor Green
Write-Host '=====================================================================' -ForegroundColor Green
Write-Host ("  Launch Mode : {0}" -f $(if ($useDedicated) { "Dedicated Server ($workingDir)" } else { "Client Fallback ($workingDir)" })) -ForegroundColor Cyan
Write-Host "  JVM Heap    : -Xms${xmsGb}g -Xmx${RamGb}g" -ForegroundColor Cyan
Write-Host "  Cache Dir   : $serverCacheDir" -ForegroundColor Cyan
Write-Host '  Server Name : barricade_ref (admin / barricadedev)' -ForegroundColor Cyan
Write-Host "  Stop cleanly: type 'quit' and press Enter." -ForegroundColor Yellow
Write-Host ''

# Prevent any inherited JVM agent options (e.g. _JAVA_OPTIONS=-agentlib:zbNative) from attaching.
$hadJavaOpts = Test-Path Env:_JAVA_OPTIONS
$oldJavaOpts = if ($hadJavaOpts) { $env:_JAVA_OPTIONS } else { $null }
$hadToolOpts = Test-Path Env:JAVA_TOOL_OPTIONS
$oldToolOpts = if ($hadToolOpts) { $env:JAVA_TOOL_OPTIONS } else { $null }

Push-Location -LiteralPath $workingDir
try {
    Remove-Item Env:_JAVA_OPTIONS -ErrorAction SilentlyContinue
    Remove-Item Env:JAVA_TOOL_OPTIONS -ErrorAction SilentlyContinue
    & $javaExe @javaArgs
    if ($LASTEXITCODE -ne 0) {
        exit $LASTEXITCODE
    }
} finally {
    Pop-Location
    if ($hadJavaOpts) { $env:_JAVA_OPTIONS = $oldJavaOpts }
    if ($hadToolOpts) { $env:JAVA_TOOL_OPTIONS = $oldToolOpts }
}
