// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The lock a process keeps on the segment it writes, and on the gates (segment.rs). It ends when the file is closed by all
// who have it, and so with the process, however that ends. Nothing here ends it before: who still has the file, as a
// panic that is about to write to it, would write to what another takes for left. On Unix it is flock's: a program that is
// started does not get it (std opens every file close-on-exec), but the child has it until it runs that program.
// On Windows a lock keeps others from reading what it covers, so it covers one byte far past any segment's end.
use std::fs::File;
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

/// What came of trying to lock a file.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Locked {
    Yes,
    /// Another log has it, of this process or of another.
    Busy,
    /// There are no locks there, as on some network file systems.
    Unsupported,
}

/// `try_lock`, or what a test has in its place. Err: it cannot be told, which another time may be otherwise.
pub(crate) type TryLock = fn(&File) -> io::Result<Locked>;

/// How long a gate is waited for, which others have locked only for moments.
const WAIT: Duration = Duration::from_secs(1);

/// Locks a gate, or goes on without where there are no locks. `TimedOut` after a second.
pub(crate) fn wait(gate: &File, try_lock: TryLock) -> io::Result<()> {
    let until = Instant::now() + WAIT;
    while try_lock(gate)? == Locked::Busy {
        if Instant::now() >= until {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "another process has the gate of the folder locked",
            ));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Ok(())
}

#[cfg(not(windows))]
mod os {
    use super::*;
    use std::fs::TryLockError;

    /// What flock says where there are no locks: ENOLCK (NFS without its lock service), ENOSYS and EOPNOTSUPP.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    const NO_LOCKS: &[i32] = &[37, 38, 95];
    /// The same, and ENOTSUP.
    #[cfg(target_vendor = "apple")]
    const NO_LOCKS: &[i32] = &[77, 78, 102, 45];
    #[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
    const NO_LOCKS: &[i32] = &[];

    pub(crate) fn has_no_locks(e: &io::Error) -> bool {
        e.kind() == io::ErrorKind::Unsupported || e.raw_os_error().is_some_and(|n| NO_LOCKS.contains(&n))
    }

    pub(crate) fn try_lock(file: &File) -> io::Result<Locked> {
        match file.try_lock() {
            Ok(()) => Ok(Locked::Yes),
            Err(TryLockError::WouldBlock) => Ok(Locked::Busy),
            Err(TryLockError::Error(e)) if has_no_locks(&e) => Ok(Locked::Unsupported),
            Err(TryLockError::Error(e)) => Err(e),
        }
    }

    #[cfg(unix)]
    pub(crate) fn is_at(file: &File, path: &Path) -> io::Result<bool> {
        use std::os::unix::fs::MetadataExt;
        let id = |m: std::fs::Metadata| (m.dev(), m.ino());
        match std::fs::metadata(path) {
            Ok(there) => Ok(id(there) == id(file.metadata()?)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    }

    #[cfg(not(unix))]
    pub(crate) fn is_at(_: &File, path: &Path) -> io::Result<bool> {
        path.try_exists()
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
    const ERROR_INVALID_FUNCTION: i32 = 1;
    const ERROR_NOT_SUPPORTED: i32 = 50;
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
        /// BY_HANDLE_FILE_INFORMATION is 13 DWORDs: of them, the 8th is the volume, the 12th and the 13th the file in it.
        fn GetFileInformationByHandle(file: *mut c_void, info: *mut [u32; 13]) -> i32;
    }

    pub(crate) fn has_no_locks(e: &io::Error) -> bool {
        matches!(e.raw_os_error(), Some(ERROR_INVALID_FUNCTION | ERROR_NOT_SUPPORTED))
    }

    pub(crate) fn try_lock(file: &File) -> io::Result<Locked> {
        let flags = LOCKFILE_FAIL_IMMEDIATELY | LOCKFILE_EXCLUSIVE_LOCK;
        // SAFETY: the handle is open while `file` is borrowed, and the OVERLAPPED outlives the call, which is done when
        // it returns: the file is not opened for overlapped I/O.
        if unsafe { LockFileEx(file.as_raw_handle(), flags, 0, 1, 0, &mut far()) } != 0 {
            return Ok(Locked::Yes);
        }
        let e = io::Error::last_os_error();
        match e.raw_os_error() {
            Some(ERROR_LOCK_VIOLATION | ERROR_IO_PENDING) => Ok(Locked::Busy),
            _ if has_no_locks(&e) => Ok(Locked::Unsupported),
            _ => Err(e),
        }
    }

    pub(crate) fn is_at(file: &File, path: &Path) -> io::Result<bool> {
        let id = |f: &File| {
            let mut info = [0; 13];
            // SAFETY: the handle is open while `f` is borrowed, and `info` is as large as what is written to it.
            if unsafe { GetFileInformationByHandle(f.as_raw_handle(), &mut info) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok((info[7], info[11], info[12]))
        };
        match File::open(path) {
            Ok(there) => Ok(id(&there)? == id(file)?),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    }
}

// Whether `path` is still that of `file`, which another process may have removed or replaced. Err: it cannot be told.
pub(crate) use os::is_at;
// Locks the file against every other `try_lock`, in this process too, until it is closed. Never waits.
pub(crate) use os::try_lock;

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    #[test]
    fn a_locked_file_is_busy_and_can_be_read_until_all_who_have_it_close_it() {
        let tmp = crate::step::tempdir();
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
        assert_eq!(try_lock(&a).unwrap(), Locked::Yes);
        assert_eq!(try_lock(&b).unwrap(), Locked::Busy);
        let same = wait(&b, try_lock).unwrap_err();
        assert_eq!(same.kind(), io::ErrorKind::TimedOut);
        a.write_all(b"held").unwrap();
        let mut held = String::new();
        b.read_to_string(&mut held).unwrap();
        assert_eq!(held, "held");
        let (a, other) = (std::sync::Arc::new(a), open());
        let also = a.clone();
        drop(a);
        assert_eq!(try_lock(&b).unwrap(), Locked::Busy);
        drop(also);
        assert_eq!(try_lock(&b).unwrap(), Locked::Yes);
        std::thread::scope(|s| {
            s.spawn(|| wait(&other, try_lock).unwrap());
            std::thread::sleep(Duration::from_millis(100));
            drop(b);
        });
    }

    #[test]
    fn only_what_says_that_there_are_no_locks_is_taken_for_that() {
        let of = |n: i32| os::has_no_locks(&io::Error::from_raw_os_error(n));
        // EIO, EINTR, EBADF, EMFILE and EACCES; on Windows, other errors of these numbers.
        for n in [5, 4, 9, 24, 13] {
            assert!(!of(n), "{n}");
        }
        #[cfg(any(target_os = "linux", target_vendor = "apple"))]
        {
            let n = if cfg!(target_os = "linux") { 37 } else { 77 };
            let e = io::Error::from_raw_os_error(n);
            assert!(of(n) && e.to_string().to_lowercase().contains("no locks"), "{e}");
        }
        #[cfg(windows)]
        assert!(of(50));
    }

    #[test]
    fn a_file_is_at_its_path_until_another_takes_its_place() {
        let tmp = crate::step::tempdir();
        let (path, other) = (tmp.path().join("x"), tmp.path().join("y"));
        let file = File::create(&path).unwrap();
        assert!(is_at(&file, &path).unwrap());
        assert!(!is_at(&file, &other).unwrap());
        File::create(&other).unwrap();
        assert!(!is_at(&file, &other).unwrap());
    }
}
