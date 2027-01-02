# SPDX-FileCopyrightText: 2027 4rtofl
#
# SPDX-License-Identifier: MPL-2.0

# Runs check-windows.ps1, then, without a registration, check-windows-tools.ts (with -Tools) and check-direct-update.ts, on
# a runner as a new user without the rights of an administrator, in a home folder of its own, with the release in dist\release and the next version in
# dist\releases. The registration of the first is to a Gasho server that is not there. CI's job "install.ps1 (windows-x64)" runs it; the user lives as long as the runner.
param([switch]$Tools)
$ErrorActionPreference = 'Stop'
$from = (Get-Content -Raw dist\release\manifest.json | ConvertFrom-Json).version
$to = (Get-ChildItem dist\releases -Directory).Name
if (@($to).Count -ne 1) { throw "dist\releases has not one version: $to" }
# Where that user may read.
$shared = "$env:SystemDrive\gasho-check"
New-Item -ItemType Directory "$shared\releases", "$shared\scripts" | Out-Null
Copy-Item -Recurse dist\release "$shared\releases\$from"
Copy-Item -Recurse "dist\releases\$to" "$shared\releases\$to"
Copy-Item scripts\check-windows.ps1, scripts\serve-releases.ts, scripts\check-direct-update.ts, scripts\check-windows-tools.ts, scripts\direct-screen.ts "$shared\scripts"
Set-Content "$shared\run.ps1" @"
`$ErrorActionPreference = 'Stop'
# What the process that started this left is another user's.
foreach (`$v in 'USERPROFILE', 'HOME', 'LOCALAPPDATA', 'APPDATA', 'TEMP', 'TMP', 'HOMEPATH') { Remove-Item "Env:`$v" -ErrorAction SilentlyContinue }
`$home_ = [Environment]::GetFolderPath('UserProfile')
`$env:USERPROFILE = `$home_
`$env:LOCALAPPDATA = "`$home_\AppData\Local"
`$env:APPDATA = "`$home_\AppData\Roaming"
`$env:TEMP = `$env:TMP = "`$home_\AppData\Local\Temp"
Set-Variable HOME `$home_ -Force
if ((whoami /groups) -match 'S-1-5-32-544') { throw 'this user is an administrator' }
New-Item -ItemType Directory -Force "`$home_\.config\gasho", `$env:TEMP | Out-Null
Set-Content "`$home_\.config\gasho\daemon.json" '{"server":"http://127.0.0.1:9","machineId":"ci","token":"ci","name":"ci"}'
& '$shared\scripts\check-windows.ps1' '$shared\releases' '$from' '$to'
'=== the direct way, without a registration'
Remove-Item -Recurse -Force "`$home_\.config\gasho"
if ('$Tools' -eq 'True') {
    '=== the agents, Git and the GitHub CLI, from their makers'
    node '$shared\scripts\check-windows-tools.ts' '$shared\releases' '$from'
    if (`$LASTEXITCODE -ne 0) {
        Get-Content "`$env:LOCALAPPDATA\gasho\daemon\gasho-daemon.log" -Tail 120 -ErrorAction SilentlyContinue
        throw 'check-windows-tools.ts failed'
    }
    Remove-Item -Recurse -Force "`$home_\.config\gasho"
}
node '$shared\scripts\check-direct-update.ts' '$shared\releases' '$from' '$to'
if (`$LASTEXITCODE -ne 0) {
    Get-Content "`$env:LOCALAPPDATA\gasho\daemon\gasho-daemon.log" -Tail 120 -ErrorAction SilentlyContinue
    throw 'check-direct-update.ts failed'
}
"@
$password = ConvertTo-SecureString ('Aa1!' + [guid]::NewGuid().ToString('N')) -AsPlainText -Force
New-LocalUser -Name gasho-check -Password $password | Out-Null
$as = [pscredential]::new('gasho-check', $password)
# The output of another user's process is read from files: it has no console of this one's.
$out = "$env:RUNNER_TEMP\check.out"; $err = "$env:RUNNER_TEMP\check.err"
$p = Start-Process pwsh -Credential $as -LoadUserProfile -WorkingDirectory $shared -PassThru -RedirectStandardOutput $out -RedirectStandardError $err `
    -ArgumentList '-NoProfile', '-ExecutionPolicy', 'Bypass', '-Command', "& '$shared\run.ps1'; if (-not `$?) { exit 1 }"
$null = $p.Handle
# Before the time of CI's step is over, which would show nothing of what it said.
$minutes = if ($Tools) { 22 } else { 12 }
if (-not $p.WaitForExit($minutes * 60000)) { Stop-Process -Id $p.Id -Force; "it took more than $minutes minutes" }
Get-Content $out, $err -ErrorAction SilentlyContinue
if ($p.ExitCode -ne 0) { throw "the checks ended with $($p.ExitCode)" }
