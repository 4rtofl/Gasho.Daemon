// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// gasho-daemon in Rust: what 4rtofl/Gasho.Legacy's apps/daemon (TypeScript) does, moved part by part
// (4rtofl/Gasho.Daemon#11). This version registers the working server, connects to the Gasho server, sends its sessions
// and passes on Claude Code's hooks and status line reports (#2), reads the sessions' conversations, tokens, files and
// git (#3), and starts sessions, types into them, renames, ends and removes them, with `gasho-daemon session`,
// `worktree` and `attach` (#4), hibernates them and brings them back, forks them, opens past conversations again, reads
// the model names, and makes folders and repositories (#5), runs the plugins' daemon parts (#7), is updated from Gasho
// and set up with `service`, `doctor` and `hooks` (#8), is installed by install.sh with `install` (#25), and updates
// itself from the releases on GitHub, from Gasho or with `update` (#26). It reads and writes the same files as the
// TypeScript one.
//
// `run`, as the service after an update, deals with the trial first (self_update.rs): before it reads its settings or
// reaches the network, it counts its start in trial.json, or goes back to the version before and ends with 75 when it
// started before without being confirmed. The TypeScript gasho-daemon goes back to a Rust one, and the other way, only
// because both do this (4rtofl/Gasho.Daemon#8).
mod account_cli;
mod accounts;
mod acp_relay;
mod acp_rpc;
mod agy_hooks;
mod agy_usage;
mod antigravity;
mod asleep;
mod attach;
mod automation_cli;
mod automations;
mod browser;
mod chat;
mod claude_tmp;
mod codex;
mod codex_acp;
mod codex_limits;
mod codex_map;
mod codex_rpc;
mod codex_sessions;
mod codex_tokens;
mod config;
mod control;
mod daemon;
mod dialogs;
mod direct;
mod env_file;
mod fast_setting;
mod files;
mod folders;
mod g2;
mod git;
mod git_graph;
mod github;
mod github_ref_resolve;
mod github_refs;
mod hibernate;
mod history;
mod hook_relay;
mod hooks;
mod hub_client;
mod install;
mod installer;
mod js;
mod launch;
mod machine;
mod managed;
mod mcp;
mod media;
mod mock_agents;
mod model_catalog;
mod models;
mod monitor;
mod orchestration;
mod permissions;
mod plan_usage;
mod plugin_host;
mod plugin_runs;
mod plugins;
mod release;
mod repos;
mod runlog;
mod screen;
mod self_update;
mod senju;
mod session_args;
mod sessions;
mod settings;
mod setup;
mod shells;
mod skills;
mod statusline;
mod steps;
mod terminal;
mod token_days;
mod tokens;
mod tool_hold;
mod tools;
mod transcript;
mod turn_titles;
mod turns;
mod update_cli;
mod util;
mod visuals;
mod wasm_plugins;
mod worktrees;

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use crate::account_cli::{ACCOUNT_USAGE, AccountCliIo, account_command};
use crate::automation_cli::{AUTOMATION_USAGE, AutomationCliIo, automation_command};
use crate::config::{CODE_ENV, credentials_path, load_config, load_credentials, register, save_credentials};
use crate::control::{
    REQUEST_WAIT, SESSION_USAGE, SessionCliIo, WORKTREE_USAGE, WorktreeCliIo, boxed, caller_session_id,
    control_request, control_socket_of, session_command, worktree_command,
};
use crate::daemon::{DAEMON_VERSION, Daemon};
use crate::hooks::SECRET_ENV;
use crate::install::{Install, Layout, command_of, lasting_program, layout_of, this_install, this_program};
use crate::launch::Launched;
use crate::self_update::{UPDATE_EXIT_CODE, UpdateSetup};
use crate::terminal::{SessionTerminals, Terminals, Zellij, native_host};
use crate::update_cli::{UPDATE_USAGE, UpdateCliIo, update_command};
use crate::util::home_dir;

/// `gasho-daemon setting`'s lines of the usage.
const SETTING_USAGE: &str = settings::USAGE;
const DIRECT_USAGE: &str = direct::USAGE;

fn usage(command: &str) -> String {
    format!(
        "usage: {command} <command>
  install [--server URL --code CODE [--name NAME] [--allow-http]]
                                                   install this release in a folder of its own and keep it running
                                                   (a systemd user service on Linux, a launchd agent on macOS),
                                                   taking over from the version installed; install.sh runs it
  register --server URL --code CODE [--name NAME] [--allow-http]
                                                   register this working server with the Gasho server; an http URL of
                                                   a public IP address only with --allow-http
  run                                              start the daemon
  doctor                                           check what the daemon needs on this machine
  service install                                  write the file that keeps the installed version running again,
                                                   and restart it
  service print                                    print the file that keeps the daemon running
  hooks print                                      print the hooks to add to Claude Code settings
  hooks install [--settings FILE]                  merge the hooks into FILE (default ~/.claude/settings.json)
  hooks relay URL                                  pass a hook (JSON on stdin) to the daemon at URL and print its
                                                   answer; the hooks' command
  antigravity-hooks print                          print the entry Gasho puts into agy's hooks file
  antigravity-hooks install                        put it into ~/.gemini/config/hooks.json (GASHO_AGY_HOOKS_FILE to
                                                   change), also after uninstall or when it was turned off; the daemon
                                                   puts it in by itself when it starts a session of Antigravity
  antigravity-hooks uninstall                      take it out, and keep the daemon from putting it back
  antigravity-hook                                 answer agy's PreToolUse (JSON on stdin): asks about a file written
                                                   outside the session's folder; the hook's command
  attach [NAME]                                    show the terminal of a session Gasho started, and type into it
                                                   (Ctrl+] leaves it running); without NAME, list the terminals
{SESSION_USAGE}
{WORKTREE_USAGE}
{AUTOMATION_USAGE}
{ACCOUNT_USAGE}
{UPDATE_USAGE}
{SETTING_USAGE}
{DIRECT_USAGE}
  mcp                                              serve Gasho's MCP server on stdio (visual_guide, visual_check,
                                                   set_steps, g2_guide, g2_check); the sessions Gasho starts are given it
  version                                          print the version

install and register take the code from {CODE_ENV} too, when there is no --code.
The registration is stored in {} (GASHO_DAEMON_CONFIG to change).
Settings such as {SECRET_ENV} can go in daemon.env beside it (NAME=value per line); every command reads it.
The hooks send {SECRET_ENV} (if set) as daemon.env has it when they run; the daemon checks it.",
        credentials_path().display()
    )
}

/// This machine's name (`os.hostname()`).
pub(crate) fn hostname() -> String {
    let mut buf = [0u8; 256];
    // SAFETY: gethostname writes at most `buf.len()` bytes into `buf`.
    if unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) } != 0 {
        return String::new();
    }
    let end = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

/// The state folder: beside the registration.
fn state_dir() -> PathBuf {
    credentials_path().parent().map(Path::to_path_buf).unwrap_or_default()
}

/// The runtime of the daemon and of the commands: one thread, on which every process is started. On macOS, std opens a
/// pipe and only then marks it close-on-exec: a process that another thread started in between would have the pipe too,
/// and what reads it would wait until that process ends (4rtofl/Gasho.Epic#1682). So no process is started on another
/// thread (spawn_blocking, std::thread) either.
fn runtime() -> Result<tokio::runtime::Runtime, String> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())
}

/// What the daemon keeps of the sessions Gasho starts: their terminals (gasho-terminal-host beside this program),
/// managed.json, and the plugin they are started with.
fn launched(cfg: &config::DaemonConfig) -> Launched {
    let env = managed::own_clean_env();
    let host = native_host();
    let terminals = SessionTerminals::new(
        Terminals::new(&cfg.state_dir, env.clone(), host.clone(), true),
        Zellij::new(&env),
    );
    let plugin_dir = session_args::plugin_dir();
    if plugin_dir.is_none() {
        log!("no claude-plugin beside gasho-daemon; sessions start without the skill to launch sessions in worktrees");
    }
    Launched::new(
        Arc::new(terminals),
        cfg.state_dir.join("managed.json"),
        host,
        plugin_dir,
    )
}

fn this_platform() -> String {
    crate::install::machine()
        .split('-')
        .next()
        .unwrap_or_default()
        .to_string()
}

/// The Node.js the service runs the TypeScript gasho-daemon with (when `current` goes back to it), as a path Homebrew
/// keeps across its versions (setup.rs). "node" when there is none.
fn service_node() -> String {
    let node = self_update::node_of();
    let real = setup::realpath(&node).unwrap_or(node);
    setup::stable_node(&real, &setup::realpath)
}

/// The service's file (a systemd unit, a launchd agent) that runs gasho-daemon as `how` says.
fn service_text(how: &Install, layout: &Layout, command: &str) -> Result<String, String> {
    let home = home_dir();
    let node = service_node();
    let (argv, cwd) = install::service_command(how, &node, &home, layout);
    let path = setup::service_path(&node, std::env::var("PATH").ok().as_deref());
    let input = setup::ServiceInput {
        argv: &argv,
        cwd: &cwd.to_string_lossy(),
        path: &path,
        home: &home.to_string_lossy(),
    };
    if cfg!(target_os = "linux") {
        return Ok(setup::systemd_unit(&input));
    }
    if cfg!(target_os = "macos") {
        return Ok(setup::launchd_plist(&input));
    }
    Err(format!(
        "no service file for {}; run the daemon with: {command} run",
        this_platform()
    ))
}

/// The name of the user running this (`os.userInfo().username`).
fn user_name() -> String {
    // SAFETY: getpwuid returns a pointer into static storage (or null), read at once here.
    unsafe {
        let pw = libc::getpwuid(libc::getuid());
        if pw.is_null() || (*pw).pw_name.is_null() {
            return std::env::var("USER").unwrap_or_default();
        }
        std::ffi::CStr::from_ptr((*pw).pw_name).to_string_lossy().into_owned()
    }
}

/// On Linux, a user service stops when its user logs out, unless lingering is on.
fn linger_hint() {
    if !cfg!(target_os = "linux") {
        return;
    }
    let user = user_name();
    let linger = std::process::Command::new("loginctl")
        .args(["show-user", &user, "-p", "Linger", "--value"])
        .stderr(std::process::Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    if linger == "no" {
        println!("to keep it running while you are logged out: loginctl enable-linger {user}");
    }
}

fn service_file_or_err(command: &str) -> Result<PathBuf, String> {
    setup::service_file(&home_dir())
        .ok_or_else(|| format!("no service for {}; run the daemon with: {command} run", this_platform()))
}

/// `service install`: writes the service's file again for the version installed (`current`, as `gasho-daemon
/// install` set it up) or, built from a clone, for this program, and has the service manager (re)start the daemon with
/// it. It installs nothing: install.sh does.
fn service_install(install: &Install, layout: &Layout, command: &str) -> Result<(), String> {
    let file = service_file_or_err(command)?;
    let text = service_text(install, layout, command)?;
    // The copy launchd starts (macOS): current's gasho-daemon, or this one when current has none (the TypeScript one).
    let current = install::binary_in(&layout.current);
    let program = if install::executable(&current) {
        std::fs::canonicalize(&current).unwrap_or(current)
    } else {
        this_program()
    };
    installer::place_copy_for(layout, &text, &program)?;
    installer::write_service_file(&file, &text)?;
    installer::activate(&file)?;
    println!(
        "{}",
        match install {
            Install::Managed { version } =>
                format!("gasho-daemon {version} runs as a service; Gasho can update it from now on"),
            Install::Repo { .. } => "gasho-daemon runs as a service (from this clone)".into(),
        }
    );
    linger_hint();
    Ok(())
}

/// Registers with the Gasho server and saves the registration.
fn register_with(server: &str, code: &str, name: Option<String>, allow_http: bool) -> Result<(), String> {
    let name = name
        .or_else(|| std::env::var("GASHO_MACHINE").ok())
        .unwrap_or_else(hostname);
    let creds = register(server, code, &name, allow_http)?;
    let file = credentials_path();
    save_credentials(&file, &creds).map_err(|e| format!("{}: {e}", file.display()))?;
    println!(
        "registered \"{}\" ({}) with {}",
        creds.name, creds.machine_id, creds.server
    );
    println!("saved to {}", file.display());
    if let Some(notice) = config::http_notice(&creds.server) {
        println!("{notice}");
    }
    Ok(())
}

/// Whether the daemon's hook server answers (it runs), waiting up to `wait` for it. `older`: a version that may be from
/// before the hook socket, and listens on the port alone.
async fn wait_listening(wait: std::time::Duration, older: bool) -> bool {
    let Ok(port) = config::hook_port() else { return false };
    let socket = hooks::hook_socket_of(&state_dir(), port);
    let until = tokio::time::Instant::now() + wait;
    loop {
        if tokio::net::UnixStream::connect(&socket).await.is_ok()
            || (older && tokio::net::TcpStream::connect(("127.0.0.1", port)).await.is_ok())
        {
            return true;
        }
        if tokio::time::Instant::now() >= until {
            return false;
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
}

/// `install` (installer.rs): run from what install.sh unpacked. `env_code` is the registration code of the environment.
async fn install_release(args: &[String], env_code: Option<String>, layout: &Layout) -> Result<ExitCode, String> {
    let a = installer::parse_args(args, env_code).map_err(|e| format!("{e}\n\n{}", usage(PROGRAM_NAME)))?;
    let version = DAEMON_VERSION;
    let command = PROGRAM_NAME;
    let file = service_file_or_err(command)?;
    let home = home_dir();
    let program = this_program();
    let from = program.parent().map(Path::to_path_buf).unwrap_or_default();
    let found = installer::found(layout, version);

    // Registered first: a wrong code changes nothing.
    if let (Some(server), Some(code)) = (&a.server, &a.code) {
        register_with(server, code, a.name.clone(), a.allow_http)?;
    }
    // Or it runs without a Gasho server, for the screens of this machine.
    let registered = load_credentials(&credentials_path()).is_ok() || direct::enabled(&state_dir());

    println!("installing gasho-daemon {version} in {}", layout.versions.display());
    let node = service_node();
    let dir = installer::place_release(layout, version, &from)?;
    let checked = self_update::check_version(&dir, version, &node).await;
    checked.map_err(|e| util::shown(&e))?;

    match installer::link_bin(layout, &home).map_err(|e| format!("{}: {e}", installer::bin_dir(&home).display()))? {
        installer::BinLink::Linked(link) => println!(
            "linked {} to {}",
            link.display(),
            install::binary_in(&layout.current).display()
        ),
        installer::BinLink::Taken(link) => println!(
            "left {} as it is (it is not a link); run {} instead",
            link.display(),
            install::binary_in(&layout.current).display()
        ),
    }
    let bin = installer::bin_dir(&home);
    if !installer::on_path(&bin, &std::env::var("PATH").unwrap_or_default()) {
        let shell = std::env::var("SHELL").unwrap_or_default();
        let zdotdir = std::env::var("ZDOTDIR").ok();
        let (rc, line) = installer::rc_for(&home, &shell, zdotdir.as_deref(), cfg!(target_os = "macos"));
        match installer::add_line(&rc, &line) {
            Ok(true) => println!("added {} to PATH in {}", bin.display(), rc.display()),
            Ok(false) => println!("{} puts {} on PATH already", rc.display(), bin.display()),
            Err(e) => println!("could not add {} to PATH in {}: {e}", bin.display(), rc.display()),
        }
        println!("open a new shell to use gasho-daemon (or run: {line})");
    }

    let managed = installer::managed(version);
    let text = service_text(&managed, layout, command)?;
    installer::place_copy_for(layout, &text, &install::binary_in(&dir))?;
    let mut code = ExitCode::SUCCESS;
    match found {
        installer::Found::This => {
            let changed = installer::write_service_file(&file, &text)?;
            if changed && registered {
                installer::activate(&file)?;
                println!(
                    "gasho-daemon {version} was installed already; restarted it with the service's file written again"
                );
            } else {
                println!("gasho-daemon {version} is installed already");
            }
        }
        installer::Found::Other(before) if registered => {
            let since = util::now_ms();
            installer::take_over(layout, &file, &text, &before, version, since, &installer::activate)?;
            let trial_ms = self_update::trial_ms_of(std::env::var("GASHO_DAEMON_PROBATION_MS").ok().as_deref());
            let wait = installer::trial_wait(trial_ms);
            println!(
                "waiting for gasho-daemon {version} to start and be confirmed (its trial takes {} s; up to {} s)",
                trial_ms / 1000,
                wait.as_secs()
            );
            match installer::wait_for_trial(layout, &before, version, since, wait).await {
                Some(installer::TrialEnd::Confirmed) => println!("gasho-daemon {version} runs and is confirmed"),
                Some(installer::TrialEnd::RolledBack { error }) => {
                    println!(
                        "gasho-daemon {version} did not start well, so it went back to {before}: {}",
                        error.unwrap_or_else(|| "no reason recorded".into())
                    );
                    println!("see the log: {}", installer::log_hint(&home));
                    // The version before starts once the service manager starts it again (systemd waits 5 s).
                    wait_listening(std::time::Duration::from_secs(30), true).await;
                    code = ExitCode::from(installer::EXIT_ROLLED_BACK);
                }
                None => {
                    println!(
                        "gasho-daemon {version} is not confirmed yet; it goes back to {before} by itself if it does not start well. See the log: {}",
                        installer::log_hint(&home)
                    );
                    code = ExitCode::from(installer::EXIT_UNSETTLED);
                }
            }
        }
        installer::Found::Other(_) | installer::Found::Nothing => {
            installer::write_service_file(&file, &text)?;
            self_update::switch_to(layout, version).map_err(|e| format!("{}: {e}", layout.current.display()))?;
            if registered {
                installer::activate(&file)?;
                println!("gasho-daemon {version} runs as a service");
                wait_listening(std::time::Duration::from_secs(15), false).await;
            } else {
                println!(
                    "gasho-daemon {version} is installed; register this machine to start it:\n  {command} register --server http://<Gasho server>:7742 --code <code>"
                );
            }
        }
    }
    linger_hint();
    println!();
    // What hooks install writes from now on: `current`'s gasho-daemon.
    let hooks_program = lasting_program(
        &Install::Managed {
            version: version.into(),
        },
        layout,
    );
    let checks = doctor_checks(command, &hooks_program).await?;
    println!("{}", setup::format_checks(&checks, version));
    Ok(code)
}

/// On macOS, the service's gasho-daemon runs from its copy at a path that stays across versions, for macOS to keep what
/// the user allowed it (install::place_service_copy). launchd starts the copy itself, which becomes the version
/// `current` links to (install::copy_start); an agent of the form before, until launchd loads it again, starts
/// current's gasho-daemon, which puts a copy of itself there and runs it. Before the trial (start_on_trial): a start
/// counted before it would be counted again by the copy, and taken for a failure. Returns only when it runs as it is.
fn run_from_service_copy(layout: &Layout) {
    use std::os::unix::process::CommandExt;
    let program = this_program();
    let args = || std::env::args_os().skip(1);
    if !install::is_service_copy(&program, layout) {
        match install::place_service_copy(&program, layout) {
            Ok(None) => {}
            Ok(Some(copy)) => {
                let e = std::process::Command::new(&copy).args(args()).exec();
                log!(
                    "could not run {}: {e}; running from the version's folder",
                    copy.display()
                );
            }
            Err(e) => log!(
                "could not copy gasho-daemon to {}: {e}; running from the version's folder",
                layout.service_copy.display()
            ),
        }
        return;
    }
    match install::copy_start(layout, DAEMON_VERSION) {
        install::CopyStart::Run => {}
        install::CopyStart::Replace(current) => {
            match install::place_service_copy(&current, layout) {
                Ok(_) => {
                    let e = std::process::Command::new(&layout.service_copy).args(args()).exec();
                    log!("could not run {}: {e}", layout.service_copy.display());
                }
                Err(e) => log!(
                    "could not copy {} to {}: {e}",
                    current.display(),
                    layout.service_copy.display()
                ),
            }
            // From its version's folder: macOS still takes the copy for the program launchd started.
            let e = std::process::Command::new(&current).args(args()).exec();
            log!(
                "could not run {}: {e}; running {DAEMON_VERSION} as it is",
                current.display()
            );
        }
        install::CopyStart::TypeScript(cli) => {
            let e = std::process::Command::new(self_update::node_of())
                .arg(&cli)
                .args(args())
                .exec();
            log!(
                "could not run {} on Node.js: {e}; running {DAEMON_VERSION} as it is",
                cli.display()
            );
        }
    }
}

/// Takes the state folder, made when it is not there (no registration made it), for this gasho-daemon until its process
/// ends, however it ends: the lock of a file there,
/// which stays when gasho-daemon ends (removed, two started at once could each lock a file of their own). What
/// gasho-daemon starts does not get the file (std opens it close-on-exec). Err: another gasho-daemon has the folder.
/// Where it cannot be locked, gasho-daemon goes on without, and says so in the log. A version before the lock is found
/// by its sockets (Daemon::start_hooks).
fn lock_state(state_dir: &Path) -> Result<(), String> {
    use std::fs::TryLockError;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    let path = state_dir.join("daemon.lock");
    let locked = std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(state_dir)
        .and_then(|()| {
            std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .mode(0o600)
                .open(&path)
        })
        .map_err(TryLockError::Error)
        .and_then(|file| file.try_lock().map(|()| file));
    match locked {
        // Never closed: the lock goes with the process.
        Ok(file) => std::mem::forget(file),
        Err(TryLockError::WouldBlock) => {
            return Err(format!(
                "another gasho-daemon runs with this state folder ({} is locked)",
                path.display()
            ));
        }
        Err(TryLockError::Error(e)) => log!(
            "cannot lock {}: {e}; another gasho-daemon with this state folder may not be noticed",
            path.display()
        ),
    }
    Ok(())
}

/// `run`, with its log (runlog.rs): the start, why it could not start or go on, and the end.
fn run_daemon(install: &Install, layout: &Layout) -> Result<ExitCode, String> {
    // Before the log and the runtime, whose threads read the environment.
    if let Some(state_dir) = credentials_path().parent() {
        tools::own_bin_on_path(state_dir);
    }
    runlog::open();
    runlog::started(install);
    let ended = run_logged(install, layout);
    if let Err(e) = &ended {
        log_error!("cannot start: {e}");
    }
    runlog::stopped(*ended.as_ref().unwrap_or(&1));
    ended.map(|code| ExitCode::from(code as u8))
}

/// The trial first (see the top of this file), then the daemon; gives the exit code. A stop by the service manager, kill
/// or Ctrl+C is taken from before the start is counted, so that one right after it is not taken for a failure.
fn run_logged(install: &Install, layout: &Layout) -> Result<i32, String> {
    match util::raise_open_files() {
        Ok(Some((from, to))) => log!("raised the limit of open files from {from} to {to}"),
        Ok(None) => {}
        Err(e) => log!("could not raise the limit of open files: {e}"),
    }
    let service = self_update::run_as_service();
    let counted = matches!(install, Install::Managed { .. }) && service;
    let rt = runtime()?;
    rt.block_on(async {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate()).map_err(|e| e.to_string())?;
        let mut int = signal(SignalKind::interrupt()).map_err(|e| e.to_string())?;
        let on_stop = layout.clone();
        tokio::spawn(async move {
            tokio::select! {
                _ = term.recv() => {}
                _ = int.recv() => {}
            }
            // On trial, a stop is no failure: the next start tries this version again.
            if counted {
                self_update::stopped_on_trial(&on_stop, DAEMON_VERSION);
            }
            match daemon::RUNNING.get().and_then(std::sync::Weak::upgrade) {
                Some(d) => d.quit(0).await,
                None => {
                    runlog::stopped(0);
                    std::process::exit(0)
                }
            }
        });
        // After an update, a version on trial that ended before it was confirmed goes back first.
        if counted && self_update::start_on_trial(layout, DAEMON_VERSION, &|s| log!("{s}"), util::now_ms()).is_some() {
            // The version before may have no `hooks relay`: the hooks must not fail at each of its hooks.
            hooks::fit_hooks_to_current(layout, &|s| log!("{s}"));
            return Ok(UPDATE_EXIT_CODE);
        }
        // Why it could not start, for the version before to show once it has gone back.
        let failed = |e: String| {
            if counted {
                self_update::record_failure(layout, DAEMON_VERSION, &e, util::now_ms());
            }
            e
        };
        // Without a registration it runs all the same: a screen may connect directly (direct.rs).
        let (mut cfg, server) = match direct::start_of(&credentials_path()).map_err(failed)? {
            direct::Start::Registered(creds) => {
                runlog::hide(&creds.token);
                (load_config(&creds).map_err(failed)?, Some(creds.server))
            }
            direct::Start::Direct(id) => (config::load_direct_config(&id).map_err(failed)?, None),
        };
        if let Some(secret) = &cfg.hook_secret {
            runlog::hide(secret);
        }
        // Before anything of the state folder is read or changed: another gasho-daemon may be at it.
        if let Err(e) = lock_state(&cfg.state_dir) {
            log!("cannot start: {}", failed(e));
            return Ok(1);
        }
        // The mock agents in place of the real ones, when asked for (mock_agents.rs).
        let args: Vec<String> = std::env::args().skip(1).collect();
        if mock_agents::enabled(std::env::var(mock_agents::ENABLE_ENV).ok().as_deref(), &args) {
            let folder = mock_agents::sample_folder();
            let delay = std::env::var(mock_agents::DELAY_ENV).ok();
            let program = lasting_program(install, layout);
            let home = mock_agents::prepare(&mut cfg, &program, &folder, delay.as_deref()).map_err(failed)?;
            log!(
                "mock agents are on: Claude Code, Codex and Antigravity are mocks in {}; their samples are in {folder}",
                home.display()
            );
            // The mock Senjus, for the screen tools (mock_agents/senju.rs).
            if let Some(server) = server {
                mock_agents::senju::start(home, server);
            }
        }
        let mut launched = launched(&cfg);
        // The sessions run Gasho's MCP server by the program that stays across updates.
        let mcp_program = lasting_program(install, layout);
        launched.mcp_program = (!mcp_program.as_os_str().is_empty()).then_some(mcp_program);
        let service_file = setup::service_file(&home_dir()).filter(|_| matches!(install, Install::Managed { .. }));
        let update = UpdateSetup {
            install: install.clone(),
            layout: layout.clone(),
            service,
            service_file,
        };
        Ok(Daemon::run(cfg, launched, update).await)
    })
}

/// The command the messages of `install` give: the link in ~/.local/bin.
const PROGRAM_NAME: &str = install::PROGRAM;

/// `doctor`'s checks, with `command` in its hints.
async fn doctor_checks(command: &str, hooks_program: &Path) -> Result<Vec<setup::Check>, String> {
    let claude_bin = std::env::var("GASHO_CLAUDE_BIN").unwrap_or_else(|_| "claude".into());
    let gh_bin = std::env::var("GASHO_GH_BIN").unwrap_or_else(|_| "gh".into());
    let claude_dir = std::env::var_os("GASHO_CLAUDE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".claude"));
    let settings_file = claude_dir.join("settings.json");
    let service_file = setup::service_file(&home_dir());
    let node = self_update::node_of();
    let host = native_host();
    let hook_port = config::hook_port()?;
    let hook_socket = hooks::hook_socket_of(&state_dir(), hook_port);
    let status = control_request(
        &control_socket_of(&state_dir()),
        &serde_json::json!({ "op": "daemon.status" }),
        std::time::Duration::from_secs(5),
    )
    .await
    .ok();
    let input = setup::DoctorInput {
        claude_bin: &claude_bin,
        gh_bin: &gh_bin,
        hook_port,
        hook_socket: &hook_socket,
        status: status.as_ref(),
        settings_file: &settings_file,
        service_file: service_file.as_deref(),
        command,
        node: &node,
        terminal_host: &host,
        hooks_program,
    };
    let mut checks = setup::doctor(&input).await;
    checks.push(setup::modes_check(&state_dir()));
    let agy_bin = std::env::var("GASHO_AGY_BIN")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "agy".into());
    let agy = Path::new(&agy_bin).is_file() || self_update::which(&agy_bin).is_some();
    if let Some(c) = agy_hooks::check(&agy_hooks::default_file(), &state_dir(), hooks_program, agy) {
        checks.push(c);
    }
    Ok(checks)
}

/// daemon.env, next to the registration.
fn env_file_path() -> Option<PathBuf> {
    credentials_path().parent().map(|d| d.join("daemon.env"))
}

fn main() -> ExitCode {
    // agy runs it at each write of a file, and lets the write through if it fails: before anything that could.
    if std::env::args().nth(1).as_deref() == Some(agy_hooks::HOOK_WORDS[0]) {
        agy_hooks::hook_main();
        return ExitCode::SUCCESS;
    }
    // The daemon's own settings, read by every command; a value set in the shell wins.
    if let Some(file) = env_file_path()
        && let Err(e) = env_file::load(&file)
    {
        // Not eprintln!, which panics when it cannot be written (util::print_log): the service comes here at each start.
        let _ = writeln!(std::io::stderr(), "could not read {}: {e}", file.display());
    }
    // For `install` and `register`; no command hands it on to what it starts.
    let env_code = config::take_code();
    // Nor what gasho-daemon hands to itself as it runs anew.
    direct::take_children();
    let args: Vec<String> = std::env::args().skip(1).collect();
    // How this copy was installed (built from a clone, or by `gasho-daemon install`): the command to suggest and what a
    // service runs.
    let layout = layout_of();
    let install = this_install(&layout);
    let command = command_of(&install);
    let usage = || usage(&command);
    let opt = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let result: Result<ExitCode, String> = match args.first().map(String::as_str).unwrap_or("run") {
        "register" => (|| {
            let (Some(server), Some(code)) = (opt("--server"), opt("--code").or(env_code)) else {
                return Err(usage());
            };
            let allow_http = args.iter().any(|a| a == "--allow-http");
            register_with(&server, &code, opt("--name"), allow_http)?;
            // Installed by `gasho-daemon install` without a registration: its service starts now.
            if let Some(file) = setup::service_file(&home_dir()).filter(|f| f.exists())
                && self_update::current_version(&layout).is_some()
            {
                installer::activate(&file)?;
                println!("started the service ({})", file.display());
            }
            Ok(ExitCode::SUCCESS)
        })(),
        "install" => runtime().and_then(|rt| rt.block_on(install_release(&args[1..], env_code, &layout))),
        "run" => {
            if cfg!(target_os = "macos") && matches!(install, Install::Managed { .. }) && self_update::run_as_service()
            {
                run_from_service_copy(&layout);
            }
            run_daemon(&install, &layout)
        }
        "doctor" => (|| {
            let checks = runtime()?.block_on(doctor_checks(&command, &lasting_program(&install, &layout)))?;
            println!("{}", setup::format_checks(&checks, DAEMON_VERSION));
            Ok(if checks.iter().any(|c| c.level == setup::Level::Fail) {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            })
        })(),
        "service" => (|| {
            match args.get(1).map(String::as_str) {
                Some("install") => service_install(&install, &layout, &command)?,
                Some("print") => print!("{}", service_text(&install, &layout, &command)?),
                _ => return Err(usage()),
            }
            Ok(ExitCode::SUCCESS)
        })(),
        "hooks" => (|| {
            let secret = std::env::var(SECRET_ENV).ok().filter(|s| !s.is_empty());
            // Claude Code runs this at each hook and reads what it prints as the hook's answer.
            if args.get(1).map(String::as_str) == Some("relay") {
                let Some(url) = args.get(2) else {
                    return Err(usage());
                };
                let mut input = Vec::new();
                let _ = std::io::stdin().read_to_end(&mut input);
                let session = std::env::var_os(hooks::SOCKET_ENV).map(PathBuf::from);
                let reply = hooks::relay_socket(url, session, &state_dir())
                    .and_then(|socket| hooks::relay(&socket, &input, secret.as_deref()));
                if let Some(reply) = reply {
                    let mut out = std::io::stdout();
                    let _ = out.write_all(&reply);
                    let _ = out.flush();
                }
                return Ok(ExitCode::SUCCESS);
            }
            let port = config::hook_port()?;
            let program = lasting_program(&install, &layout);
            // A command of no program would fail at every hook.
            if program.as_os_str().is_empty() {
                return Err("could not tell where this gasho-daemon is, to write it into the hooks".into());
            }
            match args.get(1).map(String::as_str) {
                Some("print") => {
                    let hooks = serde_json::json!({ "hooks": hooks::hooks_config(&program, port) });
                    println!("{}", js::stringify_pretty(&hooks));
                }
                Some("install") => {
                    let file = match opt("--settings") {
                        Some(f) => util::resolve(Path::new(&f)),
                        None => home_dir().join(".claude").join("settings.json"),
                    };
                    let backup = hooks::install_hooks(&file, &program, port)?;
                    let backup = if backup.is_empty() {
                        String::new()
                    } else {
                        format!(" (backup: {backup})")
                    };
                    println!("installed Gasho hooks into {}{backup}", file.display());
                    // The hooks send the secret they find when they run, as a rule in daemon.env: Claude Code's environment
                    // seldom has it.
                    match (&secret, env_file_path()) {
                        (None, _) => println!("note: {SECRET_ENV} is not set, so the hooks send no secret"),
                        (Some(s), Some(env)) if env_file::value_in(&env, SECRET_ENV).as_deref() != Some(s.as_str()) => {
                            println!(
                                "note: the hooks send the {SECRET_ENV} of {} when they run, and it is not there; write it there",
                                env.display()
                            )
                        }
                        _ => {}
                    }
                }
                _ => return Err(usage()),
            }
            Ok(ExitCode::SUCCESS)
        })(),
        "antigravity-hooks" => (|| {
            let file = agy_hooks::default_file();
            let off = state_dir().join(agy_hooks::OFF_FILE);
            let program = lasting_program(&install, &layout);
            let said = |changed: agy_hooks::Changed, done: &str, already: &str| match changed {
                agy_hooks::Changed::Written { backup: Some(b) } => {
                    println!("{done} {} (backup: {})", file.display(), b.display())
                }
                agy_hooks::Changed::Written { backup: None } => println!("{done} {}", file.display()),
                _ => println!("{already} {}", file.display()),
            };
            match args.get(1).map(String::as_str) {
                Some("print") => {
                    let entry = serde_json::json!({ agy_hooks::HOOK_NAME: agy_hooks::hook_entry(&program) });
                    println!("{}", js::stringify_pretty(&entry));
                }
                Some("install") => {
                    // A command of no program would let every write through.
                    if program.as_os_str().is_empty() {
                        return Err("could not tell where this gasho-daemon is, to write it into the hook".into());
                    }
                    let changed = agy_hooks::install(&file, &program, true)?;
                    match std::fs::remove_file(&off) {
                        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                            return Err(format!("{}: {e}", off.display()));
                        }
                        _ => {}
                    }
                    said(
                        changed,
                        "installed Gasho's hook of Antigravity into",
                        "Gasho's hook of Antigravity is in",
                    );
                }
                Some("uninstall") => {
                    let changed = agy_hooks::uninstall(&file)?;
                    if let Some(dir) = off.parent() {
                        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
                    }
                    std::fs::write(&off, "").map_err(|e| format!("{}: {e}", off.display()))?;
                    said(
                        changed,
                        "took Gasho's hook of Antigravity out of",
                        "Gasho's hook of Antigravity is not in",
                    );
                    println!("the daemon will not put it back; antigravity-hooks install does");
                }
                _ => return Err(usage()),
            }
            Ok(ExitCode::SUCCESS)
        })(),
        "attach" => (|| {
            let state_dir = state_dir();
            runtime()?.block_on(async {
                if let Some(name) = args.get(1) {
                    return attach::attach(&state_dir, name).await.map(|_| ExitCode::SUCCESS);
                }
                let list = attach::list_terminals(&state_dir).await;
                if list.is_empty() {
                    println!("no session terminals are running");
                }
                for t in list {
                    println!(
                        "{}\t{}{}",
                        t.name,
                        t.cwd,
                        if t.exited.is_some() { "\t(ended)" } else { "" }
                    );
                }
                Ok(ExitCode::SUCCESS)
            })
        })(),
        "session" => (|| {
            let socket = control_socket_of(&state_dir());
            let io = SessionCliIo {
                request: Box::new(|req| {
                    let socket = socket.clone();
                    boxed(async move { control_request(&socket, &req, REQUEST_WAIT).await })
                }),
                read_file: Box::new(|f| std::fs::read_to_string(f).map_err(|e| format!("{f}: {e}"))),
                read_stdin: Box::new(|_| {
                    let mut text = String::new();
                    std::io::Read::read_to_string(&mut std::io::stdin(), &mut text)
                        .map(|_| text)
                        .map_err(|e| e.to_string())
                }),
                out: Box::new(|s| println!("{s}")),
                note: Box::new(|s| eprintln!("{s}")),
                sleep: Box::new(|d| boxed(tokio::time::sleep(d))),
                caller_session_id: caller_session_id(|k| std::env::var(k).ok()),
                rename_wait: std::time::Duration::from_secs(60),
                // session.list no longer waits for `claude agents --json` (4rtofl/Gasho.Epic#917): the name given is
                // seen as soon as Claude Code writes it in its file.
                poll: std::time::Duration::from_millis(250),
            };
            runtime()?.block_on(session_command(&args[1..], &io))?;
            Ok(ExitCode::SUCCESS)
        })(),
        "worktree" => (|| {
            let socket = control_socket_of(&state_dir());
            let io = WorktreeCliIo {
                request: Box::new(|req, wait| {
                    let socket = socket.clone();
                    boxed(async move { control_request(&socket, &req, wait).await })
                }),
                out: Box::new(|s| println!("{s}")),
                resolve: Box::new(|p| util::resolve(Path::new(p)).to_string_lossy().into_owned()),
            };
            runtime()?.block_on(worktree_command(&args[1..], &io))?;
            Ok(ExitCode::SUCCESS)
        })(),
        "automation" => (|| {
            let socket = control_socket_of(&state_dir());
            let io = AutomationCliIo {
                request: Box::new(|req| {
                    let socket = socket.clone();
                    boxed(async move { control_request(&socket, &req, REQUEST_WAIT).await })
                }),
                read_file: Box::new(|f| std::fs::read_to_string(f).map_err(|e| format!("{f}: {e}"))),
                read_stdin: Box::new(|_| {
                    let mut text = String::new();
                    std::io::Read::read_to_string(&mut std::io::stdin(), &mut text)
                        .map(|_| text)
                        .map_err(|e| e.to_string())
                }),
                out: Box::new(|s| println!("{s}")),
                resolve: Box::new(|p| util::resolve(Path::new(p)).to_string_lossy().into_owned()),
                here_repo: Box::new(|| {
                    boxed(async {
                        let here = std::env::current_dir().ok()?;
                        automation_cli::repo_here(&here).await
                    })
                }),
            };
            runtime()?.block_on(automation_command(&args[1..], &io))?;
            Ok(ExitCode::SUCCESS)
        })(),
        "account" => (|| {
            let socket = control_socket_of(&state_dir());
            let io = AccountCliIo {
                request: Box::new(|req| {
                    let socket = socket.clone();
                    boxed(async move { control_request(&socket, &req, REQUEST_WAIT).await })
                }),
                read_file: Box::new(|f| std::fs::read_to_string(f).map_err(|e| format!("{f}: {e}"))),
                read_stdin: Box::new(|_| {
                    let mut text = String::new();
                    std::io::Read::read_to_string(&mut std::io::stdin(), &mut text)
                        .map(|_| text)
                        .map_err(|e| e.to_string())
                }),
                out: Box::new(|s| println!("{s}")),
            };
            runtime()?.block_on(account_command(&args[1..], &io))?;
            Ok(ExitCode::SUCCESS)
        })(),
        "update" => (|| {
            let socket = control_socket_of(&state_dir());
            let releases = install::releases_base();
            let io = UpdateCliIo {
                request: Box::new(|req| {
                    let socket = socket.clone();
                    boxed(async move { control_request(&socket, &req, REQUEST_WAIT).await })
                }),
                latest: Box::new(|| {
                    let base = releases.clone();
                    boxed(async move {
                        tokio::task::spawn_blocking(move || release::latest_version(&base))
                            .await
                            .map_err(|e| e.to_string())?
                    })
                }),
                out: Box::new(|s| println!("{s}")),
                sleep: Box::new(|d| boxed(tokio::time::sleep(d))),
                now: Box::new(util::now_ms),
                install_command: install::install_command(),
                releases: releases.clone(),
                log_hint: installer::log_hint(&home_dir()),
                poll: std::time::Duration::from_secs(1),
                switch_wait: update_cli::SWITCH_WAIT,
            };
            let code = runtime()?.block_on(update_command(&args[1..], &io))?;
            Ok(ExitCode::from(code))
        })(),
        // The settings of this working server (settings.rs): written into the state folder, read by the daemon when a
        // session starts, so the daemon need not run.
        "setting" => settings::command(&state_dir(), &args[1..]).map(|said| {
            println!("{said}");
            ExitCode::SUCCESS
        }),
        // The direct way (direct.rs): asked of the daemon that runs, or written for the next one.
        "direct" => (|| {
            let (next_start, said) = runtime()?.block_on(direct::command(&credentials_path(), &args[1..]))?;
            println!("{said}");
            // Installed without a registration, its service has not been started.
            if next_start
                && args.get(1).is_some_and(|a| a == "enable")
                && let Some(file) = setup::service_file(&home_dir()).filter(|f| f.exists())
                && self_update::current_version(&layout).is_some()
            {
                installer::activate(&file)?;
                println!("started the service ({})", file.display());
            }
            Ok(ExitCode::SUCCESS)
        })(),
        // Gasho's MCP server on stdio, which the sessions Gasho starts are given (mcp.rs).
        "mcp" => Ok(ExitCode::from(mcp::main(&args[1..]) as u8)),
        // The relay of an agent over ACP, started by gasho-daemon (acp_relay.rs).
        "acp-relay" => Ok(ExitCode::from(acp_relay::main(&args[1..]).clamp(0, 255) as u8)),
        // A mock agent, which gasho-daemon runs in place of an agent's CLI when the mocks are on (mock_agents.rs).
        "mock-agent" => Ok(ExitCode::from(mock_agents::main(&args[1..]).clamp(0, 255) as u8)),
        // Runs a component of plugin API 2 as a daemon part, once: for CI and for measuring (wasm_plugins.rs).
        "wasm-check" => wasm_plugins::check_main(&args[1..]),
        "version" | "--version" => {
            println!("{DAEMON_VERSION}");
            Ok(ExitCode::SUCCESS)
        }
        _ => Err(usage()),
    };
    match result {
        Ok(code) => code,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
