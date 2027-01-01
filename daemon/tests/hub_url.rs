// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The Gasho server's URL as gasho-daemon's commands take it (4rtofl/Gasho.Daemon#389): `register`, `doctor` and `run`,
// each as a process of its own with a home of its own, against a Gasho server (or a gasho-web) of this test.
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, TcpListener, TcpStream, UdpSocket};
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use tokio_tungstenite::tungstenite::{self, Message};

type Lines = Arc<Mutex<Vec<String>>>;

fn until(what: &str, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(60);
    while Instant::now() < end {
        if f() {
            return;
        }
        thread::sleep(Duration::from_millis(50));
    }
    panic!("timed out waiting for {what}");
}

/// A working server with nothing on it: its home folder, and its registration.
struct Machine {
    home: PathBuf,
}

impl Machine {
    fn new(name: &str) -> Machine {
        // In /tmp, not TMPDIR: a Unix socket's path is at most 103 bytes on macOS.
        let home = gasho_os::fs::short_temp().join(format!("gasho-hub-url-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join("gasho")).unwrap();
        Machine { home }
    }

    fn file(&self) -> PathBuf {
        self.home.join("gasho").join("daemon.json")
    }

    /// A registration made before, with `server`.
    fn registered(self, server: &str) -> Machine {
        let text = format!(r#"{{"server":"{server}","machineId":"m1","token":"secret","name":"box"}}"#);
        std::fs::write(self.file(), text).unwrap();
        self
    }

    fn registration(&self) -> Option<String> {
        std::fs::read_to_string(self.file()).ok()
    }

    /// The Gasho server's URL in the registration.
    fn server(&self) -> Option<String> {
        let v: serde_json::Value = serde_json::from_str(&self.registration()?).ok()?;
        Some(v["server"].as_str()?.to_string())
    }

    fn command(&self, args: &[&str]) -> Command {
        let hooks = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let mut c = Command::new(env!("CARGO_BIN_EXE_gasho-daemon"));
        c.args(args)
            .env_clear()
            .env("HOME", &self.home)
            .env("PATH", "/usr/bin:/bin")
            .env("GASHO_DAEMON_CONFIG", self.file())
            .env("GASHO_DAEMON_HOME", self.home.join("installed"))
            .env("GASHO_HOOK_PORT", hooks.to_string())
            .env("GASHO_PLUGINS", "none")
            .stdin(Stdio::null());
        // Without it, nothing of Windows connects.
        if let Some(root) = std::env::var_os("SystemRoot") {
            c.env("SystemRoot", root).env("USERPROFILE", &self.home);
        }
        for agent in ["CLAUDE", "CODEX", "AGY", "QWEN", "CODEX_ACP", "GH"] {
            c.env(format!("GASHO_{agent}_BIN"), "/nonexistent");
        }
        c
    }

    /// `gasho-daemon run`, and what it logs.
    fn run(&self) -> Daemon {
        let mut child = self.command(&["run"]).stdout(Stdio::piped()).spawn().unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        let log = Lines::default();
        let lines = log.clone();
        thread::spawn(move || {
            for line in out.lines().map_while(Result::ok) {
                lines.lock().unwrap().push(line);
            }
        });
        Daemon { child, log }
    }
}

impl Drop for Machine {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

struct Daemon {
    child: Child,
    log: Lines,
}

impl Daemon {
    fn logged(&self, what: &str) -> bool {
        self.log.lock().unwrap().iter().any(|l| l.contains(what))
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

/// The first line of the next request on `r`, and its body after it.
fn request(r: &mut BufReader<TcpStream>) -> Option<String> {
    let mut first = String::new();
    r.read_line(&mut first).ok()?;
    let mut length = 0;
    loop {
        let mut line = String::new();
        if r.read_line(&mut line).ok()? == 0 {
            return None;
        }
        if line.trim().is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().ok()?;
        }
    }
    let mut body = vec![0; length];
    r.read_exact(&mut body).ok()?;
    Some(format!("{} {}", first.trim(), String::from_utf8_lossy(&body)))
}

/// Something on 127.0.0.1 that registers every machine, opens no WebSocket, and names `hub` at /.well-known/gasho-hub
/// (404 when None). As a proxy, it is whatever host it is asked for. Its URL, and its requests (`request`).
fn web(hub: Option<String>) -> (String, Lines) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let asked = Lines::default();
    let seen = asked.clone();
    thread::spawn(move || {
        for s in l.incoming().flatten() {
            let (seen, hub) = (seen.clone(), hub.clone());
            thread::spawn(move || {
                let mut w = s.try_clone().unwrap();
                let mut r = BufReader::new(s);
                while let Some(line) = request(&mut r) {
                    seen.lock().unwrap().push(line.clone());
                    if line.starts_with("CONNECT ") {
                        let _ = w.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
                        continue;
                    }
                    let (status, body) = match (line.split(' ').nth(1).unwrap_or(""), &hub) {
                        ("/", _) => ("200 OK", String::new()),
                        ("/api/pair", _) => ("200 OK", r#"{"deviceId":"m1","name":"box","token":"secret"}"#.into()),
                        ("/.well-known/gasho-hub", Some(hub)) => ("200 OK", format!(r#"{{"hub":"{hub}"}}"#)),
                        _ => ("404 Not Found", "{}".into()),
                    };
                    let _ = write!(
                        w,
                        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    return;
                }
            });
        }
    });
    (url, asked)
}

/// A Gasho server on every address of this machine that welcomes every gasho-daemon: its port, and their hellos.
fn gasho_server() -> (u16, Receiver<String>) {
    let l = TcpListener::bind("0.0.0.0:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let (tx, hellos) = mpsc::channel();
    thread::spawn(move || {
        for s in l.incoming().flatten() {
            let tx = tx.clone();
            thread::spawn(move || {
                let Ok(mut ws) = tungstenite::accept(s) else { return };
                if let Ok(Message::Text(hello)) = ws.read() {
                    let _ = tx.send(hello.to_string());
                    let _ = ws.send(Message::text(r#"{"type":"welcome"}"#));
                }
                while ws.read().is_ok() {}
            });
        }
    });
    (port, hellos)
}

/// This machine's address on its network. None when it is on none.
fn own_address() -> Option<IpAddr> {
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    // Nothing is sent: it only chooses the address to send from.
    s.connect("203.0.113.1:9").ok()?;
    let ip = s.local_addr().ok()?.ip();
    (!ip.is_loopback() && !ip.is_unspecified()).then_some(ip)
}

/// What `doctor` says of the Gasho server: its mark (✓, ✗), and the rest of the line.
fn doctor_of_server(out: &str) -> (&str, &str) {
    out.lines()
        .filter_map(|l| l.split_once(' '))
        .find_map(|(mark, rest)| Some((mark, rest.strip_prefix("Gasho サーバー")?.trim())))
        .unwrap_or_else(|| panic!("nothing of the Gasho server: {out}"))
}

fn texts(o: &Output) -> (String, String) {
    (
        String::from_utf8_lossy(&o.stdout).into_owned(),
        String::from_utf8_lossy(&o.stderr).into_owned(),
    )
}

// 4
#[test]
fn register_takes_http_to_a_public_ip_address_only_with_allow_http() {
    let (proxy, asked) = web(None);
    let m = Machine::new("public");
    let args = ["register", "--server", "http://203.0.113.5:7742", "--code", "123456"];
    let o = m.command(&args).env("ALL_PROXY", &proxy).output().unwrap();
    let (out, err) = texts(&o);
    assert!(!o.status.success(), "{out}{err}");
    assert!(err.contains("--allow-http"), "{err}");
    assert_eq!(m.registration(), None);
    // The code was sent nowhere.
    assert!(asked.lock().unwrap().is_empty());

    let allowed = [&args[..], &["--allow-http"]].concat();
    let o = m.command(&allowed).env("ALL_PROXY", &proxy).output().unwrap();
    let (out, err) = texts(&o);
    assert!(o.status.success(), "{out}{err}");
    assert_eq!(m.server().as_deref(), Some("http://203.0.113.5:7742"));
    assert!(out.contains("not encrypted"), "{out}");
    assert_eq!(asked.lock().unwrap().len(), 2, "{asked:?}");
}

// 4, with the code in GASHO_CODE (4rtofl/Gasho.Daemon#388)
#[test]
fn a_code_in_gasho_code_goes_over_http_to_a_public_ip_address_only_with_allow_http() {
    let (proxy, asked) = web(None);
    let m = Machine::new("env");
    let run = |args: &[&str]| {
        let mut c = m.command(args);
        c.args(["--server", "http://203.0.113.5:7742"])
            .env("GASHO_CODE", "K7QX-2M9D")
            .env("ALL_PROXY", &proxy)
            // `install` is not to get as far as the service manager.
            .env("PATH", "/nonexistent");
        c.output().unwrap()
    };
    for command in ["register", "install"] {
        let o = run(&[command]);
        let (out, err) = texts(&o);
        assert!(!o.status.success(), "{command}: {out}{err}");
        assert!(
            err.contains("not registered") && err.contains("--allow-http"),
            "{command}: {err}"
        );
        assert!(
            !out.contains("K7QX-2M9D") && !err.contains("K7QX-2M9D"),
            "{command}: {out}{err}"
        );
        assert_eq!(m.registration(), None, "{command}");
        assert!(asked.lock().unwrap().is_empty(), "{command}");
    }
    assert!(!m.home.join("installed").exists());

    let o = run(&["register", "--allow-http"]);
    let (out, err) = texts(&o);
    assert!(o.status.success(), "{out}{err}");
    assert_eq!(m.server().as_deref(), Some("http://203.0.113.5:7742"));
    assert!(out.contains("not encrypted"), "{out}");
    let asked = asked.lock().unwrap();
    assert!(asked.last().unwrap().contains("K7QX-2M9D"), "{asked:?}");
}

// 3
#[test]
fn register_and_doctor_tell_of_http_but_for_this_machine() {
    let (url, _) = web(None);
    let m = Machine::new("told");
    let args = ["register", "--server", "http://gasho.test:7742", "--code", "123456"];
    let o = m.command(&args).env("ALL_PROXY", &url).output().unwrap();
    let (out, err) = texts(&o);
    assert!(o.status.success(), "{out}{err}");
    assert_eq!(m.server().as_deref(), Some("http://gasho.test:7742"));
    assert!(out.contains("not encrypted"), "{out}");
    let (out, _) = texts(&m.command(&["doctor"]).env("ALL_PROXY", &url).output().unwrap());
    assert!(out.contains("暗号化されません"), "{out}");
    assert_eq!(doctor_of_server(&out), ("✓", "つながります"));

    let m = Machine::new("quiet");
    let o = m
        .command(&["register", "--server", &url, "--code", "123456"])
        .output()
        .unwrap();
    let (out, err) = texts(&o);
    assert!(o.status.success(), "{out}{err}");
    assert_eq!(m.server(), Some(url));
    assert!(!out.contains("not encrypted"), "{out}");
    let (out, _) = texts(&m.command(&["doctor"]).output().unwrap());
    assert!(!out.contains("暗号化されません"), "{out}");
    assert_eq!(doctor_of_server(&out), ("✓", "つながります"));
}

// 3
#[test]
fn a_registration_over_http_stays_connected_and_the_log_tells_of_it_at_the_start() {
    let Some(ip) = own_address() else {
        assert!(std::env::var_os("CI").is_none(), "the CI's machine has a network");
        eprintln!("skipped: this machine is on no network");
        return;
    };
    let (port, hellos) = gasho_server();
    let server = format!("http://{ip}:{port}");
    let m = Machine::new("lan").registered(&server);
    let before = m.registration();
    let d = m.run();
    let hello = hellos.recv_timeout(Duration::from_secs(60)).expect("it connects");
    assert!(hello.contains("secret"), "{hello}");
    until("the welcome", || d.logged("hub: connected to"));
    assert!(d.logged("not encrypted"));
    assert_eq!(m.registration(), before);
}

// 1
#[test]
fn a_url_that_is_not_followed_leaves_the_registration_and_the_log_and_doctor_say_to_register_again() {
    let (port, hellos) = gasho_server();
    let elsewhere = format!("http://localhost:{port}");
    let (url, _) = web(Some(elsewhere.clone()));
    let m = Machine::new("elsewhere").registered(&url);
    let before = m.registration();
    let d = m.run();
    until("the log", || d.logged("register this machine again"));
    assert!(d.logged(&elsewhere));
    let (out, _) = texts(&m.command(&["doctor"]).output().unwrap());
    assert!(out.contains("登録し直してください"), "{out}");
    let (mark, said) = doctor_of_server(&out);
    assert!(mark == "✗" && said.contains(&elsewhere), "{out}");
    assert_eq!(m.registration(), before);
    assert!(hellos.try_recv().is_err());
}

// 2
#[test]
fn another_port_of_the_same_host_is_followed_and_kept_in_the_registration() {
    let (port, hellos) = gasho_server();
    let moved = format!("http://127.0.0.1:{port}");
    let (url, _) = web(Some(moved.clone()));
    let m = Machine::new("moved").registered(&url);
    let d = m.run();
    hellos.recv_timeout(Duration::from_secs(60)).expect("it connects");
    until("the new URL in the registration", || {
        m.server().as_ref() == Some(&moved)
    });
    assert!(!d.logged("register this machine again"));
}
