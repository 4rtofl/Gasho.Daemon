// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The views' messages of the Gasho server, answered with the tests' component (4rtofl/Gasho.Daemon#475, 12): the rest of
// it is in wasm_plugins/tests/asked_2.rs.
use gasho_protocol::DaemonPluginStatusState;
use gasho_wasm_host::asked::CLOSED;
use gasho_wasm_host::cache::{ComponentCache, sha256_hex};
use gasho_wasm_host::views::{NOT_ON_WEB, OLD_APP};
use tokio::sync::mpsc::UnboundedReceiver;

use super::*;
use crate::daemon::new_session_for_tests;
use crate::daemon::trial::tests::make_with;
use crate::wasm_plugins::tests::{entry_for, probe, time_passes};
use crate::wasm_plugins::{NO_VIEW, VIEW_WAIT};

struct Fixture {
    d: Arc<Daemon>,
    sent: UnboundedReceiver<String>,
    /// The answers that came while another one was waited for.
    kept: Vec<Value>,
    asked: usize,
    _dir: tempfile::TempDir,
}

impl Fixture {
    /// A gasho-daemon with the session s1, that runs the tests' component as "probe".
    async fn new() -> Option<Self> {
        let bytes = probe()?;
        let dir = tempfile::tempdir().unwrap();
        let (d, sent) = make_with(dir.path(), |c| c.run_plugins = true);
        let session = new_session_for_tests("s1", &dir.path().to_string_lossy());
        d.state.lock().unwrap().tracked.insert("s1".into(), session);
        let sha = sha256_hex(&bytes);
        // As if it was got before.
        ComponentCache::new(d.cfg.plugin_cache_dir.join("_components"))
            .keep(&sha, &bytes)
            .unwrap();
        d.on_hub_message(HubToDaemon::Plugins {
            plugins: vec![entry_for("2.2", "probe", &sha, &[])],
        });
        let runs = || {
            let status = d.plugins.components().unwrap().status();
            status.iter().any(|s| s.state == DaemonPluginStatusState::Running)
        };
        // Compiling may take a while: in CI, many tests compile at once.
        for _ in 0..4800 {
            if runs() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(runs());
        Some(Fixture {
            d,
            sent,
            kept: Vec::new(),
            asked: 0,
            _dir: dir,
        })
    }

    /// Hands over a message of the Gasho server, and gives its requestId.
    fn say(&mut self, mut m: Value) -> String {
        self.asked += 1;
        let id = format!("r{}", self.asked);
        m["plugin"] = json!("probe");
        if m["type"] != "plugin.view.close" {
            m["requestId"] = json!(id);
        }
        self.d.on_hub_message(serde_json::from_value(m).unwrap());
        id
    }

    fn render(&mut self, instance: &str) -> String {
        let app = json!({"kind": "web", "revision": 2, "narrow": false, "settings": {}});
        let view = json!({"slot": "session-panel", "id": "ok", "sessionId": "s1", "app": app});
        self.say(json!({"type": "plugin.view.render", "instance": instance, "view": view}))
    }

    async fn answer(&mut self, id: &str) -> Value {
        if let Some(i) = self.kept.iter().position(|m| m["requestId"] == id) {
            return self.kept.remove(i);
        }
        let answer = async {
            loop {
                let m: Value = serde_json::from_str(&self.sent.recv().await.unwrap()).unwrap();
                if m["requestId"] == id {
                    return m;
                }
                self.kept.push(m);
            }
        };
        tokio::time::timeout(Duration::from_secs(30), answer).await.unwrap()
    }

    async fn shows(&mut self, instance: &str) -> bool {
        let event = json!({"action": "toast", "key": "k", "value": {"tag": "none"}});
        let id = self.say(json!({"type": "plugin.view.event", "instance": instance, "event": event}));
        let m = self.answer(&id).await;
        if m["error"].is_null() {
            return true;
        }
        assert_eq!(m["error"], NO_VIEW);
        false
    }
}

// (b) The close that comes while the session of the render is still looked for.
#[tokio::test]
async fn a_close_that_comes_right_after_a_render_leaves_no_view() {
    let Some(mut f) = Fixture::new().await else { return };
    let closed = f.render("v1");
    f.say(json!({"type": "plugin.view.close", "instance": "v1"}));
    let other = f.render("v2");
    assert_eq!(f.answer(&closed).await["error"], CLOSED);
    assert!(f.answer(&other).await["tree"].is_object());
    assert!(!f.shows("v1").await && f.shows("v2").await);
    // Asked for after the close, it is made.
    f.say(json!({"type": "plugin.view.close", "instance": "v2"}));
    let again = f.render("v2");
    assert!(f.answer(&again).await["tree"].is_object());
    assert!(f.shows("v2").await);
}

// 4rtofl/Gasho.Daemon#637: what a plugin says of its own failure may be of a conversation.
#[tokio::test]
async fn an_internal_error_of_a_plugin_is_on_stdout_and_not_in_the_files_of_the_log() {
    const SAID: &str = "Merger with Fabrikam, of the plugin";
    let Some(mut f) = Fixture::new().await else { return };
    let id = f.say(json!({
        "type": "plugin.request", "method": "fail-inside", "params": {"what": SAID}, "timeoutMs": 10_000,
    }));
    let m = f.answer(&id).await;
    assert!(m["error"].is_string(), "{m}");
    assert!(!m["error"].as_str().unwrap().contains(SAID), "{m}");
    crate::util::assert_logged(
        &format!("plugin probe: fail-inside failed: probe: no {SAID}"),
        "plugin probe: fail-inside failed: …",
    );
    assert_eq!(crate::util::kept_with(SAID), Vec::<String>::new());
}

// 4rtofl/Gasho.Daemon#522, 1 and 3: which app asks is read from both messages.
#[tokio::test]
async fn an_app_that_draws_only_the_first_parts_is_told_what_to_open() {
    let Some(mut f) = Fixture::new().await else { return };
    for (kind, said) in [("web", NOT_ON_WEB), ("gpui", OLD_APP)] {
        let app = json!({"kind": kind, "revision": 1, "narrow": false, "settings": {}});
        let view = json!({"slot": "session-panel", "id": "ok", "app": app});
        let drawn = f.say(json!({"type": "plugin.view.render", "instance": "v1", "view": view}));
        let added = f.say(json!({"type": "plugin.view.contributions", "place": "session-header", "app": app}));
        for id in [drawn, added] {
            let m = f.answer(&id).await;
            assert_eq!((&m["error"], m.get("tree")), (&json!(said), None), "{kind}: {m}");
        }
    }
}

// (a) gasho-daemon connects again, and is asked for one of the two views.
#[tokio::test]
async fn once_connected_again_the_views_not_asked_for_are_closed() {
    let Some(mut f) = Fixture::new().await else { return };
    for v in ["v1", "v2"] {
        let id = f.render(v);
        assert!(f.answer(&id).await["tree"].is_object());
    }
    // Lost again before the time is over: nothing is closed.
    f.d.on_ready();
    f.d.hub.set_connected_for_tests(None);
    time_passes(VIEW_WAIT + Duration::from_secs(1)).await;
    f.d.hub.set_connected_for_tests(Some(Duration::ZERO));
    assert!(f.shows("v1").await && f.shows("v2").await);

    f.d.on_ready();
    let id = f.render("v1");
    assert!(f.answer(&id).await["tree"].is_object());
    // The connection's own clock is not the one that is moved on.
    f.d.hub.set_connected_for_tests(Some(VIEW_WAIT));
    time_passes(VIEW_WAIT + Duration::from_secs(1)).await;
    let closed = async {
        while f.shows("v2").await {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), closed).await.unwrap();
    assert!(f.shows("v1").await);
}
