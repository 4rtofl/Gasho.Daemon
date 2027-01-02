// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

pub mod errno;
pub mod fs;
pub mod ipc;
pub mod machine;
pub mod process;
pub mod pty;
pub mod random;
pub mod registry;
pub mod security;
pub mod time;
pub mod tty;
#[cfg(feature = "tokio")]
pub mod unix_socket;

use std::ffi::OsStr;
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::{FromRawHandle, OwnedHandle};

use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};

/// `s` as the system takes a text: UTF-16, with a 0 at its end.
fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain([0]).collect()
}

/// A text of the system up to its 0.
fn text_of(w: &[u16]) -> String {
    let end = w.iter().position(|c| *c == 0).unwrap_or(w.len());
    std::ffi::OsString::from_wide(&w[..end]).to_string_lossy().into_owned()
}

/// A handle the system just gave, or why it gave none.
fn owned(handle: HANDLE) -> io::Result<OwnedHandle> {
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a handle the system just gave to the caller, who has it from nowhere else.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

/// Whether a call of the system that answers with a BOOL did what it was asked.
fn done(ok: windows_sys::core::BOOL) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
