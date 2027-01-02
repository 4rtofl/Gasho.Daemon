// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use std::os::fd::FromRawFd;

use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};

/// Fails, saying why, unless fd 3 is a Unix stream socket, as gasho-hub gives it: before anything is made or written
/// there (another fd 3, a file or a pipe of what started this process, is not written to).
pub fn check() -> Result<(), String> {
    const STARTED: &str = "gasho-hub starts gasho-plugin-host with its Unix socket at fd 3";
    // SAFETY: fstat only fills the struct it is given.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(3, &mut st) } != 0 {
        let e = std::io::Error::last_os_error();
        return Err(format!("fd 3 is not open ({e}): {STARTED}"));
    }
    let socket = st.st_mode & libc::S_IFMT == libc::S_IFSOCK;
    // SAFETY: getsockname and getsockopt only fill what they are given, within the lengths given.
    let unix_stream = socket
        && unsafe {
            let mut addr: libc::sockaddr_storage = std::mem::zeroed();
            let mut len = std::mem::size_of::<libc::sockaddr_storage>() as libc::socklen_t;
            let mut kind: libc::c_int = 0;
            let mut kind_len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
            libc::getsockname(3, (&raw mut addr).cast(), &mut len) == 0
                && i32::from(addr.ss_family) == libc::AF_UNIX
                && libc::getsockopt(
                    3,
                    libc::SOL_SOCKET,
                    libc::SO_TYPE,
                    (&raw mut kind).cast(),
                    &mut kind_len,
                ) == 0
                && kind == libc::SOCK_STREAM
        };
    if !unix_stream {
        return Err(format!("fd 3 is not a Unix socket: {STARTED}"));
    }
    Ok(())
}

/// What gasho-hub says, and where it is answered.
pub fn open() -> Result<(OwnedReadHalf, OwnedWriteHalf), String> {
    // SAFETY: fd 3 is the socket gasho-hub gave this process (check said so); nothing else here owns it.
    let socket = unsafe { std::os::unix::net::UnixStream::from_raw_fd(3) };
    socket
        .set_nonblocking(true)
        .map_err(|e| format!("fd 3 is not the socket of gasho-hub: {e}"))?;
    let socket = tokio::net::UnixStream::from_std(socket).map_err(|e| format!("fd 3: {e}"))?;
    Ok(socket.into_split())
}
