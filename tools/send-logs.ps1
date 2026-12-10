# Packs vimp's logs into one ZIP for a bug report, with addresses, join codes, passwords and personal
# paths taken out.
#
#   powershell -ExecutionPolicy Bypass -File tools\send-logs.ps1 [-Pack <pack folder>] [-Out <zip>] [-Days 7] [-Open]
#   (Send-Logs.bat in the pack runs it with -Open: the ZIP is shown in Explorer when done.)
#   powershell -ExecutionPolicy Bypass -File tools\send-logs.ps1 -SelfTest
#
# Takes from the pack (the folder with home\ and shvi\; by default the one this script is in, or above it):
#   home\logs\*.log and vimp-capture-*.txt (bug-report captures) from the last -Days days,
#   shvi\scripts\vimp.ini, shvi\scripts\vimp-server\server.cfg and *.log there, and the names of any
#   vimp-*-check.tmp crash markers (a marker left behind means that check stopped the game),
#   and SYSTEM.txt: Windows version, CPU, RAM, the page file and how much memory Windows allows in
#   all (the commit limit), the graphics card(s) and driver, the displays and the pack drive's free space.
# Every text file is copied with these replaced:
#   IPv4 and IPv6 addresses (not 127.0.0.1 / 0.0.0.0)   -> <ip>
#   address codes (XXXXX-XXXXX) and room codes            -> <code>
#   password / token / licence key / secret settings      -> <removed>
#   the pack's folder                                     -> <pack>
#   C:\Users\<name>, your user and computer name          -> <user>, <pc>
# Crash dumps (.dmp) are not taken: they are memory and cannot be cleaned. Nothing is sent anywhere: the
# ZIP is written (to the Desktop by default) for you to look at and pass on.
param(
    [string]$Pack = '',
    [string]$Out = '',
    [ValidateRange(1, 60)][int]$Days = 7,
    [switch]$Open,
    [switch]$SelfTest
)
$ErrorActionPreference = 'Stop'

function Protect-Text {
    param([string]$Text, [string]$PackDir = '')
    if ([string]::IsNullOrEmpty($Text)) { return $Text }
    $t = $Text
    # The pack folder, either slash, any case.
    if ($PackDir) {
        foreach ($p in @($PackDir.TrimEnd('\', '/'), $PackDir.TrimEnd('\', '/').Replace('\', '/'))) {
            if ($p.Length -ge 4) { $t = [regex]::Replace($t, [regex]::Escape($p), '<pack>', 'IgnoreCase') }
        }
    }
    # The user's own folder (whole, so a name with a space goes too), other user folders, then the
    # user and computer names wherever they stand alone.
    if ($env:USERPROFILE -and $env:USERPROFILE.Length -ge 6) {
        foreach ($p in @($env:USERPROFILE, $env:USERPROFILE.Replace('\', '/'))) { $t = [regex]::Replace($t, [regex]::Escape($p), 'C:\Users\<user>', 'IgnoreCase') }
    }
    $t = [regex]::Replace($t, '(?i)\b([A-Z]:[\\/]+(?:Users|Documents and Settings)[\\/]+)[^\\/\r\n"'' <>|]+', '$1<user>')
    foreach ($pair in @(@($env:USERNAME, '<user>'), @($env:COMPUTERNAME, '<pc>'))) {
        $name = $pair[0]
        if ($name -and $name.Length -ge 3) { $t = [regex]::Replace($t, '(?i)(?<![\w])' + [regex]::Escape($name) + '(?![\w])', $pair[1]) }
    }
    # Secret settings: vimp.ini (key = value) and server.cfg (set key "value", key "value").
    $t = [regex]::Replace($t, '(?im)^(\s*(?:set[sa]?\s+)?[\w.]*(?:password|token|licen[cs]e_?key|secret)[\w.]*\s*(?:=|\s)\s*).+$', '$1<removed>')
    # Listing keys wherever they appear (they start vimp_).
    $t = [regex]::Replace($t, '\bvimp_[A-Za-z0-9_-]{8,}', '<removed>')
    # IPv4 (not a version number such as "version 1.2.0.0", "v1.2.3.4" or ".NET 1.0.0.0").
    $t = [regex]::Replace($t, '(?<!(?:(?i)\b(?:version|ver|v)|\.(?i:net))\s?)(?<![\d.])(?:25[0-5]|2[0-4]\d|1\d\d|[1-9]?\d)(?:\.(?:25[0-5]|2[0-4]\d|1\d\d|[1-9]?\d)){3}(?![\d.])', {
            param($m)
            if ($m.Value -eq '127.0.0.1' -or $m.Value -eq '0.0.0.0') { $m.Value } else { '<ip>' }
        })
    # IPv6: a run of hex groups with "::" or at least five colons (clock times have two).
    $t = [regex]::Replace($t, '(?<![\w:])(?:[0-9A-Fa-f]{0,4}:){2,7}[0-9A-Fa-f]{0,4}(?![\w:])', {
            param($m)
            $v = $m.Value
            $colons = ($v.ToCharArray() | Where-Object { $_ -eq ':' }).Count
            if (($v.Contains('::') -and $v -ne '::') -or $colons -ge 5) { '<ip>' } else { $v }
        })
    # Address codes (ten Crockford base32 characters as XXXXX-XXXXX) and room codes (six, after "room").
    $t = [regex]::Replace($t, '(?i)(?<![\w-])[0-9A-HJKMNP-TV-Z]{5}-[0-9A-HJKMNP-TV-Z]{5}(?![\w-])', '<code>')
    $t = [regex]::Replace($t, '(?i)\b(room|rv lookup|code)([\s:="'']+)[0-9A-HJKMNP-TV-Z]{6}\b', '$1$2<code>')
    return $t
}

# What the PC is: no names, serials or addresses (the report still goes through Protect-Text).
function Get-SystemReport {
    param([string]$PackDir)
    $o = New-Object System.Collections.Generic.List[string]
    $try = { param($label, $block) try { & $block } catch { $o.Add("${label}: (could not read: $($_.Exception.Message))") } }
    & $try 'Windows' {
        $os = Get-CimInstance Win32_OperatingSystem
        $o.Add("Windows: $($os.Caption) $($os.Version) build $($os.BuildNumber)")
        $o.Add(('RAM: {0:N1} GB in all, {1:N1} GB free now' -f ($os.TotalVisibleMemorySize / 1MB), ($os.FreePhysicalMemory / 1MB)))
        $o.Add(('Memory Windows allows in all (commit limit, RAM + page file): {0:N1} GB, {1:N1} GB of it free now' -f ($os.TotalVirtualMemorySize / 1MB), ($os.FreeVirtualMemory / 1MB)))
    }
    & $try 'CPU' { foreach ($c in Get-CimInstance Win32_Processor) { $o.Add("CPU: $($c.Name.Trim()) ($($c.NumberOfCores) cores, $($c.NumberOfLogicalProcessors) threads)") } }
    & $try 'Page file' {
        $auto = (Get-CimInstance Win32_ComputerSystem).AutomaticManagedPagefile
        $o.Add("Page file managed by Windows: $auto")
        foreach ($p in Get-CimInstance Win32_PageFileUsage) { $o.Add(('Page file {0}: {1:N1} GB now, peak use {2:N1} GB' -f $p.Name, ($p.AllocatedBaseSize / 1KB), ($p.PeakUsage / 1KB))) }
        foreach ($p in Get-CimInstance Win32_PageFileSetting) { $o.Add(('Page file setting {0}: start {1} MB, max {2} MB (0 = Windows decides)' -f $p.Name, $p.InitialSize, $p.MaximumSize)) }
    }
    & $try 'Graphics' {
        foreach ($g in Get-CimInstance Win32_VideoController) { $o.Add("Graphics: $($g.Name), driver version $($g.DriverVersion) ($($g.DriverDate)), $($g.CurrentHorizontalResolution)x$($g.CurrentVerticalResolution) @ $($g.CurrentRefreshRate) Hz") }
        $smi = Join-Path $env:SystemRoot 'System32\nvidia-smi.exe'
        if (Test-Path $smi) {
            $q = & $smi --query-gpu=name,driver_version,memory.total,memory.used,pcie.link.gen.current,pcie.link.width.current --format=csv,noheader 2>$null
            foreach ($l in $q) { $o.Add("NVIDIA: $l (name, driver, card memory, used now, PCIe gen, lanes)") }
        }
    }
    & $try 'Pack drive' {
        $root = [IO.Path]::GetPathRoot($PackDir)
        $d = New-Object IO.DriveInfo $root
        $o.Add(('Pack drive {0}: {1:N0} GB free of {2:N0} GB ({3})' -f $root, ($d.AvailableFreeSpace / 1GB), ($d.TotalSize / 1GB), $d.DriveFormat))
    }
    & $try 'Folder' { $o.Add("Pack folder name: $(Split-Path -Leaf $PackDir)") }
    return ($o -join "`r`n") + "`r`n"
}

if ($SelfTest) {
    $pk = 'D:\Games\My Pack'
    $cases = @(
        @('connected to 203.0.113.5:30120 (ping 40)', 'connected to <ip>:30120 (ping 40)'),
        @('bind 0.0.0.0 and 127.0.0.1 stay', 'bind 0.0.0.0 and 127.0.0.1 stay'),
        @('peer [2001:db8::1]:30120 and fe80::1', 'peer [<ip>]:30120 and <ip>'),
        @('12:05:07 vimp: tick', '12:05:07 vimp: tick'),
        @('join code 7Q2KF-0AB3C now', 'join code <code> now'),
        @('looking up room K3P9XZ...', 'looking up room <code>...'),
        @('LookingUp { code: "K3P9XZ", since_ms: 5 }', 'LookingUp { code: "<code>", since_ms: 5 }'),
        @('password = hunter2', 'password = <removed>'),
        @('rcon_password "abc def"', 'rcon_password <removed>'),
        @('set sv_licenseKey "x123"', 'set sv_licenseKey <removed>'),
        @('sv_licenseKey "vimp_abc"', 'sv_licenseKey <removed>'),
        @('license_key = vimp_0123456789abcdef', 'license_key = <removed>'),
        @('sv_password "letmein"', 'sv_password <removed>'),
        @('master: listed with key vimp_0123456789abcdef ok', 'master: listed with key <removed> ok'),
        @(($env:USERPROFILE + '\Desktop\x.zip'), 'C:\Users\<user>\Desktop\x.zip'),
        @('settings D:\Games\My Pack\shvi\scripts\vimp.ini', 'settings <pack>\shvi\scripts\vimp.ini'),
        @('log C:\Users\you\AppData\x.log', 'log C:\Users\<user>\AppData\x.log'),
        @('weapon 0x1b06d571 at (1.50, 2.00, 3.00)', 'weapon 0x1b06d571 at (1.50, 2.00, 3.00)'),
        @('vimp 0.1.0 (protocol 14)', 'vimp 0.1.0 (protocol 14)'),
        @('Script Hook VI .NET 1.0.2.1 and v1.2.3.4, peer 198.51.100.7', 'Script Hook VI .NET 1.0.2.1 and v1.2.3.4, peer <ip>'),
        @('connecting to server 203.0.113.9:30120', 'connecting to server <ip>:30120'),
        @('recv 198.51.100.2 srv 192.0.2.7 dev 203.0.113.4', 'recv <ip> srv <ip> dev <ip>')
    )
    $failed = 0
    foreach ($c in $cases) {
        $got = Protect-Text -Text $c[0] -PackDir $pk
        if ($got -ne $c[1]) { Write-Host "FAIL: '$($c[0])' -> '$got' (want '$($c[1])')"; $failed++ }
    }
    if ($failed) { Write-Host "$failed of $($cases.Count) failed"; exit 1 }
    Write-Host "self-test: $($cases.Count) cases ok"
    exit 0
}

# The pack: given, or the folder with home\logs at or above this script.
if (-not $Pack) {
    $d = Split-Path -Parent $MyInvocation.MyCommand.Path
    while ($d -and -not (Test-Path (Join-Path $d 'home\logs'))) { $d = Split-Path -Parent $d }
    if (-not $d) { throw 'No pack folder found above this script: give -Pack <the folder with home and shvi>' }
    $Pack = $d
}
$Pack = (Resolve-Path $Pack).Path.TrimEnd('\')
if (-not $Out) {
    $stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
    $Out = Join-Path ([Environment]::GetFolderPath('Desktop')) "vimp-logs-$stamp.zip"
}

$since = (Get-Date).AddDays(-$Days)
$files = @()
$logs = Join-Path $Pack 'home\logs'
if (Test-Path $logs) {
    $files += Get-ChildItem $logs -File | Where-Object { ($_.Extension -eq '.log' -or $_.Name -like 'vimp-capture-*.txt') -and $_.LastWriteTime -ge $since }
}
$scripts = Join-Path $Pack 'shvi\scripts'
foreach ($f in @('vimp.ini', 'vimp-server\server.cfg')) {
    $p = Join-Path $scripts $f
    if (Test-Path $p) { $files += Get-Item $p }
}
if (Test-Path (Join-Path $scripts 'vimp-server')) {
    $files += Get-ChildItem (Join-Path $scripts 'vimp-server') -File -Filter '*.log' | Where-Object { $_.LastWriteTime -ge $since }
}
$markers = @()
if (Test-Path $scripts) { $markers = @(Get-ChildItem $scripts -File -Filter 'vimp-*-check.tmp' | ForEach-Object { $_.Name }) }
if (-not $files) { throw "Nothing to send: no logs from the last $Days days under $Pack" }

$stage = Join-Path ([IO.Path]::GetTempPath()) ("vimp-logs-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $stage | Out-Null
try {
    $utf8 = New-Object System.Text.UTF8Encoding($false)
    $listed = @()
    foreach ($f in $files) {
        $rel = $f.FullName.Substring($Pack.Length).TrimStart('\')
        $dest = Join-Path $stage $rel
        New-Item -ItemType Directory -Force -Path (Split-Path -Parent $dest) | Out-Null
        $text = [IO.File]::ReadAllText($f.FullName)
        [IO.File]::WriteAllText($dest, (Protect-Text -Text $text -PackDir $Pack), $utf8)
        $listed += "$rel ($([math]::Round($f.Length / 1KB, 1)) KB, $($f.LastWriteTime.ToString('yyyy-MM-dd HH:mm')))"
    }
    $about = @(
        ('vimp logs for a bug report, made by tools\send-logs.ps1 on ' + (Get-Date -Format 'yyyy-MM-dd HH:mm')),
        'Addresses, join and room codes, passwords and personal paths are replaced by <ip>, <code>, <removed>, <pack>, <user>, <pc>.',
        '',
        'Files:'
    ) + ($listed | ForEach-Object { "  $_" })
    if ($markers) { $about += @('', 'Crash markers left (that check stopped the game last time):') + ($markers | ForEach-Object { "  $_" }) }
    [IO.File]::WriteAllText((Join-Path $stage 'SYSTEM.txt'), (Protect-Text -Text (Get-SystemReport -PackDir $Pack) -PackDir $Pack), $utf8)
    [IO.File]::WriteAllText((Join-Path $stage 'ABOUT.txt'), ($about -join "`r`n") + "`r`n", $utf8)
    if (Test-Path $Out) { Remove-Item $Out -Force }
    Compress-Archive -Path (Join-Path $stage '*') -DestinationPath $Out
} finally {
    Remove-Item -Recurse -Force $stage -ErrorAction SilentlyContinue
}
Write-Host "Wrote $Out ($($files.Count) files). Look inside before passing it on."
if ($Open) { Start-Process explorer.exe "/select,`"$Out`"" }
