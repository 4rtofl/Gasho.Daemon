// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What gasho-daemon does with the list of plugins, without any component that runs (the numbers are of the 完了の条件 of
// 4rtofl/Gasho.Daemon#489). With one that does: wasm_plugins/tests.rs.
use std::time::{Duration, Instant};

use gasho_protocol::{CommandResult, DaemonPluginWasm, PluginComponent, PluginPartKind};
use serde_json::json;
use tokio::sync::mpsc;

use super::*;
use crate::github::GitHubProxy;
use crate::wasm_plugins::testing::until;
use crate::wasm_plugins::{Assets, Attachments, NOT_RUNNING, PartHost, WasmOptions};

const HASH: &str = "0123456789abcdef";
const OFFLINE: &str = "offline";

/// What the components ask of gasho-daemon, here: nothing is there.
struct NoHost;

impl PartHost for NoHost {
    fn sessions(&self) -> Vec<Session> {
        Vec::new()
    }
    fn activity(&self, _id: &str) -> crate::wasm_plugins::Activity {
        (None, None)
    }
    fn worktrees(&self) -> Vec<gasho_wasm_host::core::Worktree> {
        Vec::new()
    }
    fn folders(&self) -> Vec<String> {
        Vec::new()
    }
    fn program(&self, name: &str) -> String {
        name.into()
    }
    fn command(&self, _m: Value) -> BoxFuture<'static, CommandResult> {
        Box::pin(async { serde_json::from_value(json!({"ok": false})).unwrap() })
    }
    fn launch(&self, _options: gasho_wasm_host::core::LaunchOptions) -> BoxFuture<'static, CommandResult> {
        self.command(Value::Null)
    }
    fn remove_unused(
        &self,
        _options: crate::daemon::plugin_work::RemoveUnused,
    ) -> BoxFuture<'static, Result<CommandResult, String>> {
        let r = self.command(Value::Null);
        Box::pin(async { Ok(r.await) })
    }
}

struct Probe {
    runner: Arc<PluginRunner>,
    sent: mpsc::UnboundedReceiver<DaemonToHub>,
    dir: tempfile::TempDir,
}

/// A runner whose components cannot be got (OFFLINE).
fn probe(enabled: bool) -> Probe {
    let dir = tempfile::tempdir().unwrap();
    let (tx, sent) = mpsc::unbounded_channel();
    let github = Arc::new(GitHubProxy::new("gh".into()));
    let wasm = WasmPlugins::new(WasmOptions {
        cache_dir: dir.path().join("cache/_components"),
        data_dir: dir.path().join("data"),
        machine: crate::wasm_plugins::Machine {
            id: "m".into(),
            name: "host".into(),
        },
        send: Arc::new(|_| {}),
        fetch: Arc::new(|_, _| Box::pin(async { Err(OFFLINE.to_string()) })),
        host: Arc::new(NoHost),
        attachments: Attachments::new(github.clone()),
        assets: Assets::new(dir.path().join("cache/_images")),
        github,
        changed: Arc::new(|| {}),
    });
    let runner = PluginRunner::new(PluginOptions {
        send: Arc::new(move |m| {
            let _ = tx.send(m);
        }),
        session: Arc::new(|_| Box::pin(async { None })),
        enabled,
        wasm,
    });
    Probe { runner, sent, dir }
}

/// A plugin with daemon.js alone, as a Gasho server of plugin API 1 tells it.
fn old(id: &str) -> DaemonPluginEntry {
    DaemonPluginEntry {
        hash: HASH.into(),
        id: id.into(),
        run: true,
        session_stop: Some(true),
        settings: Default::default(),
        shared: Default::default(),
        wasm: None,
    }
}

/// One with a daemon component for the plugin API `api` too.
fn with_component(id: &str, api: &str) -> DaemonPluginEntry {
    DaemonPluginEntry {
        wasm: Some(DaemonPluginWasm {
            api: api.into(),
            commands: None,
            components: vec![PluginComponent {
                part: PluginPartKind::Daemon,
                sha256: "a".repeat(64),
                size: 10_i64.into(),
            }],
            permissions: None,
        }),
        ..old(id)
    }
}

impl Probe {
    /// What was sent until now.
    fn said(&mut self) -> Vec<Value> {
        std::iter::from_fn(|| self.sent.try_recv().ok())
            .map(|m| serde_json::to_value(m).unwrap())
            .collect()
    }

    /// plugin.status, as it is now.
    fn status(&mut self) -> Value {
        self.said();
        self.runner.status(true);
        self.said().pop().unwrap()
    }

    /// The error of a call of `plugin`.
    async fn refused(&mut self, plugin: &str) -> Value {
        self.said();
        self.runner
            .request("r1".into(), plugin.into(), None, "m".into(), None, 0, false, "app")
            .await;
        let said = self.said();
        assert_eq!(said.len(), 1, "{said:?}");
        assert_eq!(
            (&said[0]["type"], &said[0]["requestId"], said[0].get("result")),
            (&json!("plugin.response"), &json!("r1"), None)
        );
        said[0]["error"].clone()
    }
}

// 1, 2: whatever Node.js this machine has or has not, which nothing here looks for.
#[tokio::test]
async fn a_plugin_with_daemon_js_alone_is_failed_with_why_and_nothing_is_asked_of_the_gasho_server_for_it() {
    let mut p = probe(true);
    p.runner.update(vec![old("probe")]);
    let failed = json!({"id": "probe", "state": "failed", "error": OLD_PLUGIN});
    let said = p.said();
    assert_eq!(said.len(), 1, "{said:?}");
    assert_eq!(
        (&said[0]["type"], &said[0]["plugins"]),
        (&json!("plugin.status"), &json!([failed]))
    );
    // Also once connected again, and told the same again.
    p.runner.update(vec![old("probe")]);
    assert_eq!(p.said(), Vec::<Value>::new());
    assert_eq!(p.status()["plugins"], json!([failed]));

    let from = Instant::now();
    assert_eq!(p.refused("probe").await, OLD_PLUGIN);
    assert!(from.elapsed() < Duration::from_secs(1));
    // Its data is not touched, nor made.
    assert!(!p.dir.path().join("data/probe").exists());
    assert!(!p.dir.path().join("cache/probe").exists());

    // Neither turned off nor gone has it anything to say.
    let off = DaemonPluginEntry {
        run: false,
        ..old("probe")
    };
    p.runner.update(vec![off]);
    assert_eq!(p.status()["plugins"], json!([{"id": "probe", "state": "off"}]));
    assert_eq!(p.refused("probe").await, NOT_RUNNING);
    p.runner.update(vec![]);
    assert_eq!(p.status()["plugins"], json!([]));
    assert_eq!(p.refused("probe").await, NOT_RUNNING);
}

// 4: as before, the component is what runs where there is one (here it cannot be got).
#[tokio::test]
async fn a_plugin_with_daemon_js_and_a_component_runs_the_component() {
    let mut p = probe(true);
    p.runner.update(vec![with_component("probe", "2.0"), old("old")]);
    let wasm = p.runner.opts.wasm.clone();
    until(|| {
        wasm.status()
            .first()
            .is_some_and(|s| s.error.as_deref() == Some(OFFLINE))
    })
    .await;
    let st = p.status();
    assert_eq!(st["wasmApi"], gasho_wasm_host::API);
    let of = |id: &str| {
        let plugins = st["plugins"].as_array().unwrap();
        plugins.iter().find(|p| p["id"] == id).cloned().unwrap()
    };
    assert_eq!(st["plugins"].as_array().unwrap().len(), 2, "{st}");
    assert_eq!(of("probe")["sha256"], "a".repeat(64));
    assert_eq!(of("probe")["error"], OFFLINE);
    assert_eq!(of("old")["error"], OLD_PLUGIN);

    // The version before is what the person goes back to: it has daemon.js alone.
    p.runner.update(vec![old("probe")]);
    assert!(wasm.status().is_empty());
    assert_eq!(
        p.status()["plugins"],
        json!([{"id": "probe", "state": "failed", "error": OLD_PLUGIN}])
    );
}

// A component of a plugin API 2 this gasho-daemon does not serve is not run: it is gasho-daemon that is old then.
#[tokio::test]
async fn a_component_for_a_newer_plugin_api_is_failed_with_why() {
    let mut p = probe(true);
    p.runner.update(vec![with_component("probe", "2.99")]);
    let why = p.status()["plugins"][0]["error"].clone();
    assert_eq!(p.status()["plugins"][0]["state"], "failed");
    assert!(why.as_str().unwrap().contains("2.99"), "{why}");
    assert_eq!(p.refused("probe").await, why);
    // However long what the Gasho server names is.
    p.runner.update(vec![with_component("probe", &"9".repeat(5000))]);
    let why = p.status()["plugins"][0]["error"].clone();
    assert_eq!(
        why.as_str().unwrap().chars().count(),
        gasho_wasm_host::errors::MAX_ERROR
    );
}

#[tokio::test]
async fn turned_off_by_gasho_plugins_none() {
    let mut p = probe(false);
    p.runner.update(vec![old("probe"), with_component("other", "2.0")]);
    let st = p.status();
    assert_eq!(
        st["plugins"],
        json!([{"id": "probe", "state": "off"}, {"id": "other", "state": "off"}])
    );
    assert_eq!(st["wasmApi"], Value::Null, "{st}");
    assert!(p.runner.opts.wasm.status().is_empty());
    assert_eq!(p.refused("probe").await, NOT_HERE);
}

// What a Gasho server before 4rtofl/Gasho.Hub#408 may still send is left alone: the connection goes on.
#[test]
fn the_code_of_a_daemon_js_is_a_message_not_known() {
    let m = r#"{"type":"plugin.code","plugin":"probe","hash":"0123456789abcdef","code":"x"}"#;
    assert_eq!(
        serde_json::from_str::<gasho_protocol::HubToDaemon>(m).unwrap(),
        gasho_protocol::HubToDaemon::Unrecognized
    );
}

/// The files and folders below `dir`, each with its path from there.
fn tree(dir: &Path) -> Vec<String> {
    fn walk(at: &Path, base: &Path, out: &mut Vec<String>) {
        for e in std::fs::read_dir(at).unwrap().flatten() {
            let path = e.path().strip_prefix(base).unwrap().to_string_lossy().into_owned();
            out.push(path.replace('\\', "/"));
            if e.file_type().unwrap().is_dir() {
                walk(&e.path(), base, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

fn write(file: &Path) {
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, "x").unwrap();
}

// 5
#[test]
fn the_code_of_daemon_js_kept_before_is_removed_and_nothing_else_is() {
    let dir = tempfile::tempdir().unwrap();
    let cache = dir.path().join("cache");
    let sha = "b".repeat(64);
    for f in [
        "github-review/0123456789abcdef/daemon.mjs",
        "github-review/fedcba9876543210/daemon.mjs",
        // One that was being written when gasho-daemon ended.
        "github-review/fedcba9876543210/daemon.mjs.42.tmp",
    ] {
        write(&cache.join(f));
    }
    let kept = [
        format!("_components/{sha}.wasm"),
        format!("_components/compiled/x/{sha}.cwasm"),
        // Of the form of a version, below a folder that is no plugin's.
        "_images/0123456789abcdef/a.png".into(),
        "Upper/0123456789abcdef/daemon.mjs".into(),
        // Not of the form of a version (none is another's name in capitals: macOS takes the two as one).
        "kanban/0123/daemon.mjs".into(),
        "kanban/FEDCBA9876543210/daemon.mjs".into(),
        "kanban/notes.txt".into(),
        // A file of that name.
        "word-meaning/0123456789abcdef".into(),
        "notes".into(),
    ];
    for f in &kept {
        write(&cache.join(f));
    }
    write(&cache.join("kanban/0123456789abcdef/daemon.mjs"));
    let data = dir.path().join("plugin-data");
    write(&data.join("github-review/0123456789abcdef/kept.json"));

    let before = tree(&cache);
    remove_old_code(&cache);
    let gone: Vec<String> = {
        let after = tree(&cache);
        before.into_iter().filter(|f| !after.contains(f)).collect()
    };
    assert_eq!(
        gone,
        [
            "github-review",
            "github-review/0123456789abcdef",
            "github-review/0123456789abcdef/daemon.mjs",
            "github-review/fedcba9876543210",
            "github-review/fedcba9876543210/daemon.mjs",
            "github-review/fedcba9876543210/daemon.mjs.42.tmp",
            "kanban/0123456789abcdef",
            "kanban/0123456789abcdef/daemon.mjs",
        ]
    );
    assert_eq!(
        tree(&data),
        [
            "github-review",
            "github-review/0123456789abcdef",
            "github-review/0123456789abcdef/kept.json"
        ]
    );
    // Again, and where there is no cache.
    let after = tree(&cache);
    remove_old_code(&cache);
    assert_eq!(tree(&cache), after);
    remove_old_code(&dir.path().join("none"));
}

// 5: where links lead is not looked at.
#[cfg(unix)]
#[test]
fn the_code_of_daemon_js_is_not_removed_where_a_link_leads() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let cache = dir.path().join("cache");
    let elsewhere = dir.path().join("elsewhere");
    write(&elsewhere.join(HASH).join("daemon.mjs"));
    write(&cache.join("kanban").join(HASH).join("daemon.mjs"));
    symlink(&elsewhere, cache.join("linked")).unwrap();
    symlink(elsewhere.join(HASH), cache.join("kanban/aaaaaaaaaaaaaaaa")).unwrap();
    std::fs::create_dir_all(cache.join("holds-a-link/bbbbbbbbbbbbbbbb")).unwrap();
    symlink(&elsewhere, cache.join("holds-a-link/bbbbbbbbbbbbbbbb/link")).unwrap();
    remove_old_code(&cache);
    assert_eq!(tree(&cache), ["kanban", "kanban/aaaaaaaaaaaaaaaa", "linked"]);
    assert!(elsewhere.join(HASH).join("daemon.mjs").exists());
}

// 5: what cannot be removed is left, and the rest is removed.
#[cfg(unix)]
#[test]
fn the_code_of_daemon_js_that_cannot_be_removed_does_not_keep_the_rest() {
    use std::os::unix::fs::PermissionsExt;
    // SAFETY: geteuid only reads who runs this. root may write anywhere.
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mode = |f: &str, mode: u32| {
        std::fs::set_permissions(dir.path().join(f), std::fs::Permissions::from_mode(mode)).unwrap();
    };
    for f in ["aa", "bb", "cc"] {
        write(&dir.path().join(f).join(HASH).join("daemon.mjs"));
    }
    mode("aa", 0o500);
    mode("bb", 0o000);
    remove_old_code(dir.path());
    mode("aa", 0o700);
    mode("bb", 0o700);
    assert!(dir.path().join("aa").join(HASH).exists());
    assert!(dir.path().join("bb").join(HASH).join("daemon.mjs").exists());
    assert!(!dir.path().join("cc").exists());
}
