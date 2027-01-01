# SPDX-FileCopyrightText: 2027 4rtofl
#
# SPDX-License-Identifier: MPL-2.0

# Installs gasho-daemon on a working server of Gasho that runs Windows, as install.sh does on macOS and Linux:
#
#   irm https://gasho.4rtofl.org/daemon/install.ps1 | iex
#   & ([scriptblock]::Create((irm https://gasho.4rtofl.org/daemon/install.ps1))) --server URL --code CODE [--name NAME] [--allow-http]
#   $env:GASHO_CODE = 'CODE'; & ([scriptblock]::Create((irm https://gasho.4rtofl.org/daemon/install.ps1))) --server URL
#
# It downloads the release for windows-x64 into a temporary folder, checks its SHA-256, unpacks it, and runs its
# "gasho-daemon install" with the arguments given here, which puts it in %LOCALAPPDATA%\gasho\daemon and keeps it running
# while the user is signed in (docs/windows.md). No right of an administrator's is needed. The release writes its version
# and the SHA-256 below (scripts/pack.ts). GASHO_DAEMON_RELEASES changes where it downloads from.
#
# It runs in Windows PowerShell 5.1 and in PowerShell 7, and uses curl.exe and tar.exe, which Windows comes with. It
# never says exit: that would close the window of whoever runs it with iex.
& {
    $ErrorActionPreference = 'Stop'
    $version = '@VERSION@'
    $want = '@SHA256_WINDOWS_X64@'

    if ($version.StartsWith('@')) { throw 'gasho-daemon install.ps1: this is the template; a release writes its version into it (scripts/pack.ts)' }
    $arch = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 } else { $env:PROCESSOR_ARCHITECTURE }
    if ($arch -ne 'AMD64') { throw "gasho-daemon install.ps1: gasho-daemon has no release for this machine (Windows $arch); it runs on Windows (x64)" }
    if (-not $want) { throw "gasho-daemon install.ps1: gasho-daemon $version has no release for windows-x64" }
    $system = Join-Path $env:SystemRoot 'System32'
    foreach ($tool in 'curl.exe', 'tar.exe') {
        if (-not (Test-Path (Join-Path $system $tool))) { throw "gasho-daemon install.ps1: $tool is not in $system (Windows 10 1803 or newer has it)" }
    }

    $releases = if ($env:GASHO_DAEMON_RELEASES) { $env:GASHO_DAEMON_RELEASES.TrimEnd('/') } else { 'https://gasho.4rtofl.org/daemon' }
    $file = 'gasho-daemon-windows-x64.tar.gz'
    $url = "$releases/$version/$file"
    $tmp = Join-Path ([IO.Path]::GetTempPath()) ('gasho-daemon.' + [guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory $tmp | Out-Null
    # The registration code of the environment is for gasho-daemon install below, not for what else is run here.
    $code = $env:GASHO_CODE
    $env:GASHO_CODE = $null
    try {
        Write-Host "downloading gasho-daemon $version for windows-x64 from $url"
        $tarball = Join-Path $tmp $file
        & (Join-Path $system 'curl.exe') -fsSL -o $tarball $url
        if ($LASTEXITCODE -ne 0) { throw "gasho-daemon install.ps1: could not download $url" }
        # Not Get-FileHash: Windows PowerShell does not find it when a program that PowerShell 7 started starts it, for it
        # is given the modules of PowerShell 7 (PSModulePath).
        $sha256 = [Security.Cryptography.SHA256]::Create()
        $stream = [IO.File]::OpenRead($tarball)
        try { $got = [BitConverter]::ToString($sha256.ComputeHash($stream)).Replace('-', '').ToLowerInvariant() } finally { $stream.Dispose() }
        if ($got -ne $want) { throw "gasho-daemon install.ps1: $file has SHA-256 $got, not ${want}: it is not the release of gasho-daemon $version, so nothing was changed" }
        Write-Host "checked its SHA-256 ($want)"
        $release = Join-Path $tmp 'release'
        New-Item -ItemType Directory $release | Out-Null
        & (Join-Path $system 'tar.exe') -xzf $tarball -C $release
        if ($LASTEXITCODE -ne 0) { throw "gasho-daemon install.ps1: could not unpack $file" }
        $program = Join-Path $release 'gasho-daemon.exe'
        if (-not (Test-Path $program)) { throw "gasho-daemon install.ps1: $file has no gasho-daemon.exe" }
        $env:GASHO_CODE = $code
        & $program install @args
        if ($LASTEXITCODE -ne 0) { throw "gasho-daemon install.ps1: gasho-daemon install ended with $LASTEXITCODE" }
    }
    finally {
        $env:GASHO_CODE = $code
        Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
    }
} @args
