// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What gasho-daemon gives the components of plugins of plugin API 2 (wasm_plugins.rs): its sessions and worktrees as
// the screens see them, the folders it offers, and the screens' commands (sessions.launch, …), run as the screens run
// them: a command.result of one goes back to the component (Hub::ask). And the views' messages of the Gasho server
// (plugin.view.*, plugin.shared.result, plugin.hub.result), the images they show (plugin.asset.get),
// and the name this working server goes by (machine.name).
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

use futures_util::future::BoxFuture;
use gasho_protocol::{CommandResult, DaemonToHub, HubToDaemon};
use gasho_wasm_host::bindings::import::types::PluginError;
use gasho_wasm_host::core::{AskOptions, LaunchOptions, Message, Session, Worktree};
use gasho_wasm_host::views::Drawn;
use indexmap::IndexMap;
use serde_json::{Value, json};
use tokio::sync::watch;

use super::Daemon;
use super::ask_copy::{AskCopyError, AskCopyOptions};
use super::plugin_work::RemoveUnused;
use crate::hub_client::Hub;
use crate::media::MediaFailed;
use crate::wasm_plugins::{self, PartHost};

#[cfg(test)]
mod tests;

/// How long a command run for a component may take.
const COMMAND_WAIT: Duration = Duration::from_secs(10 * 60);
const NO_ANSWER: &str = "gasho-daemon が答えませんでした。";
pub const NOT_ON: &str = "この working server では、wasm のプラグインを動かせません（GASHO_PLUGINS=none）。";

pub struct DaemonParts {
    pub me: Arc<OnceLock<Weak<Daemon>>>,
    pub hub: Hub,
    pub machine: String,
}

/// The requestIds of the commands run for the components.
static ASKED: AtomicU64 = AtomicU64::new(0);

impl DaemonParts {
    fn daemon(&self) -> Option<Arc<Daemon>> {
        self.me.get().and_then(Weak::upgrade)
    }

    fn infos(&self) -> Vec<Value> {
        self.daemon()
            .map(|d| d.plugin_sessions())
            .unwrap_or_default()
            .iter()
            .filter_map(|i| serde_json::to_value(i).ok())
            .collect()
    }
}

fn failed(error: &str) -> CommandResult {
    serde_json::from_value(json!({"ok": false, "error": error})).expect("a command.result")
}

impl PartHost for DaemonParts {
    fn sessions(&self) -> Vec<Session> {
        self.infos()
            .iter()
            .map(|v| wasm_plugins::session_of(&self.machine, v))
            .collect()
    }

    fn activity(&self, id: &str) -> crate::wasm_plugins::Activity {
        let infos = self.infos();
        let Some(v) = infos.iter().find(|v| v["sessionId"] == json!(id)) else {
            return (None, None);
        };
        if v["status"] != json!("busy") && v["status"] != json!("waiting") {
            return (None, None);
        }
        (v["work"]["startedAt"].as_u64(), None)
    }

    fn worktrees(&self) -> Vec<Worktree> {
        let Some(d) = self.daemon() else {
            return Vec::new();
        };
        let gh = |g: &Value| {
            Some((
                g.get("owner")?.as_str()?.to_string(),
                g.get("name")?.as_str()?.to_string(),
            ))
        };
        let mut all: IndexMap<String, Worktree> = IndexMap::new();
        for repo in d.registered_now() {
            let repo = serde_json::to_value(repo).unwrap_or_default();
            let github = repo.get("github").and_then(gh);
            for w in repo["worktrees"].as_array().into_iter().flatten() {
                let Some(path) = w["path"].as_str() else { continue };
                all.insert(
                    path.into(),
                    Worktree {
                        machine: self.machine.clone(),
                        path: path.into(),
                        branch: w["branch"].as_str().map(str::to_string),
                        repo: repo["path"].as_str().map(str::to_string),
                        github: github.clone(),
                        sessions: Vec::new(),
                    },
                );
            }
        }
        for v in self.infos() {
            let Some(path) = v["worktree"]["path"].as_str() else {
                continue;
            };
            let w = all.entry(path.into()).or_insert_with(|| Worktree {
                machine: self.machine.clone(),
                path: path.into(),
                branch: v["worktree"]["branch"].as_str().map(str::to_string),
                repo: v["worktree"]["repo"].as_str().map(str::to_string),
                github: v.get("github").and_then(gh),
                sessions: Vec::new(),
            });
            if let Some(id) = v["sessionId"].as_str() {
                w.sessions.push(id.into());
            }
        }
        all.into_values().collect()
    }

    fn folders(&self) -> Vec<String> {
        self.daemon()
            .map(|d| d.state.lock().unwrap().folders.clone())
            .unwrap_or_default()
    }

    fn program(&self, name: &str) -> String {
        let Some(d) = self.daemon() else { return name.into() };
        let c = &d.cfg;
        match name {
            "claude" => c.claude_bin.clone(),
            "codex" => c.codex_bin.clone(),
            "agy" => c.agy_bin.clone(),
            "qwen" => c.qwen_bin.clone(),
            "gh" => c.gh_bin.clone(),
            _ => name.into(),
        }
    }

    fn command(&self, mut m: Value) -> BoxFuture<'static, CommandResult> {
        let id = format!("wasm-plugin-{}", ASKED.fetch_add(1, Ordering::SeqCst) + 1);
        m["requestId"] = json!(id);
        let d = self.daemon();
        let hub = self.hub.clone();
        Box::pin(async move {
            let Some(d) = d else { return failed(NO_ANSWER) };
            let m: HubToDaemon = match serde_json::from_value(m) {
                Ok(m) => m,
                Err(e) => return failed(&e.to_string()),
            };
            let answer = hub.ask(&id);
            d.on_hub_message(m);
            match tokio::time::timeout(COMMAND_WAIT, answer).await {
                Ok(Ok(r)) => r,
                _ => failed(NO_ANSWER),
            }
        })
    }

    // Each in a task of its own: it goes on when the component stops waiting for it, as a command does.
    fn launch(&self, options: LaunchOptions) -> BoxFuture<'static, CommandResult> {
        let Some(d) = self.daemon() else {
            return Box::pin(async { failed(NO_ANSWER) });
        };
        let started = tokio::spawn(async move { d.launch_for_plugin(options).await });
        Box::pin(async move { started.await.unwrap_or_else(|_| failed(NO_ANSWER)) })
    }

    fn remove_unused(&self, options: RemoveUnused) -> BoxFuture<'static, Result<CommandResult, String>> {
        let Some(d) = self.daemon() else {
            return Box::pin(async { Ok(failed(NO_ANSWER)) });
        };
        let removed = tokio::spawn(async move { d.remove_unused_worktree(options).await });
        Box::pin(async move { removed.await.unwrap_or_else(|_| Ok(failed(NO_ANSWER))) })
    }

    fn messages(&self, id: &str, max: usize) -> BoxFuture<'static, Result<Vec<Message>, String>> {
        let (d, id) = (self.daemon(), id.to_string());
        Box::pin(async move { d.ok_or(NO_ANSWER)?.said_in(&id, max).await })
    }

    fn can_ask_copy(&self, id: &str) -> Result<(), String> {
        self.daemon().ok_or(NO_ANSWER)?.can_ask_copy(id)
    }

    fn ask_copy(
        &self,
        id: &str,
        prompt: String,
        options: AskOptions,
        stop: watch::Receiver<bool>,
    ) -> BoxFuture<'static, Result<String, PluginError>> {
        let (d, id) = (self.daemon(), id.to_string());
        let mut how = AskCopyOptions {
            model: options.model,
            effort: options.effort,
            ..Default::default()
        };
        if let Some(ms) = options.timeout_ms {
            how.timeout = Duration::from_millis(ms.into());
        }
        Box::pin(async move {
            let d = d.ok_or_else(|| PluginError::User(NO_ANSWER.into()))?;
            d.ask_copy(&id, prompt, how, stop).await.map_err(|e| match e {
                AskCopyError::Say(e) => PluginError::User(e),
                AskCopyError::Log(e) => PluginError::Internal(e),
            })
        })
    }
}

fn tree_message(request_id: String, r: Result<Drawn, String>) -> DaemonToHub {
    let (revision, tree, error) = match r.and_then(wasm_plugins::tree_of) {
        Ok((revision, tree)) => (Some(revision), Some(tree), None),
        Err(e) => (None, None, Some(e)),
    };
    DaemonToHub::PluginViewTree {
        error,
        request_id,
        revision,
        tree,
    }
}

impl Daemon {
    /// A session for the components, from its id.
    async fn component_session(&self, id: Option<&str>) -> Option<Session> {
        let s = self.plugin_session(id?).await?;
        Some(wasm_plugins::session_of(
            &self.cfg.machine_id,
            &serde_json::to_value(s).unwrap_or_default(),
        ))
    }

    /// The views' messages of the Gasho server (plugin.view.*), and the answers of plugin.shared.set.
    pub(super) fn on_view_message(self: &Arc<Self>, m: HubToDaemon) -> Option<HubToDaemon> {
        use HubToDaemon as H;
        let d = self.clone();
        match m {
            H::PluginViewRender {
                instance,
                plugin,
                request_id,
                view,
            } => {
                // Now, and not in the task: a plugin.view.close that comes next holds for this one.
                let asked = d.plugins.components().map(|w| w.asked(&plugin, instance));
                tokio::spawn(async move {
                    let r = match d.plugins.components().zip(asked) {
                        None => Err(NOT_ON.to_string()),
                        Some((w, asked)) => {
                            let session = d.component_session(view.session_id.as_deref()).await;
                            let host = d.wasm_parts();
                            let view = wasm_plugins::view_of(host.as_ref(), &view, session);
                            w.draw(asked, view).await
                        }
                    };
                    d.hub.send(tree_message(request_id, r));
                });
            }
            H::PluginViewContributions {
                app,
                place,
                plugin,
                request_id,
                session_id,
                worktree,
            } => {
                tokio::spawn(async move {
                    let r = match d.plugins.components() {
                        None => Err(NOT_ON.to_string()),
                        Some(w) => {
                            let session = d.component_session(session_id.as_deref()).await;
                            let worktree =
                                worktree.and_then(|p| d.wasm_parts().worktrees().into_iter().find(|w| w.path == p));
                            let revision = wasm_plugins::app_of(&app).revision;
                            w.contributions(&plugin, place, session, worktree, revision).await
                        }
                    };
                    d.hub.send(tree_message(request_id, r));
                });
            }
            H::PluginViewEvent {
                event,
                instance,
                place,
                plugin,
                request_id,
                session_id: _,
                worktree: _,
            } => {
                tokio::spawn(async move {
                    let r = match d.plugins.components() {
                        None => Err(NOT_ON.to_string()),
                        Some(w) => {
                            let event = serde_json::to_value(&event).unwrap_or_default();
                            w.event(&request_id, &plugin, instance, place, &event).await
                        }
                    };
                    let (screen, error) = match r.and_then(|a| {
                        serde_json::from_value::<Vec<gasho_protocol::PluginScreenAction>>(Value::Array(a))
                            .map_err(|e| e.to_string())
                    }) {
                        Ok(s) => (Some(s), None),
                        Err(e) => (None, Some(e)),
                    };
                    d.hub.send(DaemonToHub::PluginViewResult {
                        error,
                        request_id,
                        screen,
                    });
                });
            }
            H::PluginViewClose { instance, plugin } => {
                if let Some(w) = d.plugins.components() {
                    w.close(&plugin, instance);
                }
            }
            H::PluginSharedResult { error, request_id } => {
                if let Some(w) = d.plugins.components() {
                    w.shared_result(&request_id, error);
                }
            }
            H::PluginHubResult {
                error,
                request_id,
                result,
            } => {
                if let Some(w) = d.plugins.components() {
                    w.hub_result(&request_id, result, error);
                }
            }
            H::MachineName { name } => {
                if let Some(w) = d.plugins.components() {
                    w.machine_named(name);
                }
            }
            H::PluginAssetGet {
                length,
                name,
                offset,
                plugin,
                request_id,
            } => {
                tokio::spawn(async move {
                    let r = match d.plugins.components() {
                        Some(w) => w.asset(&plugin, &name, offset, length).await,
                        None => Err(MediaFailed {
                            error: NOT_ON.into(),
                            not_found: true,
                        }),
                    };
                    let (media, failed) = match r {
                        Ok(m) => (Some(m), None),
                        Err(e) => (None, Some(e)),
                    };
                    d.hub.send(DaemonToHub::PluginAsset {
                        media,
                        not_found: failed.as_ref().filter(|e| e.not_found).map(|_| true),
                        error: failed.map(|e| e.error),
                        request_id,
                    });
                });
            }
            other => return Some(other),
        }
        None
    }

    fn wasm_parts(self: &Arc<Self>) -> Arc<dyn PartHost> {
        let me = OnceLock::new();
        let _ = me.set(Arc::downgrade(self));
        Arc::new(DaemonParts {
            me: Arc::new(me),
            hub: self.hub.clone(),
            machine: self.cfg.machine_id.clone(),
        })
    }
}
