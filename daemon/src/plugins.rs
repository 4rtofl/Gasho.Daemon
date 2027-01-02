// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The daemon parts of plugins on this working server. The Gasho server says which plugins to run and which version of
// each ("plugins"); their components run in gasho-daemon (wasm_plugins.rs). Calls come as "plugin.request" and are
// answered with "plugin.response". What runs is told to the Gasho server with "plugin.status", which also tells it that
// this gasho-daemon runs plugins at all.
//
// A daemon part of plugin API 1 (daemon.js, run with Node.js until 4rtofl/Gasho.Daemon#489) does not run: such a plugin
// is told as failed, with why, and its calls are answered with the same.
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::future::BoxFuture;
use gasho_protocol::{
    DaemonPluginEntry, DaemonPluginStatus, DaemonPluginStatusState, DaemonToHub, PluginStopNotification,
};
use gasho_wasm_host::core::Session;
use gasho_wasm_host::errors::cut;
use indexmap::IndexMap;
use serde_json::Value;

use crate::log;
use crate::util::aside;
use crate::wasm_plugins::{NO_SESSION, NOT_RUNNING, WasmPlugins, daemon_component, runs_component};

/// The last plugin API 1, which plugin.status names: a Gasho server holds it against a plugin's `api` to tell whether
/// this gasho-daemon is too old for its daemon part. It stays as it is: what runs here is plugin.status's wasmApi.
pub const PLUGIN_API: &str = "1.31";

const FAILED: &str = "処理に失敗しました。詳しくは、working server の gasho-daemon のログを見てください。";
const NOT_HERE: &str = "この working server の gasho-daemon は、プラグインを動かさない設定です（GASHO_PLUGINS）。";
pub(crate) const OLD_PLUGIN: &str =
    "このプラグインは古い作り（daemon.js）なので、動かせません。新しいバージョンに更新してください。";

type SendFn = Arc<dyn Fn(DaemonToHub) + Send + Sync>;
type SessionOf = Arc<dyn Fn(String) -> BoxFuture<'static, Option<Session>> + Send + Sync>;

pub struct PluginOptions {
    pub send: SendFn,
    /// The session a call names, as gasho-daemon tracks it; none for one it does not.
    pub session: SessionOf,
    /// False when GASHO_PLUGINS=none: no daemon part runs here.
    pub enabled: bool,
    /// What runs the components.
    pub wasm: Arc<WasmPlugins>,
}

#[derive(Default)]
struct Inner {
    /// The plugins told of whose component does not run here: why, or none when they are turned off.
    others: IndexMap<String, Option<String>>,
    last_status: String,
}

pub struct PluginRunner {
    opts: PluginOptions,
    inner: Mutex<Inner>,
}

/// Why nothing of `entry` can run here, for the person.
fn why_not(entry: &DaemonPluginEntry) -> String {
    match &entry.wasm {
        // It has a component, for a plugin API this gasho-daemon does not know.
        Some(w) if daemon_component(entry).is_some() => cut(&format!(
            "この working server の gasho-daemon は、このプラグインの plugin API（{}）に対応していません（対応は {} まで）。gasho-daemon を更新してください。",
            w.api,
            gasho_wasm_host::API
        ))
        .into(),
        _ => OLD_PLUGIN.into(),
    }
}

impl PluginRunner {
    pub fn new(opts: PluginOptions) -> Arc<Self> {
        Arc::new(PluginRunner {
            opts,
            inner: Mutex::new(Inner::default()),
        })
    }

    /// What the Gasho server says should run here.
    pub fn update(&self, entries: Vec<DaemonPluginEntry>) {
        let mut components = Vec::new();
        let mut others = IndexMap::new();
        for e in entries {
            if self.opts.enabled && runs_component(&e) {
                components.push(e);
            } else {
                let why = (self.opts.enabled && e.run).then(|| why_not(&e));
                others.insert(e.id, why);
            }
        }
        self.opts.wasm.update(components);
        {
            let mut inner = self.inner.lock().unwrap();
            for (id, why) in &others {
                if let Some(why) = why
                    && inner.others.get(id) != Some(&Some(why.clone()))
                {
                    // Put aside when it has words of the plugin's (the API it names).
                    let why = if why == OLD_PLUGIN { why.clone() } else { aside(why) };
                    log!("plugin {id}: cannot run: {why}");
                }
            }
            inner.others = others;
        }
        self.status(false);
    }

    /// A call of a plugin's method, answered with plugin.response.
    #[allow(clippy::too_many_arguments)]
    pub async fn request(
        &self,
        request_id: String,
        plugin: String,
        session_id: Option<String>,
        method: String,
        params: Option<Value>,
        timeout_ms: i64,
        write: bool,
        caller: &str,
    ) {
        let reply = |result: Option<Value>, error: Option<String>| {
            (self.opts.send)(DaemonToHub::PluginResponse {
                error,
                request_id: request_id.clone(),
                result,
            })
        };
        if !self.opts.enabled {
            return reply(None, Some(NOT_HERE.into()));
        }
        let why = self.inner.lock().unwrap().others.get(&plugin).cloned();
        if let Some(why) = why {
            return reply(None, Some(why.unwrap_or_else(|| NOT_RUNNING.into())));
        }
        if !self.opts.wasm.has(&plugin) {
            return reply(None, Some(NOT_RUNNING.into()));
        }
        let mut session = None;
        if let Some(id) = session_id {
            session = (self.opts.session)(id).await;
            if session.is_none() {
                return reply(None, Some(NO_SESSION.into()));
            }
        }
        let timeout_ms = if timeout_ms == 0 { 15_000 } else { timeout_ms };
        let timeout = Duration::from_millis(timeout_ms.clamp(1000, 120_000) as u64);
        let answer = self
            .opts
            .wasm
            .request(
                &request_id,
                &plugin,
                session,
                method.clone(),
                params,
                timeout,
                write,
                caller,
            )
            .await;
        match answer {
            Ok(data) => reply(data, None),
            Err(f) => {
                if !f.user {
                    log!("plugin {plugin}: {method} failed: {}", aside(&f.error));
                }
                reply(None, Some(if f.user { f.error } else { FAILED.into() }))
            }
        }
    }

    /// Whether a daemon part running here may have something to say when a session stops.
    pub fn hears_session_stop(&self) -> bool {
        self.opts.wasm.hears_session_stop()
    }

    /// What the daemon parts say of a session that ended a turn (WasmPlugins::session_stop). Nothing for a session not
    /// started from Gasho, and when none answers in time: Gasho's own notification is sent then.
    pub async fn session_stop(&self, session_id: &str) -> Option<PluginStopNotification> {
        if !self.hears_session_stop() {
            return None;
        }
        let session = (self.opts.session)(session_id.into()).await.filter(|s| s.managed)?;
        self.opts.wasm.session_stop(session).await
    }

    /// Tells the Gasho server what runs here (also that this gasho-daemon runs plugins at all).
    pub fn status(&self, force: bool) {
        let msg = {
            let mut inner = self.inner.lock().unwrap();
            let others = inner.others.iter().map(|(id, why)| DaemonPluginStatus {
                error: why.clone(),
                hash: None,
                id: id.clone(),
                sha256: None,
                state: match why {
                    Some(_) => DaemonPluginStatusState::Failed,
                    None => DaemonPluginStatusState::Off,
                },
            });
            let msg = DaemonToHub::PluginStatus {
                api: PLUGIN_API.into(),
                plugins: others.chain(self.opts.wasm.status()).collect(),
                // The plugin API 2 that runs here: the Gasho server sends the views' messages only when it is said.
                wasm_api: self.opts.enabled.then(|| gasho_wasm_host::API.into()),
            };
            let json = serde_json::to_string(&msg).unwrap_or_default();
            if !force && json == inner.last_status {
                return;
            }
            inner.last_status = json;
            msg
        };
        (self.opts.send)(msg);
    }

    /// The folders Gasho offers to start sessions in changed: the running daemon parts hear of it.
    pub fn folders_changed(&self) {
        self.opts.wasm.folders_changed();
    }

    /// Ends every daemon part, as gasho-daemon is stopping. None starts again.
    pub async fn stop_all(&self) {
        self.opts.wasm.stop_all().await;
    }

    /// What runs the components, when they run here.
    pub fn components(&self) -> Option<&Arc<WasmPlugins>> {
        self.opts.enabled.then_some(&self.opts.wasm)
    }

    /// What runs the components, whether they run now or not (what the Gasho server says it relays is kept there).
    pub fn component_host(&self) -> &Arc<WasmPlugins> {
        &self.opts.wasm
    }
}

/// Whether `name` is the form of a plugin's id, as gasho-plugin.json has it.
fn is_plugin_id(name: &str) -> bool {
    (2..=32).contains(&name.len())
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// Whether `name` is the form of a version (DaemonPluginEntry.hash).
fn is_version(name: &str) -> bool {
    name.len() == 16 && name.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f'))
}

/// Removes the code of daemon.js that a gasho-daemon before 4rtofl/Gasho.Daemon#489 kept in `cache`:
/// `<plugin's id>/<version>/`, and nothing else there. What cannot be removed is left.
pub fn remove_old_code(cache: &Path) {
    // The folders in `dir` with a name of the form asked for: no link to one.
    let folders = |dir: &Path, named: fn(&str) -> bool| {
        let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
        entries
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()) && e.file_name().to_str().is_some_and(named))
            .map(|e| e.path())
            .collect::<Vec<_>>()
    };
    for plugin in folders(cache, is_plugin_id) {
        for version in folders(&plugin, is_version) {
            if let Err(e) = std::fs::remove_dir_all(&version) {
                log!("could not remove {} {e}", version.display());
            }
        }
        // Only when nothing else is in it.
        let _ = std::fs::remove_dir(&plugin);
    }
}

#[cfg(test)]
mod tests;
