// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// `gasho-daemon mcp`: Gasho's MCP server, on stdio (JSON-RPC, one message a line). The sessions Gasho starts are given
// it (session_args.rs), with the tools it serves named (`--tools`, Tools): visual_guide and visual_check for the figures
// of a reply (visuals.rs), set_steps for the steps of a piece of work (steps.rs), the screen tools of the Senjus
// (senju/tools.rs), the browser tools of the session's own browser (browser/tools.rs), html_show for the HTML in a reply
// (reply_html/tools.rs), g2_guide and g2_check for the interactive cards of a reply (g2.rs), and the orchestration tools
// (orchestration.rs). It reads nothing but its input and keeps nothing: an agent starts it, and it ends with its input.
// The screen, browser, HTML and orchestration tools alone reach out: each call goes to gasho-daemon over its control
// socket
// (senju::tools::call_daemon), which decides whether it may go.
use std::io::{BufRead, Write};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::browser::tools as browser;
use crate::daemon::DAEMON_VERSION;
use crate::orchestration::access::Subtask;
use crate::reply_html::tools as html;
use crate::senju::tools as screen;
use crate::{g2, orchestration, steps, visuals};

/// The server's name: the agents call its tools mcp__gasho__visual_guide and so on (Claude Code).
pub const SERVER_NAME: &str = "gasho";
/// The word after the program that starts it.
pub const COMMAND: &str = "mcp";
/// The option that names the tools it serves (Tools::words).
pub const TOOLS_OPTION: &str = "--tools";
pub const VISUAL_GUIDE: &str = "visual_guide";
pub const VISUAL_CHECK: &str = "visual_check";
pub const SET_STEPS: &str = "set_steps";
/// The key of a tool's `_meta` that has Claude Code load the tool from the start, not when it looks for it with
/// ToolSearch (https://code.claude.com/docs/en/mcp). Its start does not wait for the server because of it.
const ALWAYS_LOAD: &str = "anthropic/alwaysLoad";

/// The tools a session is given: the figures of a reply, the steps of a piece of work, the screen tools, the browser
/// tools, and the tool for the HTML in a reply. Every session is given the figures' and the steps' each time it starts (Tools::ALL, also when it
/// starts again: Tools::again); whether it has the screen tools is decided at each start. They are told apart because
/// `gasho-daemon mcp` serves those its `--tools` names, and a session's agent keeps the arguments it was started with:
/// one started by an older gasho-daemon may name fewer, or none (Tools::of_args).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tools {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub visuals: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub steps: bool,
    /// The screen tools (senju/tools.rs): given while the Gasho server has told of a Senju (Daemon::mcp_tools), unless
    /// the session was started without them (`no_screen`). Not saved: it is decided at each start.
    #[serde(skip)]
    pub screen: bool,
    /// The tables of a reply (4rtofl/Gasho.Epic#851): with the figures' tools, data-table in visual_guide and
    /// visual_check, and the rule's paragraph on it. Given only when the session's start asked for them
    /// (session.launch's `tables`; 4rtofl/Gasho.Daemon#343), and kept with the session when it starts again.
    #[serde(default, rename = "tables", skip_serializing_if = "std::ops::Not::not")]
    pub table: bool,
    /// The interactive cards of a reply (4rtofl/Gasho.Epic#1460): g2_guide and g2_check, and the rule's paragraph on
    /// them. As the tables: given only when the session's start asked for them (session.launch's `g2rusl`), and kept
    /// with the session.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub g2rusl: bool,
    /// Started without the screen tools (`gasho-daemon session launch --no-screen`): it is never given them, also
    /// when it starts again.
    #[serde(default, rename = "noScreen", skip_serializing_if = "std::ops::Not::not")]
    pub no_screen: bool,
    /// The browser tools (browser/tools.rs): given only when the session's start asked for them (session.launch's
    /// `browser`; 4rtofl/Gasho.Daemon#430), and kept with the session when it starts again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub browser: bool,
    /// The tool that puts HTML in a reply (reply_html/tools.rs): given only when the session's start asked for it
    /// (session.launch's `html`; 4rtofl/Gasho.Daemon#521), and kept with the session when it starts again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub html: bool,
    /// The orchestration tools (orchestration.rs), with their paragraph of the rule. Given only when the session's
    /// start asked for them (session.launch's `orchestration`), and kept with the session when it starts again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub orchestration: bool,
}

/// What the start of a session asks for besides what every session is given: kept with it, and so when it starts again.
#[derive(Clone, Debug, Default)]
pub struct StartOptions {
    /// Never the screen tools (Tools::no_screen).
    pub no_screen: bool,
    /// The tables of a reply (Tools::table).
    pub tables: bool,
    /// The browser tools (Tools::browser).
    pub browser: bool,
    /// The tool that puts HTML in a reply (Tools::html).
    pub html: bool,
    /// The interactive cards of a reply (Tools::g2rusl).
    pub g2rusl: bool,
    /// The orchestration tools (Tools::orchestration).
    pub orchestration: bool,
    /// It is a subtask that another session gave: what it is kept to.
    pub subtask: Option<Subtask>,
    /// In the Gassho mode from its first message on (gassho_mode.rs).
    pub gassho_mode: bool,
}

impl Tools {
    /// The figures' and the steps' tools: what the sessions started now are given, besides the screen tools.
    pub const ALL: Tools = Tools {
        visuals: true,
        steps: true,
        screen: false,
        table: false,
        g2rusl: false,
        no_screen: false,
        browser: false,
        html: false,
        orchestration: false,
    };

    /// Whether there is any: a session given none is not given the server.
    pub fn any(self) -> bool {
        self.visuals || self.steps || self.g2rusl || self.needs_key()
    }

    /// Whether gasho-daemon answers some of them: the server is then given a key that names its session.
    pub fn needs_key(self) -> bool {
        self.screen || self.browser || self.html || self.orchestration
    }

    /// The same, with what the start of a session asks for.
    pub fn asked(self, o: &StartOptions) -> Tools {
        Tools {
            screen: self.screen && !o.no_screen,
            no_screen: o.no_screen,
            table: o.tables && self.visuals,
            browser: o.browser,
            html: o.html,
            g2rusl: o.g2rusl && self.any(),
            orchestration: o.orchestration,
            ..self
        }
    }

    /// The same, never with the screen tools (`--no-screen`).
    pub fn without_screen(self) -> Tools {
        Tools {
            screen: false,
            no_screen: true,
            ..self
        }
    }

    /// The tools of a session that starts again (opened again, woken, forked) with these, when a session started now
    /// would be given `now`: those of `now`, with its own tables, cards, browser, HTML and orchestration tools, without
    /// the screen tools if it was started without them.
    /// A session kept by a gasho-daemon that gave it fewer (one started before the figures' or the steps' tools were
    /// there for every session) is given them too.
    pub fn again(self, now: Tools) -> Tools {
        Tools {
            screen: now.screen && !self.no_screen,
            no_screen: self.no_screen,
            table: self.table,
            browser: self.browser,
            html: self.html,
            g2rusl: self.g2rusl,
            orchestration: self.orchestration,
            ..now
        }
    }

    /// The words of `--tools` ("visuals,steps"; "table" with the figures' alone).
    pub fn words(self) -> String {
        let mut w = Vec::new();
        if self.visuals {
            w.push("visuals");
        }
        if self.steps {
            w.push("steps");
        }
        if self.screen {
            w.push("screen");
        }
        if self.browser {
            w.push("browser");
        }
        if self.html {
            w.push("html");
        }
        if self.visuals && self.table {
            w.push("table");
        }
        if self.g2rusl {
            w.push("g2rusl");
        }
        if self.orchestration {
            w.push("orchestration");
        }
        w.join(",")
    }

    /// The tools that `gasho-daemon mcp` is started with: those `--tools` names (a word it does not know is left
    /// out), and without the option the figures' alone, as the sessions started before it was are.
    pub fn of_args(args: &[String]) -> Tools {
        let mut words = None;
        let mut it = args.iter();
        while let Some(a) = it.next() {
            if let Some(w) = a.strip_prefix("--tools=") {
                words = Some(w.to_string());
            } else if a == TOOLS_OPTION {
                words = Some(it.next().cloned().unwrap_or_default());
            }
        }
        let Some(words) = words else {
            return Tools {
                visuals: true,
                ..Tools::default()
            };
        };
        let has = |name: &str| words.split(',').any(|w| w.trim() == name);
        Tools {
            visuals: has("visuals"),
            steps: has("steps"),
            screen: has("screen"),
            table: has("table"),
            g2rusl: has("g2rusl"),
            no_screen: false,
            browser: has("browser"),
            html: has("html"),
            orchestration: has("orchestration"),
        }
    }

    /// The names of its tools on the server.
    fn names(self) -> Vec<&'static str> {
        let mut n = Vec::new();
        if self.visuals {
            n.extend([VISUAL_GUIDE, VISUAL_CHECK]);
        }
        if self.steps {
            n.push(SET_STEPS);
        }
        if self.screen {
            n.extend(screen::NAMES);
        }
        if self.browser {
            n.extend(browser::NAMES);
        }
        if self.html {
            n.extend(html::NAMES);
        }
        if self.g2rusl {
            n.extend([g2::GUIDE, g2::CHECK]);
        }
        if self.orchestration {
            n.extend(orchestration::NAMES);
        }
        n
    }

    /// The names Claude Code gives its tools (mcp__<server>__<tool>): allowed without asking.
    pub fn claude_tool_names(self) -> Vec<String> {
        self.names()
            .into_iter()
            .map(|t| format!("mcp__{SERVER_NAME}__{t}"))
            .collect()
    }

    /// The paragraphs of the rule on its tools: the figures' (visuals::RULE_TEXT, and visuals::TABLE_RULE_TEXT with the
    /// tables), the steps' (steps::RULE_TEXT), the screen tools', the browser tools', the cards' (g2::RULE_TEXT) and the
    /// orchestration tools'.
    pub fn rule(self) -> String {
        let mut r = String::new();
        if self.visuals {
            r.push_str(visuals::RULE_TEXT);
            if self.table {
                r.push_str(visuals::TABLE_RULE_TEXT);
            }
        }
        if self.steps {
            r.push_str(steps::RULE_TEXT);
        }
        if self.screen {
            r.push_str(screen::RULE_TEXT);
        }
        if self.browser {
            r.push_str(browser::RULE_TEXT);
        }
        if self.html {
            r.push_str(html::RULE_TEXT);
        }
        if self.g2rusl {
            r.push_str(g2::RULE_TEXT);
        }
        if self.orchestration {
            r.push_str(orchestration::RULE_TEXT);
        }
        r
    }
}

/// The versions of MCP this server speaks, the newest first: it answers in the one the client asks for, else the
/// newest.
const PROTOCOL_VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// The tools it serves, as tools/list says them. Those for writing a reply (the figures', the steps' and the cards')
/// are marked to load from the start (ALWAYS_LOAD); the screen and orchestration tools are not.
fn tools(on: Tools) -> Value {
    let mut list = Vec::new();
    if on.visuals {
        list.extend(visual_tools().map(always_load));
    }
    if on.steps {
        list.push(always_load(steps::tool(SET_STEPS)));
    }
    if on.screen {
        list.extend(screen::list());
    }
    if on.browser {
        list.extend(browser::list());
    }
    if on.html {
        list.extend(html::list());
    }
    if on.g2rusl {
        list.extend(g2_tools().map(always_load));
    }
    if on.orchestration {
        list.extend(orchestration::list());
    }
    Value::Array(list)
}

/// The tool, marked to load from the start.
fn always_load(mut tool: Value) -> Value {
    tool["_meta"] = json!({ ALWAYS_LOAD: true });
    tool
}

fn visual_tools() -> [Value; 2] {
    [
        json!({
            "name": VISUAL_GUIDE,
            "title": "図の部品と形を調べる",
            "description": "返答に置く gasho-ui のブロック（Gasho の画面が図にする）の部品の一覧と、各部品の見せるもの・使う場面・使わない場面・形、共通の形（v・component・title・caption・source・format）、上限、決まりを返す。about に部品の名前（bar-chart など）を渡すとその部品を、見せたいもの（「リポジトリ別の内訳」など）を渡すと選ぶための一覧を返す。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "about": {
                        "type": "string",
                        "description": "部品の名前（stat-card・bar-chart など）か、見せたいもの（比較・推移・内訳・段階・分布・値動き）。省けば、すべての部品"
                    }
                }
            },
            "annotations": { "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false }
        }),
        json!({
            "name": VISUAL_CHECK,
            "title": "図のブロックを検査する",
            "description": "gasho-ui のブロックの中身（JSON）を検査し、誤り（置けない）と警告（置けるが勧めない）を項目の場所つきで返す。誤りが無ければ、整えたブロック（gasho-ui のフェンスで囲んだもの）を返すので、それをそのまま返答に置く。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "block": {
                        "type": "string",
                        "description": "ブロックの中身の JSON。```gasho-ui のフェンスごと渡してもよい"
                    }
                },
                "required": ["block"]
            },
            "annotations": { "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false }
        }),
    ]
}

fn g2_tools() -> [Value; 2] {
    [
        json!({
            "name": g2::GUIDE,
            "title": "動くカードの書き方を読む",
            "description": "返答に置く G2RUSL の動くカード（利用者が値を動かす・選ぶ・印を付ける部品、絵・立体・音）の書き方の全文を返す。宣言と式、部品と属性の一覧、関数、上限、決まり、例。1 つの会話で 1 度読めばよい。",
            "inputSchema": { "type": "object", "properties": {} },
            "annotations": { "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false }
        }),
        json!({
            "name": g2::CHECK,
            "title": "動くカードの文を検査する",
            "description": "G2RUSL の文を検査し、誤り（置けない）と警告（置けるが勧めない）を、行と桁・直し方つきで返す。誤りが無ければ、返答に置く札の行（[g2:…]）と、カードを出せない画面に出る文を返す。返答には、札の行だけをそのまま置く。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "source": {
                        "type": "string",
                        "description": "G2RUSL の文の全体。宣言（data・state・let・live）のあとに、部品を 1 つ"
                    }
                },
                "required": ["source"]
            },
            "annotations": { "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false }
        }),
    ]
}

fn text_result(text: String, is_error: bool) -> Value {
    json!({ "content": [{ "type": "text", "text": text }], "isError": is_error })
}

fn issues_text(title: &str, list: &[visuals::check::Issue]) -> String {
    if list.is_empty() {
        return String::new();
    }
    let lines: Vec<String> = list
        .iter()
        .map(|i| {
            let place = if i.path.is_empty() {
                "（全体）".to_string()
            } else {
                format!("`{}`", i.path)
            };
            format!("- {place}：{}", i.message)
        })
        .collect();
    format!("\n\n{title}：\n{}", lines.join("\n"))
}

/// What visual_check answers: the errors and the warnings, and the block to place when there is no error. `table`:
/// whether data-table is a component (the tables of a reply, Tools::table).
pub fn check_answer(block: &str, table: bool) -> Value {
    let r = visuals::check_visual(visuals::unfence(block), table);
    let mut text = if r.ok {
        if r.warnings.is_empty() {
            "置けます。".to_string()
        } else {
            format!(
                "置けますが、警告が {} 件あります。直せるものは直して、もう一度通します。",
                r.warnings.len()
            )
        }
    } else {
        format!(
            "置けません。誤りが {} 件あります。直して、もう一度通します。",
            r.errors.len()
        )
    };
    text.push_str(&issues_text("誤り", &r.errors));
    text.push_str(&issues_text("警告", &r.warnings));
    if let Some(b) = &r.block {
        text.push_str(&format!("\n\n返答には、次のブロックをそのまま置きます。\n\n{b}"));
    }
    let mut answer = text_result(text, false);
    answer["structuredContent"] = r.to_json();
    answer
}

fn call(on: Tools, params: &Value) -> Result<Value, (i64, String)> {
    let name = params.get("name").and_then(Value::as_str).unwrap_or_default();
    let args = params.get("arguments").cloned().unwrap_or(json!({}));
    if !on.names().contains(&name) {
        return Err((-32602, format!("Unknown tool: {name}")));
    }
    let to_daemon = |op: &str| Ok(screen::call_daemon(op, name, &args, |k| std::env::var(k).ok()));
    match name {
        SET_STEPS => {
            let (text, is_error) = steps::answer(&args);
            Ok(text_result(text, is_error))
        }
        VISUAL_GUIDE => {
            let about = args.get("about").and_then(Value::as_str);
            Ok(text_result(visuals::guide(about, on.table), false))
        }
        VISUAL_CHECK => match args.get("block").and_then(Value::as_str) {
            Some(block) => Ok(check_answer(block, on.table)),
            None => Ok(text_result(
                "block に、ブロックの中身の JSON を文字列で渡します。".into(),
                true,
            )),
        },
        g2::GUIDE => Ok(text_result(g2::guide::guide(), false)),
        g2::CHECK => match args.get("source").and_then(Value::as_str) {
            Some(source) => {
                let (text, told) = g2::check::answer(source);
                let mut answer = text_result(text, false);
                answer["structuredContent"] = told;
                Ok(answer)
            }
            None => Ok(text_result(
                "source に、G2RUSL の文の全体を文字列で渡します。".into(),
                true,
            )),
        },
        _ if screen::NAMES.contains(&name) || browser::NAMES.contains(&name) || html::NAMES.contains(&name) => {
            to_daemon(screen::CALL_OP)
        }
        _ if orchestration::NAMES.contains(&name) => to_daemon(orchestration::CALL_OP),
        _ => Err((-32602, format!("Unknown tool: {name}"))),
    }
}

/// The answer to one message, from a server with the tools `on`: None for a notification, and for an answer to a
/// request of ours (none is sent).
pub fn handle(on: Tools, msg: &Value) -> Option<Value> {
    let Some(o) = msg.as_object() else {
        return Some(error(Value::Null, -32600, "Invalid Request"));
    };
    let id = o.get("id").cloned()?;
    let Some(method) = o.get("method").and_then(Value::as_str) else {
        // An answer (result or error) has no method; a request without one is not valid.
        return (!o.contains_key("result") && !o.contains_key("error")).then(|| error(id, -32600, "Invalid Request"));
    };
    let params = o.get("params").cloned().unwrap_or(Value::Null);
    let result = match method {
        "initialize" => {
            let asked = params.get("protocolVersion").and_then(Value::as_str);
            let version = asked
                .filter(|v| PROTOCOL_VERSIONS.contains(v))
                .unwrap_or(PROTOCOL_VERSIONS[0]);
            Ok(json!({
                "protocolVersion": version,
                "capabilities": { "tools": {} },
                "serverInfo": { "name": SERVER_NAME, "title": "Gasho", "version": DAEMON_VERSION },
                "instructions": on.rule(),
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tools(on) })),
        "tools/call" => call(on, &params),
        _ => Err((-32601, format!("Method not found: {method}"))),
    };
    Some(match result {
        Ok(r) => json!({ "jsonrpc": "2.0", "id": id, "result": r }),
        Err((code, message)) => error(id, code, &message),
    })
}

fn error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

/// The answer to a line of input: a message, or a batch of them.
pub fn answer_line(on: Tools, line: &str) -> Option<Value> {
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    match serde_json::from_str::<Value>(line) {
        Err(_) => Some(error(Value::Null, -32700, "Parse error")),
        Ok(Value::Array(batch)) => {
            let answers: Vec<Value> = batch.iter().filter_map(|m| handle(on, m)).collect();
            (!answers.is_empty()).then_some(Value::Array(answers))
        }
        Ok(msg) => handle(on, &msg),
    }
}

/// Serves the tools `on` on `input` until it ends, answering on `output`.
pub fn serve(on: Tools, input: impl BufRead, mut output: impl Write) -> std::io::Result<()> {
    for line in input.lines() {
        if let Some(answer) = answer_line(on, &line?) {
            writeln!(output, "{answer}")?;
            output.flush()?;
        }
    }
    Ok(())
}

/// `gasho-daemon mcp [--tools visuals,steps,screen,browser,html,table,g2rusl,orchestration]`.
pub fn main(args: &[String]) -> i32 {
    match serve(Tools::of_args(args), std::io::stdin().lock(), std::io::stdout().lock()) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("gasho-daemon mcp: {e}");
            1
        }
    }
}

#[cfg(test)]
mod tests;
