// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What a session is told first when it goes on with the work of another one with the orchestration tools
// (4rtofl/Gasho.Daemon#512). One that stopped at its usage limit can write no summary any more: this is made of what
// gasho-daemon has of it, its conversation and its subtasks.
use gasho_protocol::{OrchestrationLimit, TranscriptBlock, TranscriptEntry};
use gasho_wasm_host::core::Message;
use serde_json::Value;

use super::limits::reason_of;
use crate::util::js_len;

/// How much is told of each part, in UTF-16 units: with what Gasho says around them, less than an input may have
/// (launch::MAX_INPUT).
const GOAL: usize = 5_000;
const STEPS: usize = 2_500;
const SUBTASKS: usize = 3_000;
const SAID: usize = 7_500;
/// …and of one of the messages said last.
const MESSAGE: usize = 2_000;

/// A subtask, as the new session is told of it.
pub struct Given {
    pub id: String,
    pub name: String,
    /// Its agent and model.
    pub on: String,
    pub state: String,
    pub branch: Option<String>,
}

/// What is known of the work of the session `name`.
pub struct Story {
    pub name: String,
    /// Why another goes on with it.
    pub limit: OrchestrationLimit,
    /// The person's first message.
    pub goal: Option<String>,
    /// The input of its last set_steps.
    pub steps: Option<Value>,
    pub subtasks: Vec<Given>,
    /// What was said last, the oldest first.
    pub said: Vec<Message>,
}

/// The input of the last set_steps in `entries` that was taken. The entries have an input as the screen shows it: one
/// too long for that is cut, and left out here.
pub fn last_steps(entries: &[TranscriptEntry]) -> Option<Value> {
    entries.iter().rev().flat_map(|e| e.blocks.iter().rev()).find_map(|b| {
        let TranscriptBlock::ToolUse { name, input, .. } = b else {
            return None;
        };
        if !matches!(name.as_str(), "mcp__gasho__set_steps" | "mcp_gasho_set_steps") {
            return None;
        }
        let input = serde_json::from_str(input).ok()?;
        crate::steps::check(&input).is_ok().then_some(input)
    })
}

/// The start of `text` that fits in `max` UTF-16 units.
fn head(text: &str, max: usize) -> String {
    if js_len(text) <= max {
        return text.to_string();
    }
    let mut units = 0;
    let fits = |c: &char| {
        units += c.len_utf16();
        units <= max
    };
    let head: String = text.chars().take_while(fits).collect();
    format!("{head}…（長いので、ここから先は省いています）")
}

/// The end of `text` that fits in `max` UTF-16 units.
fn tail(text: &str, max: usize) -> String {
    if js_len(text) <= max {
        return text.to_string();
    }
    let mut units = 0;
    let fits = |c: &char| {
        units += c.len_utf16();
        units <= max
    };
    let mut tail: Vec<char> = text.chars().rev().take_while(fits).collect();
    tail.reverse();
    format!(
        "（長いので、前を省いています）…{}",
        tail.into_iter().collect::<String>()
    )
}

impl Story {
    /// The message. It starts with neither "!" nor "/", which an agent may take for a command.
    pub fn told(&self) -> String {
        let none = |what: &str| format!("（{what}）");
        let goal = self.goal.as_deref().map(|g| head(g, GOAL));
        format!(
            "Gasho からの引き継ぎです。このフォルダーで作業していたセッション「{}」は、利用枠のために交代し（{}）、利用者が、あなたを新しい司令塔に選びました。下の記録を読んで、残りの作業を続けてください。\n\n記録は、前のセッションの会話から Gasho が作ったもので、長い所は省いてあります。前のセッションの変更は、このフォルダーに残っています。今の状態（git status・git log など）と合わせて確かめ、終わっている作業はやり直さないでください。前のセッションが利用者の答えを待っていたときは、その問いを利用者に伝えてください。\n\n## 当初の目的（利用者のはじめの指示）\n\n{}\n\n## 工程\n\n{}\n\n## 任せてあるサブタスク\n\n{}\n\n## 直近のやりとり（古い順）\n\n{}",
            self.name,
            reason_of(&self.limit),
            goal.unwrap_or_else(|| none("記録がありません")),
            self.steps().unwrap_or_else(|| none("記録がありません")),
            self.subtasks().unwrap_or_else(|| none("ありません")),
            self.said().unwrap_or_else(|| none("記録がありません")),
        )
    }

    fn steps(&self) -> Option<String> {
        let line = |step: &Value| {
            let state = match step["status"].as_str() {
                Some("completed") => "終わった",
                Some("in_progress") => "作業中",
                _ => "これから",
            };
            format!("- {state}：{}", step["title"].as_str().unwrap_or_default().trim())
        };
        let lines: Vec<String> = self.steps.as_ref()?["steps"].as_array()?.iter().map(line).collect();
        Some(head(&lines.join("\n"), STEPS))
    }

    fn subtasks(&self) -> Option<String> {
        if self.subtasks.is_empty() {
            return None;
        }
        let line = |s: &Given| {
            let branch = s.branch.as_ref().map(|b| format!("。ブランチ {b}")).unwrap_or_default();
            format!("- 「{}」（{}）：{}{branch}。ID {}", s.name, s.on, s.state, s.id)
        };
        // The newest are told first of all, and those that do not fit are the oldest.
        let mut lines: Vec<String> = Vec::new();
        let mut units = 0;
        for l in self.subtasks.iter().rev().map(line) {
            units += js_len(&l) + 1;
            if units > SUBTASKS && !lines.is_empty() {
                break;
            }
            lines.push(head(&l, SUBTASKS));
        }
        let left = self.subtasks.len() - lines.len();
        if left > 0 {
            lines.push(format!("- ほか {left} 件"));
        }
        Some(format!(
            "{}\n\nこれらは、あなたが任せたものとして引き継いであります。結果は orchestration_collect で受け取り、同じ作業を任せ直さないでください。",
            lines.join("\n")
        ))
    }

    fn said(&self) -> Option<String> {
        let mut parts: Vec<String> = Vec::new();
        let mut units = 0;
        for m in self.said.iter().rev() {
            // What a reply comes to is at its end.
            let part = if m.role == "user" {
                format!("### 利用者\n\n{}", head(&m.text, MESSAGE))
            } else {
                format!("### 前のセッション\n\n{}", tail(&m.text, MESSAGE))
            };
            units += js_len(&part) + 2;
            if units > SAID {
                break;
            }
            parts.push(part);
        }
        parts.reverse();
        (!parts.is_empty()).then(|| parts.join("\n\n"))
    }
}

#[cfg(test)]
mod tests;
