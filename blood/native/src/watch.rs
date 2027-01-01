// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! macOS only: what Linux reads with inotify and sysinfo from /proc (blood/src), the Rust version has from the crate
//! `notify` and from sysctl.

/// Watches a folder (not its subfolders) and writes a byte per event into a pipe: 'c' made, 'r' removed, 'w' closed
/// after writing, 'a' another access, 'x' events may have been missed or an error, 'm' anything else. Gives the
/// reading end, which does not block, or -1. Elsewhere -1: Blood reads inotify itself.
///
/// # Safety
/// `p` readable for `n`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_watch(p: *const u8, n: usize) -> i64 {
    #[cfg(target_os = "macos")]
    {
        mac::watch(unsafe { crate::text(p, n) })
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (p, n);
        -1
    }
}

/// hw.memsize on macOS; 0 elsewhere or when it cannot be read.
#[unsafe(no_mangle)]
pub extern "C" fn gn_memsize() -> i64 {
    #[cfg(target_os = "macos")]
    {
        let mut size: u64 = 0;
        let mut len = std::mem::size_of::<u64>();
        // SAFETY: sysctlbyname writes at most `len` bytes into `size`.
        let ok = unsafe {
            libc::sysctlbyname(c"hw.memsize".as_ptr(), (&mut size as *mut u64).cast(), &mut len, std::ptr::null_mut(), 0)
        };
        if ok == 0 { size as i64 } else { 0 }
    }
    #[cfg(not(target_os = "macos"))]
    {
        0
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use notify::event::{AccessKind, AccessMode};
    use notify::{EventKind, RecursiveMode, Watcher};
    use std::sync::Mutex;

    /// The watchers live as long as the process.
    static WATCHERS: Mutex<Vec<notify::RecommendedWatcher>> = Mutex::new(Vec::new());

    pub fn watch(path: &str) -> i64 {
        let mut fds = [0i32; 2];
        // SAFETY: pipe writes two descriptors; fcntl on them.
        unsafe {
            if libc::pipe(fds.as_mut_ptr()) != 0 {
                return -1;
            }
            for fd in fds {
                libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
                libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK);
            }
        }
        let write = fds[1];
        let watcher = notify::recommended_watcher(move |e: notify::Result<notify::Event>| {
            let byte = match e {
                Ok(e) if e.need_rescan() => b'x',
                Ok(e) => match e.kind {
                    EventKind::Create(_) => b'c',
                    EventKind::Remove(_) => b'r',
                    EventKind::Access(AccessKind::Close(AccessMode::Write)) => b'w',
                    EventKind::Access(_) => b'a',
                    _ => b'm',
                },
                Err(_) => b'x',
            };
            // A full pipe has events waiting already.
            // SAFETY: one byte from a local.
            unsafe { libc::write(write, (&byte as *const u8).cast(), 1) };
        });
        let started = watcher.and_then(|mut w| {
            w.watch(std::path::Path::new(path), RecursiveMode::NonRecursive)?;
            Ok(w)
        });
        match started {
            Ok(w) => {
                WATCHERS.lock().unwrap_or_else(|e| e.into_inner()).push(w);
                fds[0] as i64
            }
            Err(_) => {
                // SAFETY: the descriptors just made.
                unsafe {
                    libc::close(fds[0]);
                    libc::close(fds[1]);
                }
                -1
            }
        }
    }
}
