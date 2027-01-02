// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Glue over libc for pseudo-terminals, programs, signals, raw descriptors and Unix sockets. Nothing of Gasho's
//! rules is here: the arguments, the environment and what happens to them are decided in Blood.

use std::ffi::{CStr, CString};
use std::io;
use std::os::fd::{FromRawFd, IntoRawFd, OwnedFd, RawFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::ptr;
use std::sync::atomic::{AtomicI32, Ordering};

use crate::{bytes, set_result, text};

fn errno() -> i64 {
    -i64::from(io::Error::last_os_error().raw_os_error().unwrap_or(5))
}

fn code_of(e: &io::Error) -> i64 {
    -i64::from(e.raw_os_error().unwrap_or(5))
}

/// The text of an errno as Rust's io::Error writes it.
#[unsafe(no_mangle)]
pub extern "C" fn gn_strerror(code: i32) -> u64 {
    set_result(io::Error::from_raw_os_error(code).to_string().into_bytes())
}

/// A program to start: NUL-ended fields: cwd ("" keeps this process's), a message written to stderr when it cannot be
/// run, the number of paths to try and those, the number of arguments and those, the number of environment entries
/// ("NAME=value") and those.
struct Spec {
    cwd: CString,
    failed: Vec<u8>,
    paths: Vec<CString>,
    args: Vec<CString>,
    env: Vec<CString>,
}

impl Spec {
    fn parse(data: &[u8]) -> Option<Spec> {
        let mut it = data.split(|b| *b == 0);
        let cwd = CString::new(it.next()?).ok()?;
        let failed = it.next()?.to_vec();
        let mut list = || -> Option<Vec<CString>> {
            let n: usize = std::str::from_utf8(it.next()?).ok()?.parse().ok()?;
            (0..n).map(|_| CString::new(it.next()?).ok()).collect()
        };
        let (paths, args, env) = (list()?, list()?, list()?);
        Some(Spec {
            cwd,
            failed,
            paths,
            args,
            env,
        })
    }
}

fn winsize(cols: u64, rows: u64) -> libc::winsize {
    libc::winsize {
        ws_row: rows as u16,
        ws_col: cols as u16,
        ws_xpixel: 0,
        ws_ypixel: 0,
    }
}

/// node-pty's terminal settings (pty.cc), UTF-8 input included.
fn settings() -> libc::termios {
    // SAFETY: termios is plain data; every field that matters is set below.
    let mut t: libc::termios = unsafe { std::mem::zeroed() };
    t.c_iflag = (libc::ICRNL | libc::IXON | libc::IXANY | libc::IMAXBEL | libc::BRKINT | libc::IUTF8) as _;
    t.c_oflag = (libc::OPOST | libc::ONLCR) as _;
    t.c_cflag = (libc::CREAD | libc::CS8 | libc::HUPCL) as _;
    t.c_lflag = (libc::ICANON
        | libc::ISIG
        | libc::IEXTEN
        | libc::ECHO
        | libc::ECHOE
        | libc::ECHOK
        | libc::ECHOKE
        | libc::ECHOCTL) as _;
    let cc = &mut t.c_cc;
    cc[libc::VEOF] = 4;
    cc[libc::VEOL] = 0xff;
    cc[libc::VEOL2] = 0xff;
    cc[libc::VERASE] = 0x7f;
    cc[libc::VWERASE] = 23;
    cc[libc::VKILL] = 21;
    cc[libc::VREPRINT] = 18;
    cc[libc::VINTR] = 3;
    cc[libc::VQUIT] = 0x1c;
    cc[libc::VSUSP] = 26;
    cc[libc::VSTART] = 17;
    cc[libc::VSTOP] = 19;
    cc[libc::VLNEXT] = 22;
    cc[libc::VDISCARD] = 15;
    cc[libc::VMIN] = 1;
    cc[libc::VTIME] = 0;
    #[cfg(target_os = "macos")]
    {
        cc[libc::VDSUSP] = 25;
        cc[libc::VSTATUS] = 20;
    }
    // SAFETY: t is a valid termios.
    unsafe {
        libc::cfsetispeed(&mut t, libc::B38400);
        libc::cfsetospeed(&mut t, libc::B38400);
    }
    t
}

/// What the child does between fork and exec: only async-signal-safe calls.
///
/// # Safety
/// Called only in the child; the pointer arrays are NULL-ended and live.
unsafe fn exec(spec: &Spec, argv: &[*const libc::c_char], envp: &[*const libc::c_char]) -> ! {
    unsafe {
        let mut none: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut none);
        libc::sigprocmask(libc::SIG_SETMASK, &none, ptr::null_mut());
        for sig in 1..32 {
            libc::signal(sig, libc::SIG_DFL);
        }
        if spec.cwd.as_bytes().is_empty() || libc::chdir(spec.cwd.as_ptr()) == 0 {
            for path in &spec.paths {
                libc::execve(path.as_ptr(), argv.as_ptr(), envp.as_ptr());
            }
        }
        libc::write(2, spec.failed.as_ptr().cast(), spec.failed.len());
        libc::_exit(1);
    }
}

fn pointers(v: &[CString]) -> Vec<*const libc::c_char> {
    v.iter().map(|s| s.as_ptr()).chain(std::iter::once(ptr::null())).collect()
}

fn cloexec(fd: RawFd) {
    // SAFETY: fd is open.
    unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
}

/// Starts the program of `spec` in a new pseudo-terminal. The master's descriptor, or -errno; its PID in `pid`.
///
/// # Safety
/// `p` readable for `n`; `pid` writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_pty_spawn(p: *const u8, n: usize, cols: u64, rows: u64, pid: *mut i32) -> i64 {
    let Some(spec) = Spec::parse(unsafe { bytes(p, n) }) else {
        return -22;
    };
    let argv = pointers(&spec.args);
    let envp = pointers(&spec.env);
    let (mut master, mut slave) = (-1, -1);
    let mut t = settings();
    let mut ws = winsize(cols, rows);
    // SAFETY: pointers to live locals; raw pointers as openpty takes *mut on macOS and *const on Linux.
    if unsafe { libc::openpty(&mut master, &mut slave, ptr::null_mut(), &raw mut t, &raw mut ws) } != 0 {
        return errno();
    }
    cloexec(master);
    cloexec(slave);
    // SAFETY: the child only makes system calls before exec or _exit.
    let child = unsafe { libc::fork() };
    if child < 0 {
        let e = errno();
        unsafe {
            libc::close(master);
            libc::close(slave);
        }
        return e;
    }
    if child == 0 {
        unsafe {
            libc::setsid();
            libc::ioctl(slave, libc::TIOCSCTTY as _, 0);
            for to in 0..3 {
                libc::dup2(slave, to);
            }
            exec(&spec, &argv, &envp);
        }
    }
    unsafe {
        libc::close(slave);
        *pid = child;
    }
    i64::from(master)
}

#[unsafe(no_mangle)]
pub extern "C" fn gn_pty_resize(fd: i32, cols: u64, rows: u64) {
    let ws = winsize(cols, rows);
    // SAFETY: ws is a valid winsize; a closed terminal only makes the call fail.
    unsafe { libc::ioctl(fd, libc::TIOCSWINSZ as _, &ws) };
}

/// Starts the program of `spec`. `stdin`, `stdout`, `stderr`: a descriptor to give it, -1 for /dev/null, -2 to keep
/// this process's. `session`: in a session of its own. The PID, or -errno. Nothing can be told of an exec that fails
/// but what the child writes (`failed`) and its exit code 1.
///
/// # Safety
/// `p` readable for `n`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_spawn(p: *const u8, n: usize, stdin: i32, stdout: i32, stderr: i32, session: u8) -> i64 {
    let Some(spec) = Spec::parse(unsafe { bytes(p, n) }) else {
        return -22;
    };
    // A program that is not there is told at once (as Command::spawn does).
    if !spec.paths.iter().any(|p| unsafe { libc::access(p.as_ptr(), libc::X_OK) } == 0) {
        return -i64::from(libc::ENOENT);
    }
    let argv = pointers(&spec.args);
    let envp = pointers(&spec.env);
    // SAFETY: /dev/null opened for both directions.
    let null = unsafe { libc::open(c"/dev/null".as_ptr(), libc::O_RDWR | libc::O_CLOEXEC) };
    let child = unsafe { libc::fork() };
    if child < 0 {
        let e = errno();
        unsafe { libc::close(null) };
        return e;
    }
    if child == 0 {
        unsafe {
            if session != 0 {
                libc::setsid();
            }
            for (to, from) in [(0, stdin), (1, stdout), (2, stderr)] {
                if from == -1 {
                    libc::dup2(null, to);
                } else if from >= 0 {
                    libc::dup2(from, to);
                }
            }
            exec(&spec, &argv, &envp);
        }
    }
    unsafe { libc::close(null) };
    i64::from(child)
}

/// Starts the program of `spec` for the DevTools Protocol pipes: descriptors 3 and 4 of the program are both `wire`, its
/// stderr is `stderr`, its stdin and stdout /dev/null, and it leads a process group of its own. Its PID, or -errno.
///
/// # Safety
/// `p` readable for `n`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_spawn_cdp(p: *const u8, n: usize, wire: i32, stderr: i32) -> i64 {
    let Some(spec) = Spec::parse(unsafe { bytes(p, n) }) else {
        return -22;
    };
    // A program that is not there is told at once (as Command::spawn does).
    if !spec.paths.iter().any(|p| unsafe { libc::access(p.as_ptr(), libc::X_OK) } == 0) {
        return -i64::from(libc::ENOENT);
    }
    let argv = pointers(&spec.args);
    let envp = pointers(&spec.env);
    // SAFETY: /dev/null opened for both directions; duplicates above 10, out of the way of 3 and 4.
    let null = unsafe { libc::open(c"/dev/null".as_ptr(), libc::O_RDWR | libc::O_CLOEXEC) };
    let wire = unsafe { libc::fcntl(wire, libc::F_DUPFD_CLOEXEC, 10) };
    let stderr = unsafe { libc::fcntl(stderr, libc::F_DUPFD_CLOEXEC, 10) };
    if wire < 0 || stderr < 0 {
        let e = errno();
        unsafe {
            libc::close(null);
            libc::close(wire);
            libc::close(stderr);
        }
        return e;
    }
    let child = unsafe { libc::fork() };
    if child == 0 {
        // SAFETY: only async-signal-safe calls between fork and exec.
        unsafe {
            libc::setpgid(0, 0);
            libc::dup2(null, 0);
            libc::dup2(null, 1);
            libc::dup2(stderr, 2);
            libc::dup2(wire, 3);
            libc::dup2(wire, 4);
            exec(&spec, &argv, &envp);
        }
    }
    let e = errno();
    unsafe {
        libc::close(null);
        libc::close(wire);
        libc::close(stderr);
    }
    if child < 0 {
        return e;
    }
    // Also here, so that the group is there before anything signals it.
    unsafe { libc::setpgid(child, child) };
    i64::from(child)
}

/// The exit status of `pid`: -2 while it runs, -1 when it is no child of this process; else the code, or (1<<16) |
/// the signal. `hang`: waits for it.
#[unsafe(no_mangle)]
pub extern "C" fn gn_waitpid(pid: i32, hang: u8) -> i64 {
    let ended = gn_waitpid_core(pid, hang);
    if ended >= 1 << 16 { ended & !128 } else { ended }
}

/// `gn_waitpid`, with 128 added to a signal that dumped core, as the wait status marks it.
#[unsafe(no_mangle)]
pub extern "C" fn gn_waitpid_core(pid: i32, hang: u8) -> i64 {
    let mut status = 0;
    loop {
        // SAFETY: status is a valid place.
        let r = unsafe { libc::waitpid(pid, &mut status, if hang != 0 { 0 } else { libc::WNOHANG }) };
        if r == pid {
            break;
        }
        if r == 0 {
            return -2;
        }
        if io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            return -1;
        }
    }
    if libc::WIFSIGNALED(status) {
        let core = if libc::WCOREDUMP(status) { 128 } else { 0 };
        (1 << 16) | core | i64::from(libc::WTERMSIG(status))
    } else {
        i64::from(libc::WEXITSTATUS(status))
    }
}

static SIGNAL_PIPE: AtomicI32 = AtomicI32::new(-1);

extern "C" fn on_signal(sig: libc::c_int) {
    let fd = SIGNAL_PIPE.load(Ordering::Relaxed);
    if fd >= 0 {
        let b = sig as u8;
        // SAFETY: write is async-signal-safe.
        unsafe { libc::write(fd, (&raw const b).cast(), 1) };
    }
}

/// Signals of `mask` (bit n for signal n) come as bytes (their numbers) on the descriptor given; SIGPIPE is ignored.
#[unsafe(no_mangle)]
pub extern "C" fn gn_signal_pipe(mask: u64) -> i64 {
    let mut fds = [-1; 2];
    // SAFETY: fds is writable for two.
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return errno();
    }
    for fd in fds {
        cloexec(fd);
        nonblock(fd, true);
    }
    SIGNAL_PIPE.store(fds[1], Ordering::Relaxed);
    // SAFETY: a zeroed sigaction with a handler and SA_RESTART.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
        let mut a: libc::sigaction = std::mem::zeroed();
        a.sa_sigaction = on_signal as extern "C" fn(libc::c_int) as usize;
        a.sa_flags = libc::SA_RESTART;
        libc::sigemptyset(&mut a.sa_mask);
        for sig in 1..32 {
            if mask & (1 << sig) != 0 {
                libc::sigaction(sig, &a, ptr::null_mut());
            }
        }
    }
    i64::from(fds[0])
}

/// The number of a signal by name: "HUP", "TERM", "CHLD", "WINCH", "KILL", "STOP", "CONT".
///
/// # Safety
/// `p` readable for `n`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_signal_number(p: *const u8, n: usize) -> i32 {
    match unsafe { text(p, n) } {
        "HUP" => libc::SIGHUP,
        "INT" => libc::SIGINT,
        "TERM" => libc::SIGTERM,
        "KILL" => libc::SIGKILL,
        "CHLD" => libc::SIGCHLD,
        "WINCH" => libc::SIGWINCH,
        "STOP" => libc::SIGSTOP,
        "CONT" => libc::SIGCONT,
        _ => 0,
    }
}

fn nonblock(fd: RawFd, on: bool) {
    // SAFETY: fd is open.
    unsafe {
        let f = libc::fcntl(fd, libc::F_GETFL);
        if f >= 0 {
            let f = if on { f | libc::O_NONBLOCK } else { f & !libc::O_NONBLOCK };
            libc::fcntl(fd, libc::F_SETFL, f);
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn gn_fd_nonblock(fd: i32, on: u8) {
    nonblock(fd, on != 0);
}

/// The bytes read, 0 at the end, or -errno.
///
/// # Safety
/// `out` writable for `cap`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_fd_read(fd: i32, out: *mut u8, cap: usize) -> i64 {
    loop {
        let r = unsafe { libc::read(fd, out.cast(), cap) };
        if r >= 0 {
            return r as i64;
        }
        let e = errno();
        if e != -i64::from(libc::EINTR) {
            return e;
        }
    }
}

/// The bytes written, or -errno.
///
/// # Safety
/// `p` readable for `n`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_fd_write(fd: i32, p: *const u8, n: usize) -> i64 {
    loop {
        // A socket whose other end has gone gives EPIPE, not SIGPIPE, which would end the daemon (Rust's std ignores it).
        #[cfg(target_os = "linux")]
        let r = unsafe {
            let sent = libc::send(fd, p.cast(), n, libc::MSG_NOSIGNAL);
            if sent < 0 && *libc::__errno_location() == libc::ENOTSOCK {
                libc::write(fd, p.cast(), n)
            } else {
                sent
            }
        };
        #[cfg(not(target_os = "linux"))]
        let r = unsafe {
            libc::signal(libc::SIGPIPE, libc::SIG_IGN);
            libc::write(fd, p.cast(), n)
        };
        if r >= 0 {
            return r as i64;
        }
        let e = errno();
        if e != -i64::from(libc::EINTR) {
            return e;
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn gn_fd_close(fd: i32) {
    // SAFETY: the caller owns fd.
    unsafe { libc::close(fd) };
}

#[unsafe(no_mangle)]
pub extern "C" fn gn_fd_dup(fd: i32) -> i64 {
    // SAFETY: fd is open.
    let r = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 3) };
    if r < 0 { errno() } else { i64::from(r) }
}

/// A pipe, both ends closed on exec: the reading end in the low 32 bits, the writing one in the high ones.
#[unsafe(no_mangle)]
pub extern "C" fn gn_pipe() -> i64 {
    let mut fds = [-1; 2];
    // SAFETY: fds is writable for two.
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return errno();
    }
    cloexec(fds[0]);
    cloexec(fds[1]);
    i64::from(fds[0]) | (i64::from(fds[1]) << 32)
}

#[unsafe(no_mangle)]
pub extern "C" fn gn_shutdown_write(fd: i32) {
    // SAFETY: a call on a socket that only fails on a bad one.
    unsafe { libc::shutdown(fd, libc::SHUT_WR) };
}

/// poll(2) of `n` descriptors. `events` holds what to wait for of each (1 read, 2 write) and gets what came (1, 2,
/// 4 hang-up or error). `timeout_ms` < 0 waits for ever. The number with something, or -errno.
///
/// # Safety
/// `fds` readable and `events` writable for `n` i32.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_poll(fds: *const i32, n: usize, events: *mut i32, ne: usize, timeout_ms: i64) -> i64 {
    let n = n.min(ne);
    let mut p: Vec<libc::pollfd> = (0..n)
        .map(|i| {
            let want = unsafe { *events.add(i) };
            let mut e = 0;
            if want & 1 != 0 {
                e |= libc::POLLIN;
            }
            if want & 2 != 0 {
                e |= libc::POLLOUT;
            }
            libc::pollfd {
                fd: unsafe { *fds.add(i) },
                events: e,
                revents: 0,
            }
        })
        .collect();
    let timeout = if timeout_ms < 0 { -1 } else { timeout_ms.min(i64::from(i32::MAX)) as i32 };
    // SAFETY: p is a valid array of pollfd.
    let r = unsafe { libc::poll(p.as_mut_ptr(), p.len() as _, timeout) };
    for (i, f) in p.iter().enumerate() {
        let mut got = 0;
        if r > 0 {
            if f.revents & libc::POLLIN != 0 {
                got |= 1;
            }
            if f.revents & libc::POLLOUT != 0 {
                got |= 2;
            }
            if f.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 {
                got |= 4;
            }
        }
        unsafe { *events.add(i) = got };
    }
    if r < 0 {
        let e = errno();
        return if e == -i64::from(libc::EINTR) { 0 } else { e };
    }
    i64::from(r)
}

/// A listening Unix socket at `path` (which must not be there), or -errno.
///
/// # Safety
/// `p` readable for `n`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_unix_listen(p: *const u8, n: usize) -> i64 {
    match UnixListener::bind(unsafe { text(p, n) }) {
        Ok(l) => {
            let fd = l.into_raw_fd();
            nonblock(fd, true);
            i64::from(fd)
        }
        Err(e) => code_of(&e),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn gn_unix_accept(fd: i32) -> i64 {
    // SAFETY: the listener is only borrowed.
    let l = std::mem::ManuallyDrop::new(unsafe { UnixListener::from_raw_fd(fd) });
    match l.accept() {
        Ok((c, _)) => i64::from(c.into_raw_fd()),
        Err(e) => code_of(&e),
    }
}

/// Connects to the socket at `path`, waiting at most `timeout_ms` (0: as long as it takes) while the server takes no
/// connection. The descriptor, or -errno.
///
/// # Safety
/// `p` readable for `n`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_unix_connect(p: *const u8, n: usize, timeout_ms: u64) -> i64 {
    let path = unsafe { text(p, n) }.to_string();
    let r = if timeout_ms == 0 {
        UnixStream::connect(&path)
    } else {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(UnixStream::connect(path));
        });
        rx.recv_timeout(std::time::Duration::from_millis(timeout_ms))
            .unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into()))
    };
    match r {
        Ok(c) => i64::from(c.into_raw_fd()),
        Err(e) if e.kind() == io::ErrorKind::TimedOut => -i64::from(libc::ETIMEDOUT),
        Err(e) => code_of(&e),
    }
}

/// Keeps a descriptor's ownership in std for the closing of it (used where std must see it as a socket).
///
/// # Safety
/// `fd` is owned by the caller and not used after.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_fd_drop(fd: i32) {
    drop(unsafe { OwnedFd::from_raw_fd(fd) });
}

/// Puts `fd`'s terminal in raw mode; a handle of what it was (0 when it cannot).
#[unsafe(no_mangle)]
pub extern "C" fn gn_raw_on(fd: i32) -> u64 {
    // SAFETY: tcgetattr fills t; cfmakeraw only changes the struct.
    unsafe {
        let mut t: libc::termios = std::mem::zeroed();
        if libc::tcgetattr(fd, &mut t) != 0 {
            return 0;
        }
        let saved = Box::new(t);
        libc::cfmakeraw(&mut t);
        libc::tcsetattr(fd, libc::TCSANOW, &t);
        Box::into_raw(saved) as u64
    }
}

/// # Safety
/// `h` is a handle of gn_raw_on and not used after.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_raw_off(fd: i32, h: u64) {
    if h != 0 {
        let saved = unsafe { Box::from_raw(h as *mut libc::termios) };
        unsafe { libc::tcsetattr(fd, libc::TCSANOW, &*saved) };
    }
}

/// (columns << 16) | rows of the terminal of `fd`; 0 when there is none.
#[unsafe(no_mangle)]
pub extern "C" fn gn_winsize(fd: i32) -> u64 {
    // SAFETY: TIOCGWINSZ writes a winsize into ws.
    unsafe {
        let mut ws: libc::winsize = std::mem::zeroed();
        if libc::ioctl(fd, libc::TIOCGWINSZ as _, &mut ws) == 0 && ws.ws_col > 0 {
            (u64::from(ws.ws_col) << 16) | u64::from(ws.ws_row)
        } else {
            0
        }
    }
}

/// The shell the user database names for this user: its length in the result, 0 when none.
#[unsafe(no_mangle)]
pub extern "C" fn gn_login_shell() -> u64 {
    // SAFETY: getpwuid returns a pointer into static storage (or null), read at once.
    unsafe {
        let pw = libc::getpwuid(libc::getuid());
        if !pw.is_null() && !(*pw).pw_shell.is_null() {
            return set_result(CStr::from_ptr((*pw).pw_shell).to_bytes().to_vec());
        }
    }
    set_result(Vec::new())
}

/// Reaps `pid` when it ends, on a thread of its own with a small stack (as tokio reaps its children).
#[unsafe(no_mangle)]
pub extern "C" fn gn_reap_later(pid: i32) {
    let _ = std::thread::Builder::new().stack_size(64 * 1024).spawn(move || gn_waitpid(pid, 1));
}

/// Opens `path` for writing, made with `mode` when it is not there: at its end with `append`, else emptied; the
/// descriptor, or -errno.
///
/// # Safety
/// `p` readable for `n`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_open_write(p: *const u8, n: usize, append: u8, mode: u32) -> i64 {
    use std::os::unix::fs::OpenOptionsExt;
    let mut o = std::fs::OpenOptions::new();
    if append != 0 {
        o.append(true);
    } else {
        o.write(true).truncate(true);
    }
    match o.create(true).mode(mode).open(unsafe { text(p, n) }) {
        Ok(f) => i64::from(f.into_raw_fd()),
        Err(e) => code_of(&e),
    }
}

/// The real path of this program into the result (`current_exe`, canonicalized); its length.
#[unsafe(no_mangle)]
pub extern "C" fn gn_current_exe() -> u64 {
    use std::os::unix::ffi::OsStringExt;
    let path = std::env::current_exe()
        .map(|e| std::fs::canonicalize(&e).unwrap_or(e))
        .unwrap_or_default();
    set_result(path.into_os_string().into_vec())
}

#[unsafe(no_mangle)]
pub extern "C" fn gn_lock_new() -> u64 {
    static KEPT: Kept<std::sync::Mutex<()>> = std::sync::Mutex::new(Vec::new());
    keep(&KEPT, std::sync::Mutex::new(())) as u64
}

/// The locks and counters live as long as the process (the daemon holds one set for its whole life): listed here, so
/// that the leak check tells them from what is lost.
type Kept<T> = std::sync::Mutex<Vec<&'static T>>;

fn keep<T>(kept: &Kept<T>, value: T) -> *const T {
    let value: &'static T = Box::leak(Box::new(value));
    kept.lock().unwrap_or_else(|e| e.into_inner()).push(value);
    value
}

thread_local! {
    static HELD: std::cell::RefCell<Vec<std::sync::MutexGuard<'static, ()>>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Holds the mutex `h` (which lives as long as the process) until gn_unlock on the same thread.
///
/// # Safety
/// `h` is a handle of gn_lock_new.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_lock(h: u64) {
    let m: &'static std::sync::Mutex<()> = unsafe { &*(h as *const std::sync::Mutex<()>) };
    let guard = m.lock().unwrap_or_else(|e| e.into_inner());
    HELD.with(|held| held.borrow_mut().push(guard));
}

#[unsafe(no_mangle)]
pub extern "C" fn gn_unlock(_h: u64) {
    HELD.with(|held| drop(held.borrow_mut().pop()));
}

#[unsafe(no_mangle)]
pub extern "C" fn gn_counter_new(value: u64) -> u64 {
    static KEPT: Kept<std::sync::atomic::AtomicU64> = std::sync::Mutex::new(Vec::new());
    keep(&KEPT, std::sync::atomic::AtomicU64::new(value)) as u64
}

/// The counter a test keeps its paused clock in (ns, from 1 s): one per `slot`, so that two tests do not share one. A
/// Blood layer with state cannot be reached by the daemon's threads, so the state is here. For gn_counter_get and set.
#[unsafe(no_mangle)]
pub extern "C" fn gn_paused_clock(slot: u64) -> u64 {
    static CLOCKS: [std::sync::atomic::AtomicU64; 4] = [const { std::sync::atomic::AtomicU64::new(1_000_000_000) }; 4];
    &CLOCKS[(slot % 4) as usize] as *const std::sync::atomic::AtomicU64 as u64
}

/// # Safety
/// `h` is a handle of gn_counter_new.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_counter_set(h: u64, value: u64) {
    unsafe { &*(h as *const std::sync::atomic::AtomicU64) }.store(value, std::sync::atomic::Ordering::SeqCst);
}

/// # Safety
/// `h` is a handle of gn_counter_new.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_counter_get(h: u64) -> u64 {
    unsafe { &*(h as *const std::sync::atomic::AtomicU64) }.load(std::sync::atomic::Ordering::SeqCst)
}
