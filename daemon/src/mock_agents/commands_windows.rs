// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The commands of the mocks on Windows: this program itself under the agent's name, with what it is to know in a file
// beside it. A batch file would do as the script of sh does, but cmd takes no argument with a line break in it.
use std::path::Path;

use serde_json::{Value, json};

use super::{DELAY_ENV, FOLDER_ENV, HOME_ENV, write_file};

/// Beside the commands: the variables they are started with.
const VARIABLES: &str = "mock-agents.json";

/// Puts the commands of `agents` into `bin`.
pub fn write(
    bin: &Path,
    agents: &[&str],
    program: &Path,
    home: &Path,
    folder: &str,
    delay: Option<&str>,
) -> Result<(), String> {
    let variables = json!({ HOME_ENV: home, FOLDER_ENV: folder, DELAY_ENV: delay });
    write_file(&bin.join(VARIABLES), &format!("{variables}\n"))?;
    for agent in agents {
        let file = bin.join(gasho_os::fs::program_file(agent));
        // One that runs still is left: it is of a start before, and cannot be replaced.
        let _ = std::fs::remove_file(&file);
        if file.exists() {
            continue;
        }
        std::fs::hard_link(program, &file)
            .or_else(|_| std::fs::copy(program, &file).map(drop))
            .map_err(|e| format!("{}: {e}", file.display()))?;
    }
    Ok(())
}

/// The arguments of this program (`mock-agent <agent> …`) when it was started as the command of a mock. Its variables
/// are set then: called before any thread is started.
pub fn args_as_command() -> Option<Vec<String>> {
    let program = std::env::current_exe().ok()?;
    let agent = program.file_stem()?.to_str()?.to_string();
    if agent == "gasho-daemon" {
        return None;
    }
    let text = std::fs::read_to_string(program.with_file_name(VARIABLES)).ok()?;
    let variables: Value = serde_json::from_str(&text).ok()?;
    for (name, value) in variables.as_object()? {
        if let Some(v) = value.as_str() {
            // SAFETY: no other thread runs yet.
            unsafe { std::env::set_var(name, v) };
        }
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    // Started by itself (the mock of Codex starts its app-server).
    if args.first().is_some_and(|a| a == "mock-agent") {
        return Some(args);
    }
    Some(["mock-agent".to_string(), agent].into_iter().chain(args).collect())
}
