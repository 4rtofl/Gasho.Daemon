// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The views of plugin API 2.2 (ui-2, with the parts of revision 2), as gasho-daemon runs them (4rtofl/Gasho.Daemon#474;
// the numbers are of its 完了の条件). gasho-plugin-host's: plugin-host/tests/host.rs.
use gasho_wasm_host::views::{NOT_ON_WEB, OLD_APP};

use super::*;

/// The tests' component of plugin API 2.2, running as "probe" with `permissions`.
async fn running(permissions: &[&str]) -> Option<H> {
    let h = harness(probe()?);
    h.plugins.update(vec![entry_for("2.2", "probe", &h.sha, permissions)]);
    h.running("probe").await;
    Some(h)
}

impl H {
    async fn draw(&self, instance: &str, view: ViewContext) -> Result<Value, String> {
        self.plugins
            .render("probe", instance.into(), view)
            .await
            .map(|d| d.tree)
    }

    /// What was called of the views since the last time asked.
    async fn seen(&self, from: &mut usize) -> Vec<Value> {
        let all = self.call("probe", "seen", json!({}), false).await.unwrap();
        let new = all.as_array().unwrap()[*from..].to_vec();
        *from += new.len();
        new
    }

    async fn asked(&self, action: &str, value: Value) -> Result<Vec<Value>, String> {
        let event = json!({"action": action, "key": "k", "value": value});
        self.plugins.event("r1", "probe", Some("v1".into()), None, &event).await
    }

    /// The plugin.view.screen sent so far, as (instance, actions).
    fn screens(&mut self) -> Vec<(String, Vec<Value>)> {
        let mut out = Vec::new();
        while let Ok(m) = self.sent.try_recv() {
            let m = serde_json::to_value(m).unwrap();
            if m["type"] == "plugin.view.screen" {
                assert_eq!(m["plugin"], "probe");
                out.push((
                    m["instance"].as_str().unwrap().into(),
                    m["actions"].as_array().unwrap().clone(),
                ));
            }
        }
        out
    }
}

// 2: an app that draws only revision 1 is told to update Gasho, in place of the tree; the part is not asked.
#[tokio::test(flavor = "multi_thread")]
async fn an_app_that_draws_only_the_first_parts_is_told_to_update_gasho() {
    let Some(h) = running(&[]).await else { return };
    let old = h.view_in("gpui", 1);
    assert_eq!(h.draw("v1", old.clone()).await, Err(OLD_APP.into()));
    assert_eq!(
        OLD_APP,
        "このプラグインの画面を出すには、Gasho を新しいバージョンに更新してください。"
    );
    let r = h
        .plugins
        .contributions("probe", "none".into(), None, None, old.app)
        .await;
    assert_eq!(r.map(|d| d.tree), Err(OLD_APP.into()));
    assert!(h.seen(&mut 0).await.is_empty());
    h.draw("v1", h.view("ok")).await.unwrap();
}

// 4rtofl/Gasho.Daemon#522, 1: Gasho.Web stays with revision 1, so there the person is told to open Gasho Canary.
#[tokio::test(flavor = "multi_thread")]
async fn gasho_web_that_draws_only_the_first_parts_is_told_to_open_gasho_canary() {
    let Some(h) = running(&[]).await else { return };
    assert_eq!(
        NOT_ON_WEB,
        "このプラグインの画面は、Gasho.Web では出せません。Gasho Canary で開いてください。"
    );
    let web = h.view_in("web", 1);
    assert_eq!(h.draw("v1", web.clone()).await, Err(NOT_ON_WEB.into()));
    let r = h
        .plugins
        .contributions("probe", "none".into(), None, None, web.app)
        .await;
    assert_eq!(r.map(|d| d.tree), Err(NOT_ON_WEB.into()));
    assert!(h.seen(&mut 0).await.is_empty());
}

// 4rtofl/Gasho.Daemon#522, 4: the parts of 2.0 and 2.1 are drawn there as in an app that draws both revisions.
#[tokio::test(flavor = "multi_thread")]
async fn gasho_web_draws_the_parts_of_2_0_and_2_1_as_before() {
    for (api, bytes) in [("2.0", probe_2_0()), ("2.1", probe_2_1())] {
        let Some(bytes) = bytes else { return };
        let h = harness(bytes);
        h.plugins.update(vec![entry_for(api, "probe", &h.sha, &[])]);
        h.running("probe").await;
        let mut trees = Vec::new();
        for (kind, revision) in [("web", 1), ("gpui", 2)] {
            let view = h.view_in(kind, revision);
            let app = view.app.clone();
            let drawn = h.plugins.render("probe", "v1".into(), view).await.unwrap();
            assert_eq!(drawn.revision, 1, "{api}");
            assert_eq!(drawn.tree["nodes"][0]["part"]["val"]["text"], "instance v1", "{api}");
            let place = "session-header".to_string();
            let added = h.plugins.contributions("probe", place, None, None, app).await.unwrap();
            assert_eq!(added.revision, 1, "{api}");
            assert_eq!(added.tree["nodes"][0]["part"]["val"]["text"], "header ", "{api}");
            trees.push((drawn, added));
        }
        assert_eq!(trees[0], trees[1], "{api}");
        h.plugins.stop_all().await;
    }
}

// 3: a bad tree is an error; one with no node says that there is nothing to show.
#[tokio::test(flavor = "multi_thread")]
async fn a_bad_tree_of_the_second_parts_is_an_error_and_an_empty_one_is_sent() {
    let Some(h) = running(&[]).await else { return };
    for (id, said) in [
        ("ahead", "前でない"),
        ("twice", "2 か所"),
        ("header-twice", "2 か所"),
        ("wrong-menu", "menu か popover"),
        ("many", "多すぎ"),
        ("large", "大きすぎ"),
    ] {
        let e = h.draw(id, h.view(id)).await.unwrap_err();
        assert!(e.contains(said), "{id}: {e}");
    }
    assert_eq!(
        h.draw("none", h.view("none")).await.unwrap(),
        json!({"nodes": [], "fill": false})
    );
    // Past the 1 MiB that a tree could be before.
    h.draw("large-ok", h.view("large-ok")).await.unwrap();
    let t = h.draw("v1", h.view("ok")).await.unwrap();
    assert_eq!(t["header"], json!({"title": "probe", "actions": [0]}));
    assert_eq!(
        t["nodes"][1]["part"]["val"],
        json!({"text": "instance v1", "style": "mono", "tone": "merged", "selectable": false})
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn what_a_plugin_puts_in_a_list_is_of_the_second_parts() {
    let Some(h) = running(&[]).await else { return };
    let worktree = Worktree {
        path: "/w".into(),
        ..Default::default()
    };
    let t = h
        .plugins
        .contributions("probe", "worktree-tabs".into(), None, Some(worktree), h.view("").app)
        .await
        .unwrap();
    assert_eq!(
        t.tree["nodes"][0]["part"],
        json!({"tag": "worktree-tab", "val": {"view": "pr", "params": [["n", "17"]], "label": "/w"}})
    );
}

// 4: `update`, then `render`, once each, when what the view shows for changed; `render` only when it did not.
#[tokio::test(flavor = "multi_thread")]
async fn a_view_is_told_once_when_what_it_shows_for_changed() {
    let Some(h) = running(&[]).await else { return };
    let mut from = 0;
    let first = {
        let mut v = h.view("ok");
        v.params = vec![("a".into(), "1".into()), ("b".into(), "2".into())];
        v.app.settings = r#"{"x":1,"y":2}"#.into();
        v
    };
    let render = json!({"render": "v1"});
    h.draw("v1", first.clone()).await.unwrap();
    let seen = h.seen(&mut from).await;
    assert_eq!(seen.len(), 2, "{seen:?}");
    assert_eq!(seen[0]["new"]["params"], json!({"a": "1", "b": "2"}));
    assert_eq!(seen[1], render);

    // The same, also in another order.
    h.draw("v1", first.clone()).await.unwrap();
    let mut same = first.clone();
    same.params.reverse();
    same.app.settings = r#"{"y":2,"x":1}"#.into();
    h.draw("v1", same).await.unwrap();
    assert_eq!(h.seen(&mut from).await, [render.clone(), render.clone()]);

    type Change = fn(&mut ViewContext);
    let changes: [(&str, Value, Change); 9] = [
        ("params", json!({"a": "3"}), |v| {
            v.params = vec![("a".into(), "3".into())]
        }),
        ("session", json!("s1"), |v| {
            v.session = Some(Session {
                id: "s1".into(),
                ..Default::default()
            })
        }),
        ("worktree", json!("/w"), |v| {
            v.worktree = Some(Worktree {
                path: "/w".into(),
                ..Default::default()
            })
        }),
        ("drafts", json!(["k2", "k1"]), |v| {
            v.drafts = vec!["k2".into(), "k1".into()]
        }),
        ("narrow", json!(true), |v| v.app.narrow = true),
        ("utcOffset", json!(-300), |v| v.app.utc_offset = -300),
        ("visible", json!(false), |v| v.app.hidden = true),
        ("kept", json!("new"), |v| {
            v.app.kept = vec![("sort".into(), "new".into())]
        }),
        ("kept", Value::Null, |v| v.app.kept = Vec::new()),
    ];
    let mut view = first;
    for (what, want, change) in changes {
        change(&mut view);
        h.draw("v1", view.clone()).await.unwrap();
        let seen = h.seen(&mut from).await;
        assert_eq!(seen.len(), 2, "{what}: {seen:?}");
        assert_eq!(seen[0]["update"][what], want, "{what}: {seen:?}");
        assert_eq!(seen[1], render, "{what}");
        h.draw("v1", view.clone()).await.unwrap();
        assert_eq!(h.seen(&mut from).await, std::slice::from_ref(&render), "{what}");
    }
    // Another view starts with its own.
    h.draw("v2", view).await.unwrap();
    let seen = h.seen(&mut from).await;
    assert!(seen[0].get("new").is_some() && seen.len() == 2, "{seen:?}");
}

// 6: what the screen says with plugin.view.render reaches the view: kept, drafts, and the rest of 2.2.
#[test]
fn a_views_context_is_what_the_screen_says() {
    let host = FakeHost {
        folders: Vec::new(),
        claude: String::new(),
        asked: Arc::default(),
        stopped: Arc::default(),
        sessions: Mutex::default(),
        launched: Mutex::default(),
        removed: Mutex::default(),
        commands: Mutex::default(),
        answer: Mutex::default(),
        in_use: Mutex::default(),
        held: Mutex::default(),
        worktrees: Mutex::default(),
    };
    let of = |app: Value| {
        let v = json!({"slot": "page", "id": "x", "drafts": ["k"], "app": app});
        view_of(&host, &serde_json::from_value(v).unwrap(), None)
    };
    let v = of(json!({
        "kind": "web", "revision": 2, "narrow": false, "settings": {},
        "utcOffset": 540, "visible": false, "kept": {"sort": "new"},
    }));
    assert_eq!(v.drafts, ["k"]);
    assert_eq!((v.app.utc_offset, v.app.hidden), (540, true));
    assert_eq!(v.app.kept, [("sort".to_string(), "new".to_string())]);
    // An app that says nothing of them is seen.
    let v = of(json!({"kind": "web", "revision": 1, "narrow": false, "settings": {}}));
    assert_eq!((v.app.utc_offset, v.app.hidden, v.app.kept.len()), (0, false, 0));
}

// 5: the values that came with 2.2 reach `handle` as they are; a part of revision 1 is not given them.
#[tokio::test(flavor = "multi_thread")]
async fn texts_and_tasks_reach_the_handler() {
    let Some(h) = running(&[]).await else { return };
    h.draw("v1", h.view("ok")).await.unwrap();
    for (value, want) in [
        (
            json!({"tag": "texts", "val": ["bug", "", "bug"]}),
            json!({"texts": ["bug", "", "bug"]}),
        ),
        (json!({"tag": "texts", "val": []}), json!({"texts": []})),
        (
            json!({"tag": "task", "val": {"index": 3, "checked": true}}),
            json!({"task": [3, true]}),
        ),
        (json!({"tag": "text", "val": "a"}), json!({"text": "a"})),
    ] {
        let r = h.asked("echo", value).await.unwrap();
        let said: Value = serde_json::from_str(r[0]["message"].as_str().unwrap()).unwrap();
        assert_eq!(said, want);
    }
    let Some(old) = probe_2_1() else { return };
    let h = harness(old);
    h.plugins.update(vec![entry_for("2.1", "probe", &h.sha, &[])]);
    h.running("probe").await;
    h.draw("v1", h.view("ok")).await.unwrap();
    assert!(h.asked("toast", json!({"tag": "texts", "val": []})).await.is_err());
}

// 6: all that 2.2 added to `screen`, as the protocol has it, in the order asked.
#[tokio::test(flavor = "multi_thread")]
async fn what_a_handler_asks_of_the_screen_is_answered_in_order() {
    let Some(h) = running(&["terminal", "session.input"]).await else {
        return;
    };
    h.draw("v1", h.view("ok")).await.unwrap();
    let asked = h.asked("asks", json!({"tag": "none"})).await.unwrap();
    assert_eq!(
        asked,
        [
            json!({"type": "open-session-panel", "machine": "m1", "sessionId": "s1", "panel": "panel", "params": {"a": "b"}}),
            json!({"type": "replace-page", "page": "page", "params": {"a": "b"}}),
            json!({"type": "replace-worktree-view", "machine": "m1", "path": "/w", "view": "view", "params": {"a": "b"}}),
            json!({"type": "open-gasho", "name": "home"}),
            json!({"type": "keep", "name": "sort", "value": "new"}),
            json!({"type": "keep", "name": "sort"}),
            json!({
                "type": "notify", "message": "message", "tone": "error", "detail": "detail",
                "action": {"label": "元に戻す", "action": "undo"},
            }),
            json!({"type": "notify", "message": "plain", "tone": "info"}),
            json!({"type": "end-terminal", "machine": "m1", "sessionId": "s1"}),
            json!({"type": "send-input", "machine": "m1", "sessionId": "s1", "text": "text"}),
        ]
    );
    serde_json::from_value::<Vec<gasho_protocol::PluginScreenAction>>(Value::Array(asked)).unwrap();
}

// 6: ending a terminal and sending a message need their permissions.
#[tokio::test(flavor = "multi_thread")]
async fn ending_a_terminal_and_sending_a_message_need_their_permissions() {
    for (has, action, needs) in [
        ("session.input", "end-terminal", "terminal"),
        ("terminal", "send-input", "session.input"),
    ] {
        let Some(h) = running(&[has]).await else { return };
        h.draw("v1", h.view("ok")).await.unwrap();
        let e = h.asked(action, json!({"tag": "none"})).await.unwrap_err();
        assert!(e.contains("権限") && e.ends_with(needs), "{action}: {e}");
    }
}

// 7: what is asked of a view's screen after its handler answered is told once; a closed view has none.
#[tokio::test(flavor = "multi_thread")]
async fn what_is_asked_of_a_screen_after_the_handler_answered_is_told_once() {
    let Some(mut h) = running(&[]).await else { return };
    let later = json!({"action": "later", "value": {"tag": "none"}});
    for v in ["v1", "v2"] {
        h.draw(v, h.view("ok")).await.unwrap();
        let r = h.plugins.event("r1", "probe", Some(v.into()), None, &later).await;
        assert_eq!(r, Ok(Vec::new()));
    }
    h.answers("waiting", json!(2)).await;
    h.plugins.close("probe", "v2".into());
    assert!(h.screens().is_empty());
    h.call("probe", "go", json!({}), false).await.unwrap();
    h.answers("waiting", json!(0)).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        h.screens(),
        [("v1".into(), vec![json!({"type": "toast", "message": "later: v1"})])]
    );
    let seen = h.seen(&mut 0).await;
    assert!(seen.contains(&json!({"gone": "v2"})), "{seen:?}");
    // The view went while what its handler left goes on: the part, and its other view, go on.
    h.answers("dropped", json!(["v2"])).await;
    h.draw("v1", h.view("ok")).await.unwrap();

    // From outside of a handler too, and no more than an answer of a handler may hold.
    let of = |instance: &str, times: u64| json!({"instance": instance, "times": times});
    for (instance, there) in [("v1", true), ("v2", false), ("never", false)] {
        let r = h.call("probe", "screen-of", of(instance, 150), false).await;
        assert_eq!(r.unwrap(), json!(there), "{instance}");
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let told = h.screens();
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!((told[0].0.as_str(), told[0].1.len()), ("v1", 100));
    assert_eq!(told[0].1[99]["message"], "99");
}
