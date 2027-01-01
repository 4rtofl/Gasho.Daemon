// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// statusline.test.ts (4rtofl/Gasho.Legacy 8720bef): `gasho-terminal-host statusline-relay` run as Claude Code runs a
// status line command, against an HTTP server on a Unix socket standing in for gasho-daemon's hook server. The environment
// is what status_line_launch (daemon/src/session_args.rs) gives a session.
#![cfg(unix)]

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

/// What Claude Code 2.1.325 passed to the status line after a first reply (a Claude.ai plan without a 5-hour limit).
const AFTER_REPLY: &str = r#"{"session_id":"00ac671e-4a2a-4519-a349-923e94127b77","cwd":"/home/u/repo","model":{"id":"claude-haiku-5-5","display_name":"Haiku 5.5"},"context_window":{"total_input_tokens":45615,"total_output_tokens":50,"context_window_size":1000000,"current_usage":{"input_tokens":2,"output_tokens":50,"cache_creation_input_tokens":17761,"cache_read_input_tokens":27852},"used_percentage":5,"remaining_percentage":95},"rate_limits":{"seven_day":{"used_percentage":35,"resets_at":1794988800}},"cost":{"total_cost_usd":0.004}}"#;

/// A folder in /tmp, not TMPDIR: a Unix socket's path is at most 103 bytes on macOS.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let dir = PathBuf::from("/tmp").join(format!("gasho-statusline-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Dir(dir)
    }

    fn socket(&self) -> String {
        self.0.join("hooks.sock").to_string_lossy().into_owned()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A request the server got: its first line, its headers (by lowercase name) and its body.
struct Got {
    line: String,
    headers: HashMap<String, String>,
    body: Value,
}

/// An HTTP server on the socket of `dir` that answers 200 to every request and keeps what it got.
fn server(dir: &Dir) -> Arc<Mutex<Vec<Got>>> {
    let listener = UnixListener::bind(dir.socket()).unwrap();
    let got = Arc::new(Mutex::new(Vec::new()));
    let keep = got.clone();
    thread::spawn(move || {
        for c in listener.incoming().flatten() {
            let mut r = BufReader::new(c.try_clone().unwrap());
            let mut headers = HashMap::new();
            let mut line = String::new();
            r.read_line(&mut line).unwrap();
            let first = line.trim_end().to_string();
            loop {
                line.clear();
                r.read_line(&mut line).unwrap();
                let l = line.trim_end();
                if l.is_empty() {
                    break;
                }
                let (k, v) = l.split_once(':').unwrap();
                headers.insert(k.trim().to_lowercase(), v.trim().to_string());
            }
            let len: usize = headers.get("content-length").map_or(0, |n| n.parse().unwrap());
            let mut body = vec![0; len];
            r.read_exact(&mut body).unwrap();
            keep.lock().unwrap().push(Got {
                line: first,
                headers,
                body: serde_json::from_slice(&body).unwrap(),
            });
            let mut c = c;
            let _ = c.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        }
    });
    got
}

/// Runs the relay as Claude Code would: the JSON on stdin, the environment given. The send may take up to 10 seconds
/// instead of 2, for a machine under load. Its exit code and what it printed.
fn run_relay(env: &[(&str, &str)], input: &str) -> (Option<i32>, String) {
    let tmp = std::env::temp_dir();
    let mut child = Command::new(env!("CARGO_BIN_EXE_gasho-terminal-host"))
        .arg("statusline-relay")
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", &tmp)
        .env("GASHO_STATUSLINE_SEND_MS", "10000")
        .envs(env.iter().copied())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    (out.status.code(), String::from_utf8(out.stdout).unwrap())
}

// statusline.test.ts:146
#[test]
fn the_relay_on_rust_sends_the_context_window_and_the_limits_and_prints_the_users_status_line() {
    let dir = Dir::new("sends");
    let got = server(&dir);
    let socket = dir.socket();
    // Reads the JSON as a status line command does; must not see the relay's own variables.
    let user = r#"printf '%s|%s|%s|%s' "$(cat | head -c 13)" "${GASHO_STATUSLINE_SECRET:-none}" "${GASHO_STATUSLINE_SEND_MS:-none}" "${GASHO_HOOK_SOCKET:-none}"; exit 3"#;
    let env = [
        ("GASHO_HOOK_SOCKET", socket.as_str()),
        ("GASHO_STATUSLINE_SECRET", "s3cret"),
        ("GASHO_STATUSLINE_COMMAND", user),
    ];
    assert_eq!(
        run_relay(&env, AFTER_REPLY),
        (Some(3), r#"{"session_id"|none|none|none"#.to_string())
    );
    {
        let got = got.lock().unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].line, "POST /statusline HTTP/1.1");
        assert_eq!(got[0].headers.get("x-gasho-secret").map(String::as_str), Some("s3cret"));
        // What the hook server takes (#99).
        assert_eq!(
            got[0].headers.get("content-type").map(String::as_str),
            Some("application/json")
        );
        assert_eq!(got[0].headers.get("origin"), None);
        let reply: Value = serde_json::from_str(AFTER_REPLY).unwrap();
        assert_eq!(
            got[0].body,
            json!({ "session_id": reply["session_id"], "context_window": reply["context_window"], "rate_limits": reply["rate_limits"] })
        );
    }

    // No status line of the user's: nothing is printed, and the update is still sent.
    assert_eq!(
        run_relay(&[("GASHO_HOOK_SOCKET", socket.as_str())], AFTER_REPLY),
        (Some(0), String::new())
    );
    assert_eq!(got.lock().unwrap().len(), 2);
}

// statusline.test.ts:184
#[test]
fn the_relay_on_rust_prints_the_users_status_line_when_gasho_daemon_is_away_and_takes_input_that_is_not_json() {
    // A socket that is not there.
    let dir = Dir::new("away");
    let socket = dir.socket();
    let env = [
        ("GASHO_HOOK_SOCKET", socket.as_str()),
        ("GASHO_STATUSLINE_COMMAND", "printf away"),
    ];
    assert_eq!(run_relay(&env, AFTER_REPLY), (Some(0), "away".to_string()));
    assert_eq!(run_relay(&env, "not json"), (Some(0), "away".to_string()));
}

// 4rtofl/Gasho.Epic#1425
#[test]
fn without_the_socket_the_relay_sends_nothing_to_a_port() {
    let dir = Dir::new("port");
    let socket = dir.socket();
    let port = TcpListener::bind("127.0.0.1:0").unwrap();
    // What an older gasho-daemon gave its sessions, beside a socket that is not there and without one.
    let url = format!("http://127.0.0.1:{}/statusline", port.local_addr().unwrap().port());
    let older = ("GASHO_STATUSLINE_URL", url.as_str());
    assert_eq!(
        run_relay(&[older, ("GASHO_HOOK_SOCKET", socket.as_str())], AFTER_REPLY),
        (Some(0), String::new())
    );
    assert_eq!(run_relay(&[older], AFTER_REPLY), (Some(0), String::new()));
    port.set_nonblocking(true).unwrap();
    thread::sleep(Duration::from_millis(100));
    assert!(port.accept().is_err());
}
