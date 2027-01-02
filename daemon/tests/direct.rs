// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The direct way (4rtofl/Gasho.Epic#2164) with gasho-daemon as a process: `gasho-daemon run` with a home of its own and
// without a registration, the mock agents in place of the real ones, and a screen of this test connected to its socket.
// The numbers in the tests are the conditions of 4rtofl/Gasho.Daemon#615, and with "#642" those of
// 4rtofl/Gasho.Daemon#642; 3 (another user) is tested in src/direct/listen/tests.rs, as a test has one user alone. An
// update to another version wants the service manager: scripts/check-direct-update.ts.
// On Windows, tests/windows.rs has its own.
#![cfg(unix)]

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
/// What the Gasho server of these tests says of a handover it does not take: the token, and words of its own.
const SERVER_SAID: &str = "full (secret), as of the merger with Contoso";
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
            .env("GASHO_LATEST_CHECK", "off")
            // The shells of the terminals.
            .env("SHELL", "/bin/sh")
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

    /// `gasho-daemon run`, once its control socket answers of the direct way: that has started.
    fn run(&self) -> Daemon {
        self.run_with(&[])
    }

    /// `run`, with these variables besides.
    fn run_with(&self, env: &[(&str, &str)]) -> Daemon {
        let log = self.dir.join("log");
        let out = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log)
            .unwrap();
        let child = self
            .command(&["run"])
            .envs(env.iter().copied())
            .stdout(out.try_clone().unwrap())
            .stderr(out)
            .spawn()
            .unwrap();
        let mut d = Daemon { child, log };
        let mut c = until("gasho-daemon's control socket", || {
            d.still_runs();
            UnixStream::connect(self.state().join("control.sock")).ok()
        });
        c.set_read_timeout(Some(WAIT)).unwrap();
        c.write_all(b"{\"op\":\"direct.status\"}\n").unwrap();
        let mut said = String::new();
        BufReader::new(c).read_line(&mut said).unwrap();
        assert!(said.contains(r#""ok":true"#), "{said}");
        d
    }

    /// The lines in the files of its log (docs/logs.md), the oldest first: also those of the day before, which are
    /// compressed at midnight.
    fn kept(&self) -> Vec<gasho_log::Line> {
        let q = gasho_log::Query {
            limit: 10_000,
            ..Default::default()
        };
        let page = gasho_log::Reader::new(self.state().join("logs/gasho-daemon"))
            .page(&q)
            .unwrap();
        assert!(page.next.is_none() && page.skipped == 0, "{page:?}");
        let mut lines = page.lines;
        lines.reverse();
        lines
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
        // The relays of the mock agents' sessions and the terminals go on without gasho-daemon: they are of this home, and
        // end with it. To the `/`, so that they are not those of another home whose name starts with this one's.
        let _ = Command::new("pkill").arg("-f").arg(self.dir.join("")).status();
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
            // No close: it broke off, and why.
            Err(e) => Some((1006, e.to_string())),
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

    /// The close. What came before it is read without a pause, as a screen does: a Unix socket of macOS holds 8 KB, and
    /// gasho-daemon does not wait long for the rest to be read before it goes on.
    fn closed(&mut self) -> (u16, String) {
        let end = Instant::now() + WAIT;
        loop {
            if let Some(close) = self.read() {
                return close;
            }
            assert!(Instant::now() < end, "timed out waiting for the direct way to close");
        }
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

    /// Asks for a terminal on the folder of `session`: the answer.
    fn open_terminal(&mut self, session: &Value, cols: u16, rows: u16) -> Value {
        self.asked += 1;
        let id = format!("r{}", self.asked);
        let machine = self.id();
        self.say(json!({
            "type": "terminal.open", "requestId": id, "plugin": "terminal", "machine": machine, "sessionId": session,
            "cols": cols, "rows": rows,
        }));
        self.wait("the terminal", |m| {
            m["type"] == "terminal.opened" && m["requestId"] == json!(id)
        })
    }

    /// Opens a terminal: its id.
    fn terminal(&mut self, session: &Value, cols: u16, rows: u16) -> Value {
        self.machine_is("the terminals", |m| m["canTerminal"] == json!(true));
        let opened = self.open_terminal(session, cols, rows);
        assert!(opened["terminal"].is_string(), "{opened}");
        opened["terminal"].clone()
    }

    fn types(&mut self, terminal: &Value, keys: &str) {
        self.say(json!({ "type": "terminal.input", "terminal": terminal, "data": keys }));
    }

    /// Reads what the terminal shows until `text` is in it.
    fn shows(&mut self, terminal: &Value, text: &str) {
        let mut shown = String::new();
        while !shown.contains(text) {
            let out = self.wait(text, |m| m["type"] == "terminal.output" && m["terminal"] == *terminal);
            shown.push_str(out["data"].as_str().unwrap());
        }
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
/// gasho-daemon asked says that it connects. While `refuses`, it takes nothing handed over. Its /daemon stands in for where
/// gasho-daemon's releases are: the latest is 99.0.0.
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
                ("500 Internal Server Error", json!({ "error": SERVER_SAID }))
            } else {
                ("200 OK", json!({ "ok": true }))
            }
        }
        "/daemon/latest.json" => ("200 OK", json!({ "version": "99.0.0", "platforms": {} })),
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

// 4rtofl/Gasho.Daemon#669, 2, 8 and 9
#[test]
fn a_screen_connected_directly_lists_folders_from_home_without_a_record() {
    let home = Home::new("folders");
    home.enable();
    let _d = home.run();
    home.opened();
    let mut screen = Screen::open(&home);
    screen.machine_is("the folders", |m| m["canListFolders"] == json!(true));
    let machine = screen.id();

    let listed = screen.done(json!({ "type": "folder.list", "machine": machine }))["folders"].clone();
    assert_eq!(
        (&listed["path"], &listed["home"]),
        (&json!(home.dir), &json!(home.dir)),
        "{listed}"
    );
    let work = json!({ "name": "work" });
    assert!(listed["entries"].as_array().unwrap().contains(&work), "{listed}");

    screen.done(json!({ "type": "folder.create", "machine": machine, "parent": home.work(), "name": "new" }));
    let inside = screen.done(json!({ "type": "folder.list", "machine": machine, "path": home.work() }));
    assert_eq!(
        inside["folders"],
        json!({ "path": home.work(), "home": home.dir, "entries": [{ "name": "new" }] })
    );
    let refused = screen.ask(json!({ "type": "folder.list", "machine": machine, "path": "work" }));
    assert_eq!(refused["error"], json!("フォルダーを絶対パスで指定してください。"));
    screen.done(json!({ "type": "folder.create", "machine": machine, "parent": home.work(), "name": "last" }));
    // What is recorded is told in the order it was asked: that of the lists would have come before.
    let last = format!("{}/last ", home.work());
    screen.wait("the record of the last folder", |m| {
        m["event"]["summary"].as_str().is_some_and(|s| s.starts_with(&last))
    });
    let recorded = |m: &Value| m["event"]["event"] == "Gasho:folder.list";
    assert!(!screen.told.iter().any(recorded), "{:?}", screen.told);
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
    // In its log it did not just break off before it started again (4rtofl/Gasho.Daemon#637).
    let kept = home.kept();
    let at = |what: &str| {
        let lines = kept.iter().enumerate();
        lines
            .filter(|(_, l)| l.text.contains(what))
            .map(|(i, _)| i)
            .collect::<Vec<_>>()
    };
    let (starts, stops) = (at(" started (pid "), at(" stopped, to run anew"));
    assert_eq!((starts.len(), stops.len()), (2, 1), "{kept:#?}");
    assert!(starts[0] < stops[0] && stops[0] < starts[1], "{kept:#?}");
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
    assert!(answer["error"].as_str().unwrap().contains(SERVER_SAID), "{answer}");
    // Its log has why: the status, and neither the token it was given while it ran nor the words of the Gasho server's
    // own (4rtofl/Gasho.Daemon#637). Nor has its stdout, a file here.
    let kept = home.kept();
    let why = kept
        .iter()
        .find(|l| l.text.contains("direct: not handed over to"))
        .unwrap();
    assert_eq!(why.level, gasho_log::Level::Warn, "{why:?}");
    assert!(why.text.contains("（500）"), "{why:?}");
    // And which Gasho server: the ":" after its port is the line's.
    let to = format!("direct: not handed over to {}: ", hub.url);
    assert!(why.text.starts_with(&to), "{why:?}");
    assert!(d.log().contains(&why.text), "{}", d.log());
    for l in &kept {
        assert!(!l.text.contains("(secret") && !l.text.contains("Contoso"), "{l:?}");
    }
    assert!(!why.text.contains("secret"), "{why:?}");
    assert!(!d.log().contains("Contoso"), "{}", d.log());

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

// #642, 1
#[test]
fn a_screen_connected_directly_opens_a_terminal_types_into_it_and_changes_its_size() {
    let home = Home::new("terminal");
    home.enable();
    let _d = home.run();
    home.opened();
    let mut screen = Screen::open(&home);
    let mut other = Screen::open(&home);
    let id = screen.launch(&home);

    let terminal = screen.terminal(&id, 80, 24);
    screen.types(&terminal, "echo a$((40 + 2))b; stty size; pwd\r");
    screen.shows(&terminal, "a42b");
    screen.types(&terminal, "stty size\r");
    screen.shows(&terminal, "24 80");
    screen.say(json!({ "type": "terminal.resize", "terminal": terminal, "cols": 100, "rows": 30 }));
    screen.types(&terminal, "stty size\r");
    screen.shows(&terminal, "30 100");

    // A terminal is of the screen that opened it: another neither types into it nor is told what it shows.
    other.types(&terminal, "echo c$((40 + 3))d\r");
    other.say(json!({ "type": "ping" }));
    other.wait("the pong", |m| m["type"] == "pong");
    assert!(
        other
            .told
            .iter()
            .all(|m| !m["type"].as_str().unwrap().starts_with("terminal."))
    );
    screen.types(&terminal, "echo e$((40 + 4))f\r");
    let mut shown = String::new();
    while !shown.contains("e44f") {
        let out = screen.wait("what the shell wrote", |m| m["type"] == "terminal.output");
        shown.push_str(out["data"].as_str().unwrap());
    }
    assert!(!shown.contains("c43d"), "{shown}");

    // What cannot be opened is told why.
    let refused = screen.open_terminal(&json!("no-such-session"), 80, 24);
    assert_eq!(refused["error"], json!("セッションが見つかりません。"));
    let refused = screen.open_terminal(&id, 1, 24);
    assert!(refused["error"].as_str().unwrap().contains("端末の大きさ"), "{refused}");

    // Closed, its shell runs on; ended, it is told that it did.
    screen.say(json!({ "type": "terminal.close", "terminal": terminal }));
    let again = screen.terminal(&id, 80, 24);
    assert_ne!(again, terminal);
    screen.shows(&again, "e44f");
    screen.say(json!({ "type": "terminal.end", "terminal": again }));
    screen.wait("the end of the shell", |m| {
        m["type"] == "terminal.exit" && m["terminal"] == again
    });
    // What was typed is in no record.
    let log = std::fs::read_to_string(home.state().join("direct-log.json")).unwrap_or_default();
    assert!(
        !log.contains("stty")
            && !screen
                .told
                .iter()
                .any(|m| m["type"] == "event" && m.to_string().contains("stty"))
    );
}

// #642, 2
#[test]
fn a_terminal_runs_on_while_gasho_daemon_restarts_and_a_screen_that_connects_again_goes_on_with_it() {
    let home = Home::new("restarted-terminal");
    home.enable();
    let d = home.run();
    home.opened();
    let mut screen = Screen::open(&home);
    let id = screen.launch(&home);
    let terminal = screen.terminal(&id, 80, 24);
    screen.types(&terminal, "kept=42; echo was$kept\r");
    screen.shows(&terminal, "was42");
    d.stop();
    screen.closed();

    let _d = home.run();
    home.opened();
    let mut screen = Screen::open(&home);
    let of = id.clone();
    screen.machine_is("the session again", move |m| session(m, &of).is_object());
    let terminal = screen.terminal(&id, 90, 20);
    // What it showed before, and the same shell.
    screen.shows(&terminal, "was42");
    screen.types(&terminal, "echo is$kept; stty size\r");
    screen.shows(&terminal, "is42");
    screen.types(&terminal, "stty size\r");
    screen.shows(&terminal, "20 90");
}

// #642, 3
#[test]
fn a_newer_version_is_told_to_the_screen_and_its_update_reaches_gasho_daemon() {
    let home = Home::new("latest");
    let releases = Hub::start(home.socket());
    let looked_up = || releases.asked("/daemon/latest.json").len();
    home.enable();
    let base = format!("{}/daemon", releases.url);
    let _d = home.run_with(&[("GASHO_LATEST_CHECK", "on"), ("GASHO_DAEMON_RELEASES", &base)]);
    home.opened();
    // Nobody to tell yet.
    assert_eq!(looked_up(), 0);

    let mut screen = Screen::open(&home);
    let told = screen.wait("the latest version", |m| {
        m["type"] == "latest" && m["latest"]["daemon"] == json!("99.0.0")
    });
    assert!(told["latest"]["checkedAt"].is_i64(), "{told}");
    assert!(told["latest"].get("checking").is_none(), "{told}");
    // Another screen is told what is known, and asking again at once looks up nothing.
    let mut other = Screen::open(&home);
    assert_eq!(other.snapshot["latest"]["daemon"], json!("99.0.0"));
    other.say(json!({ "type": "latest.check" }));
    other.wait("the latest version again", |m| m["type"] == "latest");
    assert_eq!(looked_up(), 1);

    // This gasho-daemon is no service: whether it can be updated, and why not, is gasho-daemon's to say.
    screen.machine_is("the update", |m| m["update"]["canUpdate"] == json!(false));
    let why = screen.machine["update"]["reason"].clone();
    assert!(why.as_str().unwrap().contains("git pull"), "{why}");
    let machine = screen.id();
    let update = |version: &str| json!({ "type": "daemon.update", "machine": machine, "version": version });
    assert_eq!(screen.ask(update("99.0.0"))["error"], why);
    assert_eq!(
        screen.ask(update("latest"))["error"],
        json!("版の指定が正しくありません。")
    );
    let record = screen.wait("the record of the update", |m| {
        m["event"]["event"] == "Gasho:daemon.update"
    });
    assert!(
        record["event"]["summary"].as_str().unwrap().contains("→ 99.0.0"),
        "{record}"
    );
}

// Nothing but a registration made the state folder, before a machine could do without one.
#[test]
fn the_first_run_of_a_machine_makes_its_state_folder_and_has_it_alone() {
    let home = Home::new("first-run");
    std::fs::remove_dir(home.state()).unwrap();
    let d = home.run();
    assert!(!d.log().contains("cannot lock"), "{}", d.log());
    let mode = std::fs::metadata(home.state()).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o700, "{mode:o}");
    let second = home.command(&["run"]).output().unwrap();
    assert!(!second.status.success(), "{second:?}");
    let said = String::from_utf8_lossy(&second.stdout).into_owned() + &String::from_utf8_lossy(&second.stderr);
    assert!(
        said.contains("another gasho-daemon runs with this state folder"),
        "{said}"
    );
}
