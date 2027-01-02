// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// A command run in a pseudo-terminal of its own, for a CLI that asks the person something only on a terminal (Claude
// Code's `claude auth login`, which waits for the code its page shows). What it writes is kept, at most MAX_OUTPUT.
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

use std::fs::File;
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::Notify;

#[cfg(unix)]
use unix::{Started, Terminal};
#[cfg(windows)]
use windows::{Started, Terminal};

const MAX_OUTPUT: usize = 256 * 1024;

#[derive(Default)]
struct Shared {
    output: Vec<u8>,
    /// Its exit code (-1 when a signal ended it), once it ended.
    exited: Option<i32>,
}

pub struct PtyChild {
    terminal: Terminal,
    input: Mutex<File>,
    shared: Arc<Mutex<Shared>>,
    notify: Arc<Notify>,
}

impl PtyChild {
    /// Starts `file args…` with `env` alone, in a session of its own whose terminal is a new pseudo-terminal, wide
    /// enough for a long URL to stay on one line.
    pub fn spawn(file: &str, args: &[String], env: &[(String, String)]) -> std::io::Result<PtyChild> {
        let Started {
            terminal,
            input,
            mut output,
            child,
        } = Terminal::start(file, args, env, (50, 1000))?;
        let shared = Arc::new(Mutex::new(Shared::default()));
        let notify = Arc::new(Notify::new());
        {
            let (shared, notify) = (shared.clone(), notify.clone());
            std::thread::spawn(move || {
                let mut buf = [0u8; 4096];
                // It ends with EIO once no process has the terminal open.
                while let Ok(n) = output.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    let mut s = shared.lock().unwrap();
                    if s.output.len() < MAX_OUTPUT {
                        s.output.extend_from_slice(&buf[..n]);
                    }
                    drop(s);
                    notify.notify_waiters();
                }
            });
        }
        {
            let (shared, notify) = (shared.clone(), notify.clone());
            std::thread::spawn(move || {
                let code = child.wait();
                shared.lock().unwrap().exited = Some(code);
                notify.notify_waiters();
            });
        }
        Ok(PtyChild {
            terminal,
            input: Mutex::new(input),
            shared,
            notify,
        })
    }

    /// What it wrote so far.
    pub fn output(&self) -> String {
        String::from_utf8_lossy(&self.shared.lock().unwrap().output).into_owned()
    }

    /// Its exit code, once it ended.
    pub fn exited(&self) -> Option<i32> {
        self.shared.lock().unwrap().exited
    }

    /// Waits until it writes or ends, or for a little while.
    pub async fn wait_output(&self) {
        let _ = tokio::time::timeout(Duration::from_millis(100), self.notify.notified()).await;
    }

    /// Types `bytes` into its terminal.
    pub fn write(&self, bytes: &[u8]) -> std::io::Result<()> {
        if self.exited().is_some() {
            return Err(std::io::ErrorKind::BrokenPipe.into());
        }
        let mut m = self.input.lock().unwrap();
        m.write_all(bytes)?;
        m.flush()
    }

    /// Stops it and what it started (its session's group).
    pub fn kill(&self) {
        if self.exited().is_none() {
            self.terminal.kill();
        }
    }
}

impl Drop for PtyChild {
    fn drop(&mut self) {
        self.kill();
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::util::{Run, SAY_HELD, run, test_is_alone};

    /// What the script of `login` printed, up to its end.
    async fn said_by(login: &PtyChild) -> String {
        let end = std::time::Instant::now() + Duration::from_secs(20);
        while !login.output().contains("end\r\n") {
            assert!(std::time::Instant::now() < end, "it said only {:?}", login.output());
            login.wait_output().await;
        }
        let said = login.output().replace("\r\n", "\n");
        said.strip_suffix("end\n").unwrap().to_string()
    }

    fn login(script: &str) -> PtyChild {
        let script = format!("{script}; echo end; exec /bin/sleep 60");
        PtyChild::spawn("/bin/sh", &["-c".into(), script], &[]).unwrap()
    }

    // 4rtofl/Gasho.Epic#1682: what gasho-daemon started while a person logged in had the login's terminal too.
    #[test]
    fn no_process_has_a_logins_terminal_besides_the_login_as_its_stdin_stdout_and_stderr() {
        if !test_is_alone(
            module_path!(),
            "no_process_has_a_logins_terminal_besides_the_login_as_its_stdin_stdout_and_stderr",
        ) {
            return;
        }
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let held = async || run("/bin/sh", &["-c", SAY_HELD], &Run::default()).await.unwrap();
            // What the one that started the tests left open to them.
            let before = held().await;
            let login = login(SAY_HELD);
            assert_eq!(said_by(&login).await, before, "the login's own process");
            assert_eq!(
                held().await,
                before,
                "another process, while the login's terminal is open"
            );
        });
    }

    #[tokio::test]
    async fn a_login_has_its_terminal_as_the_controlling_one_wide_enough_for_a_long_url() {
        let login = login("/bin/stty size </dev/tty; [ -t 0 ] && [ -t 1 ] && [ -t 2 ] && echo all");
        assert_eq!(said_by(&login).await, "50 1000\nall\n");
    }
}
