// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The rules of the side that reads the protocol (4rtofl/Gasho.Hub#1): a `type` or a value it does not know does not
// fail the whole message, an optional field that is absent stays apart from one that is empty, and an integer may come
// as a finite number, which is rounded.
use gasho_protocol::{
    DaemonToHub, EffortLevel, FromHost, HubToDaemon, InputFeature, Int, OrchestrationDefaults, PluginAnyTree,
    SessionStatus, ToHost,
};
use serde_json::{Value, json};

fn h2d(s: &str) -> Result<HubToDaemon, String> {
    serde_json::from_str(s).map_err(|e| e.to_string())
}

fn d2h(s: &str) -> Result<DaemonToHub, String> {
    serde_json::from_str(s).map_err(|e| e.to_string())
}

/// Read, then written again.
fn again(m: &DaemonToHub) -> Value {
    serde_json::to_value(m).unwrap()
}

#[test]
fn a_type_not_known_is_unrecognized() {
    assert_eq!(
        h2d(r#"{"type":"future.message","x":1}"#).unwrap(),
        HubToDaemon::Unrecognized
    );
    assert_eq!(d2h(r#"{"type":"future.message"}"#).unwrap(), DaemonToHub::Unrecognized);
    // Fields not known are left out.
    assert_eq!(h2d(r#"{"type":"welcome","extra":1}"#).unwrap(), HubToDaemon::Welcome);
}

#[test]
fn a_field_not_known_is_left_out_of_the_settings_of_the_orchestration_and_the_rest_is_read() {
    let known = r#"{"type":"orchestration.settings","settings":{
        "commander":{"agent":"claude"},
        "models":[{"agent":"claude","model":"opus","tags":[],"note":""}],
        "roles":[{"name":"r","candidates":[{"agent":"claude","model":"opus"}]}]}}"#;
    let added = r#"{"type":"orchestration.settings","settings":{"x":{"y":1},
        "commander":{"agent":"claude","x":1},
        "models":[{"agent":"claude","model":"opus","tags":[],"note":"","x":1}],
        "roles":[{"name":"r","x":1,"candidates":[{"agent":"claude","model":"opus","x":1}]}]}}"#;
    assert_eq!(h2d(added).unwrap(), h2d(known).unwrap());
}

// 4rtofl/Gasho.Daemon#655: an older gasho-daemon tells of neither.
#[test]
fn the_defaults_of_the_orchestration_are_read_with_a_commander_and_effort_levels_of_candidates_and_without() {
    let candidate = json!({ "agent": "codex", "model": "gpt-6-luna" });
    let without = json!({ "models": [], "roles": [{ "name": "r", "candidates": [candidate] }] });
    let mut with = without.clone();
    with["commander"] = json!({ "agent": "antigravity", "model": "gemini-4-neon" });
    with["roles"][0]["candidates"][0]["effort"] = json!("xhigh");
    for told in [without, with] {
        let read: OrchestrationDefaults = serde_json::from_value(told.clone()).unwrap();
        assert_eq!(serde_json::to_value(read).unwrap(), told);
    }
}

#[test]
fn a_value_not_known_is_unrecognized() {
    let m = h2d(r#"{"type":"launch.defaults","effort":"ultra-future"}"#).unwrap();
    assert_eq!(
        m,
        HubToDaemon::LaunchDefaults {
            effort: Some(EffortLevel::Unrecognized),
            model: None
        }
    );
    assert_eq!(
        serde_json::from_value::<SessionStatus>(json!("unknown")).unwrap(),
        SessionStatus::Unknown
    );
    assert_eq!(
        serde_json::from_value::<SessionStatus>(json!("asleep")).unwrap(),
        SessionStatus::Unrecognized
    );
    // A union of enums of strings is one enum.
    assert_eq!(
        serde_json::from_value::<InputFeature>(json!("files")).unwrap(),
        InputFeature::Files
    );
    assert_eq!(
        serde_json::from_value::<InputFeature>(json!("model")).unwrap(),
        InputFeature::Model
    );
    assert_eq!(
        serde_json::from_value::<InputFeature>(json!("voice")).unwrap(),
        InputFeature::Unrecognized
    );
    // Unrecognized is never written.
    assert!(serde_json::to_string(&SessionStatus::Unrecognized).is_err());
}

#[test]
fn absent_and_empty_stay_apart() {
    let with = d2h(r#"{"type":"capabilities","canLaunch":true,"folders":[],"folderRepos":[]}"#).unwrap();
    assert_eq!(again(&with)["folderRepos"], json!([]));
    let without = d2h(r#"{"type":"capabilities","canLaunch":true,"folders":[]}"#).unwrap();
    assert_eq!(again(&without).get("folderRepos"), None);
    // A required array is written also when empty.
    assert_eq!(again(&without)["folders"], json!([]));
}

#[test]
fn integers_are_read_rounded_and_written_whole() {
    let limit = |v: &str| match h2d(&format!(
        r#"{{"type":"transcript.get","requestId":"r","sessionId":"s","limit":{v}}}"#
    )) {
        Ok(HubToDaemon::TranscriptGet { limit, .. }) => Ok(limit),
        Ok(other) => panic!("read as {other:?}"),
        Err(e) => Err(e),
    };
    assert_eq!(limit("80"), Ok(Int(80)));
    assert_eq!(limit("2.5"), Ok(Int(3)));
    assert_eq!(limit("-2.5"), Ok(Int(-3)));
    assert_eq!(limit("8e1"), Ok(Int(80)));
    assert_eq!(limit("1004.9999999999999"), Ok(Int(1005)));
    assert!(limit("null").is_err());
    assert!(limit("\"80\"").is_err());
    assert!(limit("1e19").is_err());
    // An optional integer that is null is absent.
    let m = h2d(r#"{"type":"transcript.get","requestId":"r","sessionId":"s","limit":80,"before":null}"#).unwrap();
    assert!(matches!(m, HubToDaemon::TranscriptGet { before: None, .. }));
    // Inside a tuple and an optional object, and written as integers.
    let days = d2h(r#"{"type":"token.days","days":[["2026-12-01",12345.4]]}"#).unwrap();
    assert_eq!(again(&days)["days"], json!([["2026-12-01", 12345]]));
    let memory = d2h(r#"{"type":"memory","memory":{"total":1.7179869184e10,"used":8589934592.6}}"#).unwrap();
    assert_eq!(
        serde_json::to_string(&memory).unwrap(),
        r#"{"type":"memory","memory":{"total":17179869184,"used":8589934593}}"#
    );
}

#[test]
fn outside_values_are_rounded_or_dropped() {
    assert_eq!(Int::from_json(&json!(12)), Some(Int(12)));
    assert_eq!(Int::from_json(&json!(12.5)), Some(Int(13)));
    assert_eq!(Int::from_json(&json!("12")), None);
    assert_eq!(Int::from_json(&json!(null)), None);
    assert_eq!(Int::from_json(&json!(1e300)), None);
    assert_eq!(Int::from_f64(f64::NAN), None);
}

#[test]
fn the_messages_of_a_plugins_process_follow_the_rules_too() {
    let from = |s: &str| serde_json::from_str::<FromHost>(s).map_err(|e| e.to_string());
    // Tagged by `t`: one not known is unrecognized, fields not known are left out.
    assert_eq!(from(r#"{"t":"future","x":1}"#).unwrap(), FromHost::Unrecognized);
    assert_eq!(from(r#"{"t":"ready","x":1}"#).unwrap(), FromHost::Ready);
    // A result that is ok and one that is not are one variant.
    assert_eq!(
        from(r#"{"t":"result","id":2.4,"ok":false,"error":"e","user":true}"#).unwrap(),
        FromHost::Result {
            data: None,
            error: Some("e".into()),
            id: Int(2),
            ok: false,
            user: Some(true)
        }
    );
    assert!(matches!(
        from(r#"{"t":"result","id":1,"ok":true,"data":{"a":1}}"#).unwrap(),
        FromHost::Result {
            ok: true,
            data: Some(_),
            ..
        }
    ));
    // So are gh's answers.
    let to = serde_json::to_value(ToHost::GithubResult {
        code: None,
        error: None,
        id: Int(3),
        killed: None,
        ok: true,
        stderr: String::new(),
        stdout: "o".into(),
        user: None,
    })
    .unwrap();
    assert_eq!(
        to,
        json!({"t": "github.result", "id": 3, "ok": true, "stderr": "", "stdout": "o"})
    );
    assert_eq!(serde_json::to_value(ToHost::Stop).unwrap(), json!({"t": "stop"}));
}

#[test]
fn null_is_a_value_in_an_optional_unknown() {
    let m =
        h2d(r#"{"type":"plugin.request","requestId":"r","plugin":"p","method":"m","params":null,"timeoutMs":1000}"#)
            .unwrap();
    assert!(matches!(
        m,
        HubToDaemon::PluginRequest {
            params: Some(Value::Null),
            ..
        }
    ));
    let m = h2d(r#"{"type":"plugin.request","requestId":"r","plugin":"p","method":"m","timeoutMs":1000}"#).unwrap();
    assert!(matches!(m, HubToDaemon::PluginRequest { params: None, .. }));
    let back = again(&DaemonToHub::PluginResponse {
        error: None,
        request_id: "r".into(),
        result: Some(Value::Null),
    });
    assert_eq!(
        back,
        json!({"type": "plugin.response", "requestId": "r", "result": null})
    );
    let r = serde_json::from_str::<FromHost>(r#"{"t":"result","id":1,"ok":true,"data":null}"#).unwrap();
    assert!(matches!(
        r,
        FromHost::Result {
            data: Some(Value::Null),
            ..
        }
    ));
}

#[test]
fn null_stays_apart_from_absent_in_a_nullable_field() {
    let edit = |emoji: &str| {
        h2d(&format!(
            r#"{{"type":"automation.edit","requestId":"r","id":"a"{emoji}}}"#
        ))
        .unwrap()
    };
    let emoji_of = |m: HubToDaemon| match m {
        HubToDaemon::AutomationEdit { emoji, .. } => emoji,
        m => panic!("not automation.edit: {m:?}"),
    };
    assert_eq!(emoji_of(edit("")), None);
    assert_eq!(emoji_of(edit(r#","emoji":null"#)), Some(None));
    assert_eq!(emoji_of(edit(r#","emoji":"👀""#)), Some(Some("👀".into())));
    let back = serde_json::to_value(HubToDaemon::AutomationEdit {
        emoji: Some(None),
        id: "a".into(),
        name: None,
        request_id: "r".into(),
    })
    .unwrap();
    assert_eq!(
        back,
        json!({"type": "automation.edit", "requestId": "r", "id": "a", "emoji": null})
    );
}

/// The trees of both revisions of the parts of plugin API 2 come in the same message, told apart by what they hold.
#[test]
fn a_views_tree_is_read_and_written_in_either_revision() {
    let of = |revision: i64, tree: &Value| {
        let m = json!({"type": "plugin.view.tree", "requestId": "r", "revision": revision, "tree": tree});
        let read = d2h(&m.to_string()).unwrap();
        assert_eq!(again(&read), m);
        match read {
            DaemonToHub::PluginViewTree { tree: Some(t), .. } => t,
            other => panic!("{other:?}"),
        }
    };
    let one = json!({"nodes": [
        {"part": {"tag": "text", "val": {"text": "a", "style": "normal", "tone": "neutral", "selectable": false}}, "key": "k"},
        {"part": {"tag": "rows", "val": [0]}},
    ]});
    assert!(matches!(of(1, &one), PluginAnyTree::Tree(_)));
    assert!(matches!(of(1, &json!({"nodes": []})), PluginAnyTree::Tree(_)));

    let two = json!({
        "nodes": [
            {"part": {"tag": "divider"}},
            {"part": {"tag": "markdown", "val": {
                "text": "[#17](u)", "images": [["a", "gasho-asset:m/00"]], "onTask": "task",
                "links": [["u", {"tag": "open", "val": {"tag": "page", "val": {"id": "issue", "params": [["n", "17"]]}}}]],
            }}, "hints": [["a", "b"]]},
            {"part": {"tag": "code", "val": {"text": "x", "fromEnd": true, "tones": [[0, "merged"]]}}},
            {"part": {"tag": "field", "val": {
                "name": "n", "label": "", "kind": "number", "value": "1.5", "min": 0.5, "max": 2.5, "maxLength": 9,
                "disabled": false, "autofocus": false, "keepDraft": true, "onEdit": "edit",
            }}},
            {"part": {"tag": "rows", "val": [1, 2, 3]}, "key": "root"},
        ],
        "header": {"title": "t", "icon": {"name": "tag", "tone": "accent"}, "back": {"tag": "gasho", "val": "home"}, "actions": [0]},
        "fill": true,
    });
    assert!(matches!(of(2, &two), PluginAnyTree::Tree2(_)));
    assert!(matches!(
        of(2, &json!({"nodes": [], "fill": false})),
        PluginAnyTree::Tree2(_)
    ));
}

/// What came with plugin API 2.2, as each side writes it.
#[test]
fn the_messages_of_plugin_api_2_2_are_read_and_written() {
    for m in [
        json!({"type": "plugin.view.screen", "plugin": "p", "instance": "i", "actions": [
            {"type": "open-session-panel", "machine": "m", "sessionId": "s", "panel": "x", "params": {"a": "b"}},
            {"type": "replace-page", "page": "x", "params": {}},
            {"type": "replace-worktree-view", "machine": "m", "path": "/w", "view": "x", "params": {}},
            {"type": "open-gasho", "name": "home"},
            {"type": "keep", "name": "sort", "value": "new"},
            {"type": "keep", "name": "sort"},
            {"type": "notify", "message": "a", "tone": "error", "detail": "b", "action": {"label": "c", "action": "d"}},
            {"type": "end-terminal", "machine": "m", "sessionId": "s"},
            {"type": "send-input", "machine": "m", "sessionId": "s", "text": "t"},
        ]}),
        json!({"type": "plugin.operation", "plugin": "p", "summary": "#17 を閉じる", "requestId": "r"}),
        json!({"type": "plugin.asset", "requestId": "r", "media": {
            "mime": "image/png", "size": 3, "mtime": 0, "offset": 0, "data": "AAAA"}}),
        json!({"type": "plugin.asset", "requestId": "r", "notFound": true}),
    ] {
        assert_eq!(again(&d2h(&m.to_string()).unwrap()), m);
    }
    for m in [
        json!({"type": "plugin.view.render", "requestId": "r", "plugin": "p", "instance": "i", "view": {
            "slot": "page", "id": "x", "drafts": ["k"], "app": {
                "kind": "web", "revision": 2, "narrow": false, "settings": {},
                "utcOffset": 540, "visible": false, "kept": {"sort": "new"}}}}),
        json!({"type": "plugin.view.event", "requestId": "r", "plugin": "p", "instance": "i", "event": {
            "action": "labels", "value": {"tag": "texts", "val": ["a", "b"]}}}),
        json!({"type": "plugin.view.event", "requestId": "r", "plugin": "p", "instance": "i", "event": {
            "action": "task", "value": {"tag": "task", "val": {"index": 2, "checked": true}}}}),
        json!({"type": "plugin.asset.get", "requestId": "r", "plugin": "p", "name": "00", "offset": 0, "length": 10}),
        json!({"type": "machine.name", "name": "書斎の Mac"}),
    ] {
        assert_eq!(serde_json::to_value(h2d(&m.to_string()).unwrap()).unwrap(), m);
    }
}
