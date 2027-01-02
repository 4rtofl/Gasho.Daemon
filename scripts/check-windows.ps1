# SPDX-FileCopyrightText: 2027 4rtofl
#
# SPDX-License-Identifier: MPL-2.0

# Checks gasho-daemon on Windows as a working server has it, with the files of two releases: what check-install.sh,
# check-session.sh and check-update.sh check on macOS. CI runs it (.github/workflows/ci.yml, the job
# "install.ps1 (windows-x64)"); it installs into the folders, the registry and the PATH of the user who runs it. A runner
# cannot sign out and in again: what the sign-in starts is read from the registry, and started as it stands there.
#
#   1  install.ps1 with a tarball that does not match: it fails, and nothing is there
#   2  install.ps1: versions\<from>\, current, the PATH, what the sign-in starts; the service answers
#   3  everything of gasho-daemon ended, and the registry's command started: it answers again
#   4  a session of the mock Claude Code through the service, which goes on with the same gasho-terminal-host through 5-7
#   5  update to a release that does not match its manifest.json: 1, and nothing changes
#   6  update to <to>, which cannot start: 1, and <from> runs again
#   7  update to the latest (<to>): 0, confirmed
#   8  uninstall: refused while a session runs; then nothing is left but the registration and the mark of the machine
#   9  installed into a folder that holds other things (GASHO_DAEMON_HOME), and uninstalled: they are left
#
# The mark (%LOCALAPPDATA%\gasho\machine-mark), which gasho-senju and gasho-hub read too, stays the same from 2 to 8.
#
#   pwsh scripts/check-windows.ps1 <releases> <from> <to>
#
# <releases> holds <version>\ as for check-update.sh. A registration must be in ~\.config\gasho\daemon.json.
param([Parameter(Mandatory)][string]$Releases, [Parameter(Mandatory)][string]$From, [Parameter(Mandatory)][string]$To)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3

$state = Join-Path $HOME '.config\gasho'
$root = Join-Path $env:LOCALAPPDATA 'gasho\daemon'
$bin = Join-Path $root 'current\gasho-daemon.exe'
$log = Join-Path $root 'gasho-daemon.log'
$markFile = Join-Path $env:LOCALAPPDATA 'gasho\machine-mark'
$runKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$runName = 'GashoDaemon'

function Fail([string]$why) {
    foreach ($l in $log, (Join-Path $env:LOCALAPPDATA 'gasho\logs\gasho-daemon\*.jsonl')) {
        if (Test-Path $l) { Get-Content $l -Tail 80 | Write-Host }
    }
    throw "✗ $why"
}
function Wait-For([string]$what, [scriptblock]$is, [int]$seconds = 60) {
    $end = (Get-Date).AddSeconds($seconds)
    while (-not (& $is)) {
        if ((Get-Date) -gt $end) { Fail "waited $seconds s for $what" }
        Start-Sleep -Milliseconds 250
    }
}
function Processes { @(Get-CimInstance Win32_Process -Filter "Name like 'gasho-%'" | Where-Object ExecutablePath -Like "$root\*") }
function Current { Split-Path -Leaf ([string](Get-Item (Join-Path $root 'current')).Target) }
# A user who never signed in has no such key yet.
function Registered { if (Test-Path $runKey) { (Get-Item $runKey).GetValue($runName) } }
function OnPath { @([Environment]::GetEnvironmentVariable('Path', 'User') -split ';') -contains (Join-Path $root 'current') }
function Answers { & $bin session list *> $null; $LASTEXITCODE -eq 0 }
function Mark { if (Test-Path $markFile) { (Get-Content -Raw $markFile).Trim() } }
function Said { [string](& $bin version) }

if (-not (Test-Path (Join-Path $state 'daemon.json'))) { Fail "no registration in $state" }
if (Test-Path $root) { Fail "$root is there already: run this on a machine without gasho-daemon" }

$work = Join-Path ([IO.Path]::GetTempPath()) "gasho-check-$PID"
New-Item -ItemType Directory $work | Out-Null
$server = $null
try {
    Copy-Item -Recurse (Join-Path $Releases $From), (Join-Path $Releases $To) $work
    # 1.99.0: the second release, with a SHA-256 that does not match its tarball.
    $bad = '1.99.0'
    New-Item -ItemType Directory (Join-Path $work $bad) | Out-Null
    Copy-Item (Join-Path $Releases "$To\*.tar.gz") (Join-Path $work $bad)
    $manifest = Get-Content -Raw (Join-Path $Releases "$To\manifest.json")
    $manifest = $manifest.Replace("`"version`": `"$To`"", "`"version`": `"$bad`"") -replace '"sha256": "[0-9a-f]*"', "`"sha256`": `"$('0' * 64)`""
    Set-Content (Join-Path $work "$bad\manifest.json") $manifest

    $said = Join-Path $work 'server.log'
    $server = Start-Process node -ArgumentList "`"$PSScriptRoot\serve-releases.ts`"", "`"$work`"", '--latest', $To -RedirectStandardOutput $said -NoNewWindow -PassThru
    Wait-For 'serve-releases.ts' { (Test-Path $said) -and (Get-Content $said -TotalCount 1) }
    $base = Get-Content $said -TotalCount 1
    Add-Content (Join-Path $state 'daemon.env') "GASHO_DAEMON_RELEASES=$base", 'GASHO_DAEMON_PROBATION_MS=10000', 'GASHO_MOCK_AGENTS=1'

    # Windows PowerShell 5.1, which every Windows has.
    function Install([string]$script, [string]$releases) {
        $env:GASHO_DAEMON_RELEASES = $releases
        try { powershell.exe -NoProfile -ExecutionPolicy Bypass -File $script | Out-Host } finally { Remove-Item Env:GASHO_DAEMON_RELEASES }
        $LASTEXITCODE
    }

    '--- 1 a tarball that does not match'
    $script = Join-Path $work "$From\install.ps1"
    $other = Join-Path $work 'other'
    New-Item -ItemType Directory (Join-Path $other $From) | Out-Null
    Copy-Item (Join-Path $work "$To\*.tar.gz") (Join-Path $other $From)
    if ((Install $script "file:///$($other.Replace('\', '/'))") -eq 0) { Fail 'install.ps1 went on with a tarball that does not match' }
    if (Test-Path $root) { Fail "install.ps1 changed $root with a tarball that does not match" }
    if (Registered) { Fail 'install.ps1 registered a start with a tarball that does not match' }

    "--- 2 install $From"
    if ((Install $script $base) -ne 0) { Fail 'install.ps1 failed' }
    if ((Current) -ne $From) { Fail "current is $(Current), not $From" }
    foreach ($f in 'gasho-daemon.exe', 'gasho-terminal-host.exe', 'gasho-daemon-service.exe', 'claude-plugin\.claude-plugin\plugin.json') {
        if (-not (Test-Path (Join-Path $root "versions\$From\$f"))) { Fail "versions\$From\$f is not there" }
    }
    if (Get-ChildItem (Join-Path $root 'versions') -Filter '.*') { Fail 'something is left hidden in versions' }
    if ((Said) -ne $From) { Fail "gasho-daemon version says $(Said), not $From" }
    if (-not (OnPath)) { Fail "$root\current is not on the user's PATH" }
    $starts = Registered
    $want = "`"$root\current\gasho-daemon-service.exe`" `"$root\service.json`""
    if ($starts -ne $want) { Fail "the sign-in starts $starts, not $want" }
    Wait-For 'the service' { Answers }
    $mark = Mark
    if ($mark -cnotmatch '^[0-9a-f]{32}$') { Fail "$markFile holds no mark of the machine: $mark" }

    '--- 3 signed out and in again'
    Processes | ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
    Wait-For 'the end of gasho-daemon' { @(Processes).Count -eq 0 }
    if (Answers) { Fail 'something answers with every process of gasho-daemon ended' }
    (New-Object -ComObject WScript.Shell).Run($starts, 0, $false) | Out-Null
    Wait-For 'the service, from the command of the registry' { Answers }
    if ((Mark) -cne $mark) { Fail 'the mark of the machine changed with the sign-in' }

    '--- 4 a session'
    $folder = Join-Path $work '作業 フォルダー'
    New-Item -ItemType Directory $folder | Out-Null
    & $bin session launch --cwd $folder --name win --prompt hello
    if ($LASTEXITCODE -ne 0) { Fail 'session launch failed' }
    function Terminal { @(Processes | Where-Object Name -EQ 'gasho-terminal-host.exe') }
    Wait-For 'the terminal of the session' { @(Terminal).Count -eq 1 }
    $terminal = @(Terminal)[0].ProcessId
    function Goes-On {
        Wait-For 'the service' { Answers }
        if (-not (Get-Process -Id $terminal -ErrorAction SilentlyContinue)) { Fail 'the terminal of the session ended' }
        Wait-For 'the session' { (& $bin session list) -match "^win`t" }
    }
    Goes-On

    '--- 5 a release that does not match'
    & $bin update $bad
    if ($LASTEXITCODE -ne 1) { Fail "update $bad ended with $LASTEXITCODE, not 1" }
    if ((Current) -ne $From) { Fail 'current changed with a release that does not match' }
    if (Test-Path (Join-Path $root "versions\$bad")) { Fail "versions\$bad is there" }

    "--- 6 $To, which cannot start"
    # Another program takes the lock of the state folder as the running version leaves it, and keeps it until gasho-daemon
    # has gone back.
    $holder = Start-ThreadJob -ArgumentList (Join-Path $state 'daemon.lock'), (Join-Path $root 'current'), $From, $To {
        param($lock, $current, $from, $to)
        function Is($version) { (Split-Path -Leaf ([string](Get-Item $current).Target)) -eq $version }
        $end = (Get-Date).AddMinutes(4)
        $f = [IO.File]::Open($lock, 'Open', 'ReadWrite', 'ReadWrite, Delete')
        while ($true) {
            try { $f.Lock(0, 1); break } catch { if ((Get-Date) -gt $end) { throw 'never got the lock' }; Start-Sleep -Milliseconds 5 }
        }
        "held, with current at $((Get-Item $current).Target)"
        while (-not (Is $from) -and (Get-Date) -lt $end) { Start-Sleep -Milliseconds 100 }
        $f.Dispose()
    }
    & $bin update $To
    $code = $LASTEXITCODE
    Receive-Job -Wait -AutoRemoveJob $holder
    if ($code -ne 1) { Fail "update $To, which cannot start, ended with $code, not 1" }
    if ((Current) -ne $From) { Fail "current is $(Current), not $From again" }
    if (-not (Test-Path (Join-Path $root 'rollback.json'))) { Fail 'no rollback.json says that it went back' }
    Goes-On

    '--- 7 update to the latest'
    & $bin update
    if ($LASTEXITCODE -ne 0) { Fail "update to $To failed with $LASTEXITCODE" }
    if ((Current) -ne $To) { Fail "current is $(Current), not $To" }
    if ((Said) -ne $To) { Fail "gasho-daemon version says $(Said), not $To" }
    if (Test-Path (Join-Path $root 'trial.json')) { Fail "trial.json is left: $To is not confirmed" }
    if ((Registered) -ne $starts) { Fail 'what the sign-in starts changed with the update' }
    Goes-On
    if ((Mark) -cne $mark) { Fail 'the mark of the machine changed with an update' }

    '--- 8 uninstall'
    & $bin uninstall
    if ($LASTEXITCODE -eq 0) { Fail 'uninstall went on with a session running' }
    if (-not (Registered)) { Fail 'uninstall took the start away and refused' }
    & $bin session remove win
    if ($LASTEXITCODE -ne 0) { Fail 'session remove failed' }
    Wait-For 'the end of the terminal' { @(Terminal).Count -eq 0 }
    & $bin uninstall
    if ($LASTEXITCODE -ne 0) { Fail "uninstall ended with $LASTEXITCODE" }
    if (Registered) { Fail 'the sign-in still starts gasho-daemon' }
    if (OnPath) { Fail 'the PATH still has gasho-daemon' }
    if (@(Processes).Count) { Fail 'a process of gasho-daemon is left' }
    if (Test-Path $root) { Fail "$root is left: $((Get-ChildItem -Recurse -Name $root) -join ', ')" }
    if (-not (Test-Path (Join-Path $state 'daemon.json'))) { Fail 'the registration is gone' }
    if ((Mark) -cne $mark) { Fail 'uninstall took the mark of the machine, which is not of gasho-daemon alone' }

    '--- 9 a folder that holds other things'
    $root = Join-Path $work '道具 Tools'
    $bin = Join-Path $root 'current\gasho-daemon.exe'
    $log = Join-Path $root 'gasho-daemon.log'
    $theirs = 'notes.txt', 'mine\deep\keep.txt', 'versions\mine.txt'
    foreach ($f in $theirs) {
        New-Item -ItemType Directory -Force (Split-Path (Join-Path $root $f)) | Out-Null
        Set-Content (Join-Path $root $f) 'kept'
    }
    $env:GASHO_DAEMON_HOME = $root
    try {
        if ((Install $script $base) -ne 0) { Fail 'install.ps1 failed in a folder that holds other things' }
        Wait-For 'the service' { Answers }
        $told = @(& $bin uninstall)
        $code = $LASTEXITCODE
    }
    finally { Remove-Item Env:GASHO_DAEMON_HOME }
    $told | Out-Host
    if ($code -ne 0) { Fail "uninstall ended with $code in a folder that holds other things" }
    if (@(Processes).Count) { Fail 'a process of gasho-daemon is left' }
    if ((Registered) -or (OnPath)) { Fail 'the start or the PATH still has gasho-daemon' }
    foreach ($f in $theirs) {
        $path = Join-Path $root $f
        if (-not (Test-Path $path) -or (Get-Content $path) -ne 'kept') { Fail "uninstall took $f, which is not gasho-daemon's" }
    }
    $left = (Get-ChildItem -Recurse -File -Name $root | Sort-Object) -join ', '
    if ($left -ne (($theirs | Sort-Object) -join ', ')) { Fail "left in ${root}: $left" }
    if (-not ($told -match 'notes\.txt')) { Fail 'uninstall does not say what it left' }
    "✓ gasho-daemon ${From}: installed, started as the sign-in does, updated to $To and back, and taken away"
}
finally {
    if ($server) { Stop-Process -Id $server.Id -ErrorAction SilentlyContinue }
    Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
}
