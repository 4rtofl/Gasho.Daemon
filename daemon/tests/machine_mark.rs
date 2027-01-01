// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The conditions of 4rtofl/Gasho.Daemon#641: what a Gasho server is told of the machine gasho-daemon runs on. Each
// gasho-daemon is a process of its own, with a home folder that is thrown away.
// On Windows, tests/windows.rs has its own.
#![cfg(unix)]
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::{self, Message};

const WAIT: Duration = Duration::from_secs(60);

/// A Gasho server of before the mark: it welcomes every gasho-daemon, reads what it knows and answers nothing else.
/// Its port, and every message it is sent, with the number of its connection.
fn gasho_server() -> (u16, Receiver<(usize, Value)>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let (tx, sent) = mpsc::channel();
    thread::spawn(move || {
        for (n, s) in l.incoming().flatten().enumerate() {
            let tx = tx.clone();
            thread::spawn(move || {
                let Ok(mut ws) = tungstenite::accept(s) else { return };
                while let Ok(m) = ws.read() {
                    let Message::Text(t) = m else { continue };
                    let v: Value = serde_json::from_str(&t).unwrap();
                    if v["type"] == "hello" {
                        let _ = ws.send(Message::text(r#"{"type":"welcome"}"#));
                    }
                    let _ = tx.send((n, v));
                }
            });
        }
    });
    (port, sent)
}

/// The next message of `kind` that a gasho-daemon sends.
fn next(sent: &Receiver<(usize, Value)>, kind: &str) -> (usize, Value) {
    let end = Instant::now() + WAIT;
    loop {
        let left = end.saturating_duration_since(Instant::now());
        let (n, v) = sent.recv_timeout(left).unwrap_or_else(|_| panic!("no {kind}"));
        if v["type"] == kind {
            return (n, v);
        }
    }
}

struct Home(PathBuf);

impl Home {
    fn new(name: &str) -> Home {
        // In /tmp, not TMPDIR: a Unix socket's path is at most 103 bytes on macOS.
        let home = PathBuf::from("/tmp").join(format!("gasho-mark-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join("gasho")).unwrap();
        Home(home)
    }

    fn register(&self, port: u16, machine: &str) {
        let text =
            json!({"server": format!("http://127.0.0.1:{port}"), "machineId": machine, "token": "t", "name": "box"});
        std::fs::write(self.0.join("gasho/daemon.json"), text.to_string()).unwrap();
    }

    fn mark_file(&self) -> PathBuf {
        self.0.join(".local/share/gasho/machine-mark")
    }

    fn run(&self, program: &Path) -> Daemon {
        let hooks = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let mut c = Command::new(program);
        c.arg("run")
            .env_clear()
            .env("HOME", &self.0)
            .env("PATH", "/usr/bin:/bin")
            .env("GASHO_DAEMON_CONFIG", self.0.join("gasho/daemon.json"))
            .env("GASHO_DAEMON_HOME", self.0.join("installed"))
            .env("GASHO_HOOK_PORT", hooks.to_string())
            .env("GASHO_PLUGINS", "none")
            .stdin(Stdio::null());
        for agent in ["CLAUDE", "CODEX", "AGY", "QWEN", "CODEX_ACP", "GH"] {
            c.env(format!("GASHO_{agent}_BIN"), "/nonexistent");
        }
        Daemon(c.spawn().unwrap())
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Daemon(Child);

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn program() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_gasho-daemon"))
}

// 1, 3
#[test]
fn a_gasho_server_is_told_the_mark_and_the_os_of_the_machine() {
    let (port, sent) = gasho_server();
    let home = Home::new("told");
    home.register(port, "m1");
    let _d = home.run(program());
    let (_, told) = next(&sent, "capabilities");
    let host = &told["host"];
    let os = if cfg!(target_os = "macos") { "macos" } else { "linux" };
    assert_eq!(host["os"], os, "{host}");
    let mark = host["mark"].as_str().expect("a mark");
    assert!(
        mark.len() == 32 && mark.bytes().all(|b| b.is_ascii_hexdigit()),
        "{mark}"
    );
    // It is what the file holds, where gasho-senju and gasho-hub read it too.
    assert_eq!(std::fs::read_to_string(home.mark_file()).unwrap().trim(), mark);
    // Nothing else of the machine is told with it: neither its name, nor its address, nor a number of its hardware.
    let keys: Vec<&String> = host.as_object().unwrap().keys().collect();
    assert!(
        keys.iter().all(|k| ["mark", "os", "osName"].contains(&k.as_str())),
        "{host}"
    );
}

// 2
#[test]
fn a_restart_an_update_and_another_registration_leave_the_mark_as_it_is() {
    let (port, sent) = gasho_server();
    let home = Home::new("kept");
    home.register(port, "m1");
    let mark = |d: Daemon| {
        let m = next(&sent, "capabilities").1["host"]["mark"].clone();
        drop(d);
        // What it still sent before it ended is not the next one's.
        thread::sleep(Duration::from_millis(200));
        while sent.try_recv().is_ok() {}
        m
    };
    let first = mark(home.run(program()));
    assert!(first.is_string(), "{first}");
    assert_eq!(mark(home.run(program())), first);
    // An update puts another program in another folder, which then runs with the same home.
    let newer = home.0.join("installed/versions/9.9.9");
    std::fs::create_dir_all(&newer).unwrap();
    std::fs::copy(program(), newer.join("gasho-daemon")).unwrap();
    assert_eq!(mark(home.run(&newer.join("gasho-daemon"))), first);
    home.register(port, "m2");
    assert_eq!(mark(home.run(program())), first);
}

// 4
#[test]
fn with_a_gasho_server_that_knows_no_mark_everything_goes_on_as_before() {
    let (port, sent) = gasho_server();
    let home = Home::new("before");
    home.register(port, "m1");
    let _d = home.run(program());
    // The hello is as it was: a Gasho server of before reads it whole.
    let (first, hello) = next(&sent, "hello");
    let mut keys: Vec<&str> = hello.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, ["daemonVersion", "machineId", "token", "type"]);
    // What follows is told on the same connection: it is not closed for the mark.
    assert_eq!(next(&sent, "capabilities").0, first);
    let end = Instant::now() + Duration::from_secs(3);
    while let Ok((n, v)) = sent.recv_timeout(end.saturating_duration_since(Instant::now())) {
        assert_eq!(n, first, "it connected again: {v}");
    }
}
