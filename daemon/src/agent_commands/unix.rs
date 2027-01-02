// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use serde_json::{Value, json};

use crate::session_args::command_of;

/// The hook that runs `words`, for `timeout` seconds at most.
pub fn hook(words: &[String], timeout: u64) -> Value {
    json!({ "type": "command", "command": command_of(words), "timeout": timeout })
}

/// The hook that runs `words`, and denies what it was asked about when they fail.
pub fn hook_or_denied(words: &[String], timeout: u64) -> Value {
    json!({ "type": "command", "command": format!("{} || exit 2", command_of(words)), "timeout": timeout })
}

/// The command of a status line that runs `words`.
pub fn status_line(words: &[String]) -> String {
    command_of(words)
}

/// The program that the hook `h` runs with the words `tail` after it; None when it runs something else.
pub fn program_before(h: &Value, tail: &[String]) -> Option<String> {
    let command = h.get("command").and_then(Value::as_str)?;
    let word = command.strip_suffix(&format!(" {}", command_of(tail)))?;
    Some(unquote(word.trim()))
}

/// A word as shell_quote wrote it ('…', a ' in it as '\''), else as it is.
fn unquote(word: &str) -> String {
    match word.strip_prefix('\'').and_then(|w| w.strip_suffix('\'')) {
        Some(inner) => inner.replace("'\\''", "'"),
        None => word.to_string(),
    }
}
