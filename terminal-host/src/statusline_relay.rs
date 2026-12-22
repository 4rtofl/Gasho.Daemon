// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The status line command of the sessions gasho-daemon starts, in Rust: what statusline-relay.ts in
// 4rtofl/Gasho.Legacy's apps/daemon/src does, without starting Node.js at every update of the status line
// (`gasho-terminal-host statusline-relay`, with what Claude Code reports as JSON on stdin). It sends the session's id,
// its context window and the plan's usage limits to gasho-daemon, and runs the status line command the user set up (if
// any) with the same JSON, passing on what that prints and its exit code. It never fails the status line: gasho-daemon
// being away only means that nothing is sent.
use std::env;
use std::ffi::OsStr;
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

/// The variables meant for the relay alone, not for the user's command (OWN in statusline-relay.ts). An older
/// gasho-daemon gave its sessions the URL.
const OWN: [&str; 5] = [
    "GASHO_HOOK_SOCKET",
    "GASHO_STATUSLINE_URL",
    "GASHO_STATUSLINE_SECRET",
    "GASHO_STATUSLINE_COMMAND",
    "GASHO_STATUSLINE_SEND_MS",
];
/// How long the update may take to reach gasho-daemon; the tests set a longer one in GASHO_STATUSLINE_SEND_MS.
const SEND_MS: f64 = 2000.0;

/// Runs the relay; returns the exit code of the user's command (0 without one).
pub fn run() -> i32 {
    let mut input = Vec::new();
    let _ = io::stdin().read_to_end(&mut input);
    let user = env::var_os("GASHO_STATUSLINE_COMMAND").filter(|c| !c.is_empty());
    thread::scope(|s| {
        s.spawn(|| send(&input));
        user.map_or(0, |c| run_user_command(&c, &input))
    })
}

fn send(input: &[u8]) {
    let Some(socket) = env::var_os("GASHO_HOOK_SOCKET").map(PathBuf::from) else {
        return;
    };
    let Ok(Value::Object(mut p)) = serde_json::from_slice::<Value>(input) else {
        return;
    };
    let mut body = serde_json::Map::new();
    for k in ["session_id", "context_window", "rate_limits"] {
        if let Some(v) = p.remove(k) {
            body.insert(k.into(), v);
        }
    }
    let ms = env::var("GASHO_STATUSLINE_SEND_MS")
        .ok()
        .and_then(|s| s.trim().parse::<f64>().ok())
        .filter(|ms| ms.is_finite() && *ms > 0.0)
        .unwrap_or(SEND_MS);
    let secret = env::var("GASHO_STATUSLINE_SECRET").ok().filter(|s| !s.is_empty());
    // gasho-daemon is not running, or is restarting.
    let _ = post(
        &socket,
        &Value::Object(body).to_string(),
        secret.as_deref(),
        Instant::now() + Duration::from_secs_f64(ms / 1000.0),
    );
}

/// POSTs `body` as JSON to the hook server on `socket`, with its secret, and waits for the answer: the hook server
/// answers once it has read the whole update.
fn post(socket: &Path, body: &str, secret: Option<&str>, deadline: Instant) -> io::Result<()> {
    let mut stream = send_request(socket, "/statusline", body, secret, Some(deadline))?;
    match stream.read(&mut [0u8; 256])? {
        0 => Err(io::ErrorKind::UnexpectedEof.into()),
        _ => Ok(()),
    }
}

/// Connects to the hook server on `socket` and sends `body` as a JSON POST to `path` with its secret; returns the
/// connection to read the answer from. With a `deadline`, connecting, writing and reading time out then; without one,
/// the answer is waited for as long as it takes (the question hook's).
pub fn send_request(
    socket: &Path,
    path: &str,
    body: &str,
    secret: Option<&str>,
    deadline: Option<Instant>,
) -> io::Result<UnixStream> {
    let invalid = |what: &str| io::Error::new(io::ErrorKind::InvalidInput, what.to_string());
    // A relative one would be looked for in the session's folder.
    if !socket.is_absolute() {
        return Err(invalid("not the path of a socket"));
    }
    if secret.is_some_and(|s| s.chars().any(char::is_control)) {
        return Err(invalid("not a secret that can be sent"));
    }
    let left = || match deadline {
        None => Ok(None),
        Some(d) => d
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .map(Some)
            .ok_or(io::ErrorKind::TimedOut),
    };
    let mut stream = connect(socket, left()?)?;
    let secret = secret.map_or(String::new(), |s| format!("X-Gasho-Secret: {s}\r\n"));
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{secret}Connection: close\r\n\r\n{body}",
        body.len()
    );
    stream.set_write_timeout(left()?)?;
    stream.write_all(request.as_bytes())?;
    // On macOS, this fails once the server has answered and closed the connection: the answer is there to read then, and
    // no read waits.
    let _ = stream.set_read_timeout(left()?);
    Ok(stream)
}

/// Connects to `socket`, in `limit` at most: it waits while the server takes no connection, and std has no time limit
/// for that.
fn connect(socket: &Path, limit: Option<Duration>) -> io::Result<UnixStream> {
    let Some(limit) = limit else {
        return UnixStream::connect(socket);
    };
    let (tx, rx) = mpsc::channel();
    let socket = socket.to_path_buf();
    thread::spawn(move || {
        let _ = tx.send(UnixStream::connect(socket));
    });
    rx.recv_timeout(limit)
        .unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into()))
}

/// Runs the user's status line command as Claude Code would (bash, else sh), with the JSON on its stdin and the
/// relay's stdout and stderr. Returns its exit code (1 when a signal ended it), or 0 when it could not be started.
fn run_user_command(command: &OsStr, input: &[u8]) -> i32 {
    for shell in ["bash", "/bin/sh"] {
        let mut cmd = Command::new(shell);
        cmd.arg("-c").arg(command).stdin(Stdio::piped());
        for k in OWN {
            cmd.env_remove(k);
        }
        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(e) if e.kind() == io::ErrorKind::NotFound && shell == "bash" => continue,
            Err(_) => return 0,
        };
        // A command that reads none of it ends the pipe; that is no failure.
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(input);
        }
        return child.wait().map_or(0, |s| s.code().unwrap_or(1));
    }
    0
}
