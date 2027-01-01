// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What gasho-daemon, gasho-terminal-host and gasho-plugin-host ask of the operating system (4rtofl/Gasho.Daemon#640):
// one face, with a file for each system behind it. unix/ is what macOS and Linux have done all along, and mostly only
// names it; windows/ does the same on Windows. docs/windows.md says how each thing is made there.
//
// gasho-terminal-host and the relays of agents outlive the gasho-daemon that started them, so what is said here between
// processes (the file that stands for a socket on Windows, ipc.rs) is a protocol: the next version must read it.

#[cfg(unix)]
#[path = "unix/mod.rs"]
mod sys;
#[cfg(windows)]
#[path = "windows/mod.rs"]
mod sys;

/// The errors of the system by the names of errno, which the messages for the person are chosen by.
pub use sys::errno;
/// Files and folders only their user may open, links of folders, programs.
pub use sys::fs;
/// Connections between processes of the same user, by a file's path: a Unix socket, or a named pipe.
pub use sys::ipc;
/// Who runs this, and on what.
pub use sys::machine;
/// Processes: their groups, their ends, those that outlive this one.
pub use sys::process;
/// Random bytes nobody can guess.
pub use sys::random;
/// The local time.
pub use sys::time;
/// The terminal this program runs in.
pub use sys::tty;
/// A Unix socket, on Windows too: Codex's app-server listens on one there.
#[cfg(feature = "tokio")]
pub use sys::unix_socket;

/// A program in a terminal of its own (ConPTY). unix/ has none: the two that need one there differ in how they start it.
#[cfg(windows)]
pub use sys::pty;
/// The settings of the user in Windows' registry: what starts with the sign-in, the PATH.
#[cfg(windows)]
pub use sys::registry;

#[cfg(test)]
mod tests;
