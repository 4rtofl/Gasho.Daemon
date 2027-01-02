// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The log of Gasho's programs (4rtofl/Gasho.Epic#2232): gasho-daemon, gasho-senju and Gasho.GPUI write it with this
//! crate, and gasho-hub (Go) and Gasho.iOS (Swift) write files of the same form. docs/logs.md says the form, where the
//! files are and what is never written.
//!
//! - A folder holds segments, `<YYYYMMDD>-<number>.jsonl`, each written by one process, which keeps it locked. A segment
//!   is never renamed: compressed, it only gains `.gz`. So nothing is renamed under who writes or reads.
//! - A line is written at once, by the thread that logs it: there is nothing left to write when the process ends or
//!   panics.
//! - Another thread only compresses what nothing writes any more, and removes what is old. It starts no process.
//! - What others ask to read (`Pages`) is read in one more thread, a page at a time, so that the program does not wait for
//!   it.
//! - Whatever fails, nothing here panics: a line that cannot be written is dropped and counted. What another process may
//!   keep is waited for a second at most, once in 30.
//! - A panic waits for nothing, and a child that was forked neither: its copy of the log does nothing.
//!
//! On wasm32 there are no files: only `Level`, `Line`, `line_text`, `Redactor` and `without_quoted` are built. And only
//! where a person has a terminal (Linux, macOS, Windows), `logs_command`.
#![deny(unsafe_code)]

#[cfg(not(target_family = "wasm"))]
mod folder;
mod line;
#[cfg(not(target_family = "wasm"))]
mod lock;
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
mod logs;
#[cfg(not(target_family = "wasm"))]
mod pages;
#[cfg(not(target_family = "wasm"))]
mod panic;
#[cfg(not(target_family = "wasm"))]
mod paths;
mod quoted;
#[cfg(all(test, not(target_family = "wasm")))]
mod races;
#[cfg(not(target_family = "wasm"))]
mod read;
mod redact;
#[cfg(not(target_family = "wasm"))]
mod segment;
#[cfg(not(target_family = "wasm"))]
mod step;
#[cfg(not(target_family = "wasm"))]
mod sweep;
mod time;
#[cfg(not(target_family = "wasm"))]
mod write;

pub use line::{Level, Line, line_text};
pub use quoted::without_quoted;
pub use redact::Redactor;

#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
pub use logs::{LOGS_ARGS, logs_command};

#[cfg(not(target_family = "wasm"))]
pub use self::{
    pages::Pages,
    panic::install_panic_hook,
    paths::{default_dir, stdout_is_file},
    read::{Cursor, NotACursor, Page, Query, Reader},
    sweep::SweepReport,
    time::{Clock, SystemClock},
    write::{Limits, Log, Mirror, Options, Sweep, global, set_global},
};
