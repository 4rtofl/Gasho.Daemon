// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The direct way (4rtofl/Gasho.Epic#2164) with gasho-daemon as a process: `gasho-daemon run` with a home of its own and
// without a registration, the mock agents in place of the real ones, and a screen of this test connected to its socket.
// The numbers in the tests are the conditions of 4rtofl/Gasho.Daemon#615; 3 (another user) is tested in
// src/direct/listen/tests.rs, as a test has one user alone.
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::{self, Message, WebSocket};

const WAIT: Duration = Duration::from_secs(90);
/// What the scenario /mock:ask says once it was allowed.
const DONE: &str = "gasho-mock.txt を作りました";

fn until<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + WAIT;
    while Instant::now() < end {
        if let Some(v) = f() {
            return v;
        }
        thread::sleep(Duration::from_millis(50));
    }
    panic!("timed out waiting for {what}");
}

/// A machine with nothing registered: its home folder, and the port of its hooks.
struct Home {
    dir: PathBuf,
    port: u16,
}

impl Home {
    fn new(name: &str) -> Home {
        // In /tmp, not TMPDIR: a Unix socket's path is at most 103 bytes on macOS.
        let dir = PathBuf::from("/tmp").join(format!("gasho-direct-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("state")).unwrap();
        std::fs::create_dir_all(dir.join("work")).unwrap();
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        Home { dir, port }
    }

    fn state(&self) -> PathBuf {
        self.dir.join("state")
    }

    fn socket(&self) -> PathBuf {
        self.state().join("direct.sock")
    }

    fn work(&self) -> String {
        self.dir.join("work").to_string_lossy().into_owned()
    }

    fn register(&self, server: &str) {
        std::fs::write(
            self.state().join("daemon.json"),
            json!({ "server": server, "machineId": "m1", "token": "secret", "name": "box" }).to_string(),
        )
        .unwrap();
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_gasho-daemon"));
        c.args(args)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", &self.dir)
            .env("GASHO_DAEMON_CONFIG", self.state().join("daemon.json"))
            .env("GASHO_DAEMON_HOME", self.dir.join("installed"))
            .env("GASHO_HOOK_PORT", self.port.to_string())
            .env("GASHO_PLUGINS", "none")
            .env("GASHO_HIBERNATE", "off")
            .env("GASHO_MOCK_AGENTS", "1")
            .env("GASHO_MOCK_AGENTS_FOLDER", self.work())
            .env("GASHO_MOCK_AGENTS_DELAY_MS", "1")
            .stdin(Stdio::null());
        c
    }

    fn direct(&self, what: &str) -> Output {
        self.command(&["direct", what]).output().unwrap()
    }

    /// `gasho-daemon direct enable`, before or after `run`.
    fn enable(&self) {
        let out = self.direct("enable");
        assert!(out.status.success(), "{out:?}");
    }

    /// `gasho-daemon run`, once its control socket answers: it has started.
    fn run(&self) -> Daemon {
        let log = self.dir.join("log");
        let out = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log)
            .unwrap();
        let child = self
            .command(&["run"])
            .stdout(out.try_clone().unwrap())
            .stderr(out)
            .spawn()
            .unwrap();
        let mut d = Daemon { child, log };
        until("gasho-daemon's control socket", || {
            d.still_runs();
            UnixStream::connect(self.state().join("control.sock")).ok()
        });
        d
    }

    /// The direct way, once it is open.
    fn opened(&self) {
        until("the direct way to open", || UnixStream::connect(self.socket()).ok());
    }

    /// What `GET path` (or another method, with `body`) answers on the direct way: the status and the JSON.
    fn ask(&self, method: &str, path: &str, body: Option<&Value>) -> (u16, Value) {
        let mut s = UnixStream::connect(self.socket()).unwrap();
        s.set_read_timeout(Some(WAIT)).unwrap();
        let body = body.map(Value::to_string).unwrap_or_default();
        write!(
            s,
            "{method} {path} HTTP/1.1\r\nhost: gasho\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut text = String::new();
        s.read_to_string(&mut text).unwrap();
        let status = text.split(' ').nth(1).unwrap().parse().unwrap();
        let body = text.split_once("\r\n\r\n").unwrap().1;
        (status, serde_json::from_str(body).unwrap_or(Value::Null))
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        // The relays of the mock agents' sessions go on without gasho-daemon: they are of this home, and end with it.
        let _ = Command::new("pkill").arg("-f").arg(&self.dir).status();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

struct Daemon {
    child: Child,
    log: PathBuf,
}

impl Daemon {
    fn log(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }

    fn still_runs(&mut self) {
        if let Some(status) = self.child.try_wait().unwrap() {
            panic!("gasho-daemon ended ({status}):\n{}", self.log());
        }
    }

    /// Stops it as the service manager does.
    fn stop(mut self) {
        let _ = Command::new("kill").arg(self.child.id().to_string()).status();
        until("gasho-daemon to end", || self.child.try_wait().unwrap());
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        // Shown by cargo when the test fails.
        println!("{}", self.log());
    }
}

/// A screen connected directly: what it was told, and the machine as it knows it.
struct Screen {
    ws: WebSocket<UnixStream>,
    snapshot: Value,
    machine: Value,
    server: Value,
    /// What came and was not waited for yet.
    told: Vec<Value>,
    asked: usize,
}

impl Screen {
    fn open(home: &Home) -> Screen {
        let s = UnixStream::connect(home.socket()).unwrap();
        s.set_read_timeout(Some(Duration::from_millis(200))).unwrap();
        // The handshake reads the same way: it is gone on with when nothing has come yet.
        let mut hand = tungstenite::client("ws://gasho/ws/client?operations=latest", s);
        let ws = loop {
            match hand {
                Ok((ws, _)) => break ws,
                Err(tungstenite::HandshakeError::Interrupted(mid)) => hand = mid.handshake(),
                Err(e) => panic!("{e}"),
            }
        };
        let mut screen = Screen {
            ws,
            snapshot: Value::Null,
            machine: Value::Null,
            server: Value::Null,
            told: Vec::new(),
            asked: 0,
        };
        screen.say(json!({ "type": "features", "features": ["machine.sessions"] }));
        screen.snapshot = screen.wait("the snapshot", |m| m["type"] == "snapshot");
        screen.machine = screen.snapshot["machines"][0].clone();
        screen.server = screen.snapshot["server"].clone();
        screen
    }

    fn say(&mut self, m: Value) {
        self.ws.send(Message::text(m.to_string())).unwrap();
    }

    /// Reads what has come; the close, when it is closed.
    fn read(&mut self) -> Option<(u16, String)> {
        match self.ws.read() {
            Ok(Message::Text(t)) => {
                let m: Value = serde_json::from_str(&t).unwrap();
                match m["type"].as_str().unwrap() {
                    "machine" => self.machine = m["machine"].clone(),
                    "server" => self.server = m["server"].clone(),
                    "machine.sessions" => {
                        let mut all: Vec<Value> = m["sessions"].as_array().unwrap().clone();
                        all.extend(self.machine["sessions"].as_array().unwrap().iter().cloned());
                        let ids = m["ids"].as_array().unwrap();
                        let list = ids
                            .iter()
                            .map(|id| all.iter().find(|s| s["sessionId"] == *id).unwrap().clone());
                        self.machine["sessions"] = list.collect();
                        self.machine["sessionsSeq"] = m["seq"].clone();
                    }
                    _ => {}
                }
                self.told.push(m);
                None
            }
            Ok(Message::Close(f)) => Some(f.map_or((1005, String::new()), |f| (f.code.into(), f.reason.to_string()))),
            Ok(_) => None,
            Err(tungstenite::Error::Io(e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => None,
            Err(_) => Some((1006, String::new())),
        }
    }

    fn wait(&mut self, what: &str, is: impl Fn(&Value) -> bool) -> Value {
        let end = Instant::now() + WAIT;
        loop {
            if let Some(i) = self.told.iter().position(&is) {
                return self.told.remove(i);
            }
            assert!(
                Instant::now() < end,
                "timed out waiting for {what}; told {:?}",
                self.told
            );
            if let Some(close) = self.read() {
                panic!("closed ({close:?}) waiting for {what}");
            }
        }
    }

    /// Waits until the machine is as `is` says.
    fn machine_is(&mut self, what: &str, is: impl Fn(&Value) -> bool) {
        let end = Instant::now() + WAIT;
        while !is(&self.machine) {
            assert!(Instant::now() < end, "timed out waiting for {what}: {}", self.machine);
            if let Some(close) = self.read() {
                panic!("closed ({close:?}) waiting for {what}");
            }
        }
    }

    fn closed(&mut self) -> (u16, String) {
        until("the direct way to close", || self.read())
    }

    /// The result of what is asked with a requestId.
    fn ask(&mut self, mut m: Value) -> Value {
        self.asked += 1;
        let id = format!("r{}", self.asked);
        m["requestId"] = json!(id);
        let what = m["type"].to_string();
        self.say(m);
        self.wait(&what, |m| m["requestId"] == json!(id))["result"].clone()
    }

    fn done(&mut self, m: Value) -> Value {
        let result = self.ask(m.clone());
        assert_eq!(result["ok"], json!(true), "{m}: {result}");
        result
    }

    fn id(&self) -> String {
        self.machine["id"].as_str().unwrap().to_string()
    }

    fn session(&self, id: &Value) -> Value {
        session(&self.machine, id)
    }

    /// The conversation's texts, as its latest page has them.
    fn texts(&mut self, session: &Value) -> String {
        let machine = self.id();
        self.say(json!({ "type": "transcript.get", "machine": machine, "sessionId": session, "limit": 100 }));
        let page = self.wait("the conversation", |m| m["type"] == "transcript.page");
        assert!(page.get("error").is_none(), "{page}");
        page["entries"].to_string()
    }

    /// Starts a session of the mock Antigravity, which needs no terminal: its id.
    fn launch(&mut self, home: &Home) -> Value {
        self.machine_is("the agents", |m| m["agents"]["antigravity"]["canLaunch"] == json!(true));
        let machine = self.id();
        let launched = self.done(json!({
            "type": "session.launch", "machine": machine, "cwd": home.work(), "agent": "antigravity", "trust": true,
            "name": "直接の会話",
        }));
        let id = launched["sessionId"].clone();
        assert!(id.is_string(), "{launched}");
        let wanted = id.clone();
        self.machine_is("the session", move |m| session(m, &wanted).is_object());
        id
    }

    /// Sends `/mock:ask`, answers the question it asks, and waits for the work to end.
    fn works(&mut self, id: &Value) {
        let machine = self.id();
        let before = self.texts(id).matches(DONE).count();
        self.done(json!({ "type": "session.input", "machine": machine, "sessionId": id, "text": "/mock:ask" }));
        let of = id.clone();
        self.machine_is("the question", move |m| {
            session(m, &of)["permissionRequests"][0]["id"].is_string()
        });
        let question = self.session(id)["permissionRequests"][0]["id"].clone();
        self.done(json!({
            "type": "permission.answer", "machine": machine, "sessionId": id, "permissionId": question,
            "decision": "allow",
        }));
        until("the work to end", || {
            let done = self.texts(id).matches(DONE).count();
            (done > before).then_some(())
        });
    }
}

fn session(machine: &Value, id: &Value) -> Value {
    let list = machine["sessions"].as_array().cloned().unwrap_or_default();
    list.into_iter().find(|s| s["sessionId"] == *id).unwrap_or(Value::Null)
}

/// What a Gasho server of this test was asked, in order.
type Asked = Arc<Mutex<Vec<(String, Value)>>>;

/// A Gasho server that registers and takes what is handed over, but for the WebSocket, which it closes: what
/// gasho-daemon asked says that it connects. While `refuses`, it takes nothing handed over.
struct Hub {
    url: String,
    asked: Asked,
    refuses: Arc<AtomicBool>,
    /// Whether the direct way was open at each time something was handed over.
    direct_open: Arc<Mutex<Vec<bool>>>,
}

impl Hub {
    fn start(direct: PathBuf) -> Hub {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let hub = Hub {
            url: format!("http://{}", l.local_addr().unwrap()),
            asked: Asked::default(),
            refuses: Arc::default(),
            direct_open: Arc::default(),
        };
        let (asked, refuses, open) = (hub.asked.clone(), hub.refuses.clone(), hub.direct_open.clone());
        thread::spawn(move || {
            for c in l.incoming().flatten() {
                let (asked, refuses, open, direct) = (asked.clone(), refuses.clone(), open.clone(), direct.clone());
                thread::spawn(move || answer(c, &asked, &refuses, &open, &direct));
            }
        });
        hub
    }

    fn asked(&self, path: &str) -> Vec<Value> {
        let asked = self.asked.lock().unwrap();
        asked
            .iter()
            .filter(|(p, _)| p == path)
            .map(|(_, body)| body.clone())
            .collect()
    }
}

fn answer(c: TcpStream, asked: &Asked, refuses: &AtomicBool, open: &Mutex<Vec<bool>>, direct: &Path) {
    let mut r = BufReader::new(c.try_clone().unwrap());
    let mut first = String::new();
    if r.read_line(&mut first).unwrap_or(0) == 0 {
        return;
    }
    let (mut length, mut auth) = (0, String::new());
    loop {
        let mut line = String::new();
        if r.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
            break;
        }
        let (name, value) = line.split_once(':').unwrap();
        match name.to_ascii_lowercase().as_str() {
            "content-length" => length = value.trim().parse().unwrap(),
            "authorization" => auth = value.trim().to_string(),
            _ => {}
        }
    }
    let mut body = vec![0; length];
    let _ = r.read_exact(&mut body);
    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let path = first.split(' ').nth(1).unwrap_or_default().to_string();
    let (status, reply) = match path.as_str() {
        "/api/pair" => (
            "200 OK",
            json!({ "deviceId": "m1", "name": body["name"], "token": "secret" }),
        ),
        "/api/handover" => {
            assert_eq!(auth, "Bearer m1.secret");
            open.lock().unwrap().push(UnixStream::connect(direct).is_ok());
            if refuses.load(Ordering::SeqCst) {
                ("500 Internal Server Error", json!({ "error": "full" }))
            } else {
                ("200 OK", json!({ "ok": true }))
            }
        }
        _ => ("404 Not Found", json!({ "error": "not found" })),
    };
    asked.lock().unwrap().push((path, body));
    let reply = reply.to_string();
    let mut c = c;
    let _ = write!(
        c,
        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}",
        reply.len()
    );
}

/// The ports of TCP and UDP `pid` listens on (the inodes of its sockets that /proc/net has without a peer).
#[cfg(target_os = "linux")]
fn ports_of(pid: u32) -> Vec<String> {
    let mut inodes = Vec::new();
    for fd in std::fs::read_dir(format!("/proc/{pid}/fd")).unwrap().flatten() {
        if let Ok(to) = std::fs::read_link(fd.path())
            && let Some(inode) = to
                .to_string_lossy()
                .strip_prefix("socket:[")
                .and_then(|s| s.strip_suffix(']'))
        {
            inodes.push(inode.to_string());
        }
    }
    let mut ports = Vec::new();
    for kind in ["tcp", "tcp6", "udp", "udp6"] {
        let text = std::fs::read_to_string(format!("/proc/{pid}/net/{kind}")).unwrap_or_default();
        for line in text.lines().skip(1) {
            let f: Vec<&str> = line.split_whitespace().collect();
            let without_peer = f[2].ends_with(":0000");
            if without_peer && inodes.iter().any(|i| i == f[9]) {
                ports.push(format!("{kind} {}", f[1]));
            }
        }
    }
    ports.sort();
    ports
}

// 1 and 5
#[test]
fn without_a_registration_gasho_daemon_goes_on_and_opens_no_direct_way_unless_enabled() {
    let home = Home::new("alone");
    let mut d = home.run();
    // Longer than it takes to look at the registration and the direct way again.
    thread::sleep(Duration::from_secs(6));
    d.still_runs();
    assert!(!home.socket().exists());
    let status = home.direct("status");
    assert!(status.status.success(), "{status:?}");
    assert!(
        String::from_utf8_lossy(&status.stdout).contains("disabled"),
        "{status:?}"
    );

    // Enabled and disabled again while it runs.
    home.enable();
    home.opened();
    let mode = std::fs::metadata(home.socket()).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let mut screen = Screen::open(&home);
    assert!(home.direct("disable").status.success());
    screen.closed();
    assert!(!home.socket().exists());
    d.still_runs();
}

// 2
#[test]
fn a_screen_connected_directly_starts_a_session_reads_its_reply_and_answers_what_it_asks() {
    let home = Home::new("works");
    home.enable();
    let _d = home.run();
    home.opened();

    let (status, health) = home.ask("GET", "/api/health", None);
    assert_eq!(
        (status, &health["ok"], &health["protocol"]),
        (200, &json!(true), &json!(1))
    );
    assert_eq!(health["direct"], json!(true));
    let (status, me) = home.ask("GET", "/api/me", None);
    assert_eq!((status, &me["kind"]), (200, &json!("browser")));
    assert_eq!(home.ask("GET", "/nothing", None).0, 404);

    let mut screen = Screen::open(&home);
    assert_eq!(screen.snapshot["machines"].as_array().unwrap().len(), 1);
    assert_eq!(screen.machine["connected"], json!(true));
    // Another screen, told of what the first does.
    let mut other = Screen::open(&home);
    let machine = screen.id();

    let id = screen.launch(&home);
    screen.say(json!({ "type": "transcript.watch", "sessions": [{ "machine": machine, "sessionId": id }] }));
    screen.works(&id);
    // Told as it was said, too.
    screen.wait("what the conversation gained", |m| m["type"] == "transcript.append");

    let of = id.clone();
    other.machine_is("the session on the other screen", move |m| session(m, &of).is_object());
    let record = other.wait("the record of the answer", |m| {
        m["event"]["event"] == "Gasho:permission.answer"
    });
    assert!(
        record["event"]["summary"].as_str().unwrap().contains("[allow]"),
        "{record}"
    );

    // What cannot be asked is told why, and nothing of it is done.
    let refused = screen.ask(json!({ "type": "session.launch", "machine": machine, "cwd": "relative" }));
    assert_eq!(refused["error"], json!("フォルダーを絶対パスで指定してください。"));
    let refused = screen.ask(json!({ "type": "session.input", "machine": "other", "sessionId": id, "text": "x" }));
    assert_eq!(refused["ok"], json!(false));
}

// 4rtofl/Gasho.Daemon#639: as the Gasho server does, for the screens that show the hardware monitor.
#[test]
fn a_screen_that_shows_the_hardware_monitor_and_no_other_is_told_what_is_read() {
    let home = Home::new("monitor");
    home.enable();
    let _d = home.run();
    home.opened();
    let (mut shows, mut other) = (Screen::open(&home), Screen::open(&home));
    shows.machine_is("the monitor", |m| m["canMonitor"] == json!(true));
    let machine = shows.id();
    let is_sample = |m: &Value| m["type"] == "machine.monitor";

    shows.say(json!({ "type": "monitor.watch", "machine": machine }));
    for _ in 0..2 {
        let m = shows.wait("a sample", is_sample);
        assert_eq!(m["machine"], json!(machine));
        assert!(m["sample"]["cpu"]["usage"].is_number(), "{m}");
    }
    // Another one shows it too; the first goes, and it is still read for the other.
    other.say(json!({ "type": "ping" }));
    other.wait("the pong", |m| m["type"] == "pong");
    assert!(!other.told.iter().any(is_sample), "it does not show it");
    other.say(json!({ "type": "monitor.watch", "machine": machine }));
    other.wait("a sample", is_sample);
    drop(shows);
    other.told.clear();
    other.wait("a sample", is_sample);

    // None shows it: nothing comes for longer than the time between two samples.
    other.say(json!({ "type": "monitor.watch" }));
    other.say(json!({ "type": "ping" }));
    other.wait("the pong", |m| m["type"] == "pong");
    other.told.clear();
    let end = Instant::now() + Duration::from_secs(3);
    while Instant::now() < end {
        assert!(other.read().is_none(), "closed");
    }
    assert!(!other.told.iter().any(is_sample), "{:?}", other.told);

    // Closed, none follows; opened again, it is read for who shows it then.
    other.say(json!({ "type": "monitor.watch", "machine": machine }));
    other.wait("a sample", is_sample);
    assert!(home.direct("disable").status.success());
    other.closed();
    let last = other.told.iter().rfind(|m| is_sample(m)).unwrap();
    assert_eq!(last.get("sample"), None, "{last}");
    home.enable();
    home.opened();
    let mut again = Screen::open(&home);
    again.say(json!({ "type": "monitor.watch", "machine": machine }));
    let m = again.wait("a sample", is_sample);
    assert!(m["sample"]["cpu"]["usage"].is_number(), "{m}");
}

// 4
#[cfg(target_os = "linux")]
#[test]
fn enabling_the_direct_way_opens_no_port_of_the_network() {
    let home = Home::new("ports");
    let d = home.run();
    let pid = d.child.id();
    // Those of its start (the hooks' port) have opened.
    let port = format!(":{:04X}", home.port);
    until("the hooks' port", || {
        ports_of(pid).iter().any(|p| p.ends_with(&port)).then_some(())
    });
    let before = ports_of(pid);

    home.enable();
    home.opened();
    let mut screen = Screen::open(&home);
    screen.say(json!({ "type": "ping" }));
    screen.wait("the pong", |m| m["type"] == "pong");
    assert_eq!(ports_of(pid), before);
}

// 6
#[test]
fn headings_settings_and_sessions_are_there_for_a_screen_that_connects_after_a_restart() {
    let home = Home::new("restart");
    home.enable();
    let d = home.run();
    home.opened();
    let mut screen = Screen::open(&home);
    let machine = screen.id();
    let titles: Vec<&str> = screen.server["headings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["title"].as_str().unwrap())
        .collect();
    assert_eq!(titles, ["進行中", "レビュー待ち"]);

    let id = screen.launch(&home);
    let added = screen.done(json!({ "type": "heading.add", "title": "あとで" }))["headingId"].clone();
    screen.done(json!({ "type": "heading.rename", "id": "in-progress", "title": "作業中" }));
    screen.done(json!({ "type": "heading.move", "id": added, "delta": -1 }));
    screen.done(json!({ "type": "worktree.place", "machine": machine, "path": "/w/a", "heading": added }));
    screen.done(json!({ "type": "worktree.name", "machine": machine, "path": "/w/a", "name": "直す" }));
    screen.done(json!({ "type": "defaultAgent.set", "agent": "codex" }));
    screen.done(json!({ "type": "defaultModel.set", "model": "opus" }));
    screen.done(json!({ "type": "defaultEffort.set", "effort": "high" }));
    screen.done(json!({ "type": "agentDefault.set", "agent": "codex", "field": "effort", "value": "low" }));
    screen.done(json!({ "type": "homeNotificationKinds.set", "kinds": ["error", "done"] }));
    screen.done(json!({ "type": "sidebarItems.set", "order": ["plugins", "home"], "hidden": [] }));
    screen.done(json!({ "type": "orchestration.set", "settings": { "limits": { "worker": 70 } } }));
    d.stop();
    screen.closed();

    let _d = home.run();
    home.opened();
    let mut screen = Screen::open(&home);
    assert_eq!(screen.id(), machine);
    let server = &screen.server;
    assert_eq!(
        server["headings"],
        json!([
            { "id": "in-progress", "title": "作業中" },
            { "id": added, "title": "あとで" },
            { "id": "in-review", "title": "レビュー待ち" },
        ])
    );
    assert_eq!(server["defaultAgent"], json!("codex"));
    assert_eq!(server["defaultModel"], json!("opus"));
    assert_eq!(server["defaultEffort"], json!("high"));
    assert_eq!(server["agentDefaults"], json!({ "codex": { "effort": "low" } }));
    assert_eq!(server["homeNotificationKinds"], json!(["done", "error"]));
    assert_eq!(
        server["sidebarItems"],
        json!({ "order": ["plugins", "home"], "hidden": [] })
    );
    assert_eq!(server["orchestration"], json!({ "limits": { "worker": 70 } }));
    assert_eq!(screen.machine["worktreeHeadings"], json!({ "/w/a": added }));
    assert_eq!(screen.machine["worktreeNames"], json!({ "/w/a": "直す" }));
    // The session goes on.
    let of = id.clone();
    screen.machine_is("the session again", move |m| session(m, &of).is_object());
    screen.works(&id);
}

// 7
#[test]
fn a_registration_hands_over_what_is_kept_and_only_then_closes_the_direct_way() {
    let home = Home::new("handover");
    let hub = Hub::start(home.socket());
    home.enable();
    let mut d = home.run();
    home.opened();
    let mut screen = Screen::open(&home);
    let machine = screen.id();
    let added = screen.done(json!({ "type": "heading.add", "title": "あとで" }))["headingId"].clone();
    screen.done(json!({ "type": "worktree.place", "machine": machine, "path": "/w/a", "heading": added }));
    screen.done(json!({ "type": "worktree.name", "machine": machine, "path": "/w/b", "name": "直す" }));
    screen.done(json!({ "type": "defaultEffort.set", "effort": "high" }));

    let (status, answer) = home.ask(
        "POST",
        "/api/direct/register",
        Some(&json!({ "server": hub.url, "code": "ABCD-EFGH", "name": "box" })),
    );
    assert_eq!(
        (status, answer),
        (
            200,
            json!({ "registered": true, "handedOver": true, "machine": "m1", "machineBefore": machine })
        )
    );
    assert_eq!(hub.asked("/api/pair").len(), 1);
    let handed = hub.asked("/api/handover");
    assert_eq!(handed.len(), 1);
    assert_eq!(
        handed[0],
        json!({
            "meta": { "default_effort": "high" },
            "headings": [
                { "id": "in-progress", "title": "進行中" },
                { "id": "in-review", "title": "レビュー待ち" },
                { "id": added, "title": "あとで" },
            ],
            "worktreeHeadings": { "/w/a": added },
            "worktreeNames": { "/w/b": "直す" },
        })
    );
    assert_eq!(*hub.direct_open.lock().unwrap(), [true]);

    // Its screens are told where it went, and it connects to the Gasho server.
    let (code, reason) = screen.closed();
    assert_eq!((code, reason), (4010, hub.url.clone()));
    until("gasho-daemon to connect to the Gasho server", || {
        (!hub.asked("/ws/daemon").is_empty()).then_some(())
    });
    assert!(!home.socket().exists());
    d.still_runs();
    let status = home.direct("enable");
    assert!(!status.status.success(), "{status:?}");
    assert_eq!(hub.asked("/api/handover").len(), 1);
}

// 8
#[test]
fn a_handover_that_fails_leaves_the_direct_way_and_what_is_kept_and_is_done_again() {
    let home = Home::new("again");
    let hub = Hub::start(home.socket());
    hub.refuses.store(true, Ordering::SeqCst);
    home.enable();
    let d = home.run();
    home.opened();
    let mut screen = Screen::open(&home);
    screen.done(json!({ "type": "defaultEffort.set", "effort": "high" }));

    let register = json!({ "server": hub.url, "code": "ABCD-EFGH" });
    let (status, answer) = home.ask("POST", "/api/direct/register", Some(&register));
    assert_eq!(status, 200);
    assert_eq!(
        (&answer["registered"], &answer["handedOver"]),
        (&json!(true), &json!(false))
    );
    assert!(answer["error"].as_str().unwrap().contains("full"), "{answer}");

    // The screen goes on, with what it had.
    screen.done(json!({ "type": "heading.add", "title": "あとで" }));
    assert!(hub.asked("/ws/daemon").is_empty());

    // So it does after a restart.
    d.stop();
    let _d = home.run();
    home.opened();
    let mut screen = Screen::open(&home);
    assert_eq!(screen.server["defaultEffort"], json!("high"));
    assert_eq!(screen.server["headings"].as_array().unwrap().len(), 3);
    until("another try", || (hub.asked("/api/handover").len() >= 2).then_some(()));
    assert!(hub.asked("/ws/daemon").is_empty());

    hub.refuses.store(false, Ordering::SeqCst);
    screen.closed();
    until("gasho-daemon to connect to the Gasho server", || {
        (!hub.asked("/ws/daemon").is_empty()).then_some(())
    });
    let handed = hub.asked("/api/handover");
    let last = handed.last().unwrap();
    assert_eq!(last["meta"], json!({ "default_effort": "high" }));
    assert_eq!(last["headings"].as_array().unwrap().len(), 3);
    assert!(hub.direct_open.lock().unwrap().iter().all(|open| *open));
    assert_eq!(hub.asked("/api/pair").len(), 1);
}

// 9
#[test]
fn a_registered_machine_connects_to_its_gasho_server_as_before_and_has_no_direct_way() {
    let home = Home::new("registered");
    let hub = Hub::start(home.socket());
    home.register(&hub.url);
    let mut d = home.run();
    until("gasho-daemon to connect to the Gasho server", || {
        (!hub.asked("/ws/daemon").is_empty()).then_some(())
    });
    let refused = home.direct("enable");
    assert!(!refused.status.success(), "{refused:?}");
    thread::sleep(Duration::from_secs(3));
    d.still_runs();
    assert!(!home.socket().exists());
    assert!(!home.state().join("direct.json").exists());
    assert!(hub.asked("/api/handover").is_empty());
    drop(d);

    // A registration that cannot be read is told, as before: it is not taken for none.
    std::fs::write(home.state().join("daemon.json"), "{}").unwrap();
    let out = home.command(&["run"]).output().unwrap();
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("is incomplete"),
        "{out:?}"
    );
}
