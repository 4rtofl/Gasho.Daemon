// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The commands of the mocks on macOS and Linux: a script of sh each.
use std::path::Path;

use super::{DELAY_ENV, FOLDER_ENV, HOME_ENV, write_file};

/// `s` in single quotes, for /bin/sh.
fn quoted(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// The command that runs the mock `agent` with this program, its folder, the sample folder `folder` and `delay`
/// (DELAY_ENV) set.
pub fn command_text(program: &Path, home: &Path, folder: &str, delay: Option<&str>, agent: &str) -> String {
    let delay = delay.map(|d| format!("export {DELAY_ENV}={}\n", quoted(d)));
    format!(
        "#!/bin/sh\n# Written by gasho-daemon for its mock agents (GASHO_MOCK_AGENTS); written again at each start.\n{HOME_ENV}={}\n{FOLDER_ENV}={}\nexport {HOME_ENV} {FOLDER_ENV}\n{}exec {} mock-agent {agent} \"$@\"\n",
        quoted(&home.to_string_lossy()),
        quoted(folder),
        delay.unwrap_or_default(),
        quoted(&program.to_string_lossy())
    )
}

/// Writes the commands of `agents` into `bin`.
pub fn write(
    bin: &Path,
    agents: &[&str],
    program: &Path,
    home: &Path,
    folder: &str,
    delay: Option<&str>,
) -> Result<(), String> {
    for agent in agents {
        let file = bin.join(agent);
        write_file(&file, &command_text(program, home, folder, delay, agent))?;
        gasho_os::fs::make_program(&file).map_err(|e| format!("{}: {e}", file.display()))?;
    }
    Ok(())
}

/// The arguments of this program when it was started as the command of a mock: a script gives them as they are.
pub fn args_as_command() -> Option<Vec<String>> {
    None
}
