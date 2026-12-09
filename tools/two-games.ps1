# Two games on one PC, one hosting and one joining it, to test two-player sync alone.
#
#   powershell -ExecutionPolicy Bypass -File tools\two-games.ps1 [-Pack <pack folder>] [-GameDir <game folder>]
#       [-Names 'Ann','Bob'] [-Pad2 1] [-Resolution 1600x900] [-Port 30120] [-Console series-x] [-WaitS 600]
#
# After ReVIved-MP's two-game tests and split screen (A93, A121; DerpyLeader). Game 1 hosts and
# reads mouse and keyboard only; game 2 joins it on 127.0.0.1 and reads only controller -Pad2
# (vimp.ini's `pad`, here VIMP_PAD; -Pad2 0: every pad, as before). Keyboard input goes to the
# window in front, so click a window to play it.
#
# The pack is the folder with larp\larp.exe, shvi\ and home\ (by default the one this script is in,
# or above it). Both games share home\cache (larp's shader and storage cache). Game 2 gets its own
# saves and settings in home\data-p2: copied from home\data the first time (once, can take a
# minute), never touched after. Logs: home\logs\play-<time>-1.log and -2.log.
# Two games need a strong PC (two copies of the game's memory; ReVIved saw 10-18 fps each, and
# larp losing the GPU device twice with two games).
param(
    [string]$Pack = '',
    [string]$GameDir = '',
    [string[]]$Names = @('Player1', 'Player2'),
    [ValidateRange(0, 4)][int]$Pad2 = 1,
    [string]$Resolution = '1600x900',
    [ValidateRange(1024, 65535)][int]$Port = 30120,
    [ValidateSet('series-x', 'series-s')][string]$Console = 'series-x',
    [ValidateRange(30, 3600)][int]$WaitS = 600,
    [switch]$WhatIf
)
$ErrorActionPreference = 'Stop'

if (-not $Pack) {
    $d = $PSScriptRoot
    while ($d -and -not (Test-Path (Join-Path $d 'larp\larp.exe'))) { $d = Split-Path $d -Parent }
    if (-not $d) { throw 'No pack found at or above this script: pass -Pack <the folder with larp\larp.exe and home\>' }
    $Pack = $d
}
$Pack = (Resolve-Path $Pack).Path
$exe = Join-Path $Pack 'larp\larp.exe'
if (-not (Test-Path $exe)) { throw "no larp\larp.exe in $Pack" }
if (-not $GameDir) {
    $f = Join-Path $Pack 'game-dir.txt'
    if (Test-Path $f) { $GameDir = (Get-Content $f -TotalCount 1).Trim().Trim('"') }
}
$game = Join-Path $GameDir 'game_scarlett_master.exe'
if (-not $GameDir -or -not (Test-Path $game)) { throw 'Pass -GameDir (the folder with game_scarlett_master.exe), or start the pack once so game-dir.txt names it.' }
# -File passes 'Ann,Bob' as one string.
if ($Names.Count -eq 1) { $Names = @($Names[0] -split ',' | ForEach-Object { $_.Trim() } | Where-Object { $_ }) }
if ($Names.Count -lt 2 -or $Names[0] -eq $Names[1]) { throw '-Names needs two different names' }
if (-not $WhatIf -and (Get-Process larp -ErrorAction SilentlyContinue)) { throw 'larp is already running: close it first.' }

$homeDir = Join-Path $Pack 'home'
foreach ($d in 'cache', 'data', 'logs') { New-Item -ItemType Directory -Force (Join-Path $homeDir $d) | Out-Null }
$data2 = Join-Path $homeDir 'data-p2'
if (-not (Test-Path $data2)) {
    $mb = [math]::Round(((Get-ChildItem (Join-Path $homeDir 'data') -Recurse -File -ErrorAction SilentlyContinue | Measure-Object Length -Sum).Sum) / 1MB)
    Write-Host "Game 2's saves and settings: copying home\data to home\data-p2 ($mb MB, once)..."
    if (-not $WhatIf) { Copy-Item -Recurse (Join-Path $homeDir 'data') $data2 }
}

# A one-time launcher session, as vimp-launcher writes them (vimp.asi goes online only with one).
function New-Session([string[]]$Mode) {
    $token = -join ((1..32) | ForEach-Object { '{0:x}' -f (Get-Random -Maximum 16) })
    $expires = [DateTimeOffset]::UtcNow.ToUnixTimeSeconds() + $WaitS + 600
    $file = Join-Path $env:TEMP "vimp-session-$token.txt"
    $lines = @('vimp-session 1', "token = $token", "expires = $expires") + $Mode
    if (-not $WhatIf) { [IO.File]::WriteAllText($file, ($lines -join "`n") + "`n") }
    @{ VIMP_SESSION = $token; VIMP_SESSION_FILE = $file }
}

# What the pack's play.ps1 sets, then this game's own.
function Start-Game([int]$N, [string]$DataDir, [hashtable]$Own) {
    Get-ChildItem env:LARP_* | ForEach-Object { Remove-Item "env:$($_.Name)" }
    Get-ChildItem env:VIMP_* | ForEach-Object { Remove-Item "env:$($_.Name)" }
    $env:LARP_GAME_DIR = $GameDir
    $env:LARP_CACHE_DIR = Join-Path $homeDir 'cache'
    $env:LARP_DATA_DIR = $DataDir
    $env:LARP_SHADER_REPLACE = Join-Path $Pack 'larp\shader-replace'
    $env:LARP_DLSS_PATH = Join-Path $Pack 'larp\nvidia'
    $env:LARP_FSR_PATH = Join-Path $Pack 'larp\fsr'
    $env:LARP_STORE_OWNED = 'ultimate,preorder'
    $env:LARP_PHOTO_UNLOCKED = '1'
    $env:LARP_SHVI = '1'
    $env:LARP_SHVI_DIR = Join-Path $Pack 'shvi'
    $env:LARP_PIPELINE_WAIT_MS = '8'
    if ($Resolution) { $env:LARP_RESOLUTION = $Resolution }
    $env:VIMP_PORT = "$Port"
    foreach ($k in $Own.Keys) { Set-Item "env:$k" $Own[$k] }
    $log = Join-Path $homeDir "logs\play-$(Get-Date -Format yyyyMMdd-HHmmss)-$N.log"
    Write-Host "game $N ($($env:VIMP_NAME), controllers: $($env:VIMP_PAD)), log $log"
    if ($WhatIf) { return $log }
    Start-Process cmd -WindowStyle Hidden -ArgumentList '/c', "`"`"$exe`" run `"$game`" --console $Console --execute >> `"$log`" 2>&1`"" | Out-Null
    return $log
}

$s1 = New-Session @('mode = host', "port = $Port")
$own1 = @{ VIMP_NAME = $Names[0]; VIMP_PAD = 'none'; VIMP_POPULATION_PRIORITY = '2' } + $s1
$log1 = Start-Game 1 (Join-Path $homeDir 'data') $own1

# Game 2 starts once game 1's listen server is up (a join into nothing fails).
if (-not $WhatIf) {
    Write-Host "waiting for game 1 to host (up to $WaitS s; first starts compile shaders for a long time)..."
    $t0 = Get-Date
    while (-not (Select-String -Path $log1 -Pattern 'on udp |vimp: playing on' -Quiet -ErrorAction SilentlyContinue)) {
        if (-not (Get-Process larp -ErrorAction SilentlyContinue)) { throw "game 1 closed; see $log1" }
        if (((Get-Date) - $t0).TotalSeconds -gt $WaitS) { throw "game 1 did not host within $WaitS s; see $log1" }
        Start-Sleep -Seconds 3
    }
}
$s2 = New-Session @('mode = join', "target = 127.0.0.1:$Port", 'password = ')
$own2 = @{ VIMP_NAME = $Names[1]; VIMP_PAD = $(if ($Pad2 -gt 0) { "$Pad2" } else { 'all' }); VIMP_POPULATION_PRIORITY = '0' } + $s2
$log2 = Start-Game 2 $data2 $own2
Write-Host "Both started. Close either window to stop it. Logs: $log1, $log2"
