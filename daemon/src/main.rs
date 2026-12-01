// gasho-daemon in Rust: what 4rtofl/Gasho's apps/daemon (TypeScript) does, moved part by part (4rtofl/Gasho.Daemon#11).
// This version registers the working server, connects to the Gasho server, sends its sessions and passes on Claude
// Code's hooks and status line reports (#2), reads the sessions' conversations, tokens, files and git (#3), and starts
// sessions, types into them, renames, ends and removes them, with `gasho-daemon session`, `worktree` and `attach` (#4),
// hibernates them and brings them back, forks them, opens past conversations again, reads the model names, and makes
// folders and repositories (#5), and runs the plugins' daemon parts (#7). It reads and writes the same files as the TypeScript one.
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
mod session_args;
mod sessions;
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
use crate::launch::Launched;
use crate::terminal::{SessionTerminals, Terminals, Zellij, native_host};

fn usage() -> String {
    format!(
        "usage: gasho-daemon <command>
  register --server URL --code CODE [--name NAME]  register this working server with the Gasho server
  run                                              start the daemon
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
        "run" => (|| {
            let creds = load_credentials(&credentials_path())?;
            let cfg = load_config(&creds)?;
            let rt = runtime()?;
            let launched = launched(&cfg);
            // It ends on its own when stopped by the service manager, kill or Ctrl+C (Daemon::run).
            let code = rt.block_on(Daemon::run(cfg, launched));
            Ok(ExitCode::from(code as u8))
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
