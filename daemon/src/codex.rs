// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Codex's app-server, which the sessions of Codex that Gasho starts are threads of (the part of codex.ts that
// machine.rs does not: whether Codex is installed and logged in is told there). The app-server runs apart from
// gasho-daemon, started by `codex app-server daemon start`, which says where its socket is. It runs on when gasho-daemon
// ends, with its turns, and the gasho-daemon that starts next stops it once it is not used (StartedServers).
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use gasho_os::unix_socket::UnixStream;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::codex_rpc::reachable;
use crate::log;
use crate::terminal::replace_private;
use crate::util::{Run, at_stage, json_error, run};

/// How long `codex app-server daemon start` may take: it may have to start the app-server.
const SERVER_START_TIMEOUT: Duration = Duration::from_secs(60);

/// How long `codex app-server daemon stop` may take.
const SERVER_STOP_TIMEOUT: Duration = Duration::from_secs(20);

/// The app-server that `codex app-server daemon start` gave.
#[derive(Clone, Debug, PartialEq)]
pub struct CodexServer {
    pub socket: String,
    /// It was started then; it did not run already.
    pub started: bool,
}

/// What `codex app-server daemon start` prints: a line of JSON with the socket, whether it started the app-server
/// ("status": "started") or it already ran ("alreadyRunning").
pub fn codex_server_of(output: &str) -> Option<CodexServer> {
    output.split('\n').rev().find_map(|line| {
        let v: Value = serde_json::from_str(line).ok()?;
        let socket = v.get("socketPath").and_then(Value::as_str).filter(|s| !s.is_empty())?;
        Some(CodexServer {
            socket: socket.into(),
            started: v.get("status").and_then(Value::as_str) == Some("started"),
        })
    })
}

/// Runs `command` (`codex app-server daemon stop`) with `env` alone.
pub async fn stop_codex_server(command: &[String], env: &[(String, String)]) -> Result<(), String> {
    let Some((file, args)) = command.split_first() else {
        return Err("no command to stop Codex's app-server".into());
    };
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let o = Run {
        timeout: SERVER_STOP_TIMEOUT,
        env: &env,
        clear_env: true,
        ..Run::default()
    };
    let stopped = run(file, &args, &o).await;
    stopped
        .map(|_| ())
        .map_err(|e| at_stage("codex app-server daemon stop", e.logged()))
}

/// Runs `command` (`codex app-server daemon start`, as `command` wraps it) with `env` alone, and gives the
/// app-server's socket; or why it did not start, as a line of the log has it (`util::aside`).
pub async fn start_codex_server(command: &[String], env: &[(String, String)]) -> Result<CodexServer, String> {
    let Some((file, args)) = command.split_first() else {
        return Err("no command to start Codex's app-server".into());
    };
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let o = Run {
        timeout: SERVER_START_TIMEOUT,
        env: &env,
        clear_env: true,
        ..Run::default()
    };
    let stdout = run(file, &args, &o)
        .await
        .map_err(|e| at_stage("codex app-server daemon start", e.logged()))?;
    codex_server_of(&stdout).ok_or_else(|| "codex app-server daemon start did not say where its socket is".into())
}

/// The app-servers that gasho-daemon started, by account, kept in `file` for the gasho-daemon that starts next.
pub struct StartedServers {
    file: PathBuf,
    servers: Mutex<BTreeMap<String, StartedServer>>,
}

/// An app-server that gasho-daemon started: where it listens, and what tells it from one started there since.
#[derive(Debug, Deserialize, Serialize)]
pub struct StartedServer {
    socket: String,
    #[serde(flatten)]
    mark: Mark,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
enum Mark {
    /// The systemd scope it was started in, by its name without ".scope". Codex's own updater runs in it too, and so
    /// does the app-server it puts in place of this one.
    Scope(String),
    /// Where there are no scopes: its socket's file (socket_file), which each app-server makes anew.
    SocketFile(String),
}

impl StartedServers {
    /// Reads `file`; none when there is none yet, or when it cannot be read (logged).
    pub fn load(file: PathBuf) -> StartedServers {
        let servers = match std::fs::read_to_string(&file) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|e| {
                log!(
                    "cannot read {}; Codex's app-servers are left running {}",
                    file.display(),
                    json_error(&e)
                );
                BTreeMap::new()
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(e) => {
                log!(
                    "cannot read {}; Codex's app-servers are left running {e}",
                    file.display()
                );
                BTreeMap::new()
            }
        };
        StartedServers {
            file,
            servers: Mutex::new(servers),
        }
    }

    pub fn accounts(&self) -> Vec<String> {
        self.servers.lock().unwrap().keys().cloned().collect()
    }

    /// The app-server of `account` was just started at `socket`, in the systemd scope `scope` if it got one.
    pub fn add(&self, account: &str, socket: &str, scope: Option<String>) {
        let Some(mark) = scope
            .map(Mark::Scope)
            .or_else(|| socket_file(socket).map(Mark::SocketFile))
        else {
            log!("cannot read {socket}; this app-server of Codex will be left running");
            return;
        };
        let mut servers = self.servers.lock().unwrap();
        let socket = socket.into();
        servers.insert(account.into(), StartedServer { socket, mark });
        self.save(&servers);
    }

    /// The app-server started for `account`, which is not kept any more: it is about to be stopped.
    pub fn take(&self, account: &str) -> Option<StartedServer> {
        let mut servers = self.servers.lock().unwrap();
        let server = servers.remove(account)?;
        self.save(&servers);
        Some(server)
    }

    /// With the list locked: one write of the file at a time (replace_private).
    fn save(&self, servers: &BTreeMap<String, StartedServer>) {
        if let Err(e) = replace_private(&self.file, &format!("{}\n", json!(servers))) {
            log!("could not save {} {e}", self.file.display());
        }
    }
}

impl StartedServer {
    pub fn scope(&self) -> Option<&str> {
        match &self.mark {
            Mark::Scope(scope) => Some(scope),
            Mark::SocketFile(_) => None,
        }
    }

    /// Whether what listens on its socket now is this app-server: not after a restart of the machine, nor when the
    /// person started another in its place.
    pub async fn runs(&self) -> bool {
        match &self.mark {
            Mark::Scope(scope) => {
                let Ok(stream) = UnixStream::connect(reachable(&self.socket)).await else {
                    return false;
                };
                let Some(pid) = stream_pid(&stream) else {
                    return false;
                };
                std::fs::read_to_string(format!("/proc/{pid}/cgroup")).is_ok_and(|c| in_scope(&c, scope))
            }
            Mark::SocketFile(file) => socket_file(&self.socket).as_ref() == Some(file),
        }
    }
}

/// Whether a process whose /proc/<pid>/cgroup reads `cgroup` runs in the systemd scope `scope`.
fn in_scope(cgroup: &str, scope: &str) -> bool {
    let end = format!("/{scope}.scope");
    cgroup.lines().any(|l| l.ends_with(&end))
}

/// The process that listens where `stream` is connected to. Asked only of one in a scope, which Windows has none of.
#[cfg(unix)]
fn stream_pid(stream: &UnixStream) -> Option<i32> {
    stream.peer_cred().ok()?.pid()
}

#[cfg(windows)]
fn stream_pid(_: &UnixStream) -> Option<i32> {
    None
}

/// What tells the file of the socket `socket` from one made there later.
fn socket_file(socket: &str) -> Option<String> {
    gasho_os::fs::mark_of(std::path::Path::new(socket))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn the_socket_is_read_from_the_line_of_json_that_codex_app_server_daemon_start_prints() {
        let line = serde_json::json!({
            "status": "alreadyRunning",
            "socketPath": "/home/u/.codex/app-server-control/app-server-control.sock",
        })
        .to_string();
        let running = Some(CodexServer {
            socket: "/home/u/.codex/app-server-control/app-server-control.sock".into(),
            started: false,
        });
        assert_eq!(codex_server_of(&format!("{line}\n")), running);
        assert_eq!(codex_server_of(&format!("note\n{line}\n\n")), running);
        assert_eq!(
            codex_server_of("{\"status\":\"started\",\"socketPath\":\"/s.sock\"}\n"),
            Some(CodexServer {
                socket: "/s.sock".into(),
                started: true
            })
        );
        assert_eq!(codex_server_of("{\"status\":\"started\"}\n"), None);
        assert_eq!(codex_server_of("not json"), None);
    }

    #[tokio::test]
    async fn the_socket_comes_from_what_the_command_prints_with_the_environment_it_is_given() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("codex");
        crate::util::write_program(
            &script,
            "#!/bin/sh\necho \"{\\\"status\\\":\\\"started\\\",\\\"socketPath\\\":\\\"$CODEX_HOME/s.sock\\\"}\"\n",
        );
        let command = vec![script.to_string_lossy().into_owned()];
        let env = vec![("CODEX_HOME".to_string(), "/c".to_string())];
        assert_eq!(
            start_codex_server(&command, &env).await.map(|s| s.socket),
            Ok("/c/s.sock".to_string())
        );
        let silent = dir.path().join("silent");
        crate::util::write_program(&silent, "#!/bin/sh\necho started\n");
        assert!(
            start_codex_server(&[silent.to_string_lossy().into_owned()], &env)
                .await
                .is_err()
        );
    }

    // 4rtofl/Gasho.Daemon#637
    #[tokio::test]
    async fn why_the_app_server_did_not_start_or_stop_has_which_it_was_and_the_exit_code_in_the_files_of_the_log() {
        use crate::util::{kept, shown};
        let dir = tempfile::tempdir().unwrap();
        let codex = dir.path().join("codex");
        crate::util::write_program(&codex, "#!/bin/sh\necho 'no seat for Humongous' >&2\nexit 7\n");
        let command = [codex.to_string_lossy().into_owned(), "app-server".into()];
        let said = format!(
            "Command failed: {} app-server\nno seat for Humongous\n",
            codex.display()
        );
        let e = start_codex_server(&command, &[]).await.unwrap_err();
        assert_eq!(shown(&e), said);
        assert_eq!(kept(&e), "codex app-server daemon start: … (exit code 7)");
        let e = stop_codex_server(&command, &[]).await.unwrap_err();
        assert_eq!(shown(&e), said);
        assert_eq!(kept(&e), "codex app-server daemon stop: … (exit code 7)");
        // One that could not be run has nothing of Codex's.
        let gone = [dir.path().join("none").to_string_lossy().into_owned()];
        let e = start_codex_server(&gone, &[]).await.unwrap_err();
        assert_eq!(kept(&e), format!("codex app-server daemon start: {}", shown(&e)));
    }

    // 4rtofl/Gasho.Daemon#637: serde quotes the value that does not fit.
    #[test]
    fn a_file_with_a_value_that_does_not_fit_is_told_of_in_the_files_of_the_log_by_where_it_is_and_not_by_the_value() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("codex-app-servers.json");
        let line = format!("cannot read {}; Codex's app-servers are left running ", file.display());
        std::fs::write(&file, "{\n\"home\": \"the seat of Relecloud\"}").unwrap();
        assert!(StartedServers::load(file.clone()).accounts().is_empty());
        let shown = crate::util::shown_with(&line);
        assert_eq!(shown.len(), 1);
        assert!(shown[0].contains("\"the seat of Relecloud\""), "{shown:?}");
        let kept = crate::util::kept_with(&line);
        assert_eq!(kept.len(), 1);
        assert!(
            kept[0].starts_with(&format!("{line}… (a value that does not fit, at line 2 column ")),
            "{kept:?}"
        );
        // What is no JSON has nothing of the file in its error.
        std::fs::write(&file, "{\n\"home\": the seat of Relecloud}").unwrap();
        StartedServers::load(file);
        let kept = crate::util::kept_with(&line);
        assert_eq!(kept.len(), 2);
        assert!(kept[1].contains(" at line 2 column "), "{kept:?}");
        assert_eq!(crate::util::kept_with("Relecloud"), Vec::<String>::new());
    }

    #[test]
    fn a_process_is_in_the_scope_that_its_cgroup_ends_with() {
        let own = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/gasho-codex-app-server-7bfe4583.scope\n";
        assert!(in_scope(own, "gasho-codex-app-server-7bfe4583"));
        assert!(!in_scope(own, "gasho-codex-app-server-11111111"));
        // Started again from a terminal of the person's.
        assert!(!in_scope(
            "0::/user.slice/user-1000.slice/session-2.scope\n",
            "gasho-codex-app-server-7bfe4583"
        ));
        // cgroup v1: a line for each hierarchy.
        let v1 = "12:pids:/user.slice\n1:name=systemd:/user.slice/user@1000.service/gasho-codex-app-server-7bfe4583.scope\n0::/user.slice\n";
        assert!(in_scope(v1, "gasho-codex-app-server-7bfe4583"));
    }

    #[tokio::test]
    async fn the_app_servers_started_are_kept_for_the_next_gasho_daemon_until_they_are_taken_to_be_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("codex-app-servers.json");
        let socket = dir.path().join("s.sock");
        let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let socket = socket.to_string_lossy().into_owned();
        let servers = StartedServers::load(file.clone());
        assert!(servers.accounts().is_empty());
        servers.add("home", &socket, Some("gasho-codex-app-server-none".into()));
        servers.add("work", &socket, None);

        let next = StartedServers::load(file.clone());
        assert_eq!(next.accounts(), ["home", "work"]);
        // What listens on the socket (this process) does not run in the scope.
        assert!(!next.take("home").unwrap().runs().await);
        assert!(next.take("work").unwrap().runs().await);
        assert!(next.take("work").is_none());
        assert!(StartedServers::load(file).accounts().is_empty());
    }
}
