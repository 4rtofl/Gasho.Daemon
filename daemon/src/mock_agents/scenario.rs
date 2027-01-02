// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The scenarios the mock agents follow (mock_agents.rs), the same for Claude Code, Codex and Antigravity: what they
// answer a message with, and the sample conversation that is put back at each start of the daemon. No AI is asked.
//
// A scenario is a file of scenarios/ (docs/mock-agents.md), embedded by build.rs: its id, name and description, the
// agents that offer it, the words that choose it, and its steps. "/" offers it as /mock:<id>, and a message that names
// it there runs it; else the words of the message choose one, and the fallback answers the rest. What is written here
// is only the kinds of the steps (Step) and what they read from a file; each mock shows them as its agent does
// (claude.rs, codex.rs, agy.rs).
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::limits::Limit;
use super::orchestration::SUBTASKS;

/// The files of scenarios/, by name, as build.rs embeds them.
pub const FILES: &[(&str, &str)] = include!(concat!(env!("OUT_DIR"), "/mock_scenarios.rs"));

/// The sample files of samples/ that a step SendFile sends, by name, as build.rs embeds them.
pub const SAMPLES: &[(&str, &[u8])] = include!(concat!(env!("OUT_DIR"), "/mock_samples.rs"));

/// The bytes of the sample file `name`.
pub fn sample(name: &str) -> Option<&'static [u8]> {
    SAMPLES.iter().find(|(n, _)| *n == name).map(|(_, b)| *b)
}

/// What "/" lists a scenario as: this and its id.
pub const PREFIX: &str = "mock:";

/// What the agent says when the command it asked for is refused.
pub const DECLINED_TEXT: &str = "わかりました。コマンドは実行しませんでした。";

/// What the agent says when its question is not answered (refused, or answered with nothing), and when its plan is
/// refused with a message: the turn ends there.
pub const UNANSWERED_TEXT: &str = "わかりました。答えをいただけなかったので、ここで止めます。";
pub const PLAN_REFUSED_TEXT: &str = "わかりました。計画は進めずに、ここで止めます。";

/// What the agent says once work it left in the background has ended (Claude Code is told so, and answers).
pub fn ended_text(title: &str) -> String {
    format!("バックグラウンドの「{title}」が終わりました。")
}

/// What the text of a step is replaced in: the message (cut to 40 characters), and the words that choose the
/// scenarios of the agent, a line each. A text after a question also has ANSWER replaced, as the mock runs, with what
/// was answered, and one after a call of an orchestration tool SUBTASKS, with how the subtasks go.
const QUOTED: &str = "{quoted}";
const WORDS: &str = "{words}";
const ANSWER: &str = "{answer}";

/// What a text has replaced, as the mock runs, with what is switched on in the session (Switches).
const SWITCHES: &str = "{switches}";

/// What a text after a step "card" has replaced, as the file is read, with the line that places the card before it.
const CARD: &str = "{card}";

/// One thing the agent does in a turn.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    /// A text, written a piece at a time.
    Text(String),
    /// A command, run (as the mock says) without asking, or once it is allowed.
    Command { command: String, output: String, ask: bool },
    /// A tool of Gasho's MCP server (tool_answer), called with `input`, which answers `output`. A step "card" is one of
    /// g2_check, given a file of scenarios/ (`<name>.g2`).
    Tool { name: String, input: Value, output: String },
    /// `gasho-daemon session wait --for … --then …` (wait_command), run as the agent of a session Gasho started runs
    /// it: the turn is to go on later by itself (daemon/awaiting.rs).
    Wait { waits_for: String, then: String },
    /// `gasho-daemon automation edit <id> …` with these arguments, FOLDER in them replaced with the sample folder, run
    /// as Claude Code runs it in a Reaction's conversation (only Claude Code's scenarios): the Reaction of the session's
    /// folder (reactions/<id>) is defined over the control socket. Out of a Reaction's conversation, the mock says so
    /// (NOT_A_REACTION) and the turn ends.
    Automation(Vec<String>),
    /// A question with options, waited on: the texts after it have ANSWER replaced with the answer (answered). Not
    /// answered, the turn ends (UNANSWERED_TEXT).
    Question(Question),
    /// A plan to approve (Claude Code's ExitPlanMode; only Claude Code's scenarios): approved, the turn goes on;
    /// refused, it stops.
    Plan(String),
    /// IMAGE written at this path of the session's folder (write_image), before a text shows it. Not shown.
    Image(String),
    /// Sample files of samples/ (SAMPLES), sent to the person (Claude Code's SendUserFile; only Claude Code's
    /// scenarios). The mock puts them in its folder first.
    SendFile {
        files: Vec<String>,
        caption: Option<String>,
    },
    /// A command started in the background, which runs on after the turn and then ends with `output` (ended_text).
    /// `description` names it in the list of the work in the background, else its command does.
    Background(Background),
    /// A subagent (Claude Code's Agent; only Claude Code's scenarios), whose own conversation is written aside: it is
    /// given `prompt` and answers `result`. In the background, it runs on after the turn, as a command does.
    Subagent(Subagent),
    /// A tool of Gasho's MCP server that gasho-daemon answers, called with `input` by what gasho-daemon gave the session
    /// for it (mock_agents/screen.rs): a screen tool (senju::tools::NAMES), which gasho-daemon decides, asks the person
    /// about when it must, and sends to the Senju; or an orchestration tool (orchestration::NAMES), which starts and
    /// watches other sessions (mock_agents/orchestration.rs). Its answer is shown as the tool's. A session not given the
    /// tool says so (screen::no_tools_text), and the turn ends; so does a call refused (screen::refused_text), unless
    /// `may_refuse`, which goes on.
    Call {
        tool: String,
        input: Value,
        may_refuse: bool,
    },
    /// Sample pages written in the session's folder and handed over with html_show (mock_agents/html.rs), called as a
    /// step Screen calls its tool. The texts after it have html::LINE replaced with the line for the reply.
    Html(super::html::Pages),
    /// The session's next read of an older page of its conversation (transcript.get with before) fails with this
    /// message, once (only Claude Code's scenarios): the mock leaves a mark that gasho-daemon, with the mocks on, takes
    /// (mock_agents::fail_older_page). Not shown.
    OlderPageError(String),
    /// The agent puts the session in Plan, or leaves it, by itself.
    PlanMode(bool),
    /// The session goes on in the auto mode (only Claude Code's scenarios), in which it gives work in other folders.
    AutoMode,
    /// The usage limit of the model is marked as nearly used up, or the turn stops at it as the agent's do, unless
    /// another's is used up already (mock_agents/limits.rs).
    Limit(Limit),
    /// The turn fails with this message.
    Fail(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Background {
    pub command: String,
    pub output: String,
    pub description: Option<String>,
}

impl Background {
    /// What the list of the work in the background calls it.
    pub fn title(&self) -> &str {
        self.description.as_deref().unwrap_or(&self.command)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Subagent {
    pub description: String,
    /// What kind of subagent it is (Agent's subagent_type).
    pub kind: String,
    pub prompt: String,
    pub result: String,
    pub background: bool,
}

/// The kind of a subagent a step does not name.
pub const SUBAGENT_KIND: &str = "general-purpose";

/// A question that a step asks, with its options, one of which is picked (or something else written).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Question {
    /// A short heading: Claude Code's dialog and Gasho's card show it above the question.
    pub header: String,
    pub question: String,
    pub options: Vec<Choice>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Choice {
    pub label: String,
    #[serde(default)]
    pub description: String,
}

/// The kinds of the steps of a file: the key that names the kind, and the other keys the step may have.
const KINDS: [(&str, &[&str]); 21] = [
    ("text", &[]),
    ("text_file", &[]),
    ("command", &["output", "ask"]),
    ("tool", &["input"]),
    ("card", &["refused"]),
    ("screen", &["input", "may_refuse"]),
    ("html", &["files", "hold", "lose"]),
    ("orchestration", &["input"]),
    ("wait", &["then"]),
    ("automation", &[]),
    ("question", &["header", "options"]),
    ("plan", &[]),
    ("send_file", &["caption"]),
    ("background", &["output", "description"]),
    ("subagent", &["type", "prompt", "result", "in_background"]),
    ("image", &[]),
    ("older_page_error", &[]),
    ("plan_mode", &[]),
    ("auto_mode", &[]),
    ("limit", &[]),
    ("fail", &[]),
];

/// The kinds of steps only Claude Code shows: a scenario that has one is offered by Claude Code only.
const CLAUDE_ONLY: [&str; 6] = [
    "plan",
    "send_file",
    "subagent",
    "automation",
    "older_page_error",
    "auto_mode",
];

/// How many options a question has: as Claude Code's AskUserQuestion takes them.
const OPTIONS: std::ops::RangeInclusive<usize> = 2..=4;

/// What a step Automation's arguments have replaced with the sample folder.
pub const FOLDER: &str = "{folder}";

/// What the mock says for a step Automation out of a Reaction's conversation, ending the turn.
pub const NOT_A_REACTION: &str = "この会話は Reaction の会話ではないので、Reaction を決められません。Reactions の画面の「新しい Reaction」から作った会話で頼んでください。";

/// The arguments of `gasho-daemon automation` for a step Automation of the Reaction `id`.
pub fn automation_args(id: &str, args: &[String], folder: &str) -> Vec<String> {
    let mut all = vec!["edit".to_string(), id.to_string()];
    all.extend(args.iter().map(|a| a.replace(FOLDER, folder)));
    all
}

/// The command of a step Automation, as Claude Code writes it: `gasho-daemon automation` with `args`
/// (automation_args).
pub fn automation_command(args: &[String]) -> String {
    shlex::try_join(
        ["gasho-daemon", "automation"]
            .into_iter()
            .chain(args.iter().map(String::as_str)),
    )
    .expect("no NUL in a text of a file")
}

/// The command of a step Wait, as an agent writes it.
pub fn wait_command(waits_for: &str, then: &str) -> String {
    shlex::try_join(["gasho-daemon", "session", "wait", "--for", waits_for, "--then", then])
        .expect("no NUL in a text of a file")
}

/// What `gasho-daemon session wait` prints for the session `session_id` (control.rs).
pub fn wait_output(session_id: &str, waits_for: &str, then: &str) -> String {
    serde_json::to_string_pretty(&json!({ "sessionId": session_id, "for": waits_for, "then": then }))
        .unwrap_or_default()
}

/// A text after a question, with what was answered to it, and after a step Html, with the line that it gave (`html`).
pub fn answered(text: &str, answer: Option<&str>, html: Option<&str>) -> String {
    let put = |text: String, mark: &str, with: Option<&str>| match with {
        Some(w) => text.replace(mark, w),
        None => text,
    };
    put(put(text.to_string(), ANSWER, answer), super::html::LINE, html)
}

/// What is switched on in a session of a mock, by the inputs or by itself.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Switches {
    pub plan: bool,
    /// None in an agent without Fast.
    pub fast: Option<bool>,
    /// The goal it was given last.
    pub goal: Option<String>,
    /// It was given the orchestration tools.
    pub orchestration: bool,
}

impl Switches {
    /// A text of a scenario, with SWITCHES replaced with these, a line each.
    pub fn told(&self, text: &str) -> String {
        let on = |b: bool| if b { "オン" } else { "オフ" };
        let mut lines = vec![format!("- Plan：{}", on(self.plan))];
        lines.extend(self.fast.map(|f| format!("- Fast：{}", on(f))));
        lines.push(format!("- ゴール：{}", self.goal.as_deref().unwrap_or("なし")));
        let tools = if self.orchestration { "あり" } else { "なし" };
        lines.push(format!("- オーケストレーションの道具：{tools}"));
        text.replace(SWITCHES, &lines.join("\n"))
    }
}

/// The goal that `prompt` gives by the command /goal, as Claude Code, Antigravity and Qwen Code take it.
pub fn goal_of(prompt: &str) -> Option<String> {
    let goal = prompt.strip_prefix("/goal ")?.trim();
    (!goal.is_empty()).then(|| goal.to_string())
}

/// The PNG that a step Image writes: bars of four colours in a checked frame, 192 × 120.
pub const IMAGE: &[u8] = include_bytes!("mock-image.png");

/// Writes IMAGE at `rel` in the session's folder `cwd`, making the folders it needs. A mock writes it and goes on even
/// if it cannot: the screen then shows the image as a link.
pub fn write_image(cwd: &str, rel: &str) -> Result<(), String> {
    if !std::path::Path::new(cwd).is_absolute() {
        return Err(format!("the session's folder is not known: {cwd:?}"));
    }
    let file = std::path::Path::new(cwd).join(rel);
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    std::fs::write(&file, IMAGE).map_err(|e| format!("{}: {e}", file.display()))
}

/// The tools of Gasho's MCP server that a step can call, and what the server answers to their input, or why it
/// refuses it.
fn tool_answer(name: &str, input: &Value) -> Result<String, String> {
    match name {
        crate::mcp::SET_STEPS => match crate::steps::check(input) {
            Ok(_) => Ok(crate::steps::answer(input).0),
            Err(e) => Err(e.join(" ")),
        },
        _ => Err(format!("Gasho の MCP に {name} という道具はありません")),
    }
}

/// The agents a scenario is offered to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Agent {
    Claude,
    Codex,
    Antigravity,
}

impl Agent {
    pub const ALL: [Agent; 3] = [Agent::Claude, Agent::Codex, Agent::Antigravity];
}

/// A turn of the sample conversation: in which place, and the message it answers.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sample {
    pub order: i64,
    pub prompt: String,
}

/// A file of a scenario as written.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScenarioFile {
    id: String,
    name: String,
    description: String,
    agents: Vec<Agent>,
    order: i64,
    #[serde(default)]
    fallback: bool,
    #[serde(default)]
    words: Vec<String>,
    #[serde(default)]
    sample: Option<Sample>,
    steps: Vec<Map<String, Value>>,
}

/// A scenario, read and checked.
#[derive(Clone, Debug, PartialEq)]
pub struct Scenario {
    pub id: String,
    pub name: String,
    pub description: String,
    pub agents: Vec<Agent>,
    /// Where it is in the lists and among the words: the smaller first.
    pub order: i64,
    /// What answers a message that chooses no other.
    pub fallback: bool,
    pub words: Vec<String>,
    pub sample: Option<Sample>,
    /// Their texts before QUOTED and WORDS are replaced.
    pub steps: Vec<Step>,
}

impl Scenario {
    pub fn offered_to(&self, agent: Agent) -> bool {
        self.agents.contains(&agent)
    }

    /// What "/" lists it as.
    pub fn command(&self) -> String {
        format!("{PREFIX}{}", self.id)
    }

    /// Its description in the list of "/": its name, then what it does.
    pub fn listed(&self) -> String {
        format!("{}：{}", self.name, self.description)
    }
}

/// The scenarios, in their order.
#[derive(Debug)]
pub struct Scenarios(Vec<Scenario>);

/// The scenarios of FILES, read once. They are checked by the tests, which fail on a file that is not one.
pub fn all() -> &'static Scenarios {
    static ALL: OnceLock<Scenarios> = OnceLock::new();
    ALL.get_or_init(|| Scenarios::load(FILES).unwrap_or_else(|e| panic!("the mock agents' scenarios: {e}")))
}

/// A step as a file writes it; `files` are those of scenarios/, for `text_file`.
fn step_of(step: &Map<String, Value>, files: &[(&str, &str)]) -> Result<Step, String> {
    let named: Vec<&str> = KINDS
        .iter()
        .map(|(k, _)| *k)
        .filter(|k| step.contains_key(*k))
        .collect();
    let [kind] = named[..] else {
        let kinds: Vec<&str> = KINDS.iter().map(|(k, _)| *k).collect();
        return Err(format!(
            "歩みには、種類（{}）の鍵がちょうど 1 つ要ります：{}",
            kinds.join("・"),
            Value::Object(step.clone())
        ));
    };
    let more = KINDS.iter().find(|(k, _)| *k == kind).map_or(&[][..], |(_, m)| *m);
    if let Some(k) = step.keys().find(|k| k.as_str() != kind && !more.contains(&k.as_str())) {
        return Err(format!("{kind} の歩みに、知らない鍵 {k} があります"));
    }
    let string = |key: &str| -> Result<Option<String>, String> {
        match step.get(key) {
            None => Ok(None),
            Some(Value::String(s)) => Ok(Some(s.clone())),
            Some(v) => Err(format!("{key} は文字列です：{v}")),
        }
    };
    let text = |key: &str| string(key).map(Option::unwrap_or_default);
    let flag = |key: &str| match step.get(key) {
        None => Ok(false),
        Some(Value::Bool(b)) => Ok(*b),
        Some(v) => Err(format!("{key} は true か false です：{v}")),
    };
    let needed = |key: &str| -> Result<String, String> {
        let t = text(key)?;
        if t.trim().is_empty() {
            return Err(format!("{kind} の歩みには、空でない {key} が要ります"));
        }
        Ok(t)
    };
    Ok(match kind {
        "text" => Step::Text(text("text")?),
        "text_file" => {
            let name = text("text_file")?;
            let found = files.iter().find(|(n, _)| *n == name && !n.ends_with(".json"));
            let (_, body) = found.ok_or_else(|| format!("text_file の {name} が scenarios/ にありません"))?;
            Step::Text(body.trim_end().to_string())
        }
        "command" => Step::Command {
            command: text("command")?,
            output: text("output")?,
            ask: flag("ask")?,
        },
        "tool" => {
            let name = text("tool")?;
            let input = step.get("input").cloned().unwrap_or_else(|| json!({}));
            let output = tool_answer(&name, &input).map_err(|e| format!("{name} の歩み：{e}"))?;
            Step::Tool { name, input, output }
        }
        "card" => {
            let name = text("card")?;
            let found = files.iter().find(|(n, _)| *n == name && n.ends_with(".g2"));
            let (_, source) = found.ok_or_else(|| format!("card の {name} が scenarios/ にありません"))?;
            let refused = flag("refused")?;
            let (output, told) = crate::g2::check::answer(source);
            if told["ok"].as_bool() == Some(refused) {
                return Err(if refused {
                    format!("card の {name} は、g2_check を通ります（refused は、通らない文に付けます）")
                } else {
                    format!("card の {name} は、g2_check を通りません：{output}")
                });
            }
            Step::Tool {
                name: crate::g2::CHECK.into(),
                input: json!({ "source": source }),
                output,
            }
        }
        "screen" => {
            let tool = text("screen")?;
            let input = step.get("input").cloned().unwrap_or_else(|| json!({}));
            super::screen::check(&tool, &input).map_err(|e| format!("{tool} の歩み：{e}"))?;
            Step::Call {
                tool,
                input,
                may_refuse: flag("may_refuse")?,
            }
        }
        "html" => {
            let names = step.get("files").cloned().unwrap_or_default();
            let hold = step.get("hold").map_or(Some(0), Value::as_u64);
            let pages = super::html::Pages {
                path: text("html")?,
                files: serde_json::from_value(names)
                    .map_err(|_| "html の files は、scenarios/ のファイルの名前の並びです".to_string())?,
                hold: hold.ok_or("html の hold は、0 以上の整数です")?,
                lose: flag("lose")?,
            };
            pages.check(files)?;
            Step::Html(pages)
        }
        "orchestration" => {
            let tool = text("orchestration")?;
            let input = step.get("input").cloned().unwrap_or_else(|| json!({}));
            super::orchestration::check(&tool, &input)?;
            Step::Call {
                tool,
                input,
                may_refuse: false,
            }
        }
        "wait" => {
            let (waits_for, then) = (text("wait")?, text("then")?);
            if waits_for.trim().is_empty() || then.trim().is_empty() {
                return Err("wait の歩みには、待つもの（wait）と、終わったらすること（then）が要ります".into());
            }
            Step::Wait { waits_for, then }
        }
        "automation" => {
            let args: Vec<String> = serde_json::from_value(step["automation"].clone())
                .map_err(|_| "automation は、gasho-daemon automation edit <ID> の後ろの引数の並びです".to_string())?;
            if args.is_empty() || args.iter().any(|a| a.is_empty() || a.contains('\0')) {
                return Err("automation には、空でない引数が要ります".into());
            }
            Step::Automation(args)
        }
        "question" => {
            let q: Question =
                serde_json::from_value(Value::Object(step.clone())).map_err(|e| format!("question の歩み：{e}"))?;
            if q.question.trim().is_empty() || q.header.trim().is_empty() {
                return Err("question の歩みには、質問（question）と見出し（header）が要ります".into());
            }
            let labels: Vec<&str> = q.options.iter().map(|o| o.label.trim()).collect();
            let repeated = (1..labels.len()).any(|i| labels[..i].contains(&labels[i]));
            if !OPTIONS.contains(&labels.len()) || labels.iter().any(|l| l.is_empty()) || repeated {
                return Err(format!(
                    "question の options は {}〜{} 個で、label は空でなく、重ねずに書きます",
                    OPTIONS.start(),
                    OPTIONS.end()
                ));
            }
            Step::Question(q)
        }
        "plan" => {
            let plan = text("plan")?;
            if plan.trim().is_empty() {
                return Err("plan の歩みには、計画の文が要ります".into());
            }
            Step::Plan(plan)
        }
        "send_file" => {
            let files: Vec<String> = serde_json::from_value(step["send_file"].clone())
                .map_err(|_| "send_file は、samples/ のファイルの名前の並びです".to_string())?;
            if files.is_empty() {
                return Err("send_file には、送るファイルが要ります".into());
            }
            if let Some(f) = files.iter().find(|f| sample(f).is_none()) {
                return Err(format!("send_file の {f} が samples/ にありません"));
            }
            let caption = string("caption")?.filter(|c| !c.trim().is_empty());
            Step::SendFile { files, caption }
        }
        "background" => Step::Background(Background {
            command: needed("background")?,
            output: text("output")?,
            description: string("description")?.filter(|d| !d.trim().is_empty()),
        }),
        "subagent" => Step::Subagent(Subagent {
            description: needed("subagent")?,
            kind: string("type")?
                .filter(|t| !t.trim().is_empty())
                .unwrap_or_else(|| SUBAGENT_KIND.into()),
            prompt: needed("prompt")?,
            result: needed("result")?,
            background: flag("in_background")?,
        }),
        "image" => {
            let rel = text("image")?;
            let parts_ok = !rel.starts_with('/') && rel.split('/').all(|p| !p.is_empty() && p != "." && p != "..");
            if !parts_ok || !rel.ends_with(".png") {
                return Err(format!(
                    "image の歩みには、セッションのフォルダーの中の .png の相対パスを書きます：{rel:?}"
                ));
            }
            Step::Image(rel)
        }
        "older_page_error" => Step::OlderPageError(needed("older_page_error")?),
        "plan_mode" => Step::PlanMode(flag("plan_mode")?),
        "auto_mode" if flag("auto_mode")? => Step::AutoMode,
        "auto_mode" => return Err("auto_mode は true だけです".into()),
        "limit" => match text("limit")?.as_str() {
            "near" => Step::Limit(Limit::Near),
            "reached" => Step::Limit(Limit::Reached),
            other => return Err(format!("limit は near か reached です：{other:?}")),
        },
        "fail" => Step::Fail(text("fail")?),
        _ => unreachable!("a kind of KINDS"),
    })
}

/// The kind of a step, as its file names it; None for a text.
fn kind_of(step: &Step) -> Option<&'static str> {
    Some(match step {
        Step::Text(_) => return None,
        Step::Command { .. } => "command",
        Step::Tool { .. } => "tool",
        Step::Call { tool, .. } if gives(tool) => "orchestration",
        Step::Call { .. } => "screen",
        Step::Html(_) => "html",
        Step::Wait { .. } => "wait",
        Step::Automation(_) => "automation",
        Step::Question(_) => "question",
        Step::Plan(_) => "plan",
        Step::SendFile { .. } => "send_file",
        Step::Background(_) => "background",
        Step::Subagent(_) => "subagent",
        Step::Image(_) => "image",
        Step::OlderPageError(_) => "older_page_error",
        Step::PlanMode(_) => "plan_mode",
        Step::AutoMode => "auto_mode",
        Step::Limit(_) => "limit",
        Step::Fail(_) => "fail",
    })
}

/// Whether `tool` is one of the orchestration tools.
fn gives(tool: &str) -> bool {
    crate::orchestration::NAMES.contains(&tool)
}

/// A scenario of the file `name`, among `files`.
fn scenario_of(name: &str, text: &str, files: &[(&str, &str)]) -> Result<Scenario, String> {
    let f: ScenarioFile = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let valid = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
    if f.id.is_empty() || !f.id.chars().all(valid) {
        return Err(format!("id は英小文字・数字・- です：{}", f.id));
    }
    if name != format!("{}.json", f.id) {
        return Err(format!("ファイルの名前は、id の {}.json です", f.id));
    }
    if f.name.trim().is_empty() || f.description.trim().is_empty() {
        return Err("name と description が要ります".into());
    }
    if f.agents.is_empty() || (1..f.agents.len()).any(|i| f.agents[..i].contains(&f.agents[i])) {
        return Err("agents には、出すエージェントを 1 つ以上、重ねずに書きます".into());
    }
    if let Some(w) = f.words.iter().find(|w| w.is_empty() || w.to_lowercase() != **w) {
        return Err(format!("words は、空でない小文字の言葉です：{w:?}"));
    }
    if f.fallback && !f.words.is_empty() {
        return Err("fallback のシナリオは、言葉では選ばないので、words を持ちません".into());
    }
    let mut steps = f
        .steps
        .iter()
        .enumerate()
        .map(|(i, s)| step_of(s, files).map_err(|e| format!("steps[{i}]：{e}")))
        .collect::<Result<Vec<Step>, String>>()?;
    if steps.is_empty() {
        return Err("steps が要ります".into());
    }
    let mut placed: Option<String> = None;
    for (i, step) in steps.iter_mut().enumerate() {
        match step {
            Step::Tool { name, input, .. } if name == crate::g2::CHECK => {
                placed = input["source"].as_str().map(crate::g2::line_of);
            }
            Step::Text(t) if t.contains(CARD) => {
                let Some(line) = &placed else {
                    return Err(format!("{CARD} は、card の歩みより後の文にだけ書けます（steps[{i}]）"));
                };
                *t = t.replace(CARD, line);
            }
            _ => {}
        }
    }
    if steps[..steps.len() - 1].iter().any(|s| matches!(s, Step::Fail(_))) {
        return Err("fail の歩みは、最後にだけ置けます".into());
    }
    let asked = steps.iter().position(|s| matches!(s, Step::Question(_)));
    if let Some(i) = steps
        .iter()
        .position(|s| matches!(s, Step::Text(t) if t.contains(ANSWER)))
        && asked.is_none_or(|q| q > i)
    {
        return Err(format!(
            "{ANSWER} は、question の歩みより後の文にだけ書けます（steps[{i}]）"
        ));
    }
    let shown = steps.iter().position(|s| matches!(s, Step::Html(_)));
    let named = |s: &Step| matches!(s, Step::Text(t) if t.contains(super::html::LINE));
    if let Some(i) = steps.iter().position(named)
        && shown.is_none_or(|h| h > i)
    {
        return Err(format!(
            "{} は、html の歩みより後の文にだけ書けます（steps[{i}]）",
            super::html::LINE
        ));
    }
    let called = steps
        .iter()
        .position(|s| matches!(s, Step::Call { tool, .. } if gives(tool)));
    let told = steps
        .iter()
        .position(|s| matches!(s, Step::Text(t) if t.contains(SUBTASKS)));
    if let Some(i) = told
        && called.is_none_or(|c| c > i)
    {
        return Err(format!(
            "{SUBTASKS} は、orchestration の歩みより後の文にだけ書けます（steps[{i}]）"
        ));
    }
    if let Some(kind) = steps.iter().filter_map(kind_of).find(|k| CLAUDE_ONLY.contains(k))
        && f.agents != [Agent::Claude]
    {
        return Err(format!(
            "{kind} の歩みは Claude Code だけが見せるので、agents は [\"claude\"] にします"
        ));
    }
    if steps.iter().any(|s| matches!(s, Step::Background(_))) && f.agents.contains(&Agent::Antigravity) {
        return Err("background の歩みは、Antigravity が見せないので、agents に antigravity を入れません".into());
    }
    let live = |s: &Step| {
        matches!(
            s,
            Step::Wait { .. }
                | Step::Automation(_)
                | Step::Question(_)
                | Step::Plan(_)
                | Step::SendFile { .. }
                | Step::Background(_)
                | Step::Subagent(_)
                | Step::Image(_)
                | Step::Call { .. }
                | Step::Html(_)
                | Step::OlderPageError(_)
                | Step::PlanMode(_)
                | Step::AutoMode
                | Step::Limit(_)
        ) || matches!(s, Step::Text(t) if t.contains(SWITCHES))
    };
    if f.sample.is_some() && steps.iter().any(live) {
        return Err(
            "wait・automation・question・plan・send_file・background・subagent・image・screen・orchestration・html・older_page_error・plan_mode・auto_mode・limit の歩みと、{switches} のある text は、動いているところを見るものなので、sample に入れません"
                .into(),
        );
    }
    Ok(Scenario {
        id: f.id,
        name: f.name,
        description: f.description,
        agents: f.agents,
        order: f.order,
        fallback: f.fallback,
        words: f.words,
        sample: f.sample,
        steps,
    })
}

impl Scenarios {
    /// The scenarios of `files` (each `<id>.json`; the others are the texts a step names), or why one is not.
    pub fn load(files: &[(&str, &str)]) -> Result<Scenarios, String> {
        let mut out = Vec::new();
        for (name, text) in files.iter().filter(|(n, _)| n.ends_with(".json")) {
            out.push(scenario_of(name, text, files).map_err(|e| format!("{name}: {e}"))?);
        }
        out.sort_by(|a, b| (a.order, &a.id).cmp(&(b.order, &b.id)));
        let fallbacks: Vec<&Scenario> = out.iter().filter(|s| s.fallback).collect();
        match fallbacks[..] {
            [f] if Agent::ALL.iter().all(|a| f.offered_to(*a)) => {}
            [f] => {
                return Err(format!(
                    "{}.json: fallback のシナリオは、どのエージェントにも出します",
                    f.id
                ));
            }
            _ => return Err("fallback のシナリオが、ちょうど 1 つ要ります".into()),
        }
        Ok(Scenarios(out))
    }

    /// The scenarios `agent` offers, in their order.
    pub fn offered(&self, agent: Agent) -> impl Iterator<Item = &Scenario> {
        self.0.iter().filter(move |s| s.offered_to(agent))
    }

    #[cfg(test)]
    pub fn get(&self, id: &str) -> Option<&Scenario> {
        self.0.iter().find(|s| s.id == id)
    }

    fn fallback(&self) -> &Scenario {
        self.0.iter().find(|s| s.fallback).expect("one fallback (load)")
    }

    /// What `text` (or `skill`, the skill Codex was given with it) names after "/" as a scenario of `agent`
    /// (`/mock:<id>`); None when it names none.
    fn named(&self, text: &str, skill: Option<&str>, agent: Agent) -> Option<Named<'_>> {
        let slash = text
            .trim_start()
            .strip_prefix('/')
            .and_then(|t| t.split_whitespace().next());
        let name = skill.or(slash).filter(|n| n.starts_with(PREFIX))?;
        let id = &name[PREFIX.len()..];
        if let Some(s) = self.offered(agent).find(|s| s.id == id) {
            return Some(Named::One(s));
        }
        // The head of an id, typed and sent before "/" put the whole in the box, when it is that of one only.
        let starting: Vec<&Scenario> = self
            .offered(agent)
            .filter(|s| !id.is_empty() && s.id.starts_with(id))
            .collect();
        Some(match starting[..] {
            [s] => Named::One(s),
            _ => Named::Unknown {
                name: name.to_string(),
                several: starting.len() > 1,
            },
        })
    }

    /// The scenario that answers `text` in `agent`: the one it names after "/" (or `skill`, the skill Codex was given
    /// with it; the head of its id will do), else the first whose words it has, else the fallback.
    pub fn choose(&self, text: &str, skill: Option<&str>, agent: Agent) -> &Scenario {
        if let Some(Named::One(s)) = self.named(text, skill, agent) {
            return s;
        }
        let lower = text.to_lowercase();
        self.offered(agent)
            .find(|s| s.words.iter().any(|w| lower.contains(w.as_str())))
            .unwrap_or_else(|| self.fallback())
    }

    /// What the agent says to a `/mock:…` that names no scenario of `agent` (`name`): that there is none (or more than
    /// one with that head), and the scenarios it offers, as "/" lists them.
    fn unknown(&self, name: &str, several: bool, agent: Agent) -> String {
        let first = if several {
            format!("「/{name}」で始まるシナリオが、いくつかあります。")
        } else {
            format!("「/{name}」というシナリオはありません。")
        };
        let list: Vec<String> = self
            .offered(agent)
            .map(|s| format!("- `/{}`（{}）：{}", s.command(), s.name, s.description))
            .collect();
        format!(
            "{first}選べるシナリオは次のとおりです。入力欄で「/」を打つと並ぶので、そこから選んでください。\n\n{}",
            list.join("\n")
        )
    }

    /// The words that choose the scenarios of `agent`, as the fallback lists them: the first of each, and what it does.
    fn words(&self, agent: Agent) -> String {
        self.offered(agent)
            .filter_map(|s| Some(format!("- 「{}」：{}", s.words.first()?, s.description)))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The steps of `s` for the message `text`, and the tokens the turn counts. `n` is how many turns came before, so
    /// the context grows from turn to turn.
    pub fn answer(&self, s: &Scenario, text: &str, n: usize, agent: Agent) -> (Vec<Step>, Usage) {
        let quoted = clip(text.trim(), 40);
        let fill = |t: &str| {
            let t = t.replace(QUOTED, &quoted);
            if t.contains(WORDS) {
                t.replace(WORDS, &self.words(agent))
            } else {
                t
            }
        };
        let steps: Vec<Step> = s
            .steps
            .iter()
            .map(|step| match step {
                Step::Text(t) => Step::Text(fill(t)),
                other => other.clone(),
            })
            .collect();
        let usage = usage_of(text, &steps, n);
        (steps, usage)
    }
}

/// The tokens a turn counts that answers `text` with `steps`, after `n` turns.
fn usage_of(text: &str, steps: &[Step], n: usize) -> Usage {
    let said: u64 = steps
        .iter()
        .map(|s| match s {
            Step::Text(t) => t.chars().count() as u64,
            _ => 20,
        })
        .sum();
    Usage {
        input: 12 + text.chars().count() as u64,
        output: 40 + said,
        cache_read: 12_000 + 3_000 * n as u64,
        cache_creation: 1_500,
    }
}

/// What a `/mock:…` names.
enum Named<'a> {
    One(&'a Scenario),
    /// No scenario, or several with that head.
    Unknown {
        name: String,
        several: bool,
    },
}

/// The tokens a turn counts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Usage {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_creation: u64,
}

impl Usage {
    pub fn total(&self) -> u64 {
        self.input + self.output + self.cache_read + self.cache_creation
    }
}

/// The size of the context window the mocks report.
pub const CONTEXT_WINDOW: u64 = 200_000;

/// The answer of `agent` to a message (with `skill`, the skill Codex was given with it): the turn's steps and the
/// tokens it counts. `n` is how many turns came before.
pub fn reply_to(text: &str, skill: Option<&str>, n: usize, agent: Agent) -> (Vec<Step>, Usage) {
    let all = all();
    if let Some(Named::Unknown { name, several }) = all.named(text, skill, agent) {
        let steps = vec![Step::Text(all.unknown(&name, several, agent))];
        let usage = usage_of(text, &steps, n);
        return (steps, usage);
    }
    all.answer(all.choose(text, skill, agent), text, n, agent)
}

/// The sample conversation's title.
pub const SAMPLE_TITLE: &str = "モックの見本の会話";

/// `text` cut to `max` characters, with "…" when it was cut.
pub fn clip(text: &str, max: usize) -> String {
    let one_line: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one_line.chars().count() <= max {
        return one_line;
    }
    let mut s: String = one_line.chars().take(max).collect();
    s.push('…');
    s
}

/// The characters of a piece, and the most pieces a text is cut into.
const PIECE_CHARS: usize = 24;
const MAX_PIECES: usize = 240;

/// A text in the pieces that are written one after another (streaming): about 3 lines or 24 characters each. A text too
/// long for MAX_PIECES of them (the figures) is cut into larger ones, whatever their lines, to be written in about 12
/// seconds (the mocks wait a third of pace() after each).
pub fn pieces(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() > PIECE_CHARS * MAX_PIECES {
        let size = chars.len().div_ceil(MAX_PIECES);
        return chars.chunks(size).map(|c| c.iter().collect()).collect();
    }
    let mut out = Vec::new();
    let mut cur = String::new();
    for c in chars {
        cur.push(c);
        if (c == '\n' && cur.matches('\n').count() >= 3) || cur.chars().count() >= PIECE_CHARS {
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// How long the mocks wait between two steps or pieces: GASHO_MOCK_AGENTS_DELAY_MS, else 150 ms; no wait in tests.
pub fn pace() -> std::time::Duration {
    if cfg!(test) {
        return std::time::Duration::ZERO;
    }
    let ms = std::env::var(super::DELAY_ENV)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(150);
    std::time::Duration::from_millis(ms)
}

/// How long work left in the background runs on after the turn (each after the one before): 20 times pace(), 3
/// seconds with the default. In tests, long enough to see it listed while it runs.
pub fn background_time() -> std::time::Duration {
    if cfg!(test) {
        return std::time::Duration::from_millis(400);
    }
    pace() * 20
}

/// What happened in a turn, as the mocks of Codex and Antigravity keep it to give it back (their conversations
/// opened again).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Event {
    Text {
        id: String,
        text: String,
    },
    Command {
        id: String,
        command: String,
        output: String,
        /// completed, failed or declined.
        status: String,
    },
    /// A tool of Gasho's MCP server (Step::Tool, Step::Call), and its answer's text. `error`: it answered an error
    /// (a screen tool refused).
    Tool {
        id: String,
        name: String,
        input: Value,
        output: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        error: bool,
    },
    /// A question (Step::Question), and what was answered to it; None when it was not.
    Question {
        id: String,
        question: Question,
        answer: Option<String>,
    },
}

/// How a turn ended.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Outcome {
    InProgress,
    Completed,
    Failed,
    Interrupted,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Turn {
    pub id: String,
    pub prompt: String,
    pub events: Vec<Event>,
    pub outcome: Outcome,
    #[serde(default)]
    pub error: Option<String>,
    pub usage: Usage,
    pub started_ms: i64,
    #[serde(default)]
    pub completed_ms: Option<i64>,
}

/// A conversation of the mocks of Codex and Antigravity, one file each.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Conversation {
    pub id: String,
    pub cwd: String,
    #[serde(default)]
    pub name: Option<String>,
    pub created_ms: i64,
    pub updated_ms: i64,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    pub turns: Vec<Turn>,
}

impl Conversation {
    pub fn new(id: &str, cwd: &str, now: i64) -> Conversation {
        Conversation {
            id: id.into(),
            cwd: cwd.into(),
            name: None,
            created_ms: now,
            updated_ms: now,
            model: None,
            effort: None,
            turns: Vec::new(),
        }
    }

    /// The first message, as a preview.
    pub fn preview(&self) -> String {
        self.turns.first().map(|t| clip(&t.prompt, 80)).unwrap_or_default()
    }

    pub fn tokens(&self) -> Usage {
        self.turns.iter().fold(Usage::default(), |a, t| Usage {
            input: a.input + t.usage.input,
            output: a.output + t.usage.output,
            cache_read: a.cache_read + t.usage.cache_read,
            cache_creation: a.cache_creation + t.usage.cache_creation,
        })
    }

    /// The context the last turn used.
    pub fn context(&self) -> u64 {
        self.turns.last().map_or(0, |t| t.usage.total())
    }
}

/// A turn as it went with these steps: every command allowed, every question answered with its first option, every
/// plan approved.
fn turn_of(prompt: &str, (steps, usage): (Vec<Step>, Usage), id: &str, at: i64) -> Turn {
    let mut events = Vec::new();
    let mut outcome = Outcome::Completed;
    let mut error = None;
    let mut answer = None;
    for (i, step) in steps.into_iter().enumerate() {
        let id = format!("{id}-{i}");
        match step {
            Step::Text(text) => events.push(Event::Text {
                id,
                text: answered(&text, answer.as_deref(), None),
            }),
            Step::Wait { waits_for, then } => events.push(Event::Command {
                id: id.clone(),
                command: wait_command(&waits_for, &then),
                output: wait_output(&id, &waits_for, &then),
                status: "completed".into(),
            }),
            Step::Question(question) => {
                answer = question.options.first().map(|o| o.label.clone());
                events.push(Event::Question {
                    id,
                    question,
                    answer: answer.clone(),
                });
            }
            // Not in a sample (scenario_of).
            Step::Plan(_)
            | Step::SendFile { .. }
            | Step::Background(_)
            | Step::Subagent(_)
            | Step::Image(_)
            | Step::Call { .. }
            | Step::Html(_)
            | Step::Automation(_)
            | Step::OlderPageError(_)
            | Step::PlanMode(_)
            | Step::AutoMode
            | Step::Limit(_) => {}
            Step::Command { command, output, .. } => events.push(Event::Command {
                id,
                command,
                output,
                status: "completed".into(),
            }),
            Step::Tool { name, input, output } => events.push(Event::Tool {
                id,
                name,
                input,
                output,
                error: false,
            }),
            Step::Fail(m) => {
                outcome = Outcome::Failed;
                error = Some(m);
            }
        }
    }
    Turn {
        id: id.into(),
        prompt: prompt.into(),
        events,
        outcome,
        error,
        usage,
        started_ms: at,
        completed_ms: Some(at + 4_000),
    }
}

/// The turn of `agent` that answers `prompt`, as it went: every command allowed.
#[cfg(test)]
pub fn sample_turn(prompt: &str, n: usize, id: &str, at: i64, agent: Agent) -> Turn {
    turn_of(prompt, reply_to(prompt, None, n, agent), id, at)
}

/// The sample conversation for a mock of `agent`: `id`, in `cwd`, as if it ended an hour before `now`. Its turns are
/// the samples of the scenarios `agent` offers, in their order.
pub fn sample_conversation(id: &str, cwd: &str, now: i64, agent: Agent) -> Conversation {
    let start = now - 3_600_000;
    let all = all();
    let mut samples: Vec<(&Scenario, &Sample)> = all
        .offered(agent)
        .filter_map(|s| Some((s, s.sample.as_ref()?)))
        .collect();
    samples.sort_by_key(|(_, sample)| sample.order);
    let turns: Vec<Turn> = samples
        .iter()
        .enumerate()
        .map(|(n, (s, sample))| {
            let answer = all.answer(s, &sample.prompt, n, agent);
            turn_of(
                &sample.prompt,
                answer,
                &format!("sample-turn-{}", n + 1),
                start + n as i64 * 60_000,
            )
        })
        .collect();
    Conversation {
        id: id.into(),
        cwd: cwd.into(),
        name: Some(SAMPLE_TITLE.into()),
        created_ms: start,
        updated_ms: start + turns.len() as i64 * 60_000,
        model: None,
        effort: None,
        turns,
    }
}

/// A store of conversations: a folder with a file `<id>.json` for each.
pub struct Store {
    pub dir: std::path::PathBuf,
}

impl Store {
    pub fn new(dir: impl Into<std::path::PathBuf>) -> Store {
        Store { dir: dir.into() }
    }

    fn file(&self, id: &str) -> Option<std::path::PathBuf> {
        // An id is a name of a file here, never a path.
        (!id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'))
            .then(|| self.dir.join(format!("{id}.json")))
    }

    pub fn load(&self, id: &str) -> Option<Conversation> {
        let text = std::fs::read_to_string(self.file(id)?).ok()?;
        serde_json::from_str(&text).ok()
    }

    pub fn save(&self, c: &Conversation) -> Result<(), String> {
        let file = self.file(&c.id).ok_or_else(|| format!("not an id: {}", c.id))?;
        std::fs::create_dir_all(&self.dir).map_err(|e| format!("{}: {e}", self.dir.display()))?;
        let tmp = self.dir.join(format!(".{}.tmp", c.id));
        let text = serde_json::to_string(c).map_err(|e| e.to_string())?;
        std::fs::write(&tmp, text).map_err(|e| format!("{}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, &file).map_err(|e| format!("{}: {e}", file.display()))
    }

    /// Every conversation, the latest first.
    pub fn all(&self) -> Vec<Conversation> {
        let mut out: Vec<Conversation> = std::fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                let id = name.strip_suffix(".json").filter(|n| !n.starts_with('.'))?.to_string();
                self.load(&id)
            })
            .collect();
        out.sort_by_key(|a| std::cmp::Reverse(a.updated_ms));
        out
    }
}

/// What the tests of the mocks read of the scenarios.
#[cfg(test)]
pub mod testing {
    use super::*;

    /// The text of the file `name` of scenarios/.
    pub fn file(name: &str) -> &'static str {
        FILES.iter().find(|(n, _)| *n == name).expect(name).1
    }

    /// The command the scenario "ask" asks to run.
    pub fn asked_command() -> String {
        let steps = &all().get("ask").unwrap().steps;
        steps
            .iter()
            .find_map(|s| match s {
                Step::Command { command, ask: true, .. } => Some(command.clone()),
                _ => None,
            })
            .unwrap()
    }

    /// What the turn of the scenario "error" fails with.
    pub fn fail_message() -> String {
        match all().get("error").unwrap().steps.last() {
            Some(Step::Fail(m)) => m.clone(),
            s => panic!("{s:?}"),
        }
    }

    /// The input of the `i`th set_steps of the scenario "steps".
    pub fn set_steps_input(i: usize) -> Value {
        let steps = &all().get("steps").unwrap().steps;
        steps
            .iter()
            .filter_map(|s| match s {
                Step::Tool { input, .. } => Some(input.clone()),
                _ => None,
            })
            .nth(i)
            .unwrap()
    }

    /// The scenarios of scenarios/ and `more` files.
    pub fn with(more: &[(&'static str, &'static str)]) -> Scenarios {
        let files: Vec<(&str, &str)> = FILES.iter().chain(more).copied().collect();
        Scenarios::load(&files).unwrap()
    }

    /// A scenario of a file added to scenarios/, of the kinds of steps there are, offered by Claude Code and Codex.
    pub const ADDED: (&str, &str) = (
        "hello.json",
        r#"{ "id": "hello", "name": "あいさつ", "description": "あいさつを返す", "agents": ["claude", "codex"],
             "order": 900, "words": ["こんばんは"],
             "steps": [{ "text": "「{quoted}」、こんばんは。" }, { "command": "date", "output": "Sun Dec 13" },
                       { "text": "以上です。" }] }"#,
    );
}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;
    use crate::visuals::{CATALOG, VISUAL_LANG, check_visual};

    const IDS: [&str; 45] = [
        "plain",
        "handoff",
        "ask",
        "error",
        "limit",
        "long",
        "images",
        "figures",
        "g2-choose",
        "g2-move",
        "g2-draw",
        "g2-solid",
        "g2-sound",
        "g2-live",
        "g2-wrong",
        "steps",
        "wait",
        "question",
        "turn-done",
        "turn-ask",
        "plan",
        "files",
        "background",
        "subagent",
        "reaction",
        "screen",
        "screen-operate",
        "screen-refused",
        "older-page-error",
        "orchestrate-read",
        "orchestrate-worktree",
        "orchestrate-ask",
        "orchestrate-mixed",
        "orchestrate-limit",
        "orchestrate-near",
        "orchestrate-stop",
        "orchestrate-trust",
        "limit-near",
        "switches",
        "leave-plan",
        "html",
        "html-plan",
        "html-blocked",
        "html-making",
        "html-lost",
    ];

    fn figures() -> &'static str {
        file("figures.md").trim_end()
    }

    // The turns of the session screen: each of the two ends with a reply whose first line titles its turn by its mark,
    // as done and as a question.
    #[test]
    fn the_turns_that_end_done_and_asking_are_titled_by_the_mark_of_their_last_reply() {
        use gasho_protocol::TurnTitleState;
        for (id, title, state) in [
            ("turn-done", "フォルダーの中を見た", TurnTitleState::Done),
            ("turn-ask", "どちらの進め方にしますか", TurnTitleState::Ask),
        ] {
            let s = all().get(id).unwrap();
            assert!(Agent::ALL.iter().all(|a| s.offered_to(*a)), "{id}");
            let last = s.steps.iter().rev().find_map(|s| match s {
                Step::Text(t) => Some(t.as_str()),
                _ => None,
            });
            let made = last.and_then(crate::turn_titles::by_mark).unwrap();
            assert_eq!((made.text.as_str(), made.state), (title, state), "{id}");
        }
    }

    #[test]
    fn every_file_of_the_folder_is_embedded_and_read_as_a_scenario() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/src/mock_agents/scenarios");
        let mut on_disk: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        on_disk.sort();
        assert_eq!(FILES.iter().map(|(n, _)| n.to_string()).collect::<Vec<_>>(), on_disk);
        let ids: Vec<&str> = all().0.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, IDS);
        // The plan, the files, the subagents, the Reactions, the older page that fails and the folders not trusted only in
        // Claude Code; the work in the background in Claude Code and Codex.
        assert_eq!(all().offered(Agent::Claude).count(), 45);
        assert_eq!(all().offered(Agent::Codex).count(), 39);
        assert_eq!(all().offered(Agent::Antigravity).count(), 38);
        for id in [
            "plan",
            "files",
            "subagent",
            "reaction",
            "older-page-error",
            "orchestrate-trust",
        ] {
            assert!(!all().offered(Agent::Codex).any(|s| s.id == id), "{id}");
        }
        assert!(all().offered(Agent::Codex).any(|s| s.id == "background"));
        assert!(!all().offered(Agent::Antigravity).any(|s| s.id == "background"));
    }

    /// Why `files`, with the scenarios of scenarios/ but the one of the same name, are not scenarios.
    fn refused(more: &[(&str, &str)]) -> String {
        let mut files: Vec<(&str, &str)> = FILES
            .iter()
            .filter(|(n, _)| !more.iter().any(|(m, _)| m == n))
            .copied()
            .collect();
        files.extend(more);
        Scenarios::load(&files).expect_err("refused")
    }

    /// Questions of a step: of two options, and wrong ones.
    const Q2: &str = r#"{ "question": "?", "header": "h", "options": [{ "label": "a" }, { "label": "b" }] }"#;
    const Q1: &str = r#"{ "question": "?", "header": "h", "options": [{ "label": "a" }] }"#;
    const QSAME: &str = r#"{ "question": "?", "header": "h", "options": [{ "label": "a" }, { "label": " a" }] }"#;
    const QCOLOUR: &str =
        r#"{ "question": "?", "header": "h", "options": [{ "label": "a", "colour": 1 }, { "label": "b" }] }"#;

    fn one(id: &str, rest: &str) -> String {
        format!(r#"{{ "id": "{id}", "name": "名", "description": "説明", "agents": ["claude"], "order": 1{rest} }}"#)
    }

    #[test]
    fn a_file_of_a_wrong_shape_or_with_a_kind_of_step_not_known_is_refused() {
        let cases: Vec<(String, &str)> = vec![
            (one("x", r#", "steps": [{ "sleep": 3 }]"#), "種類"),
            (one("x", r#", "steps": [{ "wait": "CI" }]"#), "then"),
            (one("x", r#", "steps": [{ "wait": "CI", "then": " " }]"#), "then"),
            (one("x", r#", "steps": [{ "wait": 3, "then": "b" }]"#), "文字列"),
            (one("x", &format!(r#", "steps": [{Q1}]"#)), "options"),
            (one("x", &format!(r#", "steps": [{QSAME}]"#)), "options"),
            (one("x", &format!(r#", "steps": [{QCOLOUR}]"#)), "colour"),
            (one("x", r#", "steps": [{ "question": "?", "options": [] }]"#), "header"),
            (one("x", &format!(r#", "steps": [{{ "text": "{{answer}}" }}, {Q2}]"#)), "{answer}"),
            (one("x", r#", "steps": [{ "text": "{answer}" }]"#), "{answer}"),
            (one("x", r#", "steps": [{ "text": "{subtasks}" }, { "orchestration": "orchestration_collect" }]"#), "{subtasks}"),
            (one("x", r#", "steps": [{ "orchestration": "orchestration_nope" }]"#), "orchestration_nope"),
            (one("x", r#", "steps": [{ "orchestration": "orchestration_delegate" }]"#), "tasks"),
            (
                one("x", r#", "sample": { "order": 9, "prompt": "p" }, "steps": [{ "orchestration": "orchestration_roster" }]"#),
                "sample",
            ),
            (one("x", r#", "steps": [{ "plan": "" }]"#), "plan"),
            (one("x", r#", "steps": [{ "plan_mode": "off" }]"#), "plan_mode"),
            (one("x", r#", "steps": [{ "auto_mode": false }]"#), "auto_mode"),
            (
                r#"{ "id": "x", "name": "名", "description": "説明", "agents": ["claude", "codex"], "order": 1, "steps": [{ "auto_mode": true }] }"#.into(),
                "auto_mode",
            ),
            (
                one("x", r#", "sample": { "order": 9, "prompt": "p" }, "steps": [{ "plan_mode": true }]"#),
                "sample",
            ),
            (
                one("x", r#", "sample": { "order": 9, "prompt": "p" }, "steps": [{ "text": "{switches}" }]"#),
                "sample",
            ),
            (one("x", r#", "steps": [{ "automation": "--on" }]"#), "引数"),
            (one("x", r#", "steps": [{ "automation": [] }]"#), "引数"),
            (one("x", r#", "steps": [{ "automation": ["--on", ""] }]"#), "引数"),
            (
                r#"{ "id": "x", "name": "名", "description": "説明", "agents": ["claude", "codex"], "order": 1, "steps": [{ "automation": ["--on", "schedule"] }] }"#.into(),
                "automation",
            ),
            (
                r#"{ "id": "x", "name": "名", "description": "説明", "agents": ["claude", "codex"], "order": 1, "steps": [{ "plan": "p" }] }"#.into(),
                "plan",
            ),
            (
                one("x", &format!(r#", "sample": {{ "order": 9, "prompt": "p" }}, "steps": [{Q2}]"#)),
                "sample",
            ),
            (
                one("x", r#", "sample": { "order": 9, "prompt": "p" }, "steps": [{ "wait": "a", "then": "b" }]"#),
                "sample",
            ),
            (
                one("x", r#", "sample": { "order": 9, "prompt": "p" }, "steps": [{ "image": "a.png" }]"#),
                "sample",
            ),
            (one("x", r#", "steps": [{ "image": "/tmp/a.png" }]"#), "image"),
            (one("x", r#", "steps": [{ "html": "a" }]"#), "files"),
            (one("x", r#", "steps": [{ "html": "../a", "files": ["html-plan.html"] }]"#), "相対パス"),
            (
                one("x", r#", "steps": [{ "html": "a", "files": ["html-plan.html"], "hold": "1" }]"#),
                "hold",
            ),
            (
                one("x", r#", "steps": [{ "text": "{html}" }, { "html": "a", "files": ["html-plan.html"] }]"#),
                "{html}",
            ),
            (one("x", r#", "steps": [{ "image": "../a.png" }]"#), "image"),
            (one("x", r#", "steps": [{ "image": "a//b.png" }]"#), "image"),
            (one("x", r#", "steps": [{ "image": "a.txt" }]"#), "image"),
            (one("x", r#", "steps": [{ "image": "a.png", "alt": "b" }]"#), "alt"),
            (one("x", r#", "steps": [{ "send_file": [] }]"#), "send_file"),
            (one("x", r#", "steps": [{ "send_file": "gasho-mock-sample.png" }]"#), "send_file"),
            (one("x", r#", "steps": [{ "send_file": ["nope.png"] }]"#), "nope.png"),
            (one("x", r#", "steps": [{ "send_file": ["gasho-mock-sample.png"], "display": "a" }]"#), "display"),
            (
                r#"{ "id": "x", "name": "名", "description": "説明", "agents": ["claude", "codex"], "order": 1, "steps": [{ "send_file": ["gasho-mock-sample.png"] }] }"#.into(),
                "send_file",
            ),
            (one("x", r#", "steps": [{ "background": " " }]"#), "background"),
            (one("x", r#", "steps": [{ "background": "a", "seconds": 3 }]"#), "seconds"),
            (
                r#"{ "id": "x", "name": "名", "description": "説明", "agents": ["claude", "antigravity"], "order": 1, "steps": [{ "background": "a" }] }"#.into(),
                "antigravity",
            ),
            (one("x", r#", "steps": [{ "subagent": "a", "prompt": "p" }]"#), "result"),
            (one("x", r#", "steps": [{ "subagent": "a", "result": "r" }]"#), "prompt"),
            (
                one("x", r#", "steps": [{ "subagent": "a", "prompt": "p", "result": "r", "in_background": 1 }]"#),
                "in_background",
            ),
            (
                r#"{ "id": "x", "name": "名", "description": "説明", "agents": ["codex"], "order": 1, "steps": [{ "subagent": "a", "prompt": "p", "result": "r" }] }"#.into(),
                "subagent",
            ),
            (
                one("x", r#", "sample": { "order": 9, "prompt": "p" }, "steps": [{ "background": "a" }]"#),
                "sample",
            ),
            (one("x", r#", "steps": [{ "text": "a", "fail": "b" }]"#), "ちょうど 1 つ"),
            (one("x", r#", "steps": [{ "command": "ls", "outptu": "" }]"#), "outptu"),
            (one("x", r#", "steps": [{ "command": "ls", "ask": "yes" }]"#), "ask"),
            (one("x", r#", "steps": [{ "text": 3 }]"#), "文字列"),
            (one("x", r#", "steps": [{ "text_file": "nope.md" }]"#), "nope.md"),
            (one("x", r#", "steps": [{ "text_file": "plain.json" }]"#), "plain.json"),
            (one("x", r#", "steps": [{ "tool": "nope" }]"#), "nope"),
            (one("x", r#", "steps": [{ "tool": "set_steps", "input": {} }]"#), "set_steps"),
            (one("x", r#", "steps": [{ "fail": "a" }, { "text": "b" }]"#), "最後"),
            (one("x", r#", "steps": []"#), "steps"),
            (one("x", r#", "steps": [{ "text": "a" }], "colour": 1"#), "colour"),
            (one("x", r#", "steps": [{ "text": "a" }], "words": ["Hello"]"#), "小文字"),
            (one("x", r#""#), "steps"),
            (
                r#"{ "id": "x", "name": "名", "description": "説明", "agents": ["gemini"], "order": 1, "steps": [{ "text": "a" }] }"#.into(),
                "gemini",
            ),
            (
                r#"{ "id": "x", "name": "名", "description": "説明", "agents": [], "order": 1, "steps": [{ "text": "a" }] }"#.into(),
                "agents",
            ),
            (
                r#"{ "id": "x", "name": "", "description": "説明", "agents": ["codex"], "order": 1, "steps": [{ "text": "a" }] }"#.into(),
                "name",
            ),
            ("not json".into(), "x.json"),
        ];
        for (text, said) in &cases {
            let e = refused(&[("x.json", text)]);
            assert!(e.starts_with("x.json: ") && e.contains(said), "{text}\n{e}");
        }
        // The file is named after its id.
        assert!(refused(&[("y.json", &one("x", r#", "steps": [{ "text": "a" }]"#))]).contains("x.json"));
        // One fallback, offered to every agent.
        let e = refused(&[("x.json", &one("x", r#", "fallback": true, "steps": [{ "text": "a" }]"#))]);
        assert!(e.contains("ちょうど 1 つ"), "{e}");
        let plain = file("plain.json").replace("\n    \"codex\",", "");
        let e = refused(&[("plain.json", &plain)]);
        assert!(e.contains("どのエージェント"), "{e}");
    }

    #[test]
    fn a_scenario_of_the_kinds_of_steps_there_are_is_added_with_its_file_and_runs_where_it_is_offered() {
        let s = with(&[ADDED]);
        let listed: Vec<&str> = s.offered(Agent::Claude).map(|s| s.id.as_str()).collect();
        assert_eq!(listed.last(), Some(&"hello"));
        assert!(s.offered(Agent::Codex).any(|s| s.id == "hello"));
        assert!(!s.offered(Agent::Antigravity).any(|s| s.id == "hello"));
        for text in ["/mock:hello", "こんばんは"] {
            let hello = s.choose(text, None, Agent::Claude);
            assert_eq!(hello.id, "hello", "{text}");
            let (steps, _) = s.answer(hello, text, 0, Agent::Claude);
            assert_eq!(steps[0], Step::Text(format!("「{text}」、こんばんは。")));
            assert!(matches!(&steps[1], Step::Command { command, ask: false, .. } if command == "date"));
        }
        // Not where it is not offered; nor are its words listed there.
        assert_eq!(s.choose("/mock:hello", None, Agent::Antigravity).id, "plain");
        let (steps, _) = s.answer(s.choose("やあ", None, Agent::Codex), "やあ", 0, Agent::Codex);
        assert!(matches!(&steps[2], Step::Text(t) if t.contains("「こんばんは」：あいさつを返す")));
        let (steps, _) = s.answer(
            s.choose("やあ", None, Agent::Antigravity),
            "やあ",
            0,
            Agent::Antigravity,
        );
        assert!(matches!(&steps[2], Step::Text(t) if !t.contains("こんばんは")));
    }

    #[test]
    fn a_scenario_named_after_the_slash_or_by_the_skill_of_codex_runs_before_the_words() {
        for agent in Agent::ALL {
            for id in IDS.into_iter().filter(|id| all().get(id).unwrap().offered_to(agent)) {
                let text = format!("/mock:{id}");
                assert_eq!(all().choose(&text, None, agent).id, id, "{text}");
                assert_eq!(all().choose(&format!("  {text} 長い 許可"), None, agent).id, id);
            }
        }
        assert_eq!(all().choose("/mock:long", Some("mock:steps"), Agent::Codex).id, "steps");
        // Not where it is not offered.
        assert_eq!(all().choose("/mock:plan", None, Agent::Codex).id, "plain");
        assert_eq!(all().choose("/mock:plan", None, Agent::Antigravity).id, "plain");
        // Without the prefix, or not a scenario: the words choose, else the fallback.
        assert_eq!(all().choose("/long", None, Agent::Claude).id, "long");
        assert_eq!(all().choose("/ask", None, Agent::Claude).id, "plain");
        assert_eq!(all().choose("/mock:nope", None, Agent::Claude).id, "plain");
        assert_eq!(all().choose("話の中の /mock:ask", None, Agent::Claude).id, "plain");
    }

    // The head of an id, typed and sent before "/" put the whole in the box (Gasho.Web sends with Enter while its list
    // is open), runs the scenario when it is that of one only, of those the agent offers.
    #[test]
    fn the_head_of_an_id_runs_the_one_scenario_it_begins() {
        for agent in Agent::ALL {
            assert_eq!(all().choose("/mock:as", None, agent).id, "ask");
            assert_eq!(all().choose("/mock:qu 何か", None, agent).id, "question");
            let (steps, _) = reply_to("/mock:as", None, 0, agent);
            assert!(matches!(&steps[1], Step::Command { ask: true, .. }), "{steps:?}");
        }
        // "st": the steps only; "su": the subagent, in Claude Code; "s": several (the steps, the screens', the
        // subagent's).
        assert_eq!(all().choose("/mock:st", None, Agent::Codex).id, "steps");
        assert_eq!(all().choose("/mock:st", None, Agent::Claude).id, "steps");
        assert_eq!(all().choose("/mock:su", None, Agent::Claude).id, "subagent");
        assert_eq!(all().choose("/mock:s", None, Agent::Codex).id, "plain");
        assert_eq!(all().choose("/mock:s", None, Agent::Claude).id, "plain");
        assert_eq!(all().choose("/mock:pla", None, Agent::Claude).id, "plain");
        assert_eq!(all().choose("/mock:plan", None, Agent::Claude).id, "plan");
        assert_eq!(all().choose("/mock:pla", None, Agent::Codex).id, "plain");
        assert_eq!(all().choose("/mock:p", None, Agent::Codex).id, "plain");
        assert_eq!(all().choose("/mock:b", Some("mock:b"), Agent::Codex).id, "background");
    }

    // A /mock:… that names no scenario of the agent (or the head of more than one) is told so, with the scenarios the
    // agent offers, as "/" lists them: never the fallback's answer.
    #[test]
    fn a_mock_command_that_names_no_scenario_gets_the_list_of_those_the_agent_offers() {
        for agent in Agent::ALL {
            let several = match agent {
                Agent::Claude => ("/mock:p", "「/mock:p」で始まるシナリオが、いくつかあります。"),
                _ => ("/mock:w-", "「/mock:w-」というシナリオはありません。"),
            };
            for (text, first) in [
                ("/mock:nope", "「/mock:nope」というシナリオはありません。"),
                ("/mock:", "「/mock:」というシナリオはありません。"),
                several,
                ("  /mock:zz 長い 許可", "「/mock:zz」というシナリオはありません。"),
            ] {
                let (steps, usage) = reply_to(text, None, 0, agent);
                let [Step::Text(said)] = &steps[..] else {
                    panic!("{steps:?}")
                };
                assert!(said.starts_with(first), "{agent:?} {text}\n{said}");
                let listed: Vec<&str> = said.lines().filter(|l| l.starts_with("- `/mock:")).collect();
                let want: Vec<String> = all()
                    .offered(agent)
                    .map(|s| format!("- `/{}`（{}）：{}", s.command(), s.name, s.description))
                    .collect();
                assert_eq!(listed, want, "{agent:?}");
                assert!(usage.output > 40);
            }
        }
        // Not where it is not offered: the plan is none of Codex's.
        let (steps, _) = reply_to("/mock:plan", None, 0, Agent::Codex);
        assert!(
            matches!(&steps[..], [Step::Text(t)] if t.starts_with("「/mock:plan」というシナリオはありません。") && !t.contains("/mock:plan`"))
        );
        // Not a /mock:…: as before.
        let (steps, _) = reply_to("/ask", None, 0, Agent::Claude);
        assert!(matches!(&steps[1], Step::Command { command, .. } if command == "ls"));
    }

    /// The answers and the sample conversation as `replies.json` keeps them, the figures as "<figures.md>".
    fn hide(v: &mut Value) {
        match v {
            Value::String(s) if s == figures() => *s = "<figures.md>".into(),
            Value::Array(a) => a.iter_mut().for_each(hide),
            Value::Object(o) => o.values_mut().for_each(hide),
            _ => {}
        }
    }

    fn step_json(s: &Step) -> Value {
        match s {
            Step::Text(t) => json!({ "text": t }),
            Step::Command { command, output, ask } => json!({ "command": command, "output": output, "ask": ask }),
            Step::Tool { name, input, output } => json!({ "tool": name, "input": input, "output": output }),
            Step::Call {
                tool,
                input,
                may_refuse,
            } => json!({ "call": tool, "input": input, "may_refuse": may_refuse }),
            Step::Html(p) => json!({ "html": p.path, "files": p.files, "hold": p.hold, "lose": p.lose }),
            Step::Wait { waits_for, then } => json!({ "wait": waits_for, "then": then }),
            Step::Automation(args) => json!({ "automation": args }),
            Step::Question(q) => json!({ "question": q }),
            Step::Plan(p) => json!({ "plan": p }),
            Step::Image(rel) => json!({ "image": rel }),
            Step::SendFile { files, caption } => json!({ "send_file": files, "caption": caption }),
            Step::Background(b) => json!({ "background": b.command, "output": b.output, "description": b.description }),
            Step::Subagent(a) => json!({ "subagent": a.description, "type": a.kind, "prompt": a.prompt,
                                         "result": a.result, "in_background": a.background }),
            Step::OlderPageError(m) => json!({ "older_page_error": m }),
            Step::PlanMode(on) => json!({ "plan_mode": on }),
            Step::AutoMode => json!({ "auto_mode": true }),
            Step::Limit(l) => json!({ "limit": l }),
            Step::Fail(m) => json!({ "fail": m }),
        }
    }

    // The answers to messages with the words, and the sample conversation, as they were before the scenarios were files
    // (testdata/replies.json), but the line of the fallback that tells of "/".
    #[test]
    fn the_answers_by_the_words_and_the_sample_conversation_are_as_they_were() {
        let kept: Value = serde_json::from_str(include_str!("testdata/replies.json")).unwrap();
        for agent in Agent::ALL {
            for r in kept["replies"].as_array().unwrap() {
                let (prompt, n) = (r["prompt"].as_str().unwrap(), r["n"].as_u64().unwrap() as usize);
                let (steps, usage) = reply_to(prompt, None, n, agent);
                let mut got = json!({ "prompt": prompt, "n": n,
                                      "steps": steps.iter().map(step_json).collect::<Vec<_>>(), "usage": usage });
                hide(&mut got);
                assert_eq!(&got, r, "{agent:?} {prompt}");
            }
            let mut sample = serde_json::to_value(sample_conversation("s1", "/w", 10_000_000, agent)).unwrap();
            hide(&mut sample);
            assert_eq!(sample, kept["sample"], "{agent:?}");
        }
    }

    #[test]
    fn the_words_of_a_message_choose_its_scenario_and_the_fallback_tells_of_the_slash_and_the_words() {
        let reply = |t: &str| reply_to(t, None, 0, Agent::Claude).0;
        assert!(
            reply("許可をください")
                .iter()
                .any(|s| matches!(s, Step::Command { ask: true, .. }))
        );
        assert!(matches!(reply("Show me an ERROR").last(), Some(Step::Fail(m)) if *m == fail_message()));
        let long = vec![Step::Text(file("long.md").trim_end().into())];
        assert_eq!(reply("長い返事を"), long);
        for text in ["図を見せて", "Show me the VISUALS", "gasho-ui のブロックを"] {
            assert_eq!(reply(text), vec![Step::Text(figures().into())], "{text}");
        }
        // The first in their order comes first.
        assert_eq!(reply("長い返事で、図も"), long);
        let steps = reply("こんにちは");
        assert!(matches!(&steps[1], Step::Command { command, ask: false, .. } if command == "ls"));
        assert!(matches!(&steps[2], Step::Text(t) if t.contains("「/」") && t.contains("/mock:")));
        assert!(
            matches!(&steps[2], Step::Text(t) if t.contains("「許可」") && t.contains("「図」") && t.contains("「工程」"))
        );
        assert!(matches!(&steps[2], Step::Text(t) if t.contains("「画像」")));
    }

    // 4rtofl/Gasho.Daemon#512: it has words of others too, as of the limit it is handed on for.
    #[test]
    fn a_session_that_is_told_what_it_goes_on_with_takes_the_results_of_the_subtasks() {
        use crate::orchestration::handoff::Story;
        let limit = json!({ "agent": "codex", "window": { "minutes": 300 }, "kind": "reached" });
        let told = Story {
            name: "エラーの直し".into(),
            limit: serde_json::from_value(limit).unwrap(),
            goal: Some("長い図の工程を許可してほしい".into()),
            steps: None,
            subtasks: Vec::new(),
            said: Vec::new(),
        }
        .told();
        for agent in Agent::ALL {
            let (steps, _) = reply_to(&told, None, 0, agent);
            assert!(
                matches!(&steps[1], Step::Call { tool, .. } if tool == crate::orchestration::COLLECT),
                "{steps:?}"
            );
        }
    }

    /// The images of a text: what each `![…](…)` points to.
    fn images(text: &str) -> Vec<&str> {
        text.split("![")
            .skip(1)
            .filter_map(|r| r.split_once("](")?.1.split_once(')').map(|(p, _)| p))
            .collect()
    }

    // The scenario of the images: the PNG written in the session's folder before the text, then a text with it, an
    // image of the web at a commit, and one of a file that is not there. Its order is before the figures': a message
    // with the words of both chooses it.
    #[test]
    fn the_images_are_a_png_written_in_the_folder_one_of_the_web_and_one_not_there() {
        for agent in Agent::ALL {
            for text in ["画像を見せて", "Show me an IMAGE", "/mock:images", "図と画像"] {
                let (steps, _) = reply_to(text, None, 0, agent);
                let [Step::Image(rel), Step::Text(t)] = &steps[..] else {
                    panic!("{agent:?} {text}: {steps:?}");
                };
                assert_eq!(rel, "gasho-mock/mock-image.png");
                let found = images(t);
                assert_eq!(found.len(), 3, "{t}");
                assert_eq!(found[0], rel);
                assert!(
                    found[1].starts_with("https://raw.githubusercontent.com/4rtofl/Gasho.Web/")
                        && found[1]
                            .split('/')
                            .nth(5)
                            .is_some_and(|sha| sha.len() == 40 && sha.chars().all(|c| c.is_ascii_hexdigit())),
                    "{}",
                    found[1]
                );
                assert_eq!(found[2], "gasho-mock/missing-image.png");
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().to_str().unwrap();
        write_image(cwd, "gasho-mock/mock-image.png").unwrap();
        let png = std::fs::read(dir.path().join("gasho-mock/mock-image.png")).unwrap();
        assert_eq!(png, IMAGE);
        // A PNG of 192 × 120: its signature, then IHDR with the width and the height.
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n") && &png[12..16] == b"IHDR");
        assert_eq!(u32::from_be_bytes(png[16..20].try_into().unwrap()), 192);
        assert_eq!(u32::from_be_bytes(png[20..24].try_into().unwrap()), 120);
        assert!(png.ends_with(&[0, 0, 0, 0, b'I', b'E', b'N', b'D', 0xAE, 0x42, 0x60, 0x82]));
        // The one not there is not written.
        assert!(!dir.path().join("gasho-mock/missing-image.png").exists());
        // Not known, or not a folder: refused, and the mock goes on.
        assert!(write_image("", "gasho-mock/mock-image.png").is_err());
        let file = dir.path().join("a-file");
        std::fs::write(&file, "").unwrap();
        assert!(write_image(file.to_str().unwrap(), "gasho-mock/mock-image.png").is_err());
    }

    // The scenario of the steps: set_steps before the work and as each step starts, a command in each step, the steps
    // all done before the last words; each list one that set_steps takes, as Gasho's MCP server answers it.
    #[test]
    fn the_steps_are_written_with_set_steps_before_the_work_and_as_each_step_starts() {
        for text in ["工程に分けて", "Use STEPS", "stepper を見せて"] {
            assert!(
                reply_to(text, None, 0, Agent::Codex)
                    .0
                    .iter()
                    .any(|s| matches!(s, Step::Tool { name, .. } if name == crate::mcp::SET_STEPS)),
                "{text}"
            );
        }
        let (steps, _) = reply_to("工程に分けて調べて", None, 0, Agent::Codex);
        let kinds: Vec<&str> = steps
            .iter()
            .map(|s| match s {
                Step::Text(_) => "text",
                Step::Command { .. } => "command",
                Step::Tool { .. } => "set_steps",
                _ => "other",
            })
            .collect();
        assert_eq!(
            kinds,
            [
                "text",
                "set_steps",
                "command",
                "set_steps",
                "command",
                "set_steps",
                "set_steps",
                "text"
            ]
        );
        let done: Vec<usize> = steps
            .iter()
            .filter_map(|s| match s {
                Step::Tool { input, output, .. } => {
                    let taken = crate::steps::check(input).unwrap();
                    assert_eq!(*output, crate::steps::answer(input).0);
                    assert_eq!(taken.count, 3);
                    Some(taken.completed)
                }
                _ => None,
            })
            .collect();
        assert_eq!(done, [0, 1, 2, 3]);
    }

    /// The JSON of each gasho-ui block of `text`, in order.
    fn blocks(text: &str) -> Vec<&str> {
        text.split(&format!("```{VISUAL_LANG}\n"))
            .skip(1)
            .map(|rest| rest.split_once("\n```").expect("a closed block").0)
            .collect()
    }

    #[test]
    fn the_figures_are_every_component_of_the_catalog_as_visual_check_gives_them_and_a_last_one_it_refuses() {
        let all = blocks(figures());
        let (wrong, right) = all.split_last().unwrap();
        let mut shown = Vec::new();
        for json in right {
            let r = check_visual(json, true);
            assert!(r.ok && r.warnings.is_empty(), "{:?} {:?}\n{json}", r.errors, r.warnings);
            assert_eq!(r.block, Some(format!("```{VISUAL_LANG}\n{json}\n```")));
            // The numbers are made up, and each figure says so.
            let v: serde_json::Value = serde_json::from_str(json).unwrap();
            assert!(v["source"].as_str().unwrap().contains("見本"), "{json}");
            shown.extend(r.component);
        }
        // A component added to the catalog needs its figure here (scenarios/figures.md).
        let mut known: Vec<&str> = CATALOG.iter().map(|e| e.id).collect();
        known.sort();
        shown.sort();
        // A component may have more figures than one (the candlesticks with and without a name and an exchange).
        shown.dedup();
        assert_eq!(shown, known);
        let r = check_visual(wrong, true);
        assert!(!r.ok && !r.errors.is_empty());
        // The daemon cuts a text of 40,000 characters (MAX_TEXT of transcript.rs and codex_map.rs).
        assert!(figures().chars().count() < 40_000);
    }

    // 4rtofl/Gasho.Daemon#410: each of the interactive cards is checked before the reply that places it.
    #[test]
    fn the_scenarios_of_cards_place_a_text_that_g2_check_passed_and_one_places_tickets_that_did_not() {
        for agent in Agent::ALL {
            for id in IDS.iter().filter(|i| i.starts_with("g2-")) {
                let (steps, _) = reply_to(&format!("/mock:{id}"), None, 0, agent);
                let [Step::Tool { name, input, output }, Step::Text(said)] = &steps[..] else {
                    panic!("{id}: {steps:?}")
                };
                assert_eq!(name, crate::g2::CHECK);
                let mut cards = crate::g2::Cards::default();
                cards.add(input["source"].as_str().unwrap().to_string());
                let block = gasho_protocol::TranscriptBlock::Text {
                    text: said.clone(),
                    cards: None,
                    html: None,
                };
                let mut entries = vec![crate::g2::cards::assistant_for_tests(vec![block])];
                cards.attach(&mut entries);
                let gasho_protocol::TranscriptBlock::Text { cards, .. } = &entries[0].blocks[0] else {
                    panic!()
                };
                let placed = crate::g2::cards::tickets(said);
                if *id == "g2-wrong" {
                    assert!(output.starts_with("置けません。") && output.contains("5:"), "{output}");
                    assert_eq!((placed.len(), cards), (2, &None));
                } else {
                    let cards = cards.as_ref().expect(id);
                    assert_eq!((placed.len(), cards.len()), (1, 1), "{id}");
                    assert!(output.contains(&crate::g2::placed(&cards[0].ticket)), "{id}: {output}");
                }
            }
        }
    }

    // The scenarios that wait are chosen from "/" only: they have no words, so the fallback lists none of them, and its
    // answer is as it was.
    #[test]
    fn the_scenarios_that_wait_are_chosen_from_the_slash_and_say_what_was_answered() {
        for id in ["wait", "question", "plan"] {
            let s = all().get(id).unwrap();
            assert!(s.words.is_empty() && s.sample.is_none(), "{id}");
        }
        let kind = |s: &Step| match s {
            Step::Text(_) => "text",
            Step::Command { .. } => "command",
            Step::Wait { .. } => "wait",
            Step::Question(_) => "question",
            Step::Plan(_) => "plan",
            _ => "other",
        };
        for agent in Agent::ALL {
            // A command, the wait, then a long text of many lines and a list, which ends the turn.
            let (steps, _) = reply_to("/mock:wait", None, 0, agent);
            assert_eq!(
                steps.iter().map(kind).collect::<Vec<_>>(),
                ["text", "command", "wait", "text"]
            );
            let Some(Step::Text(last)) = steps.last() else { panic!() };
            assert!(last.lines().count() >= 10 && last.lines().filter(|l| l.starts_with("- ")).count() >= 3);
            // The texts after the question quote what was answered.
            let (steps, _) = reply_to("/mock:question", None, 0, agent);
            let at = steps.iter().position(|s| matches!(s, Step::Question(_))).unwrap();
            for s in &steps[at + 1..] {
                if let Step::Text(t) = s {
                    assert!(t.contains(ANSWER), "{t}");
                    assert!(answered(t, Some("表"), None).contains("「表」"), "{t}");
                }
            }
        }
        let (steps, _) = reply_to("/mock:plan", None, 0, Agent::Claude);
        assert_eq!(
            steps.iter().map(kind).collect::<Vec<_>>(),
            ["text", "plan", "text", "command", "text"]
        );
        // The command of the wait is one that its text cannot break.
        let c = wait_command("CI 'の' 結果", "直す \"すぐ\"");
        assert_eq!(
            shlex::split(&c).unwrap(),
            [
                "gasho-daemon",
                "session",
                "wait",
                "--for",
                "CI 'の' 結果",
                "--then",
                "直す \"すぐ\""
            ]
        );
    }

    #[test]
    fn the_same_message_gets_the_same_answer_and_the_context_grows_turn_by_turn() {
        let reply = |n| reply_to("やあ", None, n, Agent::Antigravity);
        assert_eq!(reply(1), reply(1));
        assert!(reply(2).1.total() > reply(1).1.total());
    }

    #[test]
    fn a_text_is_written_in_pieces_that_make_it_whole() {
        let long = file("long.md").trim_end();
        let p = pieces(long);
        assert!(p.len() > 5);
        assert_eq!(p.concat(), long);
        assert!(p.iter().all(|p| p.chars().count() <= PIECE_CHARS));
        // The figures, many times longer, in pieces enough to see a block half written, yet not for minutes.
        let p = pieces(figures());
        assert!((200..=MAX_PIECES).contains(&p.len()), "{}", p.len());
        assert_eq!(p.concat(), figures());
    }

    #[test]
    fn the_sample_conversation_has_a_plain_answer_an_allowed_command_the_figures_the_steps_and_an_error() {
        let c = sample_conversation("s1", "/w", 10_000_000, Agent::Claude);
        assert_eq!(c.turns.len(), 5);
        assert_eq!(c.turns[0].outcome, Outcome::Completed);
        assert!(c.turns[1].events.iter().any(
            |e| matches!(e, Event::Command { command, status, .. } if *command == asked_command() && status == "completed")
        ));
        assert!(matches!(&c.turns[2].events[..], [Event::Text { text, .. }] if text == figures()));
        assert_eq!(
            c.turns[3]
                .events
                .iter()
                .filter(|e| matches!(e, Event::Tool { name, .. } if name == crate::mcp::SET_STEPS))
                .count(),
            4
        );
        assert_eq!(c.turns[4].outcome, Outcome::Failed);
        assert_eq!(c.turns[4].error, Some(fail_message()));
        assert_eq!(c.name.as_deref(), Some(SAMPLE_TITLE));
        // Each sample is answered as its words choose.
        for t in &c.turns {
            assert_eq!(t.events, sample_turn(&t.prompt, 0, &t.id, 0, Agent::Claude).events);
        }
    }

    #[test]
    fn a_store_keeps_a_conversation_by_its_id_and_refuses_an_id_that_is_a_path() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        let c = sample_conversation("abc-1", "/w", 10_000_000, Agent::Codex);
        store.save(&c).unwrap();
        assert_eq!(store.load("abc-1"), Some(c.clone()));
        assert_eq!(store.all(), vec![c]);
        assert!(store.load("../x").is_none());
        assert!(store.save(&Conversation::new("../x", "/w", 0)).is_err());
    }
}
