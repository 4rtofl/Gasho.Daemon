// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::Duration;

use gasho_os::process::{self, CREATE_NO_WINDOW, Telling};

/// gasho-daemon's exit code when `current` leads to another version now (UPDATE_EXIT_CODE of its self_update.rs).
const UPDATED: i32 = 75;
/// How long after its end gasho-daemon starts again, as systemd has it (RestartSec); sooner after an update.
const AGAIN: Duration = Duration::from_secs(5);
const AGAIN_UPDATED: Duration = Duration::from_secs(1);
/// How long gasho-daemon may take to end when told to.
const STOPPING: Duration = Duration::from_secs(20);
/// The log is put aside (gasho-daemon.log.1) when it is longer than this as gasho-daemon starts.
const LOG_SIZE: u64 = 8 * 1024 * 1024;

const FILE_SHARE_READ: u32 = 1;
const ERROR_SHARING_VIOLATION: i32 = 32;

/// What this program waits for.
enum Event {
    /// It is told to end.
    Told,
    /// gasho-daemon ended, with this exit code.
    Ended(i32),
}

pub fn main() -> ExitCode {
    let Some(file) = std::env::args_os().nth(1).map(PathBuf::from) else {
        return ExitCode::from(2);
    };
    let Some(root) = file.parent() else {
        return ExitCode::from(2);
    };
    match run(&file, root) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            say(root, &format!("gasho-daemon-service cannot run: {e}"));
            ExitCode::FAILURE
        }
    }
}

fn run(file: &Path, root: &Path) -> io::Result<()> {
    // Held for as long as this process is there: that it cannot be written says that the number in it is this one's.
    let held = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .share_mode(FILE_SHARE_READ)
        .open(root.join("service.pid"));
    let mut held = match held {
        Ok(f) => f,
        // Another one keeps gasho-daemon running.
        Err(e) if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION) => return Ok(()),
        Err(e) => return Err(e),
    };
    let telling = Telling::new()?;
    held.set_len(0)?;
    write!(held, "{}", std::process::id())?;

    let (tx, events) = mpsc::channel();
    let told = tx.clone();
    thread::spawn(move || {
        telling.wait();
        let _ = told.send(Event::Told);
        // The event stays for as long as the process does.
        std::mem::forget(telling);
    });
    loop {
        let again = match start(file, root) {
            Ok(mut child) => {
                let pid = child.id() as i32;
                let ended = tx.clone();
                thread::spawn(move || {
                    let code = child.wait().ok().and_then(|s| s.code()).unwrap_or(-1);
                    let _ = ended.send(Event::Ended(code));
                });
                match events.recv() {
                    Ok(Event::Ended(0)) | Err(_) => return Ok(()),
                    Ok(Event::Ended(UPDATED)) => AGAIN_UPDATED,
                    Ok(Event::Ended(code)) => {
                        say(root, &format!("gasho-daemon ended with {code}; it starts again"));
                        AGAIN
                    }
                    Ok(Event::Told) => {
                        process::signal(pid, process::SIGTERM);
                        if events.recv_timeout(STOPPING).is_err() {
                            process::signal(pid, process::SIGKILL);
                            let _ = events.recv_timeout(STOPPING);
                        }
                        return Ok(());
                    }
                }
            }
            Err(e) => {
                say(root, &format!("could not start gasho-daemon: {e}"));
                AGAIN
            }
        };
        if !matches!(events.recv_timeout(again), Err(RecvTimeoutError::Timeout)) {
            return Ok(());
        }
    }
}

/// Starts gasho-daemon as `file` says: { "argv": [program, argument…], "cwd": folder } (service_json in gasho-daemon's
/// setup.rs).
fn start(file: &Path, root: &Path) -> io::Result<Child> {
    let text = std::fs::read_to_string(file)?;
    let wrong = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} does not say what to run", file.display()),
        )
    };
    let v: serde_json::Value = serde_json::from_str(&text).map_err(|_| wrong())?;
    let argv: Vec<&str> = v["argv"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| a.as_str())
        .collect();
    let (program, args) = argv.split_first().ok_or_else(wrong)?;
    let log = log_of(root)?;
    let mut c = Command::new(program);
    c.args(args)
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        // self_update::run_as_service tells by it that it is the service.
        .env("GASHO_DAEMON_SERVICE", std::process::id().to_string())
        .env("PATH", path_with(Path::new(program).parent()))
        .creation_flags(CREATE_NO_WINDOW);
    if let Some(cwd) = v["cwd"].as_str() {
        c.current_dir(cwd);
    }
    c.spawn()
}

/// The PATH with gasho-daemon's folder on it: the sessions call it by its name, and the PATH this process got may be
/// from before it was installed.
fn path_with(folder: Option<&Path>) -> OsString {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let Some(folder) = folder else { return path };
    let mut all: Vec<PathBuf> = std::env::split_paths(&path).collect();
    if !all.iter().any(|d| d == folder) {
        all.push(folder.into());
    }
    std::env::join_paths(all).unwrap_or(path)
}

fn log_of(root: &Path) -> io::Result<File> {
    let file = root.join("gasho-daemon.log");
    if std::fs::metadata(&file).is_ok_and(|m| m.len() > LOG_SIZE) {
        // What still writes to it (a session's terminal) goes on in the file put aside.
        let _ = std::fs::rename(&file, root.join("gasho-daemon.log.1"));
    }
    OpenOptions::new().append(true).create(true).open(file)
}

fn say(root: &Path, line: &str) {
    if let Ok(mut f) = log_of(root) {
        let _ = writeln!(f, "{line}");
    }
}
