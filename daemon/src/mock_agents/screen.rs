// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The screen tools in the mock agents (4rtofl/Gasho.Daemon#246): a step Call calls one as the real agents do, by
// what gasho-daemon gave the session for Gasho's MCP server. gasho-daemon gives the server the session's key and its
// control socket in its environment (session_args.rs, GashoMcp): in Claude Code's --mcp-config, in Codex's
// mcp_servers.gasho of thread/start and thread/resume, in the mcpServers of ACP's session/new, load and resume. The
// mock reads them there and calls the tool with what `gasho-daemon mcp` does with it (senju::tools::call_daemon):
// over the control socket (screen.call), where gasho-daemon decides it (senju.rs), asks the person when it must, and
// sends it to the Gasho server. Only the stdio of `gasho-daemon mcp` is left out: the mock does not start the server.
// The orchestration tools go the same way (orchestration.call; mock_agents/orchestration.rs).
use serde_json::{Value, json};

use super::orchestration as giving;
use crate::orchestration;
use crate::reply_html::tools::HTML_SHOW;
use crate::senju::tools::{self, KEY_ENV, SOCKET_ENV};

/// What a session was given for the tools that gasho-daemon answers: its key and gasho-daemon's control socket, and
/// which of them it has.
#[derive(Clone, Debug, PartialEq)]
pub struct ScreenEnv {
    pub key: String,
    pub socket: String,
    pub screen: bool,
    pub html: bool,
    pub orchestration: bool,
}

impl ScreenEnv {
    /// Whether the session was given the tool.
    pub fn has(&self, tool: &str) -> bool {
        if orchestration::NAMES.contains(&tool) {
            self.orchestration
        } else if tool == HTML_SHOW {
            self.html
        } else {
            self.screen
        }
    }
}

/// What the mock says when its session has not the tool, and the turn ends. Of a screen tool: why there are no mock
/// Senjus, when the mocks' folder `home` says it (senju::MISSING_FILE), else how a session is given them.
pub fn no_tools_text(tool: &str, home: Option<&std::path::Path>) -> String {
    if orchestration::NAMES.contains(&tool) {
        return giving::NO_TOOLS_TEXT.into();
    }
    if tool == HTML_SHOW {
        return "このセッションには、返答に HTML を置く道具がありません。道具は、アプリが HTML の表示を頼んで（session.launch の html）起動したセッションにだけ渡ります。Beta 機能を On にした Gasho.GPUI から新しいセッションを起動して、もう一度選んでください。ここで止めます。".into();
    }
    match home.and_then(super::senju::missing_reason) {
        Some(why) => format!(
            "仮の Senju がありません（{why}）。このセッションには、Gasho の画面の道具がありません。ここで止めます。"
        ),
        None => "このセッションには、Gasho の画面の道具がありません。画面の道具は、Beta 機能 senju が On で、Senju（検証ステージでは仮の Senju）が Gasho の端末の一覧にあるときに起動したセッションにだけ渡ります。設定でチャネルを Beta にし、senju を On にしてから、新しいセッションを起動して、もう一度選んでください。ここで止めます。".into(),
    }
}

/// What the mock says when a call was refused (the tool answered an error: refused, or the person's answer has not come
/// yet), and the step does not go on: the turn ends, as the rule on the screen tools says (senju::tools::RULE_TEXT).
pub const REFUSED_TEXT: &str = "画面の道具が使えないと答えた（断られた、または確認の答えを待っている）ので、答えの文のとおりにし、同じ呼び出しは繰り返さずに、ここで止めます。";

/// What the mock says when the call of `tool` was refused.
pub fn refused_text(tool: &str) -> &'static str {
    if orchestration::NAMES.contains(&tool) {
        giving::REFUSED_TEXT
    } else {
        REFUSED_TEXT
    }
}

/// A server's entry with the screen, HTML or orchestration tools: its `--tools` has `screen`, `html` or `orchestration`,
/// and its environment the key and the socket (`env` as an object, as Claude Code and Codex take it, or as ACP's list
/// of names and values).
pub fn of_server(entry: &Value) -> Option<ScreenEnv> {
    let args = entry.get("args")?.as_array()?;
    let tools = args
        .iter()
        .skip_while(|a| a.as_str() != Some(crate::mcp::TOOLS_OPTION))
        .nth(1)
        .and_then(Value::as_str)?;
    let on = |word: &str| tools.split(',').any(|t| t.trim() == word);
    let (screen, html, orchestration) = (on("screen"), on("html"), on("orchestration"));
    if !screen && !html && !orchestration {
        return None;
    }
    let var = |name: &str| -> Option<String> {
        match entry.get("env")? {
            Value::Object(o) => o.get(name)?.as_str().map(String::from),
            Value::Array(a) => a
                .iter()
                .find(|e| e.get("name").and_then(Value::as_str) == Some(name))?
                .get("value")?
                .as_str()
                .map(String::from),
            _ => None,
        }
    };
    Some(ScreenEnv {
        key: var(KEY_ENV).filter(|k| !k.is_empty())?,
        socket: var(SOCKET_ENV).filter(|s| !s.is_empty())?,
        screen,
        html,
        orchestration,
    })
}

/// Claude Code's: the server gasho of `--mcp-config` (`--mcp-config=<JSON>` or `--mcp-config <JSON>`).
pub fn of_claude_args(args: &[String]) -> Option<ScreenEnv> {
    let mut configs = Vec::new();
    for (i, a) in args.iter().enumerate() {
        if let Some(c) = a.strip_prefix("--mcp-config=") {
            configs.push(c.to_string());
        } else if a == "--mcp-config"
            && let Some(c) = args.get(i + 1)
        {
            configs.push(c.clone());
        }
    }
    configs.iter().find_map(|c| {
        let v: Value = serde_json::from_str(c).ok()?;
        of_server(v.get("mcpServers")?.get(crate::mcp::SERVER_NAME)?)
    })
}

/// Codex's: mcp_servers.gasho in the config of thread/start or thread/resume.
pub fn of_codex(params: &Value) -> Option<ScreenEnv> {
    let config = params.get("config")?;
    let entry = config
        .get(format!("mcp_servers.{}", crate::mcp::SERVER_NAME))
        .or_else(|| config.get("mcp_servers")?.get(crate::mcp::SERVER_NAME))?;
    of_server(entry)
}

/// Antigravity's: the server gasho of the mcpServers of session/new, load or resume.
pub fn of_acp(params: &Value) -> Option<ScreenEnv> {
    params
        .get("mcpServers")?
        .as_array()?
        .iter()
        .find(|s| s.get("name").and_then(Value::as_str) == Some(crate::mcp::SERVER_NAME))
        .and_then(of_server)
}

/// A call's answer, as the MCP tool answers it (tools/call's result: content, isError).
#[derive(Clone, Debug, PartialEq)]
pub struct Called {
    pub answer: Value,
}

impl Called {
    pub fn error(&self) -> bool {
        self.answer.get("isError") == Some(&Value::Bool(true))
    }

    fn content(&self) -> Vec<Value> {
        self.answer
            .get("content")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    }

    /// Its texts, a line between them.
    pub fn text(&self) -> String {
        self.content()
            .iter()
            .filter_map(|c| c.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Whether it has a screenshot.
    pub fn has_image(&self) -> bool {
        self.content()
            .iter()
            .any(|c| c.get("type").and_then(Value::as_str) == Some("image"))
    }

    /// The content as Claude Code keeps an MCP tool's result in its transcript: an image as a block with its source.
    pub fn claude_content(&self) -> Value {
        Value::Array(
            self.content()
                .into_iter()
                .map(|c| match c.get("type").and_then(Value::as_str) {
                    Some("image") => json!({ "type": "image", "source": {
                        "type": "base64",
                        "media_type": c.get("mimeType").cloned().unwrap_or(json!("image/png")),
                        "data": c.get("data").cloned().unwrap_or(json!("")),
                    } }),
                    _ => c,
                })
                .collect(),
        )
    }

    /// The content as the MCP server gave it (Codex's mcpToolCall result).
    pub fn mcp_content(&self) -> Value {
        Value::Array(self.content())
    }

    /// The content without its images, for the screen of the terminal: what the mock says it got.
    pub fn shown(&self) -> String {
        let text = self.text();
        if self.has_image() {
            format!("[画像] {text}")
        } else {
            text
        }
    }
}

/// Calls the tool `tool` with `input` as `gasho-daemon mcp` does, by what the session was given (`env`): None when it
/// was not given it (the agent has no such tool; no_tools_text).
pub fn call(env: Option<&ScreenEnv>, tool: &str, input: &Value) -> Option<Called> {
    let env = env.filter(|e| e.has(tool))?;
    let op = if orchestration::NAMES.contains(&tool) {
        orchestration::CALL_OP
    } else {
        tools::CALL_OP
    };
    let var = |k: &str| match k {
        KEY_ENV => Some(env.key.clone()),
        SOCKET_ENV => Some(env.socket.clone()),
        _ => None,
    };
    Some(Called {
        answer: tools::call_daemon(op, tool, input, var),
    })
}

/// Checks a step Call of a file that names a screen tool: the tool is one of the screen tools, and its input reads as
/// its command.
pub fn check(tool: &str, input: &Value) -> Result<(), String> {
    if !tools::NAMES.contains(&tool) {
        return Err(format!(
            "screen は画面の道具（{}）のどれかです：{tool}",
            tools::NAMES.join("・")
        ));
    }
    if !input.is_object() {
        return Err("screen の input はオブジェクトです".into());
    }
    if tool != tools::DEVICES && tool != tools::WAIT {
        tools::command_of(tool, input)?;
    }
    Ok(())
}

/// A gasho-daemon's control socket for the tests: it answers each screen.call with the next of the answers given, and
/// keeps what it was asked.
#[cfg(test)]
pub mod testing {
    use std::io::{BufRead, BufReader, Write};
    use std::sync::{Arc, Mutex};

    use gasho_os::ipc::blocking::LocalListener;
    use serde_json::{Value, json};

    use super::ScreenEnv;

    pub struct FakeDaemon {
        _dir: tempfile::TempDir,
        pub env: ScreenEnv,
        pub asked: Arc<Mutex<Vec<Value>>>,
    }

    /// A screenshot's answer, as gasho-daemon gives it (senju::tools::answer_of).
    pub fn shot_answer() -> Value {
        json!({ "content": [{ "type": "image", "data": "iVBORw0KGgo=", "mimeType": "image/png" },
                            { "type": "text", "text": "モックの Senju（つながっている）の画面 1280x800 画素（画面 main）。" }],
                "isError": false })
    }

    pub fn refused_answer(reason: &str) -> Value {
        json!({ "content": [{ "type": "text", "text": reason }], "isError": true })
    }

    pub fn fake_daemon(answers: Vec<Value>) -> FakeDaemon {
        let dir = tempfile::Builder::new()
            .prefix("gs")
            .tempdir_in(gasho_os::fs::short_temp())
            .unwrap();
        let socket = dir.path().join("c.sock");
        let listener = LocalListener::bind(&socket).unwrap();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let kept = asked.clone();
        std::thread::spawn(move || {
            for answer in answers {
                let Ok((mut c, _)) = listener.accept() else { return };
                let mut line = String::new();
                BufReader::new(c.try_clone().unwrap()).read_line(&mut line).unwrap();
                kept.lock().unwrap().push(serde_json::from_str::<Value>(&line).unwrap());
                let _ = c.write_all(format!("{}\n", json!({ "ok": true, "result": answer })).as_bytes());
            }
        });
        FakeDaemon {
            env: ScreenEnv {
                key: "key-1".into(),
                socket: socket.to_string_lossy().into_owned(),
                screen: true,
                html: true,
                orchestration: true,
            },
            _dir: dir,
            asked,
        }
    }
}

#[cfg(test)]
mod tests;
