// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// A Unix socket (AF_UNIX), which Windows has since Windows 10 1803: Codex's app-server listens on one on Windows too, so
// gasho-daemon speaks to it over one. Nothing of Gasho's own does (ipc.rs). tokio and std have none on Windows: the
// socket is made here, and then is a stream of bytes as a TCP connection's is, which tokio's TcpStream reads and writes.
// What of it asks for an address fails.
use std::io;
use std::mem::ManuallyDrop;
use std::os::windows::io::{AsRawSocket, FromRawSocket, OwnedSocket};
use std::path::Path;
use std::pin::Pin;
use std::sync::Once;
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio::sync::{Mutex, mpsc};
use windows_sys::Win32::Networking::WinSock::{
    AF_UNIX, INVALID_SOCKET, SOCK_STREAM, SOCKADDR_UN, SOCKET, WSA_FLAG_NO_HANDLE_INHERIT, WSA_FLAG_OVERLAPPED,
    WSAGetLastError, WSASocketW, WSAStartup, accept, bind, connect, listen,
};

fn last() -> io::Error {
    // SAFETY: only answers.
    io::Error::from_raw_os_error(unsafe { WSAGetLastError() })
}

fn owned(s: SOCKET) -> io::Result<OwnedSocket> {
    if s == INVALID_SOCKET {
        return Err(last());
    }
    // SAFETY: a socket the system just gave.
    Ok(unsafe { OwnedSocket::from_raw_socket(s as u64) })
}

fn new_socket() -> io::Result<OwnedSocket> {
    static START: Once = Once::new();
    START.call_once(|| {
        // SAFETY: fills the struct it is given. What fails here fails at the socket.
        unsafe { WSAStartup(0x202, &mut std::mem::zeroed()) };
    });
    // SAFETY: no struct is given.
    owned(unsafe {
        WSASocketW(
            i32::from(AF_UNIX),
            SOCK_STREAM,
            0,
            std::ptr::null(),
            0,
            WSA_FLAG_OVERLAPPED | WSA_FLAG_NO_HANDLE_INHERIT,
        )
    })
}

/// The address of a socket: its path, as UTF-8.
fn address(path: &Path) -> io::Result<SOCKADDR_UN> {
    let bytes = path.to_str().ok_or(io::ErrorKind::InvalidInput)?.as_bytes();
    // SAFETY: a struct of numbers.
    let mut a: SOCKADDR_UN = unsafe { std::mem::zeroed() };
    a.sun_family = AF_UNIX;
    if bytes.len() >= a.sun_path.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the path of the socket is too long",
        ));
    }
    for (to, from) in a.sun_path.iter_mut().zip(bytes) {
        *to = *from as i8;
    }
    Ok(a)
}

/// A new socket connected to `path`.
fn connected(path: &Path) -> io::Result<OwnedSocket> {
    let a = address(path)?;
    // Windows says "refused" for a path where nothing is.
    path.symlink_metadata()?;
    let s = new_socket()?;
    // SAFETY: the address is as long as said. The other end is on this machine: it answers at once.
    let r = unsafe {
        connect(
            s.as_raw_socket() as SOCKET,
            (&raw const a).cast(),
            size_of::<SOCKADDR_UN>() as i32,
        )
    };
    if r == 0 { Ok(s) } else { Err(last()) }
}

/// Whether a program listens on `socket`. Blocks.
pub fn listens(socket: &Path) -> bool {
    connected(socket).is_ok()
}

pub struct UnixStream(TcpStream);

impl UnixStream {
    fn over(s: OwnedSocket) -> io::Result<UnixStream> {
        let s = std::net::TcpStream::from(s);
        s.set_nonblocking(true)?;
        TcpStream::from_std(s).map(UnixStream)
    }

    pub async fn connect(path: impl AsRef<Path>) -> io::Result<UnixStream> {
        UnixStream::over(connected(path.as_ref())?)
    }
}

impl AsyncRead for UnixStream {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_read(cx, buf)
    }
}

impl AsyncWrite for UnixStream {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.0).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_shutdown(cx)
    }
}

/// For the mock of Codex: its connections are taken on a thread of their own, for as long as the process runs.
pub struct UnixListener(Mutex<mpsc::UnboundedReceiver<io::Result<OwnedSocket>>>);

impl UnixListener {
    pub fn bind(path: impl AsRef<Path>) -> io::Result<UnixListener> {
        let a = address(path.as_ref())?;
        let s = new_socket()?;
        let raw = s.as_raw_socket() as SOCKET;
        // SAFETY: the address is as long as said.
        if unsafe { bind(raw, (&raw const a).cast(), size_of::<SOCKADDR_UN>() as i32) } != 0
            || unsafe { listen(raw, 128) } != 0
        {
            return Err(last());
        }
        let (tx, rx) = mpsc::unbounded_channel();
        std::thread::spawn(move || {
            // The thread's until the process ends.
            let s = ManuallyDrop::new(s);
            loop {
                // SAFETY: a socket that listens; the other end's address is not asked for.
                let c =
                    owned(unsafe { accept(s.as_raw_socket() as SOCKET, std::ptr::null_mut(), std::ptr::null_mut()) });
                let failed = c.is_err();
                if tx.send(c).is_err() || failed {
                    break;
                }
            }
        });
        Ok(UnixListener(Mutex::new(rx)))
    }

    pub async fn accept(&self) -> io::Result<(UnixStream, ())> {
        match self.0.lock().await.recv().await {
            Some(Ok(s)) => Ok((UnixStream::over(s)?, ())),
            Some(Err(e)) => Err(e),
            // The thread ended.
            None => std::future::pending().await,
        }
    }
}
