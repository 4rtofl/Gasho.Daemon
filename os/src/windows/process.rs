// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// A process group is a job object here: what a process of a job starts is in the job too. There are no signals: what is
// asked to end is ended at once, but for a program of Gasho's that waits to be told (Told), by an event whose name has
// its process number.
use std::collections::HashMap;
use std::ffi::OsStr;
use std::io;
use std::os::windows::io::{AsRawHandle, OwnedHandle, RawHandle};
use std::os::windows::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::ptr::{null, null_mut};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, HANDLE, HANDLE_FLAG_INHERIT, SetHandleInformation, WAIT_TIMEOUT,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectBasicAccountingInformation,
    JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::Threading::{
    CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateEventW,
    CreateProcessW, EVENT_MODIFY_STATE, INFINITE, OpenEventW, OpenProcess, PROCESS_INFORMATION,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, QueryFullProcessImageNameW,
    STARTUPINFOW, SetEvent, TerminateProcess, WaitForSingleObject,
};

use super::security::Private;
use super::{done, owned, wide};

pub use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

pub const SIGHUP: i32 = 1;
pub const SIGINT: i32 = 2;
pub const SIGKILL: i32 = 9;
pub const SIGTERM: i32 = 15;

/// The exit code of what was ended from outside: what Windows itself gives a program that Ctrl+C ended.
const ENDED: u32 = 0xC000_013A;

#[link(name = "ntdll")]
unsafe extern "system" {
    /// Runs every thread of a process that was started suspended: std gives the process, and not its thread.
    fn NtResumeProcess(process: HANDLE) -> i32;
}

/// Processes that end together.
pub struct Job(OwnedHandle);

impl Job {
    pub fn new() -> io::Result<Job> {
        // SAFETY: a job without a name.
        owned(unsafe { CreateJobObjectW(null(), null()) }).map(Job)
    }

    /// A job whose processes end when this process does, however it ends.
    pub fn ending_with_this() -> io::Result<Job> {
        let job = Job::new()?;
        // SAFETY: a struct of numbers.
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: the struct is as long as said.
        done(unsafe {
            SetInformationJobObject(
                job.0.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        })?;
        Ok(job)
    }

    pub fn handle(&self) -> RawHandle {
        self.0.as_raw_handle()
    }

    fn add(&self, process: RawHandle) -> io::Result<()> {
        // SAFETY: both are open.
        done(unsafe { AssignProcessToJobObject(self.0.as_raw_handle(), process) })
    }

    /// Ends every process of it.
    pub fn end(&self) {
        // SAFETY: an open job.
        unsafe { TerminateJobObject(self.0.as_raw_handle(), ENDED) };
    }

    /// Whether a process of it runs.
    pub fn is_alive(&self) -> bool {
        // SAFETY: a struct of numbers, as long as said.
        unsafe {
            let mut a: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = std::mem::zeroed();
            QueryInformationJobObject(
                self.0.as_raw_handle(),
                JobObjectBasicAccountingInformation,
                (&raw mut a).cast(),
                size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                null_mut(),
            ) != 0
                && a.ActiveProcesses > 0
        }
    }
}

/// The jobs of the groups this process started, by their first process. One of which nothing is left goes at the next
/// start: until then its number is not taken for another's.
fn groups() -> MutexGuard<'static, HashMap<u32, Arc<Job>>> {
    static GROUPS: LazyLock<Mutex<HashMap<u32, Arc<Job>>>> = LazyLock::new(Mutex::default);
    GROUPS.lock().unwrap_or_else(|e| e.into_inner())
}

fn group(pgid: i32) -> Option<Arc<Job>> {
    groups().get(&u32::try_from(pgid).ok()?).cloned()
}

/// Puts a process that was started suspended into a job of its own, and lets it run.
fn lead(pid: u32, process: RawHandle) -> io::Result<()> {
    let job = Job::new()?;
    job.add(process)?;
    let mut groups = groups();
    groups.retain(|_, j| j.is_alive());
    groups.insert(pid, Arc::new(job));
    // SAFETY: the process just started, suspended.
    let r = unsafe { NtResumeProcess(process) };
    if r < 0 {
        return Err(io::Error::other(format!("NtResumeProcess: {r:#x}")));
    }
    Ok(())
}

/// Without a window, and apart from Ctrl+C in the terminal this process may run in.
const GROUP: u32 = CREATE_SUSPENDED | CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP;

/// Keeps what this process starts from getting its own standard input and output beside the ones it is given: what
/// reads this one's output would wait for that one to end. (Command makes a copy of its own of one that is passed on.)
fn keep_stdio() {
    for h in [
        std::io::stdin().as_raw_handle(),
        std::io::stdout().as_raw_handle(),
        std::io::stderr().as_raw_handle(),
    ] {
        // SAFETY: changes only whether what this process starts gets the handle; one that is none is refused.
        unsafe { SetHandleInformation(h, HANDLE_FLAG_INHERIT, 0) };
    }
}

/// Starts `c` in a process group of its own, which `signal_group` ends as a whole.
pub fn spawn_group(c: &mut std::process::Command) -> io::Result<std::process::Child> {
    keep_stdio();
    let mut child = c.creation_flags(GROUP).spawn()?;
    if let Err(e) = lead(child.id(), child.as_raw_handle()) {
        let _ = child.kill();
        return Err(e);
    }
    Ok(child)
}

/// As `spawn_group`.
#[cfg(feature = "tokio")]
pub fn spawn_group_async(c: &mut tokio::process::Command) -> io::Result<tokio::process::Child> {
    keep_stdio();
    let mut child = c.creation_flags(GROUP).spawn()?;
    let led = match (child.id(), child.raw_handle()) {
        (Some(pid), Some(process)) => lead(pid, process),
        _ => Err(io::Error::other("no process")),
    };
    if let Err(e) = led {
        let _ = child.start_kill();
        return Err(e);
    }
    Ok(child)
}

/// Starts `c` in a session of its own, which outlives this process: without a window, and out of the job this process
/// may be in.
#[cfg(feature = "tokio")]
pub fn spawn_session(c: &mut tokio::process::Command) -> io::Result<tokio::process::Child> {
    keep_stdio();
    match c.creation_flags(GROUP | CREATE_BREAKAWAY_FROM_JOB).spawn() {
        // The job this process is in lets nothing out: then it is as it can be.
        Err(e) if e.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) => spawn_group_async(c),
        Err(e) => Err(e),
        Ok(mut child) => {
            let led = match (child.id(), child.raw_handle()) {
                (Some(pid), Some(process)) => lead(pid, process),
                _ => Err(io::Error::other("no process")),
            };
            if let Err(e) = led {
                let _ = child.start_kill();
                return Err(e);
            }
            Ok(child)
        }
    }
}

/// Starts `c` for good: without a window, out of the job this process may be in, and with no handle of this process's,
/// its own or one it was given itself: PowerShell gives what it runs the pipe its own output goes to, and what reads
/// that would wait for all that have it to end. Of `c`, its program (a whole path), arguments, folder and variables are
/// taken. Returns its process number.
pub fn spawn_apart(c: &std::process::Command) -> io::Result<u32> {
    let args: Vec<&OsStr> = c.get_args().collect();
    let (application, mut line) = super::pty::command_line(Path::new(c.get_program()), &args)?;
    let text = |s: &OsStr| s.to_string_lossy().into_owned();
    let mut env: Vec<(String, String)> = std::env::vars_os().map(|(k, v)| (text(&k), text(&v))).collect();
    for (k, v) in c.get_envs() {
        env.retain(|(name, _)| !same_variable(name, &text(k)));
        env.extend(v.map(|v| (text(k), text(v))));
    }
    let environment = super::pty::block(&env)?;
    let application = wide(application);
    let cwd = c.get_current_dir().map(wide);
    // SAFETY: a struct of numbers and of empty places.
    let mut start: STARTUPINFOW = unsafe { std::mem::zeroed() };
    start.cb = size_of::<STARTUPINFOW>() as u32;
    let mut begin = |flags: u32| -> io::Result<u32> {
        // SAFETY: as above.
        let mut started: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: every text ends with a 0 (the environment with two), and everything lives through the call.
        done(unsafe {
            CreateProcessW(
                application.as_ptr(),
                line.as_mut_ptr(),
                null(),
                null(),
                0,
                flags,
                environment.as_ptr().cast(),
                cwd.as_ref().map_or(null(), |c| c.as_ptr()),
                &start,
                &mut started,
            )
        })?;
        drop((owned(started.hThread), owned(started.hProcess)));
        Ok(started.dwProcessId)
    };
    let flags = CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP | CREATE_UNICODE_ENVIRONMENT;
    match begin(flags | CREATE_BREAKAWAY_FROM_JOB) {
        // As in spawn_session.
        Err(e) if e.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) => begin(flags),
        r => r,
    }
}

/// Ends the process group `pgid` (that of a process started with spawn_group or spawn_session), whatever `sig` is: gone
/// already is fine.
pub fn signal_group(pgid: i32, sig: i32) {
    if sig != 0
        && let Some(job) = group(pgid)
    {
        job.end();
    }
}

/// Whether something of the process group `pgid` is left.
pub fn group_alive(pgid: i32) -> bool {
    group(pgid).is_some_and(|j| j.is_alive())
}

fn open(pid: i32, rights: u32) -> Option<OwnedHandle> {
    let pid = u32::try_from(pid).ok().filter(|p| *p > 0)?;
    // SAFETY: only answers with a handle.
    owned(unsafe { OpenProcess(rights, 0, pid) }).ok()
}

/// Whether a process runs (`process.kill(pid, 0)`).
pub fn is_alive(pid: i32) -> bool {
    open(pid, PROCESS_SYNCHRONIZE)
        // SAFETY: an open process, which is not waited for.
        .is_some_and(|p| unsafe { WaitForSingleObject(p.as_raw_handle(), 0) } == WAIT_TIMEOUT)
}

/// Ends a process; nothing happens if it has ended. One that waits to be told (Told) is told, unless `sig` is SIGKILL.
pub fn signal(pid: i32, sig: i32) {
    if sig != SIGKILL && tell(pid) {
        return;
    }
    if let Some(p) = open(pid, PROCESS_TERMINATE) {
        // SAFETY: an open process.
        unsafe { TerminateProcess(p.as_raw_handle(), ENDED) };
    }
}

/// The signal that ended a process: every one that was ended from outside is said to have got SIGTERM.
pub fn signal_of(status: &ExitStatus) -> Option<i32> {
    (status.code() == Some(ENDED as i32)).then_some(SIGTERM)
}

/// The status of a process that was killed.
pub fn killed() -> ExitStatus {
    ExitStatus::from_raw(ENDED)
}

/// Runs `c` in place of this program, as far as Windows can: this one waits for it, and ends as it does. Returns only
/// when it cannot be started.
pub fn replace(c: &mut std::process::Command) -> io::Error {
    match c.status() {
        Ok(status) => std::process::exit(status.code().unwrap_or(1)),
        Err(e) => e,
    }
}

fn event_name(pid: u32) -> Vec<u16> {
    wide(format!(r"Global\gasho-end-{pid}"))
}

/// Tells the process `pid` to end; false when it does not wait to be told.
fn tell(pid: i32) -> bool {
    let Ok(pid) = u32::try_from(pid) else { return false };
    // SAFETY: the name ends with a 0; the event, if there is one, is set and closed.
    owned(unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, event_name(pid).as_ptr()) })
        .is_ok_and(|e| unsafe { SetEvent(e.as_raw_handle()) } != 0)
}

/// Waits, on a thread, until this process is told to end.
pub struct Telling(OwnedHandle);

impl Telling {
    /// From here on, `signal` tells this process, and does not end it.
    pub fn new() -> io::Result<Telling> {
        let private = Private::object()?;
        // SAFETY: the name ends with a 0, and the attributes live through the call.
        owned(unsafe { CreateEventW(private.attributes(), 1, 0, event_name(std::process::id()).as_ptr()) }).map(Telling)
    }

    pub fn wait(&self) {
        // SAFETY: an open event.
        unsafe { WaitForSingleObject(self.0.as_raw_handle(), INFINITE) };
    }
}

/// Waits until this process is told to end: by `signal`, by Ctrl+C, by the end of its console or of Windows.
#[cfg(feature = "tokio")]
pub struct Told {
    told: tokio::sync::watch::Receiver<bool>,
    c: tokio::signal::windows::CtrlC,
    r#break: tokio::signal::windows::CtrlBreak,
    close: tokio::signal::windows::CtrlClose,
    shutdown: tokio::signal::windows::CtrlShutdown,
}

#[cfg(feature = "tokio")]
impl Told {
    /// From here on, this process is not ended by them.
    pub fn new() -> io::Result<Told> {
        use tokio::signal::windows as s;
        let telling = Telling::new()?;
        let (tx, told) = tokio::sync::watch::channel(false);
        std::thread::spawn(move || {
            telling.wait();
            let _ = tx.send(true);
            // The event stays for as long as the process does.
            std::mem::forget(telling);
        });
        Ok(Told {
            told,
            c: s::ctrl_c()?,
            r#break: s::ctrl_break()?,
            close: s::ctrl_close()?,
            shutdown: s::ctrl_shutdown()?,
        })
    }

    pub async fn to_end(&mut self) {
        tokio::select! {
            _ = self.told.wait_for(|t| *t) => {}
            _ = self.c.recv() => {}
            _ = self.r#break.recv() => {}
            _ = self.close.recv() => {}
            _ = self.shutdown.recv() => {}
        }
    }
}

/// The program `name` as a whole path: as it is when it is a path, else the first of its name in the folders of `path`
/// (PATH), with each ending a program may have. What npm installs is a .cmd file, which CreateProcessW does not look
/// for.
pub fn find_program(name: &str, path: Option<&OsStr>) -> Option<PathBuf> {
    let named = Path::new(name);
    let with_endings = |file: PathBuf| {
        let mut all = vec![file.clone()];
        for e in ["exe", "com", "cmd", "bat"] {
            let mut f = file.clone().into_os_string();
            f.push(format!(".{e}"));
            all.push(f.into());
        }
        all.into_iter().find(|f| super::fs::is_program(f))
    };
    if named.components().count() > 1 || named.is_absolute() {
        return with_endings(named.to_path_buf());
    }
    std::env::split_paths(path?)
        // A folder named from where this runs is nobody's choice.
        .filter(|d| d.is_absolute())
        .find_map(|d| with_endings(d.join(named)))
}

/// Git Bash, where Claude Code looks for it: CLAUDE_CODE_GIT_BASH_PATH, else beside the git of PATH, else where Git for
/// Windows is installed. Not the bash.exe of Windows itself, which starts Linux.
pub fn git_bash() -> Option<PathBuf> {
    let set = std::env::var_os("CLAUDE_CODE_GIT_BASH_PATH").map(PathBuf::from);
    if let Some(b) = set.filter(|b| b.is_file()) {
        return Some(b);
    }
    let path = std::env::var_os("PATH");
    let beside = find_program("git", path.as_deref())
        // …\Git\cmd\git.exe, or …\Git\bin\git.exe
        .and_then(|git| Some(git.parent()?.parent()?.join(r"bin\bash.exe")));
    let installed = ["ProgramFiles", "ProgramFiles(x86)"]
        .iter()
        .filter_map(std::env::var_os)
        .map(|d| Path::new(&d).join(r"Git\bin\bash.exe"));
    let own = std::env::var_os("LOCALAPPDATA").map(|d| Path::new(&d).join(r"Programs\Git\bin\bash.exe"));
    beside.into_iter().chain(installed).chain(own).find(|b| b.is_file())
}

/// PowerShell, the shell of Windows' own terminal: 7 (pwsh) when it is installed, else the one Windows comes with.
pub fn power_shell() -> PathBuf {
    let path = std::env::var_os("PATH");
    find_program("pwsh", path.as_deref()).unwrap_or_else(|| {
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        Path::new(&root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe")
    })
}

/// What runs `line`, as the person types it into PowerShell (`shell`, SHELL, is of another system's programs), and says
/// what it says in UTF-8.
pub fn shell_command(_shell: Option<&str>, line: &str) -> std::process::Command {
    let mut c = std::process::Command::new(power_shell());
    c.args(["-NoLogo", "-NonInteractive", "-Command"]).arg(format!(
        "[Console]::OutputEncoding = [Text.Encoding]::UTF8; \
             if ($PSStyle) {{ $PSStyle.OutputRendering = 'PlainText' }}; {line}"
    ));
    c
}

/// What of the environment the system itself and its programs need: every program is started with these. Without
/// SystemRoot nothing connects, without USERPROFILE no program finds its settings, and without TEMP they write into
/// Windows' own folder.
pub const SYSTEM_VARIABLES: [&str; 33] = [
    "ALLUSERSPROFILE",
    "APPDATA",
    "CLAUDE_CODE_GIT_BASH_PATH",
    "CommonProgramFiles",
    "CommonProgramFiles(x86)",
    "CommonProgramW6432",
    "COMPUTERNAME",
    "ComSpec",
    "DriverData",
    "HOMEDRIVE",
    "HOMEPATH",
    "LOCALAPPDATA",
    "NUMBER_OF_PROCESSORS",
    "OS",
    "PATHEXT",
    "PROCESSOR_ARCHITECTURE",
    "PROCESSOR_IDENTIFIER",
    "PROCESSOR_LEVEL",
    "PROCESSOR_REVISION",
    "ProgramData",
    "ProgramFiles",
    "ProgramFiles(x86)",
    "ProgramW6432",
    "PSModulePath",
    "PUBLIC",
    "SystemDrive",
    "SystemRoot",
    "TEMP",
    "TMP",
    "USERDOMAIN",
    "USERNAME",
    "USERPROFILE",
    "windir",
];

/// Whether two names of the environment are the same one: PATH is mostly "Path".
pub fn same_variable(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// The process group a process leads: of another that is in one, none is told.
pub fn group_of(pid: i32) -> Option<i32> {
    group(pid).map(|_| pid)
}

/// What runs `line` of an agent's settings: each shell that may be there, in the order Claude Code looks for them, Git
/// Bash and PowerShell.
pub fn agent_shells(line: &OsStr) -> Vec<std::process::Command> {
    let mut all = Vec::new();
    if let Some(bash) = git_bash() {
        let mut c = std::process::Command::new(bash);
        c.arg("-c").arg(line);
        all.push(c);
    }
    for shell in ["pwsh.exe", "powershell.exe"] {
        let mut c = std::process::Command::new(shell);
        c.args(["-NoProfile", "-NonInteractive", "-Command"]).arg(line);
        all.push(c);
    }
    all
}

/// This process's standard input and output as files, which nothing else may read or write from here on.
pub fn stdio() -> (std::fs::File, std::fs::File) {
    use std::os::windows::io::{AsRawHandle, FromRawHandle};
    let (input, output) = (std::io::stdin().as_raw_handle(), std::io::stdout().as_raw_handle());
    // SAFETY: both stay open for the life of this process.
    unsafe {
        (
            std::fs::File::from_raw_handle(input),
            std::fs::File::from_raw_handle(output),
        )
    }
}

/// Sets `told` when this process is told to end.
pub fn when_told(told: &'static std::sync::atomic::AtomicBool) {
    if let Ok(telling) = Telling::new() {
        std::thread::spawn(move || {
            telling.wait();
            told.store(true, std::sync::atomic::Ordering::SeqCst);
            // The event stays for as long as the process does.
            std::mem::forget(telling);
        });
    }
}

/// What starts the program `name`: the file it is, for std looks for no ending but .exe.
pub fn program(name: &str) -> PathBuf {
    find_program(name, std::env::var_os("PATH").as_deref()).unwrap_or_else(|| name.into())
}

/// The processes there are: each one's number, and the one that started it.
fn processes() -> io::Result<Vec<(u32, u32)>> {
    // SAFETY: a snapshot of the processes; it is a handle of ours, or an error.
    let all = owned(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) })?;
    // SAFETY: a struct of numbers and a text.
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
    let mut found = Vec::new();
    // SAFETY: an open snapshot, and an entry that says how long it is.
    let mut more = unsafe { Process32FirstW(all.as_raw_handle(), &mut entry) };
    while more != 0 {
        found.push((entry.th32ProcessID, entry.th32ParentProcessID));
        // SAFETY: as above.
        more = unsafe { Process32NextW(all.as_raw_handle(), &mut entry) };
    }
    Ok(found)
}

/// The process that started this one: 0 when it is not told.
pub fn parent() -> i32 {
    let me = std::process::id();
    let all = processes().unwrap_or_default();
    all.iter().find(|(pid, _)| *pid == me).map_or(0, |(_, p)| *p as i32)
}

/// The files of the programs that run, a line each. What runs for another user is not told.
pub fn running_programs() -> io::Result<String> {
    let mut lines = String::new();
    for (pid, _) in processes()? {
        // SAFETY: only asks; the handle is closed below.
        let Ok(p) = owned(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) }) else {
            continue;
        };
        let mut text = vec![0u16; 32_768];
        let mut n = text.len() as u32;
        // SAFETY: an open process, and a buffer as long as said.
        if unsafe { QueryFullProcessImageNameW(p.as_raw_handle(), 0, text.as_mut_ptr(), &mut n) } != 0 {
            lines.push_str(&String::from_utf16_lossy(&text[..n as usize]));
            lines.push('\n');
        }
    }
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What installs gasho-daemon ends for who reads its output, whatever it was given and whatever it started.
    #[test]
    fn what_is_started_apart_holds_nothing_of_this_process() {
        use std::io::Read;
        let (mut read, write) = io::pipe().unwrap();
        // SAFETY: a handle of this test's own.
        assert!(unsafe { SetHandleInformation(write.as_raw_handle(), HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) } != 0);
        let root = std::env::var_os("SystemRoot").unwrap();
        let mut c = std::process::Command::new(Path::new(&root).join(r"System32\ping.exe"));
        c.args(["-n", "60", "127.0.0.1"]);
        let pid = spawn_apart(&c).unwrap() as i32;
        drop(write);
        let (tell, told) = std::sync::mpsc::channel();
        std::thread::spawn(move || tell.send(read.read(&mut [0; 1]).unwrap_or(0)));
        let ended = told.recv_timeout(std::time::Duration::from_secs(10));
        let ran = is_alive(pid);
        signal(pid, SIGKILL);
        assert!(ran, "it goes on");
        assert_eq!(ended, Ok(0), "the pipe ends though it goes on");
    }
}
