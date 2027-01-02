// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The screen tools of Gasho's MCP server (`gasho-daemon mcp --tools …,screen`): how they are
// listed, how a call becomes a ScreenCommand, how a ScreenResult becomes the tool's answer, and how `gasho-daemon mcp`
// passes a call to gasho-daemon over the control socket (op screen.call), naming its session by the key it was started
// with (KEY_ENV). gasho-daemon decides whether the call may go (senju.rs) and sends it to the Gasho server.
use std::io::{BufRead, BufReader, Write};
use std::time::Duration;

use gasho_os::ipc::blocking::LocalStream;
use gasho_protocol::{ScreenCommand, ScreenResult};
use serde_json::{Map, Value, json};

/// The variables `gasho-daemon mcp` is started with for the tools gasho-daemon answers (Tools::needs_key): the key that
/// names its session (made anew at each start of the agent), and gasho-daemon's control socket.
pub const KEY_ENV: &str = "GASHO_SCREEN_KEY";
pub const SOCKET_ENV: &str = "GASHO_SCREEN_SOCKET";

/// The control socket's op that calls a screen tool, or a browser tool (browser/tools.rs).
pub const CALL_OP: &str = "screen.call";

/// How long a call waits for the person's answer to a question before it says it waits (and the answer, when it
/// comes later, is told to the session in a line).
pub const ANSWER_WAIT: Duration = Duration::from_secs(60);
/// How long gasho-daemon waits for screen.result: the Gasho server answers within 30 s (it waits for gasho-senju that
/// long, then answers "failed").
pub const RESULT_WAIT: Duration = Duration::from_secs(35);
/// How long `gasho-daemon mcp` waits for gasho-daemon's answer, and the tool timeout the agents are given (Codex's
/// tool_timeout_sec): longer than the longest a call takes in gasho-daemon, a question and the call, and once more
/// after "notAllowed" (the person is asked again): 2 × (ANSWER_WAIT + RESULT_WAIT).
pub const TOOL_TIMEOUT: Duration = Duration::from_secs(2 * (60 + 35) + 20);
/// wait waits at most this long.
pub const MAX_WAIT_SECONDS: f64 = 30.0;

pub const DEVICES: &str = "screen_devices";
pub const WAIT: &str = "screen_wait";

/// The tools, by the commands they send (ScreenAction), then those that need no leave.
pub const NAMES: [&str; 10] = [
    "screen_screenshot",
    "screen_zoom",
    "screen_click",
    "screen_type_text",
    "screen_key",
    "screen_scroll",
    "screen_move",
    "screen_drag",
    DEVICES,
    WAIT,
];

/// The paragraph of the rule on the screen tools.
pub const RULE_TEXT: &str = "画面の道具（screen_*）は、Gasho に登録した端末（Senju）の画面を撮り、押し、文字を打つ。座標は撮った画像の画素のまま渡す。操作の答えには、落ち着いてから撮り直した画面が付く。断られたら、答えの文のとおりにし、同じ呼び出しを繰り返さない。";

fn device_prop() -> Value {
    json!({ "type": "string", "description": "端末（Senju）の id。1 つしか無ければ省く" })
}

fn int(description: &str) -> Value {
    json!({ "type": "integer", "description": description })
}

/// The tools, as tools/list says them. The descriptions are short: every session that has them carries them.
pub fn list() -> Vec<Value> {
    let xy = |props: &mut Map<String, Value>| {
        props.insert("x".into(), int("画像の画素"));
        props.insert("y".into(), int("画像の画素"));
    };
    let shot = json!({ "type": "boolean", "description": "false なら、操作のあと撮らない" });
    let screen = json!({ "type": "string", "description": "画面の id（screen_devices）。省けば主の画面" });
    let modifiers = json!({ "type": "string", "description": "押したままにするキー（shift、ctrl+alt）" });
    let button = json!({ "type": "string", "enum": ["left", "right", "middle"] });
    let tool =
        |name: &str, title: &str, description: &str, props: Map<String, Value>, required: &[&str], read_only: bool| {
            json!({
                "name": name,
                "title": title,
                "description": description,
                "inputSchema": { "type": "object", "properties": props, "required": required },
                "annotations": { "readOnlyHint": read_only, "destructiveHint": !read_only, "openWorldHint": true },
            })
        };
    let base = |with_screen: bool| {
        let mut p = Map::new();
        p.insert("device".into(), device_prop());
        if with_screen {
            p.insert("screen".into(), screen.clone());
        }
        p
    };
    let mut zoom = base(true);
    xy(&mut zoom);
    zoom.insert("width".into(), int("画像の画素"));
    zoom.insert("height".into(), int("画像の画素"));
    let mut click = base(true);
    xy(&mut click);
    click.insert("button".into(), button.clone());
    click.insert("count".into(), int("2 でダブルクリック"));
    click.insert("modifiers".into(), modifiers.clone());
    click.insert("screenshot".into(), shot.clone());
    let mut type_text = base(false);
    type_text.insert(
        "text".into(),
        json!({ "type": "string", "description": "日本語も、そのまま打つ" }),
    );
    type_text.insert("screenshot".into(), shot.clone());
    let mut key = base(false);
    key.insert(
        "keys".into(),
        json!({ "type": "string", "description": "ctrl+s、Return、alt+Tab など" }),
    );
    key.insert("count".into(), int("押す回数"));
    key.insert("screenshot".into(), shot.clone());
    let mut scroll = base(true);
    xy(&mut scroll);
    scroll.insert("dx".into(), int("右が正（ノッチ）"));
    scroll.insert("dy".into(), int("下が正（ノッチ）"));
    scroll.insert("modifiers".into(), modifiers.clone());
    scroll.insert("screenshot".into(), shot.clone());
    let mut mv = base(true);
    xy(&mut mv);
    mv.insert("screenshot".into(), shot.clone());
    let mut drag = base(true);
    xy(&mut drag);
    drag.insert("toX".into(), int("画像の画素"));
    drag.insert("toY".into(), int("画像の画素"));
    drag.insert("button".into(), button);
    drag.insert("modifiers".into(), modifiers);
    drag.insert("screenshot".into(), shot);
    let mut wait = Map::new();
    wait.insert(
        "seconds".into(),
        json!({ "type": "number", "minimum": 0, "maximum": MAX_WAIT_SECONDS, "description": "待つ秒数" }),
    );
    vec![
        tool(NAMES[0], "画面を撮る", "端末の画面を撮る。", base(true), &[], true),
        tool(
            NAMES[1],
            "画面の一部を拡大する",
            "画面の一部を拡大して撮る。小さな字を読むとき。",
            zoom,
            &["x", "y", "width", "height"],
            true,
        ),
        tool(NAMES[2], "押す", "(x, y) を押す。", click, &["x", "y"], false),
        tool(
            NAMES[3],
            "文字を打つ",
            "キーボードのフォーカスのある所に文字を打つ。先に欄を押す。",
            type_text,
            &["text"],
            false,
        ),
        tool(NAMES[4], "キーを押す", "キーを同時に押す。", key, &["keys"], false),
        tool(
            NAMES[5],
            "スクロールする",
            "(x, y) でスクロールする。",
            scroll,
            &["x", "y", "dx", "dy"],
            false,
        ),
        tool(
            NAMES[6],
            "ポインターを動かす",
            "押さずに (x, y) へ動かす。",
            mv,
            &["x", "y"],
            false,
        ),
        tool(
            NAMES[7],
            "ドラッグする",
            "(x, y) で押して (toX, toY) で離す。",
            drag,
            &["x", "y", "toX", "toY"],
            false,
        ),
        tool(
            DEVICES,
            "端末の一覧",
            "画面を見せる端末（Senju）と画面、このセッションの許可の一覧。画像は無い。",
            Map::new(),
            &[],
            true,
        ),
        tool(WAIT, "待つ", "アプリを待つ（30 秒まで）。撮らない。", wait, &[], true),
    ]
}

/// The command of a call of the tool `name` (one of NAMES' first eight), and the Senju it names. Err: what is wrong
/// with the arguments, for the agent.
pub fn command_of(name: &str, args: &Value) -> Result<(Option<String>, ScreenCommand), String> {
    let action = name
        .strip_prefix("screen_")
        .filter(|a| NAMES[..8].contains(&name) && !a.is_empty())
        .ok_or_else(|| format!("画面の命令ではありません：{name}"))?;
    let mut o = match args {
        Value::Object(o) => o.clone(),
        Value::Null => Map::new(),
        _ => return Err("引数はオブジェクトで渡します。".into()),
    };
    let device = match o.remove("device") {
        None | Some(Value::Null) => None,
        Some(Value::String(d)) => Some(d),
        Some(_) => return Err("device は文字列で渡します。".into()),
    };
    o.insert("type".into(), json!(action));
    let command: ScreenCommand =
        serde_json::from_value(Value::Object(o)).map_err(|e| format!("引数が違います：{e}"))?;
    if command == ScreenCommand::Unrecognized {
        return Err(format!("画面の命令ではありません：{name}"));
    }
    Ok((device, command))
}

/// A tool's answer: text, an error.
pub fn text_answer(text: impl Into<String>, is_error: bool) -> Value {
    json!({ "content": [{ "type": "text", "text": text.into() }], "isError": is_error })
}

/// The answer to a command that went: its image, with what its pixels are, and Senju's text; or why it was refused.
pub fn answer_of(command: &ScreenCommand, device_name: &str, r: &ScreenResult) -> Value {
    if let Some(refused) = &r.refused {
        return text_answer(refused.reason.clone(), true);
    }
    let mut content = Vec::new();
    let mut text = Vec::new();
    if let Some(i) = &r.image {
        content.push(json!({ "type": "image", "data": i.data, "mimeType": i.mime }));
        let on = i.screen.as_deref().map(|s| format!("（画面 {s}）")).unwrap_or_default();
        match command {
            ScreenCommand::Zoom { x, y, width, height, .. } => text.push(format!(
                "{device_name}の画面の x={}〜{}、y={}〜{} を拡大した {}x{} の画像{on}。この画像の画素は画面の画素ではない。押すときは、画面の座標（この画像の (px, py) は ({} + px×{}/{}, {} + py×{}/{})）で渡す。",
                x.0,
                x.0 + width.0,
                y.0,
                y.0 + height.0,
                i.width.0,
                i.height.0,
                x.0,
                width.0,
                i.width.0,
                y.0,
                height.0,
                i.height.0
            )),
            _ => text.push(format!(
                "{device_name}の画面 {}x{} 画素{on}。座標は、この画像の画素のまま渡す（左上が原点）。",
                i.width.0, i.height.0
            )),
        }
    }
    if let Some(t) = r.text.as_deref().filter(|t| !t.is_empty()) {
        text.push(t.to_string());
    }
    if text.is_empty() {
        text.push("済みました。".into());
    }
    content.push(json!({ "type": "text", "text": text.join("\n") }));
    json!({ "content": content, "isError": false })
}

/// Passes a call of a tool that gasho-daemon answers to it, with the control socket's `op` for it (CALL_OP, or
/// orchestration::CALL_OP), and gives its answer, as `gasho-daemon mcp`'s answer to tools/call. `var`: the environment.
pub fn call_daemon(op: &str, name: &str, args: &Value, var: impl Fn(&str) -> Option<String>) -> Value {
    let (Some(key), Some(socket)) = (
        var(KEY_ENV).filter(|k| !k.is_empty()),
        var(SOCKET_ENV).filter(|s| !s.is_empty()),
    ) else {
        return text_answer(
            "この道具は、Gasho が起動したセッションでだけ使えます。このセッションには使えません。",
            true,
        );
    };
    let req = json!({ "op": op, "key": key, "tool": name, "arguments": args });
    match request(&socket, &req) {
        Ok(r) if r.get("ok") == Some(&Value::Bool(true)) => r
            .get("result")
            .cloned()
            .unwrap_or_else(|| text_answer("gasho-daemon が答えを返しませんでした。", true)),
        Ok(r) => text_answer(
            r.get("error")
                .and_then(Value::as_str)
                .unwrap_or("gasho-daemon が断りました。")
                .to_string(),
            true,
        ),
        Err(e) => text_answer(
            format!(
                "gasho-daemon に届きませんでした（{e}）。gasho-daemon が動いていないか、更新の途中かもしれません。少し待ってから、もう一度呼びます。"
            ),
            true,
        ),
    }
}

fn request(socket: &str, req: &Value) -> std::io::Result<Value> {
    let mut c = LocalStream::connect(socket)?;
    c.set_read_timeout(Some(TOOL_TIMEOUT))?;
    c.write_all(format!("{req}\n").as_bytes())?;
    let mut line = String::new();
    BufReader::new(c).read_line(&mut line)?;
    serde_json::from_str(&line).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

#[cfg(all(test, unix))]
mod tests;
