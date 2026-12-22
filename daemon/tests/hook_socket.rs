// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The hook socket (4rtofl/Gasho.Epic#1425) with gasho-daemon as a process: `gasho-daemon run` without an agent and
// without a Gasho server, and `gasho-daemon hooks relay <url>` as Claude Code runs the hooks "hooks install" wrote.
// Another program has the port of the URL all along.
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const SID: &str = "11111111-2222-3333-4444-555555555555";

fn until<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(60);
    while Instant::now() < end {
        if let Some(v) = f() {
            return v;
        }
        thread::sleep(Duration::from_millis(50));
    }
    panic!("timed out waiting for {what}");
}

/// Another program on a port of 127.0.0.1: it answers every request with a 200 and a body, and keeps what it was sent.
struct Other {
    port: u16,
    got: Arc<Mutex<Vec<String>>>,
}

impl Other {
    fn start() -> Other {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let got = Arc::new(Mutex::new(Vec::new()));
        let keep = got.clone();
        thread::spawn(move || {
            for mut c in listener.incoming().flatten() {
                let _ = c.set_read_timeout(Some(Duration::from_secs(5)));
                let mut buf = vec![0u8; 64 * 1024];
                let n = c.read(&mut buf).unwrap_or(0);
                keep.lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&buf[..n]).into_owned());
                let _ = c.write_all(
                    b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 26\r\nconnection: close\r\n\r\n{\"from\":\"another program\"}",
                );
            }
        });
        Other { port, got }
    }

    /// The URL in the hooks "hooks install" wrote.
    fn url(&self) -> String {
        format!("http://127.0.0.1:{}/hooks", self.port)
    }

    fn got(&self) -> Vec<String> {
        self.got.lock().unwrap().clone()
    }
}

/// A home folder with a registration in state/, and what gasho-daemon is run with in it.
struct Home {
    dir: PathBuf,
    port: u16,
}

impl Home {
    fn new(name: &str, port: u16) -> Home {
        // In /tmp, not TMPDIR: a Unix socket's path is at most 103 bytes on macOS.
        let dir = PathBuf::from("/tmp").join(format!("gasho-hooks-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let state = dir.join("state");
        std::fs::create_dir_all(&state).unwrap();
        std::fs::set_permissions(&state, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(
            state.join("daemon.json"),
            r#"{"server":"http://127.0.0.1:1","machineId":"m","token":"t","name":"n"}"#,
        )
        .unwrap();
        Home { dir, port }
    }

    fn state(&self) -> PathBuf {
        self.dir.join("state")
    }

    fn socket(&self) -> PathBuf {
        self.state().join(format!("hooks-{}.sock", self.port))
    }

    /// gasho-daemon with `args`, with no agent, no GitHub CLI and no Gasho server to reach.
    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_gasho-daemon"));
        c.args(args)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", &self.dir)
            .env("GASHO_DAEMON_CONFIG", self.state().join("daemon.json"))
            .env("GASHO_HOOK_PORT", self.port.to_string())
            .env("GASHO_HUB_URL", "ws://127.0.0.1:1/ws/daemon")
            .env("GASHO_PLUGINS", "none")
            .env("GASHO_HIBERNATE", "off");
        for bin in ["CLAUDE", "CODEX", "AGY", "QWEN", "CODEX_ACP", "GH"] {
            c.env(format!("GASHO_{bin}_BIN"), "/nonexistent/gasho-test");
        }
        c
    }

    /// `gasho-daemon run`, once its hook socket answers.
    fn run(&self) -> Running {
        let log = self.dir.join("log");
        let out = std::fs::File::create(&log).unwrap();
        let child = self
            .command(&["run"])
            .stdin(Stdio::null())
            .stderr(out.try_clone().unwrap())
            .stdout(out)
            .spawn()
            .unwrap();
        let mut r = Running { child, log };
        until("gasho-daemon's hook socket", || {
            if let Some(status) = r.child.try_wait().unwrap() {
                panic!("gasho-daemon ended ({status}):\n{}", r.log());
            }
            UnixStream::connect(self.socket()).ok()
        });
        r
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

struct Running {
    child: Child,
    log: PathBuf,
}

impl Running {
    fn log(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }

    fn end(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.end();
    }
}

/// Starts a hook's command with `input` on its stdin, as Claude Code does.
fn start_hook(mut c: Command, input: &Value) -> Child {
    let mut child = c.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.to_string().as_bytes())
        .unwrap();
    child
}

/// The end of a hook's command: whether it ended well, and what it printed.
fn ended(child: Child) -> (bool, String) {
    let out = child.wait_with_output().unwrap();
    (out.status.success(), String::from_utf8(out.stdout).unwrap())
}

fn hook(event: &str, more: Value) -> Value {
    let mut v = json!({ "hook_event_name": event, "session_id": SID });
    for (k, x) in more.as_object().unwrap() {
        v[k] = x.clone();
    }
    v
}

fn mode(p: &Path) -> u32 {
    std::fs::metadata(p).unwrap().permissions().mode() & 0o777
}

#[test]
fn with_its_port_taken_gasho_daemon_starts_says_so_and_the_hooks_of_the_settings_reach_it_through_its_socket() {
    let other = Other::start();
    let home = Home::new("taken", other.port);
    let mut daemon = home.run();

    // The socket and its folder are their owner's alone, although others could enter the folder before.
    assert!(
        std::fs::symlink_metadata(home.socket())
            .unwrap()
            .file_type()
            .is_socket()
    );
    assert_eq!(mode(&home.socket()), 0o600);
    assert_eq!(mode(&home.state()), 0o700);

    // It says that the port is taken, in its log and in doctor.
    until("the port in the log", || {
        daemon
            .log()
            .contains(&format!("cannot listen on 127.0.0.1:{}", other.port))
            .then_some(())
    });
    let doctor = until("gasho-daemon's control socket", || {
        let out = home.command(&["doctor"]).stdin(Stdio::null()).output().unwrap();
        let said = String::from_utf8(out.stdout).unwrap();
        said.contains(&format!("127.0.0.1:{} が使えません", other.port))
            .then_some(said)
    });
    assert!(
        doctor.contains(&format!("動いています（{}）", home.socket().display())),
        "{doctor}"
    );

    // A hook as an older version wrote it into the settings, with the URL: gasho-daemon holds it until something else
    // of the session says that it was answered.
    let relay = || home.command(&["hooks", "relay", &other.url()]);
    let asked = hook(
        "PermissionRequest",
        json!({ "tool_name": "Bash", "tool_input": { "command": "ls" } }),
    );
    let mut held = start_hook(relay(), &asked);
    until("the hook held", || {
        daemon
            .log()
            .contains("holds the hook of a permission request (Bash)")
            .then_some(())
    });
    assert!(held.try_wait().unwrap().is_none());
    // In a session gasho-daemon started, the hooks have the socket in their environment, and none of its settings.
    let mut in_session = relay();
    in_session
        .env_remove("GASHO_DAEMON_CONFIG")
        .env_remove("GASHO_HOOK_PORT")
        .env("GASHO_HOOK_SOCKET", home.socket());
    let prompt = hook("UserPromptSubmit", json!({ "prompt": "go on" }));
    assert_eq!(ended(start_hook(in_session, &prompt)), (true, String::new()));
    assert_eq!(ended(held), (true, String::new()));

    // gasho-daemon is gone, its socket left behind, then not even that: nothing is printed, and nothing is sent to the
    // port.
    daemon.end();
    assert!(home.socket().exists());
    assert_eq!(ended(start_hook(relay(), &asked)), (true, String::new()));
    std::fs::remove_file(home.socket()).unwrap();
    assert_eq!(ended(start_hook(relay(), &asked)), (true, String::new()));
    assert_eq!(other.got(), Vec::<String>::new());
}

/// Posts `body` to `path` of gasho-daemon's port, as the sessions an older version started do.
fn post(port: u16, path: &str, body: &Value) -> TcpStream {
    let text = body.to_string();
    let mut c = TcpStream::connect(("127.0.0.1", port)).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    let head = format!(
        "POST {path} HTTP/1.1\r\nhost: x\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        text.len()
    );
    c.write_all(format!("{head}{text}").as_bytes()).unwrap();
    c
}

fn answer(mut c: TcpStream) -> String {
    let mut out = String::new();
    c.read_to_string(&mut out).unwrap();
    out
}

#[test]
fn a_question_and_the_status_line_of_an_older_session_arrive_through_the_port_and_its_other_hooks_do_not() {
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let home = Home::new("port", port);
    let daemon = home.run();
    until("gasho-daemon's port", || TcpStream::connect(("127.0.0.1", port)).ok());
    let question = json!({ "tool_name": "AskUserQuestion", "tool_input": { "questions": [{ "question": "どちら？", "header": "形", "options": [{ "label": "A" }, { "label": "B" }], "multiSelect": false }] } });
    let held = post(port, "/hooks", &hook("PermissionRequest", question.clone()));
    until("the question held", || {
        daemon
            .log()
            .contains("holds the hook of Claude's question (AskUserQuestion)")
            .then_some(())
    });
    let line = json!({ "session_id": SID, "context_window": {} });
    assert!(answer(post(port, "/statusline", &line)).starts_with("HTTP/1.1 200 OK\r\n"));

    // A prompt says that the question was answered in the terminal: not through the port, but through the socket.
    let prompt = hook("UserPromptSubmit", json!({ "prompt": "go on" }));
    let bash = json!({ "tool_name": "Bash", "tool_input": { "command": "ls" } });
    for other in [
        prompt.clone(),
        hook("PermissionRequest", bash.clone()),
        hook("PreToolUse", bash),
        hook("PreToolUse", question),
        hook("Stop", json!({})),
    ] {
        let said = answer(post(port, "/hooks", &other));
        assert!(said.starts_with("HTTP/1.1 403 Forbidden\r\n"), "{other}: {said}");
    }
    held.set_read_timeout(Some(Duration::from_millis(300))).unwrap();
    let mut early = [0u8; 1];
    assert!((&held).read(&mut early).is_err(), "answered by a hook through the port");
    held.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    let relay = home.command(&["hooks", "relay", &format!("http://127.0.0.1:{port}/hooks")]);
    assert_eq!(ended(start_hook(relay, &prompt)), (true, String::new()));
    assert!(answer(held).starts_with("HTTP/1.1 200 OK\r\n"));
}

#[test]
fn a_second_gasho_daemon_with_the_same_state_folder_does_not_start_and_the_first_keeps_its_socket() {
    let other = Other::start();
    let home = Home::new("second", other.port);
    let _first = home.run();
    let log = home.dir.join("log-of-the-second");
    let out = std::fs::File::create(&log).unwrap();
    let mut second = Running {
        child: home
            .command(&["run"])
            .stdin(Stdio::null())
            .stderr(out.try_clone().unwrap())
            .stdout(out)
            .spawn()
            .unwrap(),
        log,
    };
    let status = until("the second gasho-daemon's end", || second.child.try_wait().unwrap());
    assert!(!status.success());
    assert!(
        second.log().contains("another gasho-daemon answers on"),
        "{}",
        second.log()
    );
    assert!(UnixStream::connect(home.socket()).is_ok());
}
