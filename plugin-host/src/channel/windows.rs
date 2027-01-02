// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use std::io::IsTerminal;

/// Fails, saying why, when a person started this in a terminal: before anything is made or written there.
pub fn check() -> Result<(), String> {
    if std::io::stdin().is_terminal() || std::io::stdout().is_terminal() {
        return Err("gasho-hub starts gasho-plugin-host, with pipes as its standard input and output".into());
    }
    Ok(())
}

/// What gasho-hub says, and where it is answered.
pub fn open() -> Result<(tokio::io::Stdin, tokio::io::Stdout), String> {
    Ok((tokio::io::stdin(), tokio::io::stdout()))
}
