// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The registration code, given in GASHO_CODE or as --code (4rtofl/Gasho.Daemon#388), with the programs as a working
// server runs them, in a home of its own: scripts/install.sh, filled in as a release fills it in, and this build's
// gasho-daemon. A small server stands in for the Gasho server, and scripts first on PATH for what gasho-daemon starts:
// they write down what they were started with, and this machine's launchd and systemd are not touched.
#![cfg(unix)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const DAEMON: &str = env!("CARGO_BIN_EXE_gasho-daemon");

/// What gasho-daemon starts, in `install` (its `doctor` too) and `register`.
const STARTED: [&str; 7] = ["systemctl", "launchctl", "loginctl", "node", "git", "gh", "claude"];

/// Written by another process, as write_program of src/util.rs does, for the other tests to start processes meanwhile.
fn write_exec(file: &Path, text: &str) {
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let mut sh = Command::new("/bin/sh")
        .args(["-c", r#"cat > "$1" && chmod 755 "$1""#, "sh"])
        .arg(file)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    sh.stdin.take().unwrap().write_all(text.as_bytes()).unwrap();
    assert!(sh.wait().unwrap().success(), "{}", file.display());
}

/// A working server without gasho-daemon, and a Gasho server for it.
struct Machine {
    dir: tempfile::TempDir,
    server: String,
    /// The bodies of POST /api/pair, as they came.
    asked: Arc<Mutex<Vec<Value>>>,
    /// In place of the hook server of the gasho-daemon that the service would run: `install` waits for it to answer.
    hooks: TcpListener,
}

impl Machine {
    fn new() -> Machine {
        // Beside the build: gasho-daemon is linked from there, not copied (install_sh).
        let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        for d in ["home", "tmp"] {
            std::fs::create_dir(dir.path().join(d)).unwrap();
        }
        let log = dir.path().join("started");
        for name in STARTED {
            // `launchctl print` finds no agent, so that the wait for the one before ends at once.
            let text = format!(
                "#!/bin/sh\nprintf '%s GASHO_CODE=%s %s\\n' {name} \"${{GASHO_CODE-unset}}\" \"$*\" >>'{}'\n[ '{name}' != launchctl ] || [ \"$1\" != print ]\n",
                log.display()
            );
            write_exec(&dir.path().join("bin").join(name), &text);
        }
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let server = format!("http://{}", listener.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let bodies = asked.clone();
        std::thread::spawn(move || gasho_server(&listener, &bodies));
        Machine {
            dir,
            server,
            asked,
            hooks: TcpListener::bind("127.0.0.1:0").unwrap(),
        }
    }

    fn at(&self, path: &str) -> PathBuf {
        self.dir.path().join(path)
    }

    fn read(&self, path: &str) -> String {
        std::fs::read_to_string(self.at(path)).unwrap_or_default()
    }

    /// `program` in this machine's home, with GASHO_CODE at `code`.
    fn command(&self, program: &str, code: Option<&str>) -> Command {
        let mut c = Command::new(program);
        c.env_clear()
            .env("HOME", self.at("home"))
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin:/usr/sbin:/sbin", self.at("bin").display()),
            )
            .env("SHELL", "/bin/sh")
            .env("TMPDIR", self.at("tmp"))
            .env("GASHO_HOOK_PORT", self.hooks.local_addr().unwrap().port().to_string())
            .stdin(Stdio::null());
        if let Some(code) = code {
            c.env("GASHO_CODE", code);
        }
        c
    }

    fn daemon(&self, args: &[&str], code: Option<&str>) -> Output {
        self.command(DAEMON, code).args(args).output().unwrap()
    }

    /// `curl … | sh -s -- args…`, with a release of this build's gasho-daemon to download. The gasho-daemon in its
    /// tarball writes its arguments to `args` and goes on as this build's, which has what a release has beside it.
    fn install_sh(&self, args: &[&str], code: Option<&str>) -> Output {
        let release = self.at("release");
        std::fs::create_dir_all(release.join("claude-plugin")).unwrap();
        write_exec(&release.join("gasho-terminal-host"), "#!/bin/sh\n");
        let program = release.join("gasho-daemon");
        // A copy is a clone on macOS, where the real path of a linked file may be the other one's.
        if cfg!(target_os = "macos") || std::fs::hard_link(DAEMON, &program).is_err() {
            std::fs::copy(DAEMON, &program).unwrap();
        }
        write_exec(
            &self.at("packed/gasho-daemon"),
            &format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" >'{}'\nexec '{}' \"$@\"\n",
                self.at("args").display(),
                program.display()
            ),
        );
        let tarball = self.at("gasho-daemon.tar.gz");
        let packed = Command::new("tar")
            .arg("-czf")
            .arg(&tarball)
            .arg("-C")
            .arg(self.at("packed"))
            .arg("gasho-daemon")
            .status()
            .unwrap();
        assert!(packed.success());
        let sha = format!("{:x}", Sha256::digest(std::fs::read(&tarball).unwrap()));
        std::fs::create_dir_all(self.at("releases/1.0.0")).unwrap();
        let mut script = include_str!("../../scripts/install.sh").replace("@VERSION@", "1.0.0");
        for (machine, sum) in [
            ("darwin-arm64", "@SHA256_DARWIN_ARM64@"),
            ("linux-x64", "@SHA256_LINUX_X64@"),
        ] {
            let file = format!("releases/1.0.0/gasho-daemon-{machine}.tar.gz");
            std::fs::copy(&tarball, self.at(&file)).unwrap();
            script = script.replace(sum, &sha);
        }
        std::fs::write(self.at("install.sh"), script).unwrap();
        self.command("/bin/sh", code)
            .args(["-s", "--"])
            .args(args)
            .env(
                "GASHO_DAEMON_RELEASES",
                format!("file://{}", self.at("releases").display()),
            )
            .stdin(std::fs::File::open(self.at("install.sh")).unwrap())
            .output()
            .unwrap()
    }

    /// The service's file and `current`, as `gasho-daemon install` without a registration leaves them.
    fn installed_without_registration(&self) {
        let root = self.at("home/.local/share/gasho/daemon");
        std::fs::create_dir_all(root.join("versions/1.0.0")).unwrap();
        symlink("versions/1.0.0", root.join("current")).unwrap();
        let service = self.at(if cfg!(target_os = "macos") {
            "home/Library/LaunchAgents/local.gasho.daemon.plist"
        } else {
            "home/.config/systemd/user/gasho-daemon.service"
        });
        std::fs::create_dir_all(service.parent().unwrap()).unwrap();
        std::fs::write(service, "").unwrap();
    }

    /// The command went well: the Gasho server was asked once, with `code`, and the registration is kept.
    fn registered_with(&self, out: &Output, code: &str) {
        let said = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(out.status.success(), "{said}");
        let asked: Vec<Value> = self.asked.lock().unwrap().drain(..).collect();
        assert_eq!(asked.len(), 1, "{asked:?}\n{said}");
        assert_eq!(asked[0]["code"], json!(code));
        assert_eq!(asked[0]["kind"], json!("machine"));
        let kept: Value = serde_json::from_str(&self.read("home/.config/gasho/daemon.json")).unwrap();
        assert_eq!(kept["machineId"], json!("m-1"));
        assert_eq!(kept["token"], json!("token-1"));
    }

    /// gasho-daemon started the service manager, and nothing it started had `code`, in its environment or arguments.
    fn nothing_started_had(&self, code: &str) {
        let started = self.read("started");
        let manager = if cfg!(target_os = "macos") {
            "launchctl GASHO_CODE=unset bootstrap "
        } else {
            "systemctl GASHO_CODE=unset --user restart "
        };
        assert!(started.lines().any(|l| l.starts_with(manager)), "{started}");
        for line in started.lines() {
            assert!(line.contains(" GASHO_CODE=unset ") && !line.contains(code), "{line}");
        }
    }
}

/// Answers POST /api/pair with a registration, and anything else (`doctor` asks whether it is there) with 200.
fn gasho_server(listener: &TcpListener, asked: &Mutex<Vec<Value>>) {
    for c in listener.incoming().flatten() {
        let mut r = BufReader::new(c);
        let mut first = String::new();
        let _ = r.read_line(&mut first);
        let mut length = 0;
        loop {
            let mut line = String::new();
            if r.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                break;
            }
            if let Some((name, value)) = line.split_once(':')
                && name.eq_ignore_ascii_case("content-length")
            {
                length = value.trim().parse().unwrap_or(0);
            }
        }
        let mut body = vec![0; length];
        let _ = r.read_exact(&mut body);
        let answer = if first.starts_with("POST /api/pair ") {
            asked
                .lock()
                .unwrap()
                .push(serde_json::from_slice(&body).unwrap_or(Value::Null));
            json!({ "deviceId": "m-1", "name": "box", "token": "token-1" }).to_string()
        } else {
            "{}".to_string()
        };
        let _ = write!(
            r.into_inner(),
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}",
            answer.len()
        );
    }
}

#[test]
fn install_sh_registers_with_the_code_in_gasho_code_which_is_in_no_argument() {
    let m = Machine::new();
    let out = m.install_sh(&["--server", &m.server], Some("K7QX-2M9D"));
    m.registered_with(&out, "K7QX-2M9D");
    assert_eq!(m.read("args"), format!("install\n--server\n{}\n", m.server));
    m.nothing_started_had("K7QX-2M9D");
}

#[test]
fn register_takes_the_code_in_gasho_code_and_starts_nothing_with_it() {
    let m = Machine::new();
    m.installed_without_registration();
    let out = m.daemon(&["register", "--server", &m.server], Some("K7QX-2M9D"));
    m.registered_with(&out, "K7QX-2M9D");
    m.nothing_started_had("K7QX-2M9D");
}

#[test]
fn a_code_in_an_argument_registers_as_before_also_with_another_in_gasho_code() {
    let m = Machine::new();
    let args = ["--server", &m.server, "--code", "K7QX-2M9D", "--name", "box"];
    let out = m.install_sh(&args, None);
    m.registered_with(&out, "K7QX-2M9D");
    assert_eq!(m.read("args"), format!("install\n{}\n", args.join("\n")));

    let m = Machine::new();
    m.installed_without_registration();
    let register = ["register", "--server", &m.server, "--code", "K7QX-2M9D"];
    m.registered_with(&m.daemon(&register, None), "K7QX-2M9D");
    // The argument is the one used, and the other is not handed on.
    m.registered_with(&m.daemon(&register, Some("AAAA-BBBB")), "K7QX-2M9D");
    m.nothing_started_had("AAAA-BBBB");
}

#[test]
fn a_code_without_a_server_and_an_empty_one_register_nothing() {
    let m = Machine::new();
    let cases: [(&[&str], Option<&str>); 5] = [
        (&["install"], Some("K7QX-2M9D")),
        (&["install", "--server", &m.server], Some("")),
        (&["register"], Some("K7QX-2M9D")),
        (&["register", "--server", &m.server], Some("")),
        (&["register", "--server", &m.server], None),
    ];
    for (args, code) in cases {
        let out = m.daemon(args, code);
        assert!(!out.status.success(), "{args:?} {code:?}");
    }
    assert_eq!(*m.asked.lock().unwrap(), Vec::<Value>::new());
    assert!(!m.at("home/.config").exists() && !m.at("home/.local").exists());
}

/// gasho-hub, on 7742, answers POST /api/pair. gasho-web, on 7740, answers it with 404 (4rtofl/Gasho.Daemon#495).
#[test]
fn install_without_a_code_and_doctor_tell_to_register_with_gasho_hub() {
    let m = Machine::new();
    let out = m.install_sh(&[], None);
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{said}{}", String::from_utf8_lossy(&out.stderr));
    assert!(
        said.contains("gasho-daemon register --server http://<Gasho server>:7742 --code <code>\n"),
        "{said}"
    );

    let installed = m.at("home/.local/bin/gasho-daemon");
    let out = m
        .command(installed.to_str().unwrap(), None)
        .arg("doctor")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(
        said.contains("gasho-daemon register --server http://<Gasho サーバー>:7742 --code <コード>\n"),
        "{said}{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
