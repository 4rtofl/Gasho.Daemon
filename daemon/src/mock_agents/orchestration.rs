// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The orchestration tools in the mock agents (4rtofl/Gasho.Daemon#501): a step Call of one goes to gasho-daemon as a
// screen tool's does (mock_agents/screen.rs), which starts the subtasks as real sessions, of the mocks. A file cannot
// know what the machine offers nor the ids of the sessions started: the mock fills them in, as an agent would from the
// answers before.
use std::path::PathBuf;

use serde_json::{Value, json};

use super::scenario::clip;
use super::screen::Called;
use crate::orchestration::{COLLECT, Collect, DELEGATE, Delegate, NAMES, ROSTER};

/// Replaced in a text after a call with what the last call answered of each subtask, a line each.
pub const SUBTASKS: &str = "{subtasks}";

/// What the mock says when its session has no orchestration tools, and the turn ends.
pub const NO_TOOLS_TEXT: &str = "このセッションには、オーケストレーションの道具がありません。オーケストレーションを On にして、もう一度送ってください（入力から切り替えられない画面では、On にして新しいセッションを起動します）。ここで止めます。";

/// What the mock says when a call was refused as a whole, and the turn ends.
pub const REFUSED_TEXT: &str = "オーケストレーションの道具が断ったので、ここで止めます。";

/// Begins the folder of a subtask that the person has not trusted: a folder of UNTRUSTED_DIR, made as it is given.
const UNTRUSTED: &str = "{untrusted}/";

/// In the mocks' folder: the mock of Claude Code asks whether to trust those in it, each time it starts in one.
pub const UNTRUSTED_DIR: &str = "untrusted";

/// How much of a subtask's reply is shown, in characters.
const REPLY_SHOWN: usize = 80;

/// Checks a step Call of a file: the tool is one of the orchestration tools, and its input is as the tool takes it.
pub fn check(tool: &str, input: &Value) -> Result<(), String> {
    let read = match tool {
        ROSTER => input
            .as_object()
            .filter(|o| o.is_empty())
            .map(|_| ())
            .ok_or("引数はありません".to_string()),
        DELEGATE => serde_json::from_value::<Delegate>(input.clone())
            .map(|_| ())
            .map_err(|e| e.to_string()),
        COLLECT => serde_json::from_value::<Collect>(input.clone())
            .map(|_| ())
            .map_err(|e| e.to_string()),
        _ => Err(format!(
            "orchestration はオーケストレーションの道具（{}）のどれかです",
            NAMES.join("・")
        )),
    };
    read.map_err(|e| format!("{tool}：{e}"))
}

/// What a turn of the mock knows of the subtasks it gives.
#[derive(Default)]
pub struct Giving {
    /// The first model of each agent of the roster: its agent and its name there.
    models: Vec<(Value, Value)>,
    /// The sessions of the subtasks the turn gave; none before it gave any, and while one still starts: that one has
    /// no id to ask for, and a collect without sessions waits for it too.
    started: Option<Vec<Value>>,
    /// SUBTASKS, by the last answer.
    subtasks: String,
    /// The mocks' folder.
    home: Option<PathBuf>,
}

impl Giving {
    pub fn in_home(home: Option<PathBuf>) -> Giving {
        Giving {
            home,
            ..Giving::default()
        }
    }

    /// The input of a call as the mock makes it: a subtask that names neither a role nor an agent goes to the agents of
    /// the roster in turn, one that names an agent alone to its first model, one in a folder of UNTRUSTED works there,
    /// and a collect without sessions waits for those that the turn gave.
    pub fn input(&self, tool: &str, input: Value) -> Value {
        let mut input = input;
        if tool == DELEGATE && !self.models.is_empty() {
            let tasks = input.get_mut("tasks").and_then(Value::as_array_mut);
            for (task, (agent, model)) in tasks.into_iter().flatten().zip(self.models.iter().cycle()) {
                if task.get("role").is_some() || task.get("model").is_some() {
                    continue;
                }
                let model = match task.get("agent") {
                    None => {
                        task["agent"] = agent.clone();
                        Some(model)
                    }
                    Some(named) => self.models.iter().find(|(a, _)| a == named).map(|(_, m)| m),
                };
                if let Some(model) = model {
                    task["model"] = model.clone();
                }
            }
        }
        for task in input
            .get_mut("tasks")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            let name = task["folder"].as_str().and_then(|f| f.strip_prefix(UNTRUSTED));
            if let (Some(name), Some(home)) = (name, &self.home) {
                let folder = home.join(UNTRUSTED_DIR).join(name);
                // gasho-daemon says so of one that is not there.
                let _ = std::fs::create_dir_all(&folder);
                task["folder"] = json!(folder);
            }
        }
        if tool == COLLECT
            && input.get("sessions").is_none()
            && let Some(ids) = &self.started
        {
            input["sessions"] = json!(ids);
        }
        input
    }

    /// Takes in the answer to a call.
    pub fn heard(&mut self, tool: &str, called: &Called) {
        let answer: Value = serde_json::from_str(&called.text()).unwrap_or_default();
        let list = |k: &str| answer.get(k).and_then(Value::as_array).cloned().unwrap_or_default();
        match tool {
            ROSTER => {
                self.models.clear();
                // An API connection is asked for by its account.
                for m in list("models").iter().filter(|m| m.get("account").is_none()) {
                    if !self.models.iter().any(|(a, _)| *a == m["agent"]) {
                        self.models.push((m["agent"].clone(), m["model"].clone()));
                    }
                }
            }
            DELEGATE => {
                let tasks = list("tasks");
                let starting = tasks.iter().any(|t| t["status"] == "starting");
                self.started = (!starting).then(|| tasks.iter().filter_map(|t| t.get("session").cloned()).collect());
                self.subtasks = lines(&tasks);
            }
            COLLECT => self.subtasks = lines(&list("subtasks")),
            _ => {}
        }
    }

    /// A text of a scenario, with what is known of the subtasks.
    pub fn told(&self, text: &str) -> String {
        text.replace(SUBTASKS, &self.subtasks)
    }
}

/// A line for each subtask of an answer (orchestration_delegate's or orchestration_collect's).
fn lines(subtasks: &[Value]) -> String {
    if subtasks.is_empty() {
        return "- サブタスクはありません".into();
    }
    let all: Vec<String> = subtasks.iter().map(line).collect();
    all.join("\n")
}

fn line(t: &Value) -> String {
    let s = |k: &str| t.get(k).and_then(Value::as_str).unwrap_or_default();
    // Without its marks of code: one cut off its pair would take in what follows.
    let shown = |k: &str| clip(&s(k).replace('`', ""), REPLY_SHOWN);
    let who = match (s("agent"), s("model")) {
        ("", _) => String::new(),
        (agent, "") => format!("（{agent}）"),
        (agent, model) => format!("（{agent}・{model}）"),
    };
    let how = match s("status") {
        "started" => "起動しました".into(),
        "starting" => "起動しています".into(),
        "working" => "作業中".into(),
        "waiting" => format!("確認待ち（{}）", shown("reason")),
        "done" => format!("完了「{}」", shown("reply")),
        _ => format!("失敗（{}）", s("error")),
    };
    let branch = Some(s("branch"))
        .filter(|b| !b.is_empty())
        .or_else(|| t.pointer("/changes/branch").and_then(Value::as_str));
    let branch = branch.map(|b| format!("。ブランチ `{b}`")).unwrap_or_default();
    let left = t.pointer("/changes/uncommitted").and_then(Value::as_array);
    let left = left.map(|l| format!("、コミットしていない変更 {} 件", l.len()));
    let from = t.get("rerouted").and_then(Value::as_array).into_iter().flatten();
    let from: Vec<String> = from
        .map(|r| {
            let at = |p: &str| r.pointer(p).and_then(Value::as_str).unwrap_or_default();
            format!(
                "。{}・{} から替えた：{}",
                at("/from/agent"),
                at("/from/model"),
                at("/reason")
            )
        })
        .collect();
    format!(
        "- {}{who}：{how}{branch}{}{}",
        s("name"),
        left.unwrap_or_default(),
        from.concat()
    )
}

/// What gasho-daemon answers a turn that gives two subtasks, one of which waits for the person, for the tests of the
/// mocks.
#[cfg(test)]
pub mod testing {
    use serde_json::{Value, json};

    use crate::mock_agents::screen::testing::{FakeDaemon, fake_daemon};
    use crate::orchestration::{CALL_OP, COLLECT, DELEGATE, ROSTER};
    use crate::senju::tools::text_answer;

    /// SUBTASKS after `answers`' orchestration_delegate, and after its orchestration_collect.
    pub const GIVEN: &str =
        "- 許可の要る作業（claude・opus）：起動しました\n- 構成を調べる（codex・gpt-mock）：起動しました";
    pub const COLLECTED: &str = "- 許可の要る作業（claude・opus）：確認待ち（コマンドの実行の許可）\n- 構成を調べる（codex・gpt-mock）：完了「見ました。」";

    /// The answers to orchestration_roster, orchestration_delegate and orchestration_collect.
    pub fn answers() -> [Value; 3] {
        let first = json!({ "session": "s-1", "name": "許可の要る作業", "agent": "claude", "model": "opus" });
        let second = json!({ "session": "s-2", "name": "構成を調べる", "agent": "codex", "model": "gpt-mock" });
        let with = |t: &Value, more: Value| {
            let mut t = t.clone();
            for (k, v) in more.as_object().unwrap() {
                t[k] = v.clone();
            }
            t
        };
        let started = json!({ "status": "started", "isolation": "read" });
        [
            json!({ "roles": [], "maxTasks": 8, "models": [
                { "agent": "claude", "model": "local", "account": "api-1" },
                { "agent": "claude", "model": "opus" },
                { "agent": "claude", "model": "sonnet" },
                { "agent": "codex", "model": "gpt-mock" },
            ] }),
            json!({ "tasks": [with(&first, started.clone()), with(&second, started)] }),
            json!({ "note": "確認待ちのものは、…", "subtasks": [
                with(&first, json!({ "status": "waiting", "reason": "コマンドの実行の許可" })),
                with(&second, json!({ "status": "done", "reply": "見ました。" })),
            ] }),
        ]
        .map(|a| text_answer(a.to_string(), false))
    }

    /// A gasho-daemon that answers so, once.
    pub fn daemon() -> FakeDaemon {
        fake_daemon(answers().to_vec())
    }

    /// Checks what `daemon` was asked in a turn of /mock:orchestrate-ask, and how the turn ended (`last`: its last text).
    pub fn check_turn(d: &FakeDaemon, last: &str) {
        let asked = d.asked.lock().unwrap().clone();
        let tools: Vec<&str> = asked.iter().map(|a| a["tool"].as_str().unwrap()).collect();
        assert_eq!(tools, [ROSTER, DELEGATE, COLLECT]);
        assert!(
            asked.iter().all(|a| a["op"] == CALL_OP && a["key"] == "key-1"),
            "{asked:?}"
        );
        let tasks = &asked[1]["arguments"]["tasks"];
        assert_eq!(
            (&tasks[0]["agent"], &tasks[1]["agent"]),
            (&json!("claude"), &json!("codex"))
        );
        assert_eq!(asked[2]["arguments"], json!({ "sessions": ["s-1", "s-2"] }));
        assert!(
            last.starts_with("任せた作業の、いまの様子です。") && last.contains(COLLECTED),
            "{last}"
        );
    }
}

#[cfg(test)]
mod tests;
