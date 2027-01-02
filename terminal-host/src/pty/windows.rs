// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The program in a terminal of ConPTY (gasho_os::pty), with the same TERM and PWD in its environment as on the other
// systems.
use std::fs::File;
use std::io;
use std::path::Path;

use gasho_os::process::find_program;
use gasho_os::pty::Pty;

use super::{Exit, Program};

pub struct Spawned(Pty);

impl Spawned {
    pub fn pid(&self) -> i64 {
        self.0.pid.into()
    }

    /// What is typed into the program goes here.
    pub fn input(&self) -> io::Result<File> {
        self.0.input()
    }

    /// What the program draws comes from here.
    pub fn output(&self) -> io::Result<File> {
        self.0.output()
    }

    pub fn resize(&self, cols: u16, rows: u16) {
        self.0.resize(cols, rows);
    }

    /// Waits for the program's end. Its terminal closes then, as it does on the other systems when the first process of
    /// its session ends: what the program drew last is read before the end of its output.
    pub fn wait(&self) -> Exit {
        let code = self.0.wait();
        self.0.close();
        Exit { code, signal: 0 }
    }

    /// Tells the program that its terminal goes.
    pub fn hang_up(&self) {
        self.0.close();
    }

    /// Ends the program, and everything it started.
    pub fn kill(&self) {
        self.0.kill();
    }
}

/// Starts the program in a new terminal.
pub fn spawn(p: &Program) -> io::Result<Spawned> {
    let mut env: Vec<(String, String)> = p
        .env
        .iter()
        .filter(|(k, _)| k != "PWD" && k != "TERM")
        .cloned()
        .collect();
    env.push(("PWD".into(), p.cwd.into()));
    env.push(("TERM".into(), "xterm-256color".into()));
    let path = env
        .iter()
        .rev()
        .find(|(k, _)| k.eq_ignore_ascii_case("PATH"))
        .map(|(_, v)| v.as_ref());
    let file = find_program(p.file, path).ok_or(io::ErrorKind::NotFound)?;
    Pty::spawn(&file, p.args, Path::new(p.cwd), &env, p.cols, p.rows).map(Spawned)
}
