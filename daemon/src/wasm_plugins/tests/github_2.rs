// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What a component of plugin API 2.2 changes on GitHub from its screens, and what the operations log is told of it
// (4rtofl/Gasho.Daemon#476; the numbers are of its 完了の条件). The images its screens show: assets/tests.rs.
use super::*;

const WRITES: [&str; 1] = ["github.write"];

async fn running(bytes: Option<Vec<u8>>, api: &str, permissions: &[&str]) -> Option<H> {
    let h = harness(bytes?);
    h.plugins.update(vec![entry_for(api, "probe", &h.sha, permissions)]);
    h.running("probe").await;
    // The github.write of its lifecycle.run, which is refused.
    h.wrote(1).await;
    Some(h)
}

impl H {
    /// The github.write called outside a method, as (from, what it said), once there are `count`.
    async fn wrote(&self, count: usize) -> Vec<(String, String)> {
        for _ in 0..200 {
            let all = self.call("probe", "wrote", json!({}), false).await.unwrap();
            let all = all.as_array().unwrap();
            if all.len() >= count {
                let of = |v: &Value, k: &str| v[k].as_str().unwrap().to_string();
                return all.iter().map(|v| (of(v, "from"), of(v, "said"))).collect();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("fewer than {count} github.write were called");
    }

    async fn act(&self, request: &str, action: &str) {
        let event = json!({"action": action, "value": {"tag": "none"}});
        let r = self.plugins.event(request, "probe", Some("v1".into()), None, &event);
        r.await.unwrap();
    }

    /// The plugin.operation sent so far, as (summary, requestId).
    fn operations(&mut self) -> Vec<(String, String)> {
        let all = self.told_operations();
        all.into_iter().map(|(summary, id)| (summary, id.unwrap())).collect()
    }
}

fn op(summary: &str, request: &str) -> (String, String) {
    (summary.into(), request.into())
}

// 1: only what the person did in a view or a contribution changes GitHub, until it has answered.
#[tokio::test(flavor = "multi_thread")]
async fn github_is_written_to_only_from_what_the_person_did_in_a_screen() {
    let Some(h) = running(probe(), "2.2", &WRITES).await else {
        return;
    };
    h.plugins.render("probe", "v1".into(), h.view("writes")).await.unwrap();
    h.wrote(2).await;
    let app = h.view("").app;
    let r = h.plugins.contributions("probe", "writes".into(), None, None, app).await;
    r.unwrap();
    h.wrote(3).await;
    let session = h.host.sessions()[0].clone();
    h.plugins.session_stop(session).await.unwrap();
    h.act("e1", "write").await;
    let event = json!({"action": "write", "value": {"tag": "none"}});
    let place = Some("session-header".to_string());
    h.plugins.event("e2", "probe", None, place, &event).await.unwrap();
    h.act("e3", "write-later").await;
    h.call("probe", "go", json!({}), false).await.unwrap();
    let wrote = h.wrote(7).await;
    let refused = |from: &str| (from.to_string(), READ_ONLY_2.to_string());
    let done = |from: &str| (from.to_string(), format!("issue edit 1 --repo o/r --title {from} "));
    assert_eq!(
        wrote,
        [
            refused("run"),
            refused("render"),
            refused("contributions"),
            refused("session-stopped"),
            done("handle"),
            done("contribution-event"),
            refused("later"),
        ]
    );
    let args = json!({"args": ["issue", "pin", "1", "--repo", "o/r"], "repo": "o/r", "summary": "変える"});
    for method in ["gh-write", "gh-write-noted"] {
        let r = h.call("probe", method, args.clone(), false).await.unwrap();
        assert_eq!(error_of(&r), READ_ONLY_2, "{method}");
    }
}

// 1: a part without github.write is told so, and nothing is logged as done.
#[tokio::test(flavor = "multi_thread")]
async fn a_screen_needs_the_permission_to_write_to_github() {
    let Some(mut h) = running(probe(), "2.2", &["github.read"]).await else {
        return;
    };
    h.plugins.render("probe", "v1".into(), h.view("ok")).await.unwrap();
    h.act("e1", "write").await;
    h.act("e2", "write-noted").await;
    let no_write = "このプラグインには、GitHub を変える権限（github.write）がありません。";
    let wrote = h.wrote(3).await;
    assert!(wrote.iter().all(|(_, said)| said == no_write), "{wrote:?}");
    assert!(h.operations().is_empty());
}

// 1: as before for a part of 2.1, and for one that says it is of 2.1 with the views of 2.2.
#[tokio::test(flavor = "multi_thread")]
async fn the_screens_of_an_older_part_do_not_write_to_github() {
    for bytes in [probe_2_1(), probe()] {
        let Some(mut h) = running(bytes, "2.1", &WRITES).await else {
            return;
        };
        h.plugins.render("probe", "v1".into(), h.view("ok")).await.unwrap();
        h.act("e1", "write").await;
        let event = json!({"action": "write", "value": {"tag": "none"}});
        let r = h
            .plugins
            .event("e2", "probe", None, Some("session-header".into()), &event);
        r.await.unwrap();
        let wrote = h.wrote(3).await;
        assert!(wrote.iter().all(|(_, said)| said == READ_ONLY), "{wrote:?}");
        assert!(h.operations().is_empty());
    }
}

// 2: each of them is logged once, with the event it came of; also when it failed.
#[tokio::test(flavor = "multi_thread")]
async fn what_a_screen_wrote_to_github_is_told_for_the_operations_log() {
    let Some(mut h) = running(probe(), "2.2", &WRITES).await else {
        return;
    };
    crate::util::write_program(
        &h.dir.path().join("gh"),
        "#!/bin/sh\nif [ \"$2\" = close ]; then echo bad >&2; exit 4; fi\n",
    );
    h.plugins.render("probe", "v1".into(), h.view("ok")).await.unwrap();
    for (request, action) in [("e1", "write"), ("e2", "write-noted"), ("e3", "write-fails")] {
        h.act(request, action).await;
    }
    assert_eq!(
        h.operations(),
        [
            op("gh issue edit 1 --repo o/r --title handle", "e1"),
            op("#17 のラベルを変える", "e2"),
            op("失敗する", "e3"),
        ]
    );
    let wrote = h.wrote(4).await;
    assert_eq!(wrote[2], ("handle".into(), String::new()));
    assert!(wrote[3].1.contains("bad"), "{wrote:?}");
    h.act("e4", "toast").await;
    assert!(h.operations().is_empty());
}

// 2: each is in gasho-daemon's own log too, as what is written while the Gasho server cannot be reached is told nowhere
// else; of what the plugin says nothing about, only which command it was and of which repository.
#[tokio::test(flavor = "multi_thread")]
async fn what_was_written_to_github_is_in_the_log_too_without_the_texts_it_wrote() {
    let Some(h) = running(probe(), "2.2", &WRITES).await else {
        return;
    };
    h.plugins.render("probe", "v1".into(), h.view("ok")).await.unwrap();
    for (request, action) in [("e1", "write"), ("e2", "write-noted"), ("e3", "write-fails")] {
        h.act(request, action).await;
    }
    let noted = "切断中の書き込み（4rtofl/Gasho.Daemon#476）";
    let title = "a title of the log's test";
    let args = json!({
        "args": ["issue", "edit", "1", "--repo", "o/r", "--title", title], "repo": "o/r", "summary": noted,
    });
    h.call("probe", "gh-write-noted", args, true).await.unwrap();
    let logged = crate::util::LOGGED.lock().unwrap().clone();
    for line in ["gh issue edit（o/r）", "#17 のラベルを変える", "失敗する", noted] {
        let line = format!("plugin probe: {line}");
        assert!(logged.contains(&line), "{line}");
    }
    for text in ["--title handle", title] {
        assert!(!logged.iter().any(|l| l.contains(text)), "{text}");
    }
    // The files of the log have which command each was, and not what the plugin said of it (4rtofl/Gasho.Daemon#637).
    let kept = crate::util::KEPT.lock().unwrap().clone();
    for command in ["gh issue edit（o/r）", "gh issue close（o/r）"] {
        let line = format!("plugin probe: {command}");
        assert!(kept.iter().any(|(_, _, l)| *l == line), "{line}");
    }
    for text in ["#17 のラベルを変える", noted, title] {
        assert!(!kept.iter().any(|(_, _, l)| l.contains(text)), "{text}");
    }
}

// 3: the Gasho server logs the call of a "write" method itself: only what the plugin says of a write is added.
#[tokio::test(flavor = "multi_thread")]
async fn a_write_method_adds_to_the_operations_log_only_what_it_notes() {
    let Some(mut h) = running(probe(), "2.2", &WRITES).await else {
        return;
    };
    let args = json!({"args": ["issue", "pin", "1", "--repo", "o/r"], "repo": "o/r", "summary": "#1 を変える"});
    let r = h.call("probe", "gh-write", args.clone(), true).await.unwrap();
    assert_eq!(r["stdout"], "issue pin 1 --repo o/r ");
    assert!(h.operations().is_empty());
    let r = h.call("probe", "gh-write-noted", args, true).await.unwrap();
    assert_eq!(r["stdout"], "issue pin 1 --repo o/r ");
    assert_eq!(h.operations(), [op("#1 を変える", "r1")]);
    // What gh may not be asked is refused as from github.write, and not told of.
    for args in [
        json!(["auth", "token"]),
        json!(["issue", "pin", "1", "--repo", "o/other"]),
    ] {
        let p = json!({"args": args, "repo": "o/r", "summary": "#1 を変える"});
        let r = h.call("probe", "gh-write-noted", p, true).await.unwrap();
        assert!(r["error"].is_string(), "{r}");
    }
    assert!(h.operations().is_empty());
}

// 4 and 6: what `src` names is what plugin.asset.get reads, and none of it is left once the plugin is removed.
#[tokio::test(flavor = "multi_thread")]
async fn the_src_of_an_attachment_names_an_image_that_this_working_server_gives() {
    let url = "https://github.com/user-attachments/assets/6ccdf6c6-91fd-4d53-86ba-ef9e6236b80e";
    let Some(h) = running(probe(), "2.2", &["github.read"]).await else {
        return;
    };
    let image = b"\x89PNG\r\n\x1a\n image".to_vec();
    h.plugins.opts.attachments.known_image(url, "image/png", image.clone());
    let sha = cache::sha256_hex(&image);
    let src = h
        .call("probe", "attachment-src", json!({"url": url}), false)
        .await
        .unwrap();
    assert_eq!(src, json!(format!("gasho-asset:m1/{sha}")));
    let part = h.plugins.asset("probe", &sha, Int(0), Int(1000)).await.unwrap();
    assert_eq!((part.mime.as_str(), part.size.0), ("image/png", image.len() as i64));
    h.plugins.update(Vec::new());
    let e = h.plugins.asset("probe", &sha, Int(0), Int(1000)).await.unwrap_err();
    assert!(e.not_found);
}
