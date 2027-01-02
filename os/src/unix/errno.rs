// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

pub use libc::{E2BIG, EACCES, EAGAIN, EDQUOT, EISDIR, ELOOP, ENOENT, ENOEXEC, ENOMEM, ENOSPC, ENOTDIR, EPERM, EROFS};

/// The errno of an error of the system.
pub fn of(e: &std::io::Error) -> Option<i32> {
    e.raw_os_error()
}
