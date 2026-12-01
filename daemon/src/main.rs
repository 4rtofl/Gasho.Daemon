// gasho-daemon in Rust: what 4rtofl/Gasho's apps/daemon (TypeScript) does, moved part by part (4rtofl/Gasho.Daemon#11).
// This version registers the working server, connects to the Gasho server, sends its sessions and passes on Claude
// Code's hooks and status line reports (#2), reads the sessions' conversations, tokens, files and git (#3), and starts
// sessions, types into them, renames, ends and removes them, with `gasho-daemon session`, `worktree` and `attach` (#4),
// hibernates them and brings them back, forks them, opens past conversations again, reads the model names, and makes
// folders and repositories (#5), runs the plugins' daemon parts (#7), and is installed and updated as the npm package,
// with `service`, `doctor` and `hooks` (#8). It reads and writes the same files as the TypeScript one.
//
// `run`, as the service after an update, deals with the trial first (self_update.rs): before it reads its settings or
// reaches the network, it counts its start in trial.json, or goes back to the version before and ends with 75 when it
// started before without being confirmed. The TypeScript gasho-daemon goes back to a Rust one, and the other way, only
// because both do this (4rtofl/Gasho.Daemon#8).
mod asleep;
mod attach;
mod claude_tmp;
mod codex;
mod codex_map;
mod codex_rpc;
mod codex_sessions;
mod config;
mod control;
mod daemon;
mod dialogs;
mod env_file;
mod files;
mod folders;
mod git;
mod git_graph;
mod github;
mod hibernate;
mod history;
mod hook_relay;
mod hooks;
mod hub_client;
mod install;
mod js;
mod launch;
mod machine;
mod managed;
mod media;
mod models;
mod permissions;
mod plan_usage;
mod plugin_host;
mod plugins;
mod repos;
mod screen;
mod self_update;
mod session_args;
mod sessions;
mod setup;
mod skills;
mod statusline;
mod terminal;
mod token_days;
mod tokens;
mod tool_hold;
mod transcript;
mod util;
mod worktrees;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use crate::config::{credentials_path, load_config, load_credentials, register, save_credentials};
use crate::control::{
    REQUEST_WAIT, SESSION_USAGE, SessionCliIo, WORKTREE_USAGE, WorktreeCliIo, boxed, control_request,
    control_socket_of, session_command, worktree_command,
};
use crate::daemon::{DAEMON_VERSION, Daemon};
use crate::hooks::SECRET_ENV;
use crate::install::{Install, Layout, command_of, layout_of, this_install};
use crate::launch::Launched;
use crate::self_update::{UPDATE_EXIT_CODE, UpdateSetup};
use crate::terminal::{SessionTerminals, Terminals, Zellij, native_host};
use crate::util::home_dir;

fn usage(command: &str) -> String {
    format!(
        "usage: {command} <command>
  register --server URL --code CODE [--name NAME]  register this working server with the Gasho server
  run                                              start the daemon
  doctor                                           check what the daemon needs on this machine
  service install                                  install this version in a folder of its own and keep it running
                                                   (a systemd user service on Linux, a launchd agent on macOS);
                                                   Gasho can then update it
  service print                                    print the file that keeps the daemon running
  hooks print                                      print the hooks to add to Claude Code settings
  hooks install [--settings FILE]                  merge the hooks into FILE (default ~/.claude/settings.json)
  attach [NAME]                                    show the terminal of a session Gasho started, and type into it
                                                   (Ctrl+] leaves it running); without NAME, list the terminals
{SESSION_USAGE}
{WORKTREE_USAGE}
  version                                          print the version

The registration is stored in {} (GASHO_DAEMON_CONFIG to change).
Settings such as {SECRET_ENV} can go in daemon.env beside it (NAME=value per line); every command reads it.
The hooks carry {SECRET_ENV} (if set) as a header; the daemon checks it.",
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

/// The Node.js the service runs a version without the binary with, and npm with: the real file of the one npm runs
/// this with (process.execPath of the TypeScript one), as a path Homebrew keeps across its versions (setup.rs).
fn service_node() -> String {
    let node = self_update::node_of();
    let real = setup::realpath(&node).unwrap_or(node);
    setup::stable_node(&real, &setup::realpath)
}

/// The service's file (a systemd unit, a launchd agent) that runs gasho-daemon as `how` says.
fn service_text(how: &Install, layout: &Layout, command: &str) -> Result<String, String> {
    let home = home_dir();
    let node = service_node();
    let (argv, cwd) = install::service_command(how, &node, DAEMON_VERSION, &home, layout);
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

/// `service install`: puts this version in its folder of the layout (from the package registry, unless it runs from
/// there already), links `current` to it, writes the service's file to run `current`, and has the service manager
/// (re)start the daemon with it. Built from a clone, the service runs that program, which Gasho cannot update.
async fn service_install(install: &Install, layout: &Layout, command: &str) -> Result<(), String> {
    let Some(file) = setup::service_file(&home_dir()) else {
        return Err(format!(
            "no service for {}; run the daemon with: {command} run",
            this_platform()
        ));
    };
    let mut how = install.clone();
    if !matches!(install, Install::Repo { .. }) {
        let version = DAEMON_VERSION;
        println!("installing gasho-daemon {version} in {}", layout.versions.display());
        let node = setup::realpath(&self_update::node_of()).unwrap_or_else(self_update::node_of);
        let dir = self_update::install_version(layout, version, &self_update::npm_of(&node), &node).await?;
        self_update::check_version(&dir, version, &node).await?;
        let before = self_update::current_version(layout);
        self_update::switch_to(layout, version).map_err(|e| format!("{}: {e}", layout.current.display()))?;
        if let Some(b) = before.filter(|b| b != version) {
            self_update::record_update(layout, &b, version).map_err(|e| e.to_string())?;
        }
        how = Install::Managed {
            version: version.into(),
        };
    }
    let text = service_text(&how, layout, command)?;
    let shown = file.display();
    let old = std::fs::read_to_string(&file).ok();
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    if let Some(old) = old.filter(|o| *o != text) {
        std::fs::write(format!("{shown}.bak"), old).map_err(|e| format!("{shown}.bak: {e}"))?;
        println!("kept the old file as {shown}.bak");
    }
    std::fs::write(&file, &text).map_err(|e| format!("{shown}: {e}"))?;
    println!("wrote {shown}");
    // SAFETY: getuid(2) cannot fail.
    let uid = unsafe { libc::getuid() };
    for step in setup::activate_commands(&file.to_string_lossy(), uid) {
        let mut c = std::process::Command::new(&step.argv[0]);
        c.args(&step.argv[1..]);
        if step.may_fail {
            c.stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
        }
        let ran = c.status();
        let ok = ran.as_ref().is_ok_and(|s| s.success());
        if !ok && !step.may_fail {
            let why = match ran {
                Ok(s) => format!("Command failed: {} ({s})", step.argv.join(" ")),
                Err(e) => e.to_string(),
            };
            return Err(format!("{} failed: {why}", step.argv.join(" ")));
        }
    }
    println!(
        "{}",
        match &how {
            Install::Managed { version } =>
                format!("gasho-daemon {version} runs as a service; Gasho can update it from now on"),
            _ => "gasho-daemon runs as a service (from this clone)".into(),
        }
    );
    if cfg!(target_os = "linux") {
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
    Ok(())
}

/// `run`: the trial first (see the top of this file), then the daemon. A stop by the service manager, kill or Ctrl+C
/// is taken from before the start is counted, so that one right after it is not taken for a failure.
fn run_daemon(install: &Install, layout: &Layout) -> Result<ExitCode, String> {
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
                None => std::process::exit(0),
            }
        });
        // After an update, a version on trial that ended before it was confirmed goes back first.
        if counted && self_update::start_on_trial(layout, DAEMON_VERSION, &|s| log!("{s}"), util::now_ms()).is_some() {
            return Ok(ExitCode::from(UPDATE_EXIT_CODE as u8));
        }
        // Why it could not start, for the version before to show once it has gone back.
        let failed = |e: String| {
            if counted {
                self_update::record_failure(layout, DAEMON_VERSION, &e, util::now_ms());
            }
            e
        };
        let creds = load_credentials(&credentials_path()).map_err(failed)?;
        let cfg = load_config(&creds).map_err(failed)?;
        let launched = launched(&cfg);
        let service_file = setup::service_file(&home_dir()).filter(|_| matches!(install, Install::Managed { .. }));
        let update = UpdateSetup {
            install: install.clone(),
            layout: layout.clone(),
            service,
            service_file,
        };
        let code = Daemon::run(cfg, launched, update).await;
        Ok(ExitCode::from(code as u8))
    })
}

fn main() -> ExitCode {
    // The daemon's own settings in daemon.env next to the registration, read by every command; a value set in the
    // shell wins.
    if let Some(dir) = credentials_path().parent() {
        let file = dir.join("daemon.env");
        if let Err(e) = env_file::load(&file) {
            eprintln!("could not read {}: {e}", file.display());
        }
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    // How this copy was installed (built from a clone, npx, npm install -g, or `service install`): the command to
    // suggest and what a service runs.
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
            let (Some(server), Some(code)) = (opt("--server"), opt("--code")) else {
                return Err(usage());
            };
            let name = opt("--name")
                .or_else(|| std::env::var("GASHO_MACHINE").ok())
                .unwrap_or_else(hostname);
            let creds = register(&server, &code, &name)?;
            let file = credentials_path();
            save_credentials(&file, &creds).map_err(|e| format!("{}: {e}", file.display()))?;
            println!(
                "registered \"{}\" ({}) with {}",
                creds.name, creds.machine_id, creds.server
            );
            println!("saved to {}", file.display());
            Ok(ExitCode::SUCCESS)
        })(),
        "run" => run_daemon(&install, &layout),
        "doctor" => (|| {
            let claude_bin = std::env::var("GASHO_CLAUDE_BIN").unwrap_or_else(|_| "claude".into());
            let gh_bin = std::env::var("GASHO_GH_BIN").unwrap_or_else(|_| "gh".into());
            let claude_dir = std::env::var_os("GASHO_CLAUDE_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| home_dir().join(".claude"));
            let settings_file = claude_dir.join("settings.json");
            let service_file = setup::service_file(&home_dir());
            let node = self_update::node_of();
            let host = native_host();
            let input = setup::DoctorInput {
                claude_bin: &claude_bin,
                gh_bin: &gh_bin,
                hook_port: config::hook_port()?,
                settings_file: &settings_file,
                service_file: service_file.as_deref(),
                command: &command,
                node: &node,
                terminal_host: &host,
            };
            let checks = runtime()?.block_on(setup::doctor(&input));
            println!("{}", setup::format_checks(&checks, DAEMON_VERSION));
            Ok(if checks.iter().any(|c| c.level == setup::Level::Fail) {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            })
        })(),
        "service" => (|| {
            match args.get(1).map(String::as_str) {
                Some("install") => runtime()?.block_on(service_install(&install, &layout, &command))?,
                Some("print") => print!("{}", service_text(&install, &layout, &command)?),
                _ => return Err(usage()),
            }
            Ok(ExitCode::SUCCESS)
        })(),
        "hooks" => (|| {
            let port = config::hook_port()?;
            let secret = std::env::var(SECRET_ENV).ok().filter(|s| !s.is_empty());
            match args.get(1).map(String::as_str) {
                Some("print") => {
                    let hooks = serde_json::json!({ "hooks": hooks::hooks_config(port, secret.as_deref()) });
                    println!("{}", js::stringify_pretty(&hooks));
                }
                Some("install") => {
                    let file = match opt("--settings") {
                        Some(f) => util::resolve(Path::new(&f)),
                        None => home_dir().join(".claude").join("settings.json"),
                    };
                    let backup = hooks::install_hooks(&file, port, secret.as_deref())?;
                    let backup = if backup.is_empty() {
                        String::new()
                    } else {
                        format!(" (backup: {backup})")
                    };
                    println!("installed Gasho hooks into {}{backup}", file.display());
                    if secret.is_none() {
                        println!("note: {SECRET_ENV} is not set, so the hooks carry no secret header");
                    }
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
                caller_session_id: std::env::var("CLAUDE_CODE_SESSION_ID").ok().filter(|s| !s.is_empty()),
                rename_wait: std::time::Duration::from_secs(60),
                poll: std::time::Duration::from_secs(1),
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
