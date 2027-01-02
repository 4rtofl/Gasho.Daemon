// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Codex's sessions in the daemon (the parts of daemon.ts that 4rtofl/Gasho.Daemon#6 moves): starting one as a thread
// of Codex's app-server, forking one, listing a folder's threads and opening one again, and what the Gasho server asks
// of one (its conversation, inputs, approvals, stopping it). The threads themselves are codex_sessions.rs's; what only
// Claude Code's sessions do is refused here as daemon.ts refuses it.
use std::path::Path;
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

use gasho_protocol::{
    AgentDefault, AgentInfo, AgentKind, AgentStatus, CommandResult, DaemonToHub, HubToDaemon, InputFile, Int,
    PastConversation, SessionWire, SessionWireReposItem, SwitchField,
};

use super::{Daemon, every, spawn};
use crate::codex::{StartedServers, start_codex_server, stop_codex_server};
use crate::codex_permissions::NOT_CODEX;
use crate::codex_sessions::{CodexInput, CodexOptions, CodexSessions, Folder, NOTHING_SAID, ThreadStarted};
use crate::config::DaemonConfig;
use crate::history::{HISTORY_LIMIT, NO_RECORD, codex_conversation};
use crate::hub_client::Hub;
use crate::launch::{InputFrom, MAX_INPUT, Switches, TOO_LONG, error, result};
use crate::log;
use crate::managed::{fork_name, own_clean_env, random_uuid, session_name, shell_input_problem};
use crate::mcp::StartOptions;
use crate::session_args::codex_instructions;
use crate::session_args::{GashoMcp, Tools};
use crate::terminal::SessionTerminal;
use crate::util::{aside, js_len, shown};

/// How often the repository, branch and worktree of Codex's sessions are read again.
const CODEX_DETAILS: Duration = Duration::from_secs(15);
/// How long a folder's past conversations wait for Codex's threads when the app-server is connected: without them by
/// then, Codex's are those it listed the last time (see CodexSessions::history).
const CODEX_HISTORY_WAIT: Duration = Duration::from_secs(2);

/// What `codex app-server daemon start` and `stop` run with: gasho-daemon's own environment, cleaned, and the
/// account's CODEX_HOME (`account`: accounts.rs's env).
fn codex_env(account: &[(String, String)]) -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> = own_clean_env().into_iter().collect();
    env.extend(account.iter().cloned());
    env
}

/// Codex's sessions, which reach the daemon (its folders, the Gasho server) through `me`. Their threads are started
/// with the rule that points to the skill in `plugin_dir`.
pub(super) fn codex_parts(
    cfg: &DaemonConfig,
    accounts: &Arc<crate::accounts::Accounts>,
    hub: &Hub,
    terminals: Arc<dyn SessionTerminal>,
    plugin_dir: Option<&Path>,
    mcp_program: Option<&Path>,
    me: &Arc<OnceLock<Weak<Daemon>>>,
) -> Arc<CodexSessions> {
    let daemon = {
        let me = me.clone();
        move || me.get().and_then(Weak::upgrade)
    };
    let codex_bin = cfg.codex_bin.clone();
    let started = Arc::new(StartedServers::load(cfg.state_dir.join("codex-app-servers.json")));
    CodexSessions::new(CodexOptions {
        file: cfg.state_dir.join("codex-threads.json"),
        version: super::DAEMON_VERSION.into(),
        instructions: {
            let plugin_dir = plugin_dir.map(Path::to_path_buf);
            Arc::new(move |tools| codex_instructions(plugin_dir.as_deref(), tools))
        },
        mcp: mcp_program.map(|p| GashoMcp {
            program: p.to_path_buf(),
            tools: Tools::default(),
            screen: None,
        }),
        mcp_tools: {
            let daemon = daemon.clone();
            Arc::new(move || daemon().map(|d| d.mcp_tools()).unwrap_or_default())
        },
        screen_keys: Some(Arc::new(super::screen::DaemonKeys(Arc::new(daemon.clone())))),
        // Started outside gasho-daemon's service, if it does not run: a restart here must not stop its turns.
        start_server: {
            let (codex_bin, started, accounts) = (codex_bin.clone(), started.clone(), accounts.clone());
            Arc::new(move |id: &str| {
                let (terminals, codex_bin, started) = (terminals.clone(), codex_bin.clone(), started.clone());
                let account = accounts.prepare(crate::accounts::Agent::Codex, id);
                let id = id.to_string();
                Box::pin(async move {
                    let name = format!("gasho-codex-app-server-{}", &random_uuid()[..8]);
                    let command = terminals
                        .in_own_scope(
                            &name,
                            vec![codex_bin, "app-server".into(), "daemon".into(), "start".into()],
                        )
                        .await;
                    let in_scope = command.first().is_some_and(|c| c == "systemd-run");
                    let server = start_codex_server(&command, &codex_env(&account)).await?;
                    if server.started {
                        started.add(&id, &server.socket, in_scope.then_some(name));
                    }
                    Ok(server)
                })
            })
        },
        started_before: started.accounts(),
        // `codex app-server daemon stop` leaves a process in the scope it was started in: the scope is stopped too.
        stop_server: {
            let accounts = accounts.clone();
            Arc::new(move |id: &str| {
                let (codex_bin, started) = (codex_bin.clone(), started.clone());
                let account = accounts.env(crate::accounts::Agent::Codex, id);
                let id = id.to_string();
                Box::pin(async move {
                    let Some(server) = started.take(&id) else { return };
                    if !server.runs().await {
                        log!("Codex's app-server that gasho-daemon started runs no more; one started since is left");
                        return;
                    }
                    let command = vec![codex_bin, "app-server".into(), "daemon".into(), "stop".into()];
                    if let Err(e) = stop_codex_server(&command, &codex_env(&account)).await {
                        log!("could not stop Codex's app-server {e}");
                    }
                    if let Some(scope) = server.scope() {
                        let scope = format!("{scope}.scope");
                        let o = crate::util::Run::default();
                        if let Err(e) = crate::util::run("systemctl", &["--user", "stop", &scope], &o).await {
                            log!("could not stop {scope} {}", e.logged());
                        }
                    }
                })
            })
        },
        default_account: {
            let accounts = accounts.clone();
            Arc::new(move || accounts.default_id(crate::accounts::Agent::Codex))
        },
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
            let (hub, daemon) = (hub.clone(), daemon.clone());
            Arc::new(move |event| {
                if let Some(d) = daemon() {
                    match event.event.as_str() {
                        "UserPromptSubmit" => d.turn_started(&event.session_id),
                        "Stop" => d.commander_ended(&event.session_id, false),
                        "StopFailure" => {
                            d.subtask_stopped(&event.session_id);
                            d.commander_ended(&event.session_id, true);
                        }
                        _ => {}
                    }
                }
                hub.send(DaemonToHub::Hook { event })
            })
        },
        command: {
            let daemon = daemon.clone();
            Arc::new(move |session_id, command| {
                if let Some(d) = daemon() {
                    d.command_started(session_id, command);
                }
            })
        },
        append: {
            let hub = hub.clone();
            Arc::new(move |session_id, entries| hub.send_gained(DaemonToHub::TranscriptAppend { session_id, entries }))
        },
        turn: {
            let daemon = daemon.clone();
            Arc::new(move |session_id, turn| {
                if let Some(d) = daemon() {
                    d.tell_turn(session_id, turn);
                }
            })
        },
        turn_ended: {
            let daemon = daemon.clone();
            Arc::new(move |session_id, reply| {
                if let Some(d) = daemon() {
                    d.title_agent_turn(&session_id, reply);
                }
            })
        },
        models_changed: {
            let daemon = daemon.clone();
            Arc::new(move || {
                if let Some(d) = daemon() {
                    d.emit_capabilities();
                }
            })
        },
        tokens: {
            let daemon = daemon.clone();
            Arc::new(move |session_id, days| {
                if let Some(d) = daemon() {
                    d.record_token_days(&session_id, &days);
                }
            })
        },
        counted_days: Arc::new(move |session_id| {
            daemon()
                .map(|d| d.reading.token_days.lock().unwrap().of(session_id))
                .unwrap_or_default()
        }),
        probe_sandbox: cfg!(target_os = "linux"),
        sandbox_probe_timeout: crate::codex_sandbox::RPC_PROBE_TIMEOUT,
    })
}

impl Daemon {
    /// Loads the sessions of Codex kept from before, and reads their folders again now and then.
    pub(super) async fn start_codex(self: &Arc<Self>) {
        self.codex.load().await;
        every(self, CODEX_DETAILS, |d| async move {
            d.codex.refresh_details().await;
            d.codex.stop_idle().await;
        });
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
                turns,
            } if self.codex.has(&session_id) => spawn(self, move |d| async move {
                let (entries, start, total, error) = d.codex.page(&session_id, before.map(|b| b.0), limit.0).await;
                // The turns are told only to a screen that asks for them; a thread with nothing said has none.
                let turns = (turns == Some(true) && error.is_none())
                    .then(|| d.titled(&session_id, &d.codex.known_turns(&session_id).unwrap_or_default()));
                d.hub.send(DaemonToHub::TranscriptPage {
                    request_id,
                    session_id,
                    entries,
                    start: Int(start),
                    total: Int(total),
                    error,
                    turns,
                });
            }),
            H::SessionSkills { request_id, session_id } if self.codex.has(&session_id) => {
                spawn(self, move |d| async move {
                    let r = d.codex.skills(&session_id).await;
                    reply(&d, request_id, r);
                })
            }
            H::SessionInterrupt { request_id, session_id } if self.codex.has(&session_id) => {
                spawn(self, move |d| async move {
                    let r = d.codex.interrupt(&session_id).await;
                    reply(&d, request_id, r);
                })
            }
            H::SessionStopTask {
                request_id,
                session_id,
                task_id,
            } if self.codex.has(&session_id) => spawn(self, move |d| async move {
                let r = d.codex.stop_task(&session_id, task_id.as_deref()).await;
                reply(&d, request_id, r);
            }),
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
            // Of every session: one that is not Codex's is refused. Only a screen asks for it: neither the control socket
            // (on_control), the tools of Gasho's MCP server nor a plugin has a way to.
            H::SessionSetPermissions {
                request_id,
                session_id,
                permission,
            } => spawn(self, move |d| async move {
                let r = d.set_permissions(&session_id, &permission).await;
                reply(&d, request_id, r);
            }),
            m => return Some(m),
        }
        None
    }

    /// session.setPermissions: changes the permissions of a session of Codex, over its app-server (codex_sessions.rs) or
    /// codex-acp (antigravity.rs), to one of those it offers.
    async fn set_permissions(&self, session_id: &str, permission: &str) -> CommandResult {
        if self.codex.has(session_id) {
            return self.codex.set_permissions(session_id, permission).await;
        }
        if let Some(acp) = self.acp_of(session_id) {
            return acp.set_permissions(session_id, permission).await;
        }
        let started = self.managed().find(session_id).is_some();
        let listed = self.state.lock().unwrap().tracked.contains_key(session_id);
        error(if started || listed {
            NOT_CODEX
        } else {
            crate::antigravity::NO_SESSION
        })
    }

    /// Starts a session of Codex in `cwd`: a new thread of its app-server, at `effort` and on `model` if given (refused
    /// when Codex does not offer it), with the `defaults` of agent.defaults that Codex offers (else Codex's own).
    /// `launched_by` is the session that runs the command (control.rs: caller_session_id), remembered as its parent as a
    /// session of Claude Code's is. It runs with `account`, else with the default.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn launch_codex(
        self: &Arc<Self>,
        cwd: &str,
        name: Option<&str>,
        effort: Option<&str>,
        model: Option<&str>,
        defaults: Option<&AgentDefault>,
        launched_by: Option<&str>,
        chat: bool,
        options: &StartOptions,
        account: Option<String>,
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
        let parent = launched_by.and_then(|id| self.parent_at(id));
        // Over codex-acp while the setting codex-acp is on and codex-acp is found; else over the app-server.
        if crate::settings::read(&self.cfg.state_dir).codex_acp {
            match crate::machine::detect_codex_acp(&self.cfg.codex_acp_bin).await {
                Some(version) => {
                    log!("Codex's session starts over codex-acp {version}");
                    return self
                        .launch_codex_acp(
                            &dir,
                            checked.as_deref(),
                            effort,
                            model,
                            defaults,
                            parent,
                            chat,
                            options,
                            account,
                        )
                        .await;
                }
                None => log!(
                    "codex-acp is not found ({}): Codex's session starts over its app-server",
                    self.cfg.codex_acp_bin
                ),
            }
        }
        match self
            .codex
            .launch(
                &dir,
                checked.as_deref(),
                effort,
                model,
                defaults,
                parent,
                chat,
                options,
                account,
            )
            .await
        {
            Ok(ThreadStarted { thread_id, warning }) => {
                log!(
                    "started Codex's thread {thread_id} in {dir}{}",
                    if chat { " as a chat" } else { "" }
                );
                if chat {
                    self.launched.chat_folders.add(&dir);
                }
                spawn(self, |d| async move { d.refresh_folders().await });
                CommandResult {
                    session_id: Some(thread_id),
                    warning,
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

    /// Starts a session of Codex over codex-acp (codex_acp.rs), with the account `account` (else the default).
    #[allow(clippy::too_many_arguments)]
    async fn launch_codex_acp(
        self: &Arc<Self>,
        dir: &str,
        name: Option<&str>,
        effort: Option<&str>,
        model: Option<&str>,
        defaults: Option<&AgentDefault>,
        parent: Option<gasho_protocol::SessionParent>,
        chat: bool,
        options: &StartOptions,
        account: Option<String>,
    ) -> CommandResult {
        let account = account.unwrap_or_else(|| self.accounts.default_id(crate::accounts::Agent::Codex));
        match self
            .codex_acp
            .start(dir, name, effort, model, defaults, parent, chat, options, Some(account))
            .await
        {
            Ok((session_id, warning)) => {
                log!(
                    "started Codex's session {session_id} over codex-acp in {dir}{}",
                    if chat { " as a chat" } else { "" }
                );
                if chat {
                    self.launched.chat_folders.add(dir);
                }
                spawn(self, |d| async move { d.refresh_folders().await });
                CommandResult {
                    session_id: Some(session_id),
                    warning,
                    ..result(true)
                }
            }
            Err(e) => {
                log!("could not start a session of Codex over codex-acp {e}");
                if shown(&e) == crate::codex_acp::LOGIN {
                    spawn(self, |d| async move { d.refresh_codex().await });
                    return error(e);
                }
                error(format!("Codex のセッションを起動できませんでした：{e}"))
            }
        }
    }

    /// Reads the models Codex offers when they are not known yet: codex-acp's, or without them the app-server's.
    pub(super) async fn read_codex_models(self: &Arc<Self>) -> Result<(), String> {
        if self.codex_models().is_none() {
            self.read_codex_acp_models().await;
        }
        if self.codex_models().is_none() {
            self.codex.read_models_now().await?;
        }
        Ok(())
    }

    /// Reads codex-acp's models while the setting codex-acp is on, codex-acp is found, and they are not known yet
    /// (no session of it has run): in the home folder, with the default account.
    pub(super) async fn read_codex_acp_models(self: &Arc<Self>) {
        if self.codex_acp.models().is_some()
            || !crate::settings::read(&self.cfg.state_dir).codex_acp
            || !self.codex_available()
            || crate::machine::detect_codex_acp(&self.cfg.codex_acp_bin)
                .await
                .is_none()
        {
            return;
        }
        let home = crate::util::home_dir().to_string_lossy().into_owned();
        let account = self.accounts.default_id(crate::accounts::Agent::Codex);
        if let Err(e) = self.codex_acp.read_models(&home, Some(&account)).await {
            log!("could not read codex-acp's models {e}");
        }
    }

    fn codex_info(&self) -> Option<AgentInfo> {
        self.state.lock().unwrap().codex.clone()
    }

    /// Whether Codex was last found installed and logged in. Not looked for again here: a listing or an opening that
    /// is not Codex's would start it otherwise.
    pub(super) fn codex_available(&self) -> bool {
        self.codex_info().map(|c| c.status) == Some(AgentStatus::Available)
    }

    /// Forks a session of Codex (see CodexSessions::fork), under `name` or the session's name with "のフォーク", with
    /// `account` (else the session's). Claude in Chrome is Claude Code's: a copy cannot be asked to have it.
    pub(crate) async fn fork_codex(
        self: &Arc<Self>,
        session_id: &str,
        name: Option<&str>,
        chrome: Option<bool>,
        account: Option<String>,
    ) -> CommandResult {
        if chrome == Some(true) {
            return error("Codex のセッションは、Claude in Chrome つきではフォークできません。");
        }
        let Some(source) = self.codex.sessions().into_iter().find(|s| s.session_id == session_id) else {
            return error("このセッションは見つかりません。");
        };
        let _starting = self.launched.starting.begin(&source.cwd);
        let checked = match fork_named(name, &source) {
            Ok(n) => n,
            Err(e) => return error(e),
        };
        match self.codex.fork(session_id, &checked, account).await {
            Ok(fork_id) => {
                log!(
                    "forked Codex's thread {session_id} as \"{}\" ({fork_id})",
                    aside(&checked)
                );
                CommandResult {
                    session_id: Some(fork_id),
                    ..result(true)
                }
            }
            Err(e) if e == NOTHING_SAID => error(e),
            Err(e) => {
                log!("could not fork Codex's thread {session_id} {e}");
                error(format!("Codex のセッションをフォークできませんでした：{e}"))
            }
        }
    }

    /// Forks a session of Codex over codex-acp (see AgySessions::fork), as fork_codex forks one over the app-server.
    pub(crate) async fn fork_codex_acp(
        self: &Arc<Self>,
        session_id: &str,
        name: Option<&str>,
        chrome: Option<bool>,
        account: Option<String>,
    ) -> CommandResult {
        if chrome == Some(true) {
            return error("Codex のセッションは、Claude in Chrome つきではフォークできません。");
        }
        let Some(source) = self
            .codex_acp
            .sessions()
            .into_iter()
            .find(|s| s.session_id == session_id)
        else {
            return error("このセッションは見つかりません。");
        };
        let _starting = self.launched.starting.begin(&source.cwd);
        let checked = match fork_named(name, &source) {
            Ok(n) => n,
            Err(e) => return error(e),
        };
        match self.codex_acp.fork(session_id, &checked, account).await {
            Ok(fork_id) => {
                log!(
                    "forked Codex's session {session_id} over codex-acp as \"{}\" ({fork_id})",
                    aside(&checked)
                );
                spawn(self, |d| async move { d.refresh_folders().await });
                CommandResult {
                    session_id: Some(fork_id),
                    ..result(true)
                }
            }
            Err(e) => {
                log!("could not fork Codex's session {session_id} over codex-acp {e}");
                error(format!("Codex のセッションをフォークできませんでした：{e}"))
            }
        }
    }

    /// Whether Codex's sessions start over codex-acp now: the setting codex-acp is on, and codex-acp is found. Its past
    /// conversations are then listed and opened again over it too (4rtofl/Gasho.Daemon#347).
    pub(super) async fn codex_acp_used(&self) -> bool {
        crate::settings::read(&self.cfg.state_dir).codex_acp
            && crate::machine::detect_codex_acp(&self.cfg.codex_acp_bin)
                .await
                .is_some()
    }

    /// Codex's threads among a folder's past conversations; none where Codex cannot be used. They keep Claude Code's
    /// waiting only while the app-server is connected, and CODEX_HISTORY_WAIT at most (see CodexSessions::history).
    /// While Codex's sessions start over codex-acp (codex_acp_used), codex-acp lists them (session/list), in the process
    /// of the default account, as Antigravity's are listed: a listing that takes long leaves them out.
    pub(crate) async fn codex_history(self: &Arc<Self>, folder: &str, subfolders: bool) -> Vec<PastConversation> {
        if !self.codex_available() {
            return Vec::new();
        }
        if self.codex_acp_used().await {
            let account = self.accounts.default_id(crate::accounts::Agent::Codex);
            let listed = self.codex_acp.history_as(folder, subfolders, Some(&account));
            return tokio::time::timeout(Duration::from_secs(8), listed)
                .await
                .unwrap_or_default()
                .into_iter()
                // A thread open over the app-server is listed among the sessions.
                .filter(|c| !self.codex.has(&c.session_id))
                .collect();
        }
        self.codex
            .history(folder, subfolders, HISTORY_LIMIT, CODEX_HISTORY_WAIT)
            .await
            .iter()
            .filter_map(codex_conversation)
            // A thread that runs over codex-acp is listed among the sessions, not again among the past conversations.
            .filter(|c| !self.codex_acp.has(&c.session_id))
            .collect()
    }

    /// Opens a thread of Codex among a folder's past conversations again (see CodexSessions::reopen), with `account`
    /// (else the default).
    pub(crate) async fn resume_codex(self: &Arc<Self>, thread_id: &str, account: Option<String>) -> CommandResult {
        // A thread that runs over codex-acp is not opened again over the app-server too.
        if self.codex_acp.has(thread_id) {
            self.codex_acp.wake(thread_id);
            return CommandResult {
                session_id: Some(thread_id.into()),
                ..result(true)
            };
        }
        if !self.codex_available() {
            return error(NO_RECORD);
        }
        let folders = &self.launched.chat_folders;
        // Over codex-acp (session/load) while Codex's sessions start over it: a thread started over the app-server goes
        // on there too, as it is the same thread of Codex.
        if self.codex_acp_used().await {
            let account = account.unwrap_or_else(|| self.accounts.default_id(crate::accounts::Agent::Codex));
            return match self
                .codex_acp
                .reopen(thread_id, &|cwd: &str| folders.contains(cwd), Some(account))
                .await
            {
                Ok(id) => {
                    log!("opened Codex's thread {id} again over codex-acp");
                    spawn(self, |d| async move { d.refresh_folders().await });
                    CommandResult {
                        session_id: Some(id),
                        ..result(true)
                    }
                }
                Err(e) => {
                    log!(
                        "could not open Codex's thread {thread_id} again over codex-acp {e}",
                        e = aside(&e)
                    );
                    error(e)
                }
            };
        }
        // Its folder is known once Codex has told it, right before the thread is opened there.
        let starting = std::sync::Mutex::new(None);
        let chat_folder = |cwd: &str| {
            *starting.lock().unwrap() = Some(self.launched.starting.begin(cwd));
            folders.contains(cwd)
        };
        match self.codex.reopen(thread_id, &chat_folder, account).await {
            Ok(id) => {
                log!("opened Codex's thread {id} again");
                CommandResult {
                    session_id: Some(id),
                    ..result(true)
                }
            }
            Err(e) => {
                log!("could not open Codex's thread {thread_id} again {e}");
                error(e)
            }
        }
    }

    /// An input to a session of Codex, with its files (a message, a command for the shell after "!", or "/compact"), and
    /// with one of Codex's models and effort levels, its Fast and its Plan to switch to.
    /// What only Claude Code can switch stays as it is. A text that starts with "!" runs in the shell only when typed in
    /// Gasho's screen: from the control socket it goes to the model as a message, as it did before Codex's sessions had
    /// the shell, so that a model in Codex's sandbox cannot run commands outside it through `gasho-daemon session send`.
    pub(crate) async fn input_to_codex(
        &self,
        request_id: &str,
        session_id: &str,
        text: &str,
        switches: &Switches,
        files: &[InputFile],
        from: InputFrom,
    ) -> CommandResult {
        let body = crate::js::trim(text);
        if body.is_empty() && files.is_empty() {
            return error("入力が空です。");
        }
        if js_len(body) > MAX_INPUT {
            return error(TOO_LONG);
        }
        let shell = from == InputFrom::Screen;
        if let Some(refused) = shell.then(|| shell_input_problem(body, files.len())).flatten() {
            return error(refused);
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
            id: (!request_id.is_empty()).then(|| request_id.to_string()),
            text: body.to_string(),
            model: switches.agent_model.clone(),
            effort: switches.agent_effort.clone(),
            shell,
            simplify: switches.simplify,
            gassho_mode: switches.gassho_mode,
            fast: switches.fast,
            plan: switches.plan,
            goal: switches.goal,
            orchestration: switches.orchestration,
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
                unapplied: Some([unapplied, r.unapplied.unwrap_or_default()].concat()),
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
            run: self.plugin_run_wire(session_id),
            session_id: session_id.into(),
        })
    }
}

/// The name of a fork of `source`: the one asked for, else the session's name (or its folder's) with "のフォーク".
fn fork_named(name: Option<&str>, source: &gasho_protocol::SessionInfo) -> Result<String, String> {
    let asked = match name.filter(|n| !crate::js::trim(n).is_empty()) {
        Some(n) => n.to_string(),
        None => fork_name(&source.name.clone().filter(|n| !n.is_empty()).unwrap_or_else(|| {
            Path::new(&source.cwd)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        })),
    };
    session_name(&asked)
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

#[cfg(all(test, unix))]
mod tests;
