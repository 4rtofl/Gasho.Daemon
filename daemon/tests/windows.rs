// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// gasho-daemon on Windows (4rtofl/Gasho.Epic#1565), as it is used: `gasho-daemon run` as a process of its own, in a home
// folder of its own, against a Gasho server of this test, with the mock agents (docs/mock-agents.md) in place of Claude
// Code and Codex. Everything between the two is the real one: gasho-terminal-host and its ConPTY, the named pipes, the
// hooks, the jobs. The number over a test is the condition of 4rtofl/Gasho.Daemon#640 it checks. How it is installed, put
// into the sign-in, updated and taken away is checked with the release's files by scripts/check-windows.ps1.
#![cfg(windows)]

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use gasho_os::ipc::blocking::LocalStream;
use gasho_os::{fs, process};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::{self, Message, WebSocket};

fn until<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(90);
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(Instant::now() < end, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(50));
    }
}

/// What the Gasho server was told, and what it has yet to tell.
#[derive(Default)]
struct Told {
    /// Every message of gasho-daemon but the sessions.
    got: Vec<Value>,
    sessions: HashMap<String, Value>,
    /// The WebSockets opened so far.
    connections: usize,
    to_send: Vec<String>,
    asked: u64,
    /// How often what was set on the direct way was handed over.
    handed_over: usize,
}

/// A Gasho server that pairs every machine, and welcomes every gasho-daemon.
#[derive(Clone)]
struct Hub {
    port: u16,
    told: Arc<Mutex<Told>>,
}

const TOKEN: &str = "a-token-of-this-test";

impl Hub {
    fn start() -> Hub {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let hub = Hub {
            port: l.local_addr().unwrap().port(),
            told: Arc::default(),
        };
        let own = hub.clone();
        thread::spawn(move || {
            for s in l.incoming().flatten() {
                let own = own.clone();
                thread::spawn(move || own.serve(s));
            }
        });
        hub
    }

    fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    fn lock(&self) -> MutexGuard<'_, Told> {
        self.told.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn serve(&self, mut s: TcpStream) {
        let mut head = [0u8; 4096];
        let n = until("a request", || match s.peek(&mut head) {
            Ok(0) => Some(0),
            Ok(n) if head[..n].windows(4).any(|w| w == b"\r\n\r\n") => Some(n),
            _ => None,
        });
        let head = String::from_utf8_lossy(&head[..n]).to_lowercase();
        if head.contains("upgrade: websocket") {
            return self.talk(tungstenite::accept(s).unwrap());
        }
        let mut r = BufReader::new(s.try_clone().unwrap());
        let mut length = 0;
        loop {
            let mut line = String::new();
            if r.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                break;
            }
            if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                length = n.trim().parse().unwrap();
            }
        }
        let _ = r.read_exact(&mut vec![0; length]);
        let (status, body) = if head.starts_with("post /api/pair ") {
            (
                "200 OK",
                json!({ "deviceId": "m1", "name": "box", "token": TOKEN }).to_string(),
            )
        } else if head.starts_with("post /api/handover ") {
            self.lock().handed_over += 1;
            ("200 OK", "{}".into())
        } else if head.starts_with("get / ") {
            ("200 OK", String::new())
        } else {
            ("404 Not Found", "{}".to_string())
        };
        let _ = write!(
            s,
            "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
    }

    fn talk(&self, mut ws: WebSocket<TcpStream>) {
        let me = {
            let mut t = self.lock();
            t.connections += 1;
            t.to_send.clear();
            t.connections
        };
        ws.get_ref().set_read_timeout(Some(Duration::from_millis(20))).unwrap();
        loop {
            match ws.read() {
                Ok(Message::Text(m)) => {
                    let m: Value = serde_json::from_str(&m).unwrap();
                    let hello = m["type"] == "hello";
                    self.keep(m);
                    if hello && ws.send(Message::text(r#"{"type":"welcome"}"#)).is_err() {
                        return;
                    }
                }
                Ok(_) => {}
                Err(tungstenite::Error::Io(e))
                    if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
                Err(_) => return,
            }
            let out = {
                let mut t = self.lock();
                if t.connections != me {
                    return;
                }
                std::mem::take(&mut t.to_send)
            };
            for m in out {
                if ws.send(Message::text(m)).is_err() {
                    return;
                }
            }
        }
    }

    fn keep(&self, m: Value) {
        let mut t = self.lock();
        let all = m["type"] == "sessions";
        if !all && m["type"] != "sessions.changed" {
            return t.got.push(m);
        }
        if all {
            t.sessions.clear();
        }
        if let Some(ids) = m["ids"].as_array() {
            t.sessions.retain(|id, _| ids.iter().any(|i| i == id));
        }
        for s in m["sessions"].as_array().unwrap() {
            t.sessions.insert(s["sessionId"].as_str().unwrap().into(), s.clone());
        }
    }

    fn send(&self, m: Value) {
        self.lock().to_send.push(m.to_string());
    }

    /// The first message `f` takes, of those gasho-daemon sent.
    fn got(&self, what: &str, f: impl Fn(&Value) -> bool) -> Value {
        until(what, || self.lock().got.iter().find(|m| f(m)).cloned())
    }

    /// Asks with a request id, and waits for the answer that carries it.
    fn ask(&self, mut m: Value) -> Value {
        let id = {
            let mut t = self.lock();
            t.asked += 1;
            format!("r{}", t.asked)
        };
        m["requestId"] = json!(id);
        let what = format!("the answer to {m}");
        self.send(m);
        self.got(&what, |a| a["requestId"] == id.as_str())
    }

    /// Asks for what must go well; its result.
    fn command(&self, m: Value) -> Value {
        let what = m.to_string();
        let r = self.ask(m)["result"].clone();
        assert_eq!(r["ok"], true, "{what}: {r}");
        r
    }

    fn connected(&self, times: usize) {
        until("gasho-daemon", || (self.lock().connections >= times).then_some(()));
        self.got("its hello", |m| m["type"] == "hello" && m["token"] == TOKEN);
    }

    fn session(&self, id: &str) -> Option<Value> {
        self.lock().sessions.get(id).cloned()
    }

    fn launch(&self, agent: &str, cwd: &Path) -> String {
        let r = self.command(json!({
            "type": "session.launch", "agent": agent, "cwd": cwd, "name": format!("窓 {agent}"), "trust": true,
        }));
        let known = r["sessionId"].as_str().map(str::to_string);
        until("the session", || {
            let t = self.lock();
            match &known {
                Some(id) => t.sessions.contains_key(id).then(|| id.clone()),
                None => t.sessions.keys().next().cloned(),
            }
        })
    }

    fn input(&self, session: &str, text: &str) {
        self.command(json!({ "type": "session.input", "sessionId": session, "text": text }));
    }

    /// The conversation as JSON.
    fn conversation(&self, session: &str) -> String {
        self.ask(json!({ "type": "transcript.get", "sessionId": session, "limit": 200 }))["entries"].to_string()
    }

    fn says(&self, session: &str, text: &str) {
        until(text, || {
            let found = self.conversation(session).contains(text);
            if !found {
                thread::sleep(Duration::from_millis(300));
            }
            found.then_some(())
        });
    }

    /// A message and its answer, then a tool the session asks for, allowed and denied: in `session`.
    fn talks_and_asks(&self, session: &str) {
        self.input(session, "窓から一言");
        self.says(session, "「窓から一言」を受け取りました");
        self.says(session, "これはモックのエージェントの返事です");
        for (decision, after) in [("allow", "gasho-mock.txt を作りました"), ("deny", "")] {
            self.input(session, &format!("/mock:ask {decision}"));
            let asked = until("the question", || {
                let s = self.session(session)?;
                let asked = s["permissionRequests"].as_array()?.first()?.clone();
                Some(asked)
            });
            assert!(asked["input"].to_string().contains("touch gasho-mock.txt"), "{asked}");
            self.command(json!({
                "type": "permission.answer", "sessionId": session, "permissionId": asked["id"], "decision": decision,
            }));
            until("the end of the question", || {
                let s = self.session(session)?;
                s["permissionRequests"]
                    .as_array()
                    .is_none_or(Vec::is_empty)
                    .then_some(())
            });
            self.says(session, after);
        }
    }

    /// What a terminal drew so far.
    fn drawn(&self, terminal: &str) -> String {
        let t = self.lock();
        let of = |m: &&Value| m["type"] == "terminal.output" && m["terminal"] == terminal;
        t.got.iter().filter(of).filter_map(|m| m["data"].as_str()).collect()
    }
}

/// A working server with nothing on it, whose every path has spaces and Japanese in it (7).
struct Machine {
    home: PathBuf,
    hook_port: u16,
}

impl Machine {
    fn new(name: &str) -> Machine {
        let home = fs::plain(&fs::real_path(std::env::temp_dir()).unwrap())
            .join(format!("gasho 窓 {} {name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join("作業 フォルダー")).unwrap();
        let hook_port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        Machine { home, hook_port }
    }

    fn work(&self) -> PathBuf {
        self.home.join("作業 フォルダー")
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_gasho-daemon"));
        c.args(args)
            .env("USERPROFILE", &self.home)
            .env("LOCALAPPDATA", self.home.join("AppData/Local"))
            .env("APPDATA", self.home.join("AppData/Roaming"))
            .env("GASHO_HOOK_PORT", self.hook_port.to_string())
            .env("GASHO_PLUGINS", "none")
            .env("GASHO_MOCK_AGENTS", "1")
            .env("GASHO_MOCK_AGENTS_DELAY_MS", "1")
            .env("GASHO_MOCK_AGENTS_FOLDER", self.work())
            .env("GASHO_GH_BIN", r"C:\nonexistent\gh.exe")
            .stdin(Stdio::null());
        // What a session of Gasho that runs these tests has.
        for v in [
            "HOME",
            "GASHO_CODE",
            "GASHO_HOOK_SOCKET",
            "GASHO_DAEMON_CONFIG",
            "GASHO_DAEMON_HOME",
        ] {
            c.env_remove(v);
        }
        c
    }

    fn registration(&self) -> PathBuf {
        self.home.join(".config").join("gasho").join("daemon.json")
    }

    fn register(&self, hub: &Hub) {
        let o = self
            .command(&["register", "--server", &hub.url(), "--code", "123456"])
            .output()
            .unwrap();
        assert!(o.status.success(), "{o:?}");
        assert!(self.registration().is_file());
    }

    fn run(&self) -> Daemon {
        terminal_host_is_built();
        let mut child = self
            .command(&["run"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let log: Arc<Mutex<Vec<String>>> = Arc::default();
        let (out, err) = (child.stdout.take().unwrap(), child.stderr.take().unwrap());
        for from in [Box::new(out) as Box<dyn Read + Send>, Box::new(err)] {
            let log = log.clone();
            thread::spawn(move || {
                for line in BufReader::new(from).lines().map_while(Result::ok) {
                    log.lock().unwrap().push(line);
                }
            });
        }
        Daemon { child, log }
    }

    /// Registered with `hub`, and connected to it.
    fn connected(name: &str, hub: &Hub) -> (Machine, Daemon) {
        let m = Machine::new(name);
        m.register(hub);
        let d = m.run();
        hub.connected(1);
        (m, d)
    }
}

impl Machine {
    /// Prints what the terminals of the sessions show, for a test that failed.
    fn show_screens(&self) {
        for socket in walk(&self.home) {
            let of_terminal = socket.parent().is_some_and(|d| d.ends_with("terminals"));
            if !of_terminal || socket.extension().is_none_or(|e| e != "sock") {
                continue;
            }
            let mut line = String::new();
            if let Ok(mut c) = LocalStream::connect(&socket) {
                let _ = c.write_all(b"{\"op\":\"screen\"}\n");
                let _ = BufReader::new(c).read_line(&mut line);
            }
            println!("the screen of {}: {line}", socket.display());
        }
    }
}

impl Drop for Machine {
    fn drop(&mut self) {
        if thread::panicking() {
            self.show_screens();
        }
        // The hosts of the sessions go on without gasho-daemon: each is told to end.
        for e in walk(&self.home) {
            if e.extension().is_some_and(|e| e == "json")
                && let Ok(text) = std::fs::read_to_string(&e)
                && let Ok(v) = serde_json::from_str::<Value>(&text)
                && let Some(pid) = v["hostPid"].as_i64()
            {
                process::signal(pid as i32, process::SIGKILL);
            }
        }
        // And the server of Codex, which goes on without its sessions.
        for p in processes_of(&self.home) {
            if let Some(pid) = p.split(' ').next().and_then(|p| p.parse().ok()) {
                process::signal(pid, process::SIGKILL);
            }
        }
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

/// Every file under `dir`, links not followed.
fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut all = Vec::new();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        match e.file_type() {
            Ok(t) if t.is_dir() => all.extend(walk(&e.path())),
            Ok(t) if t.is_file() => all.push(e.path()),
            _ => {}
        }
    }
    all
}

/// gasho-daemon starts the gasho-terminal-host beside it.
fn terminal_host_is_built() {
    let file = Path::new(env!("CARGO_BIN_EXE_gasho-daemon")).with_file_name("gasho-terminal-host.exe");
    assert!(
        file.is_file(),
        "{} is not built: cargo test --workspace builds it",
        file.display()
    );
}

struct Daemon {
    child: Child,
    log: Arc<Mutex<Vec<String>>>,
}

impl Daemon {
    /// Ends it at once, as a crash does.
    fn kill(mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        // Shown by cargo when the test fails.
        println!("{}", self.log.lock().unwrap().join("\n"));
    }
}

// 1: registered, it is connected, and again at its next start (what the sign-in does: scripts/check-windows.ps1).
// 9: nobody but this user reads the registration.
#[test]
fn a_registered_machine_connects_at_each_start_and_its_registration_is_this_users_alone() {
    let hub = Hub::start();
    let (m, d) = Machine::connected("register", &hub);
    let can = hub.got("what it can do", |m| m["type"] == "capabilities");
    assert_eq!(can["canLaunch"], true, "{can}");
    assert_eq!(can["canTerminal"], true, "{can}");
    assert!(fs::is_private(&m.registration()).unwrap());
    d.kill();
    let _d = m.run();
    hub.connected(2);
}

/// The mark and the OS that the Gasho server is told of this machine, which the next start tells again.
fn host_told(hub: &Hub) -> Value {
    hub.got("what it runs on", |m| m["type"] == "capabilities")["host"].clone()
}

// The conditions of 4rtofl/Gasho.Daemon#641 on Windows (tests/machine_mark.rs on the others): the Gasho server is told
// the mark that %LOCALAPPDATA%\gasho\machine-mark holds, where gasho-senju and gasho-hub read it too, and a start or
// another registration leaves it as it is. Nobody but this user reads it.
#[test]
fn the_mark_of_the_machine_is_told_kept_and_this_users_alone() {
    let hub = Hub::start();
    let (m, mut d) = Machine::connected("mark", &hub);
    let host = host_told(&hub);
    assert_eq!(host["os"], "windows", "{host}");
    let mark = host["mark"].as_str().expect("a mark").to_string();
    assert!(
        mark.len() == 32 && mark.bytes().all(|b| b.is_ascii_hexdigit()),
        "{mark}"
    );
    let file = m.home.join("AppData").join("Local").join("gasho").join("machine-mark");
    assert_eq!(std::fs::read_to_string(&file).unwrap().trim(), mark);
    assert!(fs::is_private(&file).unwrap());
    for (times, machine) in [(2, "m1"), (3, "m2")] {
        d.kill();
        let mut r: Value = serde_json::from_str(&std::fs::read_to_string(m.registration()).unwrap()).unwrap();
        r["machineId"] = json!(machine);
        std::fs::write(m.registration(), r.to_string()).unwrap();
        hub.lock().got.clear();
        d = m.run();
        hub.connected(times);
        hub.got("the registration", |h| {
            h["type"] == "hello" && h["machineId"] == machine
        });
        assert_eq!(host_told(&hub), host, "{machine}");
    }
    assert_eq!(std::fs::read_to_string(&file).unwrap().trim(), mark);
}

// 2, 7
#[test]
fn a_session_of_claude_code_answers_and_asks_in_a_folder_with_spaces_and_japanese() {
    let hub = Hub::start();
    let (m, _d) = Machine::connected("claude", &hub);
    let id = hub.launch("claude", &m.work());
    assert_eq!(hub.session(&id).unwrap()["cwd"], json!(m.work()));
    hub.talks_and_asks(&id);
}

// 3, 7
#[test]
fn a_session_of_codex_answers_and_asks_in_a_folder_with_spaces_and_japanese() {
    let hub = Hub::start();
    let (m, _d) = Machine::connected("codex", &hub);
    let id = hub.launch("codex", &m.work());
    assert_eq!(hub.session(&id).unwrap()["cwd"], json!(m.work()));
    hub.talks_and_asks(&id);
}

// 7
#[test]
fn the_files_and_the_history_of_a_folder_with_spaces_and_japanese_are_shown() {
    let hub = Hub::start();
    let (m, _d) = Machine::connected("files", &hub);
    let work = m.work();
    std::fs::create_dir(work.join("中 の フォルダー")).unwrap();
    std::fs::write(work.join("中 の フォルダー").join("読む もの.txt"), "ここに\n").unwrap();
    let git = |args: &[&str]| {
        let o = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(args)
            .current_dir(&work)
            .output()
            .unwrap();
        assert!(o.status.success(), "{o:?}");
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "はじめの一歩"]);
    let id = hub.launch("claude", &work);
    let dir = |path: &str| {
        let d = hub.ask(json!({ "type": "dir.get", "sessionId": id, "path": path }));
        let entries = d["dir"]["entries"].as_array().unwrap_or_else(|| panic!("{d}")).clone();
        let names = entries.iter().map(|e| e["name"].as_str().unwrap().to_string());
        (
            d["dir"]["path"].as_str().unwrap().to_string(),
            names.collect::<Vec<_>>(),
        )
    };
    let (top, names) = dir("");
    assert!(names.contains(&"中 の フォルダー".to_string()), "{top}: {names:?}");
    // What is in the session's folder is asked for from there, with "/" on every system (rel_path_problem).
    assert_eq!(dir("中 の フォルダー").1, ["読む もの.txt"]);
    let f = hub.ask(json!({ "type": "file.get", "sessionId": id, "path": "中 の フォルダー/読む もの.txt" }));
    assert_eq!(f["file"]["text"], "ここに\n", "{f}");
    for outside in [
        work.join("中 の フォルダー").to_string_lossy().as_ref(),
        r"..\gasho",
        "C:x",
    ] {
        let d = hub.ask(json!({ "type": "dir.get", "sessionId": id, "path": outside }));
        assert!(d["error"].is_string(), "{outside}: {d}");
    }
    let g = hub.ask(json!({ "type": "git.graph.get", "sessionId": id }));
    assert_eq!(g["graph"]["commits"][0]["subject"], "はじめの一歩", "{g}");
    assert_eq!(g["graph"]["head"], "main", "{g}");
}

/// Opens a terminal in the session's folder, once what is typed is taken.
fn open_terminal(hub: &Hub, session: &str, terminal: &str) {
    hub.send(json!({ "type": "terminal.open", "sessionId": session, "terminal": terminal, "cols": 80, "rows": 24 }));
    let opened = hub.got("the terminal", |m| {
        m["type"] == "terminal.opened" && m["terminal"] == terminal
    });
    assert!(opened["error"].is_null(), "{opened}");
    types(hub, terminal, "echo ('re' + 'ady')", "ready");
}

/// Types a line, until what it prints is drawn.
fn types(hub: &Hub, terminal: &str, line: &str, prints: &str) {
    hub.send(json!({ "type": "terminal.input", "terminal": terminal, "data": format!("{line}\r") }));
    until(prints, || hub.drawn(terminal).contains(prints).then_some(()));
}

// 4; 6: what a terminal started ends with it.
#[test]
fn a_terminal_takes_what_is_typed_follows_its_size_and_ends_with_all_it_started() {
    let hub = Hub::start();
    let (m, _d) = Machine::connected("terminal", &hub);
    let id = hub.launch("claude", &m.work());
    open_terminal(&hub, &id, "t1");
    types(&hub, "t1", "echo \"at:$((Get-Location).Path)\"", "at:C:");
    let size = "echo \"size:$($Host.UI.RawUI.WindowSize.Width)x$($Host.UI.RawUI.WindowSize.Height)\"";
    types(&hub, "t1", size, "size:80x24");
    hub.send(json!({ "type": "terminal.resize", "terminal": "t1", "cols": 101, "rows": 31 }));
    until("the new size", || {
        hub.send(json!({ "type": "terminal.input", "terminal": "t1", "data": format!("{size}\r") }));
        thread::sleep(Duration::from_millis(500));
        hub.drawn("t1").contains("size:101x31").then_some(())
    });
    let file = m.home.join("pid");
    let started = format!(
        "$p = Start-Process -PassThru -WindowStyle Hidden ping.exe -ArgumentList '-n','600','127.0.0.1'; \
         Set-Content -Encoding ascii -LiteralPath '{}' -Value $p.Id",
        file.display()
    );
    types(&hub, "t1", &format!("{started}; echo ('star' + 'ted')"), "started");
    let pid: i32 = until("the process the terminal started", || {
        std::fs::read_to_string(&file).ok()?.trim().parse().ok()
    });
    assert!(process::is_alive(pid));
    hub.send(json!({ "type": "terminal.end", "terminal": "t1" }));
    until("the end of what the terminal started", || {
        (!process::is_alive(pid)).then_some(())
    });
}

/// The processes of this machine whose command line names `folder`: what its sessions run.
fn processes_of(folder: &Path) -> Vec<String> {
    let query = "[Console]::OutputEncoding = [Text.Encoding]::UTF8; Get-CimInstance Win32_Process | \
                 ForEach-Object { \"$($_.ProcessId) $($_.ParentProcessId) $($_.CommandLine)\" }";
    let o = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", query])
        .output()
        .unwrap();
    let folder = folder.to_string_lossy().to_lowercase();
    String::from_utf8_lossy(&o.stdout)
        .lines()
        .filter(|l| l.to_lowercase().contains(&folder))
        .map(str::to_string)
        .collect()
}

// 6
#[test]
fn a_session_that_is_ended_leaves_no_process() {
    let hub = Hub::start();
    let (m, _d) = Machine::connected("end", &hub);
    for agent in ["claude", "codex"] {
        let id = hub.launch(agent, &m.work());
        hub.input(&id, "一言");
        hub.says(&id, "「一言」を受け取りました");
        if agent == "claude" {
            assert!(!processes_of(&m.home).is_empty());
        }
        hub.command(json!({ "type": "session.remove", "sessionId": id }));
        // Codex's server goes on for the next session: what is left is not the session's.
        let of_session = |l: &String| !l.contains("app-server");
        until("the end of the session's processes", || {
            let left: Vec<_> = processes_of(&m.home).into_iter().filter(of_session).collect();
            println!("{agent}: {left:?}");
            left.is_empty().then_some(())
        });
    }
}

// 5
#[test]
fn sessions_go_on_while_gasho_daemon_is_started_again() {
    let hub = Hub::start();
    let (m, d) = Machine::connected("again", &hub);
    let claude = hub.launch("claude", &m.work());
    let codex = hub.launch("codex", &m.work());
    hub.input(&claude, "まえの文");
    hub.says(&claude, "「まえの文」を受け取りました");
    open_terminal(&hub, &claude, "t1");
    let before = hub.session(&claude).unwrap()["pid"].clone();
    assert!(before.is_i64(), "{before}");
    d.kill();
    hub.lock().sessions.clear();
    let _d = m.run();
    hub.connected(2);
    for id in [&claude, &codex] {
        until("the session again", || hub.session(id));
    }
    assert_eq!(hub.session(&claude).unwrap()["pid"], before, "it is the same process");
    hub.says(&claude, "「まえの文」を受け取りました");
    hub.talks_and_asks(&claude);
    hub.talks_and_asks(&codex);
}

/// Runs `f` as the other user CI makes on this machine; None where there is none.
fn as_another_user<T>(f: impl FnOnce() -> T) -> Option<T> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Security::{
        ImpersonateLoggedOnUser, LOGON32_LOGON_NETWORK, LOGON32_PROVIDER_DEFAULT, LogonUserW, RevertToSelf,
    };
    let (Ok(name), Ok(password)) = (std::env::var("GASHO_OTHER_USER"), std::env::var("GASHO_OTHER_PASSWORD")) else {
        assert!(std::env::var_os("CI").is_none(), "CI makes another user");
        return None;
    };
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let mut token = std::ptr::null_mut();
    // SAFETY: the texts end with a 0; the token is owned after, and the thread is itself again before anything else.
    unsafe {
        let signed_in = LogonUserW(
            wide(&name).as_ptr(),
            wide(".").as_ptr(),
            wide(&password).as_ptr(),
            LOGON32_LOGON_NETWORK,
            LOGON32_PROVIDER_DEFAULT,
            &mut token,
        );
        assert_ne!(signed_in, 0, "{}", std::io::Error::last_os_error());
        let token = OwnedHandle::from_raw_handle(token);
        assert_ne!(ImpersonateLoggedOnUser(token.as_raw_handle()), 0);
        let r = f();
        assert_ne!(RevertToSelf(), 0);
        Some(r)
    }
}

// 9: the direct way (docs/direct-connection.md) answers this user, and refuses another, who knows the pipe's name too.
// Once registered, gasho-daemon hands over and ends for its service to start it again, and the session goes on.
#[test]
fn the_direct_way_is_this_users_alone_and_gives_way_to_a_gasho_server() {
    let m = Machine::new("direct");
    let direct = |what: &str| {
        let o = m.command(&["direct", what]).output().unwrap();
        assert!(o.status.success(), "{o:?}");
        String::from_utf8_lossy(&o.stdout).into_owned()
    };
    direct("enable");
    let mut d = m.run();
    let socket = m.registration().with_file_name("direct.sock");
    let mut c = until("the direct way", || LocalStream::connect(&socket).ok());
    assert!(
        direct("status").starts_with("enabled: open at "),
        "{}",
        direct("status")
    );
    c.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
    c.write_all(b"GET /api/health HTTP/1.1\r\nhost: gasho\r\nconnection: close\r\n\r\n")
        .unwrap();
    let mut said = String::new();
    c.read_to_string(&mut said).unwrap();
    assert!(
        said.starts_with("HTTP/1.1 200") && said.contains(r#""direct":true"#),
        "{said}"
    );

    assert!(fs::is_private(&socket).unwrap());
    let pipe = std::fs::read_to_string(&socket).unwrap();
    let open = || {
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(pipe.trim())
            .map(drop)
    };
    if let Some(refused) = as_another_user(|| (LocalStream::connect(&socket).err(), open().err())) {
        let why = |e: Option<std::io::Error>| e.expect("it is refused").kind();
        assert_eq!(why(refused.0), std::io::ErrorKind::PermissionDenied);
        assert_eq!(why(refused.1), std::io::ErrorKind::PermissionDenied);
    }
    open().unwrap();

    let hub = Hub::start();
    m.register(&hub);
    let ended = until("the end of gasho-daemon", || d.child.try_wait().unwrap());
    assert_eq!(ended.code(), Some(75), "its service starts it again");
    assert_eq!(hub.lock().handed_over, 1);
    assert!(LocalStream::connect(&socket).is_err());
    let _d = m.run();
    hub.connected(1);
}
