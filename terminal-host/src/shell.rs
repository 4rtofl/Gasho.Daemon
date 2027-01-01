// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The shell that Claude Code runs a command of the user's settings with (the status line's).
use std::ffi::OsStr;
use std::process::Command;

/// `command` run by each shell that may be there, in the order Claude Code looks for them: bash, else sh.
#[cfg(unix)]
pub fn running(command: &OsStr) -> Vec<Command> {
    ["bash", "/bin/sh"]
        .map(|shell| {
            let mut c = Command::new(shell);
            c.arg("-c").arg(command);
            c
        })
        .into()
}

/// `command` run by each shell that may be there, in the order Claude Code looks for them: Git Bash, else PowerShell.
#[cfg(windows)]
pub fn running(command: &OsStr) -> Vec<Command> {
    let mut all = Vec::new();
    if let Some(bash) = gasho_os::process::git_bash() {
        let mut c = Command::new(bash);
        c.arg("-c").arg(command);
        all.push(c);
    }
    for shell in ["pwsh.exe", "powershell.exe"] {
        let mut c = Command::new(shell);
        c.args(["-NoProfile", "-NonInteractive", "-Command"]).arg(command);
        all.push(c);
    }
    all
}
