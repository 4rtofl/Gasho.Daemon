// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Updates of gasho-daemon from Gasho (daemon.ts's Updater, the parts of 4rtofl/Gasho.Daemon#8): what the daemon tells
// the updater (the inputs still to type, how to end) and the trial of a version an update started (serveOnTrial).
//
// A version on trial is confirmed once it has been up for TRIAL_MS after its start, and its hook server answers.
// Until then a panic, a failure to start or a start that does not end in TRIAL_START_LIMIT ends it with why
// (last-error.json), and its next start goes back to the version before (start_on_trial, which main.rs runs before
// anything else); a stop (SIGTERM, a restart of the machine) is not a failure (main.rs), and the next start tries it
// again.
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gasho_protocol::{CommandResult, DaemonUpdateInfo};
use tokio::sync::Notify;

use super::{DAEMON_VERSION, Daemon, failed};
use crate::log;
use crate::self_update::{UpdateSetup, Updater, UpdaterOptions, node_of, repo_info, trial_ms_of};
use crate::util::panic_reason;

/// The file in the state folder where an older gasho-daemon kept the release channel the Gasho server said last.
/// There is no channel now (4rtofl/Gasho.Daemon#343): it is removed, unread.
pub(crate) const OLD_CHANNEL_FILE: &str = "release-channel";

/// Removes what an older gasho-daemon kept of the release channel.
pub(crate) fn forget_channel(state_dir: &std::path::Path) {
    for file in [OLD_CHANNEL_FILE.to_string(), format!("{OLD_CHANNEL_FILE}.tmp")] {
        match std::fs::remove_file(state_dir.join(&file)) {
            Ok(()) => log!("removed {file}: there is no release channel now"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => log!("could not remove {file}: {e}"),
        }
    }
}

/// How long after starting the folders of versions no longer used are removed (see Updater::prune).
const PRUNE_VERSIONS: Duration = Duration::from_secs(2 * 60);
/// How long a version on trial may take to start: past it, the start is taken to hang.
const TRIAL_START_LIMIT: Duration = Duration::from_secs(5 * 60);
/// How long an update waits for the inputs still to be typed, before it gives up.
const WAIT_INPUTS: Duration = Duration::from_secs(5 * 60);
const WAIT_POLL: Duration = Duration::from_secs(1);

/// A version on trial that is failing: the first reason ends it.
pub(crate) struct Failing {
    done: AtomicBool,
    /// Until it is confirmed: a panic after that is no reason to go back.
    armed: AtomicBool,
    why: Mutex<Option<String>>,
    notify: Notify,
}

impl Failing {
    fn fail(&self, why: String) {
        if !self.armed.load(Ordering::SeqCst) || self.done.swap(true, Ordering::SeqCst) {
            return;
        }
        *self.why.lock().unwrap() = Some(why);
        self.notify.notify_one();
    }
}

/// The trial under way, from begin_trial to trial_started.
pub(crate) struct OnTrial {
    failing: Arc<Failing>,
    limit: tokio::task::AbortHandle,
}

/// What a panic says (its message, as an exception's).
fn panic_message(info: &std::panic::PanicHookInfo) -> String {
    let payload = info.payload();
    payload
        .downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| info.to_string())
}

impl Daemon {
    /// Makes the updater, with how this gasho-daemon was installed and runs, and reads its state (Updater.load).
    pub(super) fn start_updates(self: &Arc<Self>, setup: UpdateSetup) {
        let node = node_of();
        let me = Arc::downgrade(self);
        let (waiting, changed, exit) = (me.clone(), me.clone(), me);
        let updater = Updater::new(UpdaterOptions {
            setup,
            version: DAEMON_VERSION.into(),
            node,
            releases: crate::install::releases_base(),
            waiting: Box::new(move || waiting.upgrade().map_or(0, |d| d.inputs_to_type())),
            changed: Box::new(move || {
                if let Some(d) = changed.upgrade() {
                    d.emit_capabilities();
                }
            }),
            exit: Box::new(move |code| {
                if let Some(d) = exit.upgrade() {
                    tokio::spawn(async move { d.quit(code).await });
                }
            }),
            trial_ms: trial_ms_of(std::env::var("GASHO_DAEMON_PROBATION_MS").ok().as_deref()),
            wait: WAIT_INPUTS,
            poll: WAIT_POLL,
            now: Box::new(crate::util::now_ms),
        });
        updater.load();
        let _ = self.updater.set(updater);
    }

    /// What the Gasho server is told of updates: as from a clone without the updater.
    pub(super) fn update_info(&self) -> DaemonUpdateInfo {
        self.updater.get().map_or_else(repo_info, |u| u.info())
    }

    /// What `gasho-daemon update` and `session launch` read on the control socket (daemon.status): the running version,
    /// where its versions are, its update as the Gasho server is told of it, the options of session.launch it knows, and
    /// (for doctor) where it could not listen for the hooks.
    pub(crate) fn control_status(&self) -> serde_json::Value {
        let home = self.updater.get().map(|u| u.layout().root.clone());
        let hooks = self.hooks_failed.get();
        serde_json::json!({
            "ok": true,
            "version": DAEMON_VERSION,
            "home": home,
            "update": self.update_info(),
            "launchOptions": crate::control::LAUNCH_OPTIONS,
            "hookSocketError": hooks.and_then(|h| h.socket.as_deref()),
            "hookPortError": hooks.and_then(|h| h.port.as_deref()),
        })
    }

    /// daemon.update: begins an update to `version`.
    pub(crate) fn start_update(&self, version: &str) -> CommandResult {
        match self.updater.get() {
            Some(u) => u.start(version),
            None => failed(repo_info().reason.as_deref().unwrap_or_default()),
        }
    }

    /// Inputs still to be typed into sessions, the one being typed included: they are not kept over a restart.
    pub(crate) fn inputs_to_type(&self) -> usize {
        let mut n = self.launched.flushing.lock().unwrap().len();
        let managed = self.launched.managed.lock().unwrap();
        for m in managed.all() {
            // A hibernated session's inputs are saved with it, unless it is coming back and they are about to be typed.
            if m.hibernated.is_some() && !self.is_waking(&m.session_id) {
                continue;
            }
            n += managed.pending_inputs(&m.session_id);
        }
        drop(managed);
        n + self.codex.waiting_inputs()
            + self.antigravity.waiting_inputs()
            + self.qwen.waiting_inputs()
            + self.codex_acp.waiting_inputs()
    }

    /// Before the daemon starts: on trial, a panic or a start that takes too long ends it with why. Not on trial, the
    /// service's file of the form before is rewritten (Updater::settle_service), and the folders of versions no longer
    /// used are removed a while later.
    pub(super) fn begin_trial(self: &Arc<Self>) -> Option<OnTrial> {
        let u = self.updater.get()?.clone();
        if !u.on_trial() {
            u.settle_service();
            tokio::spawn(async move {
                tokio::time::sleep(PRUNE_VERSIONS).await;
                u.prune().await;
            });
            return None;
        }
        let d = self.clone();
        let trial = watch_trial(u.clone(), TRIAL_START_LIMIT, move |why| {
            crate::log_error!("stopped on trial: {}", panic_reason(&why));
            tokio::spawn(async move { d.quit(1).await });
        });
        let previous = std::panic::take_hook();
        let on_panic = trial.failing.clone();
        let records = u.clone();
        std::panic::set_hook(Box::new(move |info| {
            previous(info);
            let why = panic_message(info);
            // Here, at once: the release build aborts on a panic (panic = "abort"), before any task could write it.
            if on_panic.armed.load(Ordering::SeqCst) && !on_panic.done.load(Ordering::SeqCst) {
                records.record_failure(&why);
            }
            on_panic.fail(why);
        }));
        log!(
            "on trial: confirmed {} s after it has started, if all is well",
            (u.trial_ms() as f64 / 1000.0).round()
        );
        Some(trial)
    }

    /// The daemon has started: on trial, it is confirmed once it has been up for a while and its hook server answers.
    pub(super) fn trial_started(self: &Arc<Self>, trial: Option<OnTrial>) {
        if let (Some(trial), Some(u)) = (trial, self.updater.get().cloned()) {
            trial.started(u, self.hook_socket());
        }
    }

    /// The daemon could not start: on trial, why goes to last-error.json, for the version before to show once this one
    /// has gone back. Returns how gasho-daemon ends.
    pub(super) fn failed_to_start(&self, why: &str) -> i32 {
        if let Some(u) = self.updater.get() {
            u.record_failure(why);
        }
        1
    }
}

/// Watches the start of a version on trial: the first reason it fails for (a panic, a hook server that does not answer
/// after the trial, a start that does not end in `limit`) goes to last-error.json, and `end` is given it (gasho-daemon
/// ends).
pub(crate) fn watch_trial(u: Arc<Updater>, limit: Duration, end: impl FnOnce(String) + Send + 'static) -> OnTrial {
    let failing = Arc::new(Failing {
        done: AtomicBool::new(false),
        armed: AtomicBool::new(true),
        why: Mutex::new(None),
        notify: Notify::new(),
    });
    let f = failing.clone();
    tokio::spawn(async move {
        f.notify.notified().await;
        let why = f.why.lock().unwrap().clone().unwrap_or_default();
        u.record_failure(&why);
        end(why);
    });
    let f = failing.clone();
    let limit = tokio::spawn(async move {
        tokio::time::sleep(limit).await;
        f.fail(format!("起動が{}分のうちに終わりませんでした。", limit.as_secs() / 60));
    })
    .abort_handle();
    OnTrial { failing, limit }
}

impl OnTrial {
    /// The start has ended: the version is confirmed once it has been up for the trial and its hook server on `socket`
    /// answers, else it fails for that.
    pub(crate) fn started(self, u: Arc<Updater>, socket: PathBuf) {
        let OnTrial { failing, limit } = self;
        limit.abort();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(u.trial_ms().max(0) as u64)).await;
            if let Some(problem) = trial_problem(socket).await {
                return failing.fail(problem);
            }
            failing.armed.store(false, Ordering::SeqCst);
            u.confirm().await;
        });
    }
}

/// What keeps this version on trial from being confirmed: its hook server does not answer on its socket (any answer
/// counts). Not asked on the port, where another program may answer.
async fn trial_problem(socket: PathBuf) -> Option<String> {
    let limit = Duration::from_secs(10);
    let asked = {
        let socket = socket.clone();
        tokio::task::spawn_blocking(move || crate::hooks::request(&socket, "GET /", b"", None, Some(limit)))
    };
    let why = match tokio::time::timeout(limit, asked).await {
        Ok(Ok(Ok(_))) => return None,
        Ok(Ok(Err(e))) => e.to_string(),
        Ok(Err(e)) => e.to_string(),
        Err(e) => e.to_string(),
    };
    Some(format!(
        "hooks の待ち受け（{}）が答えませんでした：{why}",
        socket.display()
    ))
}

#[cfg(test)]
pub(super) mod tests {
    use std::path::Path;

    use gasho_protocol::HubToDaemon;
    use serde_json::{Value, json};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

    use super::*;
    use crate::config::DaemonConfig;
    use crate::install::{Install, Layout, binary_in, layout_in, version_dir};
    use crate::launch::Launched;
    use crate::self_update::{TRIAL_MS, begin_trial, current_version, start_on_trial, switch_to};
    use crate::terminal::{SessionTerminals, Terminals, Zellij};

    pub(in crate::daemon) fn make(
        dir: &std::path::Path,
    ) -> (Arc<Daemon>, tokio::sync::mpsc::UnboundedReceiver<String>) {
        make_with(dir, |_| {})
    }

    /// `make`, with what `change` changes of its configuration.
    pub(in crate::daemon) fn make_with(
        dir: &std::path::Path,
        change: impl FnOnce(&mut DaemonConfig),
    ) -> (Arc<Daemon>, tokio::sync::mpsc::UnboundedReceiver<String>) {
        let mut cfg = DaemonConfig {
            hub_url: "ws://127.0.0.1:1".into(),
            server: None,
            machine_id: "m".into(),
            token: "t".into(),
            direct: false,
            hook_port: 0,
            hook_secret: None,
            claude_dir: dir.join("claude-dir"),
            claude_bin: "claude".into(),
            codex_bin: "codex".into(),
            agy_bin: "/nonexistent/gasho-test-agy".into(),
            qwen_bin: "/nonexistent/gasho-test-qwen".into(),
            codex_acp_bin: "/nonexistent/gasho-test-codex-acp".into(),
            agy_hooks_file: dir.join("agy-hooks.json"),
            agy_home: dir.join("agy-home"),
            codex_home: None,
            accounts_dir: None,
            automations_dir: None,
            reactions_dir: dir.join("data").join("reactions"),
            poll_interval_ms: 60_000,
            state_dir: dir.to_path_buf(),
            plugin_data_dir: dir.join("plugin-data"),
            plugin_cache_dir: dir.join("plugin-cache"),
            run_plugins: false,
            gh_bin: "gh".into(),
            attachments_dir: dir.join("attachments"),
            claude_tmp_dir: dir.join("claude-tmp"),
            hibernate_after_ms: None,
            mock_home: None,
        };
        change(&mut cfg);
        let env = indexmap::IndexMap::new();
        let terminals = SessionTerminals::new(
            Terminals::new(dir, env.clone(), "/x/host".into(), false),
            Zellij::new(&env),
        );
        let launched = Launched::new(Arc::new(terminals), dir.join("managed.json"), "/x/host".into(), None);
        let (hub, sent) = crate::hub_client::connected();
        (Daemon::new(cfg, launched, hub), sent)
    }

    pub(in crate::daemon) fn last_of(sent: &mut tokio::sync::mpsc::UnboundedReceiver<String>, kind: &str) -> Value {
        let mut last = Value::Null;
        while let Ok(m) = sent.try_recv() {
            let v: Value = serde_json::from_str(&m).unwrap();
            if v["type"] == kind {
                last = v;
            }
        }
        last
    }

    // 4rtofl/Gasho.Daemon#343: no Beta feature. gasho-daemon says none it knows, what was Beta is there for all, and a
    // `beta` an older Gasho server sends changes nothing.
    #[tokio::test]
    async fn gasho_daemon_says_no_beta_feature_and_what_was_beta_is_there_for_all() {
        let dir = tempfile::tempdir().unwrap();
        let (d, mut sent) = make(dir.path());
        d.emit_capabilities();
        let capabilities = last_of(&mut sent, "capabilities");
        assert!(capabilities.get("betaFeatures").is_none(), "{capabilities}");
        for can in [
            "canPickAccount",
            "canPickCodexAccount",
            "canReadAccountUsage",
            "canPinSessions",
            "canScheduleMessages",
            "canSwitchAccount",
            "canManageAntigravityAccounts",
            "canAddApiAccount",
            "canPickAntigravityAccount",
            "canSenju",
            "canReadGitHubRefs",
            "canResolveGitHubRefs",
            "canReactions",
        ] {
            assert_eq!(capabilities[can], serde_json::json!(true), "{can}");
        }

        let beta: HubToDaemon = serde_json::from_str(r#"{"type":"beta","enabled":["scheduled-messages"]}"#).unwrap();
        assert!(matches!(beta, HubToDaemon::Unrecognized), "{beta:?}");
        d.on_hub_message(beta);
        d.on_ready();
        let again = last_of(&mut sent, "capabilities");
        assert!(again.get("betaFeatures").is_none(), "{again}");
        assert_eq!(again["canScheduleMessages"], serde_json::json!(true));
    }

    // 4rtofl/Gasho.Epic#1159: the models Claude Code offers the default account are told once read, with no Beta
    // feature to enable, and not while none could be read.
    #[tokio::test]
    async fn the_models_the_default_account_offers_are_told_once_read_and_not_while_none_could_be() {
        let dir = tempfile::tempdir().unwrap();
        let (d, mut sent) = make(dir.path());
        // None read yet: not told, and the five of the /model picker go on as before.
        d.emit_capabilities();
        assert!(last_of(&mut sent, "capabilities").get("modelCatalog").is_none());
        let catalog = crate::model_catalog::tests::catalog_2_1_353();
        d.accounts
            .set_catalog_for_tests(crate::accounts::HOME, Some(catalog.clone()));
        d.emit_capabilities();
        let told = last_of(&mut sent, "capabilities");
        assert!(told.get("betaFeatures").is_none(), "{told}");
        assert_eq!(told["modelCatalog"], serde_json::to_value(&catalog).unwrap());
        let mythos = told["modelCatalog"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["value"] == "claude-mythos-5-2")
            .unwrap()
            .clone();
        assert_eq!(
            mythos,
            serde_json::json!({
                "value": "claude-mythos-5-2",
                "resolvedModel": "claude-mythos-5-2",
                "displayName": "Mythos 5.2",
                "overflow": true,
                "effortLevels": ["low", "medium", "high", "xhigh", "max"],
                "fast": true,
            })
        );
        // Read none (it could not be): not told, and the five of the /model picker go on as before.
        d.accounts.set_catalog_for_tests(crate::accounts::HOME, None);
        d.emit_capabilities();
        assert!(last_of(&mut sent, "capabilities").get("modelCatalog").is_none());
    }

    // 4rtofl/Gasho.Daemon#499: an app sends a model of Codex's, Antigravity's or Qwen Code's only to a gasho-daemon that
    // says it takes one.
    #[tokio::test]
    async fn the_gasho_server_is_told_that_a_launch_takes_a_model_of_every_agent() {
        let dir = tempfile::tempdir().unwrap();
        let (d, mut sent) = make(dir.path());
        d.emit_capabilities();
        assert_eq!(last_of(&mut sent, "capabilities")["canLaunchAgentModel"], true);
    }

    // 4rtofl/Gasho.Daemon#500: `orchestration` of session.launch is sent only to a gasho-daemon that says it takes it, and
    // no session is given the orchestration tools by itself.
    #[tokio::test]
    async fn the_gasho_server_is_told_that_a_launch_takes_orchestration_and_no_session_has_it_by_itself() {
        let dir = tempfile::tempdir().unwrap();
        let (d, mut sent) = make(dir.path());
        d.emit_capabilities();
        assert_eq!(last_of(&mut sent, "capabilities")["canLaunchOrchestration"], true);
        assert!(!d.mcp_tools().orchestration);
    }

    // 4rtofl/Gasho.Daemon#507: the screen shows them as what the person can change, and goes back to.
    #[tokio::test]
    async fn the_gasho_server_is_told_the_models_and_the_roles_gasho_has_whatever_the_person_changed() {
        let dir = tempfile::tempdir().unwrap();
        let (d, mut sent) = make(dir.path());
        let settings = serde_json::json!({ "roles": [{ "name": "実装", "candidates": [] }, { "name": "翻訳", "candidates": [] }] });
        let m = serde_json::json!({ "type": "orchestration.settings", "settings": settings });
        d.on_hub_message(serde_json::from_value(m).unwrap());
        d.emit_capabilities();
        let own = last_of(&mut sent, "capabilities")["orchestrationDefaults"].clone();
        let roles = own["roles"].as_array().unwrap();
        let names: Vec<&str> = roles.iter().map(|r| r["name"].as_str().unwrap()).collect();
        assert_eq!(
            names,
            [
                "コード調査",
                "設計",
                "設計レビュー",
                "実装",
                "コードレビュー",
                "UI・フロントエンド",
                "軽量作業"
            ]
        );
        assert_eq!(
            roles[3]["recommended"],
            serde_json::json!({ "effort": "medium", "hard": "xhigh" })
        );
        // 4rtofl/Gasho.Daemon#655
        assert_eq!(
            own["commander"],
            serde_json::json!({ "agent": "antigravity", "model": "gemini-4-neon" })
        );
        // 4rtofl/Gasho.Daemon#511: also how the screen tells that gasho-daemon goes by the usage limits.
        assert_eq!(own["limits"], serde_json::json!({ "worker": 90, "commander": 95 }));
        let models = own["models"].as_array().unwrap();
        for r in roles {
            let candidates = r["candidates"].as_array().unwrap();
            assert!(!candidates.is_empty(), "{r}");
            for c in candidates {
                let known = models
                    .iter()
                    .find(|m| m["agent"] == c["agent"] && m["model"] == c["model"]);
                let known = known.unwrap_or_else(|| panic!("{c}"));
                assert!(!known["tags"].as_array().unwrap().is_empty() && known["note"].is_string());
            }
        }
    }

    // 4rtofl/Gasho.Daemon#343: the tables of a reply are not gasho-daemon's to give by itself: a session started now is
    // given them only when its start asks (session.launch's `tables`), and one that starts again keeps its own. It says
    // it takes `tables` (canLaunchTables), which an app sends only then: an older gasho-daemon refuses a launch with it.
    #[tokio::test]
    async fn the_tables_of_a_reply_are_given_only_to_a_session_whose_start_asked_for_them() {
        let dir = tempfile::tempdir().unwrap();
        let (d, mut sent) = make(dir.path());
        d.emit_capabilities();
        assert_eq!(last_of(&mut sent, "capabilities")["canLaunchTables"], true);
        let now = d.mcp_tools();
        assert!(now.visuals && !now.table);
        assert!(!now.rule().contains(crate::visuals::TABLE_RULE_TEXT));
        let asked = crate::mcp::Tools { table: true, ..now };
        assert!(asked.words().split(',').any(|w| w == "table"));
        assert!(asked.rule().contains(crate::visuals::TABLE_RULE_TEXT));
        // Started again (woken, opened again, forked): its own.
        assert!(asked.again(d.mcp_tools()).table);
        assert!(!now.again(asked).table);
    }

    // 4rtofl/Gasho.Daemon#410: the interactive cards of a reply, likewise (session.launch's `g2rusl`,
    // canLaunchG2rusl); and 「回答を簡略化」 is an input feature an app looks for before it sends it.
    #[tokio::test]
    async fn the_cards_of_a_reply_are_given_only_to_a_session_whose_start_asked_for_them() {
        let dir = tempfile::tempdir().unwrap();
        let (d, mut sent) = make(dir.path());
        d.emit_capabilities();
        let told = last_of(&mut sent, "capabilities");
        assert_eq!(told["canLaunchG2rusl"], true);
        assert!(told.to_string().contains("\"simplify\""), "{told}");
        let now = d.mcp_tools();
        assert!(!now.g2rusl && !now.rule().contains(crate::g2::RULE_TEXT));
        let asked = now.asked(&crate::mcp::StartOptions {
            g2rusl: true,
            ..Default::default()
        });
        assert!(asked.rule().contains(crate::g2::RULE_TEXT));
        assert!(asked.again(d.mcp_tools()).g2rusl);
        assert!(!now.again(asked).g2rusl);
    }

    // 4rtofl/Gasho.Daemon#651: an app sends `gasshoMode` only where both have it.
    #[tokio::test]
    async fn the_gassho_mode_is_among_what_an_input_takes_and_what_claude_codes_sessions_do() {
        let dir = tempfile::tempdir().unwrap();
        let (d, mut sent) = make(dir.path());
        d.emit_capabilities();
        let told = last_of(&mut sent, "capabilities");
        let has = |v: &Value| v.as_array().is_some_and(|a| a.contains(&json!("gasshoMode")));
        assert!(has(&told["features"]), "{told}");
        assert!(super::super::CLAUDE_OPERATIONS.contains(&gasho_protocol::AgentOperation::GasshoMode));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_repositories_gh_can_clone_are_listed() {
        let dir = tempfile::tempdir().unwrap();
        let gh = dir.path().join("gh");
        crate::util::write_program(
            &gh,
            r#"#!/bin/sh
echo '{"data":{"viewer":{"repositories":{"pageInfo":{"hasNextPage":false},"nodes":[{"name":"r","owner":{"login":"o"}}]}}}}'
"#,
        );
        let (d, mut sent) = make(dir.path());
        let mut d = Arc::into_inner(d).expect("the only Arc of the daemon");
        d.cfg.gh_bin = gh.to_string_lossy().into_owned();
        let d = Arc::new(d);
        d.emit_capabilities();
        assert_eq!(
            last_of(&mut sent, "capabilities")["canListCloneable"],
            serde_json::json!(true)
        );

        d.on_hub_message(HubToDaemon::RepoCloneable { request_id: "r".into() });
        let on = loop {
            let m: Value = serde_json::from_str(&sent.recv().await.unwrap()).unwrap();
            if m["type"] == "command.result" && m["requestId"] == "r" {
                break m["result"].clone();
            }
        };
        assert_eq!(on["ok"], serde_json::json!(true));
        assert_eq!(on["cloneable"], serde_json::json!([{ "owner": "o", "name": "r" }]));
    }

    // 4rtofl/Gasho.Daemon#343: there is one version of gasho-daemon, always the latest; no channel is read nor kept.
    #[tokio::test]
    async fn no_release_channel_is_kept_and_the_file_an_older_version_saved_it_in_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        // An older gasho-daemon saved the channel the Gasho server said ("stable") in the state folder.
        std::fs::write(dir.path().join(OLD_CHANNEL_FILE), "stable\n").unwrap();
        let (d, _sent) = make(dir.path());
        assert!(!dir.path().join(OLD_CHANNEL_FILE).exists());
        let status = d.on_control(serde_json::json!({ "op": "daemon.status" })).await;
        assert_eq!(status["ok"], true);
        assert!(status.get("channel").is_none(), "{status}");
        // What an older Gasho server still sends is read as a message this version does not know, and nothing is
        // saved.
        let said: HubToDaemon = serde_json::from_str(r#"{"type":"release.channel","channel":"stable"}"#).unwrap();
        assert!(matches!(said, HubToDaemon::Unrecognized), "{said:?}");
        d.on_hub_message(said);
        assert!(!dir.path().join(OLD_CHANNEL_FILE).exists());
        assert!(
            d.on_control(serde_json::json!({ "op": "daemon.status" }))
                .await
                .get("channel")
                .is_none()
        );
    }

    #[tokio::test]
    async fn gasho_daemon_tells_it_opens_terminals_where_it_has_pseudo_terminals_and_refuses_one_of_no_session() {
        let dir = tempfile::tempdir().unwrap();
        let (d, mut sent) = make(dir.path());
        d.state.lock().unwrap().can_launch = true;
        d.emit_capabilities();
        assert_eq!(last_of(&mut sent, "capabilities")["canTerminal"], true);
        d.state.lock().unwrap().can_launch = false;
        d.emit_capabilities();
        assert_eq!(last_of(&mut sent, "capabilities")["canTerminal"], false);

        // Before the first refresh, a session not known yet is waited for.
        d.state.lock().unwrap().refreshed = true;
        d.on_hub_message(HubToDaemon::TerminalOpen {
            terminal: "t1".into(),
            session_id: "no-such-session".into(),
            cols: gasho_protocol::Int(80),
            rows: gasho_protocol::Int(24),
        });
        let mut opened = Value::Null;
        for _ in 0..100 {
            opened = last_of(&mut sent, "terminal.opened");
            if !opened.is_null() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(opened["terminal"], "t1");
        assert_eq!(opened["error"], "セッションが見つかりません。");

        // One closed while its session is still looked for is not opened: nothing is answered (4rtofl/Gasho.Daemon#445).
        d.on_hub_message(HubToDaemon::TerminalOpen {
            terminal: "t2".into(),
            session_id: "no-such-session".into(),
            cols: gasho_protocol::Int(80),
            rows: gasho_protocol::Int(24),
        });
        d.on_hub_message(HubToDaemon::TerminalClose { terminal: "t2".into() });
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert_eq!(last_of(&mut sent, "terminal.opened"), Value::Null);
    }

    #[tokio::test]
    async fn gasho_daemon_answers_daemon_update_and_tells_the_gasho_server_whether_it_can_be_updated() {
        let dir = tempfile::tempdir().unwrap();
        // Built from a clone (as in these tests): not updatable from Gasho.
        let (d, mut sent) = make(dir.path());
        d.emit_capabilities();
        let update = &last_of(&mut sent, "capabilities")["update"];
        assert_eq!(update["canUpdate"], false);
        assert!(update["reason"].as_str().unwrap().contains("git pull"));
        d.on_hub_message(HubToDaemon::DaemonUpdate {
            request_id: "r1".into(),
            version: "9.9.9".into(),
        });
        let result = last_of(&mut sent, "command.result");
        assert_eq!(result["requestId"], "r1");
        assert_eq!(result["result"]["ok"], false);
        assert!(result["result"]["error"].as_str().unwrap().contains("git pull"));

        // Installed by service install and run as its service: it can be.
        let (d, mut sent) = make(dir.path());
        d.start_updates(UpdateSetup {
            install: Install::Managed {
                version: DAEMON_VERSION.into(),
            },
            layout: layout_in(&dir.path().join("daemon")),
            service: true,
            service_file: None,
        });
        d.emit_capabilities();
        let update = &last_of(&mut sent, "capabilities")["update"];
        assert_eq!(update["canUpdate"], true);
        assert_eq!(update["trialMs"], 60_000);
        d.on_hub_message(HubToDaemon::DaemonUpdate {
            request_id: "r2".into(),
            version: DAEMON_VERSION.into(),
        });
        let result = last_of(&mut sent, "command.result");
        assert_eq!(
            result["result"]["error"],
            format!("すでに {DAEMON_VERSION} で動いています。")
        );
        // Nothing is waiting to be typed.
        assert_eq!(d.inputs_to_type(), 0);

        // gasho-daemon update asks the same on the control socket.
        let status = d.on_control(serde_json::json!({ "op": "daemon.status" })).await;
        assert_eq!(status["ok"], true);
        assert_eq!(status["version"], DAEMON_VERSION);
        assert_eq!(status["home"], dir.path().join("daemon").to_string_lossy().as_ref());
        assert_eq!(status["update"]["canUpdate"], true);
        // gasho-daemon session launch --effort asks it whether session.launch takes an effort level.
        assert_eq!(
            status["launchOptions"],
            serde_json::json!([
                "effort",
                "antigravity",
                "account",
                "qwen",
                "model",
                "noScreen",
                "tables",
                "g2rusl",
                "agentModel"
            ])
        );
        let started = d
            .on_control(serde_json::json!({ "op": "daemon.update", "version": DAEMON_VERSION }))
            .await;
        assert_eq!(started["ok"], false);
        assert_eq!(started["error"], format!("すでに {DAEMON_VERSION} で動いています。"));
    }

    // ---- the trial of a version an update started (self-update.test.ts) ----

    /// The version an update went from.
    const FROM: &str = "0.41.0";

    fn installed(layout: &Layout, version: &str) {
        let bin = binary_in(&version_dir(layout, version));
        std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
        crate::util::write_program(&bin, &format!("#!/bin/sh\necho {version}\n"));
    }

    /// `to`, just started as the service by an update from FROM: its start is counted (start_on_trial).
    fn on_trial(dir: &Path, to: &str) -> Layout {
        let layout = layout_in(&dir.join("daemon"));
        for v in [FROM, to] {
            installed(&layout, v);
        }
        switch_to(&layout, FROM).unwrap();
        begin_trial(&layout, FROM, to, 5).unwrap();
        assert_eq!(start_on_trial(&layout, to, &|_| {}, 6), None);
        layout
    }

    fn setup_of(layout: &Layout, version: &str) -> UpdateSetup {
        UpdateSetup {
            install: Install::Managed {
                version: version.into(),
            },
            layout: layout.clone(),
            service: true,
            service_file: None,
        }
    }

    fn updater_of(layout: &Layout, version: &str, trial_ms: i64) -> Arc<Updater> {
        let u = Updater::new(UpdaterOptions {
            setup: setup_of(layout, version),
            version: version.into(),
            node: "node".into(),
            releases: "http://127.0.0.1:9/not-used".into(),
            waiting: Box::new(|| 0),
            changed: Box::new(|| {}),
            exit: Box::new(|_| {}),
            trial_ms,
            wait: Duration::from_secs(5),
            poll: Duration::from_millis(10),
            now: Box::new(crate::util::now_ms),
        });
        u.load();
        u
    }

    /// How the watch of a trial ends gasho-daemon: here, why is only passed on.
    fn ending() -> (impl FnOnce(String) + Send + 'static, UnboundedReceiver<String>) {
        let (tx, rx) = unbounded_channel();
        (
            move |why| {
                let _ = tx.send(why);
            },
            rx,
        )
    }

    /// Why FROM, gone back to at the next start of `to`, says `to` did not start well.
    fn went_back_for(layout: &Layout, to: &str) -> Option<String> {
        assert_eq!(
            start_on_trial(layout, to, &|_| {}, crate::util::now_ms()).as_deref(),
            Some(FROM)
        );
        assert_eq!(current_version(layout).as_deref(), Some(FROM));
        updater_of(layout, FROM, TRIAL_MS).info().rolled_back?.error
    }

    /// Another program on a port of 127.0.0.1: it answers anything with 404.
    async fn answering() -> u16 {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = l.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 1024];
                    let _ = s.read(&mut buf).await;
                    let _ = s
                        .write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
                        .await;
                });
            }
        });
        port
    }

    /// `make` with its hooks on `port`.
    fn make_on(dir: &Path, port: u16) -> (Arc<Daemon>, UnboundedReceiver<String>) {
        let (d, sent) = make(dir);
        let mut d = Arc::into_inner(d).expect("the only Arc of the daemon");
        d.cfg.hook_port = port;
        (Arc::new(d), sent)
    }

    /// Whether the trial ends well, waiting for it.
    async fn confirmed(u: &Updater) -> bool {
        for _ in 0..1000 {
            if !u.on_trial() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        false
    }

    #[tokio::test]
    async fn a_version_on_trial_that_fails_to_start_ends_at_once_and_the_version_before_says_why() {
        // Another gasho-daemon has its hook socket (Daemon::run): gasho-daemon ends with 1.
        let dir = tempfile::tempdir().unwrap();
        let layout = on_trial(dir.path(), DAEMON_VERSION);
        let (d, _sent) = make(dir.path());
        d.start_updates(setup_of(&layout, DAEMON_VERSION));
        assert!(d.updater.get().unwrap().on_trial());
        let why = "another gasho-daemon answers on /state/hooks-7741.sock";
        assert_eq!(d.failed_to_start(why), 1);
        assert_eq!(went_back_for(&layout, DAEMON_VERSION).as_deref(), Some(why));

        // A failure while it starts (a panic, which begin_trial's hook gives to the watch): it ends at once, with why.
        let dir = tempfile::tempdir().unwrap();
        let layout = on_trial(dir.path(), "1.0.1");
        let (end, mut ended) = ending();
        let trial = watch_trial(updater_of(&layout, "1.0.1", TRIAL_MS), TRIAL_START_LIMIT, end);
        trial.failing.fail("repos.json を読めませんでした".into());
        // Only the first reason counts.
        trial.failing.fail("another".into());
        assert_eq!(ended.recv().await.as_deref(), Some("repos.json を読めませんでした"));
        assert_eq!(
            went_back_for(&layout, "1.0.1").as_deref(),
            Some("repos.json を読めませんでした")
        );
    }

    #[tokio::test]
    async fn a_version_on_trial_whose_start_takes_longer_than_the_trial_is_confirmed_once_it_has_been_up_for_the_trial()
    {
        let dir = tempfile::tempdir().unwrap();
        let layout = on_trial(dir.path(), "1.0.1");
        let u = updater_of(&layout, "1.0.1", 200);
        let (end, mut ended) = ending();
        let trial = watch_trial(u.clone(), TRIAL_START_LIMIT, end);
        // Past the trial, still starting (as a start that waits for terminals that do not answer): nothing ends it.
        tokio::time::sleep(Duration::from_millis(600)).await;
        assert!(ended.try_recv().is_err());
        assert!(u.on_trial());
        // Started, with its hook server answering: confirmed once it has been up for the trial.
        let (d, _sent) = make(dir.path());
        d.start_hooks().await.unwrap();
        trial.started(u.clone(), d.hook_socket());
        assert!(confirmed(&u).await);
        assert!(ended.try_recv().is_err());
        assert!(!layout.trial_file.exists());
        assert!(!layout.last_error_file.exists());
        assert_eq!(current_version(&layout).as_deref(), Some("1.0.1"));
    }

    // 4rtofl/Gasho.Epic#1682: on macOS, what gasho-daemon starts while it asks the new version for `hooks relay` can get
    // the pipe of the answer, which then does not end: the version was taken for one without it.
    #[cfg(unix)]
    #[test]
    fn as_it_ends_after_an_update_it_starts_nothing_else_while_it_asks_the_new_version_for_hooks_relay() {
        const FOLDER: &str = "GASHO_TEST_QUIT_IN";
        if let Some(dir) = std::env::var_os(FOLDER).map(std::path::PathBuf::from) {
            // The process that ends (quit).
            crate::runtime().unwrap().block_on(async {
                let layout = layout_in(&dir.join("daemon"));
                let (d, _sent) = make(&dir);
                assert!(d.updater.set(updater_of(&layout, FROM, TRIAL_MS)).is_ok());
                tokio::spawn(async move {
                    loop {
                        if dir.join("asked").exists() && !dir.join("answered").exists() {
                            std::fs::write(dir.join("beside"), "").unwrap();
                        }
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                });
                d.quit(crate::self_update::UPDATE_EXIT_CODE).await;
            });
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let layout = layout_in(&dir.path().join("daemon"));
        installed(&layout, "1.0.1");
        // It takes a while to say its usage.
        crate::util::write_program(
            &binary_in(&version_dir(&layout, "1.0.1")),
            &format!(
                "#!/bin/sh\n: >'{0}/asked'\n/bin/sleep 0.5\necho 'hooks relay' >&2\n: >'{0}/answered'\nexit 1\n",
                dir.path().display()
            ),
        );
        switch_to(&layout, "1.0.1").unwrap();
        let (_, module) = module_path!().split_once("::").unwrap();
        let name = "as_it_ends_after_an_update_it_starts_nothing_else_while_it_asks_the_new_version_for_hooks_relay";
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &format!("{module}::{name}")])
            .env(FOLDER, dir.path())
            .env("GASHO_CLAUDE_DIR", dir.path().join("claude-dir"))
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        assert_eq!(out.status.code(), Some(crate::self_update::UPDATE_EXIT_CODE), "{said}");
        assert!(dir.path().join("answered").exists(), "it asked the new version: {said}");
        assert!(!dir.path().join("beside").exists(), "something else ran meanwhile");
    }

    // 4rtofl/Gasho.Epic#1425
    #[tokio::test]
    async fn a_version_on_trial_whose_port_another_program_has_says_so_and_is_confirmed_by_its_hook_socket() {
        let dir = tempfile::tempdir().unwrap();
        let layout = on_trial(dir.path(), DAEMON_VERSION);
        let port = answering().await;
        let (d, _sent) = make_on(dir.path(), port);
        let u = updater_of(&layout, DAEMON_VERSION, 50);
        assert!(d.updater.set(u.clone()).is_ok());
        let (end, mut ended) = ending();
        let trial = watch_trial(u.clone(), TRIAL_START_LIMIT, end);
        assert_eq!(d.start_hooks().await, Ok(()));
        let status = d.on_control(json!({ "op": "daemon.status" })).await;
        assert!(status["hookPortError"].is_string(), "{status}");
        assert_eq!(status["hookSocketError"], Value::Null);
        d.trial_started(Some(trial));
        assert!(confirmed(&u).await);
        assert!(ended.try_recv().is_err());
        assert!(!layout.last_error_file.exists());
        assert_eq!(current_version(&layout).as_deref(), Some(DAEMON_VERSION));
    }

    // 4rtofl/Gasho.Epic#1425. On Windows, no path is too long for it.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_version_on_trial_without_its_hook_socket_ends_though_its_port_answers_and_the_version_before_says_why() {
        let dir = tempfile::tempdir().unwrap();
        let layout = on_trial(dir.path(), "1.0.1");
        // A state folder whose path leaves no room for a socket's.
        let state = dir.path().join("x".repeat(100));
        std::fs::create_dir(&state).unwrap();
        let (d, _sent) = make_on(&state, answering().await);
        let u = updater_of(&layout, "1.0.1", 50);
        assert!(d.updater.set(u.clone()).is_ok());
        let (end, mut ended) = ending();
        let trial = watch_trial(u.clone(), TRIAL_START_LIMIT, end);
        assert_eq!(d.start_hooks().await, Ok(()));
        let status = d.on_control(json!({ "op": "daemon.status" })).await;
        assert!(status["hookSocketError"].is_string(), "{status}");
        d.trial_started(Some(trial));
        let why = tokio::time::timeout(Duration::from_secs(10), ended.recv())
            .await
            .expect("the trial did not end")
            .unwrap();
        let said = format!("hooks の待ち受け（{}）が答えませんでした：", d.hook_socket().display());
        assert!(why.starts_with(&said), "{why}");
        assert!(u.on_trial());
        assert!(layout.trial_file.exists());
        assert_eq!(went_back_for(&layout, "1.0.1").as_deref(), Some(why.as_str()));
    }

    // 4rtofl/Gasho.Epic#1555: the version on trial has made the HTTP hooks relays; the version it goes back to has no
    // `hooks relay`.
    #[tokio::test]
    async fn the_http_hooks_a_version_on_trial_replaced_are_http_ones_again_once_it_goes_back_to_one_without_the_relay()
    {
        use crate::hooks::{HookForm, fit_hooks, http_hooks_config, installed_hook_events};
        let dir = tempfile::tempdir().unwrap();
        let layout = on_trial(dir.path(), DAEMON_VERSION);
        let port = answering().await;
        let (d, _sent) = make_on(dir.path(), port);
        let mut d = Arc::into_inner(d).expect("the only Arc of the daemon");
        d.launched.mcp_program = Some(binary_in(&layout.current));
        let d = Arc::new(d);
        let file = d.cfg.claude_dir.join("settings.json");
        std::fs::create_dir_all(&d.cfg.claude_dir).unwrap();
        let before = json!({ "model": "opus", "hooks": http_hooks_config(port, Some("s3")) });
        std::fs::write(&file, before.to_string()).unwrap();

        assert_eq!(d.start_hooks().await, Ok(()));
        let text = std::fs::read_to_string(&file).unwrap();
        assert_eq!(installed_hook_events(&text, port, HookForm::Command).len(), 9, "{text}");
        assert!(installed_hook_events(&text, port, HookForm::Http).is_empty(), "{text}");
        assert_eq!(
            crate::hooks::relay_programs(&text, port),
            [binary_in(&layout.current).to_string_lossy()]
        );

        // It ends before it is confirmed; its next start goes back, as main.rs does.
        assert_eq!(
            start_on_trial(&layout, DAEMON_VERSION, &|_| {}, 7).as_deref(),
            Some(FROM)
        );
        fit_hooks(&layout, &file, port, Some("s3"), &|_| {});
        let after: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(after, before);
    }

    #[tokio::test(start_paused = true)]
    async fn a_version_on_trial_whose_start_does_not_end_in_the_limit_ends_and_the_version_before_says_why() {
        let dir = tempfile::tempdir().unwrap();
        let layout = on_trial(dir.path(), "1.0.1");
        let (end, mut ended) = ending();
        let _trial = watch_trial(updater_of(&layout, "1.0.1", TRIAL_MS), TRIAL_START_LIMIT, end);
        tokio::time::sleep(TRIAL_START_LIMIT - Duration::from_secs(1)).await;
        assert!(ended.try_recv().is_err());
        let why = "起動が5分のうちに終わりませんでした。";
        assert_eq!(ended.recv().await.as_deref(), Some(why));
        assert_eq!(went_back_for(&layout, "1.0.1").as_deref(), Some(why));
    }
}
