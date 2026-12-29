// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use super::testing::{fake_daemon, refused_answer, shot_answer};
use super::*;

use crate::mcp::Tools;
use crate::session_args::GashoMcp;

/// Gasho's MCP server as gasho-daemon gives it to a session, with the screen tools or without.
fn server(screen: bool) -> GashoMcp {
    let m = GashoMcp {
        program: "/g/gasho-daemon".into(),
        tools: Tools { screen, ..Tools::ALL },
        screen: None,
    };
    m.with_screen("key-1".into(), "/s/control.sock".into())
}

fn env() -> ScreenEnv {
    ScreenEnv {
        key: "key-1".into(),
        socket: "/s/control.sock".into(),
        screen: true,
        html: false,
        orchestration: false,
    }
}

// The mocks read the key and the socket where gasho-daemon gives them to each agent (session_args.rs): Claude Code's
// --mcp-config, Codex's mcp_servers.gasho, ACP's mcpServers. Without the screen tools, there are none.
#[test]
fn the_key_and_the_socket_are_read_where_gasho_daemon_gives_them_to_each_agent() {
    let with = server(true);
    assert_eq!(of_claude_args(&with.claude_args()), Some(env()));
    let mut split = with.claude_args();
    let config = split[0].strip_prefix("--mcp-config=").unwrap().to_string();
    split[0] = config;
    split.insert(0, "--mcp-config".into());
    assert_eq!(of_claude_args(&split), Some(env()));
    let mut thread = json!({ "cwd": "/w" });
    with.add_to_codex(&mut thread);
    assert_eq!(of_codex(&thread), Some(env()));
    let session = json!({ "cwd": "/w", "mcpServers": [with.acp()] });
    assert_eq!(of_acp(&session), Some(env()));

    let without = server(false);
    assert_eq!(of_claude_args(&without.claude_args()), None);
    let mut thread = json!({ "cwd": "/w" });
    without.add_to_codex(&mut thread);
    assert_eq!(of_codex(&thread), None);
    assert_eq!(of_acp(&json!({ "mcpServers": [without.acp()] })), None);
    assert_eq!(of_acp(&json!({ "mcpServers": [] })), None);
    assert_eq!(of_claude_args(&["--model".into(), "opus".into()]), None);
}

// A call goes as `gasho-daemon mcp` sends it (screen.call with the session's key), and its answer is shown as each
// agent keeps an MCP tool's.
#[test]
fn a_call_goes_over_the_control_socket_with_the_key_and_its_answer_is_kept_as_the_agents_keep_it() {
    let d = fake_daemon(vec![shot_answer(), refused_answer("断りました")]);
    let input = json!({ "device": "モックの Senju（つながっている）" });
    let called = call(Some(&d.env), "screen_screenshot", &input).unwrap();
    assert_eq!(
        d.asked.lock().unwrap()[0],
        json!({ "op": "screen.call", "key": "key-1", "tool": "screen_screenshot", "arguments": input })
    );
    assert!(!called.error());
    assert!(called.has_image());
    assert!(called.shown().starts_with("[画像] モックの Senju"));
    assert_eq!(
        called.claude_content()[0],
        json!({ "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "iVBORw0KGgo=" } })
    );
    assert_eq!(called.mcp_content(), shot_answer()["content"]);
    let refused = call(Some(&d.env), "screen_click", &json!({ "x": 1, "y": 2 })).unwrap();
    assert!(refused.error());
    assert_eq!(refused.text(), "断りました");
    assert!(!refused.has_image());
    // Not given the tools: there is no call.
    assert_eq!(call(None, "screen_screenshot", &input), None);
}

#[test]
fn a_step_names_a_screen_tool_with_an_input_its_command_reads() {
    assert!(check("screen_screenshot", &json!({})).is_ok());
    assert!(check("screen_devices", &json!({})).is_ok());
    assert!(check("screen_wait", &json!({ "seconds": 1 })).is_ok());
    assert!(check("screen_click", &json!({ "device": "d", "x": 1, "y": 2 })).is_ok());
    assert!(check("screen_click", &json!({ "x": 1 })).is_err());
    assert!(check("screen_type_text", &json!({ "text": 1 })).is_err());
    assert!(check("screen_nope", &json!({})).is_err());
    assert!(check("set_steps", &json!({})).is_err());
    assert!(check("screen_screenshot", &json!([])).is_err());
}

// Why there are no mock Senjus is said, when the mocks' folder says it; else how a session is given the tools.
#[test]
fn a_session_without_the_tools_says_why_there_are_no_mock_senjus() {
    let dir = tempfile::tempdir().unwrap();
    assert!(no_tools_text("screen_devices", Some(dir.path())).contains("チャネルを Beta"));
    assert!(no_tools_text("screen_devices", None).contains("チャネルを Beta"));
    std::fs::write(
        dir.path().join(crate::mock_agents::senju::MISSING_FILE),
        "gasho-hub が見つからない",
    )
    .unwrap();
    assert!(
        no_tools_text("screen_devices", Some(dir.path()))
            .starts_with("仮の Senju がありません（gasho-hub が見つからない）。")
    );
}
