// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use std::ffi::OsStr;
use std::fs::File;
use std::sync::Arc;

use gasho_os::pty::Pty;

/// A command in a pseudoconsole, with all it starts.
pub struct Terminal(Arc<Pty>);

pub struct Started {
    pub terminal: Terminal,
    /// What is typed into it.
    pub input: File,
    /// What it writes, to its end.
    pub output: File,
    pub child: Running,
}

pub struct Running(Arc<Pty>);

impl Running {
    /// Waits until it ended: its exit code.
    pub fn wait(self) -> i32 {
        let code = self.0.wait();
        // Its output ends with the pseudoconsole.
        self.0.close();
        code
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
        let path = env.iter().find(|(k, _)| k.eq_ignore_ascii_case("PATH"));
        let program = gasho_os::process::find_program(file, path.map(|(_, v)| OsStr::new(v)))
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, format!("{file} is not there")))?;
        let pty = Arc::new(Pty::spawn(&program, args, &crate::util::home_dir(), env, cols, rows)?);
        Ok(Started {
            input: pty.input()?,
            output: pty.output()?,
            child: Running(pty.clone()),
            terminal: Terminal(pty),
        })
    }

    /// Stops it and what it started.
    pub fn kill(&self) {
        self.0.kill();
    }
}
