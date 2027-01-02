// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// gasho-daemon-service <root>\service.json: what Windows starts when the user signs in (docs/windows.md). It runs
// gasho-daemon as the file says, and again when it ends but by being told to, as systemd and launchd do elsewhere. A
// Windows service would do so too, but only an administrator can set one up, and it would not run as the user.
//
// It is a program of its own for having no console: gasho-daemon, which has one, would show an empty window at each
// sign-in. It knows nothing of versions: the file names gasho-daemon by `current`.
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
mod windows;

fn main() -> std::process::ExitCode {
    #[cfg(windows)]
    return windows::main();
    #[cfg(not(windows))]
    {
        eprintln!("gasho-daemon-service is for Windows; systemd or launchd keeps gasho-daemon running here");
        std::process::ExitCode::FAILURE
    }
}
