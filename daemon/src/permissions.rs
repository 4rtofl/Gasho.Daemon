// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Permission requests that Claude Code asks through the PermissionRequest hook (permissions.ts of 4rtofl/Gasho.Legacy's
// gasho-daemon). The hook's HTTP response is held until the request is answered in Gasho; Claude Code shows its own
// dialog meanwhile, so the request can also be answered in the terminal or the official apps, and then Gasho lets go
// of it (answering the hook with no decision).
// Two tools ask the person for more than a yes: AskUserQuestion (questions with options) and ExitPlanMode (a plan to
// approve). For them, "allow" alone answers nothing and Claude Code keeps its dialog open: the answers, or the plan,
// go back in the tool's input (updatedInput), as Claude Code's hooks documentation says.
// A question or a permission dialog that gasho-daemon holds no hook for is shown from the transcript instead, and
// which call a dialog on the screen is about is told from what it shows.
use std::collections::HashMap;
use std::path::{MAIN_SEPARATOR, Path};
use std::sync::LazyLock;

use gasho_protocol::{
    AskedOption, AskedQuestion, Int, PermissionDecision, PermissionRequestInfo, PlanMode, QuestionAnswer,
    QuestionUnanswerable, SessionStatus,
};
use indexmap::IndexMap;
use regex::Regex;
use serde_json::{Map, Value, json};
use tokio::sync::oneshot;

use crate::dialogs::DialogText;
use crate::js;
use crate::managed::random_uuid;
use crate::transcript::{OpenCall, Question};
use crate::util::{clip, home_dir, input_summary, relative};

macro_rules! regex {
    ($s:expr) => {{
        static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new($s).expect("a valid pattern"));
        &*RE
    }};
}

/// What the hook answers: a decision, or nothing (Claude Code goes on with its own dialog).
pub type HookReply = oneshot::Sender<Option<Value>>;

struct Held {
    info: PermissionRequestInfo,
    session_id: String,
    tool_name: String,
    /// The tool input as Claude Code sent it: AskUserQuestion's and ExitPlanMode's go back with the answer.
    input: Map<String, Value>,
    /// The folder Claude was in, which its dialog shows a file's path from.
    cwd: Option<String>,
    /// What finds the call when its PostToolUse comes (answered elsewhere); see call_key.
    call_key: String,
    /// The allow rules "allow from now on" applies (see always_suggestions).
    suggestions: Vec<Value>,
    /// Claude Code's status showed the session waiting since the request came.
    saw_waiting: bool,
    /// A question comes twice where the person's own hooks reach Gasho as well as the one its sessions bring: one
    /// card, and its answer goes to both.
    replies: Vec<HookReply>,
    /// Its hooks ended before an answer (Claude Code's timeout): Claude Code asks the question in its own dialog in the
    /// terminal now. Kept for Gasho to answer it there (see expired_question).
    expired: bool,
    /// An answer from Gasho cannot reach the dialog (no question on the screen, or no terminal of Gasho's).
    terminal_only: bool,
}

/// A request whose hook connection closed before an answer (see `dropped`).
pub struct Dropped {
    pub session_id: String,
    pub tool_name: String,
    pub summary: String,
    /// A question kept as expired; else the request is gone.
    pub expired: bool,
}

/// What an answer from Gasho may carry besides the decision (see `answer`).
#[derive(Default)]
pub struct AnswerDetails {
    pub answers: Option<Vec<QuestionAnswer>>,
    pub mode: Option<PlanMode>,
    pub message: Option<String>,
}

/// The tool input shown in Gasho: pretty JSON, clipped.
const MAX_INPUT: usize = 4000;
/// Why an answer to a question is refused that Gasho cannot give Claude Code.
pub(crate) const QUESTION_NOT_HERE: &str =
    "この質問は Gasho から答えられません。ターミナルか公式アプリで答えてください。";
/// A plan shown in Gasho, clipped. The plan Claude Code gets back is the one it sent, whole.
const MAX_PLAN: usize = 40_000;
/// What one answer to a question may say, written in Gasho.
const MAX_ANSWER: usize = 4000;

/// What Gasho answers when the person denies: Claude stops, as with "No" in the terminal, and waits for them.
const DENY_MESSAGE: &str = "The user denied this in Gasho.";
/// …and when they deny with a message: Claude is told it and goes on, as with feedback in the terminal.
const DENY_WITH_MESSAGE: &str = "The user declined this in Gasho and said:";

/// `str` of util.ts.
fn str_at<'a>(o: &'a Value, key: &str) -> Option<&'a str> {
    o.get(key).and_then(Value::as_str)
}

/// The suggestions "allow from now on" applies: rules that allow the tool. The others are left out: a folder added to
/// the session does not spare the next prompt for a command, and a change of mode (accept edits) is more than this one
/// request asks for.
pub fn always_suggestions(suggestions: &[Value]) -> Vec<Value> {
    suggestions
        .iter()
        .filter(|s| s.get("type") == Some(&json!("addRules")) && s.get("behavior") == Some(&json!("allow")))
        .cloned()
        .collect()
}

/// What those rules allow, in Claude Code's notation ("Bash(npm test:*)"), and "（このセッションのみ）" when they are kept
/// only for the session.
pub fn always_label(rules: &[Value]) -> Option<String> {
    let mut parts = Vec::new();
    for s in rules {
        for r in s.get("rules").and_then(Value::as_array).into_iter().flatten() {
            let Some(tool) = str_at(r, "toolName").filter(|t| !t.is_empty()) else {
                continue;
            };
            parts.push(match str_at(r, "ruleContent").filter(|c| !c.is_empty()) {
                Some(content) => format!("{tool}({content})"),
                None => tool.to_string(),
            });
        }
    }
    if parts.is_empty() {
        return None;
    }
    let session_only = rules.iter().all(|s| s.get("destination") == Some(&json!("session")));
    Some(format!(
        "{}{}",
        parts.join("、"),
        if session_only {
            "（このセッションのみ）"
        } else {
            ""
        }
    ))
}

/// What finds a call's PostToolUse from its PermissionRequest: the tool input. AskUserQuestion's PostToolUse carries the
/// answers besides the questions, and ExitPlanMode's carries no input at all (Claude Code puts the plan into the
/// PermissionRequest only), so those two go by their questions, and by the tool alone.
pub fn call_key(tool_name: Option<&str>, input: Option<&Value>) -> String {
    match tool_name {
        Some("ExitPlanMode") => String::new(),
        Some("AskUserQuestion") => js::stringify(input.and_then(|i| i.get("questions")).unwrap_or(&Value::Null)),
        _ => match input {
            None | Some(Value::Null) => "{}".into(),
            Some(i) => js::stringify(i),
        },
    }
}

/// AskUserQuestion's questions as Gasho shows them (clipped); None when they are not as Claude Code sends them.
pub fn asked_questions(input: &Map<String, Value>) -> Option<Vec<AskedQuestion>> {
    let questions = input.get("questions")?.as_array().filter(|q| !q.is_empty())?;
    let mut out = Vec::new();
    for q in questions {
        let question = str_at(q, "question").filter(|s| !s.is_empty())?;
        let raw_options = q.get("options")?.as_array()?;
        let mut options = Vec::new();
        for o in raw_options {
            let label = str_at(o, "label")?;
            let description = str_at(o, "description").filter(|d| !d.is_empty());
            let preview = str_at(o, "preview").filter(|p| !p.is_empty());
            options.push(AskedOption {
                label: clip(label, 300),
                // Claude sometimes repeats the label as the description.
                description: description.filter(|d| *d != label).map(|d| clip(d, 2000)),
                preview: preview.map(|p| clip(p, 8000)),
            });
        }
        out.push(AskedQuestion {
            question: clip(question, 4000),
            header: str_at(q, "header").filter(|h| !h.is_empty()).map(|h| clip(h, 60)),
            options,
            multi_select: (q.get("multiSelect") == Some(&Value::Bool(true))).then_some(true),
        });
    }
    Some(out)
}

/// The answers AskUserQuestion takes: each question's text → the labels of the options chosen and what was written,
/// joined with ", " (as Claude Code joins a multiSelect question's labels). `input` is the tool input as Claude Code
/// sent it, so labels and questions are whole even where Gasho showed them clipped. Err is an error message: a
/// question is left unanswered, or an answer does not fit its question.
pub fn question_answers(
    input: &Map<String, Value>,
    given: Option<&[QuestionAnswer]>,
) -> Result<Map<String, Value>, String> {
    let empty = Vec::new();
    let questions = input.get("questions").and_then(Value::as_array).unwrap_or(&empty);
    let unanswered = || "すべての質問に答えてください。".to_string();
    let Some(given) = given.filter(|g| g.len() == questions.len()) else {
        return Err(unanswered());
    };
    let mut answers = Map::new();
    for (q, a) in questions.iter().zip(given) {
        let options = q.get("options").and_then(Value::as_array).unwrap_or(&empty);
        let picked: Vec<i64> = a.picked.iter().map(|k| k.0).collect();
        let text = a.text.as_deref().map(js::trim).unwrap_or("");
        let mut unique = picked.clone();
        unique.sort_unstable();
        unique.dedup();
        let fits = picked.iter().all(|k| *k >= 0 && (*k as usize) < options.len())
            && unique.len() == picked.len()
            && (q.get("multiSelect") == Some(&Value::Bool(true)) || picked.len() + usize::from(!text.is_empty()) <= 1);
        if !fits {
            return Err("答えが質問に合っていません。画面を読み込み直してから、もう一度答えてください。".into());
        }
        let mut parts: Vec<String> = unique
            .iter()
            .map(|k| str_at(&options[*k as usize], "label").unwrap_or("").to_string())
            .collect();
        if !text.is_empty() {
            parts.push(clip(text, MAX_ANSWER));
        }
        if parts.is_empty() {
            return Err(unanswered());
        }
        answers.insert(
            str_at(q, "question").unwrap_or("").to_string(),
            Value::String(parts.join(", ")),
        );
    }
    Ok(answers)
}

/// How the id of a question shown from the transcript starts (see open_question_request).
pub const OPEN_QUESTION: &str = "question:";

/// Claude's question as the transcript has it, as a request that Gasho can answer although gasho-daemon holds no hook
/// for it (see PermissionRequestInfo::answer_as_message); None when its questions are not as Claude Code sends them.
pub fn open_question_request(q: &Question) -> Option<PermissionRequestInfo> {
    let questions = asked_questions(&q.input)?;
    Some(PermissionRequestInfo {
        browser: None,
        id: format!("{OPEN_QUESTION}{}", q.tool_use_id),
        tool_name: "AskUserQuestion".into(),
        input: clip(&js::stringify_pretty(&Value::Object(q.input.clone())), MAX_INPUT),
        summary: Some(clip(questions.first().map_or("", |x| x.question.as_str()), 200)),
        at: Int(q.at.unwrap_or(0)),
        always: None,
        plan: None,
        questions: Some(questions),
        answer_as_message: Some(true),
        unanswerable: None,
        screen: None,
    })
}

/// How the id of a permission shown from the transcript starts (see open_permission_request).
pub const OPEN_DIALOG: &str = "dialog:";

/// Tools whose dialog is not a permission to use them, or that do not ask for one.
const NOT_ASKING: [&str; 4] = ["AskUserQuestion", "ExitPlanMode", "Agent", "Task"];

/// Tools whose dialog asks about a file, and the verbs before its name that end the question ("Do you want to make this
/// edit to a.ts?").
fn file_verbs(name: &str) -> Option<&'static [&'static str]> {
    match name {
        "Edit" | "MultiEdit" => Some(&["make this edit to"]),
        "Write" => Some(&["create", "overwrite", "write to"]),
        "NotebookEdit" => Some(&["make this edit to", "insert this cell into", "delete this cell from"]),
        _ => None,
    }
}

/// Claude Code's kinds of permission dialog: a command's, a file's, a fetch's, and any other tool's.
#[derive(Clone, Copy, PartialEq)]
enum DialogKind {
    Command,
    File,
    Fetch,
    Other,
}

fn call_kind(name: &str) -> DialogKind {
    if name == "Bash" {
        DialogKind::Command
    } else if file_verbs(name).is_some() {
        DialogKind::File
    } else if name == "WebFetch" {
        DialogKind::Fetch
    } else {
        DialogKind::Other
    }
}

/// The kind that a dialog's heading (its first line, below the rule) tells: "Bash command", "Edit file", "Fetch"… While
/// dialogs wait in a row, the heading ends with their count ("Edit file      1 of 2").
fn heading_kind(heading: &str) -> DialogKind {
    let h = regex!(r"\s+\d+ of \d+$").replace(heading, "");
    let h = js::trim(&h);
    if regex!(r"^(Bash|Run) command\b").is_match(h) {
        DialogKind::Command
    } else if regex!(r"^((Edit|Create|Overwrite|Write) file|Edit notebook)$").is_match(h) {
        DialogKind::File
    } else if h == "Fetch" {
        DialogKind::Fetch
    } else {
        DialogKind::Other
    }
}

/// What Claude Code puts after the heading of a dialog about a call that is not the session's own: a subagent's, a
/// workflow's, a remote agent's or a plugin's ("Read file · from the general-purpose agent"). It goes on the lines
/// below when the heading's line has no room.
fn elsewhere(line: &str) -> bool {
    regex!(r"(^|\s)· from ").is_match(line)
}

/// The dashes that Claude Code draws above and below the command in its dialog.
fn is_dashes(line: &str) -> bool {
    regex!(r"^╌{8,}$").is_match(line)
}

/// What is compared with the screen: without the "│" left of a command's lines, spaces and line breaks (lines wrap).
fn flat(s: &str) -> String {
    let s = regex!(r"(?m)^\s*│ ?").replace_all(s, "");
    s.chars().filter(|c| !js::is_space(*c)).collect()
}

/// Whether lines of the screen show `text`. Where a line wraps, a space or a line break of the text is left out, or a
/// word is split; within a line, spaces must be where the text has them. `tail`: the lines may show only its end.
fn shows_text(lines: &[String], text: &str, tail: bool) -> bool {
    let pieces: Vec<String> = lines
        .iter()
        .map(|l| js::trim(&regex!(r"^\s*│ ?").replace(l, "")).to_string())
        .filter(|p| !p.is_empty())
        .collect();
    if pieces.is_empty() {
        return false;
    }
    let shown: Vec<String> = pieces
        .iter()
        .map(|p| {
            p.split(js::is_space)
                .filter(|w| !w.is_empty())
                .map(regex::escape)
                .collect::<Vec<_>>()
                .join("[ \\t]+")
        })
        .collect();
    let pattern = format!("{}{}\\s*$", if tail { "" } else { "^\\s*" }, shown.join("\\s*"));
    Regex::new(&pattern).is_ok_and(|re| re.is_match(text))
}

/// How Claude Code may show a file's path: from the folder Claude is in, whole, or from the home folder ("~/…").
fn shown_paths(file: &str, cwd: Option<&str>) -> Vec<String> {
    let mut out = vec![file.to_string()];
    if let Some(cwd) = cwd.filter(|c| !c.is_empty()) {
        let rel = relative(Path::new(cwd), Path::new(file));
        let rel = rel.to_string_lossy();
        if !rel.is_empty() && !rel.starts_with("..") && !Path::new(rel.as_ref()).is_absolute() {
            out.push(rel.into_owned());
        }
    }
    let home = home_dir();
    let home = home.to_string_lossy();
    if let Some(rest) = file.strip_prefix(&format!("{home}{MAIN_SEPARATOR}")) {
        out.push(format!("~{MAIN_SEPARATOR}{rest}"));
    }
    out
}

/// A string field of a tool input.
fn input_str<'a>(input: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    input.get(key).and_then(Value::as_str)
}

/// Whether Claude Code's permission dialog shows this call. A dialog about another agent's or a plugin's call shows
/// none of the session's. Its heading must be of the call's kind; when the dialog's top is above the screen, only a
/// command can be told (by its end). A command must be all that is drawn between the dashes above the question; a
/// file's path below the heading must be the call's, and its question must end with its tool's verb and the file's
/// name; a fetch's URL must be all that its "url:" shows; another tool, with one text in its input, must show
/// "Name(text)" between the dashes. An MCP tool never fits: Claude Code shows it by a name made for people ("demo —
/// Save Note Tool:"), not by its own.
fn dialog_shows(name: &str, input: &Map<String, Value>, cwd: Option<&str>, d: &DialogText) -> bool {
    let kind = call_kind(name);
    let dashes: Vec<usize> = d
        .lines
        .iter()
        .enumerate()
        .filter(|(_, l)| is_dashes(l))
        .map(|(i, _)| i)
        .collect();
    if !d.top {
        if kind != DialogKind::Command {
            return false;
        }
    } else {
        let head = &d.lines[..dashes.first().copied().unwrap_or(d.lines.len())];
        if head.iter().any(|l| elsewhere(l)) || heading_kind(d.lines.first().map_or("", String::as_str)) != kind {
            return false;
        }
    }
    // What is drawn between the last two dashes: a command, or another tool's call.
    let end = dashes.last().copied();
    let start = if dashes.len() >= 2 {
        Some(dashes[dashes.len() - 2])
    } else {
        None
    };
    let block: &[String] = match end {
        None => &[],
        Some(e) => &d.lines[start.map_or(0, |s| s + 1)..e],
    };
    match kind {
        DialogKind::Command => {
            let Some(command) = input_str(input, "command").filter(|s| !s.is_empty()) else {
                return false;
            };
            if end.is_none() || (start.is_none() && d.top) {
                return false;
            }
            shows_text(block, command, start.is_none())
        }
        DialogKind::File => {
            let file = input_str(input, "file_path").or_else(|| input_str(input, "notebook_path"));
            let question = d.lines.iter().rposition(|l| regex!(r"^\s*Do you want to ").is_match(l));
            let (Some(file), Some(first), Some(question)) = (file.filter(|f| !f.is_empty()), dashes.first(), question)
            else {
                return false;
            };
            let below = &d.lines[1.min(*first)..*first];
            let base = Path::new(file)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            shown_paths(file, cwd).iter().any(|p| shows_text(below, p, false))
                && file_verbs(name)
                    .unwrap_or_default()
                    .iter()
                    .any(|verb| shows_text(&d.lines[question..], &format!("Do you want to {verb} {base}?"), false))
        }
        DialogKind::Fetch => {
            // A long URL wraps: it goes on until the line of the prompt.
            let Some(url) = input_str(input, "url").filter(|u| !u.is_empty()) else {
                return false;
            };
            let Some(at) = d.lines.iter().position(|l| regex!(r"^\s*url: ").is_match(l)) else {
                return false;
            };
            let Some(until) = d
                .lines
                .iter()
                .enumerate()
                .position(|(i, l)| i > at && regex!(r"^\s*prompt: ").is_match(l))
            else {
                return false;
            };
            flat(&d.lines[at..until].join("\n")) == flat(&format!("url: {url}"))
        }
        DialogKind::Other => {
            let texts: Vec<&str> = input
                .values()
                .filter_map(Value::as_str)
                .filter(|v| !js::trim(v).is_empty())
                .collect();
            if texts.len() != 1 || start.is_none() {
                return false;
            }
            let shown = if name == "Read" {
                shown_paths(texts[0], cwd)
            } else {
                vec![texts[0].to_string()]
            };
            shown.iter().any(|v| shows_text(block, &format!("{name}({v})"), false))
        }
    }
}

/// The calls without a result that may have a permission dialog (a subagent's call is in its own transcript).
fn asking(calls: Option<&[OpenCall]>) -> impl Iterator<Item = &OpenCall> {
    calls
        .unwrap_or_default()
        .iter()
        .filter(|c| !NOT_ASKING.contains(&c.name.as_str()))
}

/// The call without a result that Claude Code's permission dialog shows (see dialog_shows); None when none does, or
/// when calls that differ do (the same call made twice counts as one).
pub fn shown_call<'a>(calls: Option<&'a [OpenCall]>, d: &DialogText) -> Option<&'a OpenCall> {
    let mut fit = asking(calls).filter(|c| dialog_shows(&c.name, &c.input, c.cwd.as_deref(), d));
    let first = fit.next()?;
    let same = |c: &OpenCall| {
        c.name == first.name
            && js::stringify(&Value::Object(c.input.clone())) == js::stringify(&Value::Object(first.input.clone()))
    };
    fit.all(same).then_some(first)
}

/// The call that Claude Code's permission dialog is about when gasho-daemon holds no hook for it (it restarted while
/// the dialog was open, or the hook timed out): the one the dialog on the screen shows, else the earliest of the calls
/// without a result (Claude Code asks about them in order). That is also the card while the screen shows a dialog that
/// none fits (a subagent's, for one): answering it then presses nothing and tells the person to answer in the terminal.
pub fn dialog_call<'a>(calls: Option<&'a [OpenCall]>, d: Option<&DialogText>) -> Option<&'a OpenCall> {
    d.and_then(|d| shown_call(calls, d)).or_else(|| asking(calls).next())
}

/// That call as a request that Gasho can answer by pressing the keys of Claude Code's dialog. Without the hook, "allow
/// from now on" is not offered: Claude Code's suggestion of a rule came with the hook.
pub fn open_permission_request(c: &OpenCall) -> PermissionRequestInfo {
    let input = Value::Object(c.input.clone());
    PermissionRequestInfo {
        browser: None,
        id: format!("{OPEN_DIALOG}{}", c.tool_use_id),
        tool_name: c.name.clone(),
        input: clip(&js::stringify_pretty(&input), MAX_INPUT),
        summary: Some(input_summary(Some(&input), 200)),
        at: Int(c.at.unwrap_or(0)),
        always: None,
        plan: None,
        questions: None,
        answer_as_message: None,
        unanswerable: None,
        screen: None,
    }
}

/// The message that answers Claude's questions once their dialog has been closed: each question (on one line) and its
/// answer, as question_answers makes them. Written to Claude on the person's behalf, in the language of Gasho's
/// screens.
pub fn answers_message(answers: &Map<String, Value>, asleep: bool) -> String {
    let why = if asleep {
        "さきほどの質問への答えです（質問を出したままセッションが休止したため、再開してから送っています）。"
    } else {
        "さきほどの質問への答えです（Gasho から答えたため、質問の画面は閉じました）。"
    };
    let mut lines = vec![why.to_string()];
    for (q, a) in answers {
        let one = crate::screen::squeeze(q);
        lines.push(format!(
            "- 「{}」→ {}",
            clip(js::trim(&one), 300),
            a.as_str().unwrap_or("")
        ));
    }
    lines.join("\n")
}

/// A plan's title: its first line with text, without Markdown's heading marks.
fn plan_title(plan: &str) -> String {
    let line = plan
        .split('\n')
        .map(|l| js::trim(&regex!(r"^\s*#+\s*").replace(l, "")).to_string())
        .find(|l| !l.is_empty());
    clip(&line.unwrap_or_default(), 200)
}

/// The requests held until they are answered (in Gasho, or elsewhere), oldest first. The methods that change them say
/// so, for the sessions to be sent again.
#[derive(Default)]
pub struct PermissionRequests {
    held: IndexMap<String, Held>,
    /// By session: the dialog last answered by its keys while its hook had not come (see answering_by_keys).
    keyed: HashMap<String, DialogText>,
}

impl PermissionRequests {
    /// A PermissionRequest hook: its reply is held until the request is answered here or elsewhere. Returns its id
    /// (None when it was answered at once, with no decision), and whether the requests changed.
    pub fn add(&mut self, payload: &Value, reply: HookReply, now: i64) -> (Option<String>, bool) {
        let (Some(session_id), Some(tool_name)) = (str_at(payload, "session_id"), str_at(payload, "tool_name")) else {
            let _ = reply.send(None);
            return (None, false);
        };
        if session_id.is_empty() || tool_name.is_empty() {
            let _ = reply.send(None);
            return (None, false);
        }
        let raw = match payload.get("tool_input") {
            None | Some(Value::Null) => json!({}),
            Some(v) => v.clone(),
        };
        let input = raw.as_object().cloned().unwrap_or_default();
        let cwd = str_at(payload, "cwd");
        if self.take_keyed(session_id, tool_name, &input, cwd) {
            let _ = reply.send(None);
            return (None, false);
        }
        let key = call_key(Some(tool_name), Some(&raw));
        // A question comes twice where the person's own hooks reach Gasho as well as the one its sessions bring (see
        // the question hook): one card, and its answer goes to both.
        if tool_name == "AskUserQuestion"
            && let Some(same) = self
                .held
                .values_mut()
                .find(|h| h.session_id == session_id && h.tool_name == tool_name && h.call_key == key)
        {
            same.replies.push(reply);
            return (Some(same.info.id.clone()), false);
        }
        let suggestions = always_suggestions(
            payload
                .get("permission_suggestions")
                .and_then(Value::as_array)
                .map_or(&[][..], Vec::as_slice),
        );
        let id = random_uuid();
        let questions = (tool_name == "AskUserQuestion")
            .then(|| asked_questions(&input))
            .flatten();
        let plan = (tool_name == "ExitPlanMode")
            .then(|| input.get("plan").and_then(Value::as_str))
            .flatten();
        let summary = match (&questions, plan) {
            (Some(q), _) => clip(q.first().map_or("", |x| x.question.as_str()), 200),
            (None, Some(p)) => plan_title(p),
            (None, None) => input_summary(Some(&raw), 200),
        };
        let info = PermissionRequestInfo {
            browser: None,
            id: id.clone(),
            tool_name: tool_name.into(),
            input: clip(&js::stringify_pretty(&raw), MAX_INPUT),
            summary: Some(summary),
            at: Int(now),
            always: always_label(&suggestions),
            questions,
            plan: plan.map(|p| clip(p, MAX_PLAN)),
            answer_as_message: None,
            unanswerable: None,
            screen: None,
        };
        self.held.insert(
            id.clone(),
            Held {
                info,
                session_id: session_id.into(),
                tool_name: tool_name.into(),
                input,
                cwd: cwd.map(String::from),
                call_key: key,
                suggestions,
                saw_waiting: false,
                replies: vec![reply],
                expired: false,
                terminal_only: false,
            },
        );
        (Some(id), true)
    }

    /// The requests waiting in a session, oldest first.
    pub fn of(&self, session_id: &str) -> Option<Vec<PermissionRequestInfo>> {
        let list: Vec<PermissionRequestInfo> = self
            .held
            .values()
            .filter(|h| h.session_id == session_id)
            .map(|h| {
                let mut info = h.info.clone();
                if h.expired {
                    if h.terminal_only {
                        info.unanswerable = Some(QuestionUnanswerable::Expired);
                    } else {
                        info.answer_as_message = Some(true);
                    }
                }
                info
            })
            .collect();
        (!list.is_empty()).then_some(list)
    }

    /// Whether the request `id` of the session is a question whose hook expired, and Gasho can no longer answer it.
    pub fn terminal_only(&self, session_id: &str, id: &str) -> bool {
        self.held
            .get(id)
            .is_some_and(|h| h.session_id == session_id && h.expired && h.terminal_only)
    }

    /// A question of the session whose hook expired (see Held::expired): its tool input, which the answers are read
    /// against. None for any other request.
    pub fn expired_question(&self, session_id: &str, id: &str) -> Option<Map<String, Value>> {
        self.held
            .get(id)
            .filter(|h| h.session_id == session_id && h.expired)
            .map(|h| h.input.clone())
    }

    /// An expired question that Gasho cannot answer: Claude Code's dialog is not where Gasho can reach it. Returns
    /// whether that changed.
    pub fn mark_terminal_only(&mut self, id: &str) -> bool {
        match self.held.get_mut(id) {
            Some(h) if h.expired && !h.terminal_only => {
                h.terminal_only = true;
                true
            }
            _ => false,
        }
    }

    /// Lets go of a request answered here by other means (an expired question, or a permission, answered on its dialog).
    /// Returns whether the requests changed.
    pub fn forget(&mut self, id: &str) -> bool {
        self.settle(id, None)
    }

    /// The dialog `d` of a session is about to be answered by its keys. Returns the request that its hook brought, to
    /// forget once they are pressed: the oldest that `d` shows, as a PermissionRequest does not name its call. When it
    /// has not come yet, it gets no decision as it comes (see add), unless Claude makes such a call again before (see
    /// observe).
    pub fn answering_by_keys(&mut self, session_id: &str, d: DialogText) -> Option<String> {
        let held = self
            .held
            .iter()
            .find(|(_, h)| h.session_id == session_id && dialog_shows(&h.tool_name, &h.input, h.cwd.as_deref(), &d))
            .map(|(id, _)| id.clone());
        if held.is_none() {
            self.keyed.insert(session_id.into(), d);
        }
        held
    }

    /// The keys of answering_by_keys could not be pressed: the dialog is still to be answered.
    pub fn not_answered_by_keys(&mut self, session_id: &str) {
        self.keyed.remove(session_id);
    }

    /// Whether the dialog last answered by its keys in a session, before its hook came, showed this call; it is
    /// forgotten then.
    fn take_keyed(&mut self, session_id: &str, tool_name: &str, input: &Map<String, Value>, cwd: Option<&str>) -> bool {
        let shown = self
            .keyed
            .get(session_id)
            .is_some_and(|d| dialog_shows(tool_name, input, cwd, d));
        if shown {
            self.keyed.remove(session_id);
        }
        shown
    }

    /// Answers a request from Gasho. `answers`: a question's, which "allow" needs; `mode`: the permission mode a plan
    /// approved goes on in; `message`: with "deny", what Claude is told, so that it goes on instead of stopping (a plan:
    /// it plans again). Err is an error message when the request is no longer waiting or the answer does not fit it;
    /// the request then stays as it was.
    pub fn answer(
        &mut self,
        session_id: &str,
        id: &str,
        decision: PermissionDecision,
        details: AnswerDetails,
    ) -> Result<(), String> {
        let Some(h) = self.held.get(id).filter(|h| h.session_id == session_id && !h.expired) else {
            return Err("この確認には、すでに答えられています。".into());
        };
        if decision == PermissionDecision::Always && h.suggestions.is_empty() {
            return Err("この確認では、今後も許可することはできません。".into());
        }
        let message = details.message.as_deref().map(js::trim).filter(|m| !m.is_empty());
        let body = if decision == PermissionDecision::Deny {
            match message {
                Some(m) => {
                    json!({ "behavior": "deny", "message": format!("{DENY_WITH_MESSAGE}\n{m}"), "interrupt": false })
                }
                None => json!({ "behavior": "deny", "message": DENY_MESSAGE, "interrupt": true }),
            }
        } else if h.tool_name == "AskUserQuestion" {
            if h.info.questions.is_none() {
                return Err(QUESTION_NOT_HERE.into());
            }
            let answers = question_answers(&h.input, details.answers.as_deref())?;
            let mut input = h.input.clone();
            input.insert("answers".into(), Value::Object(answers));
            json!({ "behavior": "allow", "updatedInput": input })
        } else if h.tool_name == "ExitPlanMode" {
            let mut body = json!({ "behavior": "allow", "updatedInput": h.input });
            if let Some(mode) = details.mode.filter(|m| matches!(m, PlanMode::Auto | PlanMode::Default)) {
                body["updatedPermissions"] = json!([{ "type": "setMode", "mode": mode, "destination": "session" }]);
            }
            body
        } else if decision == PermissionDecision::Always {
            json!({ "behavior": "allow", "updatedPermissions": h.suggestions })
        } else {
            json!({ "behavior": "allow" })
        };
        self.settle(
            id,
            Some(json!({ "hookSpecificOutput": { "hookEventName": "PermissionRequest", "decision": body } })),
        );
        Ok(())
    }

    /// Another hook of a session: a request answered elsewhere. The tool's PostToolUse (or its failure) settles the
    /// request for that call; a new prompt, the end of the turn or of the session settle all of the session's requests.
    /// Returns whether the requests changed.
    pub fn observe(&mut self, payload: &Value) -> bool {
        let Some(session_id) = str_at(payload, "session_id").filter(|s| !s.is_empty()) else {
            return false;
        };
        match str_at(payload, "hook_event_name") {
            Some("PostToolUse" | "PostToolUseFailure") => {
                let tool_name = str_at(payload, "tool_name");
                let key = call_key(tool_name, payload.get("tool_input"));
                let found = self
                    .held
                    .iter()
                    .find(|(_, h)| {
                        h.session_id == session_id && Some(h.tool_name.as_str()) == tool_name && h.call_key == key
                    })
                    .map(|(id, _)| id.clone());
                found.is_some_and(|id| self.settle(&id, None))
            }
            // The same call once more: the PermissionRequest that comes next is its own, not that of the dialog answered
            // by its keys.
            Some("PreToolUse") => {
                if let (Some(tool_name), Some(input)) = (
                    str_at(payload, "tool_name"),
                    payload.get("tool_input").and_then(Value::as_object),
                ) {
                    self.take_keyed(session_id, tool_name, input, str_at(payload, "cwd"));
                }
                false
            }
            Some("UserPromptSubmit" | "Stop" | "StopFailure" | "SessionEnd") => self.settle_session(session_id),
            _ => false,
        }
    }

    /// The session's status from Claude Code. A dialog keeps it "waiting"; once it has been seen waiting and is no
    /// longer, the dialog was answered (an interruption, for one, sends no hook). Before it has been seen waiting, the
    /// status may not have caught up with the request yet, so it settles nothing. Returns whether the requests changed.
    pub fn status(&mut self, session_id: &str, status: SessionStatus) -> bool {
        let mut settled = Vec::new();
        for (id, h) in self.held.iter_mut() {
            if h.session_id != session_id {
                continue;
            }
            if status == SessionStatus::Waiting {
                h.saw_waiting = true;
            } else if h.saw_waiting {
                settled.push(id.clone());
            }
        }
        let mut changed = false;
        for id in settled {
            changed |= self.settle(&id, None);
        }
        changed
    }

    /// Lets go of every request of a session (it ended). Returns whether the requests changed.
    pub fn settle_session(&mut self, session_id: &str) -> bool {
        self.keyed.remove(session_id);
        let ids: Vec<String> = self
            .held
            .iter()
            .filter(|(_, h)| h.session_id == session_id)
            .map(|(id, _)| id.clone())
            .collect();
        let mut changed = false;
        for id in ids {
            changed |= self.settle(&id, None);
        }
        changed
    }

    /// A hook's connection closed before an answer: Claude Code gave up on it (its timeout, or the session ended). While
    /// another hook of the same request still waits (see Held::replies), nothing changes. A question is kept, as expired:
    /// Claude Code goes on asking it in its own dialog, where Gasho can still answer it (see expired_question), until a
    /// hook or the session's status says it was answered or the session ended. Any other request is let go of. Returns
    /// what became of it; None when nothing changed.
    pub fn dropped(&mut self, id: &str) -> Option<Dropped> {
        let h = self.held.get_mut(id)?;
        if h.expired {
            return None;
        }
        h.replies.retain(|r| !r.is_closed());
        if !h.replies.is_empty() {
            return None;
        }
        let expired = h.tool_name == "AskUserQuestion" && h.info.questions.is_some();
        let out = Dropped {
            session_id: h.session_id.clone(),
            tool_name: h.tool_name.clone(),
            summary: h.info.summary.clone().unwrap_or_default(),
            expired,
        };
        if expired {
            h.expired = true;
        } else {
            self.held.shift_remove(id);
        }
        Some(out)
    }

    fn settle(&mut self, id: &str, body: Option<Value>) -> bool {
        let Some(h) = self.held.shift_remove(id) else {
            return false;
        };
        for reply in h.replies {
            let _ = reply.send(body.clone());
        }
        true
    }
}

#[cfg(test)]
mod tests;
