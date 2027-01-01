// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What gasho-plugin-host and gasho-hub talk over: the Unix socket at fd 3 on macOS and Linux (unix.rs). Windows has no
// file descriptors to hand a program but its own three, and there they are the standard input and output (windows.rs).
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
pub use unix::{check, open};
#[cfg(windows)]
pub use windows::{check, open};
