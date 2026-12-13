// The script the mock agents follow (mock_agents.rs), the same for Claude Code, Codex and Antigravity: what they answer
// a message with, and the sample conversation that is put back at each start of the daemon. No AI is asked: the
// answer depends only on the words of the message.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// The words that choose a script, as the default answer lists them.
pub const ASK_WORDS: [&str; 3] = ["許可", "permission", "approve"];
pub const FAIL_WORDS: [&str; 2] = ["エラー", "error"];
pub const LONG_WORDS: [&str; 3] = ["長い", "long", "markdown"];
pub const FIGURE_WORDS: [&str; 3] = ["図", "visual", "gasho-ui"];
pub const STEPS_WORDS: [&str; 3] = ["工程", "steps", "stepper"];

/// The tool of Gasho's MCP server that the script of the steps calls (mcp.rs), on the server `gasho`.
pub const SET_STEPS: &str = crate::mcp::SET_STEPS;
/// The commands the script of the steps runs, one in each step that is not the last.
pub const READ_COMMAND: &str = "cat README.md";
const READ_OUTPUT: &str = "# 見本\n\nモックの見本のフォルダーです。";

/// The command the script asks to run: nothing runs it, the mock only says it did.
pub const ASKED_COMMAND: &str = "touch gasho-mock.txt";
pub const LISTED_COMMAND: &str = "ls";
const LISTED_OUTPUT: &str = "README.md\nsrc\ntests";

/// What the agent says when the command it asked for is refused.
pub const DECLINED_TEXT: &str = "わかりました。コマンドは実行しませんでした。";
/// What a failed turn says.
pub const FAIL_MESSAGE: &str = "モックのエラーです：筋書きどおりにターンを失敗させました。";

/// One thing the agent does in a turn.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    /// A text, written a piece at a time.
    Text(String),
    /// A command, run (as the mock says) without asking, or once it is allowed.
    Command { command: String, output: String, ask: bool },
    /// A tool of Gasho's MCP server (SET_STEPS), called with `input`, which answers `output`.
    Tool { name: String, input: Value, output: String },
    /// The turn fails with this message.
    Fail(String),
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

/// The answer to a message: the turn's steps and the tokens it counts. `n` is how many turns came before, so the
/// context grows from turn to turn.
pub fn reply_to(text: &str, n: usize) -> (Vec<Step>, Usage) {
    let lower = text.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| lower.contains(w));
    let quoted = clip(text.trim(), 40);
    let steps = if has(&ASK_WORDS) {
        vec![
            Step::Text(format!(
                "「{quoted}」ですね。ファイルを作るので、コマンドの実行の許可を求めます。"
            )),
            Step::Command {
                command: ASKED_COMMAND.into(),
                output: String::new(),
                ask: true,
            },
            Step::Text("gasho-mock.txt を作りました（モックなので、実際には何も実行していません）。".into()),
        ]
    } else if has(&FAIL_WORDS) {
        vec![
            Step::Text(format!(
                "「{quoted}」を受け取りました。このあと、筋書きどおりにエラーで止まります。"
            )),
            Step::Fail(FAIL_MESSAGE.into()),
        ]
    } else if has(&LONG_WORDS) {
        vec![Step::Text(LONG_TEXT.into())]
    } else if has(&FIGURE_WORDS) {
        vec![Step::Text(FIGURES_TEXT.trim_end().into())]
    } else if has(&STEPS_WORDS) {
        steps_script(&quoted)
    } else {
        vec![
            Step::Text(format!("「{quoted}」を受け取りました。フォルダーの中を見てみます。")),
            Step::Command {
                command: LISTED_COMMAND.into(),
                output: LISTED_OUTPUT.into(),
                ask: false,
            },
            Step::Text(DEFAULT_TEXT.into()),
        ]
    };
    let chars = text.chars().count() as u64;
    let said: u64 = steps
        .iter()
        .map(|s| match s {
            Step::Text(t) => t.chars().count() as u64,
            _ => 20,
        })
        .sum();
    let usage = Usage {
        input: 12 + chars,
        output: 40 + said,
        cache_read: 12_000 + 3_000 * n as u64,
        cache_creation: 1_500,
    };
    (steps, usage)
}

/// The titles of the steps of the script of the steps.
pub const STEP_TITLES: [&str; 3] = ["フォルダーの中を見る", "README を読む", "わかったことをまとめる"];

/// The list of steps that set_steps is given when `done` of STEP_TITLES are done, and the next is at work.
pub fn steps_input(done: usize) -> Value {
    let steps: Vec<Value> = STEP_TITLES
        .iter()
        .enumerate()
        .map(|(i, title)| {
            let status = match i.cmp(&done) {
                std::cmp::Ordering::Less => "completed",
                std::cmp::Ordering::Equal => "in_progress",
                std::cmp::Ordering::Greater => "pending",
            };
            json!({ "title": title, "status": status })
        })
        .collect();
    json!({ "steps": steps })
}

/// set_steps with the steps when `done` of them are done, answered as Gasho's MCP server answers.
fn set_steps(done: usize) -> Step {
    let input = steps_input(done);
    let output = crate::steps::answer(&input).0;
    Step::Tool {
        name: SET_STEPS.into(),
        input,
        output,
    }
}

/// The script of the steps (the Beta feature work-steps): the steps written with set_steps before the work, and again
/// as each step starts, a command in each, and the steps all done before the last words.
fn steps_script(quoted: &str) -> Vec<Step> {
    vec![
        Step::Text(format!("「{quoted}」ですね。工程に分けて進めます。")),
        set_steps(0),
        Step::Command {
            command: LISTED_COMMAND.into(),
            output: LISTED_OUTPUT.into(),
            ask: false,
        },
        set_steps(1),
        Step::Command {
            command: READ_COMMAND.into(),
            output: READ_OUTPUT.into(),
            ask: false,
        },
        set_steps(2),
        set_steps(STEP_TITLES.len()),
        Step::Text(STEPS_TEXT.into()),
    ]
}

const STEPS_TEXT: &str = "工程を終えました（モックなので、実際には何も実行していません）。\n\n\
- フォルダーには README.md・src・tests がある\n\
- README.md は、見本のフォルダーだと書いている";

const DEFAULT_TEXT: &str = "これはモックのエージェントの返事です。AI は呼んでいません。\n\n\
文に次の言葉を入れると、筋書きが変わります。\n\n\
- 「許可」：コマンドの実行の許可を求める\n\
- 「エラー」：ターンをエラーで止める\n\
- 「長い」：表やコードを含む長い返事を、少しずつ書く\n\
- 「図」：返答で使える図（gasho-ui）を 1 つずつ並べる\n\
- 「工程」：工程を set_steps で書きながら、工程ごとにコマンドを実行する";

const LONG_TEXT: &str = "長い返事の見本です。少しずつ書いていきます。\n\n\
## 表\n\n\
| 部品 | 役目 |\n\
| --- | --- |\n\
| daemon | エージェントを動かす |\n\
| hub | daemon と画面をつなぐ |\n\
| web | 会話の画面 |\n\n\
## コード\n\n\
```rust\n\
fn main() {\n    println!(\"モックの見本です\");\n}\n\
```\n\n\
## 箇条書き\n\n\
1. 送った文が届く\n\
2. 返事が少しずつ出る\n\
3. 使用量が増える\n\n\
以上で、長い返事の見本は終わりです。";

/// Every component of a gasho-ui block (visuals::CATALOG) with made-up numbers, each block as visual_check gives it,
/// then one of a wrong shape: how the screens show what they cannot draw.
const FIGURES_TEXT: &str = include_str!("figures.md");

/// The messages of the sample conversation, in order: a plain answer, a command that was allowed, the figures, the
/// steps, and an error.
pub const SAMPLE_PROMPTS: [&str; 5] = [
    "このフォルダーに何があるか見てください",
    "見本のファイルを作ってください（許可を求めて）",
    "返答で使える図を見せてください",
    "工程に分けて、このフォルダーを調べてください",
    "エラーになる場合も見せてください",
];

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
    let ms = std::env::var("GASHO_MOCK_AGENTS_DELAY_MS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(150);
    std::time::Duration::from_millis(ms)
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
    /// A tool of Gasho's MCP server (Step::Tool).
    Tool {
        id: String,
        name: String,
        input: Value,
        output: String,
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

/// A turn of the sample conversation as it went: every command allowed.
pub fn sample_turn(prompt: &str, n: usize, id: &str, at: i64) -> Turn {
    let (steps, usage) = reply_to(prompt, n);
    let mut events = Vec::new();
    let mut outcome = Outcome::Completed;
    let mut error = None;
    for (i, step) in steps.into_iter().enumerate() {
        let id = format!("{id}-{i}");
        match step {
            Step::Text(text) => events.push(Event::Text { id, text }),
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

/// The sample conversation for a mock of Codex or Antigravity: `id`, in `cwd`, as if it ended an hour before `now`.
pub fn sample_conversation(id: &str, cwd: &str, now: i64) -> Conversation {
    let start = now - 3_600_000;
    let turns: Vec<Turn> = SAMPLE_PROMPTS
        .iter()
        .enumerate()
        .map(|(n, p)| sample_turn(p, n, &format!("sample-turn-{}", n + 1), start + n as i64 * 60_000))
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
        out.sort_by(|a, b| b.updated_ms.cmp(&a.updated_ms));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::visuals::{CATALOG, VISUAL_LANG, check_visual};

    #[test]
    fn the_words_of_a_message_choose_its_script() {
        let (steps, _) = reply_to("許可をください", 0);
        assert!(steps.iter().any(|s| matches!(s, Step::Command { ask: true, .. })));
        let (steps, _) = reply_to("Show me an ERROR", 0);
        assert!(matches!(steps.last(), Some(Step::Fail(m)) if m == FAIL_MESSAGE));
        let (steps, _) = reply_to("長い返事を", 0);
        assert_eq!(steps, vec![Step::Text(LONG_TEXT.into())]);
        for text in ["図を見せて", "Show me the VISUALS", "gasho-ui のブロックを"] {
            assert_eq!(
                reply_to(text, 0).0,
                vec![Step::Text(FIGURES_TEXT.trim_end().into())],
                "{text}"
            );
        }
        // The words that were there before come first.
        let (steps, _) = reply_to("長い返事で、図も", 0);
        assert_eq!(steps, vec![Step::Text(LONG_TEXT.into())]);
        let (steps, _) = reply_to("こんにちは", 0);
        assert!(matches!(&steps[1], Step::Command { command, ask: false, .. } if command == LISTED_COMMAND));
        assert!(
            matches!(&steps[2], Step::Text(t) if t.contains("「許可」") && t.contains("「図」") && t.contains("「工程」"))
        );
    }

    // The script of the steps: set_steps before the work and as each step starts, a command in each step, the steps
    // all done before the last words; each list one that set_steps takes, as Gasho's MCP server answers it.
    #[test]
    fn the_steps_are_written_with_set_steps_before_the_work_and_as_each_step_starts() {
        for text in ["工程に分けて", "Use STEPS", "stepper を見せて"] {
            assert!(
                reply_to(text, 0)
                    .0
                    .iter()
                    .any(|s| matches!(s, Step::Tool { name, .. } if name == SET_STEPS)),
                "{text}"
            );
        }
        let (steps, _) = reply_to("工程に分けて調べて", 0);
        let kinds: Vec<&str> = steps
            .iter()
            .map(|s| match s {
                Step::Text(_) => "text",
                Step::Command { .. } => "command",
                Step::Tool { .. } => "set_steps",
                Step::Fail(_) => "fail",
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
                    assert_eq!(taken.count, STEP_TITLES.len());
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
        let all = blocks(FIGURES_TEXT);
        let (wrong, right) = all.split_last().unwrap();
        let mut shown = Vec::new();
        for json in right {
            let r = check_visual(json);
            assert!(r.ok && r.warnings.is_empty(), "{:?} {:?}\n{json}", r.errors, r.warnings);
            assert_eq!(r.block, Some(format!("```{VISUAL_LANG}\n{json}\n```")));
            // The numbers are made up, and each figure says so.
            let v: serde_json::Value = serde_json::from_str(json).unwrap();
            assert!(v["source"].as_str().unwrap().contains("見本"), "{json}");
            shown.extend(r.component);
        }
        // A component added to the catalog needs its figure here (figures.md).
        let mut known: Vec<&str> = CATALOG.iter().map(|e| e.id).collect();
        known.sort();
        shown.sort();
        assert_eq!(shown, known);
        let r = check_visual(wrong);
        assert!(!r.ok && !r.errors.is_empty());
        // The daemon cuts a text of 40,000 characters (MAX_TEXT of transcript.rs and codex_map.rs).
        assert!(FIGURES_TEXT.chars().count() < 40_000);
    }

    #[test]
    fn the_same_message_gets_the_same_answer_and_the_context_grows_turn_by_turn() {
        assert_eq!(reply_to("やあ", 1), reply_to("やあ", 1));
        assert!(reply_to("やあ", 2).1.total() > reply_to("やあ", 1).1.total());
    }

    #[test]
    fn a_text_is_written_in_pieces_that_make_it_whole() {
        let p = pieces(LONG_TEXT);
        assert!(p.len() > 5);
        assert_eq!(p.concat(), LONG_TEXT);
        assert!(p.iter().all(|p| p.chars().count() <= PIECE_CHARS));
        // The figures, many times longer, in pieces enough to see a block half written, yet not for minutes.
        let p = pieces(FIGURES_TEXT);
        assert!((200..=MAX_PIECES).contains(&p.len()), "{}", p.len());
        assert_eq!(p.concat(), FIGURES_TEXT);
    }

    #[test]
    fn the_sample_conversation_has_a_plain_answer_an_allowed_command_the_figures_the_steps_and_an_error() {
        let c = sample_conversation("s1", "/w", 10_000_000);
        assert_eq!(c.turns.len(), 5);
        assert_eq!(c.turns[0].outcome, Outcome::Completed);
        assert!(c.turns[1].events.iter().any(
            |e| matches!(e, Event::Command { command, status, .. } if command == ASKED_COMMAND && status == "completed")
        ));
        assert!(matches!(&c.turns[2].events[..], [Event::Text { text, .. }] if text == FIGURES_TEXT.trim_end()));
        assert_eq!(
            c.turns[3]
                .events
                .iter()
                .filter(|e| matches!(e, Event::Tool { name, .. } if name == SET_STEPS))
                .count(),
            4
        );
        assert_eq!(c.turns[4].outcome, Outcome::Failed);
        assert_eq!(c.turns[4].error.as_deref(), Some(FAIL_MESSAGE));
        assert_eq!(c.name.as_deref(), Some(SAMPLE_TITLE));
    }

    #[test]
    fn a_store_keeps_a_conversation_by_its_id_and_refuses_an_id_that_is_a_path() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        let c = sample_conversation("abc-1", "/w", 10_000_000);
        store.save(&c).unwrap();
        assert_eq!(store.load("abc-1"), Some(c.clone()));
        assert_eq!(store.all(), vec![c]);
        assert!(store.load("../x").is_none());
        assert!(store.save(&Conversation::new("../x", "/w", 0)).is_err());
    }
}
