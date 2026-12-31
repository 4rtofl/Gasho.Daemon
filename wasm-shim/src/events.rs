// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The queue of events the host reads, and the one fd it waits on (eventfd on Linux, a pipe elsewhere). The fd is
// readable exactly while the queue is not empty.
use std::collections::VecDeque;
use std::os::fd::RawFd;
use std::sync::Mutex;

use serde_json::Value;

pub struct Events {
    queue: Mutex<VecDeque<Vec<u8>>>,
    read: RawFd,
    write: RawFd,
}

#[cfg(target_os = "linux")]
fn pair() -> std::io::Result<(RawFd, RawFd)> {
    // SAFETY: no pointers.
    let fd = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok((fd, fd))
}

#[cfg(not(target_os = "linux"))]
fn pair() -> std::io::Result<(RawFd, RawFd)> {
    let mut fds = [0; 2];
    // SAFETY: fds has room for the two.
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    for fd in fds {
        // SAFETY: the fd was just made.
        unsafe {
            libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK);
            libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
        }
    }
    Ok((fds[0], fds[1]))
}

impl Events {
    pub fn new() -> std::io::Result<Self> {
        let (read, write) = pair()?;
        Ok(Self {
            queue: Mutex::default(),
            read,
            write,
        })
    }

    pub fn fd(&self) -> RawFd {
        self.read
    }

    pub fn push(&self, event: Value) {
        let bytes = event.to_string().into_bytes();
        let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        q.push_back(bytes);
        if q.len() == 1 {
            let one = 1u64.to_ne_bytes();
            let n = if cfg!(target_os = "linux") { 8 } else { 1 };
            // SAFETY: `one` has at least n bytes. A full pipe already is readable.
            unsafe { libc::write(self.write, one.as_ptr().cast(), n) };
        }
    }

    pub fn pop(&self) -> Option<Vec<u8>> {
        let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        let e = q.pop_front();
        if q.is_empty() {
            let mut buf = [0u8; 8];
            // SAFETY: buf has 8 bytes; the fd does not block.
            unsafe { libc::read(self.read, buf.as_mut_ptr().cast(), 8) };
        }
        e
    }
}

impl Drop for Events {
    fn drop(&mut self) {
        // SAFETY: the fds are ours.
        unsafe {
            libc::close(self.read);
            if self.write != self.read {
                libc::close(self.write);
            }
        }
    }
}
