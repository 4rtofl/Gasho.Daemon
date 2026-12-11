// `gasho-daemon mcp`: Gasho's MCP server, on stdio (JSON-RPC, one message a line). The sessions Gasho starts are given
// it while the Beta feature reply-visuals is enabled (session_args.rs), with two tools for the figures of a reply
// (visuals.rs): visual_guide and visual_check. It reads nothing but its input and keeps nothing: an agent starts it,
// and it ends with its input.
use std::io::{BufRead, Write};

use serde_json::{Value, json};

use crate::daemon::DAEMON_VERSION;
use crate::visuals;

/// The server's name: the agents call its tools mcp__gasho__visual_guide and mcp__gasho__visual_check (Claude Code).
pub const SERVER_NAME: &str = "gasho";
/// The word after the program that starts it.
pub const COMMAND: &str = "mcp";
pub const VISUAL_GUIDE: &str = "visual_guide";
pub const VISUAL_CHECK: &str = "visual_check";

/// The versions of MCP this server speaks, the newest first: it answers in the one the client asks for, else the
/// newest.
const PROTOCOL_VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// The names Claude Code gives the tools (mcp__<server>__<tool>): allowed without asking.
pub fn claude_tool_names() -> [String; 2] {
    [VISUAL_GUIDE, VISUAL_CHECK].map(|t| format!("mcp__{SERVER_NAME}__{t}"))
}

fn tools() -> Value {
    json!([
        {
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
        },
        {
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
        }
    ])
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

/// What visual_check answers: the errors and the warnings, and the block to place when there is no error.
pub fn check_answer(block: &str) -> Value {
    let r = visuals::check_visual(visuals::unfence(block));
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

fn call(params: &Value) -> Result<Value, (i64, String)> {
    let name = params.get("name").and_then(Value::as_str).unwrap_or_default();
    let args = params.get("arguments").cloned().unwrap_or(json!({}));
    match name {
        VISUAL_GUIDE => {
            let about = args.get("about").and_then(Value::as_str);
            Ok(text_result(visuals::guide(about), false))
        }
        VISUAL_CHECK => match args.get("block").and_then(Value::as_str) {
            Some(block) => Ok(check_answer(block)),
            None => Ok(text_result(
                "block に、ブロックの中身の JSON を文字列で渡します。".into(),
                true,
            )),
        },
        _ => Err((-32602, format!("Unknown tool: {name}"))),
    }
}

/// The answer to one message: None for a notification, and for an answer to a request of ours (none is sent).
pub fn handle(msg: &Value) -> Option<Value> {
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
                "instructions": visuals::RULE_TEXT,
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tools() })),
        "tools/call" => call(&params),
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
pub fn answer_line(line: &str) -> Option<Value> {
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    match serde_json::from_str::<Value>(line) {
        Err(_) => Some(error(Value::Null, -32700, "Parse error")),
        Ok(Value::Array(batch)) => {
            let answers: Vec<Value> = batch.iter().filter_map(handle).collect();
            (!answers.is_empty()).then_some(Value::Array(answers))
        }
        Ok(msg) => handle(&msg),
    }
}

/// Serves `input` until it ends, answering on `output`.
pub fn serve(input: impl BufRead, mut output: impl Write) -> std::io::Result<()> {
    for line in input.lines() {
        if let Some(answer) = answer_line(&line?) {
            writeln!(output, "{answer}")?;
            output.flush()?;
        }
    }
    Ok(())
}

/// `gasho-daemon mcp`.
pub fn main() -> i32 {
    match serve(std::io::stdin().lock(), std::io::stdout().lock()) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("gasho-daemon mcp: {e}");
            1
        }
    }
}

#[cfg(test)]
mod tests;
