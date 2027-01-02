// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Antigravity's sessions in the daemon (4rtofl/Gasho.Daemon#97): finding agy, starting a session, opening a past
// conversation again, and what the Gasho server asks of a session (its conversation, inputs, answers, stopping it).
// The sessions themselves are antigravity.rs's; what agy cannot do is refused here. Qwen Code's sessions
// (4rtofl/Gasho.Daemon#235) go the same way, as another AgySessions of their own flavor.
use std::path::Path;
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

use base64::Engine;
use gasho_protocol::{
    AgentDefault, AgentKind, AgentModel, AgentOperation, AgentStatus, CommandResult, DaemonToHub, HubToDaemon,
    InputFile, Int, PastConversation, PermissionDecision, SessionWire, SessionWireReposItem, SwitchField,
};

use super::{Daemon, every, spawn};
use crate::acp_relay::{AgentCommand, Launch, Relays, process_launch};
use crate::acp_rpc::AcpRpc;
use crate::antigravity::{
    AgyImage, AgyInput, AgyOptions, AgyRelay, AgySessions, AgySwitch, Flavor, LOGIN, QWEN_LOGIN, QWEN_NO_KEY,
    SandboxProbe,
};
use crate::codex_sandbox::{PROBE_TIMEOUT, Probed};
use crate::codex_sessions::Folder;
use crate::config::DaemonConfig;
use crate::history::NO_RECORD;
use crate::hub_client::Hub;
use crate::launch::{InputFrom, Left, MAX_INPUT, Switches, TOO_LONG, error, result, without};
use crate::log;
use crate::managed::{own_clean_env, session_name};
use crate::mcp::StartOptions;
use crate::session_args::{GashoMcp, Tools};
use crate::session_args::{antigravity_instructions, qwen_instructions};
use crate::terminal::SessionTerminal;
use crate::util::{Run, aside, js_len, now_ms, run_both, shown};

/// How often the repository, branch and worktree of Antigravity's sessions are read again.
const AGY_DETAILS: Duration = Duration::from_secs(15);
/// What a session of Antigravity can do from Gasho: switch its thinking level, carry files, offer agy's commands after
/// "/", be told to simplify its replies, be put in the Gassho mode, be put in Plan, and be given a goal. It has no "!" (agy asks before every
/// command), no work in the background, and is not forked: ACP's session/fork has not been tried with the real agy.
const AGY_OPERATIONS: [AgentOperation; 7] = [
    AgentOperation::Effort,
    AgentOperation::Files,
    AgentOperation::Skills,
    AgentOperation::Simplify,
    AgentOperation::GasshoMode,
    AgentOperation::Plan,
    AgentOperation::Goal,
];

/// What a session of Antigravity can do: AGY_OPERATIONS, switch the model once agy's models are known (a session of it
/// has run on this working server), be given the orchestration tools, and be started as a chat.
pub(super) fn agy_operations(models: Option<&[AgentModel]>) -> Vec<AgentOperation> {
    let mut ops = AGY_OPERATIONS.to_vec();
    if models.is_some_and(|m| !m.is_empty()) {
        ops.insert(0, AgentOperation::Model);
    }
    ops.extend([AgentOperation::Orchestration, AgentOperation::Chat]);
    ops
}

/// What a session of Qwen Code can do: AGY_OPERATIONS, and switch the model once its models are known. It is not started
/// as a chat, as Qwen Code has no agent of its own with the web only, as agy has, nor given the orchestration tools.
pub(super) fn qwen_operations(models: Option<&[AgentModel]>) -> Vec<AgentOperation> {
    let mut ops = AGY_OPERATIONS.to_vec();
    if models.is_some_and(|m| !m.is_empty()) {
        ops.insert(0, AgentOperation::Model);
    }
    ops
}

const NOT_INSTALLED: &str = "この working server には Antigravity CLI（agy）が入っていません。https://antigravity.google/ の手順で入れてください。";
const UNKNOWN: &str =
    "Antigravity の状態を確かめられませんでした。working server の端末で agy models を実行して確かめてください。";
const QWEN_NOT_INSTALLED: &str = "この working server には Qwen Code（qwen）が入っていません。working server の端末で npm install -g @qwen-code/qwen-code を実行して入れてください。";
const QWEN_UNKNOWN: &str =
    "Qwen Code の状態を確かめられませんでした。working server の端末で qwen --version を実行して確かめてください。";
const QWEN_NO_CHAT: &str = "Qwen Code のセッションは、チャットとしては起動できません。";

/// The gasho-daemon the hook in agy's hooks file runs: one an update keeps (as `hooks install` writes).
pub(crate) fn agy_hook_program() -> std::path::PathBuf {
    let layout = crate::install::layout_of();
    crate::install::lasting_program(&crate::install::this_install(&layout), &layout)
}

/// The tests' stand-ins for `agy acp`, by the `agy_bin` that names them: the real agy is never run by a test.
#[cfg(test)]
pub(crate) static TEST_AGY: std::sync::Mutex<Vec<(String, crate::acp_rpc::tests::FakeAgy)>> =
    std::sync::Mutex::new(Vec::new());

/// The tests' stand-ins for codex-acp, by the `codex_acp_bin` that names them: the real codex-acp is never run by a
/// test. Each start is told with the environment it would be given (the account's CODEX_HOME).
#[cfg(test)]
pub(crate) type TestCodexAcp = (
    String,
    crate::codex_acp::fake::FakeCodexAcp,
    Arc<std::sync::Mutex<Vec<Vec<(String, String)>>>>,
);
#[cfg(test)]
pub(crate) static TEST_CODEX_ACP: std::sync::Mutex<Vec<TestCodexAcp>> = std::sync::Mutex::new(Vec::new());
/// The environments the processes that read and log in Codex's accounts (accounts_codex_acp) were started with in
/// tests, by codex-acp's bin: kept apart from the sessions' (TEST_CODEX_ACP).
#[cfg(test)]
pub(crate) static TEST_CODEX_ACP_ACCOUNTS: std::sync::Mutex<Vec<TestAccountStart>> = std::sync::Mutex::new(Vec::new());
/// codex-acp's bin, and the environment a process of an account was started with.
#[cfg(test)]
pub(crate) type TestAccountStart = (String, Vec<(String, String)>);

/// The relay of a stand-in for agy runs in the test's process. Another agent has no relay in a test, and runs as
/// gasho-daemon's child: a process of its own would be the test's program.
#[cfg(test)]
fn test_launch(_: Launch) -> Launch {
    use crate::acp_relay::{RelayConfig, Speaks, tests::fake_launch};
    Arc::new(|cfg: RelayConfig| {
        let agy = TEST_AGY
            .lock()
            .unwrap()
            .iter()
            .find(|(b, _)| *b == cfg.bin)
            .map(|(_, f)| f.clone());
        Box::pin(async move {
            let agy = agy.ok_or("no relay in a test")?;
            fake_launch(agy, Arc::new(std::sync::Mutex::new(Speaks::this())))(cfg).await
        })
    })
}

/// codex-acp as Codex's accounts are read and logged in with (accounts/codex_acp.rs): started with an account's
/// environment while the setting codex-acp is on and codex-acp is found, in no folder of a session's.
pub(super) fn accounts_codex_acp(cfg: &DaemonConfig) -> crate::accounts::CodexAcpStart {
    let (state_dir, bin) = (cfg.state_dir.clone(), cfg.codex_acp_bin.clone());
    Arc::new(move |env: &[(String, String)], handler| {
        if !crate::settings::read(&state_dir).codex_acp {
            return None;
        }
        #[cfg(test)]
        if let Some((_, fake, _)) = TEST_CODEX_ACP.lock().unwrap().iter().find(|(b, _, _)| *b == bin) {
            TEST_CODEX_ACP_ACCOUNTS
                .lock()
                .unwrap()
                .push((bin.clone(), env.to_vec()));
            return Some(Ok(fake.connect_with(handler, env)));
        }
        if !crate::machine::codex_acp_found(&bin) {
            return None;
        }
        Some(AcpRpc::spawn(
            crate::codex_acp::CODEX.name,
            &bin,
            &[],
            gasho_os::fs::root(),
            env,
            handler,
        ))
    })
}

/// The environment an agent of `kind` runs with, as gasho-daemon starts it or a relay does (acp_relay.rs): gasho-daemon's
/// own (`own`), with its account's (`account_env`, the account's HOME or CODEX_HOME). agy's hooks are told they run in a
/// session of Gasho's (Gasho's hook asks about writes outside the session's folder only in its sessions), and whether to
/// refuse its writes (`read_only`); a process of codex-acp's chats runs its threads as a chat of Codex runs over the
/// app-server (chat.rs).
pub(crate) fn agent_env(
    kind: AgentKind,
    own: Vec<(String, String)>,
    account_env: &[(String, String)],
    chat: bool,
    read_only: bool,
) -> Vec<(String, String)> {
    let mut env = own;
    env.extend(account_env.iter().cloned());
    match kind {
        AgentKind::Codex if chat => env.push(crate::chat::codex_acp_chat_env()),
        AgentKind::Codex | AgentKind::Qwen => {}
        _ => {
            let session = if read_only { crate::agy_hooks::READ_SESSION } else { "1" };
            env.push((crate::agy_hooks::SESSION_ENV.into(), session.into()));
        }
    }
    env
}

/// Runs /bin/true in Codex's sandbox (`codex sandbox`), in its sandbox_mode `mode` and in `cwd`, with an account's
/// environment: codex-acp has no request to run a command with, as the app-server has (codex_sandbox.rs).
async fn probe_codex_sandbox(bin: &str, account_env: &[(String, String)], mode: &str, cwd: &Path) -> Probed {
    let mut env = own_clean_env();
    env.extend(account_env.iter().cloned());
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let sandbox_mode = format!("sandbox_mode=\"{mode}\"");
    let run = Run {
        cwd: Some(cwd),
        timeout: PROBE_TIMEOUT,
        env: &env,
        own_group: true,
        clear_env: true,
        ..Run::default()
    };
    match run_both(bin, &["sandbox", "-c", &sandbox_mode, "--", "/bin/true"], &run).await {
        Ok(_) => Probed::Works,
        Err(e) => {
            let probed = match e.code {
                Some(code) if !e.not_found && !e.killed && !e.unstarted => Probed::of(code, &e.stderr),
                _ => Probed::Unknown,
            };
            if probed == Probed::Unknown {
                log!("could not probe Codex's sandbox {}", e.logged());
            }
            probed
        }
    }
}

/// The sessions of a flavor's agent (Antigravity's or Qwen Code's), which reach the daemon (its folders, the Gasho
/// server) through `me`. Their conversations are started with the rule that points to the skill in `plugin_dir`.
pub(super) fn acp_parts(
    flavor: &'static Flavor,
    cfg: &DaemonConfig,
    hub: &Hub,
    terminals: Arc<dyn SessionTerminal>,
    plugin_dir: Option<&Path>,
    mcp_program: Option<&Path>,
    me: &Arc<OnceLock<Weak<Daemon>>>,
) -> Arc<AgySessions> {
    let daemon = {
        let me = me.clone();
        move || me.get().and_then(Weak::upgrade)
    };
    let qwen = flavor.kind == AgentKind::Qwen;
    let codex = flavor.kind == AgentKind::Codex;
    let bin = match flavor.kind {
        AgentKind::Qwen => cfg.qwen_bin.clone(),
        AgentKind::Codex => cfg.codex_acp_bin.clone(),
        _ => cfg.agy_bin.clone(),
    };
    let account_env = {
        let daemon = daemon.clone();
        move |account: Option<&str>| -> Result<Vec<(String, String)>, String> {
            let Some(d) = daemon() else {
                return Ok(Vec::new());
            };
            if codex {
                // The account's CODEX_HOME, as Codex's app-server is started with (codex.rs).
                let id = account
                    .map(String::from)
                    .unwrap_or_else(|| d.accounts.default_id(crate::accounts::Agent::Codex));
                Ok(d.accounts.prepare(crate::accounts::Agent::Codex, &id))
            } else {
                match account {
                    Some(id) if d.accounts.has(crate::accounts::Agent::Antigravity, id) => {
                        Ok(d.accounts.prepare(crate::accounts::Agent::Antigravity, id))
                    }
                    Some(_) => Err("このアカウントは保存されていません。".into()),
                    None => Ok(d.agy_env(None)),
                }
            }
        }
    };
    let sandbox_probe: Option<SandboxProbe> = if codex && cfg!(target_os = "linux") {
        let (account_env, codex_bin) = (account_env.clone(), cfg.codex_bin.clone());
        Some(Arc::new(move |mode: &'static str, cwd: &str, account: Option<&str>| {
            let (env, bin, cwd) = (account_env(account), codex_bin.clone(), cwd.to_string());
            Box::pin(async move {
                match env {
                    Ok(env) => probe_codex_sandbox(&bin, &env, mode, Path::new(&cwd)).await,
                    Err(_) => Probed::Unknown,
                }
            })
        }))
    } else {
        None
    };
    // The agent a session runs, and the environment of its account (also in the command's).
    let commands = Arc::new(
        move |cwd: &str,
              chat: bool,
              account: Option<&str>,
              instructions: &str,
              read_only: bool|
              -> Result<(AgentCommand, Vec<(String, String)>), String> {
            let args = if codex {
                Vec::new()
            } else if qwen {
                let mut args = vec!["--acp".to_string()];
                if !instructions.is_empty() {
                    args.extend(["--append-system-prompt".to_string(), instructions.to_string()]);
                }
                args
            } else if chat {
                crate::chat::prepare_agy_chat(Path::new(cwd), &agy_hook_program())
                    .map_err(|e| format!("チャットの設定をフォルダーに書けませんでした：{e}"))?;
                crate::chat::agy_chat_args()
            } else {
                vec!["acp".to_string()]
            };
            let account_env = if qwen { Vec::new() } else { account_env(account)? };
            let env = agent_env(
                flavor.kind,
                own_clean_env().into_iter().collect(),
                &account_env,
                chat,
                read_only,
            );
            Ok((
                AgentCommand {
                    bin: bin.clone(),
                    args,
                    cwd: cwd.into(),
                    env,
                },
                account_env,
            ))
        },
    );
    // A relay is started from this release's gasho-daemon, in a systemd scope of its own as the terminals are.
    let launch: Launch = process_launch(
        crate::install::this_release_program(),
        own_clean_env(),
        Arc::new(move |name: String, command: Vec<String>| {
            let terminals = terminals.clone();
            Box::pin(async move { terminals.in_own_scope(&name, command).await })
        }),
    );
    #[cfg(test)]
    let launch = test_launch(launch);
    AgySessions::new(AgyOptions {
        flavor,
        file: cfg.state_dir.join(match flavor.kind {
            AgentKind::Qwen => "qwen-sessions.json",
            AgentKind::Codex => "codex-acp-sessions.json",
            _ => "antigravity-sessions.json",
        }),
        version: super::DAEMON_VERSION.into(),
        instructions: {
            let plugin_dir = plugin_dir.map(Path::to_path_buf);
            Arc::new(move |tools| {
                if qwen {
                    qwen_instructions(plugin_dir.as_deref(), tools)
                } else if codex {
                    crate::session_args::codex_instructions(plugin_dir.as_deref(), tools)
                } else {
                    antigravity_instructions(plugin_dir.as_deref(), tools)
                }
            })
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
        // The screen tools are Claude Code's, Codex's and Antigravity's (4rtofl/Gasho.Epic#782): Qwen Code asks for
        // the calls of MCP servers in its own way, not tried with them.
        screen_keys: (!qwen).then(|| {
            Arc::new(super::screen::DaemonKeys(Arc::new(daemon.clone()))) as Arc<dyn crate::session_args::ScreenKeys>
        }),
        // `agy acp`, as the person installed it: nothing else is passed to it but, for a chat, its agent (chat.rs),
        // written into the folder first. A chat is not started without it. It runs with the session's account
        // (accounts.rs): one added from Gasho as the HOME of its own. `qwen --acp`, with the rule (and no account).
        // codex-acp, with no arguments: one process runs every session of an account, with its CODEX_HOME, and another
        // its chats, with the config of a chat.
        start: {
            let commands = commands.clone();
            Arc::new(
                move |cwd: &str,
                      chat: bool,
                      account: Option<&str>,
                      instructions: &str,
                      read_only: bool,
                      handler: crate::acp_rpc::Handler|
                      -> Result<Arc<AcpRpc>, String> {
                    let (c, account_env) = commands(cwd, chat, account, instructions, read_only)?;
                    #[cfg(test)]
                    if codex
                        && let Some((_, fake, starts)) =
                            TEST_CODEX_ACP.lock().unwrap().iter().find(|(b, _, _)| *b == c.bin)
                    {
                        starts.lock().unwrap().push(c.env.clone());
                        return Ok(fake.connect_with(handler, &c.env));
                    }
                    #[cfg(test)]
                    if let Some(fake) = TEST_AGY
                        .lock()
                        .unwrap()
                        .iter()
                        .find(|(b, _)| *b == c.bin)
                        .map(|(_, f)| f.clone())
                    {
                        // The tests see the HOME of an account added from Gasho, and what agy's hooks are told of a
                        // session whose writes they refuse, as one more word each.
                        let mut args = c.args.clone();
                        let home = account_env.iter().filter(|(k, _)| k == "HOME");
                        let refused = c.env.iter().filter(|(_, v)| v == crate::agy_hooks::READ_SESSION);
                        args.extend(home.chain(refused).map(|(k, v)| format!("{k}={v}")));
                        return Ok(fake.connect_in(cwd, &args, handler));
                    }
                    let _ = account_env;
                    let words: Vec<&str> = c.args.iter().map(String::as_str).collect();
                    AcpRpc::spawn(flavor.name, &c.bin, &words, cwd, &c.env, handler)
                },
            )
        },
        hook_on: {
            let file = cfg.agy_hooks_file.clone();
            Arc::new(move || crate::agy_hooks::installed(&file, &agy_hook_program()))
        },
        // With the setting acp-relay (on unless it is turned off), in a relay of its own (acp_relay.rs).
        relay: Some(AgyRelay {
            relays: Arc::new(Relays::new(
                cfg.state_dir.join("acp-relays").join(match flavor.kind {
                    AgentKind::Qwen => "qwen",
                    AgentKind::Codex => "codex",
                    _ => "antigravity",
                }),
                launch,
            )),
            on: {
                let state_dir = cfg.state_dir.clone();
                Arc::new(move || crate::settings::read(&state_dir).acp_relay)
            },
            command: Arc::new(move |cwd, chat, account, instructions, read_only| {
                commands(cwd, chat, account, instructions, read_only).map(|(c, _)| c)
            }),
        }),
        resolve_account: (flavor.kind == AgentKind::Antigravity).then(|| {
            let daemon = daemon.clone();
            Arc::new(move |account: Option<&str>| daemon().map(|d| d.agy_account(account)).unwrap_or_default())
                as crate::antigravity::ResolveAccount
        }),
        sandbox_probe,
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
                        // agy ends a turn that stops at a usage limit as one that is done.
                        "Stop" | "StopFailure" => {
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
        logged_out: {
            let daemon = daemon.clone();
            Arc::new(move |account| {
                if let Some(d) = daemon() {
                    match flavor.kind {
                        AgentKind::Qwen => d.acp_logged_out(flavor),
                        // Codex's login is read again, as for its app-server.
                        AgentKind::Codex => {
                            log!(
                                "Codex said it is not logged in ({})",
                                account.unwrap_or("the default account")
                            );
                            spawn(&d, |d| async move { d.refresh_codex().await });
                        }
                        _ => d.antigravity_logged_out(account),
                    }
                }
            })
        },
        models_changed: Arc::new(move || {
            if let Some(d) = daemon() {
                d.emit_capabilities();
            }
        }),
    })
}

/// The type of an image agy can see (PNG, JPEG, GIF or WebP), by its first bytes: its name may say otherwise.
fn image_type(file: &Path) -> Option<&'static str> {
    use std::io::Read;
    let mut head = Vec::new();
    std::fs::File::open(file)
        .and_then(|f| f.take(12).read_to_end(&mut head))
        .ok()?;
    if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if head.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WEBP") {
        Some("image/webp")
    } else {
        None
    }
}

impl Daemon {
    /// The sessions of Antigravity, of Qwen Code, and of Codex over codex-acp.
    pub(super) fn acp_all(&self) -> [&Arc<AgySessions>; 3] {
        [&self.antigravity, &self.qwen, &self.codex_acp]
    }

    /// The sessions (Antigravity's or Qwen Code's) that have this session.
    pub(crate) fn acp_of(&self, session_id: &str) -> Option<&Arc<AgySessions>> {
        self.acp_all().into_iter().find(|a| a.has(session_id))
    }

    /// Whether the session is one of Antigravity's or Qwen Code's.
    pub(crate) fn acp_has(&self, session_id: &str) -> bool {
        self.acp_of(session_id).is_some()
    }

    /// Loads the sessions of Antigravity and Qwen Code kept from before, and reads their folders again now and then.
    pub(super) async fn start_antigravity(self: &Arc<Self>) {
        self.antigravity.load().await;
        self.qwen.load().await;
        self.codex_acp.load().await;
        every(self, AGY_DETAILS, |d| async move {
            tokio::join!(
                d.antigravity.refresh_details(),
                d.qwen.refresh_details(),
                d.codex_acp.refresh_details()
            );
        });
    }

    /// Looks for Qwen Code, and tells the Gasho server when what it found changed.
    pub(super) async fn refresh_qwen(self: &Arc<Self>) {
        let read = self.qwen_read.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        let qwen = crate::machine::detect_qwen(&self.cfg.qwen_bin).await;
        {
            let mut s = self.state.lock().unwrap();
            if read != self.qwen_read.load(std::sync::atomic::Ordering::SeqCst) || s.qwen == qwen {
                return;
            }
            s.qwen = qwen.clone();
        }
        match qwen {
            Some(q) => log!(
                "Qwen Code {}: {}",
                q.version.as_deref().unwrap_or("(version unknown)"),
                q.status
            ),
            None => log!("Qwen Code is not installed"),
        }
        self.emit_capabilities();
    }

    /// Looks for agy, and tells the Gasho server when what it found changed. `check_login`: asks agy whether it is
    /// logged in even when it was before (see detect_antigravity).
    /// Its login is the default account's; while the accounts of Antigravity are managed (accounts.rs), each is read
    /// again too.
    pub(super) async fn refresh_antigravity(self: &Arc<Self>, check_login: bool) {
        use crate::accounts::Agent;
        let read = self.agy_read.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        let before = self.state.lock().unwrap().antigravity.clone();
        let env = self.agy_env(None);
        let agy = crate::machine::detect_antigravity(&self.cfg.agy_bin, &env, before.as_ref(), check_login).await;
        let accounts_changed = if agy.is_some() {
            self.accounts.refresh(Agent::Antigravity).await
        } else {
            self.accounts.forget_states(Agent::Antigravity);
            false
        };
        {
            let mut s = self.state.lock().unwrap();
            if read != self.agy_read.load(std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            if s.antigravity == agy {
                drop(s);
                if accounts_changed {
                    self.emit_capabilities();
                }
                return;
            }
            s.antigravity = agy.clone();
        }
        match agy {
            Some(a) => log!(
                "Antigravity CLI {}: {}",
                a.version.as_deref().unwrap_or("(version unknown)"),
                a.status
            ),
            None => log!("Antigravity CLI is not installed"),
        }
        self.emit_capabilities();
    }

    /// agy said it is not logged in (-32000): told at once, without asking agy again. That of an account other than the
    /// default is read again.
    fn antigravity_logged_out(self: &Arc<Self>, account: Option<&str>) {
        let id = self.agy_account(account);
        if id != self.agy_account(None) {
            log!("Antigravity's account {id} is not logged in");
            spawn(self, |d| async move {
                if d.accounts.refresh(crate::accounts::Agent::Antigravity).await {
                    d.emit_capabilities();
                }
            });
            return;
        }
        self.acp_logged_out(&crate::antigravity::ANTIGRAVITY);
    }

    /// The agent said it is not logged in, or has no model (-32000): told at once, without asking it again.
    fn acp_logged_out(&self, flavor: &Flavor) {
        {
            let mut s = self.state.lock().unwrap();
            let info = if flavor.kind == AgentKind::Qwen {
                s.qwen.as_mut()
            } else {
                s.antigravity.as_mut()
            };
            match info {
                Some(a) if a.status != AgentStatus::LoginRequired => a.status = AgentStatus::LoginRequired,
                _ => return,
            }
        }
        log!("{} is not logged in, or has no model", flavor.name);
        self.emit_capabilities();
    }

    /// The state of a flavor's agent, as last found.
    fn acp_status(&self, flavor: &Flavor) -> Option<AgentStatus> {
        let s = self.state.lock().unwrap();
        let info = if flavor.kind == AgentKind::Qwen {
            s.qwen.as_ref()
        } else {
            s.antigravity.as_ref()
        };
        info.map(|a| a.status)
    }

    fn acp_available(&self, flavor: &Flavor) -> bool {
        self.acp_status(flavor) == Some(AgentStatus::Available)
    }

    /// Answers what the Gasho server asks of a session of Antigravity or Qwen Code; gives back the rest.
    pub(super) fn on_antigravity_message(self: &Arc<Self>, m: HubToDaemon) -> Option<HubToDaemon> {
        use HubToDaemon as H;
        let reply = |d: &Daemon, request_id, result| d.hub.send(DaemonToHub::CommandResult { request_id, result });
        match m {
            H::TranscriptGet {
                request_id,
                session_id,
                before,
                limit,
                turns,
            } if self.acp_has(&session_id) => {
                let acp = self.acp_of(&session_id)?.clone();
                // What Gasho let go of is read from the agent first (codex-acp's _session/read); else answered at once.
                let (id, read) = (session_id.clone(), acp.clone());
                let now = (!acp.reads_older(&session_id)).then(|| acp.page(&session_id, before.map(|b| b.0), limit.0));
                let send = move |d: &Daemon, page: (Vec<gasho_protocol::TranscriptEntry>, i64, i64, Option<String>)| {
                    let (entries, start, total, error) = page;
                    // The turns are told only to a screen that asks for them.
                    let turns = (turns == Some(true) && error.is_none())
                        .then(|| d.titled(&session_id, &acp.turns(&session_id).unwrap_or_default()));
                    d.hub.send(DaemonToHub::TranscriptPage {
                        request_id,
                        session_id,
                        entries,
                        start: Int(start),
                        total: Int(total),
                        error,
                        turns,
                    });
                };
                match now {
                    Some(page) => send(self, page),
                    None => spawn(self, move |d| async move {
                        let page = read.read_page(&id, before.map(|b| b.0), limit.0).await;
                        send(&d, page);
                    }),
                }
            }
            H::SessionSkills { request_id, session_id } if self.acp_has(&session_id) => {
                let r = self.acp_of(&session_id)?.skills(&session_id);
                reply(self, request_id, r);
            }
            H::SessionInterrupt { request_id, session_id } if self.acp_has(&session_id) => {
                spawn(self, move |d| async move {
                    let Some(acp) = d.acp_of(&session_id).cloned() else {
                        return;
                    };
                    let r = acp.interrupt(&session_id).await;
                    reply(&d, request_id, r);
                })
            }
            H::SessionStopTask {
                request_id, session_id, ..
            } if self.acp_has(&session_id) => {
                let name = self.acp_of(&session_id)?.flavor().name;
                reply(
                    self,
                    request_id,
                    error(format!(
                        "{name} のセッションには、バックグラウンドの作業の一覧がありません。"
                    )),
                )
            }
            H::SessionWake { request_id, session_id } if self.acp_has(&session_id) => {
                self.acp_of(&session_id)?.wake(&session_id);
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
            } if self.acp_has(&session_id) => {
                // Not once it is told: what it says to that may come first.
                let at = now_ms();
                let failed =
                    self.acp_of(&session_id)?
                        .answer(&session_id, &permission_id, decision, answers.as_deref());
                if failed.is_none() && decision == PermissionDecision::Deny {
                    self.reroutes.refused(&session_id, at);
                }
                reply(self, request_id, failed.map_or_else(|| result(true), error));
            }
            m => return Some(m),
        }
        None
    }

    /// Puts Gasho's hook into agy's hooks file unless the person took it out (agy_hooks::ensure); what to tell them.
    async fn ensure_agy_hook(&self) -> Option<String> {
        let file = self.cfg.agy_hooks_file.clone();
        let state_dir = self.cfg.state_dir.clone();
        let program = agy_hook_program();
        tokio::task::spawn_blocking(move || crate::agy_hooks::ensure(&file, &state_dir, &program))
            .await
            .ok()
            .flatten()
    }

    /// Starts a session of Antigravity in `cwd`, on `model` if given (refused when agy does not offer it), else on the
    /// default one (agent.defaults) that agy offers, at the thinking level nearest to `effort` if given, else to the
    /// default one (else agy's own). Says why it cannot when agy is not installed or not logged in, and how to mend it.
    /// `account`: the account of Antigravity to start with (Daemon::account_to_start), kept with the session. `flavor`:
    /// Qwen Code's, for a session of it (never as a chat, and with no account). `options`: what else it is given.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn launch_antigravity(
        self: &Arc<Self>,
        flavor: &'static Flavor,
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
        let qwen = flavor.kind == AgentKind::Qwen;
        if qwen && chat {
            return error(QWEN_NO_CHAT);
        }
        let account = account.filter(|_| !qwen);
        let picked = self.agy_account(account.as_deref());
        if qwen {
            // Qwen Code says whether it has a model only when a session starts: it is tried then.
            if self.acp_status(flavor).is_none_or(|s| s == AgentStatus::Unknown) {
                self.refresh_qwen().await;
            }
            match self.acp_status(flavor) {
                None => return error(QWEN_NOT_INSTALLED),
                Some(AgentStatus::Available | AgentStatus::LoginRequired) => {}
                Some(_) => return error(QWEN_UNKNOWN),
            }
        } else if picked == self.agy_account(None) {
            // It may have been installed or logged in to since it was last looked for.
            if !self.acp_available(flavor) {
                self.refresh_antigravity(true).await;
            }
            match self.acp_status(flavor) {
                None => return error(NOT_INSTALLED),
                Some(AgentStatus::LoginRequired) => return error(LOGIN),
                Some(AgentStatus::Available) => {}
                Some(_) => return error(UNKNOWN),
            }
        } else if self.state.lock().unwrap().antigravity.is_none() {
            // Another account's login is told by agy itself, when the session starts.
            return error(NOT_INSTALLED);
        }
        let dir = dir.to_string_lossy().into_owned();
        let parent = launched_by.and_then(|id| self.parent_at(id));
        // Gasho's hook in agy's hooks file, before agy reads it for the new conversation.
        let hooked = if qwen { None } else { self.ensure_agy_hook().await };
        let sessions = if qwen { &self.qwen } else { &self.antigravity };
        match sessions
            .start(
                &dir,
                checked.as_deref(),
                effort,
                model,
                defaults,
                parent,
                chat,
                options,
                (!qwen).then_some(picked),
            )
            .await
        {
            Ok((session_id, warning)) => {
                log!(
                    "started {}'s session {session_id} in {dir}{}",
                    flavor.name,
                    if chat { " as a chat" } else { "" }
                );
                if chat {
                    self.launched.chat_folders.add(&dir);
                }
                let warning = match (hooked, warning) {
                    (Some(h), Some(w)) => Some(format!("{w}\n{h}")),
                    (h, w) => w.or(h),
                };
                spawn(self, |d| async move { d.refresh_folders().await });
                CommandResult {
                    session_id: Some(session_id),
                    warning,
                    ..result(true)
                }
            }
            Err(e) => {
                log!("could not start a session of {} {e}", flavor.name);
                if [LOGIN, QWEN_LOGIN, QWEN_NO_KEY].contains(&shown(&e).as_str()) {
                    return error(e);
                }
                error(format!("{} のセッションを起動できませんでした：{e}", flavor.name))
            }
        }
    }

    pub(crate) fn fork_antigravity(&self, session_id: &str) -> CommandResult {
        let name = self.acp_of(session_id).map_or("Antigravity", |a| a.flavor().name);
        error(format!("{name} のセッションは、フォークできません。"))
    }

    /// Antigravity's and Qwen Code's conversations among a folder's past conversations; none of an agent that cannot
    /// be used.
    pub(crate) async fn antigravity_history(&self, folder: &str, subfolders: bool) -> Vec<PastConversation> {
        let mut all = Vec::new();
        // Codex's are listed by codex_history (over its app-server or codex-acp), once.
        for acp in [&self.antigravity, &self.qwen] {
            if !self.acp_available(acp.flavor()) {
                continue;
            }
            // The agent is started to list them: a listing that takes long leaves them out.
            all.extend(
                tokio::time::timeout(Duration::from_secs(8), acp.history(folder, subfolders))
                    .await
                    .unwrap_or_default(),
            );
        }
        all
    }

    /// Opens a past conversation of Antigravity or Qwen Code again; None when it is not one of their last listings.
    /// `account`: the account of Antigravity it runs with (the default when None), kept while the accounts are managed.
    pub(crate) async fn resume_antigravity(
        self: &Arc<Self>,
        session_id: &str,
        account: Option<&str>,
    ) -> Option<CommandResult> {
        let folders = &self.launched.chat_folders;
        for acp in [&self.antigravity, &self.qwen] {
            if !self.acp_available(acp.flavor()) {
                continue;
            }
            let name = acp.flavor().name;
            let account = (acp.flavor().kind == AgentKind::Antigravity).then(|| self.agy_account(account));
            match acp
                .reopen(session_id, &|cwd: &str| folders.contains(cwd), account)
                .await
            {
                Ok(id) => {
                    log!("opened {name}'s conversation {id} again");
                    return Some(CommandResult {
                        session_id: Some(id),
                        ..result(true)
                    });
                }
                Err(e) if e == NO_RECORD => {}
                Err(e) => {
                    log!(
                        "could not open {name}'s conversation {session_id} again {e}",
                        e = aside(&e)
                    );
                    return Some(error(e));
                }
            }
        }
        None
    }

    /// An input to a session of Antigravity, with its files: images go as images, other files as links to them (a chat
    /// takes images only: it has no tool to read the others with). It switches to one of agy's models and its thinking
    /// levels (`agentModel`, `agentEffort`), or to the thinking level nearest to an effort level of Claude Code's; a
    /// model of Claude Code's has no counterpart.
    pub(crate) async fn input_to_antigravity(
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
        let flavor = self.acp_of(session_id).map(|a| a.flavor());
        // A text after "!" runs in the shell only when typed in Gasho's screen, as for Codex's app-server (codex.rs).
        let shell = from == InputFrom::Screen && flavor.is_some_and(|f| f.shell);
        if let Some(refused) = shell
            .then(|| crate::managed::shell_input_problem(body, files.len()))
            .flatten()
        {
            return error(refused);
        }
        // Codex's effort levels are its own (agentEffort): Claude Code's is not taken, as over its app-server.
        let codex = flavor.is_some_and(|f| f.kind == AgentKind::Codex);
        let unapplied: Vec<SwitchField> = [
            (codex && switches.effort.is_some(), SwitchField::Effort),
            (switches.model.is_some(), SwitchField::Model),
            (switches.ultracode.is_some(), SwitchField::Ultracode),
            (switches.fast.is_some(), SwitchField::Fast),
        ]
        .into_iter()
        .filter_map(|(asked, f)| asked.then_some(f))
        .collect();
        // codex-acp has no /goal.
        let goal = switches.goal && !codex;
        let mut input = AgyInput {
            id: (!request_id.is_empty()).then(|| request_id.to_string()),
            text: if goal {
                format!("/goal {body}")
            } else {
                body.to_string()
            },
            shell,
            simplify: switches.simplify,
            gassho_mode: switches.gassho_mode,
            ..AgyInput::default()
        };
        if !files.is_empty() {
            let paths = match self.save_attachments(session_id, files) {
                Ok(p) => p,
                Err(e) => return error(e),
            };
            if self.acp_chat(session_id) && paths.iter().any(|p| image_type(p).is_none()) {
                for p in &paths {
                    let _ = std::fs::remove_file(p);
                }
                return error(crate::chat::AGY_IMAGES_ONLY);
            }
            for p in paths {
                let path = p.to_string_lossy().into_owned();
                match image_type(&p) {
                    Some(mime) => match std::fs::read(&p) {
                        Ok(bytes) => input.images.push(AgyImage {
                            mime_type: mime.into(),
                            path,
                            data: base64::engine::general_purpose::STANDARD.encode(bytes),
                        }),
                        Err(e) => return error(e.to_string()),
                    },
                    None => input.files.push(path),
                }
            }
        }
        // An effort level this version does not know is left, and said to be.
        let mut unapplied = unapplied;
        if !codex && switches.effort == Some(gasho_protocol::EffortLevel::Unrecognized) {
            unapplied.push(SwitchField::Effort);
        }
        let switch = AgySwitch {
            model: switches.agent_model.clone(),
            agent_effort: switches.agent_effort.clone(),
            effort: switches
                .effort
                .filter(|e| !codex && *e != gasho_protocol::EffortLevel::Unrecognized)
                .map(|e| e.to_string()),
            plan: switches.plan,
            orchestration: switches.orchestration,
        };
        let Some(acp) = self.acp_of(session_id) else {
            return error(crate::antigravity::NO_SESSION);
        };
        let r = acp.input(session_id, input, &switch).await;
        if !r.ok {
            return r;
        }
        let mut left = Left::new();
        if switches.goal && !goal {
            left.push((
                SwitchField::Goal,
                "この Codex（codex-acp）はゴールを使えないため、メッセージとして送りました。".into(),
            ));
        }
        if !unapplied.is_empty() {
            unapplied.extend(r.unapplied.into_iter().flatten());
            return without(
                CommandResult {
                    unapplied: Some(unapplied),
                    ..r
                },
                left,
            );
        }
        without(r, left)
    }

    /// Whether the session, of an agent over ACP, is a chat (chat.rs).
    pub(super) fn acp_chat(&self, session_id: &str) -> bool {
        self.acp_of(session_id).is_some_and(|acp| {
            acp.sessions()
                .iter()
                .any(|s| s.session_id == session_id && s.profile.is_some())
        })
    }

    pub(crate) async fn rename_antigravity(&self, session_id: &str, name: &str) -> CommandResult {
        match session_name(name) {
            Ok(name) => match self.acp_of(session_id) {
                Some(acp) => acp.rename(session_id, &name).await,
                None => error(crate::antigravity::NO_SESSION),
            },
            Err(e) => error(e),
        }
    }

    /// A session of Antigravity as a plugin's call gets it (see plugin_session).
    pub(super) async fn antigravity_plugin_session(&self, session_id: &str) -> Option<SessionWire> {
        let acp = self.acp_of(session_id)?;
        let agent = acp.flavor().kind;
        let info = acp.sessions().into_iter().find(|s| s.session_id == session_id)?;
        let (_, repos, _) = self.folder_details(&info.cwd).await;
        Some(SessionWire {
            agent: Some(agent),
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

#[cfg(all(test, unix))]
mod tests;
