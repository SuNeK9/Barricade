<#
.SYNOPSIS
    Sets up an isolated, zero-mod Project Zomboid Build 42.23 dev sandbox.
.DESCRIPTION
    Auto-detects Project Zomboid (and Dedicated Server) from Steam libraries,
    creates clean isolated profile directories under SandboxDir, generates
    vanilla barricade_ref.ini / client options.ini, and writes a clean launcher JSON
    when mod JVM injections (e.g. -agentlib:zbNative / -javaagent:) are present.
    Never modifies %USERPROFILE%\Zomboid, Steam Workshop, or Steam install files.
#>
[CmdletBinding()]
param(
    [string]$SandboxDir = '',
    [string]$GameDir = '',
    [string]$ServerDir = '',
    [switch]$ResetWorld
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

function Write-Utf8NoBom {
    param(
        [Parameter(Mandatory = $true)][string]$Path,
        [Parameter(Mandatory = $true)][string]$Content
    )
    $encoding = New-Object System.Text.UTF8Encoding($false)
    [System.IO.File]::WriteAllText($Path, $Content, $encoding)
}

function Normalize-FullPath {
    param([Parameter(Mandatory = $true)][string]$Path)
    return [System.IO.Path]::GetFullPath($Path).TrimEnd('\')
}

function Test-IsSubPath {
    param(
        [Parameter(Mandatory = $true)][string]$Candidate,
        [Parameter(Mandatory = $true)][string]$Base
    )
    $c = (Normalize-FullPath $Candidate).ToLowerInvariant()
    $b = (Normalize-FullPath $Base).ToLowerInvariant()
    return ($c -eq $b) -or $c.StartsWith($b + '\')
}

function Get-SteamLibraries {
    $steamPaths = New-Object System.Collections.Generic.List[string]
    $regLocations = @(
        @{ Path = 'HKCU:\Software\Valve\Steam'; Name = 'SteamPath' },
        @{ Path = 'HKLM:\SOFTWARE\WOW6432Node\Valve\Steam'; Name = 'InstallPath' },
        @{ Path = 'HKLM:\SOFTWARE\Valve\Steam'; Name = 'InstallPath' }
    )

    foreach ($loc in $regLocations) {
        try {
            $prop = Get-ItemProperty -Path $loc.Path -Name $loc.Name -ErrorAction Stop
            $raw = [string]$prop.($loc.Name)
            if (-not [string]::IsNullOrWhiteSpace($raw)) {
                $norm = Normalize-FullPath ($raw -replace '/', '\')
                if ((Test-Path -LiteralPath $norm) -and ($steamPaths -notcontains $norm)) {
                    $steamPaths.Add($norm)
                }
            }
        } catch {
            # Ignore absent registry keys.
        }
    }

    $libraries = New-Object System.Collections.Generic.List[string]
    foreach ($root in $steamPaths) {
        if ($libraries -notcontains $root) {
            $libraries.Add($root)
        }
        $vdfPath = Join-Path $root 'steamapps\libraryfolders.vdf'
        if (Test-Path -LiteralPath $vdfPath) {
            $vdfContent = Get-Content -LiteralPath $vdfPath -Raw
            $regexMatches = [regex]::Matches($vdfContent, '"path"\s+"([^"]+)"')
            foreach ($m in $regexMatches) {
                $libPath = ($m.Groups[1].Value -replace '\\\\', '\') -replace '/', '\'
                if (-not [string]::IsNullOrWhiteSpace($libPath) -and (Test-Path -LiteralPath $libPath)) {
                    $normLib = Normalize-FullPath $libPath
                    $alreadyPresent = $false
                    foreach ($existing in $libraries) {
                        if ($existing.Equals($normLib, [System.StringComparison]::OrdinalIgnoreCase)) {
                            $alreadyPresent = $true
                            break
                        }
                    }
                    if (-not $alreadyPresent) {
                        $libraries.Add($normLib)
                    }
                }
            }
        }
    }

    return $libraries.ToArray()
}

function Find-SteamAppDir {
    param(
        [string[]]$Libraries,
        [Parameter(Mandatory = $true)][string]$AppFolderName
    )
    foreach ($lib in @($Libraries)) {
        if ([string]::IsNullOrWhiteSpace($lib)) { continue }
        $candidate = Join-Path $lib ("steamapps\common\" + $AppFolderName)
        if (Test-Path -LiteralPath $candidate) {
            return Normalize-FullPath $candidate
        }
    }
    return $null
}

Write-Host '=== Barricade Clean Vanilla PZ 42.23 Sandbox Setup ===' -ForegroundColor Cyan

$steamLibraries = @(Get-SteamLibraries)

if ([string]::IsNullOrWhiteSpace($GameDir)) {
    $detectedGame = Find-SteamAppDir -Libraries $steamLibraries -AppFolderName 'ProjectZomboid'
    if (-not $detectedGame) {
        throw 'Could not auto-detect ProjectZomboid via Steam libraryfolders.vdf. Re-run with -GameDir "<path-to-ProjectZomboid>".'
    }
    $GameDir = $detectedGame
} else {
    $GameDir = Normalize-FullPath $GameDir
    if (-not (Test-Path -LiteralPath $GameDir)) {
        throw "Specified -GameDir does not exist: $GameDir"
    }
}

if ([string]::IsNullOrWhiteSpace($ServerDir)) {
    $detectedServer = Find-SteamAppDir -Libraries $steamLibraries -AppFolderName 'Project Zomboid Dedicated Server'
    if ($detectedServer) {
        $ServerDir = $detectedServer
    }
} else {
    $ServerDir = Normalize-FullPath $ServerDir
    if (-not (Test-Path -LiteralPath $ServerDir)) {
        throw "Specified -ServerDir does not exist: $ServerDir"
    }
}

$resolvedSandbox = Normalize-FullPath $SandboxDir
$repoRoot = Normalize-FullPath (Join-Path $PSScriptRoot '..\..')
$userZomboid = Normalize-FullPath (Join-Path $env:USERPROFILE 'Zomboid')

# Hard safety guards: never write inside user's personal Zomboid profile, Steam install dirs, or git repo.
if (Test-IsSubPath -Candidate $resolvedSandbox -Base $userZomboid) {
    throw "Refusing to create sandbox inside personal Zomboid profile: $userZomboid"
}
if (Test-IsSubPath -Candidate $resolvedSandbox -Base $GameDir) {
    throw "Refusing to create sandbox inside Steam client install: $GameDir"
}
if (-not [string]::IsNullOrWhiteSpace($ServerDir) -and (Test-IsSubPath -Candidate $resolvedSandbox -Base $ServerDir)) {
    throw "Refusing to create sandbox inside Steam dedicated server install: $ServerDir"
}
if (Test-IsSubPath -Candidate $resolvedSandbox -Base $repoRoot) {
    throw "Refusing to create runtime sandbox inside git repository: $repoRoot"
}

$clientP1Dir = Join-Path $resolvedSandbox 'client-p1'
$clientP2Dir = Join-Path $resolvedSandbox 'client-p2'
$serverRefDir = Join-Path $resolvedSandbox 'server-ref'
$serverIniDir = Join-Path $serverRefDir 'Server'
$serverSavesDir = Join-Path $serverRefDir 'Saves'
$capturesDir = Join-Path $resolvedSandbox 'captures'

foreach ($dir in @($resolvedSandbox, $clientP1Dir, $clientP2Dir, $serverRefDir, $serverIniDir, $capturesDir)) {
    if (-not (Test-Path -LiteralPath $dir)) {
        New-Item -ItemType Directory -Path $dir -Force | Out-Null
    }
}

if ($ResetWorld) {
    if (Test-Path -LiteralPath $serverSavesDir) {
        Write-Host "[ResetWorld] Removing $serverSavesDir ..." -ForegroundColor Yellow
        Remove-Item -LiteralPath $serverSavesDir -Recurse -Force
    } else {
        Write-Host "[ResetWorld] No existing saves found at $serverSavesDir." -ForegroundColor DarkYellow
    }
}

$serverIniPath = Join-Path $serverIniDir 'barricade_ref.ini'
$serverIniWritten = $false
if ($ResetWorld -or -not (Test-Path -LiteralPath $serverIniPath)) {
    $serverIniContent = @(
        'Open=true'
        'Public=false'
        'UPnP=false'
        'AutoCreateUserInWhiteList=false'
        'PauseEmpty=false'
        'DefaultPort=16261'
        'UDPPort=16262'
        'MaxPlayers=8'
        'Mods='
        'WorkshopItems='
        'Map=Muldraugh, KY'
        'DoLuaChecksum=false'
        'SaveWorldEveryMinutes=0'
        ''
    ) -join "`r`n"
    Write-Utf8NoBom -Path $serverIniPath -Content $serverIniContent
    $serverIniWritten = $true
}

$optionsContent = @(
    'fullScreen=false'
    'borderless=false'
    'width=1280'
    'height=720'
    'soundVolume=2'
    'musicVolume=0'
    ''
) -join "`r`n"

$clientOptionsStatus = @{}
foreach ($slotName in @('client-p1', 'client-p2')) {
    $optPath = Join-Path (Join-Path $resolvedSandbox $slotName) 'options.ini'
    if (-not (Test-Path -LiteralPath $optPath)) {
        Write-Utf8NoBom -Path $optPath -Content $optionsContent
        $clientOptionsStatus[$slotName] = 'created'
    } else {
        $clientOptionsStatus[$slotName] = 'preserved'
    }
}

# Inspect client ProjectZomboid64.json (read-only) for injected mod agents or extra jars.
$clientJsonPath = Join-Path $GameDir 'ProjectZomboid64.json'
$cleanClientConfigPath = $null
$detectedModVmArgs = New-Object System.Collections.Generic.List[string]
$detectedExtraClasspath = New-Object System.Collections.Generic.List[string]
$strippedInitialHeapArgs = New-Object System.Collections.Generic.List[string]
$agentPattern = '^-(javaagent|agentlib|agentpath)[:=]'
$allowedClasspath = @('.', './', 'projectzomboid.jar', 'java/.', 'java/projectzomboid.jar')

if (Test-Path -LiteralPath $clientJsonPath) {
    $rawJson = Get-Content -LiteralPath $clientJsonPath -Raw
    $cfg = $rawJson | ConvertFrom-Json

    $cleanVmArgs = New-Object System.Collections.Generic.List[string]
    if ($null -ne $cfg.PSObject.Properties['vmArgs'] -and $null -ne $cfg.vmArgs) {
        foreach ($arg in @($cfg.vmArgs)) {
            $argStr = [string]$arg
            if ($argStr -match $agentPattern) {
                $detectedModVmArgs.Add($argStr)
            } elseif ($argStr -match '^-Xms') {
                # Dropping -Xms avoids pre-committing 6+ GB per side-by-side dev client.
                $strippedInitialHeapArgs.Add($argStr)
            } elseif ($argStr -eq '-Dzomboid.steam=1') {
                $cleanVmArgs.Add('-Dzomboid.steam=0')
            } else {
                $cleanVmArgs.Add($argStr)
            }
        }
    }

    $cleanClasspath = New-Object System.Collections.Generic.List[string]
    if ($null -ne $cfg.PSObject.Properties['classpath'] -and $null -ne $cfg.classpath) {
        foreach ($entry in @($cfg.classpath)) {
            $entryStr = [string]$entry
            if ($allowedClasspath -contains $entryStr) {
                $cleanClasspath.Add($entryStr)
            } else {
                $detectedExtraClasspath.Add($entryStr)
            }
        }
    }

    $windowsClean = [ordered]@{}
    if ($null -ne $cfg.PSObject.Properties['windows'] -and $null -ne $cfg.windows) {
        foreach ($winProp in $cfg.windows.PSObject.Properties) {
            $winObj = $winProp.Value
            $winArgsClean = New-Object System.Collections.Generic.List[string]
            if ($null -ne $winObj -and $null -ne $winObj.PSObject.Properties['vmArgs'] -and $null -ne $winObj.vmArgs) {
                foreach ($wArg in @($winObj.vmArgs)) {
                    $wArgStr = [string]$wArg
                    if ($wArgStr -match $agentPattern) {
                        $detectedModVmArgs.Add($wArgStr)
                    } elseif ($wArgStr -match '^-Xms') {
                        $strippedInitialHeapArgs.Add($wArgStr)
                    } else {
                        $winArgsClean.Add($wArgStr)
                    }
                }
            }
            $windowsClean[$winProp.Name] = [ordered]@{
                vmArgs = @($winArgsClean.ToArray())
            }
        }
    }

    if ($detectedModVmArgs.Count -gt 0 -or $detectedExtraClasspath.Count -gt 0 -or $strippedInitialHeapArgs.Count -gt 0) {
        $cleanClientConfigPath = Join-Path $resolvedSandbox 'ProjectZomboid64.clean.json'
        $cleanConfigObj = [ordered]@{
            mainClass = [string]$cfg.mainClass
            classpath = @($cleanClasspath.ToArray())
            vmArgs    = @($cleanVmArgs.ToArray())
        }
        if ($windowsClean.Count -gt 0) {
            $cleanConfigObj['windows'] = $windowsClean
        }
        $cleanJsonText = ($cleanConfigObj | ConvertTo-Json -Depth 10) + "`r`n"
        Write-Utf8NoBom -Path $cleanClientConfigPath -Content $cleanJsonText
    }
}

$serverLaunchMode = 'client-fallback'
$effectiveServerDir = $null
if (-not [string]::IsNullOrWhiteSpace($ServerDir)) {
    $dediJava = Join-Path $ServerDir 'jre64\bin\java.exe'
    $dediJar = Join-Path $ServerDir 'java\projectzomboid.jar'
    if ((Test-Path -LiteralPath $dediJava) -and (Test-Path -LiteralPath $dediJar)) {
        $serverLaunchMode = 'dedicated'
        $effectiveServerDir = $ServerDir
    }
}

$envData = [ordered]@{
    schemaVersion           = 1
    updatedAtUtc            = [DateTime]::UtcNow.ToString('o')
    sandboxDir              = $resolvedSandbox
    clientDir               = $GameDir
    serverDir               = $effectiveServerDir
    serverLaunchMode        = $serverLaunchMode
    cleanClientConfigPath   = $cleanClientConfigPath
    detectedModVmArgs       = @($detectedModVmArgs.ToArray())
    detectedExtraClasspath  = @($detectedExtraClasspath.ToArray())
    strippedInitialHeapArgs = @($strippedInitialHeapArgs.ToArray())
    clientP1CacheDir        = $clientP1Dir
    clientP2CacheDir        = $clientP2Dir
    serverRefCacheDir       = $serverRefDir
    serverIniPath           = $serverIniPath
    capturesDir             = $capturesDir
    steamLibraries          = @($steamLibraries)
}

$envJsonPath = Join-Path $resolvedSandbox 'env.json'
Write-Utf8NoBom -Path $envJsonPath -Content (($envData | ConvertTo-Json -Depth 10) + "`r`n")

Write-Host ''
Write-Host 'Detected Installations (READ-ONLY):' -ForegroundColor Green
Write-Host "  Client Dir       : $GameDir"
if ($effectiveServerDir) {
    Write-Host "  Dedicated Server : $effectiveServerDir (mode: dedicated)"
} else {
    Write-Host '  Dedicated Server : not installed (mode: client-fallback via zombie.network.GameServer)' -ForegroundColor Yellow
}

Write-Host ''
Write-Host 'Isolated Sandbox Created:' -ForegroundColor Green
Write-Host "  Sandbox Root     : $resolvedSandbox"
Write-Host "  Metadata         : $envJsonPath"
Write-Host "  Server Profile   : $serverRefDir"
Write-Host ("  Server Config    : {0} ({1})" -f $serverIniPath, $(if ($serverIniWritten) { 'written' } else { 'preserved' }))
Write-Host ("  Client P1 Cache  : {0} (options.ini {1})" -f $clientP1Dir, $clientOptionsStatus['client-p1'])
Write-Host ("  Client P2 Cache  : {0} (options.ini {1})" -f $clientP2Dir, $clientOptionsStatus['client-p2'])
Write-Host "  Captures Dir     : $capturesDir"

if ($cleanClientConfigPath) {
    Write-Host ''
    Write-Host 'Mod / VM Injection Isolation:' -ForegroundColor Yellow
    if ($detectedModVmArgs.Count -gt 0) {
        Write-Host ("  Stripped mod VM args   : {0}" -f ($detectedModVmArgs -join ', '))
    }
    if ($detectedExtraClasspath.Count -gt 0) {
        Write-Host ("  Stripped extra jars    : {0}" -f ($detectedExtraClasspath -join ', '))
    }
    if ($strippedInitialHeapArgs.Count -gt 0) {
        Write-Host ("  Stripped initial heap  : {0}" -f ($strippedInitialHeapArgs -join ', '))
    }
    Write-Host "  Clean launcher JSON    : $cleanClientConfigPath"
    Write-Host '  Original Steam ProjectZomboid64.json was NOT modified.' -ForegroundColor Green
}

Write-Host ''
Write-Host '[SAFETY CONFIRMED] ZERO changes were made to %USERPROFILE%\Zomboid, Steam Workshop, or Steam game installs.' -ForegroundColor Green
