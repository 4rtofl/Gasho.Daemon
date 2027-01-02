// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// A connection between processes of the same user is a named pipe here. At the path where the other systems have a Unix
// socket, there is a file that names the pipe: `\\.\pipe\gasho-<32 hexadecimal digits>`, another for each listener. So
// whoever looks for a socket by its path (gasho-daemon lists the terminals' folder) finds it the same way, and whoever
// may not read the file does not learn the name. The pipe itself lets in this user alone (security.rs), and nobody over
// the network. Nobody else can have taken the name before: a listener asks to be the first of it.
//
// What is different from a socket:
// - A listener that died leaves its file, and the name leads nowhere: connecting is refused, as to a socket nobody
//   listens on.
// - A pipe has no half that closes alone. `shutdown` closes the connection; what was written still reaches the other
//   end, which reads the end after it.
use std::io;
use std::os::windows::io::OwnedHandle;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    ERROR_BROKEN_PIPE, ERROR_FILE_NOT_FOUND, ERROR_NO_DATA, ERROR_PIPE_BUSY, ERROR_PIPE_NOT_CONNECTED, GENERIC_READ,
    GENERIC_WRITE,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, OPEN_EXISTING, PIPE_ACCESS_DUPLEX,
    SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
};
use windows_sys::Win32::System::Pipes::{
    CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES,
    PIPE_WAIT,
};

use super::security::Private;
use super::{owned, wide};

/// The path only names a file: any length the system takes.
pub const MAX_PATH_BYTES: usize = 32_000;

const PREFIX: &str = r"\\.\pipe\gasho-";
/// What fits in a pipe before its writer waits for the reader.
const BUFFER: u32 = 64 * 1024;
/// How long connecting waits for a listener that is there, and has no pipe free at the moment.
const BUSY_WAIT: Duration = Duration::from_secs(20);
const BUSY_POLL: Duration = Duration::from_millis(10);

/// A name that nobody guesses.
fn new_name() -> String {
    // The keys of RandomState are the system's random numbers, and SipHash tells nothing of them.
    use std::hash::{BuildHasher, Hasher, RandomState};
    let part = |n: u64| {
        let mut h = RandomState::new().build_hasher();
        h.write_u64(n);
        h.write_u128(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos(),
        );
        h.finish()
    };
    format!("{PREFIX}{:016x}{:016x}", part(1), part(u64::from(std::process::id())))
}

/// The pipe that the file at `path` names. Connecting to a file that names none is refused.
fn name_at(path: &Path) -> io::Result<String> {
    let text = std::fs::read_to_string(path)?;
    let name = text.trim_end();
    let valid = name
        .strip_prefix(PREFIX)
        .is_some_and(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()));
    if valid {
        Ok(name.to_string())
    } else {
        Err(io::ErrorKind::ConnectionRefused.into())
    }
}

/// A listener's pipe for its next connection.
fn instance(name: &str, first: bool) -> io::Result<OwnedHandle> {
    let private = Private::object()?;
    let first = if first { FILE_FLAG_FIRST_PIPE_INSTANCE } else { 0 };
    // SAFETY: the name ends with a 0, and the attributes live through the call.
    owned(unsafe {
        CreateNamedPipeW(
            wide(name).as_ptr(),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | first,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_UNLIMITED_INSTANCES,
            BUFFER,
            BUFFER,
            0,
            private.attributes(),
        )
    })
}

/// Opens the pipe `name`; None while the listener has none free.
fn open(name: &str) -> io::Result<Option<OwnedHandle>> {
    // The listener learns who connects, and cannot act as them.
    let flags = FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION;
    // SAFETY: the name ends with a 0.
    let handle = unsafe {
        CreateFileW(
            wide(name).as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            0,
            std::ptr::null(),
            OPEN_EXISTING,
            flags,
            null_mut(),
        )
    };
    match owned(handle) {
        Ok(h) => Ok(Some(h)),
        Err(e) if is(&e, ERROR_PIPE_BUSY) => Ok(None),
        Err(e) if is(&e, ERROR_FILE_NOT_FOUND) => Err(io::ErrorKind::ConnectionRefused.into()),
        Err(e) => Err(e),
    }
}

fn is(e: &io::Error, code: u32) -> bool {
    e.raw_os_error() == Some(code as i32)
}

/// Whether a read failed because the other end is closed: the end of what it wrote.
fn is_end(e: &io::Error) -> bool {
    [ERROR_BROKEN_PIPE, ERROR_PIPE_NOT_CONNECTED, ERROR_NO_DATA]
        .iter()
        .any(|code| is(e, *code))
}

/// A new pipe, and the file at `path` that names it, written whole before it is there.
fn bind(path: &Path) -> io::Result<(String, OwnedHandle)> {
    if path.symlink_metadata().is_ok() {
        return Err(io::ErrorKind::AddrInUse.into());
    }
    let name = new_name();
    let first = instance(&name, true)?;
    let mut aside = path.as_os_str().to_owned();
    aside.push(format!(".{}", &name[name.len() - 8..]));
    let aside = PathBuf::from(aside);
    let written = std::fs::write(&aside, format!("{name}\n"))
        .and_then(|()| Private::file()?.put_on(&aside))
        .and_then(|()| std::fs::rename(&aside, path));
    if let Err(e) = written {
        let _ = std::fs::remove_file(&aside);
        return Err(e);
    }
    Ok((name, first))
}

/// As gasho-terminal-host has them: each call blocks.
pub mod blocking {
    use std::io::{self, Read, Write};
    use std::net::Shutdown;
    use std::os::windows::io::{AsRawHandle, OwnedHandle};
    use std::path::Path;
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use windows_sys::Win32::Foundation::{
        ERROR_IO_PENDING, ERROR_OPERATION_ABORTED, ERROR_PIPE_CONNECTED, HANDLE, WAIT_TIMEOUT,
    };
    use windows_sys::Win32::Storage::FileSystem::{ReadFile, WriteFile};
    use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
    use windows_sys::Win32::System::Pipes::ConnectNamedPipe;
    use windows_sys::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};

    use super::super::{done, owned};
    use super::{BUSY_POLL, BUSY_WAIT, bind, instance, is, is_end, name_at, open};

    struct Pipe {
        handle: OwnedHandle,
        /// Shut down: nothing more is read or written, and the pipe closes once its last clone is dropped.
        closed: AtomicBool,
        read_timeout: Mutex<Option<Duration>>,
        write_timeout: Mutex<Option<Duration>>,
    }

    /// Runs one operation on `handle`, and waits for its end: how many bytes it moved. The handle is opened for
    /// overlapped operations, for a read that waits would otherwise hold up every write.
    fn run(
        handle: HANDLE,
        timeout: Option<Duration>,
        closed: Option<&AtomicBool>,
        start: impl FnOnce(*mut OVERLAPPED) -> i32,
    ) -> io::Result<usize> {
        // SAFETY: an event without a name.
        let event = owned(unsafe { CreateEventW(null(), 1, 0, null()) })?;
        // SAFETY: a struct of numbers.
        let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
        overlapped.hEvent = event.as_raw_handle();
        if start(&mut overlapped) == 0 {
            let e = io::Error::last_os_error();
            if !is(&e, ERROR_IO_PENDING) {
                return Err(e);
            }
        }
        // From here the system writes into `overlapped` and the buffer until the operation has ended: it is waited for
        // whatever happens.
        let cancel = || {
            // SAFETY: the operation started above.
            unsafe { CancelIoEx(handle, &overlapped) }
        };
        // Shut down between the caller's look and the start: the shutdown did not find the operation.
        if closed.is_some_and(|c| c.load(Ordering::SeqCst)) {
            cancel();
        }
        let ms = timeout.map_or(INFINITE, |t| {
            u32::try_from(t.as_millis().max(1)).unwrap_or(INFINITE - 1)
        });
        // SAFETY: the event above.
        let late = unsafe { WaitForSingleObject(event.as_raw_handle(), ms) } == WAIT_TIMEOUT;
        if late {
            cancel();
        }
        let mut moved = 0;
        // SAFETY: the operation started above; waits for its end.
        match done(unsafe { GetOverlappedResult(handle, &overlapped, &mut moved, 1) }) {
            Ok(()) => Ok(moved as usize),
            Err(e) if late && is(&e, ERROR_OPERATION_ABORTED) => Err(io::ErrorKind::TimedOut.into()),
            Err(e) => Err(e),
        }
    }

    /// One end of a connection. Its clones are the same end.
    pub struct LocalStream(Arc<Pipe>);

    impl LocalStream {
        pub(super) fn over(handle: OwnedHandle) -> LocalStream {
            LocalStream(Arc::new(Pipe {
                handle,
                closed: AtomicBool::new(false),
                read_timeout: Mutex::new(None),
                write_timeout: Mutex::new(None),
            }))
        }

        pub fn connect(path: impl AsRef<Path>) -> io::Result<LocalStream> {
            let name = name_at(path.as_ref())?;
            let end = Instant::now() + BUSY_WAIT;
            loop {
                if let Some(handle) = open(&name)? {
                    return Ok(LocalStream::over(handle));
                }
                if Instant::now() >= end {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                std::thread::sleep(BUSY_POLL);
            }
        }

        /// Two ends of a connection that no file names.
        pub fn pair() -> io::Result<(LocalStream, LocalStream)> {
            let name = super::new_name();
            let ours = instance(&name, true)?;
            let theirs = open(&name)?.ok_or(io::ErrorKind::ConnectionRefused)?;
            Ok((LocalStream::over(ours), LocalStream::over(theirs)))
        }

        pub fn try_clone(&self) -> io::Result<LocalStream> {
            Ok(LocalStream(self.0.clone()))
        }

        pub fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
            *self.0.read_timeout.lock().unwrap_or_else(|e| e.into_inner()) = timeout;
            Ok(())
        }

        pub fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
            *self.0.write_timeout.lock().unwrap_or_else(|e| e.into_inner()) = timeout;
            Ok(())
        }

        /// Closes the connection, whatever is asked for (see the top): a read that waits ends.
        pub fn shutdown(&self, _: Shutdown) -> io::Result<()> {
            self.0.closed.store(true, Ordering::SeqCst);
            // SAFETY: cancels what this process does on the pipe.
            unsafe { CancelIoEx(self.0.handle.as_raw_handle(), null()) };
            Ok(())
        }
    }

    impl Read for &LocalStream {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let pipe = &self.0;
            if buf.is_empty() || pipe.closed.load(Ordering::SeqCst) {
                return Ok(0);
            }
            let len = u32::try_from(buf.len()).unwrap_or(u32::MAX);
            let timeout = *pipe.read_timeout.lock().unwrap_or_else(|e| e.into_inner());
            let handle = pipe.handle.as_raw_handle();
            // SAFETY: the buffer is as long as said, and lives until the operation has ended (run waits for it).
            match run(handle, timeout, Some(&pipe.closed), |o| unsafe {
                ReadFile(handle, buf.as_mut_ptr(), len, null_mut(), o)
            }) {
                Err(e) if is_end(&e) => Ok(0),
                Err(_) if pipe.closed.load(Ordering::SeqCst) => Ok(0),
                r => r,
            }
        }
    }

    impl Write for &LocalStream {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let pipe = &self.0;
            if pipe.closed.load(Ordering::SeqCst) {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            // Nothing written would read as the end at the other end.
            if buf.is_empty() {
                return Ok(0);
            }
            let len = u32::try_from(buf.len()).unwrap_or(u32::MAX);
            let timeout = *pipe.write_timeout.lock().unwrap_or_else(|e| e.into_inner());
            let handle = pipe.handle.as_raw_handle();
            // SAFETY: as in read.
            match run(handle, timeout, Some(&pipe.closed), |o| unsafe {
                WriteFile(handle, buf.as_ptr(), len, null_mut(), o)
            }) {
                Err(e) if is_end(&e) => Err(io::ErrorKind::BrokenPipe.into()),
                r => r,
            }
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Read for LocalStream {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            (&*self).read(buf)
        }
    }

    impl Write for LocalStream {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            (&*self).write(buf)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    pub struct LocalListener {
        name: String,
        next: Mutex<OwnedHandle>,
    }

    impl LocalListener {
        pub fn bind(path: impl AsRef<Path>) -> io::Result<LocalListener> {
            let (name, first) = bind(path.as_ref())?;
            Ok(LocalListener {
                name,
                next: Mutex::new(first),
            })
        }

        pub fn accept(&self) -> io::Result<(LocalStream, ())> {
            let mut next = self.next.lock().unwrap_or_else(|e| e.into_inner());
            let handle = next.as_raw_handle();
            // SAFETY: a pipe of this listener, and run waits for the operation.
            match run(handle, None, None, |o| unsafe { ConnectNamedPipe(handle, o) }) {
                Ok(_) => {}
                Err(e) if is(&e, ERROR_PIPE_CONNECTED) => {}
                // It connected, and has gone again.
                Err(e) if is_end(&e) => {}
                Err(e) => return Err(e),
            }
            // The next one is there before this one is taken: whoever connects meanwhile finds a listener.
            let connected = std::mem::replace(&mut *next, instance(&self.name, false)?);
            Ok((LocalStream::over(connected), ()))
        }

        pub fn incoming(&self) -> impl Iterator<Item = io::Result<LocalStream>> + '_ {
            std::iter::from_fn(|| Some(self.accept().map(|(c, ())| c)))
        }
    }
}

#[cfg(feature = "tokio")]
pub use with_tokio::{LocalListener, LocalStream, OwnedReadHalf, OwnedWriteHalf};

#[cfg(feature = "tokio")]
mod with_tokio {
    use std::io;
    use std::os::windows::io::{IntoRawHandle, OwnedHandle};
    use std::path::Path;
    use std::pin::Pin;
    use std::sync::{Arc, Mutex, MutexGuard};
    use std::task::{Context, Poll, Waker};

    use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
    use tokio::net::windows::named_pipe::{NamedPipeClient, NamedPipeServer};

    use super::{BUSY_POLL, BUSY_WAIT, bind, instance, is_end, name_at, open};

    enum Pipe {
        Client(NamedPipeClient),
        Server(NamedPipeServer),
    }

    impl Pipe {
        fn poll_read_ready(&self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            match self {
                Pipe::Client(p) => p.poll_read_ready(cx),
                Pipe::Server(p) => p.poll_read_ready(cx),
            }
        }
        fn poll_write_ready(&self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            match self {
                Pipe::Client(p) => p.poll_write_ready(cx),
                Pipe::Server(p) => p.poll_write_ready(cx),
            }
        }
        fn try_read(&self, buf: &mut [u8]) -> io::Result<usize> {
            match self {
                Pipe::Client(p) => p.try_read(buf),
                Pipe::Server(p) => p.try_read(buf),
            }
        }
        fn try_write(&self, buf: &[u8]) -> io::Result<usize> {
            match self {
                Pipe::Client(p) => p.try_write(buf),
                Pipe::Server(p) => p.try_write(buf),
            }
        }
    }

    struct Open {
        /// None once shut down.
        pipe: Option<Arc<Pipe>>,
        /// Who waits to read: told when it is shut down.
        reading: Option<Waker>,
    }

    struct Shared(Mutex<Open>);

    impl Shared {
        fn lock(&self) -> MutexGuard<'_, Open> {
            self.0.lock().unwrap_or_else(|e| e.into_inner())
        }

        fn poll_read(&self, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
            if buf.remaining() == 0 {
                return Poll::Ready(Ok(()));
            }
            let pipe = {
                let mut open = self.lock();
                let Some(pipe) = open.pipe.clone() else {
                    return Poll::Ready(Ok(()));
                };
                open.reading = Some(cx.waker().clone());
                pipe
            };
            loop {
                match pipe.poll_read_ready(cx) {
                    Poll::Pending => return Poll::Pending,
                    Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                    Poll::Ready(Ok(())) => {}
                }
                match pipe.try_read(buf.initialize_unfilled()) {
                    Ok(n) => {
                        buf.advance(n);
                        return Poll::Ready(Ok(()));
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                    Err(e) if is_end(&e) => return Poll::Ready(Ok(())),
                    Err(e) => return Poll::Ready(Err(e)),
                }
            }
        }

        fn poll_write(&self, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
            let Some(pipe) = self.lock().pipe.clone() else {
                return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
            };
            // Nothing written would read as the end at the other end.
            if buf.is_empty() {
                return Poll::Ready(Ok(0));
            }
            loop {
                match pipe.poll_write_ready(cx) {
                    Poll::Pending => return Poll::Pending,
                    Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                    Poll::Ready(Ok(())) => {}
                }
                match pipe.try_write(buf) {
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                    Err(e) if is_end(&e) => return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into())),
                    r => return Poll::Ready(r),
                }
            }
        }

        /// The pipe closes once nobody uses it any more: what was written is not taken back (mio lets a write that
        /// has started end).
        fn close(&self) {
            let mut open = self.lock();
            open.pipe = None;
            if let Some(w) = open.reading.take() {
                w.wake();
            }
        }
    }

    /// One end of a connection.
    pub struct LocalStream(Arc<Shared>);

    pub struct OwnedReadHalf(Arc<Shared>);

    pub struct OwnedWriteHalf(Arc<Shared>);

    impl LocalStream {
        fn over(pipe: Pipe) -> LocalStream {
            LocalStream(Arc::new(Shared(Mutex::new(Open {
                pipe: Some(Arc::new(pipe)),
                reading: None,
            }))))
        }

        fn client(handle: OwnedHandle) -> io::Result<LocalStream> {
            // SAFETY: the client's end of a pipe, opened for overlapped operations, that nothing else has.
            let pipe = unsafe { NamedPipeClient::from_raw_handle(handle.into_raw_handle()) }?;
            Ok(LocalStream::over(Pipe::Client(pipe)))
        }

        pub async fn connect(path: impl AsRef<Path>) -> io::Result<LocalStream> {
            let name = name_at(path.as_ref())?;
            let end = tokio::time::Instant::now() + BUSY_WAIT;
            loop {
                if let Some(handle) = open(&name)? {
                    return LocalStream::client(handle);
                }
                if tokio::time::Instant::now() >= end {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                tokio::time::sleep(BUSY_POLL).await;
            }
        }

        /// Two ends of a connection that no file names.
        pub fn pair() -> io::Result<(LocalStream, LocalStream)> {
            let name = super::new_name();
            let ours = instance(&name, true)?;
            let theirs = open(&name)?.ok_or(io::ErrorKind::ConnectionRefused)?;
            // Only now: tokio takes a listener's end that nobody has connected to for one that nothing can be read from
            // or written to, until it is waited for with `connect`.
            Ok((
                LocalStream::over(Pipe::Server(server(ours)?)),
                LocalStream::client(theirs)?,
            ))
        }

        pub fn into_split(self) -> (OwnedReadHalf, OwnedWriteHalf) {
            (OwnedReadHalf(self.0.clone()), OwnedWriteHalf(self.0))
        }
    }

    fn server(handle: OwnedHandle) -> io::Result<NamedPipeServer> {
        // SAFETY: a listener's end of a pipe, made for overlapped operations, that nothing else has.
        unsafe { NamedPipeServer::from_raw_handle(handle.into_raw_handle()) }
    }

    macro_rules! reads {
        ($t:ty) => {
            impl AsyncRead for $t {
                fn poll_read(
                    self: Pin<&mut Self>,
                    cx: &mut Context<'_>,
                    buf: &mut ReadBuf<'_>,
                ) -> Poll<io::Result<()>> {
                    self.0.poll_read(cx, buf)
                }
            }
        };
    }
    macro_rules! writes {
        ($t:ty) => {
            impl AsyncWrite for $t {
                fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
                    self.0.poll_write(cx, buf)
                }
                fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
                    Poll::Ready(Ok(()))
                }
                fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
                    self.0.close();
                    Poll::Ready(Ok(()))
                }
            }
        };
    }
    reads!(LocalStream);
    reads!(OwnedReadHalf);
    writes!(LocalStream);
    writes!(OwnedWriteHalf);

    pub struct LocalListener {
        name: String,
        next: tokio::sync::Mutex<NamedPipeServer>,
    }

    impl LocalListener {
        /// In a tokio runtime.
        pub fn bind(path: impl AsRef<Path>) -> io::Result<LocalListener> {
            let (name, first) = bind(path.as_ref())?;
            Ok(LocalListener {
                name,
                next: tokio::sync::Mutex::new(server(first)?),
            })
        }

        /// Dropped before it is done, it has taken no connection.
        pub async fn accept(&self) -> io::Result<(LocalStream, ())> {
            let mut next = self.next.lock().await;
            match next.connect().await {
                Ok(()) => {}
                // It connected, and has gone again: its end is read.
                Err(e) if is_end(&e) => {}
                Err(e) => return Err(e),
            }
            // The next one is there before this one is taken: whoever connects meanwhile finds a listener.
            let connected = std::mem::replace(&mut *next, server(instance(&self.name, false)?)?);
            Ok((LocalStream::over(Pipe::Server(connected)), ()))
        }
    }
}
