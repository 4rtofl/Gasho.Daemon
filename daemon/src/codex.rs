// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Codex's app-server, which the sessions of Codex that Gasho starts are threads of (the part of codex.ts that
// machine.rs does not: whether Codex is installed and logged in is told there). The app-server runs apart from
// gasho-daemon, started by `codex app-server daemon start`, which says where its socket is.
use std::time::Duration;

use serde_json::Value;

use crate::util::{Run, run};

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
    run(file, &args, &o).await.map(|_| ()).map_err(|e| e.message)
}

/// Runs `command` (`codex app-server daemon start`, as `command` wraps it) with `env` alone, and gives the
/// app-server's socket.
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
    let stdout = run(file, &args, &o).await.map_err(|e| e.message)?;
    codex_server_of(&stdout).ok_or_else(|| "codex app-server daemon start did not say where its socket is".into())
}

#[cfg(test)]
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
        std::fs::write(
            &script,
            "#!/bin/sh\necho \"{\\\"status\\\":\\\"started\\\",\\\"socketPath\\\":\\\"$CODEX_HOME/s.sock\\\"}\"\n",
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let command = vec![script.to_string_lossy().into_owned()];
        let env = vec![("CODEX_HOME".to_string(), "/c".to_string())];
        assert_eq!(
            start_codex_server(&command, &env).await.map(|s| s.socket),
            Ok("/c/s.sock".to_string())
        );
        let silent = dir.path().join("silent");
        std::fs::write(&silent, "#!/bin/sh\necho started\n").unwrap();
        std::fs::set_permissions(&silent, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(
            start_codex_server(&[silent.to_string_lossy().into_owned()], &env)
                .await
                .is_err()
        );
    }
}
