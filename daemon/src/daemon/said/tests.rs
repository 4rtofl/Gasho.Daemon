// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use serde_json::{Value, json};

use super::*;
use crate::codex_map::transcript_of;
use crate::daemon::new_session_for_tests;
use crate::daemon::trial::tests::make;

fn texts(l: &[Message]) -> Vec<(&str, &str)> {
    l.iter().map(|m| (m.role.as_str(), m.text.as_str())).collect()
}

#[tokio::test]
async fn a_session_of_claude_code_is_read_from_the_end_of_its_transcript() {
    let dir = tempfile::tempdir().unwrap();
    let (d, _sent) = make(dir.path());
    assert_eq!(d.said_in("s1", 50).await.unwrap_err(), NO_SESSION);
    d.state
        .lock()
        .unwrap()
        .tracked
        .insert("s1".into(), new_session_for_tests("s1", "/work/app"));
    let folder = dir.path().join("claude-dir/projects/-work-app");
    std::fs::create_dir_all(&folder).unwrap();
    let line = |role: &str, id: &str, text: &str| {
        json!({
            "type": role, "uuid": id, "timestamp": "2026-12-01T09:30:00.123Z",
            "message": {"content": [{"type": "text", "text": text}]},
        })
        .to_string()
    };
    // Longer than what a screen shows of a message.
    let long = "あ".repeat(50_000);
    let lines = [
        // More than the end that is read.
        line("user", "u0", &"古".repeat(800_000)),
        line("assistant", "a0", "前の答え"),
        line("user", "u1", &long),
        line("assistant", "a1", "読みました。"),
        line("assistant", "a2", "直しますか？"),
    ];
    std::fs::write(folder.join("s1.jsonl"), lines.join("\n") + "\n").unwrap();
    let said = d.said_in("s1", 50).await.unwrap();
    assert_eq!(
        texts(&said),
        [
            ("assistant", "前の答え"),
            ("user", long.as_str()),
            ("assistant", "読みました。\n\n直しますか？"),
        ]
    );
    assert_eq!(said[2].id.as_deref(), Some("a2"));
    assert_eq!(said[2].at, Some(1_796_117_400_123));
}

#[test]
fn of_codexs_conversation_what_the_person_and_the_agent_said_is_kept() {
    let item = |turn: &str, item: Value| (turn.to_string(), item);
    let entries = transcript_of(
        &[
            json!({"id": "t1", "status": "completed"}),
            json!({"id": "t2", "status": "interrupted"}),
        ],
        &[
            item(
                "t1",
                json!({"type": "userMessage", "id": "u1", "startedAtMs": 1_796_117_400_123_i64, "content": [
                    {"type": "text", "text": "テストを足して"}, {"type": "localImage", "path": "/a.png"},
                ]}),
            ),
            item("t1", json!({"type": "reasoning", "id": "r1", "summary": ["考え中"]})),
            item("t1", json!({"type": "agentMessage", "id": "m1", "text": "足します。"})),
            item(
                "t1",
                json!({"type": "commandExecution", "id": "c1", "command": "ls", "status": "completed", "aggregatedOutput": "a"}),
            ),
            item(
                "t1",
                json!({"type": "agentMessage", "id": "m2", "text": "足しました。"}),
            ),
            item(
                "t1",
                json!({"type": "commandExecution", "id": "c2", "source": "userShell", "command": "pwd", "status": "completed", "aggregatedOutput": "/w"}),
            ),
            item("t1", json!({"type": "contextCompaction", "id": "k1"})),
            item(
                "t2",
                json!({"type": "userMessage", "id": "u2", "content": [{"type": "text", "text": "やめて"}]}),
            ),
        ],
    );
    let said = joined(entries.iter().filter_map(message_of));
    assert_eq!(
        texts(&said),
        [
            ("user", "テストを足して"),
            ("assistant", "足します。\n\n足しました。"),
            ("user", "やめて"),
        ]
    );
    assert_eq!(said[0].at, Some(1_796_117_400_123));
    assert_eq!(said[1].id.as_deref(), Some("m2"));
}

#[test]
fn a_conversation_ends_cut_until_something_is_said_after_the_mark_of_it() {
    let turns = [
        json!({"id": "t1", "status": "interrupted"}),
        json!({"id": "t2", "status": "completed"}),
    ];
    let mut items = vec![
        (
            "t1".to_string(),
            json!({"type": "userMessage", "id": "u1", "content": [{"type": "text", "text": "調べて"}]}),
        ),
        (
            "t1".to_string(),
            json!({"type": "agentMessage", "id": "m1", "text": "調べはじめました。"}),
        ),
    ];
    assert!(ends_cut(&transcript_of(&turns[..1], &items)));
    // A command the person ran is not said to the agent.
    items.push((
        "t2".to_string(),
        json!({"type": "commandExecution", "id": "c1", "source": "userShell", "command": "pwd", "status": "completed", "aggregatedOutput": "/w"}),
    ));
    assert!(ends_cut(&transcript_of(&turns, &items)));
    items.push((
        "t2".to_string(),
        json!({"type": "userMessage", "id": "u2", "content": [{"type": "text", "text": "続けて"}]}),
    ));
    assert!(!ends_cut(&transcript_of(&turns, &items)));
}
