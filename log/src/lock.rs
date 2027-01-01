// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The lock a process keeps on the segment it writes, and on the gate of the sweep. It ends with the process, however
// that ends. On Unix it is flock's: a program that is started does not get it (std opens every file close-on-exec).
// On Windows a lock keeps others from reading what it covers, so it covers one byte far past any segment's end.
use std::fs::File;
use std::path::Path;

/// What came of trying to lock a file.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Locked {
    Yes,
    /// Another log has it, of this process or of another.
    Busy,
    /// There are no locks there, as on some network file systems.
    Unsupported,
}

/// `try_lock`, or what a test has in its place.
pub(crate) type TryLock = fn(&File) -> Locked;

#[cfg(not(windows))]
mod os {
    use super::*;
    use std::fs::TryLockError;

    pub(crate) fn try_lock(file: &File) -> Locked {
        match file.try_lock() {
            Ok(()) => Locked::Yes,
            Err(TryLockError::WouldBlock) => Locked::Busy,
            Err(TryLockError::Error(_)) => Locked::Unsupported,
        }
    }

    pub(crate) fn unlock(file: &File) {
        let _ = file.unlock();
    }

    #[cfg(unix)]
    pub(crate) fn is_at(file: &File, path: &Path) -> bool {
        use std::os::unix::fs::MetadataExt;
        let id = |m: std::fs::Metadata| (m.dev(), m.ino());
        let there = std::fs::metadata(path).ok().map(id);
        there.is_some() && there == file.metadata().ok().map(id)
    }

    #[cfg(not(unix))]
    pub(crate) fn is_at(_: &File, path: &Path) -> bool {
        path.exists()
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod os {
    use super::*;
    use std::ffi::c_void;
    use std::os::windows::io::AsRawHandle;

    const LOCKFILE_FAIL_IMMEDIATELY: u32 = 1;
    const LOCKFILE_EXCLUSIVE_LOCK: u32 = 2;
    const ERROR_LOCK_VIOLATION: i32 = 33;
    const ERROR_IO_PENDING: i32 = 997;

    /// OVERLAPPED: of a file that is not opened for overlapped I/O, only where the lock starts counts.
    #[repr(C)]
    struct Overlapped {
        internal: usize,
        internal_high: usize,
        offset: u32,
        offset_high: u32,
        event: *mut c_void,
    }

    /// The byte at 2^62.
    fn far() -> Overlapped {
        Overlapped {
            internal: 0,
            internal_high: 0,
            offset: 0,
            offset_high: 1 << 30,
            event: std::ptr::null_mut(),
        }
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LockFileEx(
            file: *mut c_void,
            flags: u32,
            reserved: u32,
            bytes_low: u32,
            bytes_high: u32,
            at: *mut Overlapped,
        ) -> i32;
        fn UnlockFileEx(file: *mut c_void, reserved: u32, bytes_low: u32, bytes_high: u32, at: *mut Overlapped) -> i32;
        /// BY_HANDLE_FILE_INFORMATION is 13 DWORDs: of them, the 8th is the volume, the 12th and the 13th the file in it.
        fn GetFileInformationByHandle(file: *mut c_void, info: *mut [u32; 13]) -> i32;
    }

    pub(crate) fn try_lock(file: &File) -> Locked {
        let flags = LOCKFILE_FAIL_IMMEDIATELY | LOCKFILE_EXCLUSIVE_LOCK;
        // SAFETY: the handle is open while `file` is borrowed, and the OVERLAPPED outlives the call, which is done when
        // it returns: the file is not opened for overlapped I/O.
        if unsafe { LockFileEx(file.as_raw_handle(), flags, 0, 1, 0, &mut far()) } != 0 {
            return Locked::Yes;
        }
        match std::io::Error::last_os_error().raw_os_error() {
            Some(ERROR_LOCK_VIOLATION | ERROR_IO_PENDING) => Locked::Busy,
            _ => Locked::Unsupported,
        }
    }

    pub(crate) fn unlock(file: &File) {
        // SAFETY: as in try_lock.
        unsafe { UnlockFileEx(file.as_raw_handle(), 0, 1, 0, &mut far()) };
    }

    pub(crate) fn is_at(file: &File, path: &Path) -> bool {
        let id = |f: &File| {
            let mut info = [0; 13];
            // SAFETY: the handle is open while `f` is borrowed, and `info` is as large as what is written to it.
            let ok = unsafe { GetFileInformationByHandle(f.as_raw_handle(), &mut info) } != 0;
            ok.then_some((info[7], info[11], info[12]))
        };
        let there = File::open(path).ok().and_then(|f| id(&f));
        there.is_some() && there == id(file)
    }
}

// Whether `path` is still that of `file`, which another process may have removed or replaced.
pub(crate) use os::is_at;
// Locks the file against every other `try_lock`, in this process too, until it is closed or unlocked. Never waits.
pub(crate) use os::try_lock;
// Ends the lock at once, even while a program that is being started still has the file open.
pub(crate) use os::unlock;

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    #[test]
    fn a_locked_file_is_busy_and_can_be_read_until_it_is_unlocked() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("x");
        let open = || {
            File::options()
                .read(true)
                .append(true)
                .create(true)
                .open(&path)
                .unwrap()
        };
        let (mut a, mut b) = (open(), open());
        assert_eq!(try_lock(&a), Locked::Yes);
        assert_eq!(try_lock(&b), Locked::Busy);
        a.write_all(b"held").unwrap();
        let mut held = String::new();
        b.read_to_string(&mut held).unwrap();
        assert_eq!(held, "held");
        unlock(&a);
        assert_eq!(try_lock(&b), Locked::Yes);
        drop(b);
        assert_eq!(try_lock(&a), Locked::Yes);
    }

    #[test]
    fn a_file_is_at_its_path_until_another_takes_its_place() {
        let tmp = tempfile::tempdir().unwrap();
        let (path, other) = (tmp.path().join("x"), tmp.path().join("y"));
        let file = File::create(&path).unwrap();
        assert!(is_at(&file, &path));
        assert!(!is_at(&file, &other));
        File::create(&other).unwrap();
        assert!(!is_at(&file, &other));
    }
}
