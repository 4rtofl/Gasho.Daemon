// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// More of Claude Code's screen (the screen readers of managed.ts that 4rtofl/Gasho.Daemon#15 needs): the permission
// dialog's choices and text, the list of background tasks (/tasks) and the footer item that opens it, the line that
// says Claude waits for its subagents, the effort level in the /model picker and its output, and the name taken from
// the conversation's title. screen.rs has the prompt box and what starting and typing need.
use std::sync::LazyLock;

use gasho_protocol::{BackgroundTaskKind, EffortLevel, SessionModel};
use regex::Regex;

use crate::js;
use crate::managed::MAX_SESSION_NAME;
use crate::screen::{Screen, bottom_lines, picker_lines, prompt_box, prompt_box_at_bottom, screen_lines, squeeze};
use crate::util::js_len;

macro_rules! regex {
    ($s:expr) => {{
        static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new($s).expect("a valid pattern"));
        &*RE
    }};
}

/// One choice of a dialog: "❯ 1. Yes" (the cursor is on it), "  2. No".
#[derive(Clone, Debug, PartialEq)]
pub struct DialogOption {
    pub n: usize,
    pub label: String,
    pub selected: bool,
}

/// Claude Code's permission dialog for a tool, whatever it asks ("Do you want to proceed?" for a command, "Do you want
/// to make this edit to …?", "Do you want to allow Claude to fetch this content?"): its numbered choices at the bottom
/// of the screen, the first "Yes" and another "No…", one of them under the cursor. None when the bottom of the screen
/// shows no such choices, or the prompt box is there.
pub fn permission_dialog(screen: &str) -> Option<Vec<DialogOption>> {
    dialog_choices(screen).map(|(options, _)| options)
}

/// permission_dialog's choices, and where the first is among the screen's non-empty lines.
fn dialog_choices(screen: &str) -> Option<(Vec<DialogOption>, usize)> {
    let lines = screen_lines(screen);
    if prompt_box_at_bottom(&lines) {
        return None;
    }
    let all: Vec<&str> = lines.into_iter().filter(|l| !l.is_empty()).collect();
    let mut options: Vec<DialogOption> = Vec::new();
    let mut first = 0;
    for (i, line) in all.iter().enumerate().skip(all.len().saturating_sub(15)) {
        let Some(m) = regex!(r"^\s*(❯)?\s*(\d+)\.\s+(\S.*)$").captures(line) else {
            continue;
        };
        let Ok(n) = m[2].parse::<usize>() else { continue };
        let option = DialogOption {
            n,
            label: js::trim(&m[3]).to_string(),
            selected: m.get(1).is_some(),
        };
        // A choice that wraps goes on without a number; numbers that start again from 1 are another list.
        if n == 1 {
            options = vec![option];
            first = i;
        } else if n == options.len() + 1 {
            options.push(option);
        }
    }
    if options.first().map(|o| o.label.as_str()) != Some("Yes")
        || !options[1..].iter().any(|o| regex!(r"^No\b").is_match(&o.label))
        || options.iter().filter(|o| o.selected).count() != 1
    {
        return None;
    }
    Some((options, first))
}

/// What a permission dialog shows above its choices (see permission_dialog_text).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DialogText {
    /// Its non-empty lines, from below the rule drawn above it down to the question.
    pub lines: Vec<String>,
    /// Whether that rule is on the screen: a dialog taller than the screen has its top cut off.
    pub top: bool,
}

/// What Claude Code's permission dialog shows above its choices (the tool, the command or the file, the question), to
/// tell which call it is about. None when no permission dialog is open.
pub fn permission_dialog_text(screen: &str) -> Option<DialogText> {
    let (_, first) = dialog_choices(screen)?;
    let above: Vec<&str> = screen_lines(screen)
        .into_iter()
        .filter(|l| !l.is_empty())
        .take(first)
        .collect();
    // The rule between the conversation and the dialog.
    let rule = above.iter().rposition(|l| regex!(r"^─{8,}$").is_match(l));
    Some(DialogText {
        lines: above[rule.map_or(0, |r| r + 1)..]
            .iter()
            .map(|l| l.to_string())
            .collect(),
        top: rule.is_some(),
    })
}

/// Whether Claude's turn has ended and Claude waits for subagents or workflows running in the background: Claude
/// Code's line above the prompt box then says "✻ Waiting for 1 background agent to finish". Claude Code still reports
/// the session as busy then, but Esc stops nothing.
pub fn waiting_for_background(screen: &str) -> bool {
    let lines = screen_lines(screen);
    let Some((top, _, _)) = prompt_box(&lines) else {
        return false;
    };
    regex!(r"\bWaiting for \d+ background \w+").is_match(&squeeze(&lines[top.saturating_sub(6)..top].join(" ")))
}

/// Whether Claude Code waits for its usage limit to be reset and goes on by itself then: the lines at the bottom of its
/// screen say so, and that Esc cancels it (code.claude.com/docs/en/interactive-mode, "Wait for a usage limit to
/// reset").
pub fn waits_for_reset(screen: &str) -> bool {
    let last = squeeze(&bottom_lines(screen, 8).join(" "));
    regex!(r"\bContinuing (?:automatically at|shortly)\b.*\besc to cancel\b").is_match(&last)
}

/// Whether the item for the background tasks in the footer under the prompt box ("1 shell", "2 local agents") has the
/// keys: ↓ from the prompt box gives it to it, and Claude Code then draws it in reverse video. Enter then opens the list
/// of background tasks. When only subagents run, ↓ selects the row of agents under the footer instead, which is not
/// this.
pub fn tasks_item_focused(s: &Screen) -> bool {
    let lines = screen_lines(&s.plain);
    let Some((_, bottom, _)) = prompt_box(&lines) else {
        return false;
    };
    if s.reversed.is_empty() {
        return false;
    }
    let reversed: Vec<&str> = s.reversed.split('\n').collect();
    let footer = reversed
        .get(bottom + 1..(bottom + 3).min(reversed.len()))
        .unwrap_or_default()
        .join(" ");
    regex!(r"(?i)\b\d+ [a-z]").is_match(&squeeze(&footer))
}

/// Whether ↓ from the prompt box gave the keys to the row of subagents under the footer ("❯ ● main", shown while
/// subagents run) instead of the item for the background tasks; ↑ gives them back to the prompt box.
pub fn agent_row_focused(screen: &str) -> bool {
    let lines = screen_lines(screen);
    prompt_box(&lines).is_some_and(|(_, bottom, _)| {
        lines[bottom + 1..]
            .iter()
            .any(|l| regex!(r"^\s*❯\s*[●◯○◉]\s").is_match(l))
    })
}

/// A row of Claude Code's list of background tasks (/tasks).
#[derive(Clone, Debug, PartialEq)]
pub struct TaskRow {
    /// What the row shows of the task (a shell's command, a subagent's description), cut with "…" to fit.
    pub label: String,
    /// The word after it: "running", "done", …
    pub state: String,
    /// The row has the cursor (❯).
    pub selected: bool,
    /// The group it is listed in ("Shells", "Local agents", "Completed", …), or for a list of one group, what its
    /// summary says ("1 active shell").
    pub group: String,
}

/// Claude Code's list of background tasks, or its view of one task (shown at once when /tasks finds only one; ← goes
/// back to the list from it). `cursor_away`: the cursor is on a row that is no task ("Earlier in this session").
#[derive(Clone, Debug, PartialEq)]
pub enum TasksDialog {
    List {
        summary: String,
        rows: Vec<TaskRow>,
        cursor_away: bool,
    },
    Details,
}

/// The states of a row whose task has ended.
const ENDED_STATES: [&str; 8] = [
    "done",
    "completed",
    "failed",
    "error",
    "stopped",
    "killed",
    "cancelled",
    "canceled",
];

/// Claude Code's list of background tasks (or the view of one), when it is at the bottom of the screen. The list's
/// hints end in "Esc to close" ("esc to close" in 2.1.345); what comes before changes with the version and with the row
/// the cursor is on, so only that end is looked for, under the list's heading ("Background") right below the top edge
/// of its panel ("▔▔▔…" in 2.1.331, "───…" in 2.1.325). One task's view ends in "← to go back · … to close".
pub fn tasks_dialog(screen: &str) -> Option<TasksDialog> {
    let lines = screen_lines(screen);
    let mut end = lines.len();
    while end > 0 && lines[end - 1].is_empty() {
        end -= 1;
    }
    let tail = squeeze(&lines[end.saturating_sub(3)..end].join(" "));
    if regex!(r"← to go back\b.*\bto close\b").is_match(&tail) {
        return Some(TasksDialog::Details);
    }
    if !regex!(r"(?i)\bEsc to close$").is_match(&tail) {
        return None;
    }
    // The list runs from its heading ("Background"), right under the top edge of its panel, down to the hints.
    let top = lines[..end].iter().rposition(|l| js::trim(l) == "Background")?;
    if top < 1 || !regex!(r"^\s*(▔{10,}|─{10,})\s*$").is_match(lines[top - 1]) {
        return None;
    }
    let body: Vec<&str> = lines[top + 1..end].iter().copied().filter(|l| !l.is_empty()).collect();
    let first = body.first().map_or("", |l| js::trim(l));
    // The list's summary under its heading ("1 active shell · 1 active agent", "1 shell", "No tasks currently
    // running"); 2.1.331 leaves it out once nothing runs.
    let summary = if regex!(r"^(\d+ |No tasks\b)").is_match(first) {
        first.to_string()
    } else {
        String::new()
    };
    let mut rows = Vec::new();
    let mut group = summary.clone();
    let mut cursor_away = false;
    for line in &body[usize::from(!summary.is_empty())..] {
        // "❯ ● sleep 900          running", "✔ slow helper   done · Haiku 5.5": a status mark, the label, then its
        // state.
        if let Some(row) = regex!(r"^\s*(❯\s*)?[●◯○◉◎✔✓✗✘×■◆⏺]\s+(.+?)\s{2,}([a-z]+)\b").captures(line)
        {
            rows.push(TaskRow {
                label: js::trim(&row[2]).to_string(),
                state: row[3].to_string(),
                selected: row.get(1).is_some(),
                group: group.clone(),
            });
            continue;
        }
        if line.contains("Earlier in this session") {
            // Rows under it (when it is opened) are tasks of earlier, ended ones.
            group = "Earlier in this session".into();
            if regex!(r"^\s*❯").is_match(line) {
                cursor_away = true;
            }
            continue;
        }
        // "Shells (2)", "Local agents (1)", "Completed (1)" (2.1.325), "Background agents", "Completed" (2.1.331).
        if let Some(heading) = regex!(r"^\s*([A-Z][A-Za-z ]*?)(?: \(\d+\))?\s*$").captures(line) {
            group = heading[1].to_string();
        }
    }
    Some(TasksDialog::List {
        summary,
        rows,
        cursor_away,
    })
}

/// Whether a row of the list is a task that still runs (and can be stopped).
pub fn task_row_active(row: &TaskRow) -> bool {
    !ENDED_STATES.contains(&row.state.as_str())
        && !regex!(r"^(Completed|Earlier in this session)$").is_match(&row.group)
}

/// What kind of task a row of the list is, by its group's heading (or the list's summary): None when it does not say.
pub fn task_row_kind(row: &TaskRow) -> Option<BackgroundTaskKind> {
    let g = &row.group;
    if regex!(r"(?i)shell").is_match(g) {
        Some(BackgroundTaskKind::Shell)
    } else if regex!(r"(?i)monitor").is_match(g) {
        Some(BackgroundTaskKind::Monitor)
    } else if regex!(r"(?i)workflow").is_match(g) {
        Some(BackgroundTaskKind::Workflow)
    } else if regex!(r"(?i)agent|team").is_match(g) {
        Some(BackgroundTaskKind::Agent)
    } else {
        None
    }
}

/// Whether a row of the list shows a task: its label is one of `texts` (the task's command, its title), or the start
/// of one when the list cut it ("…"). Spaces and line breaks count as one space.
pub fn task_row_shows(row: &TaskRow, texts: &[Option<&str>]) -> bool {
    let norm = |t: &str| js::trim(&squeeze(t)).to_string();
    let label = norm(&row.label);
    let cut = label.ends_with('…');
    let head = if cut {
        js::trim_end(label.trim_end_matches('…')).to_string()
    } else {
        label.clone()
    };
    if head.is_empty() {
        return false;
    }
    texts.iter().flatten().any(|t| {
        let t = norm(t);
        if cut { t.starts_with(&head) } else { t == head }
    })
}

/// The effort levels, lowest first, as the /model picker steps through them.
pub const EFFORT_LEVELS: [EffortLevel; 5] = [
    EffortLevel::Low,
    EffortLevel::Medium,
    EffortLevel::High,
    EffortLevel::Xhigh,
    EffortLevel::Max,
];

/// The effort level the /model picker shows ("◐ Medium effort (default) ←/→ to adjust").
pub fn picker_effort(screen: &str) -> Option<EffortLevel> {
    for line in picker_lines(screen).unwrap_or_default() {
        if let Some(m) = regex!(r"(?i)\b(low|medium|high|xhigh|max) effort\b").captures(line) {
            return serde_json::from_value(serde_json::Value::String(m[1].to_lowercase())).ok();
        }
    }
    None
}

/// Which picker line stands for one of the picker's five models by its alias ("Default (recommended)", "Opus 5.5",
/// …). None of them stands for another of Claude Code's models (picker_option).
pub fn picker_matches(label: &str, model: &SessionModel) -> bool {
    let Some(word) = crate::model_catalog::alias(model) else {
        return false;
    };
    let lower = label.to_lowercase();
    lower.starts_with(word) && !lower[word.len()..].starts_with(|c: char| js::is_word(c))
}

/// The option of the /model picker that stands for a model: one of the five by its alias, another of Claude Code's
/// (4rtofl/Gasho.Epic#1159) by the name the account's list (`catalog`) gives its value ("Mythos 5.2"), whatever its
/// family. A label with more after the name ("Opus 4.6 (1M context)") is taken only when no label is the name alone.
/// None when it is not shown (it may be among the other models "More models" opens), or the list does not have it.
pub fn picker_option(
    options: &[crate::screen::PickerOption],
    model: &SessionModel,
    catalog: Option<&[gasho_protocol::CatalogModel]>,
) -> Option<usize> {
    if crate::model_catalog::alias(model).is_some() {
        return options.iter().position(|o| picker_matches(&o.label, model));
    }
    let name = catalog?
        .iter()
        .find(|m| m.value == model.as_str())?
        .display_name
        .to_lowercase();
    let label = |o: &crate::screen::PickerOption| o.label.trim().to_lowercase();
    options.iter().position(|o| label(o) == name).or_else(|| {
        options
            .iter()
            .position(|o| crate::transcript::base_model(&label(o)) == name)
    })
}

/// Whether the output of the latest /model on the screen says the model was switched for this session only.
pub fn switched_for_session(screen: &str) -> bool {
    let flat = squeeze(screen);
    flat.rfind("❯ /model")
        .is_some_and(|i| flat[i..].contains("for this session only"))
}

/// The name a session takes from Claude Code's title of its conversation (autoName): one line, clipped to the length
/// a name may have, without cutting a character in half. None when nothing is left.
pub fn title_name(title: &str) -> Option<String> {
    let line: String = {
        let mut out = String::new();
        let mut blank = false;
        for c in title.chars() {
            if c.is_control() || js::is_space(c) {
                if !blank {
                    out.push(' ');
                }
                blank = true;
            } else {
                out.push(c);
                blank = false;
            }
        }
        out
    };
    let mut name = String::new();
    for c in js::trim(&line).chars() {
        if js_len(&name) + c.len_utf16() > MAX_SESSION_NAME {
            break;
        }
        name.push(c);
    }
    let name = js::trim_end(&name);
    (!name.is_empty()).then(|| name.to_string())
}

#[cfg(test)]
pub(crate) mod tests;
