// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Setting this working server up from a screen (4rtofl/Gasho.Epic#2163): the agents, Git and the GitHub CLI are looked
// at, installed, set and logged in when the Gasho server asks for it, and only then. How each is installed and read is
// crate::tools's; the agents are logged in with their accounts' commands (accounts.rs).
//
// The installations go one at a time, in the order they were asked for: several installers write the same files (the
// shell's settings). One that fails leaves the next ones alone.
//
// What is told of a tool can hold the code of a login and Git's email address. Neither is logged nor written in a file.
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use gasho_protocol::{
    AccountLogin, AgentStatus, CommandResult, DaemonToHub, HubToDaemon, Int, SetupInstall, SetupInstallState,
    SetupTool, SetupToolId,
};
use tokio::sync::oneshot;

use super::{Daemon, spawn};
use crate::accounts::Agent;
use crate::launch::{error, result};
use crate::log;
use crate::machine;
use crate::tools::{self, GhLogin, Sources, name_of};
use crate::util::now_ms;

const TOOLS: [SetupToolId; 6] = [
    SetupToolId::Claude,
    SetupToolId::Codex,
    SetupToolId::Antigravity,
    SetupToolId::Qwen,
    SetupToolId::Git,
    SetupToolId::Gh,
];

/// How long a tool is looked at. The Gasho server waits for setup.get a little longer.
const LOOK: Duration = Duration::from_secs(30);
/// How long the GitHub CLI's login is waited for, which GitHub is asked about.
const GH_LOOK: Duration = Duration::from_secs(15);
/// How long a login of the GitHub CLI may take, as those of the agents.
const LOGIN_TIMEOUT: Duration = Duration::from_secs(10 * 60);

const NO_TOOL: &str = "この種類のソフトは、Gasho からは導入できません。gasho-daemon を更新してください。";
const NO_TERMS: &str =
    "このソフトの規約への同意が無いので、導入しませんでした。規約に同意してから、もう一度試してください。";
const NO_GH: &str = "GitHub CLI が、この working server にありません。先に導入してください。";
const NO_GIT: &str = "Git が、この working server にありません。先に導入してください。";
const NO_LOGIN: &str = "そのログインは、もう終わっています。";

/// The installations and the login of the GitHub CLI.
#[derive(Default)]
pub(crate) struct Tools {
    /// Where the tools come from and go to: Sources::official, but in the tests.
    pub(crate) sources: OnceLock<Sources>,
    /// The installations under way, and those that failed.
    installs: Mutex<HashMap<SetupToolId, SetupInstall>>,
    /// Held by the one that installs.
    turn: tokio::sync::Mutex<()>,
    /// Held while Git's configuration is set.
    git: tokio::sync::Mutex<()>,
    login: Mutex<Option<Login>>,
}

struct Login {
    shown: AccountLogin,
    /// Gives it up; None once it has ended.
    stop: Option<oneshot::Sender<()>>,
}

/// A login that has begun, to be waited for.
type Begun = (GhLogin, String, oneshot::Receiver<()>);

impl Tools {
    fn sources(&self) -> &Sources {
        self.sources.get_or_init(Sources::official)
    }

    fn install_of(&self, id: SetupToolId) -> Option<SetupInstall> {
        self.installs.lock().unwrap().get(&id).cloned()
    }
}

fn under_way(i: &SetupInstall) -> bool {
    i.state != SetupInstallState::Failed
}

/// The answer that has `tool` with it.
fn with_tool(r: CommandResult, tool: SetupTool) -> CommandResult {
    CommandResult {
        setup_tools: Some(vec![tool]),
        ..r
    }
}

fn agent_of(id: SetupToolId) -> Option<Agent> {
    match id {
        SetupToolId::Claude => Some(Agent::Claude),
        SetupToolId::Codex => Some(Agent::Codex),
        SetupToolId::Antigravity => Some(Agent::Antigravity),
        _ => None,
    }
}

impl Daemon {
    /// Answers setup.*; gives back the rest.
    pub(super) fn on_setup_message(self: &Arc<Self>, m: HubToDaemon) -> Option<HubToDaemon> {
        use HubToDaemon as H;
        let reply = |d: &Daemon, request_id, result| d.hub.send(DaemonToHub::CommandResult { request_id, result });
        match m {
            H::SetupGet { request_id } => spawn(self, move |d| async move {
                let [a, b, c, e, f, g] = TOOLS.map(|id| d.setup_tool(id));
                let (a, b, c, e, f, g) = tokio::join!(a, b, c, e, f, g);
                let r = CommandResult {
                    setup_tools: Some(vec![a, b, c, e, f, g]),
                    ..result(true)
                };
                reply(&d, request_id, r);
            }),
            H::SetupInstall {
                request_id,
                tool,
                terms_accepted,
            } => spawn(self, move |d| async move {
                let (r, install) = d.begin_install(tool, terms_accepted == Some(true)).await;
                reply(&d, request_id, r);
                if let Some(again) = install {
                    d.install_tool(tool, again).await;
                }
            }),
            H::SetupGit {
                request_id,
                name,
                email,
            } => spawn(self, move |d| async move {
                let r = d.set_git(&name, &email).await;
                let told = r.setup_tools.clone().filter(|_| r.ok);
                reply(&d, request_id, r);
                for tool in told.into_iter().flatten() {
                    d.hub.send(DaemonToHub::SetupTool { tool });
                }
            }),
            H::SetupGithubLogin { request_id } => spawn(self, move |d| async move {
                match d.begin_github_login().await {
                    Ok((login, begun)) => {
                        let r = CommandResult {
                            login: Some(login),
                            ..result(true)
                        };
                        reply(&d, request_id, r);
                        spawn(&d, |d| async move { d.tell_tool(SetupToolId::Gh).await });
                        d.github_logged_in(begun).await;
                    }
                    Err(e) => reply(&d, request_id, error(e)),
                }
            }),
            H::SetupGithubLoginCancel { request_id, login_id } => {
                let given_up = {
                    let mut login = self.tools.login.lock().unwrap();
                    login.take_if(|l| l.shown.login_id == login_id)
                };
                let Some(given_up) = given_up else {
                    reply(self, request_id, error(NO_LOGIN));
                    return None;
                };
                if let Some(stop) = given_up.stop {
                    log!("GitHub CLI: the login was given up");
                    let _ = stop.send(());
                }
                reply(self, request_id, result(true));
                spawn(self, |d| async move { d.tell_tool(SetupToolId::Gh).await });
            }
            m => return Some(m),
        }
        None
    }

    /// The program of a tool, as gasho-daemon runs it: a path, or a name on PATH.
    fn program_of(&self, id: SetupToolId) -> &str {
        match id {
            SetupToolId::Claude => &self.cfg.claude_bin,
            SetupToolId::Codex => &self.cfg.codex_bin,
            SetupToolId::Antigravity => &self.cfg.agy_bin,
            SetupToolId::Qwen => &self.cfg.qwen_bin,
            SetupToolId::Gh => &self.cfg.gh_bin,
            SetupToolId::Git | SetupToolId::Unrecognized => "git",
        }
    }

    /// A tool as it is now.
    async fn setup_tool(self: &Arc<Self>, id: SetupToolId) -> SetupTool {
        let o = self.tools.sources();
        let mut t = SetupTool {
            can_login: (agent_of(id).is_some() || id == SetupToolId::Gh).then_some(true),
            github_login: None,
            id,
            identity: None,
            install: None,
            installed: false,
            login: None,
            manual_command: None,
            version: None,
        };
        match id {
            SetupToolId::Git => {
                if let Some(git) = tools::git(o).await {
                    t.installed = true;
                    t.version = tools::version(o, &git).await;
                    t.identity = Some(tools::git_identity(o, &git).await);
                }
            }
            _ if !machine::found(self.program_of(id)) => {}
            SetupToolId::Gh => {
                t.installed = true;
                t.version = tools::version(o, &self.cfg.gh_bin).await;
                // Waited for no longer than GH_LOOK, but not stopped: it may be renewing its token.
                let d = self.clone();
                let login = tokio::spawn(async move { tools::gh_login(d.tools.sources(), &d.cfg.gh_bin).await });
                let login = tokio::time::timeout(GH_LOOK, login).await;
                t.login = Some(login.ok().and_then(Result::ok).unwrap_or(AgentStatus::Unknown));
            }
            _ => {
                // None: it went away meanwhile.
                let found = tokio::time::timeout(LOOK, self.look_at_agent(id))
                    .await
                    .unwrap_or(Some((None, AgentStatus::Unknown)));
                if let Some((version, login)) = found {
                    t.installed = true;
                    t.version = version;
                    t.login = Some(login);
                }
            }
        }
        // Read last: what ended while it was looked at is not told as under way.
        t.install = self.tools.install_of(id);
        if id == SetupToolId::Gh {
            t.github_login = self.tools.login.lock().unwrap().as_ref().map(|l| l.shown.clone());
        }
        if !t.installed && !t.install.as_ref().is_some_and(under_way) {
            t.manual_command = tools::needs(o, id).and_then(|n| n.command);
        }
        t
    }

    /// The version of an agent and the login of its default account; None when it is not there.
    async fn look_at_agent(self: &Arc<Self>, id: SetupToolId) -> Option<(Option<String>, AgentStatus)> {
        let bin = self.program_of(id);
        let found = match id {
            SetupToolId::Claude => {
                let default = self.accounts.default_id(Agent::Claude);
                let env = self.accounts.env(Agent::Claude, &default);
                let claude = machine::detect_claude(bin, &env, &self.accounts.claude_json(&default)).await;
                return Some((claude.version, claude.status));
            }
            SetupToolId::Codex => machine::detect_codex(bin, &self.accounts.default_env(Agent::Codex)).await,
            SetupToolId::Antigravity => machine::detect_antigravity(bin, &self.agy_env(None), None, true).await,
            SetupToolId::Qwen => machine::detect_qwen(bin).await.map(|mut q| {
                if q.status == AgentStatus::Available {
                    q.status = tools::qwen_login(&self.tools.sources().home);
                }
                q
            }),
            _ => None,
        };
        found.map(|a| (a.version, a.status))
    }

    /// Tells the screens a tool as it is now.
    async fn tell_tool(self: &Arc<Self>, id: SetupToolId) {
        let tool = self.setup_tool(id).await;
        self.hub.send(DaemonToHub::SetupTool { tool });
    }

    /// What answers setup.install, and, when the installation is to begin (install_tool), whether the program there
    /// does not work.
    async fn begin_install(self: &Arc<Self>, id: SetupToolId, terms: bool) -> (CommandResult, Option<bool>) {
        if id == SetupToolId::Unrecognized {
            return (error(NO_TOOL), None);
        }
        if !terms {
            return (error(NO_TERMS), None);
        }
        let mut t = self.setup_tool(id).await;
        if t.install.as_ref().is_some_and(under_way) {
            return (with_tool(result(true), t), None);
        }
        // One whose installation failed and that tells no version is not taken as installed: it can be tried again.
        let broken = t.installed && t.version.is_none() && t.install.is_some();
        if t.installed && !broken {
            self.tools.installs.lock().unwrap().remove(&id);
            t.install = None;
            return (with_tool(result(true), t), None);
        }
        if let Some(needs) = tools::needs(self.tools.sources(), id) {
            return (with_tool(error(needs.why), t), None);
        }
        let begun = {
            let mut installs = self.tools.installs.lock().unwrap();
            match installs.get(&id).filter(|i| under_way(i)) {
                // Asked for twice at once.
                Some(i) => {
                    t.install = Some(i.clone());
                    false
                }
                None => {
                    let i = SetupInstall {
                        error: None,
                        started_at: Int(now_ms()),
                        state: SetupInstallState::Waiting,
                    };
                    installs.insert(id, i.clone());
                    t.install = Some(i);
                    true
                }
            }
        };
        t.manual_command = None;
        (with_tool(result(true), t), begun.then_some(broken))
    }

    /// The installation of `id` goes on to `state`: told at once.
    fn install_goes_on(&self, id: SetupToolId, state: SetupInstallState) {
        let install = {
            let mut installs = self.tools.installs.lock().unwrap();
            let Some(i) = installs.get_mut(&id) else { return };
            i.state = state;
            i.clone()
        };
        self.hub.send(DaemonToHub::SetupTool {
            tool: SetupTool {
                can_login: (agent_of(id).is_some() || id == SetupToolId::Gh).then_some(true),
                github_login: None,
                id,
                identity: None,
                install: Some(install),
                installed: false,
                login: None,
                manual_command: None,
                version: None,
            },
        });
    }

    /// Installs `id` once its turn comes, and tells how it went. `broken`: in place of a program that does not work.
    async fn install_tool(self: &Arc<Self>, id: SetupToolId, broken: bool) {
        // The other screens hear of it while it waits, too.
        self.install_goes_on(id, SetupInstallState::Waiting);
        let _turn = self.tools.turn.lock().await;
        let name = name_of(id);
        let (o, state_dir, program) = (self.tools.sources(), &self.cfg.state_dir, self.program_of(id));
        let installed = async {
            // Installed meanwhile, or where its installer puts it, but not on gasho-daemon's PATH.
            if !broken && tools::link(o, state_dir, program)? {
                return Ok(());
            }
            log!("installing {name}");
            self.install_goes_on(id, SetupInstallState::Downloading);
            tools::install(o, state_dir, id, || {
                self.install_goes_on(id, SetupInstallState::Installing)
            })
            .await?;
            if tools::link(o, state_dir, program)? {
                return Ok(());
            }
            Err(format!(
                "導入は終わりましたが、gasho-daemon から {program} が見つかりません。"
            ))
        };
        let mut done: Result<(), String> = installed.await;
        let mut t = None;
        if done.is_ok() {
            self.install_goes_on(id, SetupInstallState::Checking);
            let now = self.setup_tool(id).await;
            if now.version.is_none() {
                done = Err("導入は終わりましたが、起動して版を確かめることができませんでした。".into());
            }
            t = Some(now);
        }
        match done {
            Ok(()) => {
                self.tools.installs.lock().unwrap().remove(&id);
                let version = t.as_ref().and_then(|t| t.version.clone()).unwrap_or_default();
                log!("installed {name} {version}");
            }
            Err(e) => {
                log!("could not install {name}: {}", tools::for_log(&e));
                if let Some(i) = self.tools.installs.lock().unwrap().get_mut(&id) {
                    i.state = SetupInstallState::Failed;
                    i.error = Some(e);
                }
            }
        }
        let mut t = match t {
            Some(t) => t,
            None => self.setup_tool(id).await,
        };
        t.install = self.tools.install_of(id);
        let installed = t.installed;
        self.hub.send(DaemonToHub::SetupTool { tool: t });
        if installed {
            // What the screens show of the agents, without waiting for the next look at them.
            spawn(self, move |d| async move {
                match id {
                    SetupToolId::Claude => d.refresh_claude().await,
                    SetupToolId::Codex => d.refresh_codex().await,
                    SetupToolId::Antigravity => d.refresh_antigravity(true).await,
                    SetupToolId::Qwen => d.refresh_qwen().await,
                    _ => {}
                }
            });
        }
    }

    /// Answers setup.git.
    async fn set_git(self: &Arc<Self>, name: &str, email: &str) -> CommandResult {
        let (name, email) = match tools::checked_identity(name, email) {
            Ok(checked) => checked,
            Err(e) => return error(e),
        };
        let _one = self.tools.git.lock().await;
        let o = self.tools.sources();
        let Some(git) = tools::git(o).await else {
            return with_tool(error(NO_GIT), self.setup_tool(SetupToolId::Git).await);
        };
        let set = tools::set_git_identity(o, &git, &name, &email).await;
        // Neither the name nor the address is logged.
        match &set {
            Ok(()) => log!("Git: user.name and user.email were set from Gasho"),
            Err(_) => log!("Git: user.name and user.email could not be set"),
        }
        let r = match set {
            Ok(()) => result(true),
            Err(e) => error(e),
        };
        with_tool(r, self.setup_tool(SetupToolId::Git).await)
    }

    /// Starts logging the GitHub CLI in, in place of the login under way.
    async fn begin_github_login(self: &Arc<Self>) -> Result<(AccountLogin, Begun), String> {
        let gh = &self.cfg.gh_bin;
        if !machine::found(gh) {
            return Err(NO_GH.into());
        }
        let begun = tools::gh_login_start(self.tools.sources(), gh).await.inspect_err(|e| {
            log!("GitHub CLI: no login could be started: {}", tools::for_log(e));
        })?;
        // The code is not logged.
        log!("GitHub CLI: a login has started");
        let shown = AccountLogin {
            error: None,
            login_id: crate::managed::random_uuid(),
            needs_code: false,
            started_at: Int(now_ms()),
            url: begun.url.clone(),
            user_code: Some(begun.code.clone()),
        };
        let (stop, stopped) = oneshot::channel();
        let before = self.tools.login.lock().unwrap().replace(Login {
            shown: shown.clone(),
            stop: Some(stop),
        });
        if let Some(stop) = before.and_then(|l| l.stop) {
            let _ = stop.send(());
        }
        let id = shown.login_id.clone();
        Ok((shown, (begun, id, stopped)))
    }

    /// Waits for a login of the GitHub CLI to end, and tells how it went unless it was given up.
    async fn github_logged_in(self: &Arc<Self>, (mut login, id, stopped): Begun) {
        let ended = tokio::select! {
            r = login.wait() => Some(r),
            _ = stopped => None,
            _ = tokio::time::sleep(LOGIN_TIMEOUT) => Some(Err("時間内にログインが終わらなかったので、やめました。もう一度試してください。".into())),
        };
        login.stop().await;
        let Some(ended) = ended else { return };
        match &ended {
            Ok(()) => log!("GitHub CLI: logged in"),
            Err(e) => log!("GitHub CLI: the login failed: {}", tools::for_log(e)),
        }
        {
            let mut login = self.tools.login.lock().unwrap();
            let Some(l) = login.as_mut().filter(|l| l.shown.login_id == id) else {
                return;
            };
            match ended {
                Ok(()) => *login = None,
                Err(e) => {
                    l.stop = None;
                    l.shown.error = Some(e);
                }
            }
        }
        self.tell_tool(SetupToolId::Gh).await;
    }
}

#[cfg(all(test, unix))]
mod tests;

#[cfg(all(test, windows))]
mod windows_tests;
