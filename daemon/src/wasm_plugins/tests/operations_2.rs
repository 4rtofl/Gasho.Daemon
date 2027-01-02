// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What the operations log is told of the sessions and the worktrees that a component of plugin API 2.2 changed
// (4rtofl/Gasho.Daemon#476, 8), and the name its working server goes by (9).
use super::*;

const CHANGES: [&str; 4] = ["session.launch", "session.input", "session.remove", "worktree.remove"];

/// What is told of the probe's change_all, in its order.
const TOLD: [&str; 8] = [
    "セッションを起動：#7 をレビュー（/src/app）",
    "セッションを起動：/src/app",
    "セッションを開き直し：表を直す（/w）",
    "セッションを休止から復帰：表を直す（/w）",
    "セッションに送信：表を直す（/w）",
    "セッションを削除：表を直す（/w）",
    "worktree を削除：/w（feat/7-login）",
    "worktree を削除：/w（feat/7-login）",
];

impl H {
    /// The plugin.operation sent so far, as (summary, requestId).
    pub(super) fn told_operations(&mut self) -> Vec<(String, Option<String>)> {
        let mut out = Vec::new();
        while let Ok(m) = self.sent.try_recv() {
            if let DaemonToHub::PluginOperation {
                plugin,
                request_id,
                summary,
            } = m
            {
                assert_eq!(plugin, "probe");
                out.push((summary, request_id));
            }
        }
        out
    }

    /// The same, once there are `count` more.
    async fn operations_told(&mut self, count: usize) -> Vec<(String, Option<String>)> {
        let mut out = Vec::new();
        for _ in 0..200 {
            out.extend(self.told_operations());
            if out.len() >= count {
                return out;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("fewer than {count}: {out:?}");
    }
}

/// The probe with `permissions`, where what it asks for is done.
async fn running(api: &str, permissions: &[&str]) -> Option<H> {
    let h = harness(probe()?);
    *h.host.sessions.lock().unwrap() = vec![Session {
        id: "s1".into(),
        cwd: "/w".into(),
        title: Some("表を直す".into()),
        ..Default::default()
    }];
    *h.host.worktrees.lock().unwrap() = vec![Worktree {
        path: "/w".into(),
        branch: Some("feat/7-login".into()),
        ..Default::default()
    }];
    *h.host.answer.lock().unwrap() = json!({"ok": true, "sessionId": "new"});
    h.plugins.update(vec![entry_for(api, "probe", &h.sha, permissions)]);
    h.running("probe").await;
    h.plugins.render("probe", "v1".into(), h.view("ok")).await.unwrap();
    Some(h)
}

async fn act(h: &H, request: &str, action: &str) {
    let event = json!({"action": action, "value": {"tag": "none"}});
    let r = h.plugins.event(request, "probe", Some("v1".into()), None, &event);
    r.await.unwrap();
}

fn told(request: Option<&str>) -> Vec<(String, Option<String>)> {
    TOLD.map(|s| (s.to_string(), request.map(str::to_string))).to_vec()
}

// 8: one each, with the event it came of from a screen; without one from a task, lifecycle.run and a "read" method.
#[tokio::test(flavor = "multi_thread")]
async fn what_a_part_changes_outside_a_write_method_is_told_for_the_operations_log() {
    let Some(mut h) = running("2.2", &CHANGES).await else {
        return;
    };
    act(&h, "e1", "change-all").await;
    assert_eq!(h.operations_told(8).await, told(Some("e1")));
    h.call("probe", "change-in-run", json!({}), false).await.unwrap();
    assert_eq!(h.operations_told(8).await, told(None));
    h.call("probe", "change-all", json!({}), false).await.unwrap();
    assert_eq!(h.operations_told(8).await, told(None));
    act(&h, "e2", "change-later").await;
    assert!(h.told_operations().is_empty());
    h.call("probe", "go", json!({}), false).await.unwrap();
    assert_eq!(h.operations_told(8).await, told(None));
}

// 4rtofl/Gasho.Daemon#637: a name so long that what is told is cut within it.
#[tokio::test(flavor = "multi_thread")]
async fn a_long_name_of_a_session_is_cut_where_it_is_told_and_is_not_kept_in_the_files_of_the_log() {
    let Some(mut h) = running("2.2", &CHANGES).await else {
        return;
    };
    let name = format!("Coho の買収{}", "（極秘）".repeat(60));
    {
        let mut sessions = h.host.sessions.lock().unwrap();
        sessions[0].title = Some(name.clone());
        sessions[0].cwd = "/w/of-a-long-name".into();
    }
    act(&h, "e1", "change-all").await;
    let told: Vec<String> = h.operations_told(8).await.into_iter().map(|(s, _)| s).collect();
    let whole = format!("セッションに送信：{name}（/w/of-a-long-name）");
    let cut: String = whole.chars().take(199).chain(['…']).collect();
    assert_eq!(told[4], cut);
    crate::util::assert_logged(
        &format!("plugin probe: {cut}"),
        "plugin probe: セッションに送信：…（/w/of-a-long-name）",
    );
    assert_eq!(crate::util::kept_with("Coho"), Vec::<String>::new());
    assert_eq!(crate::util::kept_with("極秘"), Vec::<String>::new());
}

// 8: the Gasho server logs the call of a "write" method itself; an older part is as before.
#[tokio::test(flavor = "multi_thread")]
async fn what_a_write_method_or_an_older_part_changes_is_not_told() {
    for (api, write) in [("2.2", true), ("2.1", false)] {
        let Some(mut h) = running(api, &CHANGES).await else {
            return;
        };
        h.call("probe", "change-all", json!({}), write).await.unwrap();
        assert_eq!(h.host.launched.lock().unwrap().len(), 2, "{api}");
        assert!(h.told_operations().is_empty(), "{api}");
    }
}

// 8: what was refused, and what failed, changed nothing.
#[tokio::test(flavor = "multi_thread")]
async fn what_was_refused_or_failed_is_not_told() {
    let Some(mut h) = running("2.2", &[]).await else { return };
    act(&h, "e1", "change-all").await;
    assert!(h.told_operations().is_empty());

    let Some(mut h) = running("2.2", &CHANGES).await else {
        return;
    };
    *h.host.answer.lock().unwrap() = json!({"ok": false, "error": "できません。"});
    act(&h, "e1", "change-all").await;
    *h.host.answer.lock().unwrap() =
        json!({"ok": false, "error": "変更があります。", "changes": {"uncommitted": 1, "unpushed": 0}});
    act(&h, "e2", "change-all").await;
    assert!(h.told_operations().is_empty());
    // Only the removal of a worktree in use fails.
    *h.host.answer.lock().unwrap() = json!({"ok": true});
    *h.host.in_use.lock().unwrap() = Some("セッションが作業中です。".into());
    act(&h, "e3", "change-all").await;
    assert_eq!(h.told_operations(), told(Some("e3"))[..7]);
}

// 8: also when the part ended before it was done.
#[tokio::test(flavor = "multi_thread")]
async fn what_the_part_no_longer_waits_for_is_told_once_it_is_done() {
    let Some(mut h) = running("2.2", &CHANGES).await else {
        return;
    };
    let held = Arc::new(Semaphore::new(0));
    *h.host.held.lock().unwrap() = Some(held.clone());
    h.call("probe", "change-in-run", json!({}), false).await.unwrap();
    crate::wasm_plugins::testing::until(|| h.host.launched.lock().unwrap().len() == 1).await;
    h.plugins.stop_all().await;
    assert!(h.told_operations().is_empty());
    held.add_permits(1);
    assert_eq!(h.operations_told(1).await, told(None)[..1]);
}

// 9: the host's name until the Gasho server says the one it is registered by, and again when that changes.
#[tokio::test(flavor = "multi_thread")]
async fn the_working_server_goes_by_the_name_the_gasho_server_says() {
    let Some(h) = running("2.2", &[]).await else { return };
    let name = async || h.call("probe", "info", json!({}), false).await.unwrap()["machine"].clone();
    assert_eq!(name().await, json!({"id": "m1", "name": "test"}));
    for said in ["書斎の Mac", "居間の Mac"] {
        h.plugins.machine_named(said.into());
        assert_eq!(name().await, json!({"id": "m1", "name": said}));
    }
}
