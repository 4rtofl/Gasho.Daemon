// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What Codex's app-server says, in Gasho's terms (codex-map.test.ts).
use super::*;

fn command(extra: Value) -> Value {
    let mut c = json!({
        "type": "commandExecution",
        "id": "exec-1",
        "command": "touch a.txt",
        "status": "completed",
        "aggregatedOutput": "done",
        "exitCode": 0,
        "startedAtMs": 1_000,
        "completedAtMs": 2_000,
    });
    for (k, v) in extra.as_object().unwrap() {
        c[k] = v.clone();
    }
    c
}

fn uuids(entries: &[TranscriptEntry]) -> Vec<&str> {
    entries.iter().map(|e| e.uuid.as_str()).collect()
}

fn as_json(e: &TranscriptEntry) -> Value {
    serde_json::to_value(e).unwrap()
}

#[test]
fn a_threads_status_an_answer_waited_for_is_waiting_and_work_without_one_is_busy() {
    let s = |v: Value| session_status_of(Some(&v));
    assert_eq!(s(json!({ "type": "idle" })), SessionStatus::Idle);
    assert_eq!(s(json!({ "type": "active", "activeFlags": [] })), SessionStatus::Busy);
    assert_eq!(
        s(json!({ "type": "active", "activeFlags": ["waitingOnApproval"] })),
        SessionStatus::Waiting
    );
    assert_eq!(
        s(json!({ "type": "active", "activeFlags": ["waitingOnUserInput"] })),
        SessionStatus::Waiting
    );
    assert_eq!(s(json!({ "type": "systemError" })), SessionStatus::Idle);
    assert_eq!(s(json!({ "type": "notLoaded" })), SessionStatus::Unknown);
    assert_eq!(session_status_of(None), SessionStatus::Unknown);
}

#[test]
fn what_the_person_and_the_agent_say_are_the_conversations_text_reasoning_is_not_shown() {
    let user = json!({
        "type": "userMessage",
        "id": "u1",
        "content": [{ "type": "text", "text": "こんにちは" }, { "type": "localImage", "path": "/x.png" }],
        "startedAtMs": 1_000,
    });
    assert_eq!(
        entries_of_item(&user, false).iter().map(as_json).collect::<Vec<_>>(),
        vec![json!({
            "uuid": "u1", "ts": "1970-01-01T00:00:01.000Z", "role": "user",
            "blocks": [{ "type": "text", "text": "こんにちは" }, { "type": "image" }],
        })]
    );
    assert!(entries_of_item(&user, true).is_empty());
    // An image sent from Gasho shows by the line that mentions it.
    let from_gasho = json!({
        "type": "userMessage",
        "id": "u2",
        "content": [
            { "type": "text", "text": "見て\n\n@/att/1-x.png" },
            { "type": "localImage", "path": "/att/1-x.png" },
        ],
    });
    assert_eq!(
        as_json(&entries_of_item(&from_gasho, false)[0])["blocks"],
        json!([{ "type": "text", "text": "見て\n\n@/att/1-x.png" }])
    );
    let image_alone =
        json!({ "type": "userMessage", "id": "u3", "content": [{ "type": "localImage", "path": "/tmp/p.png" }] });
    assert_eq!(
        as_json(&entries_of_item(&image_alone, false)[0])["blocks"],
        json!([{ "type": "image" }])
    );
    let said = entries_of_item(&json!({ "type": "agentMessage", "id": "m1", "text": "はい" }), false);
    assert_eq!(
        said.iter().map(as_json).collect::<Vec<_>>(),
        vec![json!({ "uuid": "m1", "role": "assistant", "blocks": [{ "type": "text", "text": "はい" }] })]
    );
    assert!(entries_of_item(&json!({ "type": "agentMessage", "id": "m2", "text": "" }), false).is_empty());
    // The plan a turn in Plan ends with (0.180.0): Codex asks nothing about it. Not while it is still written.
    let plan = json!({ "type": "plan", "id": "p1", "text": "1. 入口を直す" });
    assert_eq!(
        entries_of_item(&plan, false).iter().map(as_json).collect::<Vec<_>>(),
        [json!({ "uuid": "p1", "role": "assistant", "blocks": [{ "type": "text", "text": "1. 入口を直す" }] })]
    );
    assert!(entries_of_item(&json!({ "type": "plan", "id": "p1", "text": "" }), true).is_empty());
    assert!(entries_of_item(&json!({ "type": "reasoning", "id": "r1", "summary": ["…"] }), false).is_empty());
}

#[test]
fn a_command_shows_as_a_call_when_it_starts_and_with_its_result_when_it_ends() {
    let started = entries_of_item(&command(json!({ "status": "inProgress" })), true);
    assert_eq!(started.len(), 1);
    assert_eq!(
        as_json(&started[0])["blocks"],
        json!([{ "type": "tool_use", "id": "exec-1", "name": "Bash", "input": "{\"command\":\"touch a.txt\"}", "summary": "touch a.txt" }])
    );
    let done = entries_of_item(&command(json!({})), false);
    assert_eq!(done[0].uuid, started[0].uuid);
    assert_eq!(done[1].role, TranscriptEntryRole::User);
    assert_eq!(done[1].ts.as_deref(), Some("1970-01-01T00:00:02.000Z"));
    assert_eq!(
        as_json(&done[1])["blocks"],
        json!([{ "type": "tool_result", "toolUseId": "exec-1", "content": "done", "isError": false }])
    );
}

#[test]
fn a_command_shows_as_the_agent_wrote_it_without_the_shell_codex_runs_it_in() {
    let shown = |command: &str| {
        let call = tool_of(&command_item(command)).unwrap();
        assert_eq!(call.name, "Bash");
        (call.input["command"].as_str().unwrap().to_string(), call.hook_summary())
    };
    assert_eq!(shown("/bin/zsh -lc 'ls -la'"), ("ls -la".into(), "ls -la".into()));
    // As app-server 0.162.0 wrote a command with single quotes in it.
    assert_eq!(
        shown("/bin/zsh -lc \"pwd && sed -n '1,200p' hello.txt\"").0,
        "pwd && sed -n '1,200p' hello.txt"
    );
    assert_eq!(
        shown(r#"/bin/bash -c "echo \"\$HOME\" \\\` ""#).0,
        r#"echo "$HOME" \` "#
    );
    // Quoted otherwise, or not run in a shell: as Codex says it.
    for command in [
        r"/bin/zsh -lc 'it'\''s'",
        r#"/bin/zsh -lc "a $b""#,
        "rg -n foo src",
        "/bin/zsh -lc ls",
    ] {
        assert_eq!(shown(command).0, command);
    }
    let long = format!("/bin/zsh -lc 'echo {}'", "x".repeat(400));
    let call = tool_of(&command_item(&long)).unwrap();
    assert!(
        call.hook_summary()
            .starts_with(&format!("echo {}… (+", "x".repeat(195)))
    );
}

fn command_item(line: &str) -> Value {
    command(json!({ "command": line }))
}

#[test]
fn a_command_that_failed_or_was_declined_is_an_error() {
    let is_error = |item: Value| {
        let e = entries_of_item(&item, false);
        matches!(e[1].blocks[0], TranscriptBlock::ToolResult { is_error: true, .. })
    };
    assert!(is_error(command(json!({ "exitCode": 1 }))));
    assert!(is_error(command(
        json!({ "status": "declined", "exitCode": null, "aggregatedOutput": null })
    )));
    assert!(is_error(command(json!({ "status": "failed", "exitCode": null }))));
    assert!(!is_error(command(json!({ "exitCode": null }))));
}

#[test]
fn a_file_change_is_an_apply_patch_call_with_the_files_it_changes() {
    let item = json!({
        "type": "fileChange", "id": "p1", "status": "completed",
        "changes": [{ "path": "a.txt", "kind": { "type": "update" }, "diff": "+1" }],
    });
    let e = entries_of_item(&item, false);
    let TranscriptBlock::ToolUse { name, input, .. } = &e[0].blocks[0] else {
        panic!("not a call")
    };
    assert_eq!(name, "apply_patch");
    assert_eq!(
        input,
        "{\"changes\":[{\"path\":\"a.txt\",\"kind\":\"update\",\"diff\":\"+1\"}]}"
    );
    let two = json!({
        "type": "fileChange", "id": "p2", "status": "inProgress",
        "changes": [
            { "path": "/w/a.txt", "kind": { "type": "update" }, "diff": "+1" },
            { "path": "/w/b.txt", "kind": { "type": "add" }, "diff": "b" },
        ],
    });
    assert_eq!(
        as_json(&entries_of_item(&two, true)[0])["blocks"][0]["summary"],
        "/w/a.txt, /w/b.txt"
    );
    assert_eq!(
        as_json(&e[1])["blocks"],
        json!([{ "type": "tool_result", "toolUseId": "p1", "content": "a.txt", "isError": false }])
    );
}

fn blocks(item: &Value, started: bool) -> Vec<Value> {
    entries_of_item(item, started)
        .iter()
        .map(|e| as_json(e)["blocks"][0].clone())
        .collect()
}

// 4rtofl/Gasho.Daemon#554, #577: the screens read in them which sessions were started, and how each goes.
#[test]
fn the_answers_of_orchestration_delegate_and_collect_are_shown_whole_and_what_they_are_given_and_others_are_cut() {
    let answer = crate::orchestration::tests::long_answer();
    let replies = crate::orchestration::tests::long_replies();
    let shown = |tool: &str, answer: &str| {
        let call = json!({
            "type": "mcpToolCall", "id": "c1", "server": "gasho", "tool": tool, "status": "completed",
            "arguments": { "tasks": [{ "prompt": "調".repeat(5000) }] },
            "result": { "content": [{ "type": "text", "text": answer }] }, "error": null,
        });
        let of = |i: usize, key: &str| blocks(&call, false)[i][key].as_str().unwrap().to_string();
        (of(0, "input"), of(1, "content"))
    };
    let (input, content) = shown("orchestration_delegate", &answer);
    assert_eq!(content, answer);
    assert!(input.ends_with(" chars)") && input.chars().count() < 2100, "{input}");
    assert_eq!(shown("orchestration_collect", &replies).1, replies);
    assert_eq!(shown("orchestration_roster", &answer).1, clip(&answer, 2000));
    // Not without an end.
    for tool in ["orchestration_delegate", "orchestration_collect"] {
        let (_, endless) = shown(tool, &"あ".repeat(1_000_000));
        assert!(endless.chars().count() < 50_000, "{tool}");
    }
}

#[test]
fn an_mcp_tool_is_named_as_claude_code_names_one_with_its_arguments_and_the_text_it_gave() {
    let call = json!({
        "type": "mcpToolCall", "id": "c1", "server": "github", "tool": "get_issue", "status": "inProgress",
        "arguments": { "owner": "4rtofl", "number": 60 }, "result": null, "error": null,
    });
    assert_eq!(
        blocks(&call, true),
        vec![json!({
            "type": "tool_use", "id": "c1", "name": "mcp__github__get_issue",
            "input": "{\"owner\":\"4rtofl\",\"number\":60}", "summary": "{\"owner\":\"4rtofl\",\"number\":60}",
        })]
    );
    let mut done = call.clone();
    done["status"] = json!("completed");
    done["result"] =
        json!({ "content": [{ "type": "text", "text": "a" }, { "type": "image" }, { "type": "text", "text": "b" }] });
    assert_eq!(
        blocks(&done, false)[1],
        json!({ "type": "tool_result", "toolUseId": "c1", "content": "a\nb", "isError": false })
    );
    done["result"] = json!({ "content": [], "structuredContent": { "n": 1 } });
    assert_eq!(blocks(&done, false)[1]["content"], "{\"n\":1}");
    done["status"] = json!("failed");
    done["result"] = json!(null);
    done["error"] = json!({ "message": "not found" });
    assert_eq!(
        blocks(&done, false)[1],
        json!({ "type": "tool_result", "toolUseId": "c1", "content": "not found", "isError": true })
    );
}

#[test]
fn starting_a_subagent_is_an_agent_call_and_the_other_calls_about_subagents_say_what_they_did() {
    // As app-server 0.162.0 sent them.
    let spawn = json!({
        "type": "collabAgentToolCall", "id": "s1", "tool": "spawnAgent", "status": "inProgress",
        "senderThreadId": "t", "receiverThreadIds": [], "prompt": "Read hello.txt and report its content.",
        "model": "", "reasoningEffort": "medium", "agentsStates": {},
    });
    let started = blocks(&spawn, true);
    assert_eq!(
        started,
        vec![json!({
            "type": "tool_use", "id": "s1", "name": "Agent",
            "input": "{\"prompt\":\"Read hello.txt and report its content.\"}",
            "summary": "Read hello.txt and report its content.",
        })]
    );
    let mut spawned = spawn.clone();
    spawned["status"] = json!("completed");
    spawned["receiverThreadIds"] = json!(["a1"]);
    spawned["model"] = json!("gpt-5.6-luna");
    spawned["agentsStates"] = json!({ "a1": { "status": "pendingInit", "message": null } });
    let done = blocks(&spawned, false);
    assert_eq!(done[0], started[0]);
    assert_eq!(
        done[1],
        json!({ "type": "tool_result", "toolUseId": "s1", "content": "a1: pendingInit", "isError": false })
    );
    assert_eq!(agents_of(&spawned), ["a1"]);

    let wait = json!({
        "type": "collabAgentToolCall", "id": "w1", "tool": "wait", "status": "completed",
        "senderThreadId": "t", "receiverThreadIds": ["a1", "a2"], "prompt": null,
        "agentsStates": {
            "a1": { "status": "completed", "message": "hi" },
            "a2": { "status": "errored", "message": null },
        },
    });
    let done = blocks(&wait, false);
    assert_eq!(
        (&done[0]["name"], &done[0]["input"], &done[0]["summary"]),
        (&json!("wait"), &json!("{\"agents\":[\"a1\",\"a2\"]}"), &json!("a1, a2"))
    );
    assert_eq!(done[1]["content"], "a1: completed\nhi\n\na2: errored");
}

#[test]
fn a_web_search_shows_once_it_is_done_and_looking_at_an_image_is_a_read() {
    let search = json!({ "type": "webSearch", "id": "w1", "query": "", "action": null, "results": null });
    assert!(blocks(&search, true).is_empty());
    let done = json!({
        "type": "webSearch", "id": "w1", "query": "gasho",
        "action": { "type": "search", "query": "gasho", "queries": ["gasho", "gasho daemon"] }, "results": null,
    });
    assert_eq!(
        blocks(&done, false),
        vec![
            json!({
                "type": "tool_use", "id": "w1", "name": "WebSearch",
                "input": "{\"query\":\"gasho\",\"queries\":[\"gasho\",\"gasho daemon\"]}", "summary": "gasho",
            }),
            json!({ "type": "tool_result", "toolUseId": "w1", "content": "", "isError": false }),
        ]
    );
    let page = json!({
        "type": "webSearch", "id": "w2", "query": "", "action": { "type": "open_page", "url": "https://example.com" },
    });
    assert_eq!(blocks(&page, false)[0]["summary"], "https://example.com");
    let image = json!({ "type": "imageView", "id": "v1", "path": "/w/shot.png" });
    assert_eq!(
        blocks(&image, true),
        vec![json!({
            "type": "tool_use", "id": "v1", "name": "Read", "input": "{\"file_path\":\"/w/shot.png\"}",
            "summary": "/w/shot.png",
        })]
    );
}

#[test]
fn a_command_run_with_an_exclamation_mark_is_recorded_once_ended_as_claude_codes_shell_mode_records_one() {
    // As Codex 0.162.0 gave it: wrapped in its shell, with the command as typed as its one action.
    let shell = |extra: Value| {
        let mut c = command(json!({
            "source": "userShell",
            "command": "/bin/zsh -lc \"echo \\\"it's\\\" | tr a-z A-Z\"",
            "commandActions": [{ "type": "unknown", "command": "echo \"it's\" | tr a-z A-Z" }],
            "aggregatedOutput": "IT'S\n",
        }));
        for (k, v) in extra.as_object().unwrap() {
            c[k] = v.clone();
        }
        c
    };
    let text = |e: &TranscriptEntry| as_json(e)["blocks"][0]["text"].clone();
    let e = entries_of_item(&shell(json!({})), false);
    assert_eq!(uuids(&e), ["exec-1:use", "exec-1:result"]);
    assert!(e.iter().all(|e| e.role == TranscriptEntryRole::User));
    assert_eq!(text(&e[0]), "<bash-input>echo \"it's\" | tr a-z A-Z</bash-input>");
    assert_eq!(
        text(&e[1]),
        "<bash-stdout>IT'S\n</bash-stdout><bash-stderr></bash-stderr>"
    );
    assert_eq!(e[1].ts.as_deref(), Some("1970-01-01T00:00:02.000Z"));

    let failed = entries_of_item(&shell(json!({ "status": "failed", "exitCode": 3 })), false);
    assert_eq!(
        text(&failed[1]),
        "<bash-stdout></bash-stdout><bash-stderr>IT'S\n</bash-stderr>"
    );
    assert!(entries_of_item(&shell(json!({})), true).is_empty());
    assert!(entries_of_item(&shell(json!({ "status": "inProgress" })), false).is_empty());
    // Without one action, the command is shown as Codex ran it.
    let wrapped = entries_of_item(&shell(json!({ "commandActions": [] })), false);
    assert_eq!(
        text(&wrapped[0]),
        "<bash-input>/bin/zsh -lc \"echo \\\"it's\\\" | tr a-z A-Z\"</bash-input>"
    );
}

#[test]
fn a_compaction_is_its_mark_once_it_has_ended() {
    let item = json!({ "type": "contextCompaction", "id": "c1", "startedAtMs": 3_000 });
    assert!(entries_of_item(&item, true).is_empty());
    assert_eq!(
        entries_of_item(&item, false).iter().map(as_json).collect::<Vec<_>>(),
        vec![json!({
            "uuid": "c1", "ts": "1970-01-01T00:00:03.000Z", "role": "system", "compaction": "mark",
            "blocks": [{ "type": "text", "text": "Conversation compacted" }],
        })]
    );
}

#[test]
fn slash_offers_compacting_then_the_skills_that_are_on_and_a_message_naming_one_takes_its_file() {
    let listed = json!({ "data": [{ "cwd": "/work", "errors": [], "skills": [
        { "name": "review-agent", "description": "Review code.\nRead-only.", "path": "/s/review/SKILL.md", "enabled": true, "scope": "system" },
        { "name": "browser:control", "description": "long", "shortDescription": "legacy", "interface": { "shortDescription": "Browser" }, "path": "/s/browser/SKILL.md", "enabled": true, "scope": "user" },
        { "name": "imagegen", "description": "Images", "shortDescription": "", "path": "/s/imagegen/SKILL.md", "enabled": true, "scope": "system" },
        { "name": "off", "description": "Off", "path": "/s/off/SKILL.md", "enabled": false, "scope": "user" },
        { "name": "compact", "description": "A skill of the same name", "path": "/s/compact/SKILL.md", "enabled": true, "scope": "repo" },
    ] }] });
    let offered: Vec<(String, Option<String>)> = skills_of(&listed)
        .into_iter()
        .map(|s| (s.name, s.description))
        .collect();
    let some = |s: &str| Some(s.to_string());
    assert_eq!(
        offered,
        [
            (
                "compact".into(),
                some("これまでの会話を要約して、コンテキストを空けます")
            ),
            ("browser:control".into(), some("Browser")),
            ("imagegen".into(), some("Images")),
            ("review-agent".into(), some("Review code. Read-only.")),
        ]
    );
    assert_eq!(skills_of(&json!({})).len(), 1);

    assert_eq!(slash_name("/review-agent 直前の commit"), Some("review-agent"));
    assert_eq!(slash_name("/"), None);
    assert_eq!(slash_name("review-agent"), None);
    assert_eq!(skill_path(&listed, "review-agent"), Some("/s/review/SKILL.md"));
    assert_eq!(skill_path(&listed, "off"), None);
    assert_eq!(input_kind("!ls -la "), InputKind::Shell("ls -la"));
    assert_eq!(input_kind("/compact "), InputKind::Compact);
    assert_eq!(input_kind("/compact では何をするか"), InputKind::Message);
}

#[test]
fn any_other_item_is_a_call_named_after_its_kind() {
    let e = entries_of_item(
        &json!({ "type": "newKind", "id": "n1", "text": "1. 読む", "startedAtMs": 5 }),
        false,
    );
    assert_eq!(e[0].uuid, "n1");
    let TranscriptBlock::ToolUse { name, input, .. } = &e[0].blocks[0] else {
        panic!("not a call")
    };
    assert_eq!(name, "newKind");
    assert_eq!(input, "{\"text\":\"1. 読む\"}");
    assert!(entries_of_item(&json!({ "type": "newKind", "id": "n1" }), true).is_empty());
    assert_eq!(tool_of(&json!({ "type": "newKind", "id": "n1" })), None);
}

#[test]
fn an_interrupted_turn_leaves_its_mark_a_failed_one_its_error_and_a_completed_one_nothing() {
    let mark = &entries_of_turn_end(&json!({ "id": "t1", "status": "interrupted", "completedAt": 3 }))[0];
    assert_eq!(mark.interrupted, Some(true));
    assert_eq!(mark.uuid, "t1:interrupted");
    assert_eq!(mark.ts.as_deref(), Some("1970-01-01T00:00:03.000Z"));
    let failed =
        &entries_of_turn_end(&json!({ "id": "t2", "status": "failed", "error": { "message": "usage limit" } }))[0];
    assert_eq!(
        as_json(failed)["blocks"],
        json!([{ "type": "text", "text": "usage limit" }])
    );
    assert_eq!(failed.role, TranscriptEntryRole::System);
    assert!(entries_of_turn_end(&json!({ "id": "t3", "status": "completed" })).is_empty());
}

#[test]
fn a_conversation_is_read_turn_by_turn_in_order() {
    let entries = transcript_of(
        &[
            json!({ "id": "t1", "status": "completed" }),
            json!({ "id": "t2", "status": "interrupted" }),
        ],
        &[
            (
                "t1".into(),
                json!({ "type": "userMessage", "id": "u1", "content": [{ "type": "text", "text": "1" }] }),
            ),
            ("t1".into(), json!({ "type": "agentMessage", "id": "m1", "text": "2" })),
            (
                "t2".into(),
                json!({ "type": "userMessage", "id": "u2", "content": [{ "type": "text", "text": "3" }] }),
            ),
            ("t2".into(), json!({ "type": "reasoning", "id": "r1" })),
        ],
    );
    assert_eq!(uuids(&entries), ["u1", "m1", "u2", "t2:interrupted"]);
}

#[test]
fn the_last_thing_the_agent_said_is_the_turns_summary() {
    let items = json!([
        { "type": "agentMessage", "id": "1", "text": "a" },
        { "type": "reasoning", "id": "2" },
        { "type": "agentMessage", "id": "3", "text": "b" },
    ]);
    assert_eq!(last_agent_text(Some(&items)).as_deref(), Some("b"));
    assert_eq!(last_agent_text(Some(&json!([]))), None);
    assert_eq!(last_agent_text(None), None);
}

fn params(v: Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}

fn command_request(extra: Value) -> CodexRequest {
    let mut p = params(json!({ "threadId": "t", "command": "touch a.txt", "cwd": "/w" }));
    p.extend(params(extra));
    request_of(&json!(7), "item/commandExecution/requestApproval", &p, None, 100).unwrap()
}

/// The decisions Codex 0.162.0 lists for a command it proposes a rule for.
fn offered_with_rule() -> Value {
    json!(["accept", { "acceptWithExecpolicyAmendment": { "execpolicy_amendment": ["touch", "a.txt"] } }, "cancel"])
}

#[test]
fn a_commands_approval_allow_deny_and_always_with_the_rule_codex_offers() {
    let r = command_request(json!({
        "proposedExecpolicyAmendment": ["touch", "a.txt"],
        "availableDecisions": offered_with_rule(),
    }));
    assert_eq!(r.info.id, "codex-7");
    assert_eq!(r.info.tool_name, "Bash");
    assert_eq!(r.info.summary.as_deref(), Some("touch a.txt"));
    assert_eq!(
        r.info.always.as_deref(),
        Some("ずっと・すべての Codex で、「touch a.txt」で始まるコマンド")
    );
    assert_eq!(r.info.input, "{\n  \"command\": \"touch a.txt\",\n  \"cwd\": \"/w\"\n}");
    assert_eq!(
        reply_of(&r, PermissionDecision::Allow, None),
        Ok(json!({ "decision": "accept" }))
    );
    assert_eq!(
        reply_of(&r, PermissionDecision::Deny, None),
        Ok(json!({ "decision": "decline" }))
    );
    assert_eq!(
        reply_of(&r, PermissionDecision::Always, None),
        Ok(json!({ "decision": { "acceptWithExecpolicyAmendment": { "execpolicy_amendment": ["touch", "a.txt"] } } }))
    );
}

#[test]
fn a_codex_that_lists_no_decisions_offers_the_rule_it_proposes() {
    let r = command_request(json!({ "proposedExecpolicyAmendment": ["touch", "a.txt"] }));
    assert_eq!(
        r.info.always.as_deref(),
        Some("ずっと・すべての Codex で、「touch a.txt」で始まるコマンド")
    );
    assert_eq!(
        reply_of(&r, PermissionDecision::Always, None),
        Ok(json!({ "decision": { "acceptWithExecpolicyAmendment": { "execpolicy_amendment": ["touch", "a.txt"] } } }))
    );
}

#[test]
fn without_a_rule_offered_always_allows_the_command_or_the_host_for_the_session() {
    let r = command_request(json!({ "availableDecisions": ["accept", "acceptForSession", "cancel"] }));
    assert_eq!(r.info.always.as_deref(), Some("このセッションの間、同じコマンド"));
    assert_eq!(
        reply_of(&r, PermissionDecision::Always, None),
        Ok(json!({ "decision": "acceptForSession" }))
    );
    let network = command_request(json!({
        "networkApprovalContext": { "host": "example.com", "protocol": "https" },
        "availableDecisions": [
            "accept", "acceptForSession",
            { "applyNetworkPolicyAmendment": { "network_policy_amendment": { "host": "example.com", "action": "allow" } } },
            "cancel",
        ],
    }));
    assert_eq!(
        network.info.always.as_deref(),
        Some("このセッションの間、example.com への接続")
    );
    assert_eq!(
        reply_of(&network, PermissionDecision::Always, None),
        Ok(json!({ "decision": "acceptForSession" }))
    );
    // Only the rule for the host (a network policy amendment): not offered as "always".
    let host_rule_only = command_request(json!({
        "networkApprovalContext": { "host": "example.com", "protocol": "https" },
        "availableDecisions": [
            "accept",
            { "applyNetworkPolicyAmendment": { "network_policy_amendment": { "host": "example.com", "action": "allow" } } },
            "cancel",
        ],
    }));
    assert_eq!(host_rule_only.info.always, None);
    assert!(reply_of(&host_rule_only, PermissionDecision::Always, None).is_err());
    // Both offered: the rule, as before Codex listed its decisions.
    let mut both = offered_with_rule();
    both.as_array_mut().unwrap().insert(1, json!("acceptForSession"));
    let r = command_request(json!({ "availableDecisions": both }));
    assert_eq!(
        r.info.always.as_deref(),
        Some("ずっと・すべての Codex で、「touch a.txt」で始まるコマンド")
    );
}

#[test]
fn always_that_codex_does_not_offer_is_not_shown_and_cannot_be_answered() {
    // A command with more permissions: Codex proposes a rule but does not offer it.
    let r = command_request(json!({
        "proposedExecpolicyAmendment": ["touch", "a.txt"],
        "availableDecisions": ["accept", "cancel"],
    }));
    assert_eq!(r.info.always, None);
    assert!(reply_of(&r, PermissionDecision::Always, None).is_err());
    let r = command_request(json!({}));
    assert_eq!(r.info.always, None);
    assert!(reply_of(&r, PermissionDecision::Always, None).is_err());
}

fn file_change_request(changes: Value, extra: Value) -> CodexRequest {
    let item = json!({ "type": "fileChange", "id": "p1", "status": "inProgress", "changes": changes });
    let mut p = params(json!({ "threadId": "t", "itemId": "p1", "reason": "write", "grantRoot": null }));
    p.extend(params(extra));
    request_of(&json!("f"), "item/fileChange/requestApproval", &p, Some(&item), 100).unwrap()
}

#[test]
fn a_file_changes_approval_says_what_the_change_is_from_the_item_as_it_started() {
    let r = file_change_request(
        json!([{ "path": "a.txt", "kind": { "type": "add" }, "diff": "+x" }]),
        json!({ "availableDecisions": ["accept", "acceptForSession", "decline", "cancel"] }),
    );
    assert_eq!(r.info.tool_name, "apply_patch");
    assert_eq!(r.info.summary.as_deref(), Some("a.txt"));
    assert!(r.info.input.contains("\"reason\": \"write\""));
    assert_eq!(r.info.always.as_deref(), Some("このセッションの間、a.txt"));
    assert_eq!(
        reply_of(&r, PermissionDecision::Allow, None),
        Ok(json!({ "decision": "accept" }))
    );
    assert_eq!(
        reply_of(&r, PermissionDecision::Deny, None),
        Ok(json!({ "decision": "decline" }))
    );
    assert_eq!(
        reply_of(&r, PermissionDecision::Always, None),
        Ok(json!({ "decision": "acceptForSession" }))
    );
}

#[test]
fn a_file_change_is_allowed_from_now_on_only_when_codex_offers_it() {
    // Codex 0.162.0 lists no decisions for a file change.
    let unlisted = file_change_request(json!([{ "path": "a.txt" }]), json!({}));
    let not_offered = file_change_request(
        json!([{ "path": "a.txt" }]),
        json!({ "availableDecisions": ["accept", "decline", "cancel"] }),
    );
    for r in [unlisted, not_offered] {
        assert_eq!(r.info.always, None);
        assert!(reply_of(&r, PermissionDecision::Always, None).is_err());
        assert_eq!(
            reply_of(&r, PermissionDecision::Allow, None),
            Ok(json!({ "decision": "accept" }))
        );
    }
}

#[test]
fn a_file_change_that_moves_a_file_shows_where_it_moves_it_to() {
    let r = file_change_request(
        json!([{ "path": "a.txt", "kind": { "type": "update", "move_path": "b.txt" }, "diff": "" }]),
        json!({ "availableDecisions": ["accept", "acceptForSession", "cancel"] }),
    );
    assert_eq!(r.info.summary.as_deref(), Some("a.txt → b.txt"));
    assert!(r.info.input.contains("\"move_path\": \"b.txt\""));
    assert_eq!(r.info.always.as_deref(), Some("このセッションの間、a.txt → b.txt"));
    let kept = file_change_request(
        json!([{ "path": "a.txt", "kind": { "type": "update", "move_path": null }, "diff": "" }]),
        json!({}),
    );
    assert_eq!(kept.info.summary.as_deref(), Some("a.txt"));
    assert!(!kept.info.input.contains("move_path"));
}

#[test]
fn a_file_change_whose_files_are_not_all_known_or_that_grants_a_root_is_allowed_once_only() {
    let offered = json!(["accept", "acceptForSession", "cancel"]);
    let p = params(json!({ "threadId": "t", "itemId": "p1", "availableDecisions": offered }));
    let unknown = request_of(&json!("f"), "item/fileChange/requestApproval", &p, None, 100).unwrap();
    let pathless = file_change_request(
        json!([{ "path": "a.txt" }, { "kind": { "type": "add" } }]),
        json!({ "availableDecisions": offered }),
    );
    let root = file_change_request(
        json!([{ "path": "a.txt" }]),
        json!({ "grantRoot": "/w", "availableDecisions": offered }),
    );
    for r in [unknown, pathless, root] {
        assert_eq!(r.info.always, None);
        assert!(reply_of(&r, PermissionDecision::Always, None).is_err());
        assert_eq!(
            reply_of(&r, PermissionDecision::Allow, None),
            Ok(json!({ "decision": "accept" }))
        );
    }
}

#[test]
fn a_network_approvals_card_says_where_it_connects() {
    let context = json!({ "host": "example.com", "protocol": "https" });
    let with_command = command_request(json!({ "networkApprovalContext": context }));
    assert_eq!(with_command.info.summary.as_deref(), Some("example.com への接続"));
    let p = params(json!({ "threadId": "t", "networkApprovalContext": context }));
    let alone = request_of(&json!(1), "item/commandExecution/requestApproval", &p, None, 100).unwrap();
    assert_eq!(alone.info.summary.as_deref(), Some("example.com への接続"));
}

#[test]
fn a_file_changes_card_says_when_what_it_changes_is_not_known() {
    let p = params(json!({ "threadId": "t", "itemId": "p1" }));
    let no_item = request_of(&json!("f"), "item/fileChange/requestApproval", &p, None, 100).unwrap();
    let empty = file_change_request(json!([]), json!({}));
    for r in [no_item, empty] {
        assert_eq!(r.info.summary.as_deref(), Some("中身の分からないファイルの変更"));
    }
    let partly = file_change_request(json!([{ "path": "a.txt" }, { "kind": { "type": "add" } }]), json!({}));
    assert_eq!(
        partly.info.summary.as_deref(),
        Some("a.txt、ほかに中身の分からないファイルの変更")
    );
}

#[test]
fn a_request_for_more_permissions_grants_what_it_asks_for_this_turn_the_session_or_nothing() {
    let p = params(json!({
        "threadId": "t", "cwd": "/w", "reason": "needs network",
        "permissions": { "network": { "enabled": true }, "fileSystem": null },
    }));
    let r = request_of(&json!(1), "item/permissions/requestApproval", &p, None, 100).unwrap();
    assert_eq!(r.info.summary.as_deref(), Some("needs network"));
    assert_eq!(r.info.always.as_deref(), Some("このセッションの間、要求された権限"));
    assert_eq!(
        reply_of(&r, PermissionDecision::Allow, None),
        Ok(json!({ "permissions": { "network": { "enabled": true } }, "scope": "turn" }))
    );
    assert_eq!(
        reply_of(&r, PermissionDecision::Always, None),
        Ok(json!({ "permissions": { "network": { "enabled": true } }, "scope": "session" }))
    );
    assert_eq!(
        reply_of(&r, PermissionDecision::Deny, None),
        Ok(json!({ "permissions": {}, "scope": "turn" }))
    );
}

#[test]
fn more_permissions_than_the_card_shows_are_granted_for_this_turn_only() {
    let paths: Vec<String> = (0..100).map(|i| format!("/w/dir-{i}")).collect();
    let p = params(json!({
        "threadId": "t", "cwd": "/w",
        "permissions": { "network": null, "fileSystem": { "read": null, "write": paths } },
    }));
    let r = request_of(&json!(1), "item/permissions/requestApproval", &p, None, 100).unwrap();
    assert!(r.info.input.contains("… (+"));
    assert_eq!(r.info.always, None);
    assert!(reply_of(&r, PermissionDecision::Always, None).is_err());
    assert_eq!(
        reply_of(&r, PermissionDecision::Allow, None),
        Ok(json!({ "permissions": { "fileSystem": { "read": null, "write": paths } }, "scope": "turn" }))
    );
}

#[test]
fn a_question_of_codex_is_a_question_card_and_its_answers_go_back_by_the_questions_id() {
    let p = params(json!({
        "threadId": "t",
        "questions": [
            { "id": "q1", "header": "進め方", "question": "どちらにしますか？", "isOther": true, "isSecret": false,
              "options": [{ "label": "A", "description": "先に" }, { "label": "B", "description": "" }] },
            { "id": "q2", "header": "", "question": "名前は？", "isOther": true, "isSecret": false, "options": null },
        ],
    }));
    let r = request_of(&json!(2), "item/tool/requestUserInput", &p, None, 100).unwrap();
    assert_eq!(r.info.tool_name, "AskUserQuestion");
    assert_eq!(
        serde_json::to_value(&r.info.questions).unwrap(),
        json!([
            { "question": "どちらにしますか？", "header": "進め方", "options": [{ "label": "A", "description": "先に" }, { "label": "B" }] },
            { "question": "名前は？", "options": [] },
        ])
    );
    assert!(r.info.input.starts_with("{\n  \"questions\": [\n    {\n      \"question\": \"どちらにしますか？\",\n      \"header\": \"進め方\",\n      \"options\": ["));
    assert_eq!(r.info.summary.as_deref(), Some("どちらにしますか？"));
    let answers = [
        QuestionAnswer {
            picked: vec![Int(1)],
            text: None,
        },
        QuestionAnswer {
            picked: Vec::new(),
            text: Some(" がしょう ".into()),
        },
    ];
    assert_eq!(
        reply_of(&r, PermissionDecision::Allow, Some(&answers)),
        Ok(json!({ "answers": { "q1": { "answers": ["B"] }, "q2": { "answers": ["がしょう"] } } }))
    );
    assert_eq!(
        reply_of(&r, PermissionDecision::Deny, None),
        Ok(json!({ "answers": {} }))
    );
}

#[test]
fn a_request_that_gashos_cards_cannot_show_is_not_taken() {
    assert_eq!(
        request_of(
            &json!(3),
            "mcpServer/elicitation/request",
            &params(json!({ "threadId": "t" })),
            None,
            100
        ),
        None
    );
}

#[test]
fn json_is_written_with_two_spaces_as_javascript_does() {
    assert_eq!(stringify_pretty(&json!({})), "{}");
    assert_eq!(stringify_pretty(&json!([])), "[]");
    assert_eq!(
        stringify_pretty(&json!({ "a": [1, 2.5, { "b": null }], "c": {} })),
        "{\n  \"a\": [\n    1,\n    2.5,\n    {\n      \"b\": null\n    }\n  ],\n  \"c\": {}\n}"
    );
}

#[test]
fn a_decision_this_version_does_not_know_is_answered_as_typescript_does() {
    let u = PermissionDecision::Unrecognized;
    let command = command_request(json!({ "proposedExecpolicyAmendment": ["ls"] }));
    assert_eq!(
        reply_of(&command, u, None),
        reply_of(&command, PermissionDecision::Always, None)
    );
    assert!(reply_of(&command_request(json!({})), u, None).is_err());
    let item = json!({ "type": "fileChange", "id": "p1", "changes": [] });
    let p = params(json!({ "threadId": "t", "itemId": "p1" }));
    let change = request_of(&json!(1), "item/fileChange/requestApproval", &p, Some(&item), 100).unwrap();
    assert_eq!(reply_of(&change, u, None), Ok(json!({ "decision": "decline" })));
    let p = params(json!({ "threadId": "t", "permissions": { "network": { "enabled": true } } }));
    let more = request_of(&json!(2), "item/permissions/requestApproval", &p, None, 100).unwrap();
    assert_eq!(
        reply_of(&more, u, None),
        reply_of(&more, PermissionDecision::Allow, None)
    );
}

#[test]
fn the_models_are_those_codexs_picker_lists_with_what_turn_start_takes_and_their_effort_levels() {
    let page = json!({ "data": [
        {
            "id": "preset", "model": "gpt-a", "displayName": "GPT-A", "hidden": false,
            "supportedReasoningEfforts": [{ "reasoningEffort": "low", "description": "Fast" }, { "reasoningEffort": "high" }],
            "defaultReasoningEffort": "low",
        },
        { "id": "gpt-hidden", "model": "gpt-hidden", "displayName": "Hidden", "hidden": true },
        { "id": "gpt-b", "displayName": "" },
        { "displayName": "No id" },
    ] });
    assert_eq!(
        serde_json::to_value(models_of(&page).iter().map(CodexModel::agent_model).collect::<Vec<_>>()).unwrap(),
        json!([
            { "id": "gpt-a", "name": "GPT-A", "efforts": ["low", "high"], "defaultEffort": "low" },
            { "id": "gpt-b", "name": "gpt-b", "efforts": [] },
        ])
    );
    assert!(models_of(&json!({})).is_empty());
}

#[test]
fn the_models_codex_offers_leave_out_the_hidden_ones_and_tell_its_default() {
    let page = json!({ "data": [
        { "id": "gpt-a", "model": "gpt-a", "displayName": "GPT A", "isDefault": true,
          "defaultReasoningEffort": "medium", "supportedReasoningEfforts": [
            { "reasoningEffort": "low", "description": "" }, { "reasoningEffort": "medium", "description": "" },
        ] },
        { "id": "gpt-old", "model": "gpt-old", "hidden": true, "supportedReasoningEfforts": [] },
        { "id": "gpt-b", "supportedReasoningEfforts": [] },
        { "displayName": "名前だけ" },
    ] });
    assert_eq!(
        models_of(&page),
        [
            CodexModel {
                id: "gpt-a".into(),
                name: "GPT A".into(),
                efforts: vec!["low".into(), "medium".into()],
                default_effort: Some("medium".into()),
                is_default: true,
                fast: false,
            },
            CodexModel {
                id: "gpt-b".into(),
                name: "gpt-b".into(),
                efforts: vec![],
                default_effort: None,
                is_default: false,
                fast: false,
            },
        ]
    );
}

#[test]
fn a_message_naming_a_skill_takes_its_images_and_the_skill() {
    assert_eq!(
        skill_input("/review 見て", &["/a/1-x.png".into()], "review", "/s/review/SKILL.md"),
        json!([
            { "type": "text", "text": "/review 見て", "text_elements": [] },
            { "type": "localImage", "path": "/a/1-x.png" },
            { "type": "skill", "name": "review", "path": "/s/review/SKILL.md" },
        ])
    );
}
