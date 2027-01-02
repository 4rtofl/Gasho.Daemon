// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Running gasho-daemon anew, to connect to the Gasho server that has taken over.
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;
#[cfg(unix)]
pub use unix::{exec, take_children, wait_for_children};
#[cfg(windows)]
pub use windows::{exec, take_children, wait_for_children};

/// How often it is looked at whether a child ended.
#[cfg(unix)]
const LOOK_EVERY: std::time::Duration = super::LOOK_EVERY;
