// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The PreToolUse hook of the sessions gasho-daemon starts, in Rust: what worktree-guard-hook.ts in
// 4rtofl/Gasho.Legacy's apps/daemon/src does, without starting Node.js at every call of the Agent tool
// (`gasho-terminal-host worktree-guard-hook`, with the call as JSON on stdin). It prints a denial for a subagent in a
// worktree and for EnterWorktree, and nothing for the rest; a payload it cannot read is let through. The words are
// those of guardReply in agent-worktrees.ts: the tests compare the two.
use std::io::{self, Read, Write};

use serde_json::{Value, json};

const INSTEAD: &str = concat!(
    "worktree を作り、その中に Gasho のセッションを `gasho-daemon session launch` で起動して、そのセッションに指示する。",
    "手順はスキル gasho:launch-gasho-session にある（git worktree add で worktree を作り、",
    "`gasho-daemon session launch --cwd <worktree> --name <名前> --trust --prompt-file <指示文>` で起動して指示文を送る）。",
);

pub fn run() {
    let mut input = Vec::new();
    let _ = io::stdin().read_to_end(&mut input);
    if let Some(reply) = reply(&input) {
        let _ = writeln!(io::stdout(), "{reply}");
    }
}

fn reply(input: &[u8]) -> Option<Value> {
    let p: Value = serde_json::from_slice(input).ok()?;
    let tool = p["tool_name"].as_str()?;
    let what = match tool {
        "EnterWorktree" => tool.to_string(),
        "Agent" | "Task" if p["tool_input"]["isolation"] == "worktree" => format!("{tool} の isolation: \"worktree\""),
        _ => return None,
    };
    Some(json!({
        "hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": "deny",
            "permissionDecisionReason": format!(
                "Gasho のセッションでは {what} を使わない（worktree の中にセッションができず、Gasho の画面から作業を見守れないため）。代わりに、{INSTEAD}worktree を使わない Subagent はそのまま使ってよい。"
            ),
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pre(tool_name: &str, tool_input: Value) -> Vec<u8> {
        json!({ "hook_event_name": "PreToolUse", "session_id": "s", "tool_name": tool_name, "tool_input": tool_input })
            .to_string()
            .into_bytes()
    }

    // agent-worktrees.test.ts:16
    #[test]
    fn a_subagent_in_a_worktree_and_enter_worktree_are_stopped_with_the_way_to_do_it_instead() {
        for payload in [
            pre("Agent", json!({ "prompt": "do it", "isolation": "worktree" })),
            pre("Task", json!({ "isolation": "worktree" })),
            pre("EnterWorktree", json!({})),
        ] {
            let r = reply(&payload).unwrap();
            let out = &r["hookSpecificOutput"];
            assert_eq!(out["hookEventName"], "PreToolUse");
            assert_eq!(out["permissionDecision"], "deny");
            let reason = out["permissionDecisionReason"].as_str().unwrap();
            assert!(reason.contains("gasho-daemon session launch"), "{reason}");
            assert!(reason.contains("gasho:launch-gasho-session"), "{reason}");
        }
    }

    // agent-worktrees.test.ts:27
    #[test]
    fn subagents_without_a_worktree_other_tools_and_what_cannot_be_read_are_let_through() {
        for payload in [
            pre("Agent", json!({ "prompt": "look", "subagent_type": "Explore" })),
            pre("Agent", json!({ "isolation": "remote" })),
            pre("Bash", json!({ "command": "git worktree add ../x" })),
            pre("ExitWorktree", json!({})),
            b"{}".to_vec(),
            b"null".to_vec(),
            b"\"text\"".to_vec(),
            b"text".to_vec(),
        ] {
            assert_eq!(reply(&payload), None, "{}", String::from_utf8_lossy(&payload));
        }
    }
}
