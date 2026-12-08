# Publishes a vimp pack folder as a GitHub release that vimp-launcher updates players from.
#
#   powershell -ExecutionPolicy Bypass -File tools\publish-pack.ps1 -Pack <pack folder> -Version 2026.12.08-a
#       [-Launcher <exe>]        ship this vimp-launcher.exe (default: one built here, without a token: the
#                                repository is public since 2026-12-08, so updates need none)
#       [-TokenFile <file>]      only for a private repository: build the launcher with this update token
#       [-Set 'path=file', ...]  add or replace more pack files (a new source zip, ...)
#       [-NoUpload]              build and check everything, print the gh command, create no release
#       [-AllowAuditFindings]    publish although the privacy audit found something (check each one first)
#
# It builds vimp-pack, which runs the privacy audit (player files, logs, saves, the DLSS 5 / ReShade kit,
# IP addresses and personal paths in text files and inside source zips) and writes into dist\release-<version>:
#   pack-<component>.zip   the components (launcher, pack-scripts, larp, larp-nvidia, larp-fsr, larp-d3d12,
#                          shvi-base, vimp, vimenu, source); a player downloads only those that changed
#   manifest.json          the version, vimp.asi's protocol, every file's path, size and sha256
#   VIMP-<version>.zip     the whole pack with its stamp (vimp-pack.json): what a new player unpacks
# then creates the release v<version> on main with gh, marked latest. The pack folder is only read.
# The update token is never printed: vimp-pack only says whether the launcher carries one.
param(
    [Parameter(Mandatory = $true)][string]$Pack,
    [Parameter(Mandatory = $true)][ValidatePattern('^[0-9A-Za-z][0-9A-Za-z.-]*$')][string]$Version,
    [string]$TokenFile = '',
    [string]$Launcher = '',
    [string[]]$Set = @(),
    [string]$Out = '',
    [string]$Repo = 'Geckomacabre/vimp',
    [string]$Notes = '',
    [switch]$NoUpload,
    [switch]$AllowAuditFindings
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$Pack = (Resolve-Path $Pack).Path
if (Get-Process larp -ErrorAction SilentlyContinue) { throw 'larp is running: no cargo builds while the game runs. Close it and start again.' }
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    $rustup = Join-Path $env:USERPROFILE '.cargo\bin'
    if (-not (Test-Path (Join-Path $rustup 'cargo.exe'))) { throw 'cargo not found: install Rust (rustup)' }
    $env:PATH = "$rustup;$env:PATH"
}

Push-Location $root
try {
    if ($TokenFile) {
        if ($Launcher) { throw 'use -TokenFile or -Launcher, not both' }
        $env:VIMP_UPDATE_TOKEN = (Get-Content -Raw $TokenFile).Trim()
        try { cargo build --release -p vimp-launcher --bin vimp-launcher } finally { Remove-Item env:VIMP_UPDATE_TOKEN }
        if ($LASTEXITCODE -ne 0) { throw 'the launcher did not build' }
        $Launcher = Join-Path $root 'target\release\vimp-launcher.exe'
    } elseif (-not $Launcher) {
        Remove-Item env:VIMP_UPDATE_TOKEN -ErrorAction SilentlyContinue
        # The token is read at compile time (option_env!): touch the file so a cached build with one is redone.
        (Get-Item (Join-Path $root 'crates\vimp-launcher\src\update.rs')).LastWriteTime = Get-Date
        cargo build --release -p vimp-launcher --bin vimp-launcher
        if ($LASTEXITCODE -ne 0) { throw 'the launcher did not build' }
        $Launcher = Join-Path $root 'target\release\vimp-launcher.exe'
    }
    cargo build --release -p vimp-launcher --bin vimp-pack
    if ($LASTEXITCODE -ne 0) { throw 'vimp-pack did not build' }
} finally { Pop-Location }

if (-not $Out) { $Out = Join-Path $root "dist\release-$Version" }
if (Test-Path $Out) { throw "$Out already exists: remove it or pass another -Out" }
$a = @('build', $Pack, '--version', $Version, '--out', $Out)
if ($Launcher) { $a += @('--set', "vimp-launcher.exe=$((Resolve-Path $Launcher).Path)") }
foreach ($s in ($Set | ForEach-Object { $_ -split ';' } | Where-Object { $_ })) { $a += @('--set', $s) }
if ($AllowAuditFindings) { $a += '--allow-findings' }
& (Join-Path $root 'target\release\vimp-pack.exe') @a
if ($LASTEXITCODE -ne 0) { throw 'vimp-pack failed (see above): nothing was published' }

$assets = @(Join-Path $Out 'manifest.json') + @(Get-ChildItem $Out -Filter 'pack-*.zip' | ForEach-Object FullName) + @(Join-Path $Out "VIMP-$Version.zip")
foreach ($f in $assets) { if (-not (Test-Path $f)) { throw "missing $f" } }
$tag = "v$Version"
if (-not $Notes) {
    $Notes = "VIMP pack $Version.`n`nPlayers with vimp-launcher get this update by themselves (only the parts that changed are downloaded). " +
        "New players: unpack VIMP-$Version.zip and start vimp-launcher.exe (or play.bat)."
}
$notesFile = Join-Path $Out 'release-notes.md'
Set-Content -Encoding utf8 $notesFile $Notes

$cmd = @('release', 'create', $tag, '--repo', $Repo, '--target', 'main', '--title', "VIMP $Version", '--notes-file', $notesFile, '--latest') + $assets
if ($NoUpload) {
    Write-Host "Built in $Out. Not uploaded (-NoUpload). To publish:"
    Write-Host ("  gh " + (($cmd | ForEach-Object { if ($_ -match '\s') { "`"$_`"" } else { $_ } }) -join ' '))
    exit 0
}
cmd /c "gh release view $tag --repo $Repo >nul 2>nul"
if ($LASTEXITCODE -eq 0) { throw "release $tag already exists in $Repo" }
gh @cmd
if ($LASTEXITCODE -ne 0) { throw 'gh release create failed' }
Write-Host "Published $tag to $Repo."
