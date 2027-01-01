// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// A real host process on Windows (4rtofl/Gasho.Epic#1565), started as gasho-daemon starts it, with PowerShell or a batch
// file in place of Claude Code: its terminal (ConPTY), its socket (a named pipe), and what is left once it ends. The
// number over a test is the condition of 4rtofl/Gasho.Daemon#640 it checks.
#![cfg(windows)]

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use gasho_os::ipc::blocking::LocalStream;
use gasho_os::{fs, process};
use serde_json::{Value, json};

fn until<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(Instant::now() < end, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(50));
    }
}

/// A host running a program, ended with the test.
struct Host {
    dir: tempfile::TempDir,
    child: Child,
}

impl Host {
    fn start(file: &str, args: &[&str]) -> Host {
        let dir = tempfile::Builder::new().prefix("gasho 窓 ").tempdir().unwrap();
        Host::start_in(dir, file, args)
    }

    fn start_in(dir: tempfile::TempDir, file: &str, args: &[&str]) -> Host {
        let env: serde_json::Map<String, Value> = std::env::vars().map(|(k, v)| (k, json!(v))).collect();
        let config = dir.path().join("host.json");
        let text = json!({
            "name": "窓", "cwd": dir.path(), "file": file, "args": args, "env": env,
            "socket": dir.path().join("host.sock"), "cols": 120, "rows": 30,
        });
        std::fs::write(&config, text.to_string()).unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_gasho-terminal-host"))
            .arg(&config)
            .stdin(Stdio::null())
            .stdout(Stdio::inherit())
            .spawn()
            .unwrap();
        let host = Host { dir, child };
        until("the host", || host.request(&json!({ "op": "hello" })));
        host
    }

    fn socket(&self) -> PathBuf {
        self.dir.path().join("host.sock")
    }

    fn request(&self, req: &Value) -> Option<Value> {
        let mut c = LocalStream::connect(self.socket()).ok()?;
        c.write_all(format!("{req}\n").as_bytes()).ok()?;
        let mut line = String::new();
        BufReader::new(c).read_line(&mut line).ok()?;
        serde_json::from_str(&line).ok()
    }

    fn screen(&self) -> String {
        let r = self.request(&json!({ "op": "screen" })).unwrap_or_default();
        r["ansi"].as_str().unwrap_or_default().to_string()
    }

    fn shows(&self, text: &str) {
        let end = Instant::now() + Duration::from_secs(60);
        while !self.screen().contains(text) {
            assert!(Instant::now() < end, "no {text:?} on the screen: {:?}", self.screen());
            thread::sleep(Duration::from_millis(50));
        }
    }

    /// Shows the terminal to a viewer of this size, as `gasho-daemon attach` does, types `text`, and waits for `shown`.
    fn types_as_a_viewer(&self, cols: u16, rows: u16, text: &str, shown: &str) {
        let mut c = LocalStream::connect(self.socket()).unwrap();
        for m in [
            json!({ "op": "attach", "cols": cols, "rows": rows }),
            json!({ "in": text }),
        ] {
            c.write_all(format!("{m}\n").as_bytes()).unwrap();
        }
        let mut read = BufReader::new(c.try_clone().unwrap());
        thread::spawn(move || std::io::copy(&mut read, &mut std::io::sink()));
        self.shows(shown);
    }

    /// The program of the host's terminal, and one it started.
    fn with_a_child(&self) -> [i32; 2] {
        let file = self.dir.path().join("pid");
        let pid = self.request(&json!({ "op": "hello" })).unwrap()["pid"]
            .as_i64()
            .unwrap();
        let second = until("the second process", || {
            std::fs::read_to_string(&file).ok()?.trim().parse().ok()
        });
        assert!(process::is_alive(pid as i32) && process::is_alive(second));
        [pid as i32, second]
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn powershell(dir: &Path, script: &str) -> Vec<String> {
    let file = dir.join("script.ps1");
    // With a BOM, or PowerShell 5.1 reads it in the machine's own encoding.
    std::fs::write(&file, format!("\u{feff}{script}")).unwrap();
    let args = ["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"];
    args.iter()
        .map(|a| a.to_string())
        .chain([file.to_string_lossy().into_owned()])
        .collect()
}

fn script(text: &str) -> Host {
    let dir = tempfile::Builder::new().prefix("gasho 窓 ").tempdir().unwrap();
    let args = powershell(dir.path(), text);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    Host::start_in(dir, "powershell.exe", &args)
}

const SLEEPERS: &str = "$p = Start-Process -PassThru -WindowStyle Hidden ping.exe -ArgumentList '-n','600','127.0.0.1'\n\
                        Set-Content -Encoding ascii -LiteralPath (Join-Path (Get-Location) 'pid') -Value $p.Id\n\
                        Start-Sleep 600\n";

fn are_gone(pids: [i32; 2]) {
    until("the end of both", || {
        (!pids.into_iter().any(process::is_alive)).then_some(())
    });
}

// 4
#[test]
fn what_is_typed_reaches_the_program_and_what_it_draws_is_on_the_screen() {
    let h = script(
        "Write-Host \"tty:$(-not [Console]::IsInputRedirected) term:$env:TERM\"\n\
         while ($true) { \
           $l = ''; while (($k = [Console]::ReadKey($true).KeyChar) -ne \"`r\") { $l += $k }; Write-Host \"got:<$l> $([Console]::WindowWidth)x$([Console]::WindowHeight)\" }",
    );
    h.shows("tty:True term:xterm-256color");
    // The size is the viewer's while it is there.
    h.types_as_a_viewer(90, 20, "日本語 and more\r", "got:<日本語 and more> 90x20");
}

// 2: what npm installs is a batch file, and what is in its arguments stays in them.
#[test]
fn a_batch_file_runs_with_its_arguments_as_they_are() {
    let dir = tempfile::Builder::new().prefix("gasho 窓 ").tempdir().unwrap();
    let file = dir.path().join("a program.cmd");
    std::fs::write(&file, "@echo off\r\necho one:%1\r\necho two:%2\r\nset /p x=wait\r\n").unwrap();
    let name = file.to_string_lossy().into_owned();
    let h = Host::start_in(dir, &name, &["a b&c", "%PATH%"]);
    h.shows("one:\"a b&c\"");
    h.shows("two:\"%PATH%\"");
}

// 6
#[test]
fn a_host_that_is_told_to_end_or_dies_leaves_nothing_of_its_terminal() {
    let h = script(SLEEPERS);
    let pids = h.with_a_child();
    h.request(&json!({ "op": "kill" }));
    are_gone(pids);

    let mut h = script(SLEEPERS);
    let pids = h.with_a_child();
    h.child.kill().unwrap();
    are_gone(pids);

    // Told as gasho-daemon tells a host that does not answer.
    let mut h = script(SLEEPERS);
    let pids = h.with_a_child();
    process::signal(h.child.id() as i32, process::SIGTERM);
    are_gone(pids);
    assert_eq!(h.child.wait().unwrap().code(), Some(0), "it ended itself");
}

// 6: what a program leaves behind ends with it, as its terminal does.
#[test]
fn a_program_that_ends_is_told_with_its_code_and_what_it_drew_last() {
    let h = Host::start("cmd.exe", &["/d", "/c", "echo the last line& exit 7"]);
    until("the end", || {
        let r = h.request(&json!({ "op": "hello" }))?;
        (r["exited"]["code"] == 7).then_some(())
    });
    h.shows("the last line");
}

// 9
#[test]
fn the_socket_is_this_users_alone() {
    let h = Host::start("cmd.exe", &["/d", "/k", "rem"]);
    assert!(fs::is_private(&h.socket()).unwrap());
}
