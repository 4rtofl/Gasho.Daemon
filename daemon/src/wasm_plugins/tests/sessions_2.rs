// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The sessions and worktrees of plugin API 2.2, as gasho-daemon gives them (4rtofl/Gasho.Daemon#475; the numbers are of
// its 完了の条件). What gasho-daemon does with a start and a removal: launch/tests.rs. The hub part's:
// plugin-host/tests/host.rs.
use gasho_wasm_host::bindings::import::sessions;
use gasho_wasm_host::core::InputOptions;

use super::*;
use crate::wasm_plugins::imports::PartData;

/// The tests' component of plugin API 2.2, running as "probe" with `permissions`.
async fn running(permissions: &[&str]) -> Option<H> {
    let h = harness(probe()?);
    h.plugins.update(vec![entry_for("2.2", "probe", &h.sha, permissions)]);
    h.running("probe").await;
    Some(h)
}

/// A session as the screens are told it, with all that plugin API 2.2 tells of one.
fn info() -> gasho_protocol::SessionInfo {
    serde_json::from_value(json!({
        "sessionId": "s1", "cwd": "/w", "status": "busy", "rcMode": "none", "prLinks": [], "managed": true,
        "title": "表を直す", "startedAt": 1000, "lastActivityAt": 2000, "pendingInputs": 3,
        "background": [
            {"id": "b1", "kind": "shell", "title": "build"},
            {"id": "b2", "kind": "agent", "title": "look"},
        ],
        "awaiting": {"for": "CI の結果", "then": "落ちたら直す", "at": 1500},
        "previousSessionIds": ["s-old", "s-older"], "model": "Opus 5.5",
    }))
    .unwrap()
}

fn shown(info: &gasho_protocol::SessionInfo) -> Session {
    session_of("m1", &serde_json::to_value(info).unwrap())
}

// 1: what 2.2 added to a session is what the screens are told of it; what is not known is none.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_says_what_the_screens_are_told_of_it() {
    let s = shown(&info());
    assert_eq!((s.started_at, s.last_activity_at), (Some(1000), Some(2000)));
    assert_eq!((s.pending_inputs, s.background), (3, 2));
    let bare = shown(&crate::daemon::new_session_for_tests("s2", "/w"));
    assert_eq!(
        (
            bare.title,
            bare.started_at,
            bare.last_activity_at,
            bare.awaiting,
            bare.model
        ),
        (None, None, None, None, None)
    );
    assert_eq!(
        (bare.pending_inputs, bare.background, bare.previous_ids),
        (0, 0, Vec::new())
    );

    let Some(h) = running(&[]).await else { return };
    *h.host.sessions.lock().unwrap() = vec![shown(&info())];
    let want = json!({
        "id": "s1", "status": "busy", "title": "表を直す", "startedAt": 1000, "lastActivityAt": 2000,
        "pendingInputs": 3, "background": 2, "awaiting": "CI の結果", "previousIds": ["s-old", "s-older"],
        "model": "Opus 5.5",
    });
    let r = h.call("probe", "session", json!({"id": "s1"}), false).await.unwrap();
    assert_eq!(r, want);
    // So does the session of a call, which gasho-daemon knows less of (SessionWire).
    let of_call = Session {
        id: "s1".into(),
        machine: "m1".into(),
        status: "unknown".into(),
        ..Default::default()
    };
    let r = h
        .plugins
        .request(
            "r1",
            "probe",
            Some(of_call),
            "call-session".into(),
            None,
            Duration::from_secs(15),
            false,
            "app",
        )
        .await
        .unwrap();
    assert_eq!(r, Some(want));
}

// 2: a part of 2.2 is told once of the changes within a second, and one of 2.1 is not told.
#[tokio::test(flavor = "multi_thread")]
async fn a_part_of_2_2_is_told_that_the_sessions_changed_once_a_second() {
    let Some(bytes) = probe() else { return };
    let h = harness(bytes);
    let new = entry_for("2.2", "probe", &h.sha, &[]);
    let old = entry_for("2.1", "old", &h.sha, &[]);
    h.plugins.update(vec![new.clone(), old.clone()]);
    h.running("probe").await;
    h.running("old").await;
    let mut i = info();
    for n in 0..5 {
        i.pending_inputs = Some(n.into());
        h.plugins.sessions_now(|| vec![shown(&i)]);
    }
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let told = |v: Value| {
        let all = v.as_array().unwrap().clone();
        all.iter().filter(|c| c["what"] == "sessions").count()
    };
    let changed = |id: &'static str| h.call(id, "changed", json!({}), false);
    assert_eq!(told(changed("probe").await.unwrap()), 1);
    // The same sessions again are no change.
    h.plugins.sessions_now(|| vec![shown(&i)]);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(told(changed("probe").await.unwrap()), 1);
    i.title = Some("別の題".into());
    h.plugins.sessions_now(|| vec![shown(&i)]);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(told(changed("probe").await.unwrap()), 2);
    assert_eq!(told(changed("old").await.unwrap()), 0);
}

#[test]
fn only_the_time_of_the_last_activity_is_told_less_often() {
    let was = vec![shown(&info())];
    assert_eq!(told_after(&was, &was), None);
    let mut now = was.clone();
    now[0].last_activity_at = Some(9000);
    assert_eq!(told_after(&was, &now), Some(ACTIVITY_WAIT));
    now[0].status = "idle".into();
    assert_eq!(told_after(&was, &now), Some(SESSIONS_WAIT));
    assert_eq!(told_after(&was, &[]), Some(SESSIONS_WAIT));
}

// 3, 4: start gives the id and what did not work; launch and start hand gasho-daemon all that was set.
#[tokio::test(flavor = "multi_thread")]
async fn start_gives_the_session_and_what_did_not_work_on_the_way() {
    let Some(h) = running(&["session.launch"]).await else {
        return;
    };
    *h.host.answer.lock().unwrap() = json!({"ok": true, "sessionId": "new", "warning": "モデルがありません。"});
    let p = json!({"cwd": "/w", "agent": "codex", "model": "gpt-x", "effort": "high", "tables": true});
    let r = h.call("probe", "start", p, true).await.unwrap();
    assert_eq!(r, json!({"id": "new", "warning": "モデルがありません。"}));
    let r = h.call("probe", "launch", json!({"cwd": "/w"}), true).await.unwrap();
    assert_eq!(r, json!({"id": "new"}));
    {
        let launched = h.host.launched.lock().unwrap();
        let o = &launched[0];
        assert_eq!((o.cwd.as_str(), o.agent.as_deref()), ("/w", Some("codex")));
        assert_eq!((o.model.as_deref(), o.effort.as_deref()), (Some("gpt-x"), Some("high")));
        assert!(o.tables && !launched[1].tables);
        assert_eq!((&launched[1].model, &launched[1].effort), (&None, &None));
    }
    *h.host.answer.lock().unwrap() = json!({"ok": false, "needsTrust": true, "trustWarnings": ["hooks"]});
    let r = h.call("probe", "start", json!({"cwd": "/w"}), true).await.unwrap();
    assert_eq!(r, json!({"needsTrust": ["hooks"]}));

    let Some(h) = running(&[]).await else { return };
    let r = h.call("probe", "start", json!({"cwd": "/w"}), true).await.unwrap();
    assert!(error_of(&r).contains("session.launch"), "{r}");
    assert!(h.host.launched.lock().unwrap().is_empty());
}

// 5: remove-unused says what the worktree is used by, or answers as remove does.
#[tokio::test(flavor = "multi_thread")]
async fn remove_unused_says_what_a_worktree_is_used_by() {
    let Some(h) = running(&["worktree.remove"]).await else {
        return;
    };
    let p = json!({"path": "/w", "branch": "b", "pushed": ["c0"], "unusedForMs": 60000});
    *h.host.in_use.lock().unwrap() = Some("セッションが作業中です。".into());
    let r = h.call("probe", "remove-unused", p.clone(), true).await.unwrap();
    assert_eq!(r, json!({"inUse": "セッションが作業中です。"}));
    *h.host.in_use.lock().unwrap() = None;
    *h.host.answer.lock().unwrap() = json!({"ok": true, "ended": ["s1"]});
    let r = h.call("probe", "remove-unused", p.clone(), true).await.unwrap();
    assert_eq!(r, json!({"sessions": ["s1"], "warning": null}));
    *h.host.answer.lock().unwrap() =
        json!({"ok": false, "error": "変更があります。", "changes": {"uncommitted": 1, "unpushed": 2}});
    let r = h.call("probe", "remove-unused", p.clone(), true).await.unwrap();
    assert_eq!(r, json!({"uncommitted": 1, "unpushed": 2}));
    {
        let removed = h.host.removed.lock().unwrap();
        let o = &removed[0];
        assert_eq!(
            (o.path.as_str(), o.branch.as_deref(), o.force),
            ("/w", Some("b"), false)
        );
        assert_eq!(
            (o.pushed.as_slice(), o.unused_for),
            (&["c0".to_string()][..], Duration::from_secs(60))
        );
    }

    let Some(h) = running(&[]).await else { return };
    let r = h.call("probe", "remove-unused", p, true).await.unwrap();
    assert!(error_of(&r).contains("worktree.remove"), "{r}");
    assert!(h.host.removed.lock().unwrap().is_empty());
}

/// A store whose data is that of the running part "probe", with nothing in its table.
fn store_of(h: &H) -> Store<PartState> {
    let ctx = {
        let inner = h.plugins.inner.lock().unwrap();
        inner.slots["probe"].part.as_ref().unwrap().ctx.clone()
    };
    let wasi = gasho_wasm_host::sandbox::wasi(&ctx.data_dir, Arc::new(|_, _| {})).unwrap();
    let engine = wasmtime::Engine::new(&gasho_wasm_host::engine::config()).unwrap();
    Store::new(
        &engine,
        PartState {
            core: Core::new(wasi),
            ctx,
        },
    )
}

fn data(s: &mut PartState) -> &mut PartState {
    s
}

// 15: the options a part gives a call are its own no more, and it does not drop them: they leave the host's table with
// the call, answered or refused.
#[tokio::test(flavor = "multi_thread")]
async fn the_options_a_part_gives_a_call_do_not_stay_in_the_hosts_table() {
    for permitted in [true, false] {
        let permissions: &[&str] = if permitted {
            &["session.launch", "session.input"]
        } else {
            &[]
        };
        let Some(h) = running(permissions).await else { return };
        *h.host.answer.lock().unwrap() = json!({"ok": true, "sessionId": "s9"});
        let mut store = store_of(&h);
        let calls = async |a: &Accessor<PartState>| {
            let a = a.with_getter::<PartData>(data);
            let left = || a.with(|mut a| a.get().core.table.len());
            let launch = |name: String| {
                let o = LaunchOptions {
                    cwd: "/src/app".into(),
                    name: Some(name),
                    ..Default::default()
                };
                a.with(|mut a| a.get().core.table.push(o).unwrap())
            };
            let o = launch("#7".into());
            assert_eq!(left(), 1);
            let r = <PartData as sessions::HostWithStore<PartState>>::start(&a, o).await;
            assert_eq!((r.unwrap().is_ok(), left()), (permitted, 0));
            let o = launch("#8".into());
            let r = <PartData as sessions::HostWithStore<PartState>>::launch(&a, o).await;
            assert_eq!((r.unwrap().is_ok(), left()), (permitted, 0));
            // Refused for what it is given.
            let o = launch("n".repeat(5 << 20));
            let r = <PartData as sessions::HostWithStore<PartState>>::start(&a, o).await;
            assert_eq!((r.unwrap().is_ok(), left()), (false, 0));
            for (text, taken) in [("続けて".to_string(), permitted), ("n".repeat(5 << 20), false)] {
                let o = a.with(|mut a| a.get().core.table.push(InputOptions::default()).unwrap());
                let r = <PartData as sessions::HostWithStore<PartState>>::send_input(&a, "s1".into(), text, o).await;
                assert_eq!((r.unwrap().is_ok(), left()), (taken, 0));
            }
        };
        store.run_concurrent(calls).await.unwrap();
    }
}

// 4rtofl/Gasho.Epic#1842: the permissions of a session are changed from Gasho's screen alone. What a part can have
// gasho-daemon do with a session is made of these options, each named here: one that is added is to be looked at too.
#[tokio::test(flavor = "multi_thread")]
async fn an_input_of_a_part_has_nothing_that_changes_the_permissions_of_the_session() {
    let Some(h) = running(&["session.launch", "session.input"]).await else {
        return;
    };
    *h.host.answer.lock().unwrap() = json!({"ok": true});
    let mut store = store_of(&h);
    let calls = async |a: &Accessor<PartState>| {
        let a = a.with_getter::<PartData>(data);
        let options = InputOptions {
            model: Some("m".into()),
            effort: Some("high".into()),
            ultracode: Some(false),
            agent_model: Some("gpt-x".into()),
            agent_effort: Some("low".into()),
        };
        let o = a.with(|mut a| a.get().core.table.push(options).unwrap());
        let text = r#"{"type":"session.setPermissions","permission":"full-access"}"#;
        let r = <PartData as sessions::HostWithStore<PartState>>::send_input(&a, "s1".into(), text.into(), o).await;
        assert!(r.unwrap().is_ok());
    };
    store.run_concurrent(calls).await.unwrap();
    let commands = h.host.commands.lock().unwrap().clone();
    assert_eq!(
        commands,
        [json!({
            "type": "session.input", "sessionId": "s1",
            "text": r#"{"type":"session.setPermissions","permission":"full-access"}"#, "model": "m",
            "effort": "high", "ultracode": false, "agentModel": "gpt-x", "agentEffort": "low", "via": "plugin:probe",
        })]
    );
}
