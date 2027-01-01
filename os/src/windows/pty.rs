// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// A program in a terminal of its own, which Windows keeps (ConPTY): what the program draws comes as a terminal's escape
// sequences, and what is typed goes to it so. The program and all it starts are in a job that ends with this process:
// nothing of a session is left when its terminal closes, or dies.
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::Mutex;

use windows_sys::Win32::System::Console::{COORD, ClosePseudoConsole, CreatePseudoConsole, HPCON, ResizePseudoConsole};
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::Threading::{
    CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT,
    GetExitCodeProcess, INFINITE, InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
    PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOEXW,
    UpdateProcThreadAttribute, WaitForSingleObject,
};

use super::process::Job;
use super::{done, owned, wide};

/// ProcThreadAttributeJobList: the process is in the job from its first moment. windows-sys does not name it.
const PROC_THREAD_ATTRIBUTE_JOB_LIST: usize = 0x0002_000D;

/// The terminal; closed once.
struct Console(Mutex<Option<HPCON>>);

impl Console {
    fn close(&self) {
        let console = self.0.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(c) = console {
            // On a thread of its own: before Windows 11 24H2 it returns only once all that was drawn is read.
            std::thread::spawn(move || {
                // SAFETY: a terminal made here, closed once.
                unsafe { ClosePseudoConsole(c) };
            });
        }
    }
}

pub struct Pty {
    console: Console,
    process: OwnedHandle,
    pub pid: u32,
    job: Job,
    input: File,
    output: File,
}

fn pipe() -> io::Result<(OwnedHandle, OwnedHandle)> {
    let (mut read, mut write) = (null_mut(), null_mut());
    // SAFETY: both are written, and owned after.
    done(unsafe { CreatePipe(&mut read, &mut write, null(), 0) })?;
    Ok((owned(read)?, owned(write)?))
}

fn coord(cols: u16, rows: u16) -> COORD {
    let side = |n: u16| i16::try_from(n.max(1)).unwrap_or(i16::MAX);
    COORD {
        X: side(cols),
        Y: side(rows),
    }
}

/// What a process is started with beside the usual: its terminal and its job.
struct Attributes(Vec<u64>);

impl Attributes {
    fn new(count: u32) -> io::Result<Attributes> {
        let mut len = 0;
        // SAFETY: asks for the length alone, which it says by failing.
        unsafe { InitializeProcThreadAttributeList(null_mut(), count, 0, &mut len) };
        let mut list = Attributes(vec![0; len.div_ceil(8)]);
        // SAFETY: the buffer is as long as it asked for.
        done(unsafe { InitializeProcThreadAttributeList(list.list(), count, 0, &mut len) })?;
        Ok(list)
    }

    fn list(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.0.as_mut_ptr().cast()
    }

    /// `value` must live until the process is started.
    fn set(&mut self, what: usize, value: *const core::ffi::c_void, len: usize) -> io::Result<()> {
        // SAFETY: the list was made for as many as are set, and the value is the caller's.
        done(unsafe { UpdateProcThreadAttribute(self.list(), 0, what, value, len, null_mut(), null()) })
    }
}

impl Drop for Attributes {
    fn drop(&mut self) {
        // SAFETY: a list that was made.
        unsafe { DeleteProcThreadAttributeList(self.list()) };
    }
}

impl Pty {
    /// Starts `file args…` in `cwd` with `env` alone, in a new terminal of this size. `file` is the whole path of a
    /// program, or of a .cmd or .bat file, which cmd.exe runs.
    pub fn spawn(
        file: &Path,
        args: &[impl AsRef<OsStr>],
        cwd: &Path,
        env: &[(String, String)],
        cols: u16,
        rows: u16,
    ) -> io::Result<Pty> {
        let args: Vec<&OsStr> = args.iter().map(AsRef::as_ref).collect();
        let (application, mut line) = command_line(file, &args)?;
        let environment = block(env)?;
        let (from_us, input) = pipe()?;
        let (output, to_us) = pipe()?;
        let mut console: HPCON = 0;
        // SAFETY: the terminal takes the two ends of the pipes as its own copies.
        let r = unsafe {
            CreatePseudoConsole(
                coord(cols, rows),
                from_us.as_raw_handle(),
                to_us.as_raw_handle(),
                0,
                &mut console,
            )
        };
        if r < 0 {
            return Err(io::Error::from_raw_os_error(r));
        }
        let held = Console(Mutex::new(Some(console)));
        let job = Job::ending_with_this()?;
        let job_handle = job.handle();
        let mut attributes = Attributes::new(2)?;
        // The terminal's number itself is the value, not a place it is at.
        attributes.set(
            PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
            console as *const core::ffi::c_void,
            size_of::<HPCON>(),
        )?;
        attributes.set(
            PROC_THREAD_ATTRIBUTE_JOB_LIST,
            (&raw const job_handle).cast(),
            size_of_val(&job_handle),
        )?;
        // SAFETY: structs of numbers and of empty places.
        let mut start: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
        start.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        // With none given, the program takes the terminal's, and not those of this process, which are files.
        start.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        start.lpAttributeList = attributes.list();
        // SAFETY: as above.
        let mut started: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: every text ends with a 0 (the environment with two), and everything lives through the call.
        done(unsafe {
            CreateProcessW(
                wide(&application).as_ptr(),
                line.as_mut_ptr(),
                null(),
                null(),
                0,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
                environment.as_ptr().cast(),
                wide(cwd).as_ptr(),
                &start.StartupInfo,
                &mut started,
            )
        })?;
        drop(owned(started.hThread));
        Ok(Pty {
            console: held,
            process: owned(started.hProcess)?,
            pid: started.dwProcessId,
            job,
            input: File::from(input),
            output: File::from(output),
        })
    }

    /// What is typed into the program goes here.
    pub fn input(&self) -> io::Result<File> {
        self.input.try_clone()
    }

    /// What the program draws comes from here; it ends after the terminal is closed.
    pub fn output(&self) -> io::Result<File> {
        self.output.try_clone()
    }

    pub fn resize(&self, cols: u16, rows: u16) {
        if let Some(c) = *self.console.0.lock().unwrap_or_else(|e| e.into_inner()) {
            // SAFETY: an open terminal.
            unsafe { ResizePseudoConsole(c, coord(cols, rows)) };
        }
    }

    /// Waits for the program's end: its exit code.
    pub fn wait(&self) -> i32 {
        let mut code = 0;
        // SAFETY: an open process.
        unsafe {
            WaitForSingleObject(self.process.as_raw_handle(), INFINITE);
            GetExitCodeProcess(self.process.as_raw_handle(), &mut code);
        }
        code as i32
    }

    /// Closes the terminal: what runs in it is told so (CTRL_CLOSE_EVENT), as by SIGHUP, and has some seconds to end.
    pub fn close(&self) {
        self.console.close();
    }

    /// Ends the program, and everything it started.
    pub fn kill(&self) {
        self.job.end();
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        self.kill();
        self.close();
    }
}

/// The environment as CreateProcessW takes it: NAME=value, each with a 0 at its end, in the order of the names, and
/// one more 0.
pub(super) fn block(env: &[(String, String)]) -> io::Result<Vec<u16>> {
    let mut vars: Vec<(String, &str, &str)> = Vec::new();
    for (k, v) in env {
        if k.is_empty() || k.contains('\0') || v.contains('\0') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("the variable {k:?}"),
            ));
        }
        // Names that differ by their case alone are one: the last is taken.
        let key = k.to_uppercase();
        vars.retain(|(known, _, _)| *known != key);
        vars.push((key, k, v));
    }
    vars.sort_by(|a, b| a.0.cmp(&b.0));
    let mut out: Vec<u16> = Vec::new();
    for (_, k, v) in vars {
        out.extend(format!("{k}={v}").encode_utf16());
        out.push(0);
    }
    if out.is_empty() {
        out.push(0);
    }
    out.push(0);
    Ok(out)
}

fn invalid(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, what.to_string())
}

const QUOTE: u16 = b'"' as u16;
const BACKSLASH: u16 = b'\\' as u16;
const SPACE: u16 = b' ' as u16;

/// The program to start and its command line, with a 0 at its end: for a .cmd or .bat file, cmd.exe with what runs it.
/// As std's Command makes them (library/std/src/sys/args/windows.rs), which takes no terminal.
pub(super) fn command_line(file: &Path, args: &[&OsStr]) -> io::Result<(OsString, Vec<u16>)> {
    if args.iter().any(|a| a.encode_wide().any(|c| c == 0)) {
        return Err(invalid("an argument with a 0"));
    }
    let batch = file
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"));
    let mut line: Vec<u16> = Vec::new();
    if !batch {
        line.push(QUOTE);
        line.extend(file.as_os_str().encode_wide());
        line.push(QUOTE);
        for a in args {
            line.push(SPACE);
            push_arg(&mut line, a);
        }
        line.push(0);
        return Ok((file.into(), line));
    }
    let script: Vec<u16> = file.as_os_str().encode_wide().collect();
    if script.contains(&QUOTE) || script.last() == Some(&BACKSLASH) {
        return Err(invalid("a batch file with such a name cannot be run"));
    }
    line.extend("cmd.exe /e:ON /v:OFF /d /c \"\"".encode_utf16());
    line.extend(script);
    line.push(QUOTE);
    for a in args {
        // cmd.exe ends the command at a new line.
        if a.encode_wide().any(|c| c == u16::from(b'\n') || c == u16::from(b'\r')) {
            return Err(invalid("a batch file takes no argument of more than one line"));
        }
        line.push(SPACE);
        push_batch_arg(&mut line, a);
    }
    line.push(QUOTE);
    line.push(0);
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    Ok((Path::new(&root).join(r"System32\cmd.exe").into(), line))
}

/// An argument as CommandLineToArgvW and the C runtime read it.
fn push_arg(line: &mut Vec<u16>, arg: &OsStr) {
    let arg: Vec<u16> = arg.encode_wide().collect();
    let quote = arg.is_empty() || arg.iter().any(|c| *c == SPACE || *c == u16::from(b'\t'));
    if quote {
        line.push(QUOTE);
    }
    let mut backslashes = 0;
    for c in arg {
        if c == BACKSLASH {
            backslashes += 1;
        } else {
            if c == QUOTE {
                // Twice as many before a quote, and one for the quote.
                line.extend(std::iter::repeat_n(BACKSLASH, backslashes + 1));
            }
            backslashes = 0;
        }
        line.push(c);
    }
    if quote {
        line.extend(std::iter::repeat_n(BACKSLASH, backslashes));
        line.push(QUOTE);
    }
}

/// An argument as cmd.exe passes it on to a batch file, without reading anything of it itself.
fn push_batch_arg(line: &mut Vec<u16>, arg: &OsStr) {
    let arg: Vec<u16> = arg.encode_wide().collect();
    let plain = |c: u16| {
        char::from_u32(c.into())
            .is_none_or(|c| !c.is_ascii() || c.is_ascii_alphanumeric() || r"#$*+-./:?@\_".contains(c))
    };
    let quote = arg.is_empty() || arg.last() == Some(&BACKSLASH) || !arg.iter().all(|c| plain(*c));
    if quote {
        line.push(QUOTE);
    }
    let mut backslashes = 0;
    for c in arg {
        if c == BACKSLASH {
            backslashes += 1;
        } else {
            if c == QUOTE {
                line.extend(std::iter::repeat_n(BACKSLASH, backslashes));
                line.push(QUOTE);
            } else if c == u16::from(b'%') {
                // Expands to nothing, and keeps the % from starting the name of a variable.
                line.extend("%%cd:~,".encode_utf16());
            }
            backslashes = 0;
        }
        line.push(c);
    }
    if quote {
        line.extend(std::iter::repeat_n(BACKSLASH, backslashes));
        line.push(QUOTE);
    }
}

/// The text of a command line made here (for the tests and the log).
pub fn shown(line: &[u16]) -> String {
    OsString::from_wide(line)
        .to_string_lossy()
        .trim_end_matches('\0')
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(file: &str, args: &[&str]) -> String {
        let args: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
        shown(&command_line(Path::new(file), &args).unwrap().1)
    }

    #[test]
    fn a_program_gets_its_arguments_as_they_are() {
        assert_eq!(
            line(r"C:\a b\x.exe", &["", "a", "a b", r#"say "hi""#, r"C:\d e\"]),
            r#""C:\a b\x.exe" "" a "a b" "say \"hi\"" "C:\d e\\""#
        );
    }

    #[test]
    fn a_batch_file_runs_by_cmd_and_cmd_reads_nothing_of_the_arguments() {
        assert_eq!(
            line(r"C:\n\x.cmd", &["--a", "b&c", "%PATH%", r#"{"k":1}"#]),
            r#"cmd.exe /e:ON /v:OFF /d /c ""C:\n\x.cmd" --a "b&c" "%%cd:~,%PATH%%cd:~,%" "{""k"":1}"""#
        );
        assert!(command_line(Path::new("x.cmd"), &[OsStr::new("a\nb")]).is_err());
    }

    #[test]
    fn the_environment_is_sorted_and_has_each_name_once() {
        let env = |v: &[(&str, &str)]| {
            let v: Vec<_> = v.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
            String::from_utf16(&block(&v).unwrap()).unwrap()
        };
        assert_eq!(
            env(&[("b", "2"), ("Path", "x"), ("A", "1"), ("PATH", "y")]),
            "A=1\0b=2\0PATH=y\0\0"
        );
        assert_eq!(env(&[]), "\0\0");
    }
}
