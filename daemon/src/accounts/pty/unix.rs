// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use std::ffi::{CStr, OsStr};
use std::fs::{File, OpenOptions};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;

/// A new pseudo-terminal of `rows` by `cols`: its master and its slave. Both are close-on-exec from the moment they are
/// open (std opens every file so), which openpty's are not: what another thread starts at any time does not get them
/// (4rtofl/Gasho.Epic#1682).
fn open_terminal(rows: u16, cols: u16) -> std::io::Result<(File, File)> {
    // Without O_NOCTTY, a daemon with no terminal could get this one as its own.
    let open = |file: &OsStr| {
        OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOCTTY)
            .open(file)
    };
    let master = open(OsStr::new("/dev/ptmx"))?;
    let fd = master.as_raw_fd();
    // SAFETY: fd is an open master.
    if unsafe { libc::grantpt(fd) != 0 || libc::unlockpt(fd) != 0 } {
        return Err(std::io::Error::last_os_error());
    }
    let slave = {
        // ptsname's answer is in a buffer that its next call writes over.
        static NAMING: Mutex<()> = Mutex::new(());
        let _naming = NAMING.lock().unwrap();
        // SAFETY: fd is an open master, and the name is read before another call.
        let name = unsafe {
            let name = libc::ptsname(fd);
            if name.is_null() {
                return Err(std::io::Error::last_os_error());
            }
            CStr::from_ptr(name).to_owned()
        };
        open(OsStr::from_bytes(name.as_bytes()))?
    };
    let size = libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: size is a valid winsize.
    if unsafe { libc::ioctl(slave.as_raw_fd(), libc::TIOCSWINSZ as _, &size) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok((master, slave))
}

/// A command in a session of its own.
pub struct Terminal {
    pid: i32,
}

pub struct Started {
    pub terminal: Terminal,
    /// What is typed into it.
    pub input: File,
    /// What it writes, to its end.
    pub output: File,
    pub child: Running,
}

pub struct Running(Child);

impl Running {
    /// Waits until it ended: its exit code, -1 when a signal ended it.
    pub fn wait(mut self) -> i32 {
        self.0.wait().ok().and_then(|s| s.code()).unwrap_or(-1)
    }
}

impl Terminal {
    /// Starts `file args…` with `env` alone, in a terminal of `rows` by `cols`.
    pub fn start(
        file: &str,
        args: &[String],
        env: &[(String, String)],
        (rows, cols): (u16, u16),
    ) -> std::io::Result<Started> {
        let (master, slave) = open_terminal(rows, cols)?;
        let mut c = Command::new(file);
        c.args(args)
            .env_clear()
            .envs(env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::from(slave.try_clone()?))
            .stdout(Stdio::from(slave.try_clone()?))
            .stderr(Stdio::from(slave));
        // SAFETY: setsid and ioctl are async-signal-safe; the terminal becomes the new session's.
        unsafe {
            c.pre_exec(|| {
                if libc::setsid() < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = c.spawn()?;
        let pid = child.id() as i32;
        Ok(Started {
            terminal: Terminal { pid },
            output: master.try_clone()?,
            input: master,
            child: Running(child),
        })
    }

    /// Stops it and what it started (its session's group).
    pub fn kill(&self) {
        gasho_os::process::signal_group(self.pid, gasho_os::process::SIGTERM);
    }
}
