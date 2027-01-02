// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The hook socket (4rtofl/Gasho.Epic#1425) with gasho-daemon as a process: `gasho-daemon run` without an agent and
// without a Gasho server, and `gasho-daemon hooks relay <url>` as Claude Code runs the hooks "hooks install" wrote.
// Another program has the port of the URL all along. The HTTP hooks an older "hooks install" wrote become such commands
// when gasho-daemon starts (4rtofl/Gasho.Epic#1555), in a settings file of the test's own (GASHO_CLAUDE_DIR). And its
// log, which goes to the stdout of the process, where the tests of the crate have the test harness's
// (4rtofl/Gasho.Epic#1626).
#![cfg(unix)]

use std::io::{BufRead, BufReader, Read, Write};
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

    /// Claude Code's folder, in place of ~/.claude.
    fn claude(&self) -> PathBuf {
        self.dir.join("claude")
    }

    fn settings(&self) -> PathBuf {
        self.claude().join("settings.json")
    }

    fn write_settings(&self, text: &str) {
        std::fs::create_dir_all(self.claude()).unwrap();
        std::fs::write(self.settings(), text).unwrap();
    }

    /// The backups of the settings.
    fn backups(&self) -> Vec<PathBuf> {
        let Ok(files) = std::fs::read_dir(self.claude()) else {
            return Vec::new();
        };
        files
            .map(|f| f.unwrap().path())
            .filter(|f| f.to_string_lossy().contains("gasho-backup"))
            .collect()
    }

    /// gasho-daemon with `args`, with no agent, no GitHub CLI and no Gasho server to reach.
    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_gasho-daemon"));
        c.args(args);
        self.in_home(c)
    }

    /// `c` with the environment of this home, and nothing of the machine's own.
    fn in_home(&self, mut c: Command) -> Command {
        c.env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", &self.dir)
            .env("GASHO_CLAUDE_DIR", self.claude())
            .env("GASHO_DAEMON_CONFIG", self.state().join("daemon.json"))
            .env("GASHO_HOOK_PORT", self.port.to_string())
            .env("GASHO_HUB_URL", "ws://127.0.0.1:1/ws/daemon")
            .env("GASHO_PLUGINS", "none")
            .env("GASHO_HIBERNATE", "off")
            // Everything it logs is on stdout then, which is a file here (Running::log).
            .env("GASHO_DAEMON_RUNLOG", "off");
        for bin in ["CLAUDE", "CODEX", "AGY", "QWEN", "CODEX_ACP", "GH"] {
            c.env(format!("GASHO_{bin}_BIN"), "/nonexistent/gasho-test");
        }
        c
    }

    /// `gasho-daemon run`, once its hook socket answers.
    fn run(&self) -> Running {
        self.run_logging_to(None)
    }

    /// `run`, with its log on `stdout` in place of the file of Running::log.
    fn run_logging_to(&self, stdout: Option<Stdio>) -> Running {
        self.start(self.command(&["run"]), stdout)
    }

    /// Starts `run`, `gasho-daemon run`, as run_logging_to does.
    fn start(&self, mut run: Command, stdout: Option<Stdio>) -> Running {
        let log = self.dir.join("log");
        let out = std::fs::File::create(&log).unwrap();
        let child = run
            .stdin(Stdio::null())
            .stderr(out.try_clone().unwrap())
            .stdout(stdout.unwrap_or_else(|| out.into()))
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

    /// `run`, once it has started past its hooks: its control socket, opened after them, answers.
    fn run_past_its_hooks(&self) -> Running {
        let r = self.run();
        until("gasho-daemon's control socket", || {
            UnixStream::connect(self.state().join("control.sock")).ok()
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
    let port = free_port();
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
    let early = (&held).read(&mut [0u8; 1]);
    assert!(early.is_err(), "answered by a hook through the port");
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
    refused(&home, home.command(&["run"]));
    assert!(UnixStream::connect(home.socket()).is_ok());
}

/// Runs `run`, `gasho-daemon run` while another gasho-daemon has the state folder, to its end; returns its log.
fn refused(home: &Home, mut run: Command) -> String {
    let log = home.dir.join("log-of-the-second");
    let out = std::fs::File::create(&log).unwrap();
    let child = run
        .stdin(Stdio::null())
        .stderr(out.try_clone().unwrap())
        .stdout(out)
        .spawn()
        .unwrap();
    let mut second = Running { child, log };
    let status = until("the second gasho-daemon's end", || second.child.try_wait().unwrap());
    let log = second.log();
    assert!(!status.success(), "{log}");
    assert!(log.contains("cannot start: another gasho-daemon "), "{log}");
    log
}

/// Writes a program for GASHO_CODEX_BIN: a shell script that does `does`.
fn write_codex(home: &Home, does: &str) -> PathBuf {
    let codex = home.dir.join("codex");
    std::fs::write(&codex, format!("#!/bin/sh\n{does}\n")).unwrap();
    std::fs::set_permissions(&codex, std::fs::Permissions::from_mode(0o700)).unwrap();
    codex
}

/// Beside a gasho-daemon that runs, a second one whose hooks are on `port_of_second` (None: on the same port) ends
/// before it reads the sessions of Codex. The first gone, one like it goes on with them.
fn the_second_leaves_the_sessions_of_codex_alone(name: &str, port_of_second: Option<u16>) {
    let mut home = Home::new(name, free_port());
    let mut first = home.run_past_its_hooks();
    home.port = port_of_second.unwrap_or(home.port);
    let threads = home.state().join("codex-threads.json");
    // What all but the first gasho-daemon run codex with.
    let asked = home.dir.join("codex-asked");
    let codex = write_codex(&home, &format!("echo \"$@\" >>'{}'\nexit 1", asked.display()));
    let run = || {
        let mut c = home.command(&["run"]);
        c.env("GASHO_CODEX_BIN", &codex);
        c
    };

    // Whoever reads this one says in the log that it is no list.
    std::fs::write(&threads, "{}").unwrap();
    let log = refused(&home, run());
    assert!(!log.contains("codex-threads.json"), "it read them:\n{log}");

    // A session in the middle of a turn: whoever loads it connects to the app-server.
    let kept = json!([{ "threadId": SID, "cwd": home.dir, "launchedAt": 1, "turn": true }]).to_string();
    std::fs::write(&threads, &kept).unwrap();
    let log = refused(&home, run());
    assert_eq!(std::fs::read_to_string(&threads).unwrap(), kept, "{log}");
    assert!(!asked.exists(), "it ran codex:\n{log}");

    first.end();
    let _next = home.start(run(), None);
    until("the app-server asked for", || {
        std::fs::read_to_string(&asked)
            .is_ok_and(|a| a.contains("app-server daemon start"))
            .then_some(())
    });
}

// 4rtofl/Gasho.Epic#2093
#[test]
fn a_second_gasho_daemon_ends_before_it_reads_the_sessions_of_codex_and_one_alone_goes_on_with_them() {
    the_second_leaves_the_sessions_of_codex_alone("codex", None);
}

// 4rtofl/Gasho.Epic#2093: its hook socket has another name.
#[test]
fn a_second_gasho_daemon_with_another_hook_port_ends_before_it_reads_the_sessions_of_codex_too() {
    the_second_leaves_the_sessions_of_codex_alone("codex-port", Some(free_port()));
}

// 4rtofl/Gasho.Epic#2093
#[test]
fn of_gasho_daemons_started_at_once_with_one_state_folder_one_runs_and_the_others_end() {
    let home = Home::new("at-once", free_port());
    // Left by one that was killed: each would replace it.
    home.run().end();
    let mut all: Vec<Running> = (0..4)
        .map(|i| {
            let log = home.dir.join(format!("log-{i}"));
            let out = std::fs::File::create(&log).unwrap();
            let child = home
                .command(&["run"])
                .stdin(Stdio::null())
                .stderr(out.try_clone().unwrap())
                .stdout(out)
                .spawn()
                .unwrap();
            Running { child, log }
        })
        .collect();
    until("the end of all but one", || {
        all.retain_mut(|r| r.child.try_wait().unwrap().is_none());
        (all.len() <= 1).then_some(())
    });
    assert_eq!(all.len(), 1);
    assert_eq!(status(&home)["ok"], json!(true));
    assert!(all[0].child.try_wait().unwrap().is_none(), "{}", all[0].log());
}

// 4rtofl/Gasho.Epic#2093: what a gasho-daemon started goes on without it, and must not keep the next one from starting.
#[test]
fn a_gasho_daemon_starts_after_one_that_was_killed_while_what_that_one_started_still_runs() {
    let home = Home::new("killed", free_port());
    let pid_file = home.dir.join("codex-pid");
    let codex = write_codex(&home, &format!("echo $$ >>'{}'\nexec sleep 300", pid_file.display()));
    let mut run = home.command(&["run"]);
    run.env("GASHO_CODEX_BIN", &codex);
    let mut first = home.start(run, None);
    let pid = until("codex run", || {
        let pids = std::fs::read_to_string(&pid_file).ok()?;
        Some(pids.split_once('\n')?.0.to_string())
    });
    let kill = |signal: &str| Command::new("kill").args([signal, &pid]).status().unwrap().success();
    first.end();
    assert!(kill("-0"), "codex ended with gasho-daemon");
    let _next = home.run_past_its_hooks();
    assert!(kill("-9"), "codex ended before the next gasho-daemon ran");
}

// 4rtofl/Gasho.Epic#2093
#[test]
fn gasho_daemon_starts_and_says_so_when_its_state_folder_cannot_be_locked() {
    let home = Home::new("no-lock", free_port());
    // No file can be opened there.
    std::fs::create_dir(home.state().join("daemon.lock")).unwrap();
    let daemon = home.run_past_its_hooks();
    assert!(daemon.log().contains("cannot lock "), "{}", daemon.log());
}

/// What gasho-daemon answers on its control socket to what `gasho-daemon update` asks.
fn status(home: &Home) -> Value {
    let mut c = until("gasho-daemon's control socket", || {
        UnixStream::connect(home.state().join("control.sock")).ok()
    });
    c.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    c.write_all(b"{\"op\":\"daemon.status\"}\n").unwrap();
    let mut line = String::new();
    BufReader::new(c).read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line:?}"))
}

// 4rtofl/Gasho.Epic#1626: a line of the log that could not be written (a full disk) ended gasho-daemon, and again at
// each start.
#[test]
fn gasho_daemon_goes_on_when_its_log_cannot_be_written() {
    let home = Home::new("unread", free_port());
    let (read, write) = std::io::pipe().unwrap();
    drop(read);
    let mut daemon = home.run_logging_to(Some(write.into()));
    assert_eq!(status(&home)["ok"], json!(true));
    // It logs again as it goes on: a permission request that it holds, then the prompt that ends it.
    let relay = || home.command(&["hooks", "relay", &format!("http://127.0.0.1:{}/hooks", home.port)]);
    let asked = hook(
        "PermissionRequest",
        json!({ "tool_name": "Bash", "tool_input": { "command": "ls" } }),
    );
    let mut held = start_hook(relay(), &asked);
    let prompt = hook("UserPromptSubmit", json!({ "prompt": "go on" }));
    // Again until it ends: the first prompt may come before the request, and no log tells when that is held.
    until("the end of the permission request", || {
        assert_eq!(ended(start_hook(relay(), &prompt)), (true, String::new()));
        held.try_wait().unwrap()
    });
    assert_eq!(ended(held), (true, String::new()));
    assert_eq!(status(&home)["ok"], json!(true));
    assert!(daemon.child.try_wait().unwrap().is_none(), "{}", daemon.log());
}

// Every command reads daemon.env first, `run` as the service does too, whose stderr goes to the file of its log.
#[test]
fn a_daemon_env_that_cannot_be_read_ends_nothing_when_that_cannot_be_written_either() {
    let home = Home::new("env", free_port());
    std::fs::write(home.state().join("daemon.env"), b"A=\xff\n").unwrap();
    let (read, write) = std::io::pipe().unwrap();
    drop(read);
    let out = home
        .command(&["version"])
        .stdin(Stdio::null())
        .stderr(write)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
}

#[test]
fn a_line_of_the_log_has_its_time_and_gasho_daemon_before_what_it_says() {
    let home = Home::new("line", free_port());
    let daemon = home.run_past_its_hooks();
    let line = regex::Regex::new(
        r"(?m)^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z \[gasho-daemon\] machine m, Gasho server ws://127\.0\.0\.1:1/ws/daemon$",
    )
    .unwrap();
    assert!(line.is_match(&daemon.log()), "{}", daemon.log());
}

/// A port of 127.0.0.1 that nothing listens on.
fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

const EVENTS: [&str; 9] = [
    "SessionEnd",
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "PostToolUseFailure",
    "Notification",
    "Stop",
    "StopFailure",
    "PermissionRequest",
];

fn timeout_of(event: &str) -> u32 {
    if event == "PermissionRequest" { 3600 } else { 5 }
}

/// A hook as "hooks install" wrote it before `hooks relay`.
fn http_hook(port: u16, event: &str) -> Value {
    json!({
        "type": "http", "url": format!("http://127.0.0.1:{port}/hooks"), "timeout": timeout_of(event),
        "headers": { "x-gasho-secret": "s3" }
    })
}

/// The hooks "hooks install" wrote before `hooks relay`.
fn http_hooks(port: u16) -> Value {
    EVENTS
        .iter()
        .map(|e| (e.to_string(), json!([{ "hooks": [http_hook(port, e)] }])))
        .collect::<serde_json::Map<_, _>>()
        .into()
}

/// The hooks' command, as "hooks install" writes it now.
fn relay_command(port: u16) -> String {
    let program = std::fs::canonicalize(env!("CARGO_BIN_EXE_gasho-daemon")).unwrap();
    format!(
        "'{}' 'hooks' 'relay' 'http://127.0.0.1:{port}/hooks'",
        program.display()
    )
}

fn relay_group(port: u16, event: &str) -> Value {
    json!({ "hooks": [{ "type": "command", "command": relay_command(port), "timeout": timeout_of(event) }] })
}

// 4rtofl/Gasho.Epic#1555
#[test]
fn http_hooks_of_an_older_install_become_relays_when_gasho_daemon_starts_and_a_permission_request_reaches_it() {
    let port = free_port();
    let home = Home::new("http", port);
    home.write_settings(&json!({ "hooks": http_hooks(port) }).to_string());
    let daemon = home.run_past_its_hooks();

    // As Claude Code runs what the settings say now.
    let settings: Value = serde_json::from_str(&std::fs::read_to_string(home.settings()).unwrap()).unwrap();
    let start = |event: &str, more: Value| {
        let command = settings["hooks"][event][0]["hooks"][0]["command"]
            .as_str()
            .unwrap_or_else(|| panic!("no command for {event}: {settings}\n{}", daemon.log()));
        let mut c = Command::new("/bin/sh");
        c.args(["-c", command]);
        start_hook(home.in_home(c), &hook(event, more))
    };
    let mut held = start(
        "PermissionRequest",
        json!({ "tool_name": "Bash", "tool_input": { "command": "ls" } }),
    );
    until("the hook held", || {
        daemon
            .log()
            .contains("holds the hook of a permission request (Bash)")
            .then_some(())
    });
    assert!(held.try_wait().unwrap().is_none());
    let prompt = start("UserPromptSubmit", json!({ "prompt": "go on" }));
    assert_eq!(ended(prompt), (true, String::new()));
    assert_eq!(ended(held), (true, String::new()));
}

// 4rtofl/Gasho.Epic#1555
#[test]
fn only_gashos_http_hooks_are_replaced_when_gasho_daemon_starts_and_what_was_there_is_kept_in_a_backup() {
    let port = free_port();
    let home = Home::new("replaced", port);
    let done = json!({ "hooks": [{ "type": "command", "command": "say done" }] });
    let elsewhere = json!({ "hooks": [{ "type": "http", "url": "http://127.0.0.1:1/hooks", "timeout": 5 }] });
    let audit = json!({ "type": "command", "command": "audit" });
    let mut before = json!({
        "model": "opus",
        "hooks": http_hooks(port),
        "permissions": { "allow": ["Bash(ls:*)"] },
    });
    before["hooks"]["SessionStart"] = json!([done]);
    before["hooks"]["Stop"].as_array_mut().unwrap().insert(0, done.clone());
    before["hooks"]["Notification"]
        .as_array_mut()
        .unwrap()
        .push(elsewhere.clone());
    // Another's hook in one group with Gasho's.
    before["hooks"]["PreToolUse"] = json!([{ "matcher": "Bash", "hooks": [audit, http_hook(port, "PreToolUse")] }]);
    let text = before.to_string();
    home.write_settings(&text);
    let daemon = home.run_past_its_hooks();

    let mut expected = before.clone();
    for event in EVENTS {
        expected["hooks"][event] = json!([relay_group(port, event)]);
    }
    expected["hooks"]["Stop"] = json!([done, relay_group(port, "Stop")]);
    expected["hooks"]["Notification"] = json!([elsewhere, relay_group(port, "Notification")]);
    expected["hooks"]["PreToolUse"] = json!([{ "matcher": "Bash", "hooks": [audit] }, relay_group(port, "PreToolUse")]);
    let after: Value = serde_json::from_str(&std::fs::read_to_string(home.settings()).unwrap()).unwrap();
    assert_eq!(after, expected, "{}", daemon.log());

    let backups = home.backups();
    assert_eq!(backups.len(), 1, "{backups:?}");
    assert_eq!(std::fs::read_to_string(&backups[0]).unwrap(), text);
    let log = daemon.log();
    assert!(log.contains(&backups[0].display().to_string()), "{log}");
}

// 4rtofl/Gasho.Epic#1555
#[test]
fn settings_with_no_http_hook_for_its_port_stay_as_they_are_when_gasho_daemon_starts() {
    let port = free_port();
    let relays: serde_json::Map<String, Value> = EVENTS
        .iter()
        .map(|e| (e.to_string(), json!([relay_group(port, e)])))
        .collect();
    for (name, settings) in [
        ("no-file", None),
        (
            "none",
            Some(
                json!({ "model": "opus", "hooks": { "Stop": [{ "hooks": [{ "type": "command", "command": "say done" }] }] } }),
            ),
        ),
        ("relays", Some(json!({ "hooks": relays }))),
        ("other-port", Some(json!({ "hooks": http_hooks(1) }))),
    ] {
        let home = Home::new(name, port);
        let text = settings.map(|s| s.to_string());
        if let Some(t) = &text {
            home.write_settings(t);
        }
        let daemon = home.run_past_its_hooks();
        assert_eq!(
            std::fs::read_to_string(home.settings()).ok(),
            text,
            "{name}:\n{}",
            daemon.log()
        );
        assert_eq!(home.backups(), Vec::<PathBuf>::new(), "{name}");
    }
}

// 4rtofl/Gasho.Epic#1555
#[test]
fn gasho_daemon_starts_and_says_why_when_the_settings_cannot_be_read_or_written() {
    let port = free_port();
    // Not JSON.
    let home = Home::new("not-json", port);
    let text = format!("{{ \"hooks\": {} // mine\n", http_hooks(port));
    home.write_settings(&text);
    let mut daemon = home.run_past_its_hooks();
    let why = format!("could not replace the HTTP hooks: {}: ", home.settings().display());
    let log = daemon.log();
    assert!(log.contains(&why), "{log}");
    assert_eq!(std::fs::read_to_string(home.settings()).unwrap(), text);
    assert_eq!(home.backups(), Vec::<PathBuf>::new());
    daemon.end();

    // In a folder that cannot be written.
    let home = Home::new("read-only", port);
    let text = json!({ "hooks": http_hooks(port) }).to_string();
    home.write_settings(&text);
    std::fs::set_permissions(home.claude(), std::fs::Permissions::from_mode(0o500)).unwrap();
    let daemon = home.run_past_its_hooks();
    // For the folder to be removed at the end.
    std::fs::set_permissions(home.claude(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let log = daemon.log();
    assert!(log.contains("could not replace the HTTP hooks: "), "{log}");
    assert_eq!(std::fs::read_to_string(home.settings()).unwrap(), text);
    assert_eq!(home.backups(), Vec::<PathBuf>::new());
}
