// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use std::io;
use std::process::ExitStatus;

pub use libc::{SIGHUP, SIGINT, SIGKILL, SIGTERM};

/// Starts `c` in a process group of its own, which `signal_group` ends as a whole.
pub fn spawn_group(c: &mut std::process::Command) -> io::Result<std::process::Child> {
    std::os::unix::process::CommandExt::process_group(c, 0);
    c.spawn()
}

/// As `spawn_group`.
#[cfg(feature = "tokio")]
pub fn spawn_group_async(c: &mut tokio::process::Command) -> io::Result<tokio::process::Child> {
    c.process_group(0).spawn()
}

/// Starts `c` in a session of its own, which outlives this process: without a terminal, /dev/tty included.
#[cfg(feature = "tokio")]
pub fn spawn_session(c: &mut tokio::process::Command) -> io::Result<tokio::process::Child> {
    // SAFETY: setsid is async-signal-safe.
    unsafe {
        c.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    c.spawn()
}

/// Sends `sig` to the process group `pgid` (that of a process started with spawn_group or spawn_session): gone already
/// is fine.
pub fn signal_group(pgid: i32, sig: i32) {
    if pgid > 0 {
        // SAFETY: kill(2) with a negative pid only sends a signal to that process group, which is the one this
        // process started (its leader's pid); it touches no memory of ours.
        unsafe { libc::kill(-pgid, sig) };
    }
}

/// Whether something of the process group `pgid` is left.
pub fn group_alive(pgid: i32) -> bool {
    // SAFETY: kill(2) with no signal only asks whether the group is there.
    pgid > 0 && unsafe { libc::kill(-pgid, 0) == 0 }
}

/// Whether a process runs (`process.kill(pid, 0)`).
pub fn is_alive(pid: i32) -> bool {
    // SAFETY: kill(2) with signal 0 only checks that the process exists and may be signalled.
    pid > 0 && unsafe { libc::kill(pid, 0) == 0 }
}

/// Sends a signal to a process; nothing happens if it has ended.
pub fn signal(pid: i32, sig: i32) {
    if pid > 0 {
        // SAFETY: kill(2) only sends a signal.
        unsafe { libc::kill(pid, sig) };
    }
}

/// The signal that ended a process.
pub fn signal_of(status: &ExitStatus) -> Option<i32> {
    std::os::unix::process::ExitStatusExt::signal(status)
}

/// The status of a process that was killed.
pub fn killed() -> ExitStatus {
    std::os::unix::process::ExitStatusExt::from_raw(libc::SIGKILL)
}

/// Runs `c` in place of this program; returns only when it cannot.
pub fn replace(c: &mut std::process::Command) -> io::Error {
    std::os::unix::process::CommandExt::exec(c)
}

/// The process that started this one.
pub fn parent() -> i32 {
    // SAFETY: getppid only answers.
    unsafe { libc::getppid() }
}

/// Waits until this process is told to end (SIGTERM, or SIGINT).
#[cfg(feature = "tokio")]
pub struct Told {
    term: tokio::signal::unix::Signal,
    int: tokio::signal::unix::Signal,
}

#[cfg(feature = "tokio")]
impl Told {
    /// From here on, this process is not ended by them.
    pub fn new() -> io::Result<Told> {
        use tokio::signal::unix::{SignalKind, signal};
        Ok(Told {
            term: signal(SignalKind::terminate())?,
            int: signal(SignalKind::interrupt())?,
        })
    }

    pub async fn to_end(&mut self) {
        tokio::select! {
            _ = self.term.recv() => {}
            _ = self.int.recv() => {}
        }
    }
}

/// Waits, on a thread, until this process is told to end (SIGTERM). SIGHUP does nothing.
pub struct Telling(libc::sigset_t);

impl Telling {
    /// From here on, this process is not ended by them: before any other thread starts, for each blocks its own.
    pub fn new() -> io::Result<Telling> {
        // SAFETY: a set made empty first, then given two signals.
        let signals = unsafe {
            let mut set: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut set);
            libc::sigaddset(&mut set, libc::SIGTERM);
            libc::sigaddset(&mut set, libc::SIGHUP);
            libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
            set
        };
        Ok(Telling(signals))
    }

    pub fn wait(&self) {
        loop {
            let mut sig = 0;
            // SAFETY: the set blocked above.
            if unsafe { libc::sigwait(&self.0, &mut sig) } == 0 && sig == libc::SIGTERM {
                return;
            }
        }
    }
}

/// Whether this user may run the file `path`.
fn runs(path: &std::path::Path) -> bool {
    path.is_file() && super::fs::can_run(path)
}

/// The program `name` as a whole path: as it is when it has a "/", else the first of its name in the folders of `path`
/// (PATH).
pub fn find_program(name: &str, path: Option<&std::ffi::OsStr>) -> Option<std::path::PathBuf> {
    if name.contains('/') {
        return runs(name.as_ref()).then(|| name.into());
    }
    std::env::split_paths(path?)
        .filter(|d| d.is_absolute())
        .map(|d| d.join(name))
        .find(|f| runs(f))
}

/// What runs `line`, as the person types it into their shell `shell` (else sh), started as a login one.
pub fn shell_command(shell: Option<&str>, line: &str) -> std::process::Command {
    let mut c = std::process::Command::new(shell.unwrap_or("/bin/sh"));
    c.arg("-lc").arg(line);
    c
}

/// What of the environment the system itself and its programs need: every program is started with these.
pub const SYSTEM_VARIABLES: [&str; 0] = [];

/// Whether two names of the environment are the same one.
pub fn same_variable(a: &str, b: &str) -> bool {
    a == b
}

/// The process group a process is in.
pub fn group_of(pid: i32) -> Option<i32> {
    // SAFETY: only asks.
    let group = unsafe { libc::getpgid(pid) };
    (group > 0).then_some(group)
}

/// What runs `line` of an agent's settings: each shell that may be there, in the order Claude Code looks for them, bash
/// and sh.
pub fn agent_shells(line: &std::ffi::OsStr) -> Vec<std::process::Command> {
    ["bash", "/bin/sh"]
        .map(|shell| {
            let mut c = std::process::Command::new(shell);
            c.arg("-c").arg(line);
            c
        })
        .into()
}

/// This process's standard input and output as files, which nothing else may read or write from here on.
pub fn stdio() -> (std::fs::File, std::fs::File) {
    use std::os::fd::FromRawFd;
    // SAFETY: both stay open for the life of this process.
    unsafe { (std::fs::File::from_raw_fd(0), std::fs::File::from_raw_fd(1)) }
}

/// Sets `told` when this process is told to end (SIGTERM, SIGHUP or SIGINT), which does not end it from here on.
pub fn when_told(told: &'static std::sync::atomic::AtomicBool) {
    use std::sync::atomic::{AtomicPtr, Ordering};
    static TOLD: AtomicPtr<std::sync::atomic::AtomicBool> = AtomicPtr::new(std::ptr::null_mut());
    extern "C" fn on_signal(_: libc::c_int) {
        // SAFETY: null, or the flag below, which lives for ever and is only changed as an atomic one.
        if let Some(told) = unsafe { TOLD.load(Ordering::SeqCst).as_ref() } {
            told.store(true, Ordering::SeqCst);
        }
    }
    TOLD.store(std::ptr::from_ref(told).cast_mut(), Ordering::SeqCst);
    for sig in [libc::SIGTERM, libc::SIGHUP, libc::SIGINT] {
        // SAFETY: the handler only sets an atomic flag.
        unsafe { libc::signal(sig, on_signal as *const () as libc::sighandler_t) };
    }
}

/// What starts the program `name`.
pub fn program(name: &str) -> std::path::PathBuf {
    name.into()
}
