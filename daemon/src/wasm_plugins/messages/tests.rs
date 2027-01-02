// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The transcripts of Claude Code are those of the tests of ok's turnsOf and readTail (Gasho.Plugins,
// ok/test/predict.test.ts): the same input gives the same texts.
use serde_json::{Value, json};

use super::*;

fn user(content: Value) -> String {
    json!({"type": "user", "message": {"role": "user", "content": content}}).to_string()
}

fn assistant(uuid: &str, content: Value) -> String {
    json!({"type": "assistant", "uuid": uuid, "message": {"role": "assistant", "content": [content]}}).to_string()
}

fn text(t: &str) -> Value {
    json!({"type": "text", "text": t})
}

fn texts(l: &[Message]) -> Vec<(&str, &str)> {
    l.iter().map(|m| (m.role.as_str(), m.text.as_str())).collect()
}

#[test]
fn what_the_person_typed_and_claudes_texts_are_kept_and_the_rest_is_left_out() {
    let mut caveat: Value =
        serde_json::from_str(&user(json!("<local-command-caveat>caveat</local-command-caveat>"))).unwrap();
    caveat["isMeta"] = json!(true);
    let lines = [
        json!({"type": "mode", "mode": "normal"}).to_string(),
        caveat.to_string(),
        user(json!("<command-name>/model</command-name>")),
        user(json!("<local-command-stdout>Set model</local-command-stdout>")),
        user(json!("テストを足して<system-reminder>secret</system-reminder>")),
        assistant("r1", json!({"type": "thinking", "thinking": "hmm"})),
        assistant(
            "r2",
            json!({"type": "tool_use", "id": "t1", "name": "Bash", "input": {}}),
        ),
        user(json!([{"type": "tool_result", "tool_use_id": "t1", "content": "ok"}])),
        json!({"type": "assistant", "isSidechain": true, "message": {"content": [text("subagent")]}}).to_string(),
        assistant("r3", text("足しました。")),
        assistant("r4", text("コミットしますか？")),
        "not json".to_string(),
    ];
    let said = of_transcript(&lines.join("\n"));
    assert_eq!(
        texts(&said),
        [
            ("user", "テストを足して"),
            ("assistant", "足しました。\n\nコミットしますか？")
        ]
    );
    assert_eq!(said[0].id, None);
    assert_eq!(said[1].id.as_deref(), Some("r4"));
}

// 4rtofl/Gasho.Daemon#543
#[test]
fn the_tags_claude_code_puts_around_pasted_text_are_left_out_of_what_the_person_said_only() {
    let pasted = |t: &str| format!("<pasted_content id=\"7f3a\">\n{t}\n</pasted_content id=\"7f3a\">");
    let quoted = format!("記録では {} になります。", pasted("例"));
    let lines = [
        user(json!(format!("直して。\n{}", pasted("一行目\n二行目")))),
        assistant("r1", text(&quoted)),
        // Pasted by the person: not a command's own line.
        user(json!(pasted("<bash-input>ls</bash-input>"))),
    ];
    assert_eq!(
        texts(&of_transcript(&lines.join("\n"))),
        [
            ("user", "直して。\n一行目\n二行目"),
            ("assistant", quoted.as_str()),
            ("user", "<bash-input>ls</bash-input>"),
        ]
    );
}

#[test]
fn claude_codes_own_words_on_resuming_are_left_out_and_an_error_of_the_api_is_not() {
    let synthetic = |error: bool, t: &str| {
        json!({
            "type": "assistant", "uuid": "s", "isApiErrorMessage": error,
            "message": {"model": "<synthetic>", "role": "assistant", "content": [text(t)]},
        })
        .to_string()
    };
    let lines = [
        user(json!("直して")),
        assistant("r1", text("直しました。")),
        synthetic(false, "No response requested."),
        user(json!("もう一度")),
        synthetic(true, "API Error: 529"),
    ];
    assert_eq!(
        texts(&of_transcript(&lines.join("\n"))),
        [
            ("user", "直して"),
            ("assistant", "直しました。"),
            ("user", "もう一度"),
            ("assistant", "API Error: 529"),
        ]
    );
}

#[test]
fn a_text_is_whole_however_long_with_the_ends_trimmed_as_javascript_trims_and_with_its_time() {
    let long = "あ".repeat(50_000);
    let line = json!({
        "type": "user", "uuid": "u1", "timestamp": "2026-12-01T09:30:00.123Z",
        "message": {"content": [text(&format!("\u{feff}\u{3000}{long}")), {"type": "image"}, text("二つめ\n")]},
    });
    let said = of_transcript(&line.to_string());
    assert_eq!(texts(&said), [("user", format!("{long}\n二つめ").as_str())]);
    assert_eq!(said[0].at, Some(1_796_117_400_123));
}

#[test]
fn half_a_surrogate_pair_in_a_transcript_does_not_lose_the_message() {
    let line = r#"{"type":"user","message":{"content":"a\ud83d b\ud83d\ude00 c\\ud83d d\udc00"}}"#;
    assert_eq!(
        texts(&of_transcript(line)),
        [("user", "a\u{fffd} b\u{1f600} c\\ud83d d\u{fffd}")]
    );
}

#[test]
fn the_end_of_a_long_transcript_is_read_from_the_start_of_a_line() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("t.jsonl");
    let last = user(json!("last"));
    std::fs::write(&file, format!("{}\n{last}\n", "x".repeat(100))).unwrap();
    assert_eq!(read_tail(&file, last.len() as u64 + 10).unwrap(), format!("{last}\n"));
    assert_eq!(read_tail(&file, TAIL_BYTES).unwrap().split('\n').count(), 3);
    assert_eq!(TAIL_BYTES, 2 * 1024 * 1024);
}

#[test]
fn texts_of_one_side_in_a_row_are_one_message_and_the_newest_are_kept() {
    let m = |role: &str, text: &str, id: Option<&str>, at| Message {
        id: id.map(String::from),
        role: role.into(),
        text: text.into(),
        at,
    };
    let said = joined(vec![
        m("user", "a", Some("1"), Some(1)),
        m("user", " \n", Some("2"), Some(2)),
        m("user", "b", None, None),
        m("assistant", "c", Some("3"), Some(3)),
        m("assistant", "d", Some("4"), Some(4)),
        m("user", "e", Some("5"), Some(5)),
    ]);
    assert_eq!(
        said,
        [
            m("user", "a\n\nb", Some("1"), Some(1)),
            m("assistant", "c\n\nd", Some("4"), Some(4)),
            m("user", "e", Some("5"), Some(5)),
        ]
    );
    assert_eq!(
        texts(&newest(said.clone(), 2)),
        [("assistant", "c\n\nd"), ("user", "e")]
    );
    assert_eq!(newest(said.clone(), 9), said);
    assert!(newest(said, 0).is_empty());
}
