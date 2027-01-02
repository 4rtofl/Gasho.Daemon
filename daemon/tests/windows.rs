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

const WAIT: Duration = Duration::from_secs(90);
const LOOK_EVERY: Duration = Duration::from_millis(50);

fn until<T>(what: &str, f: impl FnMut() -> Option<T>) -> T {
    until_or_tell(WAIT, LOOK_EVERY, what, || "no more is known".into(), f)
}

/// Looks `every` so often whether `f` finds it, for `limit` at most: then it fails with what it waited for and the state
/// `now` tells, which has nothing of what was said or asked in it.
fn until_or_tell<T>(
    limit: Duration,
    every: Duration,
    what: &str,
    now: impl Fn() -> String,
    mut f: impl FnMut() -> Option<T>,
) -> T {
    let end = Instant::now() + limit;
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(Instant::now() < end, "timed out waiting for {what}: {}", now());
        thread::sleep(every);
    }
}

/// What the Gasho server was told, and what it has yet to tell.
#[derive(Default)]
struct Told {
    /// Every message of gasho-daemon but the sessions.
    got: Vec<Value>,
    sessions: HashMap<String, Value>,
    /// When the sessions were told last.
    told_at: Option<Instant>,
    /// The WebSockets opened so far.
    connections: usize,
    to_send: Vec<String>,
    asked: u64,
    /// How often what was set on the direct way was handed over.
    handed_over: usize,
    /// How often the latest version of gasho-daemon was looked up.
    looked_up: usize,
}

/// A Gasho server that pairs every machine, and welcomes every gasho-daemon. Its /daemon stands in for where
/// gasho-daemon's releases are: the latest is 99.0.0.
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
        } else if head.starts_with("get /daemon/latest.json ") {
            self.lock().looked_up += 1;
            ("200 OK", json!({ "version": "99.0.0", "platforms": {} }).to_string())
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
        t.told_at = Some(Instant::now());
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
        // Not what it says: a message to an agent is in it.
        let what = format!("the answer to {} ({id})", m["type"]);
        let session = m["sessionId"].as_str().unwrap_or_default().to_string();
        self.send(m);
        self.until_of(&session, &what, || {
            let t = self.lock();
            t.got.iter().find(|a| a["requestId"] == id.as_str()).cloned()
        })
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

    /// What was told of a session last, for a wait that timed out: its state, and of its requests the tool and how
    /// gasho-daemon knows of each (permissions.rs). Nothing of what was said or asked.
    fn state_of(&self, id: &str) -> String {
        let t = self.lock();
        let state = match t.sessions.get(id) {
            None if id.is_empty() => "none asked".into(),
            None => format!("it is not among the {} sessions told", t.sessions.len()),
            Some(s) => {
                let asks = s["permissionRequests"].as_array().into_iter().flatten().map(|r| {
                    let from = match r["id"].as_str().unwrap_or_default().split_once(':') {
                        Some((from, _)) => format!("shown as {from}"),
                        None => "held through its hook".into(),
                    };
                    format!("{} {from}", r["toolName"])
                });
                format!(
                    "status {}, waiting for {}, pending inputs {}, requests [{}]",
                    s["status"],
                    s["waitingFor"],
                    s["pendingInputs"],
                    asks.collect::<Vec<_>>().join(", ")
                )
            }
        };
        let ago = t
            .told_at
            .map_or("never".into(), |at| format!("{:.1?} ago", at.elapsed()));
        format!(
            "session {id}: {state}; the sessions were told last {ago}, and connection {} is the latest",
            t.connections
        )
    }

    /// `until`, for what a session is to do: its state is told when it does not.
    fn until_of<T>(&self, session: &str, what: &str, f: impl FnMut() -> Option<T>) -> T {
        until_or_tell(WAIT, LOOK_EVERY, what, || self.state_of(session), f)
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
        self.until_of(session, text, || {
            let found = self.conversation(session).contains(text);
            if !found {
                thread::sleep(Duration::from_millis(300));
            }
            found.then_some(())
        });
    }

    /// Waits for `limit` at most until no request is left in `session`, after one was answered with `decision`.
    fn question_ends(&self, session: &str, decision: &str, limit: Duration) {
        let what = format!("the end of the question answered with {decision}");
        until_or_tell(
            limit,
            LOOK_EVERY,
            &what,
            || self.state_of(session),
            || {
                let s = self.session(session)?;
                s["permissionRequests"]
                    .as_array()
                    .is_none_or(Vec::is_empty)
                    .then_some(())
            },
        );
    }

    /// A message and its answer, then a tool the session asks for, allowed and denied, and a message and its answer
    /// after that: in `session`.
    fn talks_and_asks(&self, session: &str) {
        self.input(session, "窓から一言");
        self.says(session, "「窓から一言」を受け取りました");
        self.says(session, "これはモックのエージェントの返事です");
        for (decision, after) in [("allow", "gasho-mock.txt を作りました"), ("deny", "")] {
            self.input(session, &format!("/mock:ask {decision}"));
            let asked = self.until_of(session, &format!("the question to {decision}"), || {
                let s = self.session(session)?;
                let asked = s["permissionRequests"].as_array()?.first()?.clone();
                Some(asked)
            });
            assert!(asked["input"].to_string().contains("touch gasho-mock.txt"), "{asked}");
            self.command(json!({
                "type": "permission.answer", "sessionId": session, "permissionId": asked["id"], "decision": decision,
            }));
            self.question_ends(session, decision, WAIT);
            self.says(session, after);
        }
        // The turn that was denied has ended, and the session goes on.
        self.input(session, "窓からもう一言");
        self.says(session, "「窓からもう一言」を受け取りました");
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
            .env("GASHO_LATEST_CHECK", "off")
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
        self.run_with(&[])
    }

    /// `run`, with these variables besides.
    fn run_with(&self, env: &[(&str, &str)]) -> Daemon {
        terminal_host_is_built();
        let mut child = self
            .command(&["run"])
            .envs(env.iter().copied())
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

    /// `gasho-daemon direct <what>`: what it prints.
    fn direct(&self, what: &str) -> String {
        let o = self.command(&["direct", what]).output().unwrap();
        assert!(o.status.success(), "{o:?}");
        String::from_utf8_lossy(&o.stdout).into_owned()
    }

    /// The file that names the pipe of the direct way.
    fn direct_socket(&self) -> PathBuf {
        self.registration().with_file_name("direct.sock")
    }

    /// Connects to the direct way as it opens. Whoever can connect is told that it is open, by gasho-daemon itself: its
    /// control socket answers before, and what is asked there meanwhile waits for the direct way.
    fn direct_opens(&self) -> LocalStream {
        let control = self.registration().with_file_name("control.sock");
        let connects = |file: &Path| LocalStream::connect(file).ok();
        let open = || connects(&self.direct_socket()).is_some();
        let mut asked = until_or_tell(
            WAIT,
            // It is a matter of some 10 ms which of them answers first.
            Duration::from_millis(1),
            "the control socket",
            || format!("the direct way is open: {}", open()),
            || {
                let open = open();
                let c = connects(&control);
                assert!(
                    c.is_some() || !open,
                    "the direct way is open, but the control socket does not answer yet: `direct status` would say \
                     that gasho-daemon does not run"
                );
                c
            },
        );
        asked.set_read_timeout(Some(WAIT)).unwrap();
        asked.write_all(b"{\"op\":\"direct.status\"}\n").unwrap();
        let mut said = String::new();
        BufReader::new(asked).read_line(&mut said).unwrap();
        let said: Value = serde_json::from_str(&said).unwrap();
        assert_eq!(
            (&said["enabled"], &said["open"]),
            (&json!(true), &json!(true)),
            "{said}"
        );
        LocalStream::connect(self.direct_socket()).unwrap()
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
    /// Prints the state each Claude Code wrote last in its file, for a test that failed: gasho-daemon reads it there.
    fn show_states(&self) {
        let files = walk(&self.home).into_iter();
        for file in files.filter(|f| f.parent().is_some_and(|d| d.ends_with("claude/sessions"))) {
            let text = std::fs::read_to_string(&file).unwrap_or_default();
            let s: Value = serde_json::from_str(&text).unwrap_or_default();
            println!(
                "the state in {}: session {}, status {}, waiting for {}, since {}",
                file.display(),
                s["sessionId"],
                s["status"],
                s["waitingFor"],
                s["statusUpdatedAt"]
            );
        }
    }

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
            self.show_states();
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

// The hardware monitor (docs/monitor.md), with the made-up values of the mock agents: what is read of this machine is
// tested in src/monitor/tests.rs.
#[test]
fn the_hardware_monitor_is_told_while_someone_looks() {
    let hub = Hub::start();
    let (_m, _d) = Machine::connected("monitor", &hub);
    let can = hub.got("what it can do", |m| m["type"] == "capabilities");
    assert_eq!(can["canMonitor"], true, "{can}");
    hub.send(json!({ "type": "monitor.set", "on": true }));
    let told = hub.got("a sample", |m| m["type"] == "monitor");
    assert!(told["sample"]["cpu"]["usage"].is_number(), "{told}");
    hub.send(json!({ "type": "monitor.set", "on": false }));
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

// The condition 3 of 4rtofl/Gasho.Daemon#671: what a wait that times out says tells where it went wrong.
#[test]
fn a_wait_that_times_out_says_what_it_waited_for_and_the_state_then_but_not_what_was_asked() {
    let hub = Hub::start();
    let told = |requests: Value| {
        hub.keep(json!({ "type": "sessions", "sessions": [{
            "sessionId": "s1", "status": "waiting", "waitingFor": "permission prompt", "title": "ひみつの話",
            "permissionRequests": requests,
        }] }));
    };
    let fails = |session: &str| {
        let wait = || hub.question_ends(session, "deny", Duration::from_millis(1));
        let why = std::panic::catch_unwind(std::panic::AssertUnwindSafe(wait)).unwrap_err();
        *why.downcast::<String>().unwrap()
    };
    let asks = |id: &str| json!([{ "id": id, "toolName": "Bash", "input": "touch ひみつ", "summary": "touch ひみつ" }]);
    for (id, from) in [
        ("dialog:toolu_1", "shown as dialog"),
        ("0b0e9a4c", "held through its hook"),
    ] {
        told(asks(id));
        let said = fails("s1");
        for part in [
            "timed out waiting for the end of the question answered with deny: session s1: ",
            r#"status "waiting", waiting for "permission prompt""#,
            &format!(r#"requests ["Bash" {from}]"#),
        ] {
            assert!(said.contains(part), "{part}: {said}");
        }
        assert!(!said.contains("ひみつ"), "{said}");
    }
    assert!(fails("s2").contains("it is not among the 1 sessions told"));
    told(json!([]));
    hub.question_ends("s1", "deny", Duration::from_millis(1));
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
    m.direct("enable");
    let mut d = m.run();
    let socket = m.direct_socket();
    // Before it can be used, its state can be asked all the same.
    let status = m.direct("status");
    assert!(status.starts_with("enabled"), "{status}");
    let mut c = m.direct_opens();
    let status = m.direct("status");
    assert!(status.starts_with("enabled: open at "), "{status}");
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

// 9: without a registration, the first start makes the state folder, and lets nobody else in: not even where whoever may
// enter the home folder is let into what is made there. Another gasho-daemon finds it taken.
#[test]
fn the_first_start_makes_the_state_folder_for_this_user_alone() {
    let m = Machine::new("first");
    let everyone = Command::new("icacls.exe")
        .arg(&m.home)
        .args(["/grant", "*S-1-1-0:(OI)(CI)F"])
        .output()
        .unwrap();
    assert!(everyone.status.success(), "{everyone:?}");
    let plain = m.home.join("plain");
    std::fs::write(&plain, "").unwrap();
    assert!(!fs::is_private(&plain).unwrap());

    let d = m.run();
    let state = m.registration().parent().unwrap().to_path_buf();
    let lock = state.join("daemon.lock");
    until("the lock of the state folder", || lock.is_file().then_some(()));
    assert!(fs::is_private(&state).unwrap());
    assert!(fs::is_private(&lock).unwrap());
    let open = |file: &Path| std::fs::File::open(file).err().map(|e| e.kind());
    if let Some((other, refused)) = as_another_user(|| (open(&plain), open(&lock))) {
        assert_eq!(other, None, "the home folder lets everybody in");
        assert_eq!(refused, Some(std::io::ErrorKind::PermissionDenied));
    }
    let second = until("the second to be refused", || {
        let o = m.command(&["run"]).output().unwrap();
        (!o.status.success()).then_some(o)
    });
    let said = String::from_utf8_lossy(&second.stdout).into_owned() + &String::from_utf8_lossy(&second.stderr);
    assert!(
        said.contains("another gasho-daemon runs with this state folder"),
        "{said}"
    );
    assert!(!d.log.lock().unwrap().join("\n").contains("cannot lock"));
}

// The review of 4rtofl/Gasho.Epic#1571: the state folder that GASHO_DAEMON_CONFIG chose may hold other things. gasho-daemon
// closes the folder and what is its own, and leaves who may open the others.
#[test]
fn a_chosen_state_folder_is_closed_to_others_and_what_else_it_holds_is_left() {
    let m = Machine::new("chosen");
    let chosen = m.home.join("道具");
    std::fs::create_dir(&chosen).unwrap();
    let everyone = Command::new("icacls.exe")
        .arg(&chosen)
        .args(["/grant", "*S-1-1-0:(OI)(CI)F"])
        .output()
        .unwrap();
    assert!(everyone.status.success(), "{everyone:?}");
    let (theirs, settings) = (chosen.join("mine").join("keep.txt"), chosen.join("daemon.env"));
    std::fs::create_dir(theirs.parent().unwrap()).unwrap();
    std::fs::write(&theirs, "kept").unwrap();
    std::fs::write(&settings, "GASHO_LATEST_CHECK=off\n").unwrap();
    assert!(!fs::is_private(&theirs).unwrap() && !fs::is_private(&settings).unwrap());

    let config = chosen.join("daemon.json");
    let _d = m.run_with(&[("GASHO_DAEMON_CONFIG", config.to_str().unwrap())]);
    let lock = chosen.join("daemon.lock");
    until("the lock of the state folder", || lock.is_file().then_some(()));
    for own in [&chosen, &lock, &settings] {
        assert!(fs::is_private(own).unwrap(), "{}", own.display());
    }
    let open = |file: &Path| std::fs::File::open(file).err().map(|e| e.kind());
    if let Some((other, refused)) = as_another_user(|| (open(&theirs), open(&settings))) {
        assert_eq!(other, None, "it lets everybody in, as before");
        assert_eq!(refused, Some(std::io::ErrorKind::PermissionDenied));
    }
    assert!(!fs::is_private(&theirs).unwrap() && !fs::is_private(theirs.parent().unwrap()).unwrap());
    assert_eq!(std::fs::read_to_string(&theirs).unwrap(), "kept");
}

// 4rtofl/Gasho.Daemon#637: the log is opened before anything else is made in the state folder, and is in it where
// GASHO_DAEMON_CONFIG chose the folder. One that is not there yet is made for this user alone all the same.
#[test]
fn the_files_of_the_log_are_this_users_alone_and_so_is_the_state_folder_they_are_the_first_in() {
    let m = Machine::new("log");
    let everyone = Command::new("icacls.exe")
        .arg(&m.home)
        .args(["/grant", "*S-1-1-0:(OI)(CI)F"])
        .output()
        .unwrap();
    assert!(everyone.status.success(), "{everyone:?}");
    let state = m.home.join("まだ無い");
    let config = state.join("daemon.json");
    let _d = m.run_with(&[("GASHO_DAEMON_CONFIG", config.to_str().unwrap())]);
    let folder = state.join("logs").join("gasho-daemon");
    let file = until("the start in the files of the log", || {
        let files = walk(&folder).into_iter();
        files
            .filter(|f| f.extension().is_some_and(|e| e == "jsonl"))
            .find(|f| std::fs::read_to_string(f).is_ok_and(|t| t.contains(" started (pid ")))
    });
    until("the lock of the state folder", || {
        state.join("daemon.lock").is_file().then_some(())
    });
    for own in [&state, &folder, &file, &state.join("daemon.lock")] {
        assert!(fs::is_private(own).unwrap(), "{}", own.display());
    }
}

/// A screen connected directly: what it was told, and the machine as it knows it.
struct Screen {
    ws: WebSocket<LocalStream>,
    machine: Value,
    told: Vec<Value>,
    asked: usize,
}

impl Screen {
    fn open(m: &Machine) -> Screen {
        let socket = m.direct_socket();
        let pipe = until("the direct way", || LocalStream::connect(&socket).ok());
        pipe.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
        let (ws, _) = tungstenite::client("ws://gasho/ws/client?operations=latest", pipe).unwrap();
        ws.get_ref().set_read_timeout(Some(Duration::from_millis(100))).unwrap();
        let mut screen = Screen {
            ws,
            machine: Value::Null,
            told: Vec::new(),
            asked: 0,
        };
        screen.wait("the snapshot", |m| m["type"] == "snapshot");
        screen
    }

    fn say(&mut self, m: Value) {
        self.ws.send(Message::text(m.to_string())).unwrap();
    }

    /// Reads what has come, if anything; whether the connection is still there.
    fn read(&mut self) -> bool {
        match self.ws.read() {
            Ok(Message::Text(t)) => {
                let m: Value = serde_json::from_str(&t).unwrap();
                match m["type"].as_str().unwrap() {
                    "snapshot" => self.machine = m["machines"][0].clone(),
                    "machine" => self.machine = m["machine"].clone(),
                    _ => {}
                }
                self.told.push(m);
                true
            }
            Ok(Message::Close(_)) => false,
            Ok(_) => true,
            Err(tungstenite::Error::Io(e)) => {
                matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut)
            }
            Err(_) => false,
        }
    }

    /// Reads until `is` finds what it looks for.
    fn until<T>(&mut self, what: &str, is: impl Fn(&Screen) -> Option<T>) -> T {
        until(what, || {
            let found = is(self);
            if found.is_none() {
                assert!(self.read(), "closed waiting for {what}");
            }
            found
        })
    }

    fn wait(&mut self, what: &str, is: impl Fn(&Value) -> bool) -> Value {
        let at = self.until(what, |s| s.told.iter().position(&is));
        self.told.remove(at)
    }

    /// Asks with a request id for this machine: the answer that carries it.
    fn ask(&mut self, mut m: Value) -> Value {
        self.asked += 1;
        let id = format!("r{}", self.asked);
        m["requestId"] = json!(id);
        m["machine"] = self.machine["id"].clone();
        let what = format!("the answer to {m}");
        self.say(m);
        self.wait(&what, |m| m["requestId"] == id.as_str())
    }

    fn open_terminal(&mut self, session: &str, cols: u16, rows: u16) -> Value {
        self.until("the terminals", |s| (s.machine["canTerminal"] == true).then_some(()));
        self.ask(json!({
            "type": "terminal.open", "plugin": "terminal", "sessionId": session, "cols": cols, "rows": rows,
        }))
    }

    /// Opens a terminal: its id.
    fn terminal(&mut self, session: &str, cols: u16, rows: u16) -> String {
        let opened = self.open_terminal(session, cols, rows);
        opened["terminal"]
            .as_str()
            .unwrap_or_else(|| panic!("{opened}"))
            .to_string()
    }

    /// What the terminal drew so far.
    fn drawn(&self, terminal: &str) -> String {
        let of = |m: &&Value| m["type"] == "terminal.output" && m["terminal"] == terminal;
        self.told.iter().filter(of).filter_map(|m| m["data"].as_str()).collect()
    }

    fn shows(&mut self, terminal: &str, text: &str) {
        self.until(text, |s| s.drawn(terminal).contains(text).then_some(()));
    }

    fn types(&mut self, terminal: &str, line: &str) {
        self.say(json!({ "type": "terminal.input", "terminal": terminal, "data": format!("{line}\r") }));
    }
}

/// Has PowerShell print the size of its window, as `size:80x24`.
const SIZE: &str = "echo \"size:$($Host.UI.RawUI.WindowSize.Width)x$($Host.UI.RawUI.WindowSize.Height)\"";

// 4 and 5 over the direct way (4rtofl/Gasho.Daemon#642, tests/direct.rs on the others): a terminal is opened, typed into
// and changes its size over the named pipe, is its screen's alone, goes on without gasho-daemon, and is ended.
#[test]
fn a_screen_connected_directly_has_a_terminal_that_goes_on_while_gasho_daemon_is_started_again() {
    let m = Machine::new("direct-terminal");
    m.direct("enable");
    let d = m.run();
    let mut screen = Screen::open(&m);
    let launched = screen.ask(json!({
        "type": "session.launch", "agent": "claude", "cwd": m.work(), "name": "窓", "trust": true,
    }));
    assert_eq!(launched["result"]["ok"], true, "{launched}");
    let id = screen.until("the session", |s| {
        s.machine["sessions"][0]["sessionId"].as_str().map(str::to_string)
    });
    let refused = screen.open_terminal(&id, 1, 24);
    assert!(refused["error"].is_string(), "{refused}");

    let terminal = screen.terminal(&id, 80, 24);
    screen.types(&terminal, "$kept = 42; echo \"was$kept\"");
    screen.shows(&terminal, "was42");
    screen.types(&terminal, SIZE);
    screen.shows(&terminal, "size:80x24");
    screen.say(json!({ "type": "terminal.resize", "terminal": terminal, "cols": 101, "rows": 31 }));
    until("the new size", || {
        screen.types(&terminal, SIZE);
        let end = Instant::now() + Duration::from_secs(1);
        while Instant::now() < end {
            assert!(screen.read());
        }
        screen.drawn(&terminal).contains("size:101x31").then_some(())
    });

    // Another screen neither types into it nor is told what it shows.
    let mut other = Screen::open(&m);
    other.types(&terminal, "echo \"other$kept\"");
    other.say(json!({ "type": "ping" }));
    other.wait("the pong", |m| m["type"] == "pong");
    assert!(
        other
            .told
            .iter()
            .all(|m| !m["type"].as_str().unwrap().starts_with("terminal."))
    );
    screen.types(&terminal, "echo \"mine$kept\"");
    screen.shows(&terminal, "mine42");
    assert!(!screen.drawn(&terminal).contains("other42"));

    d.kill();
    until("the end of the connection", || (!screen.read()).then_some(()));
    let _d = m.run();
    let mut screen = Screen::open(&m);
    let of = id.clone();
    screen.until("the session again", move |s| {
        let all = s.machine["sessions"].as_array()?;
        all.iter().any(|s| s["sessionId"] == of.as_str()).then_some(())
    });
    let terminal = screen.terminal(&id, 90, 20);
    // What it showed before, and the same shell.
    screen.shows(&terminal, "mine42");
    screen.types(&terminal, "echo \"is$kept\"");
    screen.shows(&terminal, "is42");
    screen.say(json!({ "type": "terminal.end", "terminal": terminal }));
    screen.wait("the end of the shell", |m| {
        m["type"] == "terminal.exit" && m["terminal"] == terminal.as_str()
    });
}

// 8 over the direct way: a newer version is told to the screen, and what it asks for reaches gasho-daemon. This one is no
// service, so that it says why it is not updated; the update itself is scripts/check-direct-update.ts.
#[test]
fn a_screen_connected_directly_is_told_the_newer_version_and_its_update_reaches_gasho_daemon() {
    let releases = Hub::start();
    let m = Machine::new("direct-latest");
    m.direct("enable");
    let base = format!("{}/daemon", releases.url());
    let _d = m.run_with(&[("GASHO_LATEST_CHECK", "on"), ("GASHO_DAEMON_RELEASES", &base)]);
    let mut screen = Screen::open(&m);
    let latest = |m: &Value| m["type"] == "latest" && m["latest"]["daemon"] == "99.0.0";
    screen.wait("the latest version", latest);
    // Asked again at once, it tells what it knows.
    screen.say(json!({ "type": "latest.check" }));
    screen.wait("the latest version again", latest);
    assert_eq!(releases.lock().looked_up, 1);

    let why = screen.until("the update", |s| {
        let update = &s.machine["update"];
        (update["canUpdate"] == false).then(|| update["reason"].clone())
    });
    assert!(why.is_string(), "{why}");
    let refused = screen.ask(json!({ "type": "daemon.update", "version": "99.0.0" }));
    assert_eq!(refused["result"]["error"], why, "{refused}");
    let refused = screen.ask(json!({ "type": "daemon.update", "version": "latest" }));
    assert_eq!(refused["result"]["error"], "版の指定が正しくありません。", "{refused}");
}

/// For a run of the CI alone, taken out before the merge (4rtofl/Gasho.Daemon#671): the same tests many times.
mod again {
    macro_rules! again {
        ($($n:ident)*) => {$(
            mod $n {
                #[test]
                fn direct() {
                    super::super::the_direct_way_is_this_users_alone_and_gives_way_to_a_gasho_server();
                }
                #[test]
                fn restart() {
                    super::super::sessions_go_on_while_gasho_daemon_is_started_again();
                }
            }
        )*};
    }
    again!(a01 a02 a03 a04 a05 a06 a07 a08 a09 a10 a11 a12 a13 a14 a15 a16 a17 a18 a19 a20 a21 a22 a23 a24 a25 a26 a27 a28 a29 a30);
}
