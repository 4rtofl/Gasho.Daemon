// Codex's sessions in the daemon (the parts of daemon.ts that 4rtofl/Gasho.Daemon#6 moves): starting one as a thread
// of Codex's app-server, and what the Gasho server asks of one (its conversation, inputs, approvals, stopping it).
// The threads themselves are codex_sessions.rs's; what only Claude Code's sessions do is refused here as daemon.ts
// refuses it.
use std::path::Path;
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

use gasho_protocol::{
    AgentInfo, AgentKind, AgentStatus, CommandResult, DaemonToHub, HubToDaemon, InputFile, Int, SessionWire,
    SessionWireReposItem, SwitchField,
};

use super::{Daemon, every, spawn};
use crate::codex::start_codex_server;
use crate::codex_sessions::{CodexInput, CodexOptions, CodexSessions, Folder};
use crate::config::DaemonConfig;
use crate::hub_client::Hub;
use crate::launch::{Switches, error, result};
use crate::log;
use crate::managed::{own_clean_env, random_uuid, session_name};
use crate::terminal::SessionTerminal;
use crate::util::js_len;

/// How often the repository, branch and worktree of Codex's sessions are read again.
const CODEX_DETAILS: Duration = Duration::from_secs(15);
const MAX_INPUT: usize = 20_000;
pub(crate) const CODEX_NO_FORK: &str = "Codex のセッションは、Gasho からはフォークできません。";
const CODEX_NO_TASKS: &str = "Codex のセッションには、バックグラウンドの作業の一覧がありません。";

/// Codex's sessions, which reach the daemon (its folders, the Gasho server) through `me`.
pub(super) fn codex_parts(
    cfg: &DaemonConfig,
    hub: &Hub,
    terminals: Arc<dyn SessionTerminal>,
    me: &Arc<OnceLock<Weak<Daemon>>>,
) -> Arc<CodexSessions> {
    let daemon = {
        let me = me.clone();
        move || me.get().and_then(Weak::upgrade)
    };
    let codex_bin = cfg.codex_bin.clone();
    CodexSessions::new(CodexOptions {
        file: cfg.state_dir.join("codex-threads.json"),
        version: super::DAEMON_VERSION.into(),
        // Started outside gasho-daemon's service, if it does not run: a restart here must not stop its turns.
        start_server: Arc::new(move || {
            let (terminals, codex_bin) = (terminals.clone(), codex_bin.clone());
            Box::pin(async move {
                let name = format!("gasho-codex-app-server-{}", &random_uuid()[..8]);
                let command = terminals
                    .in_own_scope(
                        &name,
                        vec![codex_bin, "app-server".into(), "daemon".into(), "start".into()],
                    )
                    .await;
                let mut env: Vec<(String, String)> = own_clean_env().into_iter().collect();
                if let Ok(home) = std::env::var("CODEX_HOME")
                    && !home.is_empty()
                {
                    env.push(("CODEX_HOME".into(), home));
                }
                start_codex_server(&command, &env).await
            })
        }),
        describe: {
            let daemon = daemon.clone();
            Arc::new(move |cwd: String| {
                let d = daemon();
                Box::pin(async move {
                    let (github, repos, worktree) = d?.folder_details(&cwd).await;
                    let git_branch = worktree.as_ref().and_then(|w| w.branch.clone());
                    Some(Folder {
                        github,
                        repos,
                        worktree,
                        git_branch,
                    })
                })
            })
        },
        changed: {
            let daemon = daemon.clone();
            Arc::new(move || {
                if let Some(d) = daemon() {
                    d.emit_sessions();
                }
            })
        },
        event: {
            let hub = hub.clone();
            Arc::new(move |event| hub.send(DaemonToHub::Hook { event }))
        },
        append: {
            let hub = hub.clone();
            Arc::new(move |session_id, entries| hub.send(DaemonToHub::TranscriptAppend { session_id, entries }))
        },
        tokens: Arc::new(move |session_id, days| {
            if let Some(d) = daemon() {
                d.record_token_days(&session_id, &days);
            }
        }),
    })
}

impl Daemon {
    /// Loads the sessions of Codex kept from before, and reads their folders again now and then.
    pub(super) async fn start_codex(self: &Arc<Self>) {
        self.codex.load().await;
        every(self, CODEX_DETAILS, |d| async move { d.codex.refresh_details().await });
    }

    /// Answers what the Gasho server asks of a session of Codex that only Claude Code's sessions are asked otherwise;
    /// gives back the rest.
    pub(super) fn on_codex_message(self: &Arc<Self>, m: HubToDaemon) -> Option<HubToDaemon> {
        use HubToDaemon as H;
        let reply = |d: &Daemon, request_id, result| d.hub.send(DaemonToHub::CommandResult { request_id, result });
        match m {
            H::TranscriptGet {
                request_id,
                session_id,
                before,
                limit,
            } if self.codex.has(&session_id) => spawn(self, move |d| async move {
                let (entries, start, total, error) = d.codex.page(&session_id, before.map(|b| b.0), limit.0).await;
                d.hub.send(DaemonToHub::TranscriptPage {
                    request_id,
                    session_id,
                    entries,
                    start: Int(start),
                    total: Int(total),
                    error,
                });
            }),
            H::SessionSkills { request_id, session_id } if self.codex.has(&session_id) => reply(
                self,
                request_id,
                CommandResult {
                    skills: Some(Vec::new()),
                    ..result(true)
                },
            ),
            H::SessionInterrupt { request_id, session_id } if self.codex.has(&session_id) => {
                spawn(self, move |d| async move {
                    let r = d.codex.interrupt(&session_id).await;
                    reply(&d, request_id, r);
                })
            }
            H::SessionStopTask {
                request_id, session_id, ..
            } if self.codex.has(&session_id) => reply(self, request_id, error(CODEX_NO_TASKS)),
            H::SessionFork {
                request_id, session_id, ..
            } if self.codex.has(&session_id) => reply(self, request_id, error(CODEX_NO_FORK)),
            H::SessionWake { request_id, session_id } if self.codex.has(&session_id) => {
                self.codex.wake(&session_id);
                reply(
                    self,
                    request_id,
                    CommandResult {
                        session_id: Some(session_id),
                        ..result(true)
                    },
                );
            }
            H::PermissionAnswer {
                request_id,
                session_id,
                permission_id,
                decision,
                answers,
                ..
            } if self.codex.has(&session_id) => {
                let failed = self
                    .codex
                    .answer(&session_id, &permission_id, decision, answers.as_deref());
                reply(self, request_id, failed.map_or_else(|| result(true), error));
            }
            m => return Some(m),
        }
        None
    }

    /// Starts a session of Codex in `cwd`: a new thread of its app-server, at `effort` if given (else Codex's default).
    pub(crate) async fn launch_codex(
        self: &Arc<Self>,
        cwd: &str,
        name: Option<&str>,
        effort: Option<&str>,
    ) -> CommandResult {
        let dir = crate::util::resolve(Path::new(cwd));
        if !tokio::fs::metadata(&dir).await.is_ok_and(|m| m.is_dir()) {
            return error(format!("フォルダーがありません：{}", dir.display()));
        }
        let checked = match name.filter(|n| !crate::js::trim(n).is_empty()) {
            Some(n) => match session_name(n) {
                Ok(n) => Some(n),
                Err(e) => return error(e),
            },
            None => None,
        };
        // It may have been installed or logged in to since it was last looked for.
        if self.codex_info().map(|c| c.status) != Some(AgentStatus::Available) {
            self.refresh_codex().await;
        }
        match self.codex_info().map(|c| c.status) {
            None => return error("この working server には Codex が入っていません。"),
            Some(AgentStatus::LoginRequired) => {
                return error("Codex にログインしていません。working server で codex login を実行してください。");
            }
            Some(AgentStatus::Available) => {}
            Some(_) => {
                return error(
                    "Codex の状態を確かめられませんでした。working server で codex login status を実行して確かめてください。",
                );
            }
        }
        let dir = dir.to_string_lossy().into_owned();
        match self.codex.launch(&dir, checked.as_deref(), effort).await {
            Ok(session_id) => {
                log!("started Codex's thread {session_id} in {dir}");
                spawn(self, |d| async move { d.refresh_folders().await });
                CommandResult {
                    session_id: Some(session_id),
                    ..result(true)
                }
            }
            Err(e) => {
                log!("could not start a session of Codex {e}");
                spawn(self, |d| async move { d.refresh_codex().await });
                error(format!("Codex のセッションを起動できませんでした：{e}"))
            }
        }
    }

    fn codex_info(&self) -> Option<AgentInfo> {
        self.state.lock().unwrap().codex.clone()
    }

    /// An input to a session of Codex, with its files. What only Claude Code can switch stays as it is.
    pub(crate) async fn input_to_codex(
        &self,
        session_id: &str,
        text: &str,
        switches: &Switches,
        files: &[InputFile],
    ) -> CommandResult {
        let body = crate::js::trim(text);
        if body.is_empty() && files.is_empty() {
            return error("入力が空です。");
        }
        if js_len(body) > MAX_INPUT {
            return error(format!("入力が長すぎます（{MAX_INPUT} 文字まで）。"));
        }
        let unapplied: Vec<SwitchField> = [
            (switches.model.is_some(), SwitchField::Model),
            (switches.effort.is_some(), SwitchField::Effort),
            (switches.ultracode.is_some(), SwitchField::Ultracode),
        ]
        .into_iter()
        .filter_map(|(asked, f)| asked.then_some(f))
        .collect();
        let mut input = CodexInput {
            text: body.to_string(),
            ..CodexInput::default()
        };
        if !files.is_empty() {
            // Every file is mentioned as @path on a line of its own, as Claude Code's are (the screen shows such lines
            // as the files sent), and Codex opens it by that path. Only an image Codex can see goes as an image as
            // well: given a file it cannot read as one, Codex only answers that it cannot.
            let paths = match self.save_attachments(session_id, files) {
                Ok(p) => p,
                Err(e) => return error(e),
            };
            input.images = paths
                .iter()
                .filter(|p| viewable_image(p))
                .map(|p| p.to_string_lossy().into_owned())
                .collect();
            let mentions: Vec<String> = paths.iter().map(|p| format!("@{}", p.display())).collect();
            input.text = [body.to_string(), mentions.join("\n")]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\n\n");
        }
        let r = self.codex.input(session_id, input).await;
        if r.ok && !unapplied.is_empty() {
            return CommandResult {
                unapplied: Some(unapplied),
                ..r
            };
        }
        r
    }

    pub(crate) async fn rename_codex(&self, session_id: &str, name: &str) -> CommandResult {
        match session_name(name) {
            Ok(name) => self.codex.rename(session_id, &name).await,
            Err(e) => error(e),
        }
    }

    /// A session of Codex as a plugin's call gets it (see plugin_session).
    pub(super) async fn codex_plugin_session(&self, session_id: &str) -> Option<SessionWire> {
        let info = self.codex.sessions().into_iter().find(|s| s.session_id == session_id)?;
        let (_, repos, _) = self.folder_details(&info.cwd).await;
        Some(SessionWire {
            agent: Some(AgentKind::Codex),
            cwd: info.cwd,
            git_branch: info.git_branch,
            github: info.github,
            managed: true,
            name: info.name.filter(|n| !n.is_empty()),
            repos: repos
                .unwrap_or_default()
                .into_iter()
                .map(|r| SessionWireReposItem {
                    branch: r.branch,
                    github: r.github,
                    path: r.path,
                })
                .collect(),
            session_id: session_id.into(),
        })
    }
}

/// Whether the file is an image Codex can see (PNG, JPEG, GIF or WebP), by its first bytes: its name may say
/// otherwise.
fn viewable_image(file: &Path) -> bool {
    use std::io::Read;
    let mut head = Vec::new();
    if std::fs::File::open(file)
        .and_then(|f| f.take(12).read_to_end(&mut head))
        .is_err()
    {
        return false;
    }
    head.starts_with(b"\x89PNG\r\n\x1a\n")
        || head.starts_with(b"\xff\xd8\xff")
        || head.starts_with(b"GIF87a")
        || head.starts_with(b"GIF89a")
        || (head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WEBP"))
}

#[cfg(test)]
mod tests;
