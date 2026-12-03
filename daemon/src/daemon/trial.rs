// Updates of gasho-daemon from Gasho (daemon.ts's Updater, the parts of 4rtofl/Gasho.Daemon#8): what the daemon tells
// the updater (the inputs still to type, how to end) and the trial of a version an update started (serveOnTrial).
//
// A version on trial is confirmed once it has been up for TRIAL_MS after its start, and its hook server answers.
// Until then a panic, a failure to start or a start that does not end in TRIAL_START_LIMIT ends it with why
// (last-error.json), and its next start goes back to the version before (start_on_trial, which main.rs runs before
// anything else); a stop (SIGTERM, a restart of the machine) is not a failure (main.rs), and the next start tries it
// again.
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gasho_protocol::{CommandResult, DaemonUpdateInfo};
use tokio::sync::Notify;

use super::{DAEMON_VERSION, Daemon, failed};
use crate::log;
use crate::self_update::{UpdateSetup, Updater, UpdaterOptions, node_of, repo_info, trial_ms_of};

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

    /// What `gasho-daemon update` reads on the control socket (daemon.status): the running version, where its versions
    /// are, and its update as the Gasho server is told of it.
    pub(crate) fn control_status(&self) -> serde_json::Value {
        let home = self.updater.get().map(|u| u.layout().root.clone());
        serde_json::json!({
            "ok": true,
            "version": DAEMON_VERSION,
            "home": home,
            "update": self.update_info(),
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
    }

    /// Before the daemon starts: on trial, a panic or a start that takes too long ends it with why. Not on trial, the
    /// folders of versions no longer used are removed a while later.
    pub(super) fn begin_trial(self: &Arc<Self>) -> Option<OnTrial> {
        let u = self.updater.get()?.clone();
        if !u.on_trial() {
            tokio::spawn(async move {
                tokio::time::sleep(PRUNE_VERSIONS).await;
                u.prune().await;
            });
            return None;
        }
        let failing = Arc::new(Failing {
            done: AtomicBool::new(false),
            armed: AtomicBool::new(true),
            why: Mutex::new(None),
            notify: Notify::new(),
        });
        let previous = std::panic::take_hook();
        let on_panic = failing.clone();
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
        let d = self.clone();
        let f = failing.clone();
        tokio::spawn(async move {
            f.notify.notified().await;
            let why = f.why.lock().unwrap().clone().unwrap_or_default();
            u.record_failure(&why);
            eprintln!(
                "{} [gasho-daemon] stopped on trial: {why}",
                crate::util::iso_time(crate::util::now_ms())
            );
            d.quit(1).await;
        });
        let f = failing.clone();
        let limit = tokio::spawn(async move {
            tokio::time::sleep(TRIAL_START_LIMIT).await;
            f.fail(format!(
                "起動が{}分のうちに終わりませんでした。",
                TRIAL_START_LIMIT.as_secs() / 60
            ));
        })
        .abort_handle();
        let ms = self.updater.get().map_or(0, |u| u.trial_ms());
        log!(
            "on trial: confirmed {} s after it has started, if all is well",
            (ms as f64 / 1000.0).round()
        );
        Some(OnTrial { failing, limit })
    }

    /// The daemon has started: on trial, it is confirmed once it has been up for a while and its hook server answers.
    pub(super) fn trial_started(self: &Arc<Self>, trial: Option<OnTrial>) {
        let Some(OnTrial { failing, limit }) = trial else {
            return;
        };
        limit.abort();
        let Some(u) = self.updater.get().cloned() else { return };
        let port = self.cfg.hook_port;
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(u.trial_ms().max(0) as u64)).await;
            if let Some(problem) = trial_problem(port).await {
                return failing.fail(problem);
            }
            failing.armed.store(false, Ordering::SeqCst);
            u.confirm().await;
        });
    }
}

/// What keeps this version on trial from being confirmed: its hook server does not answer (any answer counts).
async fn trial_problem(port: u16) -> Option<String> {
    let asked = tokio::task::spawn_blocking(move || {
        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(10)))
            .build()
            .new_agent();
        agent.get(&format!("http://127.0.0.1:{port}/")).call().map(|_| ())
    })
    .await;
    match asked {
        Ok(Ok(())) => None,
        Ok(Err(e)) => Some(format!("hooks の待ち受け（127.0.0.1:{port}）が答えませんでした：{e}")),
        Err(e) => Some(format!("hooks の待ち受け（127.0.0.1:{port}）が答えませんでした：{e}")),
    }
}

#[cfg(test)]
mod tests {
    use gasho_protocol::HubToDaemon;
    use serde_json::Value;

    use super::*;
    use crate::config::DaemonConfig;
    use crate::install::{Install, layout_in};
    use crate::launch::Launched;
    use crate::terminal::{SessionTerminals, Terminals, Zellij};

    fn make(dir: &std::path::Path) -> (Arc<Daemon>, tokio::sync::mpsc::UnboundedReceiver<String>) {
        let cfg = DaemonConfig {
            hub_url: "ws://127.0.0.1:1".into(),
            machine_id: "m".into(),
            token: "t".into(),
            hook_port: 0,
            hook_secret: None,
            claude_dir: dir.join("claude-dir"),
            claude_bin: "claude".into(),
            codex_bin: "codex".into(),
            poll_interval_ms: 60_000,
            state_dir: dir.to_path_buf(),
            plugin_data_dir: dir.join("plugin-data"),
            plugin_cache_dir: dir.join("plugin-cache"),
            run_plugins: false,
            gh_bin: "gh".into(),
            attachments_dir: dir.join("attachments"),
            claude_tmp_dir: dir.join("claude-tmp"),
            hibernate_after_ms: None,
        };
        let env = indexmap::IndexMap::new();
        let terminals = SessionTerminals::new(
            Terminals::new(dir, env.clone(), "/x/host".into(), false),
            Zellij::new(&env),
        );
        let launched = Launched::new(Arc::new(terminals), dir.join("managed.json"), "/x/host".into(), None);
        let (hub, sent) = crate::hub_client::connected();
        (Daemon::new(cfg, launched, hub), sent)
    }

    fn last_of(sent: &mut tokio::sync::mpsc::UnboundedReceiver<String>, kind: &str) -> Value {
        let mut last = Value::Null;
        while let Ok(m) = sent.try_recv() {
            let v: Value = serde_json::from_str(&m).unwrap();
            if v["type"] == kind {
                last = v;
            }
        }
        last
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
        let started = d
            .on_control(serde_json::json!({ "op": "daemon.update", "version": DAEMON_VERSION }))
            .await;
        assert_eq!(started["ok"], false);
        assert_eq!(started["error"], format!("すでに {DAEMON_VERSION} で動いています。"));
    }
}
