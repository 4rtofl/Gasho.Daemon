// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// How Claude Code's settings name the programs it runs for Gasho: the hooks' and the status line's. On macOS and Linux
// a shell runs both, and each is a line for it (unix.rs). On Windows, which shell runs them depends on what is
// installed there: the hooks are given as a program and its arguments, which Claude Code starts itself (windows.rs).
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
pub use unix::{hook, hook_or_denied, program_before, status_line};
#[cfg(windows)]
pub use windows::{hook, hook_or_denied, program_before, status_line};
