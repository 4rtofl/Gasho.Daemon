// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The UserPromptSubmit hook of the sessions gasho-daemon starts (`gasho-terminal-host prompt-hook <socket>`, with the
// message as JSON on stdin). It asks gasho-daemon's hook server on `socket` what is to be told to Claude with the
// message, and prints that, and nothing else of the reply: Claude Code tells Claude whatever this hook prints, and a
// decision to block would keep the message from it. It prints nothing when gasho-daemon is away or has nothing to
// tell.
use std::env;
use std::io::{self, Read, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::question_hook::ask;

/// How long the message waits for the answer, which gasho-daemon gives at once. Shorter than the hook's own timeout
/// (prompt_hooks in daemon/src/session_args.rs).
const WAIT: Duration = Duration::from_secs(5);

pub fn run(socket: String) {
    let mut input = Vec::new();
    let _ = io::stdin().read_to_end(&mut input);
    let secret = env::var("GASHO_STATUSLINE_SECRET").ok().filter(|s| !s.is_empty());
    let body = String::from_utf8_lossy(&input);
    let until = Instant::now() + WAIT;
    let reply = ask(Path::new(&socket), "/prompt", &body, secret.as_deref(), Some(until));
    if let Some(told) = reply.and_then(|r| told_in(&r)) {
        let mut out = io::stdout();
        let _ = out.write_all(told.to_string().as_bytes());
        let _ = out.flush();
    }
}

/// What Claude Code is given of `reply`: the text to tell Claude with the message (Daemon::told_with_prompt in
/// daemon/src/launch.rs). None when the reply has none.
fn told_in(reply: &[u8]) -> Option<Value> {
    let reply = serde_json::from_slice::<Value>(reply).ok()?;
    let output = reply.get("hookSpecificOutput")?;
    if output.get("hookEventName")? != "UserPromptSubmit" {
        return None;
    }
    let text = output.get("additionalContext")?.as_str()?;
    Some(json!({ "hookSpecificOutput": { "hookEventName": "UserPromptSubmit", "additionalContext": text } }))
}
