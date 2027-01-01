// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The program in a terminal of its own: a pseudo-terminal (unix.rs), or ConPTY (windows.rs). Both give `spawn`, and what
// it gives the same methods.
#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::{Spawned, spawn};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::{Spawned, spawn};

pub struct Program<'a> {
    pub file: &'a str,
    pub args: &'a [String],
    pub cwd: &'a str,
    pub env: &'a [(String, String)],
    pub cols: u16,
    pub rows: u16,
}

/// How a program ended: by itself, or by a signal (0 for none).
#[derive(Clone, Copy)]
pub struct Exit {
    pub code: i32,
    pub signal: i32,
}
