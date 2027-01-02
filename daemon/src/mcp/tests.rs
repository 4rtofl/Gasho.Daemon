// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Gasho's MCP server as an agent speaks to it: initialize, the notification after it, tools/list and tools/call.
use serde_json::{Value, json};

use super::{StartOptions, Tools, answer_line, serve};

/// The server as the sessions started before `--tools` run it: the figures' tools alone.
const VISUALS: Tools = Tools {
    visuals: true,
    steps: false,
    ..Tools::ALL
};

fn ask(msg: Value) -> Value {
    ask_of(VISUALS, msg)
}

fn ask_of(on: Tools, msg: Value) -> Value {
    answer_line(on, &msg.to_string()).expect("an answer")
}

fn call(tool: &str, arguments: Value) -> Value {
    let a = ask(
        json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": tool, "arguments": arguments } }),
    );
    assert_eq!(a["id"], 3);
    a["result"].clone()
}

#[test]
fn it_says_its_tools_and_answers_in_the_version_of_mcp_the_client_asks_for() {
    let a = ask(json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "claude-code", "version": "2.1.345" }
    } }));
    assert_eq!(a["jsonrpc"], "2.0");
    assert_eq!(a["id"], 1);
    assert_eq!(a["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(a["result"]["capabilities"], json!({ "tools": {} }));
    assert_eq!(a["result"]["serverInfo"]["name"], "gasho");
    assert_eq!(a["result"]["instructions"], crate::visuals::RULE_TEXT);
    // A version it does not know: its newest.
    let a = ask(
        json!({ "jsonrpc": "2.0", "id": "x", "method": "initialize", "params": { "protocolVersion": "1999-01-01" } }),
    );
    assert_eq!(a["id"], "x");
    assert_eq!(a["result"]["protocolVersion"], "2025-11-25");
    // Notifications get no answer.
    assert_eq!(
        answer_line(VISUALS, r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#),
        None
    );
    assert_eq!(answer_line(VISUALS, "  "), None);
    assert_eq!(
        ask(json!({ "jsonrpc": "2.0", "id": 2, "method": "ping" }))["result"],
        json!({})
    );

    let tools = ask(json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }))["result"]["tools"].clone();
    let names: Vec<&str> = tools
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["visual_guide", "visual_check"]);
    assert_eq!(tools[1]["inputSchema"]["required"], json!(["block"]));
    assert_eq!(tools[0]["inputSchema"]["properties"]["about"]["type"], "string");
    for t in tools.as_array().unwrap() {
        assert_eq!(t["annotations"]["readOnlyHint"], true);
    }
}

#[test]
fn visual_check_answers_the_errors_and_warnings_with_their_places_and_the_block_to_place() {
    // A fixture with an error and a warning: the place of each.
    let broken = r#"{ "component": "funnel-chart", "title": "流れ", "stages": [{ "label": "Issue", "value": "12" }, { "label": "PR", "value": 5 }] }"#;
    let r = call("visual_check", json!({ "block": broken }));
    assert_eq!(r["isError"], false);
    let text = r["content"][0]["text"].as_str().unwrap();
    assert!(text.starts_with("置けません。誤りが 1 件あります。"), "{text}");
    assert!(
        text.contains("誤り：\n- `stages[0].value`：数を文字列で書いています（引用符を外す）"),
        "{text}"
    );
    assert!(text.contains("警告：\n- `source`："), "{text}");
    assert!(!text.contains("```gasho-ui"));
    assert_eq!(r["structuredContent"]["ok"], false);
    assert_eq!(r["structuredContent"]["errors"][0]["path"], "stages[0].value");
    assert!(r["structuredContent"].get("block").is_none());

    // Fenced, and right: the block to place, with the warnings.
    let right = "```gasho-ui\n{ \"component\": \"funnel-chart\", \"title\": \"流れ\", \"stages\": [{ \"label\": \"Issue\", \"value\": 12 }, { \"label\": \"PR\", \"value\": 5 }] }\n```";
    let r = call("visual_check", json!({ "block": right }));
    let text = r["content"][0]["text"].as_str().unwrap();
    assert!(text.starts_with("置けますが、警告が 1 件あります。"), "{text}");
    let block = r["structuredContent"]["block"].as_str().unwrap();
    assert!(block.starts_with("```gasho-ui\n{\n  \"v\": 1,"), "{block}");
    assert!(text.ends_with(&format!("返答には、次のブロックをそのまま置きます。\n\n{block}")));

    // Unreadable JSON: the whole block is the place.
    let text = call("visual_check", json!({ "block": "{ \"component\": " }))["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(text.contains("- （全体）：JSON として読めません："), "{text}");

    // No block: said, as an error of the call.
    let r = call("visual_check", json!({}));
    assert_eq!(r["isError"], true);
}

#[test]
fn visual_guide_answers_with_the_catalog_or_one_component() {
    let all = call("visual_guide", json!({}));
    assert_eq!(all["isError"], false);
    assert_eq!(all["content"][0]["text"], crate::visuals::guide(None, false));
    let one = call("visual_guide", json!({ "about": "funnel-chart" }));
    assert_eq!(
        one["content"][0]["text"],
        crate::visuals::guide(Some("funnel-chart"), false)
    );
    // Without arguments at all.
    let a = ask(json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": { "name": "visual_guide" } }));
    assert_eq!(a["result"]["content"][0]["text"], crate::visuals::guide(None, false));
}

#[test]
fn what_it_does_not_know_is_an_error_of_json_rpc() {
    let a = ask(json!({ "jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": { "name": "draw" } }));
    assert_eq!(a["error"]["code"], -32602);
    let a = ask(json!({ "jsonrpc": "2.0", "id": 6, "method": "resources/list" }));
    assert_eq!(a["error"]["code"], -32601);
    let a = answer_line(VISUALS, "{ not json").unwrap();
    assert_eq!(
        a,
        json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": "Parse error" } })
    );
    // A batch: an answer for each request.
    let a = answer_line(
        VISUALS,
        r#"[{"jsonrpc":"2.0","id":7,"method":"ping"},{"jsonrpc":"2.0","method":"notifications/initialized"}]"#,
    )
    .unwrap();
    assert_eq!(a, json!([{ "jsonrpc": "2.0", "id": 7, "result": {} }]));
}

#[test]
fn it_serves_a_line_for_each_message_until_its_input_ends() {
    let input = [
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-06-18" } }),
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
        json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": "visual_check", "arguments": { "block": "{}" } } }),
    ]
    .map(|m| m.to_string())
    .join("\n");
    let mut out = Vec::new();
    serve(VISUALS, input.as_bytes(), &mut out).unwrap();
    let lines: Vec<Value> = String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(
        lines.iter().map(|l| l["id"].clone()).collect::<Vec<_>>(),
        [json!(1), json!(2), json!(3)]
    );
    assert_eq!(
        lines[2]["result"]["structuredContent"]["errors"][0]["path"],
        "component"
    );
}

#[test]
fn the_tools_it_serves_are_those_tools_names_and_the_figures_alone_without_it() {
    let args = |a: &[&str]| a.iter().map(|w| w.to_string()).collect::<Vec<_>>();
    assert_eq!(Tools::of_args(&[]), VISUALS);
    let steps = Tools {
        visuals: false,
        steps: true,
        ..Tools::default()
    };
    let both = Tools {
        visuals: true,
        steps: true,
        ..Tools::default()
    };
    assert_eq!(Tools::of_args(&args(&["--tools", "steps"])), steps);
    assert_eq!(Tools::of_args(&args(&["--tools=visuals,steps"])), both);
    assert_eq!(Tools::of_args(&args(&["--tools", "steps,later"])), steps);
    assert_eq!(Tools::of_args(&args(&["--tools", ""])), Tools::default());
    assert_eq!(both.words(), "visuals,steps");
    assert_eq!(Tools::of_args(&args(&["--tools", &both.words()])), both);

    let names = |on: Tools| {
        let tools = ask_of(on, json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }))["result"]["tools"].clone();
        tools
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(names(steps), ["set_steps"]);
    assert_eq!(names(both), ["visual_guide", "visual_check", "set_steps"]);
    let instructions = |on: Tools| {
        ask_of(
            on,
            json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }),
        )["result"]["instructions"]
            .clone()
    };
    assert_eq!(instructions(steps), crate::steps::RULE_TEXT);
    assert_eq!(
        instructions(both),
        format!("{}{}", crate::visuals::RULE_TEXT, crate::steps::RULE_TEXT)
    );
    // A tool it does not serve is not known: set_steps without steps, the figures' without visuals.
    let call = |on: Tools, name: &str| {
        ask_of(
            on,
            json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": { "name": name, "arguments": {} } }),
        )
    };
    assert_eq!(call(VISUALS, "set_steps")["error"]["code"], -32602);
    assert_eq!(call(steps, "visual_guide")["error"]["code"], -32602);
}

#[test]
fn set_steps_takes_a_right_list_and_refuses_the_others_as_an_error_of_the_tool() {
    let on = Tools {
        visuals: false,
        steps: true,
        ..Tools::default()
    };
    let call = |steps: Value| {
        ask_of(
            on,
            json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": "set_steps", "arguments": { "steps": steps } } }),
        )["result"]
            .clone()
    };
    let r = call(json!([
        { "title": "読む", "status": "completed" },
        { "title": "書く", "status": "in_progress" },
        { "title": "確かめる", "status": "pending" }
    ]));
    assert_eq!(r["isError"], false);
    assert_eq!(
        r["content"][0]["text"],
        "工程を受けました（3 件中 1 件完了）。今の工程：書く。"
    );
    for (steps, reason) in [
        (
            json!([{ "title": "読む", "status": "in_progress" }, { "title": "書く", "status": "in_progress" }]),
            "in_progress の工程が 2 つあります",
        ),
        (json!([{ "title": "", "status": "pending" }]), "工程の名前が空です"),
        (
            json!([{ "title": "読む", "status": "doing" }]),
            "知らない状態です（doing）",
        ),
    ] {
        let r = call(steps);
        assert_eq!(r["isError"], true);
        let text = r["content"][0]["text"].as_str().unwrap();
        assert!(text.contains(reason), "{text}");
    }
    let tool = &ask_of(on, json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }))["result"]["tools"][0];
    assert_eq!(tool["inputSchema"]["required"], json!(["steps"]));
    assert_eq!(
        tool["inputSchema"]["properties"]["steps"]["items"]["properties"]["status"]["enum"],
        json!(["pending", "in_progress", "completed"])
    );
}

// 4rtofl/Gasho.Epic#851: data-table, with "table" alone (the Beta feature reply-data-table).
#[test]
fn the_cards_tools_and_the_rules_paragraph_are_there_with_g2rusl_alone() {
    let on = Tools {
        g2rusl: true,
        ..VISUALS
    };
    assert_eq!(on.words(), "visuals,g2rusl");
    assert_eq!(Tools::of_args(&["--tools".into(), on.words()]), on);
    let names = |on: Tools| {
        ask_of(on, json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }))["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(names(on), ["visual_guide", "visual_check", "g2_guide", "g2_check"]);
    assert_eq!(names(VISUALS), ["visual_guide", "visual_check"]);
    assert_eq!(
        on.rule(),
        format!("{}{}", crate::visuals::RULE_TEXT, crate::g2::RULE_TEXT)
    );
    assert_eq!(VISUALS.rule(), crate::visuals::RULE_TEXT);

    let call = |on: Tools, name: &str, arguments: Value| {
        ask_of(
            on,
            json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": { "name": name, "arguments": arguments } }),
        )
    };
    assert_eq!(call(VISUALS, "g2_check", json!({}))["error"]["code"], -32602);
    assert_eq!(call(VISUALS, "g2_guide", json!({}))["error"]["code"], -32602);
    let guide = |arguments: Value| {
        let result = call(on, "g2_guide", arguments)["result"].clone();
        assert_eq!(result["isError"], false);
        result["content"][0]["text"].as_str().unwrap().to_string()
    };
    let short = guide(json!({}));
    assert_eq!(short, crate::g2::guide::read(None));
    assert!(short.chars().count() <= 7_000, "{}", short.chars().count());
    assert_eq!(guide(json!({ "about": "すべて" })), crate::g2::guide::guide());
    assert!(guide(json!({ "about": "絵、live" })).contains("- <Canvas> "));
    let unknown = guide(json!({ "about": "地図" }));
    assert!(
        unknown.contains("「地図」") && unknown.contains("- 立体："),
        "{unknown}"
    );
    let listed = ask_of(on, json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/list" }))["result"]["tools"][2].clone();
    assert_eq!(listed["name"], "g2_guide");
    let schema = &listed["inputSchema"];
    assert_eq!(schema["properties"]["about"]["type"], "string");
    assert!(schema.get("required").is_none(), "{schema}");

    let right = call(on, "g2_check", json!({ "source": crate::g2::tests::CHOOSE }))["result"].clone();
    assert_eq!(right["isError"], false);
    let ticket = right["structuredContent"]["ticket"].as_str().unwrap();
    assert_eq!(ticket, g2rusl::ticket(crate::g2::tests::CHOOSE));
    assert!(
        right["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains(&format!("[g2:{ticket}]"))
    );
    let wrong = call(
        on,
        "g2_check",
        json!({ "source": "<Card title=\"t\">\n  {none}\n</Card>" }),
    )["result"]
        .clone();
    assert_eq!(wrong["structuredContent"]["ok"], false);
    assert_eq!(wrong["structuredContent"]["diagnostics"][0]["line"], 2);
    assert!(!wrong["content"][0]["text"].as_str().unwrap().contains("[g2:"));
    assert_eq!(call(on, "g2_check", json!({}))["result"]["isError"], true);
}

#[test]
fn the_tables_are_in_visual_guide_visual_check_and_the_rule_with_table_alone() {
    let on = Tools { table: true, ..VISUALS };
    assert_eq!(on.words(), "visuals,table");
    assert_eq!(Tools::of_args(&["--tools".into(), "visuals,table".into()]), on);
    // Without the figures' tools, "table" is not said.
    assert_eq!(Tools { visuals: false, ..on }.words(), "");
    assert_eq!(
        on.rule(),
        format!("{}{}", crate::visuals::RULE_TEXT, crate::visuals::TABLE_RULE_TEXT)
    );
    assert_eq!(VISUALS.rule(), crate::visuals::RULE_TEXT);

    let guide = |tools: Tools, about: Value| {
        ask_of(
            tools,
            json!({ "jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": { "name": "visual_guide", "arguments": about } }),
        )["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string()
    };
    assert!(guide(on, json!({})).contains("### data-table（Data Table）"));
    assert!(guide(on, json!({ "about": "data-table" })).starts_with("# 部品 data-table"));
    assert!(!guide(VISUALS, json!({})).contains("data-table"));
    assert!(!guide(VISUALS, json!({ "about": "data-table" })).contains("### data-table"));

    let table = r#"{ "component": "data-table", "title": "表", "source": "見本", "columns": [{ "key": "a", "label": "A", "type": "text" }], "rows": [{ "a": "x" }] }"#;
    let check = |tools: Tools| {
        ask_of(
            tools,
            json!({ "jsonrpc": "2.0", "id": 8, "method": "tools/call", "params": { "name": "visual_check", "arguments": { "block": table } } }),
        )["result"]["structuredContent"]
            .clone()
    };
    assert_eq!(check(on)["ok"], true);
    let off = check(VISUALS);
    assert_eq!(off["ok"], false);
    assert_eq!(off["errors"][0]["path"], "component");
}

// 4rtofl/Gasho.Daemon#430, 10: with "browser" alone, and none of them by itself
#[test]
fn the_browser_tools_are_served_with_browser_alone() {
    use crate::browser::tools as browser;
    let on = Tools {
        browser: true,
        ..VISUALS
    };
    assert_eq!(on.words(), "visuals,browser");
    assert_eq!(Tools::of_args(&["--tools".into(), on.words()]), on);
    assert!(on.rule().ends_with(browser::RULE_TEXT) && !VISUALS.rule().contains(browser::RULE_TEXT));
    let served = |tools: Tools| {
        let a = ask_of(tools, json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }));
        let list = a["result"]["tools"].as_array().unwrap().clone();
        list.iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect::<Vec<_>>()
    };
    let has = |tools: Tools| browser::NAMES.iter().all(|n| served(tools).iter().any(|s| s == n));
    assert!(has(on));
    assert!(!served(Tools::ALL).iter().any(|n| n.starts_with("browser_")));
    // Beside the interactive cards of a reply, each has its own.
    let both = Tools { g2rusl: true, ..on };
    assert_eq!(both.words(), "visuals,browser,g2rusl");
    assert_eq!(Tools::of_args(&["--tools".into(), both.words()]), both);
    let cards = ["g2_guide", "g2_check"];
    assert!(has(both) && cards.iter().all(|n| served(both).iter().any(|s| s == n)));
    assert!(both.rule().contains(browser::RULE_TEXT) && both.rule().contains(crate::g2::RULE_TEXT));
    // Started again: its own, whatever one started now has.
    assert!(on.again(Tools::ALL).browser && !Tools::ALL.again(on).browser);
}

// 4rtofl/Gasho.Daemon#500: the orchestration tools and their paragraph of the rule, with "orchestration" alone: a session
// whose start did not ask for them is given what it was given before.
#[test]
fn the_orchestration_tools_and_their_rule_are_there_with_orchestration_alone() {
    let now = Tools {
        screen: true,
        ..Tools::ALL
    };
    let on = now.asked(&StartOptions {
        orchestration: true,
        ..StartOptions::default()
    });
    let off = now.asked(&StartOptions::default());
    assert_eq!(off, now);
    assert_eq!(on.words(), format!("{},orchestration", off.words()));
    assert_eq!(Tools::of_args(&["--tools".into(), on.words()]), on);
    let names = |on: Tools| -> Vec<String> {
        ask_of(on, json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }))["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect()
    };
    assert!(!names(off).iter().any(|n| n.starts_with("orchestration")));
    let mut with = names(off);
    with.extend(crate::orchestration::NAMES.map(String::from));
    assert_eq!(names(on), with);
    assert!(!off.rule().contains("orchestration"));
    assert_eq!(on.rule(), format!("{}{}", off.rule(), crate::orchestration::RULE_TEXT));
    let call = ask_of(
        off,
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": { "name": "orchestration_roster", "arguments": {} } }),
    );
    assert_eq!(call["error"]["code"], -32602);

    // A session that starts again keeps its own, whatever a session started now is given.
    assert_eq!(on.again(now), on);
    assert_eq!(off.again(on), off);
}

// 4rtofl/Gasho.Daemon#632: Claude Code loads the tools for writing a reply from the start, and the others when it looks
// for them.
#[test]
fn the_tools_for_a_reply_alone_are_marked_to_load_from_the_start() {
    let on = Tools {
        screen: true,
        table: true,
        g2rusl: true,
        orchestration: true,
        ..Tools::ALL
    };
    let list = ask_of(on, json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }))["result"]["tools"].clone();
    let list = list.as_array().unwrap();
    let names: Vec<&str> = list.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, on.names());
    let (marked, others): (Vec<&Value>, Vec<&Value>) =
        list.iter().partition(|t| t["_meta"]["anthropic/alwaysLoad"] == true);
    let mut marked: Vec<&str> = marked.iter().map(|t| t["name"].as_str().unwrap()).collect();
    marked.sort_unstable();
    assert_eq!(
        marked,
        ["g2_check", "g2_guide", "set_steps", "visual_check", "visual_guide"]
    );
    // The others say nothing of it, not even false.
    assert_eq!(
        others.len(),
        crate::senju::tools::NAMES.len() + crate::orchestration::NAMES.len()
    );
    for t in others {
        assert!(t["_meta"].get("anthropic/alwaysLoad").is_none(), "{t}");
    }
}

// 4rtofl/Gasho.Epic#1842: an agent would widen its own permissions.
#[test]
fn no_tool_changes_the_permissions_of_a_session() {
    let all = Tools {
        screen: true,
        ..Tools::ALL
    }
    .asked(&StartOptions {
        browser: true,
        orchestration: true,
        ..StartOptions::default()
    });
    let listed = ask_of(all, json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }));
    let tools = listed["result"]["tools"].as_array().unwrap();
    assert!(!tools.is_empty());
    for t in tools {
        let name = t["name"].as_str().unwrap();
        assert!(!name.to_lowercase().contains("permission"), "{name}");
        let takes = t["inputSchema"]["properties"].as_object();
        assert!(takes.is_none_or(|p| !p.contains_key("permission")), "{name}");
    }
    for name in ["session.setPermissions", "session_set_permissions", "set_permissions"] {
        let arguments = json!({ "sessionId": "s", "permission": "full-access" });
        let params = json!({ "name": name, "arguments": arguments });
        let a = ask_of(
            all,
            json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": params }),
        );
        assert_eq!(a["error"]["code"], -32602, "{name}");
    }
}
