// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Reading Claude Code's screen in a session's terminal (the screen readers of managed.ts): the prompt box, what is
// typed in it, and the pickers, questions and dialogs that take the keys from it. Only what starting sessions and
// typing into them needs (4rtofl/Gasho.Daemon#4); switching models, the permission dialogs' text and the list of
// background tasks are read further in dialogs.rs (#15).
use std::sync::LazyLock;

use gasho_protocol::EffortLevel;
use regex::Regex;

use crate::util::js_len;

fn re(s: &str) -> Regex {
    Regex::new(s).expect("a valid pattern")
}

macro_rules! regex {
    ($s:expr) => {{
        static RE: LazyLock<Regex> = LazyLock::new(|| re($s));
        &*RE
    }};
}

/// Claude Code's question whether to trust a folder, as words (TRUST_PROMPT_RE).
pub fn trust_prompt_re() -> &'static Regex {
    regex!(r"(?i)trust this (?:folder|repository)|Quick safety check")
}

/// A permission dialog's question (PERMISSION_PROMPT_RE).
pub fn permission_prompt_re() -> &'static Regex {
    regex!(r"Do you want to proceed\?")
}

/// A screen of a session's terminal, read from its dump (see `read_screen`). `plain` has every character. `typed`
/// leaves out what is drawn dim (SGR 2): in the prompt box, that is Claude Code's suggestion for the next message and
/// its placeholder, which nobody typed. Unless the terminal's own cursor is used, Claude Code draws its cursor on the
/// first character of these in reverse video (SGR 7) instead of dim; a single reversed character followed by dim text
/// is left out too. Both keep every line break, so their lines match. `reversed` keeps only what is drawn in reverse
/// video (the rest is spaces), with the same lines; empty for a screen read from plain text.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Screen {
    pub plain: String,
    pub typed: String,
    pub reversed: String,
}

/// Reads the dump of a terminal's screen (the terminal host's `screen`, or zellij's `dump-screen --ansi`, which mark
/// dim and reverse video the same way).
pub fn read_screen(ansi: &str) -> Screen {
    // CSI (with SGR as the "m" case), OSC, character set selection, and the other two-character escapes.
    let escape = regex!(r"\x1b(?:\[([0-?]*)[ -/]*([@-~])|\][^\x07\x1b]*(?:\x07|\x1b\\)|[()*+][ -~]|[ -~])");
    let mut plain = String::new();
    let mut typed = String::new();
    let mut reversed = String::new();
    let mut dim = false;
    let mut inverse = false;
    // A reversed character held back until it is known whether dim text follows it (then it is Claude Code's cursor).
    let mut cursor = String::new();
    let mut text = |s: &str, dim: bool, inverse: bool, plain: &mut String, typed: &mut String| {
        if s.is_empty() {
            return;
        }
        plain.push_str(s);
        if inverse {
            reversed.push_str(s);
        } else {
            reversed.extend(s.chars().map(|c| if c == '\n' { c } else { ' ' }));
        }
        if dim {
            typed.extend(s.chars().filter(|c| *c == '\n'));
            cursor.clear();
        } else if inverse && s.chars().count() == 1 && s != "\n" {
            typed.push_str(&cursor);
            cursor = s.to_string();
        } else {
            typed.push_str(&cursor);
            typed.push_str(s);
            cursor.clear();
        }
    };
    let mut at = 0;
    for m in escape.captures_iter(ansi) {
        let whole = m.get(0).expect("the match");
        text(&ansi[at..whole.start()], dim, inverse, &mut plain, &mut typed);
        at = whole.end();
        if m.get(2).map(|g| g.as_str()) != Some("m") {
            continue;
        }
        let params_text = m.get(1).map_or("", |g| g.as_str());
        let params_text = if params_text.is_empty() { "0" } else { params_text };
        let params: Vec<&str> = params_text.split(';').collect();
        let mut i = 0;
        while i < params.len() {
            let mut parts = params[i].split(':');
            let code = parts.next().unwrap_or("");
            let has_sub = parts.next().is_some();
            // Number("") is 0; anything that is no number is NaN, which is none of the codes below.
            let n: Option<u32> = if code.is_empty() { Some(0) } else { code.parse().ok() };
            match n {
                // 38, 48 and 58 set a colour; the numbers after them are its value, not attributes ("38;5;n",
                // "38;2;r;g;b").
                Some(38 | 48 | 58) => {
                    if !has_sub {
                        i += if params.get(i + 1) == Some(&"5") { 2 } else { 4 };
                    }
                }
                Some(0) => {
                    dim = false;
                    inverse = false;
                }
                Some(22) => dim = false,
                Some(2) => dim = true,
                Some(7) => inverse = true,
                Some(27) => inverse = false,
                _ => {}
            }
            i += 1;
        }
    }
    text(&ansi[at..], dim, inverse, &mut plain, &mut typed);
    typed.push_str(&cursor);
    Screen { plain, typed, reversed }
}

/// A screen read from plain text, where nothing is dim (for screens that need no more).
#[cfg(test)]
pub fn plain_screen(plain: &str) -> Screen {
    Screen {
        plain: plain.to_string(),
        typed: plain.to_string(),
        reversed: String::new(),
    }
}

pub(crate) fn screen_lines(screen: &str) -> Vec<&str> {
    screen.split('\n').map(str::trim_end).collect()
}

/// `s.replace(/\s+/g, " ")`.
pub(crate) fn squeeze(s: &str) -> String {
    regex!(r"\s+").replace_all(s, " ").into_owned()
}

/// The last `n` non-empty lines of the screen. Pickers, questions and dialogs are drawn at the bottom; the conversation
/// above them can contain the same words (a quoted dialog, a diff of this file), so checks for them look only here.
pub fn bottom_lines(screen: &str, n: usize) -> Vec<&str> {
    let lines: Vec<&str> = screen_lines(screen).into_iter().filter(|l| !l.is_empty()).collect();
    lines[lines.len().saturating_sub(n)..].to_vec()
}

/// Whether `re` matches the last `n` non-empty lines of the screen, read as one text (a narrow pane wraps lines).
pub fn at_bottom(screen: &str, re: &Regex, n: usize) -> bool {
    re.is_match(&squeeze(&bottom_lines(screen, n).join(" ")))
}

/// Claude's question (AskUserQuestion) in Claude Code's own dialog at the bottom of the screen, found by its key help
/// ("Enter to select · … · Esc to cancel", in lowercase from 2.1.345) under a question's heading ("☐ 版の番号" in 2.1.325,
/// "Ask · 好きな色" in 2.1.339, and in 2.1.353 for more than one question the row of their tabs with no "·" after "Ask",
/// "Ask  No.51 区分の版   No.53 掃除対象", wrapped onto more lines in a narrow pane and ending with "Submit"), or by its
/// last choice "Chat about this" (2.1.325). Under the key help can be the rule with the session's name (2.1.353,
/// "──── <名前> ─"). `question`: the first line of its question, as far as the screen shows it.
#[derive(Debug, PartialEq)]
pub struct QuestionDialog {
    pub question: Option<String>,
}

/// How far up from the bottom of the screen a question's dialog is looked for: a question with its options and their
/// descriptions.
const QUESTION_LINES: usize = 30;

/// How many lines a row of the questions' tabs (2.1.353) is looked for its end ("Submit") in, after its first line.
const TAB_ROW_LINES: usize = 3;

pub fn question_dialog(screen: &str) -> Option<QuestionDialog> {
    let lines = bottom_lines(screen, QUESTION_LINES);
    let chat = at_bottom(screen, regex!(r"Chat about this"), 12);
    let keys = at_bottom(screen, regex!(r"(?i)Enter to select\b.*\bEsc to cancel"), 3);
    let heading = lines
        .iter()
        .rposition(|l| regex!(r"^\s*(?:[☐☒✔]\s|Ask(?: · |\s{2,}\S))").is_match(l));
    if !(chat || (keys && heading.is_some())) {
        return None;
    }
    // Where the question starts: after the heading, and after the rest of a row of tabs wrapped onto more lines
    // ("   No.10/39 集約   No.62 日程   Submit"), which is not the question.
    let submit = regex!(r"\bSubmit$");
    let body = heading.map_or(0, |at| {
        let wrapped = regex!(r"^\s*Ask\s{2,}").is_match(lines[at]) && !submit.is_match(lines[at]);
        let end = if wrapped {
            lines[at + 1..]
                .iter()
                .take(TAB_ROW_LINES)
                .position(|l| submit.is_match(l))
                .map_or(at, |i| at + 1 + i)
        } else {
            at
        };
        end + 1
    });
    let rest = &lines[body..];
    // 2.1.325 draws the question after a bar ("│ どちらの版にしますか？"), and 2.1.353 a long one on more such lines;
    // 2.1.339 on the line under the heading.
    let bar = regex!(r"^\s*│\s+(\S.*)$");
    let barred = rest.iter().rposition(|l| bar.is_match(l)).and_then(|last| {
        let first = rest[..last].iter().rposition(|l| !bar.is_match(l)).map_or(0, |i| i + 1);
        bar.captures(rest[first]).map(|c| c[1].to_string())
    });
    let under = heading.and_then(|_| {
        rest.iter()
            .map(|l| l.trim())
            .find(|l| !l.is_empty())
            .filter(|l| !regex!(r"^(?:❯\s*)?\d+\.\s").is_match(l))
            .map(str::to_string)
    });
    Some(QuestionDialog {
        question: barred.or(under),
    })
}

/// Claude Code's question before a switch that makes it read the whole conversation again ("… Switching to Haiku 5.5
/// means the full history gets re-read. ❯ 1. Yes, switch to Haiku 5.5 / 2. No, go back"). None unless its two choices
/// are at the bottom of the screen. `about_cache` is false for other questions with the same choices, such as a
/// confirmation that a hook asks for: those are not Gasho's to answer.
#[derive(Debug, PartialEq)]
pub struct SwitchQuestion {
    pub on_yes: bool,
    pub about_cache: bool,
}

pub fn switch_question(screen: &str) -> Option<SwitchQuestion> {
    let all: Vec<&str> = screen_lines(screen).into_iter().filter(|l| !l.is_empty()).collect();
    let yes = all
        .iter()
        .rposition(|l| regex!(r"^\s*(?:❯\s*)?1\.\s+Yes, switch to\b").is_match(l))?;
    let no = all
        .iter()
        .rposition(|l| regex!(r"^\s*(?:❯\s*)?2\.\s+No, go back\b").is_match(l))?;
    // The choices, then at most a line or two of key help.
    if no <= yes || no - yes > 2 || all.len() - no > 3 {
        return None;
    }
    // The question's own lines: from its title ("Switch model?", "Change effort level?") down to the choices. Without a
    // title, the few lines above the choices; the conversation above them must not decide.
    let from = yes.saturating_sub(10);
    let title = all[from..yes]
        .iter()
        .rposition(|l| regex!(r"^\s*(?:Switch model|Change effort level)\?\s*$").is_match(l));
    let start = title.map_or(yes.saturating_sub(6), |t| from + t);
    let text = squeeze(&all[start..yes].join(" "));
    Some(SwitchQuestion {
        on_yes: regex!(r"^\s*❯").is_match(all[yes]),
        about_cache: regex!(r"(?i)conversation is cached").is_match(&text)
            && regex!(r"(?i)history gets re-read").is_match(&text)
            && !regex!(r"(?i)PreModelSwitch|hook asked you to confirm").is_match(&text),
    })
}

/// Claude Code's question when it resumes a session whose last message is old and whose conversation is long, in
/// either of its two forms ("This session is 3h 5m old and 120k tokens." with "Resume full session as-is"; "This
/// conversation has been inactive for 1h 37m and is 583.9k tokens long." with "Esc to resume"). Esc answers both so
/// that the conversation goes on as it was. The second form is matched only with "Esc to resume": the same question
/// asked of a running session says "Esc to dismiss" (see idle_resume_question). With the prompt box at the bottom, the
/// words are only quoted in the conversation.
pub fn resume_question_open(screen: &str) -> bool {
    if prompt_box_at_bottom(&screen_lines(screen)) {
        return false;
    }
    at_bottom(
        screen,
        regex!(
            r"This session is .+? old and .+? tokens\..*Resume full ?session|This conversation has been inactive for .+? tokens long\..*(?i:Esc to resume)"
        ),
        20,
    )
}

/// Claude Code's question "Resume this conversation?" as it asks a running session that has sat idle since its prompt
/// cache expired ("This conversation has been inactive for 8h 32m and is 585.7k tokens long. …", "Resume" and "Start a
/// new conversation", "Enter to confirm · Esc to dismiss"). Claude Code 2.1.337 opens it on its own while nothing is
/// typed, and leaves the numbers off its choices then; keys typed meanwhile go into the prompt box behind it. None
/// unless both choices are at the bottom of the screen. `on_resume`: the cursor is on "Resume", the upper choice; on
/// "Start a new conversation", Enter would start a new conversation.
#[derive(Debug, PartialEq)]
pub struct IdleResumeQuestion {
    pub on_resume: bool,
}

pub fn idle_resume_question(screen: &str) -> Option<IdleResumeQuestion> {
    let lines = screen_lines(screen);
    if prompt_box_at_bottom(&lines)
        || !at_bottom(
            screen,
            regex!(r"This conversation has been inactive for .+? tokens long\..*(?i:Esc to dismiss)"),
            20,
        )
    {
        return None;
    }
    let all: Vec<&str> = lines.into_iter().filter(|l| !l.is_empty()).collect();
    let resume = all
        .iter()
        .rposition(|l| regex!(r"^\s*(?:❯\s*)?(?:\d+\.\s+)?Resume\s*$").is_match(l))?;
    let new = all
        .iter()
        .rposition(|l| regex!(r"^\s*(?:❯\s*)?(?:\d+\.\s+)?Start a new conversation\b").is_match(l))?;
    // The choices, then the description of the second, folded into a few lines in a narrow pane, and the key help.
    if new != resume + 1 || all.len() - new > 8 {
        return None;
    }
    Some(IdleResumeQuestion {
        on_resume: regex!(r"^\s*❯").is_match(all[resume]),
    })
}

/// Whether Claude Code's question about resuming an old, long conversation has the keys, in any form: also one that
/// gasho-daemon cannot tell how to answer.
pub fn resume_question_shown(screen: &str) -> bool {
    resume_question_open(screen)
        || idle_resume_question(screen).is_some()
        || (!prompt_box_at_bottom(&screen_lines(screen))
            && at_bottom(screen, regex!(r"Resume this conversation\?"), 20))
}

/// Claude Code's question whether to trust a folder it does not trust yet ("Quick safety check: …", then "No, exit"
/// and "Yes, I trust this folder", or "… and its repository" for a folder in a git repository; from 2.1.358 "Trust this
/// repository?", then "No, exit" and "Yes, I trust this repository"), found by its two choices at the bottom of the
/// screen, with at most the key help below them. `on_yes`: the cursor is on "Yes, …"; `yes_below`: it is the lower
/// choice. `warnings`: what Claude Code points out about the folder's own settings and its repository, one paragraph
/// each.
#[derive(Debug, PartialEq)]
pub struct TrustQuestion {
    pub on_yes: bool,
    pub yes_below: bool,
    pub warnings: Vec<String>,
    /// All of them, none cut: what a person is held to have answered. None when the screen may not show where they begin.
    pub said: Option<Vec<String>>,
}

pub fn trust_question(screen: &str) -> Option<TrustQuestion> {
    trust_question_with(
        screen,
        regex!(r"^Yes, I trust this (?:folder(?: and its repository)?|repository)$"),
    )
}

/// The trust question whose "Yes, …" trusts the user's home folder too ("Yes, I trust this repository and my home
/// folder", 2.1.358): more than the folder a session is started in, so gasho-daemon does not answer it.
pub fn home_trust_question(screen: &str) -> Option<TrustQuestion> {
    trust_question_with(screen, regex!(r"^Yes, I trust this repository and my home folder$"))
}

/// The trust question whose choice to trust reads as `yes`.
fn trust_question_with(screen: &str, yes: &Regex) -> Option<TrustQuestion> {
    let lines = screen_lines(screen);
    if prompt_box_at_bottom(&lines) {
        return None;
    }
    let (yes, yes_end) = (0..lines.len()).rev().find_map(|i| {
        let (text, end) = yes_choice(&lines, i)?;
        yes.is_match(&text).then_some((i, end))
    })?;
    let no = lines
        .iter()
        .rposition(|l| regex!(r"^\s*(?:❯\s*)?(?:\d+\.\s+)?No, exit\s*$").is_match(l))?;
    if yes.abs_diff(no) > 2 {
        return None;
    }
    if lines[yes_end.max(no) + 1..].iter().filter(|l| !l.is_empty()).count() > 3 {
        return None;
    }
    let (said, whole) = trust_said(&lines[..yes.min(no)]).unwrap_or_default();
    Some(TrustQuestion {
        on_yes: regex!(r"^\s*❯").is_match(lines[yes]),
        yes_below: yes > no,
        warnings: said.iter().take(12).map(|w| js_slice(w, 600)).collect(),
        said: whole.then_some(said),
    })
}

/// The choice "Yes, …" that starts on line `i`, and its last line. A narrow pane wraps a long one, and its first line
/// can then read like a shorter choice that trusts less, so the lines up to an empty one, the next choice or the key
/// help belong to it.
fn yes_choice(lines: &[&str], i: usize) -> Option<(String, usize)> {
    let first = regex!(r"^\s*(?:❯\s*)?(?:\d+\.\s+)?(Yes, .*)$").captures(lines[i])?;
    let mut text = first[1].to_string();
    let mut end = i;
    for l in &lines[i + 1..] {
        if l.is_empty() || regex!(r"^\s*(?:❯|(?:\d+\.\s+)?(?:Yes|No), |(?i:enter to )\b)").is_match(l) {
            break;
        }
        text.push(' ');
        text.push_str(l.trim());
        end += 1;
    }
    Some((text, end))
}

/// `s.slice(0, n)` of a text, by UTF-16 units as JavaScript counts (a character cut in half is left out).
fn js_slice(s: &str, n: usize) -> String {
    let units: Vec<u16> = s.encode_utf16().take(n).collect();
    String::from_utf16_lossy(&units)
        .trim_end_matches('\u{fffd}')
        .to_string()
}

/// What the trust question says about the folder, one paragraph each. Before 2.1.358: the paragraphs after "… execute
/// files here.", but its line "Security guide". Those after that line say which repository the folder is part of, its
/// folder in a box ("│ …", one line wrapped in several), and that saying yes trusts the whole repository.
///
/// From 2.1.358: the paragraphs under the heading "Trust this repository?" (or from the box on, when the heading is not
/// on the screen), but the line "Learn more". The box has the repository's folder and, for a worktree, a second line
/// "Opened from …", each a paragraph here.
///
/// With whether the line they come after is on the screen: without it, more may have scrolled away.
fn trust_said(lines: &[&str]) -> Option<(Vec<String>, bool)> {
    let old = lines
        .iter()
        .rposition(|l| regex!(r"execute files here\.?\s*$").is_match(l));
    let link = lines.iter().rposition(|l| match old {
        Some(_) => regex!(r"^\s*Security guide\s*$").is_match(l),
        None => regex!(r"^\s*Learn more\s*$").is_match(l),
    });
    let (from, whole) = match old {
        Some(start) if link.is_some_and(|l| l > start) => (start + 1, true),
        Some(_) => return None,
        None => under_trust_heading(lines)?,
    };
    let mut paragraphs = Vec::new();
    let mut current: Vec<String> = Vec::new();
    let mut end_paragraph = |current: &mut Vec<String>| {
        if !current.is_empty() {
            paragraphs.push(current.join(" "));
            current.clear();
        }
    };
    let mut boxed = false;
    for (i, l) in lines.iter().copied().chain([""]).enumerate().skip(from) {
        let l = if Some(i) == link { "" } else { l.trim() };
        if let Some(part) = l.strip_prefix('│') {
            let part = part.trim();
            let new_line = !boxed || (old.is_none() && part.starts_with("Opened from "));
            if new_line && old.is_none() {
                end_paragraph(&mut current);
            }
            match current.last_mut() {
                Some(last) if !new_line => last.push_str(part),
                _ => current.push(part.to_string()),
            }
            boxed = true;
            continue;
        }
        if l.is_empty() || (boxed && old.is_none()) {
            end_paragraph(&mut current);
        }
        boxed = false;
        if !l.is_empty() {
            current.push(l.to_string());
        }
    }
    Some((paragraphs, whole))
}

/// The line under the heading of the trust question of 2.1.358, or the first of its last box without the heading; and
/// whether the heading is there.
fn under_trust_heading(lines: &[&str]) -> Option<(usize, bool)> {
    let heading = lines
        .iter()
        .rposition(|l| regex!(r"^\s*Trust this (?:folder|repository)(?: and your home folder)?\?\s*$").is_match(l));
    if let Some(heading) = heading {
        return Some((heading + 1, true));
    }
    let in_box = |l: &str| l.trim_start().starts_with('│');
    let last = lines.iter().rposition(|l| in_box(l))?;
    let above = lines[..last].iter().rposition(|l| !in_box(l));
    Some((above.map_or(0, |above| above + 1), false))
}

/// Claude Code's question about the MCP servers in a folder's .mcp.json that it has not been told about yet ("New MCP
/// server found in this project: demo"). Esc answers it like "Continue without using this MCP server".
pub fn mcp_question_open(screen: &str) -> bool {
    if prompt_box_at_bottom(&screen_lines(screen)) {
        return false;
    }
    at_bottom(screen, regex!(r"(?i)\bnew MCP servers? found in this project\b"), 20)
}

/// Claude Code's explanation the first time it starts with `--chrome` ("Claude can use Chrome through its extension:
/// …", with Enter to continue). It asks nothing: Enter only closes it.
pub fn chrome_onboarding_open(screen: &str) -> bool {
    if prompt_box_at_bottom(&screen_lines(screen)) {
        return false;
    }
    at_bottom(screen, regex!(r"\bClaude can use Chrome through its extension\b"), 20)
}

/// The prompt box: the last horizontal rule on the screen (the one under the box); above it, the box's first line,
/// which starts with "❯" (or "!" in shell mode), with only the indented lines a long text folds into in between; and
/// the rule right above that line. Claude Code writes the session's name and "ultracode" into that rule, at its
/// right: "──── name ─". In Gasho's 50-column terminals, a long name leaves only a few "─" before it, or none.
///
/// A box of more lines than Claude Code shows (20 in a 50-line terminal, from 2.1.353) is collapsed: its first lines,
/// the one with the "❯" among them, are hidden, and the rule right above the indented lines says how many, before the
/// name: "─── ↑ 6 more ──── name ─" (see collapsed_rule; 4rtofl/Gasho.Daemon#363).
///
/// Gives the rule above the box, the one below it, and for a collapsed box the number of lines it hides. Only here is
/// it told whether the box is collapsed: a session's name in the rule can read like the collapsed mark.
pub(crate) fn prompt_box(lines: &[&str]) -> Option<(usize, usize, Option<usize>)> {
    let bottom = lines.iter().rposition(|l| regex!(r"^─{8,}").is_match(l))?;
    let mut first = bottom as isize - 1;
    while first > 0 && regex!(r"^(?:\s|$)").is_match(lines[first as usize]) {
        first -= 1;
    }
    if first >= 0
        && let Some(hidden) = collapsed_rule(lines[first as usize])
    {
        return Some((first as usize, bottom, Some(hidden)));
    }
    let top = first - 1;
    if top < 0 {
        return None;
    }
    let (first, top) = (first as usize, top as usize);
    // Fast mode's `↯` may be drawn before the "❯" (see prompt_fast).
    if !regex!(r"^(?:↯\s*)?[❯!]").is_match(lines[first]) || !regex!(r"^─|─$").is_match(lines[top]) {
        return None;
    }
    Some((top, bottom, None))
}

/// The most hidden lines a collapsed prompt box is taken to have.
const MAX_HIDDEN_LINES: usize = 500;

/// How many lines the rule above a collapsed prompt box says are hidden ("─── ↑ 6 more ───", with the session's
/// name or "ultracode" after it), up to MAX_HIDDEN_LINES: a larger number still marks the box. None for any other
/// line.
fn collapsed_rule(line: &str) -> Option<usize> {
    regex!(r"^─+\s*↑\s*([0-9]+)\s+more\b")
        .captures(line)
        // Digits that do not parse are a number too large for usize.
        .map(|m| m[1].parse::<usize>().unwrap_or(usize::MAX).min(MAX_HIDDEN_LINES))
}

/// How many lines of the prompt box are hidden above the ones it shows: 0 when the box is not collapsed. None when the
/// screen does not show the prompt box.
pub fn prompt_box_hidden(screen: &str) -> Option<usize> {
    let lines = screen_lines(screen);
    let (_, _, hidden) = prompt_box(&lines)?;
    Some(hidden.unwrap_or(0))
}

/// How many lines the text in the prompt box takes: the lines shown, and those hidden in a collapsed box. None when
/// the screen does not show the prompt box.
pub fn prompt_box_height(screen: &str) -> Option<usize> {
    let lines = screen_lines(screen);
    let (top, bottom, hidden) = prompt_box(&lines)?;
    Some(bottom - top - 1 + hidden.unwrap_or(0))
}

/// At most this many lines (mode, hints, a status line) follow the prompt box when nothing else is open.
const FOOTER_LINES: usize = 4;

/// Whether the prompt box is at the bottom of the screen, with only Claude Code's footer below it. Claude Code hides
/// the box while a picker, question or dialog has the keys, so then none of them is open.
pub(crate) fn prompt_box_at_bottom(lines: &[&str]) -> bool {
    prompt_box(lines)
        .is_some_and(|(_, bottom, _)| lines[bottom + 1..].iter().filter(|l| !l.is_empty()).count() <= FOOTER_LINES)
}

/// Claude Code's occasional feedback survey, drawn right above the prompt box ("● How is Claude doing this session?
/// (optional)" / "1: Bad 2: Fine 3: Good 0: Dismiss"). It takes the keys while it is shown; "0" dismisses it.
pub fn survey_open(screen: &str) -> bool {
    let lines = screen_lines(screen);
    let Some((top, _, _)) = prompt_box(&lines) else {
        return false;
    };
    let above: Vec<&str> = lines[..top].iter().copied().filter(|l| !l.is_empty()).collect();
    let above = &above[above.len().saturating_sub(2)..];
    regex!(r"How is Claude doing this session\?").is_match(above.first().copied().unwrap_or(""))
        && regex!(r"\b0:\s*Dismiss\b").is_match(above.get(1).copied().unwrap_or(""))
}

/// Claude Code's offer to set up auto mode, drawn right above the prompt box while the box stays shown ("Teach auto
/// mode about your environment?" / … / "Enter to confirm · Esc to cancel", in lowercase from 2.1.345). It takes the
/// keys while it is shown; Esc answers it like "Not now".
pub fn auto_mode_offer_open(screen: &str) -> bool {
    let lines = screen_lines(screen);
    let Some((top, _, _)) = prompt_box(&lines) else {
        return false;
    };
    let above: Vec<&str> = lines[..top].iter().copied().filter(|l| !l.trim().is_empty()).collect();
    if !regex!(r"(?i)Enter to confirm · Esc to cancel").is_match(above.last().copied().unwrap_or("")) {
        return false;
    }
    // The offer's own lines: up to the rule drawn above it.
    let from = above
        .iter()
        .rposition(|l| regex!(r"^─{8,}").is_match(l))
        .map_or(0, |r| r + 1);
    above[from..]
        .iter()
        .any(|l| regex!(r"(?i)Teach auto mode about your environment\?").is_match(l))
}

/// The key that closes what is drawn right above the prompt box and takes the keys while the box is still shown: "0"
/// for the feedback survey, Esc for the offer to set up auto mode. None when neither is shown.
pub fn notice_key(screen: &str) -> Option<&'static str> {
    if survey_open(screen) {
        Some("0")
    } else if auto_mode_offer_open(screen) {
        Some("Esc")
    } else {
        None
    }
}

/// The model in Claude Code's welcome banner, drawn when it starts and before the first message is recorded:
/// " ▐▛███▛█   Claude Code v2.1.322" / "▝▜██████▀  Sonnet 5.5 · Claude Ultra". In a narrow terminal the plan has a line
/// of its own, and the logo starts below the title: "           Claude Code v2.1.332" / " ▐▛███▛█   Sonnet 5.5 with high
/// effort" / "▝▜██████▀  Claude Pro". None when the banner is not on the screen.
pub fn banner_model(screen: &str) -> Option<String> {
    let lines: Vec<&str> = screen.split('\n').collect();
    let at = lines.iter().position(|l| regex!(r"Claude Code v\d").is_match(l))?;
    // The logo is drawn with block elements (U+2580–U+259F).
    let next = lines.get(at + 1).copied().unwrap_or("");
    let rest = regex!(r"^[\s\x{2580}-\x{259f}]+").replace(next, "");
    let rest = rest.trim_end();
    // Without the logo on the title's line, the line below it is the model alone; otherwise the model ends at "·".
    let model = if regex!(r"^\s*Claude Code v").is_match(lines[at]) {
        Some(rest.to_string())
    } else {
        regex!(r"^(.+?)\s+·\s").captures(rest).map(|m| m[1].to_string())
    }?;
    // Started with --effort, Claude Code adds the effort level ("Haiku 5.5 with low effort"), which a narrow terminal
    // can cut: "Opus 4.6 (1M context) with high ef…".
    let name = regex!(r"(?i)\s+with\s+(?:\S+\s+effort|.*…)$").replace(&model, "");
    let name = name.trim();
    (!name.is_empty() && js_len(name) <= 40 && name.chars().any(|c| c.is_ascii_digit())).then(|| name.to_string())
}

/// Whether the prompt box says ultracode is on: Claude Code writes "ultracode" into the rule above the box while it is
/// on. None when the screen shows no prompt box.
pub fn prompt_rule_ultracode(screen: &str) -> Option<bool> {
    let lines = screen_lines(screen);
    let (top, _, _) = prompt_box(&lines)?;
    Some(regex!(r"(?i)\bultracode\b").is_match(lines[top]))
}

/// The mark Claude Code draws beside its prompt while fast mode is on (gray while fast mode cools down after a rate
/// limit, still on).
pub const FAST_MARK: char = '↯';

/// Whether the screen shows fast mode's `↯` by the prompt box: in the box's lines, on the line right above it, or in
/// the footer under it (Claude Code's documentation says only "next to the prompt"). Only that it is on: a screen
/// without it says nothing, so false is not "off". False when the screen shows no prompt box.
pub fn prompt_fast(screen: &str) -> bool {
    let lines = screen_lines(screen);
    let Some((top, bottom, _)) = prompt_box(&lines) else {
        return false;
    };
    let from = top.saturating_sub(1);
    let to = (bottom + 1 + FOOTER_LINES).min(lines.len());
    lines[from..to]
        .iter()
        .enumerate()
        .any(|(i, l)| from + i != top && from + i != bottom && l.contains(FAST_MARK))
}

/// The effort level and ultracode as Claude Code shows them, for a while after a change, on the line right above the
/// prompt box ("◐ medium · ultracode · /effort"). Only that line counts: the terminal can still show such lines from
/// earlier frames higher up. None when the line is not there.
pub fn status_line(screen: &str) -> Option<(EffortLevel, bool)> {
    let lines = screen_lines(screen);
    let (top, _, _) = prompt_box(&lines)?;
    let line = lines.get(top.checked_sub(1)?)?;
    let m = regex!(r"(?i)\b(low|medium|high|xhigh|max)\b(\s*·\s*ultracode)?\s*·\s*/effort\s*$").captures(line)?;
    let effort = serde_json::from_value(serde_json::Value::String(m[1].to_lowercase())).ok()?;
    Some((effort, m.get(2).is_some()))
}

/// Plan mode, by the name `--permission-mode` and the hooks give it.
pub const PLAN: &str = "plan";

/// The permission mode Claude Code shows under the prompt box ("⏸ manual mode on · ? for shortcuts", "⏵⏵ accept edits
/// on (shift+tab to cycle)"), by the name `--permission-mode` takes. A status line can be drawn there too. None when the
/// screen does not show one of these: "bypass permissions" is left out on purpose, as starting in it asks for a
/// confirmation that nobody would answer (permissionModeShown in managed.ts).
pub fn permission_mode_shown(screen: &str) -> Option<&'static str> {
    mode_shown(screen).filter(|m| *m != "bypassPermissions")
}

/// permission_mode_shown, with "bypassPermissions" too.
pub fn mode_shown(screen: &str) -> Option<&'static str> {
    let lines = screen_lines(screen);
    let (_, bottom, _) = prompt_box(&lines)?;
    lines[bottom + 1..].iter().find_map(|line| {
        let m = regex!(r"^\s*\S+\s+(manual mode|accept edits|plan mode|auto mode|don't ask|bypass permissions) on\b")
            .captures(line)?;
        Some(match &m[1] {
            "manual mode" => "manual",
            "accept edits" => "acceptEdits",
            "plan mode" => PLAN,
            "auto mode" => "auto",
            "bypass permissions" => "bypassPermissions",
            _ => "dontAsk",
        })
    })
}

/// The lines of Claude Code's prompt box. None when the screen does not show the prompt box.
pub fn prompt_box_lines(screen: &str) -> Option<Vec<String>> {
    let lines = screen_lines(screen);
    let (top, bottom, _) = prompt_box(&lines)?;
    Some(lines[top + 1..bottom].iter().map(|l| l.to_string()).collect())
}

/// The lines of the /model picker between its title ("Select model") and its key help ("Enter to set as default · s to
/// use this session only · Esc to cancel"; "… · enter to save · esc to cancel" in 2.1.345). Only the last title counts,
/// and nothing but the rest of the key help may follow it: the conversation above can quote a picker. None when the
/// picker is not open.
pub(crate) fn picker_lines(screen: &str) -> Option<Vec<&str>> {
    let lines = screen_lines(screen);
    let start = lines
        .iter()
        .rposition(|l| regex!(r"^\s*Select model\s*$").is_match(l))?;
    let end = start
        + 1
        + lines[start + 1..]
            .iter()
            .position(|l| regex!(r"(?i)Enter to set as default|Esc to cancel").is_match(l))?;
    if lines[end + 1..].iter().filter(|l| !l.is_empty()).count() > 3 {
        return None;
    }
    Some(lines[start + 1..end].to_vec())
}

/// One line of Claude Code's /model picker.
#[derive(Debug, PartialEq)]
pub struct PickerOption {
    pub label: String,
    /// The start of the description column ("Sonnet 5.5 ·" for "Default (recommended)").
    pub detail: Option<String>,
    /// The picker's cursor (❯) is on this line.
    pub cursor: bool,
    /// The model the session uses now (✔).
    pub current: bool,
}

/// The options of Claude Code's /model picker. Empty when the picker is not open.
pub fn model_picker_options(screen: &str) -> Vec<PickerOption> {
    let mut options = Vec::new();
    for line in picker_lines(screen).unwrap_or_default() {
        let Some(m) = regex!(r"^\s*(❯\s*)?\d+\.\s+(\S.*?)(?:\s{2,}(\S.*))?$").captures(line) else {
            continue;
        };
        let label = &m[2];
        // A label too long for its column wraps, and its ✔ is then drawn at the start of the description column
        // ("Default             ✔  Opus 5.5" above "(recommended)", in 2.1.353 at 50 columns).
        let detail = m.get(3).map(|d| d.as_str());
        let checked_detail = detail.is_some_and(|d| d.starts_with('✔'));
        options.push(PickerOption {
            label: regex!(r"\s*✔\s*$").replace(label, "").trim().to_string(),
            detail: detail
                .map(|d| d.trim_start_matches('✔').trim().to_string())
                .filter(|d| !d.is_empty()),
            cursor: m.get(1).is_some(),
            current: label.contains('✔') || checked_detail,
        });
    }
    options
}

/// The line of the /model picker that opens Claude Code's other models below it ("▸   More models"; "▾" while open,
/// with Enter on it), and that the cursor stops on too (4rtofl/Gasho.Epic#1159).
#[derive(Debug, PartialEq)]
pub struct MoreModels {
    /// How many of the picker's options (model_picker_options) are above it.
    pub after: usize,
    /// The picker's cursor (❯) is on it.
    pub cursor: bool,
    /// It is open: the other models are the options below it.
    pub open: bool,
}

/// The /model picker's "More models" line. None when the picker is not open, or has no such line.
pub fn more_models(screen: &str) -> Option<MoreModels> {
    let mut after = 0;
    for line in picker_lines(screen)? {
        if regex!(r"^\s*(❯\s*)?\d+\.\s+(\S.*?)(?:\s{2,}(\S.*))?$").is_match(line) {
            after += 1;
            continue;
        }
        if let Some(m) = regex!(r"^\s*(❯\s*)?([▸▾])\s+More models\s*$").captures(line) {
            return Some(MoreModels {
                after,
                cursor: m.get(1).is_some(),
                open: &m[2] == "▾",
            });
        }
    }
    None
}

/// Whether something at the bottom of the screen has the keys instead of the prompt box: the /model picker, the
/// question before a switch, a permission dialog, the trust dialog, the question about a folder's MCP servers, the
/// question about resuming an old, long conversation or the explanation of Claude in Chrome.
pub fn dialog_open(screen: &str) -> bool {
    if prompt_box_at_bottom(&screen_lines(screen)) {
        return false;
    }
    !model_picker_options(screen).is_empty()
        || switch_question(screen).is_some()
        || at_bottom(screen, permission_prompt_re(), 15)
        || crate::dialogs::permission_dialog(screen).is_some()
        || at_bottom(screen, trust_prompt_re(), 15)
        || mcp_question_open(screen)
        || resume_question_shown(screen)
        || chrome_onboarding_open(screen)
}

/// What is typed in the prompt box, without the "❯", spaces and line breaks (the box folds long text), and without
/// what is drawn dim or the `↯` of fast mode beside the "❯" or at the end of the box. Of a collapsed box, only the
/// lines it shows. None when the screen shows no prompt box, or when a dialog has the keys.
pub fn typed_in_box(s: &Screen) -> Option<String> {
    if dialog_open(&s.plain) {
        return None;
    }
    let (top, bottom, _) = prompt_box(&screen_lines(&s.plain))?;
    let typed: Vec<&str> = s.typed.split('\n').collect();
    let joined = typed.get(top + 1..bottom).map(|l| l.concat()).unwrap_or_default();
    let squeezed = regex!(r"\s+").replace_all(&joined, "");
    let typed = regex!(r"^↯?([❯!])↯?").replace(&squeezed, "$1");
    let typed = regex!(r"^[❯!]").replace(&typed, "");
    Some(regex!(r"↯$").replace(&typed, "").into_owned())
}

/// Whether the prompt box holds `text`: its first characters (spaces aside), or the "[Pasted text #N]" that Claude
/// Code shows for a long or multi-line paste. A collapsed box hides the first characters: there, its last characters
/// count. False when the screen shows no prompt box.
pub fn prompt_holds(s: &Screen, text: &str) -> bool {
    let Some(in_box) = typed_in_box(s).filter(|b| !b.is_empty()) else {
        return false;
    };
    if regex!(r"\[Pastedtext#\d+").is_match(&in_box) {
        return true;
    }
    // A text starting with "!" puts the box in shell mode, and Claude Code drops the "!" from it. After a space (a
    // chat's, see chat::claude_chat_text), the box keeps it.
    let body = regex!(r"^!").replace(text, "");
    let squeezed = regex!(r"\s+").replace_all(&body, "");
    let collapsed = prompt_box_hidden(&s.plain).is_some_and(|n| n > 0);
    // The first (or last) 12 UTF-16 units, as JavaScript slices; a character cut in half is kept whole.
    let chars: Vec<char> = squeezed.chars().collect();
    let nth = |i: usize| {
        if collapsed {
            chars[chars.len() - 1 - i]
        } else {
            chars[i]
        }
    };
    let (mut n, mut units) = (0, 0);
    while n < chars.len() && units < 12 {
        units += nth(n).len_utf16();
        n += 1;
    }
    let part: String = if collapsed {
        chars[chars.len() - n..].iter().collect()
    } else {
        chars[..n].iter().collect()
    };
    !part.is_empty() && in_box.contains(&part)
}

/// Whether the prompt box is in shell mode, where Enter runs what it holds: its first line starts with "!" in place of
/// the "❯". False for a collapsed box, which hides that line, and when the screen shows no prompt box.
pub fn prompt_in_shell_mode(screen: &str) -> bool {
    let lines = screen_lines(screen);
    prompt_box(&lines)
        .is_some_and(|(top, _, hidden)| hidden.is_none() && regex!(r"^(?:↯\s*)?!").is_match(lines[top + 1]))
}

/// The most lines of the prompt box that keys are made for: MAX_HIDDEN_LINES, and the lines a screen can show.
const MAX_CLEARED_LINES: usize = 600;

/// Keys that empty the prompt box, for a box that takes `lines` lines on the screen. Ctrl+U deletes back to the start
/// of the line on the screen, and Backspace then deletes the line break before it (or a whole "[Pasted text]"), so one
/// pair per line is enough. Ctrl+C would also empty the box, but a second Ctrl+C within a few seconds quits Claude Code.
/// Keys are made for MAX_CLEARED_LINES lines at most.
pub fn clear_prompt_keys(lines: usize) -> Vec<&'static str> {
    (0..lines.clamp(1, MAX_CLEARED_LINES) + 1)
        .flat_map(|_| ["Ctrl u", "Backspace"])
        .collect()
}

/// Whether Claude Code's list of background tasks (/tasks), or its view of one task, is at the bottom of the screen.
pub fn tasks_dialog_open(screen: &str) -> bool {
    crate::dialogs::tasks_dialog(screen).is_some()
}

#[cfg(test)]
pub(crate) mod tests;
