// Codex's app-server, which the sessions of Codex that Gasho starts are threads of (the part of codex.ts that
// machine.rs does not: whether Codex is installed and logged in is told there). The app-server runs apart from
// gasho-daemon, started by `codex app-server daemon start`, which says where its socket is.
use std::time::Duration;

use serde_json::Value;

use crate::util::{Run, run};

/// How long `codex app-server daemon start` may take: it may have to start the app-server.
const SERVER_START_TIMEOUT: Duration = Duration::from_secs(60);

/// The socket in what `codex app-server daemon start` prints: a line of JSON, whether it started it or it already ran.
pub fn codex_socket_of(output: &str) -> Option<String> {
    output.split('\n').rev().find_map(|line| {
        let v: Value = serde_json::from_str(line).ok()?;
        v.get("socketPath")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(String::from)
    })
}

/// Runs `command` (`codex app-server daemon start`, as `command` wraps it) with `env` alone, and gives the
/// app-server's socket.
pub async fn start_codex_server(command: &[String], env: &[(String, String)]) -> Result<String, String> {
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
    codex_socket_of(&stdout).ok_or_else(|| "codex app-server daemon start did not say where its socket is".into())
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
        let socket = Some("/home/u/.codex/app-server-control/app-server-control.sock".to_string());
        assert_eq!(codex_socket_of(&format!("{line}\n")), socket);
        assert_eq!(codex_socket_of(&format!("note\n{line}\n\n")), socket);
        assert_eq!(codex_socket_of("{\"status\":\"started\"}\n"), None);
        assert_eq!(codex_socket_of("not json"), None);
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
        assert_eq!(start_codex_server(&command, &env).await, Ok("/c/s.sock".to_string()));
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
