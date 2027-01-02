// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The turns of a conversation, for the session screen that shows a turn at a time (Gasho.Hub's docs/session-paging.md): one
// instruction of the person's, and what came of it until the next. They are found as the transcript is read, entry by
// entry (TranscriptTail), so that the screen lists them all without loading the whole conversation.
use gasho_protocol::{Int, TranscriptBlock, TranscriptEntry, TranscriptEntryRole, TranscriptTurn};

use crate::js;
use crate::util::js_len;

/// How much of an instruction, and of the first sentence of a reply, a turn holds: enough for a line of the list.
const PROMPT_CHARS: usize = 300;
const ANSWER_CHARS: usize = 120;

/// The slash commands Gasho types just before an instruction that switches the model, the effort level or fast mode:
/// their notes begin the turn of the instruction that follows, not one of their own.
const SWITCHES: [&str; 3] = ["/model", "/effort", "/fast"];

/// The turns of a conversation, oldest first.
#[derive(Debug, Default)]
pub struct Turns {
    list: Vec<TranscriptTurn>,
    /// Where the notes of a switch begin, while neither a reply nor an instruction has come after them.
    switch_at: Option<i64>,
}

enum Instruction {
    /// Begins a turn, with the instruction as the list shows it.
    Prompt(String),
    /// A switch's note: the next instruction's turn begins here.
    Switch,
}

impl Turns {
    pub fn list(&self) -> &[TranscriptTurn] {
        &self.list
    }

    /// Takes the entry at `index` of the conversation; whether it begins a turn. `command`: the entry is a slash
    /// command's own record (its note); Claude Code's other notes, such as that remote control is on, begin none.
    pub fn take(&mut self, e: &TranscriptEntry, index: i64, command: bool) -> bool {
        if e.is_sidechain == Some(true) {
            return false;
        }
        match instruction(e, command) {
            Some(Instruction::Prompt(prompt)) => {
                let index = self.switch_at.take().unwrap_or(index);
                self.list.push(TranscriptTurn {
                    index: Int(index),
                    uuid: e.uuid.clone(),
                    ts: e.ts.clone(),
                    prompt,
                    end_ts: e.ts.clone(),
                    answer: None,
                    title: None,
                });
                return true;
            }
            Some(Instruction::Switch) => {
                self.switch_at.get_or_insert(index);
            }
            None if e.role == TranscriptEntryRole::Assistant => self.switch_at = None,
            None => {}
        }
        // The notes of a switch wait to see whose they are.
        if let Some(last) = self.list.last_mut().filter(|_| self.switch_at.is_none()) {
            if e.ts.is_some() {
                last.end_ts = e.ts.clone();
            }
            if e.role == TranscriptEntryRole::Assistant
                && let Some(answer) = reply_text(e).as_deref().and_then(first_sentence)
            {
                last.answer = Some(answer);
            }
        }
        false
    }
}

/// The turns of a conversation that gasho-daemon holds whole (Codex's and Antigravity's sessions), oldest first. Such a
/// conversation has no record of a slash command's own: "/compact" of Codex's is a compaction, more of the turn before.
pub fn turns_of(entries: &[TranscriptEntry]) -> Vec<TranscriptTurn> {
    let mut turns = Turns::default();
    for (i, e) in entries.iter().enumerate() {
        turns.take(e, i as i64, false);
    }
    turns.list
}

/// The turns that the entries just added began, among the turns of the conversation they were added to.
pub fn begun_by(turns: &[TranscriptTurn], added: &[TranscriptEntry]) -> Vec<TranscriptTurn> {
    turns
        .iter()
        .filter(|t| added.iter().any(|e| e.uuid == t.uuid))
        .cloned()
        .collect()
}

/// What an entry is as an instruction: the person's message (not one Claude took in during its work, which is more of
/// the same turn), a shell command, or a slash command's note.
fn instruction(e: &TranscriptEntry, command: bool) -> Option<Instruction> {
    if e.compaction.is_some() || e.interrupted == Some(true) {
        return None;
    }
    let texts: Vec<&str> = e
        .blocks
        .iter()
        .filter_map(|b| match b {
            TranscriptBlock::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    let text = js::trim(&texts.join("\n")).to_string();
    match e.role {
        TranscriptEntryRole::User => {
            let image = e.blocks.iter().any(|b| matches!(b, TranscriptBlock::Image));
            if e.queued == Some(true)
                || (text.is_empty() && !image)
                || text.starts_with("<bash-stdout>")
                || text.starts_with("<bash-stderr>")
            {
                return None;
            }
            if let Some(command) = text.strip_prefix("<bash-input>") {
                let command = command.strip_suffix("</bash-input>").unwrap_or(command);
                return Some(Instruction::Prompt(head(
                    &format!("!{}", js::trim(command)),
                    PROMPT_CHARS,
                )));
            }
            Some(Instruction::Prompt(head(&text, PROMPT_CHARS)))
        }
        TranscriptEntryRole::System if command && texts.len() == 1 && text.starts_with('/') => {
            let name = text.split(char::is_whitespace).next().unwrap_or("");
            if SWITCHES.contains(&name) {
                Some(Instruction::Switch)
            } else {
                Some(Instruction::Prompt(head(&text, PROMPT_CHARS)))
            }
        }
        _ => None,
    }
}

/// The text of a reply: its last text block (one before it led to the tools that followed).
pub fn reply_text(e: &TranscriptEntry) -> Option<String> {
    e.blocks.iter().rev().find_map(|b| match b {
        TranscriptBlock::Text { text, .. } if !js::trim(text).is_empty() => Some(text.clone()),
        _ => None,
    })
}

/// The first sentence of a text: its first line that says something, without the marks of a heading or a list, up to
/// the end of its first sentence.
pub fn first_sentence(text: &str) -> Option<String> {
    let line = text
        .lines()
        .map(|l| js::trim(l.trim_start_matches(['#', '>', '-', '*', ' ', '\t'])))
        .find(|l| !l.is_empty() && !l.starts_with("```"))?;
    let mut end = line.len();
    for (i, c) in line.char_indices() {
        let next = line[i + c.len_utf8()..].chars().next();
        if matches!(c, '。' | '！' | '？') || (matches!(c, '.' | '!' | '?') && next.is_none_or(char::is_whitespace))
        {
            end = i + c.len_utf8();
            break;
        }
    }
    Some(head(&line[..end], ANSWER_CHARS))
}

/// The first `max` characters (UTF-16 units, as the screen counts) of a text, with "…" when it goes on.
pub fn head(s: &str, max: usize) -> String {
    if js_len(s) <= max {
        return s.to_string();
    }
    let units: Vec<u16> = s.encode_utf16().take(max).collect();
    format!("{}…", String::from_utf16_lossy(&units))
}

#[cfg(test)]
mod tests {
    use gasho_protocol::{TranscriptBlock, TranscriptEntry, TranscriptEntryCompaction, TranscriptEntryRole};

    use super::{Turns, begun_by, first_sentence, turns_of};

    fn entry(uuid: &str, role: TranscriptEntryRole, text: &str) -> TranscriptEntry {
        TranscriptEntry {
            uuid: uuid.into(),
            ts: Some(format!("2026-12-10T10:{uuid:0>2}:00Z")),
            role,
            blocks: vec![TranscriptBlock::Text {
                cards: None,
                html: None,
                text: text.into(),
            }],
            is_sidechain: Some(false),
            compaction: None,
            interrupted: None,
            queued: None,
            stop_blocked: None,
        }
    }
    fn user(uuid: &str, text: &str) -> TranscriptEntry {
        entry(uuid, TranscriptEntryRole::User, text)
    }
    fn reply(uuid: &str, text: &str) -> TranscriptEntry {
        entry(uuid, TranscriptEntryRole::Assistant, text)
    }
    fn note(uuid: &str, text: &str) -> TranscriptEntry {
        entry(uuid, TranscriptEntryRole::System, text)
    }
    fn results(uuid: &str) -> TranscriptEntry {
        TranscriptEntry {
            blocks: vec![TranscriptBlock::ToolResult {
                tool_use_id: Some("t".into()),
                content: "ok".into(),
                is_error: false,
            }],
            ..user(uuid, "")
        }
    }
    /// `commands`: the entries that are slash commands' own records.
    fn read(entries: &[TranscriptEntry], commands: &[&str]) -> Turns {
        let mut turns = Turns::default();
        for (i, e) in entries.iter().enumerate() {
            turns.take(e, i as i64, commands.contains(&e.uuid.as_str()));
        }
        turns
    }
    fn shape(turns: &Turns) -> Vec<(i64, String, String)> {
        turns
            .list()
            .iter()
            .map(|t| (t.index.0, t.prompt.clone(), t.answer.clone().unwrap_or_default()))
            .collect()
    }

    #[test]
    fn a_turn_begins_at_each_instruction_and_holds_what_came_of_it_until_the_next() {
        let mut queued = user("5", "PR の本文も直して");
        queued.queued = Some(true);
        let mut compacted = note("10", "Conversation compacted");
        compacted.compaction = Some(TranscriptEntryCompaction::Mark);
        let mut interrupted = user("11", "[Request interrupted by user]");
        interrupted.interrupted = Some(true);
        let mut side = user("12", "a subagent's prompt");
        side.is_sidechain = Some(true);
        let turns = read(
            &[
                note("0", "Claude Code の注記"),
                user("1", "  直して  "),
                reply("2", "直します。まず読みます"),
                results("3"),
                reply("4", "## 直しました。\n\n- 1 つめ"),
                // Taken in during the work: more of the same turn.
                queued,
                reply("6", "PR の本文も直しました！続けて"),
                // A switch typed with an instruction begins that instruction's turn, its notes included.
                note("7", "/model opus"),
                note("8", "Set model to Opus 5.5"),
                user("9", "見直して"),
                compacted,
                interrupted,
                side,
                // A slash command and a shell command are turns of their own; what the shell printed is not.
                note("13", "/compact"),
                user("14", "<bash-input>git status</bash-input>"),
                user(
                    "15",
                    "<bash-stdout>On branch main</bash-stdout><bash-stderr></bash-stderr>",
                ),
                // A note of Claude Code's own that reads like a command.
                note("16", "/remote-control is active · Continue here"),
            ],
            &["7", "13"],
        );
        assert_eq!(
            shape(&turns),
            [
                (1, "直して".into(), "PR の本文も直しました！".into()),
                (7, "見直して".into(), String::new()),
                (13, "/compact".into(), String::new()),
                (14, "!git status".into(), String::new()),
            ]
        );
        let first = &turns.list()[0];
        assert_eq!(
            (first.uuid.as_str(), first.end_ts.as_deref()),
            ("1", Some("2026-12-10T10:06:00Z"))
        );
        assert_eq!(turns.list()[1].uuid, "9");
    }

    #[test]
    fn a_switch_that_a_reply_follows_begins_no_turn() {
        // /model typed alone: its notes stay in the turn before, and the next instruction begins at itself.
        let turns = read(
            &[
                user("1", "a"),
                reply("2", "b"),
                note("3", "/effort high"),
                reply("4", "c"),
                user("5", "d"),
            ],
            &["3"],
        );
        assert_eq!(shape(&turns).iter().map(|t| t.0).collect::<Vec<_>>(), [0, 4]);
    }

    #[test]
    fn fast_mode_typed_before_an_instruction_begins_that_instructions_turn() {
        // Gasho types /fast on (and /model before it) right before the text: one turn, from the first switch.
        let turns = read(
            &[
                user("1", "a"),
                reply("2", "b"),
                note("3", "/model opus"),
                note("4", "Set model to Opus 5.5 for this session only"),
                note("5", "/fast on"),
                note("6", "Fast mode ON"),
                user("7", "急いで直して"),
                reply("8", "直します"),
            ],
            &["3", "5"],
        );
        assert_eq!(
            shape(&turns),
            [
                (0, "a".into(), "b".into()),
                (2, "急いで直して".into(), "直します".into())
            ]
        );
        assert_eq!(turns.list()[1].uuid, "7");
    }

    #[test]
    fn a_conversation_held_whole_has_its_turns_and_the_entries_added_tell_which_began() {
        let mut queued = user("3", "テストも");
        queued.queued = Some(true);
        let entries = [
            user("1", "直して"),
            reply("2", "直します。"),
            // Sent while the agent worked: more of the same turn.
            queued,
            results("4"),
            user("5", "<bash-input>ls</bash-input>"),
            user("6", "<bash-stdout>a</bash-stdout><bash-stderr></bash-stderr>"),
            user("7", "見直して"),
            reply("8", "見直しました。"),
        ];
        let turns = turns_of(&entries);
        assert_eq!(
            turns
                .iter()
                .map(|t| (t.index.0, t.prompt.as_str(), t.answer.as_deref()))
                .collect::<Vec<_>>(),
            [
                (0, "直して", Some("直します。")),
                (4, "!ls", None),
                (6, "見直して", Some("見直しました。"))
            ]
        );
        let began = begun_by(&turns, &entries[6..]);
        assert_eq!(began.iter().map(|t| t.uuid.as_str()).collect::<Vec<_>>(), ["7"]);
        assert!(begun_by(&turns, &entries[1..4]).is_empty());
    }

    #[test]
    fn the_first_sentence_of_a_reply_is_its_first_line_that_says_something_up_to_its_end() {
        assert_eq!(first_sentence("\n## 見出しです\n本文").as_deref(), Some("見出しです"));
        assert_eq!(first_sentence("Done. Next, the tests").as_deref(), Some("Done."));
        assert_eq!(first_sentence("v1.2 is out").as_deref(), Some("v1.2 is out"));
        assert_eq!(first_sentence("```\ncode\n```\nあと").as_deref(), Some("code"));
        assert_eq!(first_sentence("  \n "), None);
        let long = "あ".repeat(200);
        assert_eq!(first_sentence(&long).map(|s| s.chars().count()), Some(121));
    }
}
