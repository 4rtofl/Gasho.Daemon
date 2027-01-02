// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What errno says on the other systems, for what Windows says with numbers of its own. The numbers are Linux's: nothing
// but this crate's names compares them.
use windows_sys::Win32::Foundation as win;

pub const EPERM: i32 = 1;
pub const ENOENT: i32 = 2;
pub const E2BIG: i32 = 7;
pub const ENOEXEC: i32 = 8;
pub const EAGAIN: i32 = 11;
pub const ENOMEM: i32 = 12;
pub const EACCES: i32 = 13;
pub const ENOTDIR: i32 = 20;
pub const EISDIR: i32 = 21;
pub const ENOSPC: i32 = 28;
pub const EROFS: i32 = 30;
pub const ELOOP: i32 = 40;
pub const EDQUOT: i32 = 122;

/// The errno of an error of the system.
pub fn of(e: &std::io::Error) -> Option<i32> {
    Some(match u32::try_from(e.raw_os_error()?).ok()? {
        win::ERROR_FILE_NOT_FOUND
        | win::ERROR_PATH_NOT_FOUND
        | win::ERROR_INVALID_NAME
        | win::ERROR_BAD_NETPATH
        | win::ERROR_INVALID_DRIVE => ENOENT,
        // Also what opening a folder as a file says: the callers look whether it is one.
        win::ERROR_ACCESS_DENIED | win::ERROR_SHARING_VIOLATION | win::ERROR_LOCK_VIOLATION => EACCES,
        win::ERROR_PRIVILEGE_NOT_HELD => EPERM,
        win::ERROR_DIRECTORY => ENOTDIR,
        win::ERROR_BAD_EXE_FORMAT | win::ERROR_EXE_MACHINE_TYPE_MISMATCH => ENOEXEC,
        win::ERROR_FILENAME_EXCED_RANGE => E2BIG,
        win::ERROR_NOT_ENOUGH_MEMORY | win::ERROR_OUTOFMEMORY => ENOMEM,
        win::ERROR_WRITE_PROTECT => EROFS,
        win::ERROR_DISK_FULL | win::ERROR_HANDLE_DISK_FULL => ENOSPC,
        win::ERROR_DISK_QUOTA_EXCEEDED => EDQUOT,
        win::ERROR_CANT_RESOLVE_FILENAME => ELOOP,
        _ => return None,
    })
}
