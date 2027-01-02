// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What the components of plugins do with sessions and worktrees besides the screens' commands (wasm_parts.rs): start a
// session with the models picked in Gasho's settings (sessions.launch, sessions.start), and remove a worktree only when
// nothing uses it (worktrees.remove-unused, plugin API 2.2).
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use gasho_protocol::{
    AgentKind, CommandResult, EffortLevel, ScheduledMessage, ScheduledMessageState, SessionInfo,
    SessionInfoHibernation, SessionModel, SessionProfile, SessionStatus,
};
use gasho_wasm_host::core::LaunchOptions;
use serde_json::json;

use super::Daemon;
use crate::accounts::Agent;
use crate::launch::{fork_asked, launch_model, not_launched, word};
use crate::managed::is_alive;
use crate::mcp::StartOptions;
use crate::sessions::{RegistryInfo, read_running};
use crate::util::{is_inside, now_ms};

/// Why a worktree is taken to be used when gasho-daemon cannot tell.
const NOT_CONNECTED: &str = "Gasho サーバーとつながっていないので、どの画面に出ているか分かりません。";
const JUST_CONNECTED: &str = "Gasho サーバーとつながり直したばかりなので、どの画面に出ているか分かりません。";
const NOT_LISTED: &str = "セッションの一覧を読めなかったので、使っているか分かりません。";

/// Why a worktree is used while a session starts in it.
pub(crate) const STARTING: &str = "この worktree でセッションを起動している途中です。";

/// How long after gasho-daemon has connected the screens' questions may not have come again.
const ASKED_AGAIN: Duration = Duration::from_secs(30);

/// worktrees.remove-unused: as worktree.remove, when no session in it did anything for `unused_for`.
#[derive(Clone, Debug)]
pub struct RemoveUnused {
    pub path: String,
    pub branch: Option<String>,
    pub force: bool,
    pub pushed: Vec<String>,
    pub unused_for: Duration,
}

/// Why the worktree of the session `i` is used, for the person; None when it is not. `scheduled`: the messages to be
/// sent later. `now`: ms.
pub(crate) fn used_by(
    i: &SessionInfo,
    scheduled: &[ScheduledMessage],
    unused_for: Duration,
    now: i64,
) -> Option<String> {
    let has = |id: &String| *id == i.session_id || i.previous_session_ids.iter().flatten().any(|p| p == id);
    let last = i.last_activity_at.max(i.started_at).map(|t| t.0);
    let why: String = if i.status == SessionStatus::Busy || i.hibernation == Some(SessionInfoHibernation::Resuming) {
        "が作業中です".into()
    } else if i.status == SessionStatus::Waiting || i.permission_requests.as_ref().is_some_and(|p| !p.is_empty()) {
        "が答えを待っています".into()
    } else if i.pending_inputs.is_some_and(|n| n.0 > 0) {
        "に、送る入力が待っています".into()
    } else if i.background.as_ref().is_some_and(|b| !b.is_empty()) {
        "が裏で作業中です".into()
    } else if let Some(a) = &i.awaiting {
        format!("が待っています（{}）", a.for_)
    } else if scheduled
        .iter()
        .any(|m| m.state == ScheduledMessageState::Waiting && has(&m.session_id))
    {
        "に、予約した送信があります".into()
    } else if last.is_some_and(|t| Duration::from_millis(u64::try_from(now - t).unwrap_or(0)) < unused_for) {
        "は、使ったばかりです".into()
    } else {
        return None;
    };
    let name = i.name.as_deref().filter(|n| !n.is_empty()).unwrap_or(&i.session_id);
    Some(format!("セッション「{name}」{why}。"))
}

impl Daemon {
    /// Why the worktree whose top folder is `top` is used, by what the sessions in it are told to be now, and by those
    /// that start or run there and are not listed; also when gasho-daemon cannot tell that it is not.
    pub(crate) async fn worktree_in_use(&self, top: &Path, unused_for: Duration) -> Option<String> {
        // Read first: the rest is looked at in one go.
        let running = read_running(&self.cfg.claude_dir).await;
        // Neither the plugin's refresh nor the screens' questions get through: it counts none that show the worktree.
        match self.hub.connected_for() {
            None => return Some(NOT_CONNECTED.into()),
            Some(t) if t < ASKED_AGAIN => return Some(JUST_CONNECTED.into()),
            Some(_) => {}
        }
        let listed = self.state.lock().unwrap().listed_last;
        let Some(running) = running.ok().filter(|_| listed) else {
            return Some(NOT_LISTED.into());
        };
        if self.launched.starting.inside(top) {
            return Some(STARTING.into());
        }
        let scheduled = self.scheduled_messages();
        let now = now_ms();
        let sessions = self.plugin_sessions();
        sessions
            .iter()
            .filter(|i| is_inside(Path::new(&i.cwd), top))
            .find_map(|i| used_by(i, &scheduled, unused_for, now))
            .or_else(|| {
                let name = self.runs_unlisted(top, &running, &sessions)?;
                Some(format!(
                    "動いているのにセッションの一覧に出ていないセッション「{name}」があります。"
                ))
            })
    }

    /// The name of a Claude Code that runs in `top` and that `claude agents` left out: one of `running` (by Claude Code's
    /// files), or one Gasho started, whose file may not be readable. `sessions`: those Gasho shows, among them those
    /// left out a short while ago (kept_unlisted), which count as left out.
    fn runs_unlisted(&self, top: &Path, running: &[(i64, RegistryInfo)], sessions: &[SessionInfo]) -> Option<String> {
        let left_out: Vec<String> = self.state.lock().unwrap().unlisted.keys().cloned().collect();
        let listed = |pid: i64, id: Option<&str>| {
            sessions
                .iter()
                .filter(|i| !left_out.contains(&i.session_id))
                .any(|i| match i.pid {
                    Some(p) => p.0 == pid,
                    // A hibernated one has no process: what runs its conversation was opened outside Gasho.
                    None => i.hibernation.is_none() && id == Some(i.session_id.as_str()),
                })
        };
        let theirs = running.iter().find(|(pid, r)| {
            r.cwd.as_deref().is_some_and(|c| is_inside(Path::new(c), top)) && !listed(*pid, r.session_id.as_deref())
        });
        if let Some((pid, r)) = theirs {
            let name = r.name.clone().filter(|n| !n.is_empty()).or(r.session_id.clone());
            return Some(name.unwrap_or_else(|| pid.to_string()));
        }
        self.managed()
            .all()
            .filter(|m| m.hibernated.is_none() && is_inside(Path::new(&m.cwd), top))
            .find(|m| is_alive(m.pid.0) && !listed(m.pid.0, Some(&m.session_id)))
            .map(|m| m.name.clone())
    }

    /// Removes a worktree as worktree.remove does, when it is not used: by what (Err), otherwise.
    pub(crate) async fn remove_unused_worktree(self: &Arc<Self>, o: RemoveUnused) -> Result<CommandResult, String> {
        // One started a moment ago, also outside Gasho, may not be tracked yet.
        self.refresh_wait().await;
        self.remove_worktree_if(&o.path, o.branch.as_deref(), o.force, &o.pushed, Some(o.unused_for))
            .await
    }

    /// Starts a session for a plugin's component. A model and an effort level it does not set are those picked in Gasho's
    /// settings, as for the sessions a person starts; one of its own that does not work is told in the warning.
    pub(crate) async fn launch_for_plugin(self: &Arc<Self>, o: LaunchOptions) -> CommandResult {
        let agent = o
            .agent
            .as_ref()
            .map(|a| serde_json::from_value(json!(a)).unwrap_or(AgentKind::Unrecognized));
        let profile = o
            .profile
            .as_ref()
            .map(|p| serde_json::from_value(json!(p)).unwrap_or(SessionProfile::Unrecognized));
        // A plugin asks for the tables alone: it does not say whether what shows the session shows the cards.
        let options = StartOptions {
            tables: o.tables,
            ..StartOptions::default()
        };
        match agent {
            Some(kind @ (AgentKind::Codex | AgentKind::Antigravity | AgentKind::Qwen)) => {
                let mut defaults = self.agent_default(kind);
                if o.model.is_some() || o.effort.is_some() {
                    let d = defaults.get_or_insert(gasho_protocol::AgentDefault {
                        effort: None,
                        model: None,
                    });
                    d.model = o.model.clone().or(d.model.take());
                    d.effort = o.effort.clone().or(d.effort.take());
                }
                let dir = crate::util::resolve(Path::new(&o.cwd));
                let fork = match fork_asked(&dir, &o.trust.into()).await {
                    Ok(fork) => fork,
                    Err(f) => return not_launched(f),
                };
                let mut r = self
                    .launch_agent(
                        kind,
                        &o.cwd,
                        o.name.as_deref(),
                        None,
                        None,
                        defaults,
                        None,
                        profile,
                        None,
                        options,
                    )
                    .await;
                if let Some(fork) = fork.filter(|_| r.ok) {
                    fork.confirm().await;
                }
                // The agents say "既定の" of what they were given to start with: these are the plugin's.
                if let Some(w) = &mut r.warning {
                    if let Some(m) = &o.model {
                        *w = w.replace(&format!("既定のモデル「{m}」"), &format!("モデル「{m}」"));
                    }
                    if let Some(e) = &o.effort {
                        *w = w.replace(&format!("既定の Effort「{e}」"), &format!("Effort「{e}」"));
                    }
                }
                r
            }
            _ => {
                let (default_effort, default_model) = self.launch_defaults();
                let mut said = Vec::new();
                let model = match &o.model {
                    Some(m) if m == "default" => None,
                    Some(m) => {
                        let model = launch_model(Some(SessionModel(m.clone())));
                        if model.is_none() {
                            said.push(format!(
                                "モデル「{m}」は、Claude Code に渡せない名前のため、使わずに起動しました。"
                            ));
                        } else if !self.claude_lists(m) {
                            said.push(format!(
                                "モデル「{m}」は、この working server の Claude Code のモデルの一覧にありません。"
                            ));
                        }
                        model.or_else(|| launch_model(default_model))
                    }
                    None => launch_model(default_model),
                };
                let effort = match &o.effort {
                    Some(e) => serde_json::from_value(json!(e))
                        .ok()
                        .filter(|l| *l != EffortLevel::Unrecognized)
                        .or_else(|| {
                            said.push(format!(
                                "Effort「{e}」は、Claude Code では選べないため、使わずに起動しました。"
                            ));
                            default_effort
                        }),
                    None => default_effort,
                };
                let r = self
                    .launch_with_profile(
                        &o.cwd,
                        o.name.as_deref(),
                        o.trust.into(),
                        agent,
                        false,
                        effort.as_ref().and_then(word).as_deref(),
                        model.as_deref(),
                        None,
                        profile,
                        None,
                        options,
                        None,
                    )
                    .await;
                if !r.ok || said.is_empty() {
                    return r;
                }
                said.extend(r.warning.clone());
                CommandResult {
                    warning: Some(said.join("\n")),
                    ..r
                }
            }
        }
    }

    /// Whether the default account's list of Claude Code's models has `model`, or may have it: an alias, or no list read.
    fn claude_lists(&self, model: &str) -> bool {
        crate::model_catalog::alias(&SessionModel(model.into())).is_some()
            || self
                .accounts
                .catalog(&self.accounts.default_id(Agent::Claude))
                .is_none_or(|all| all.iter().any(|m| m.value == model))
    }
}
