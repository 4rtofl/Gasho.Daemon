// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The relay of an agent over ACP as a process of its own (`gasho-daemon acp-relay <config.json>`;
// 4rtofl/Gasho.Daemon#350), with a small shell script in place of the agent: it answers initialize, and nothing else.
// What gasho-daemon says to the relay is written here as it goes over the socket (the relay's protocol 1), so that a
// change of it is seen: a relay outlives the gasho-daemon that started it, and the next version must still speak to
// it.
#![cfg(unix)]

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const AGENT: &str = r#"while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      id=$(printf '%s\n' "$line" | sed 's/.*"id":\([0-9][0-9]*\).*/\1/')
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentInfo":{"name":"sh"}}}\n' "$id";;
  esac
done
"#;

fn until<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(10);
    while Instant::now() < end {
        if let Some(v) = f() {
            return v;
        }
        thread::sleep(Duration::from_millis(50));
    }
    panic!("timed out waiting for {what}");
}

struct Relay {
    dir: PathBuf,
    socket: PathBuf,
    config: PathBuf,
    child: Child,
}

impl Relay {
    /// A relay of `bin args…`, started as gasho-daemon starts it.
    fn start(name: &str, bin: &str, args: &[&str]) -> Relay {
        // In /tmp, not TMPDIR: a Unix socket's path is at most 103 bytes on macOS.
        let dir = PathBuf::from("/tmp").join(format!("gasho-relay-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(dir.join("agent.sh"), AGENT).unwrap();
        let socket = dir.join(format!("{name}.sock"));
        let config = dir.join(format!("{name}.json"));
        let args: Vec<String> = args
            .iter()
            .map(|a| a.replace("{agent}", &dir.join("agent.sh").to_string_lossy()))
            .collect();
        let text = json!({
            "name": name,
            "socket": socket,
            "kept": dir.join(format!("{name}.kept")),
            "bin": bin,
            "args": args,
            "cwd": dir,
            "env": { "PATH": std::env::var("PATH").unwrap_or_default() },
            "keep": 1_048_576,
        });
        std::fs::write(&config, text.to_string()).unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_gasho-daemon"))
            .args(["acp-relay", &config.to_string_lossy()])
            .env("HOME", &dir)
            .env("XDG_CONFIG_HOME", dir.join("config"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        Relay {
            dir,
            socket,
            config,
            child,
        }
    }

    fn connect(&self) -> (UnixStream, BufReader<UnixStream>) {
        let c = until("the relay's socket", || UnixStream::connect(&self.socket).ok());
        c.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let r = BufReader::new(c.try_clone().unwrap());
        (c, r)
    }

    /// Attaches as gasho-daemon does: what the relay says first.
    fn attach(&self) -> (UnixStream, BufReader<UnixStream>, Value) {
        let (mut c, mut r) = self.connect();
        writeln!(c, r#"{{"relay":{{"op":"attach","protocol":1,"version":"1.99.0"}}}}"#).unwrap();
        let hello = read(&mut r);
        (c, r, hello["relay"].clone())
    }

    fn ended(&mut self) -> bool {
        self.child.try_wait().unwrap().is_some()
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn read(r: &mut BufReader<UnixStream>) -> Value {
    let mut line = String::new();
    r.read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line:?}"))
}

fn mode(p: &Path) -> u32 {
    std::fs::metadata(p).unwrap().permissions().mode() & 0o777
}

#[test]
fn a_relay_outlives_the_connection_of_its_gasho_daemon_keeps_the_answer_to_initialize_and_ends_when_closed() {
    let mut relay = Relay::start("r1", "/bin/sh", &["{agent}"]);
    let (mut c, mut r, hello) = relay.attach();
    assert_eq!(hello["protocol"], json!(1));
    assert!(hello["version"].is_string());
    assert!(hello["pid"].as_i64().unwrap() > 0);
    assert_eq!(hello["initialize"], Value::Null);
    assert_eq!(hello["nextId"], json!(1));
    assert_eq!(mode(&relay.socket), 0o600);
    writeln!(
        c,
        r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":1}}}}"#
    )
    .unwrap();
    let answer = read(&mut r);
    assert_eq!(answer["id"], json!(1));
    assert_eq!(answer["result"]["agentInfo"]["name"], json!("sh"));
    // gasho-daemon ends without a word (killed): the relay and its agent go on.
    drop((c, r));
    thread::sleep(Duration::from_millis(200));
    assert!(!relay.ended());

    let (mut c, _r, hello) = relay.attach();
    assert_eq!(hello["initialize"]["agentInfo"]["name"], json!("sh"));
    assert_eq!(hello["nextId"], json!(2));
    writeln!(c, r#"{{"relay":{{"op":"close"}}}}"#).unwrap();
    until("the relay to end", || relay.ended().then_some(()));
    assert!(!relay.socket.exists());
    assert!(!relay.config.exists());
}

#[test]
fn a_relay_whose_agent_ends_ends_too_and_takes_its_files_away() {
    let mut relay = Relay::start("r2", "/bin/sh", &["-c", "sleep 1"]);
    let _ = relay.connect();
    until("the relay to end", || relay.ended().then_some(()));
    assert!(!relay.socket.exists());
    assert!(!relay.config.exists());
}
