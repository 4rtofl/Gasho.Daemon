// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What several parts use: the log, time, text clipped as TypeScript counts it, paths, and running a command (util.ts,
// exec.ts and the execFile calls of 4rtofl/Gasho.Legacy's apps/daemon/src).
//
// Nearly every module uses this one, js.rs and env_file.rs, so these three use no other module of gasho-daemon (their
// tests aside): what needs to know of sessions, agents or accounts goes to the module that has them.
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gasho_log::{Level, Redactor};
use gasho_os::process;
use serde_json::Value;
use tokio::io::AsyncReadExt;
use tokio::process::Command;

/// Milliseconds since the epoch (`Date.now()`).
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// `new Date(ms).toISOString()`: 2026-12-01T09:30:00.000Z.
pub fn iso_time(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let (days, rest) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Howard Hinnant's days_from_civil, backwards.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60,
        ms.rem_euclid(1000)
    )
}

/// The daemon's log line: on stdout, as util.ts's `log` prints it, and in the files of the log (docs/logs.md) without
/// what is put `aside`. Its level is told from its words (`level_of`). The tests also find it in LOGGED, and as the files
/// have it in KEPT.
#[macro_export]
macro_rules! log {
    ($($arg:tt)*) => { $crate::util::write_log(None, module_path!(), &format!($($arg)*)) };
}

/// `log!` as a warning, whatever its words.
#[macro_export]
macro_rules! log_warn {
    ($($arg:tt)*) => { $crate::util::write_log(Some(gasho_log::Level::Warn), module_path!(), &format!($($arg)*)) };
}

/// `log!` as an error.
#[macro_export]
macro_rules! log_error {
    ($($arg:tt)*) => { $crate::util::write_log(Some(gasho_log::Level::Error), module_path!(), &format!($($arg)*)) };
}

/// A line for stdout alone, and not for one that is kept (KEPT_STDOUT): one that came from outside whole, as a plugin's
/// output.
#[macro_export]
macro_rules! log_local {
    ($($arg:tt)*) => { $crate::util::show_log(&format!($($arg)*)) };
}

/// What `aside` and `filed` put around a text: noncharacters, which no text has.
const ASIDE: [char; 2] = ['\u{fdd0}', '\u{fdd1}'];
const FILED: [char; 2] = ['\u{fdd2}', '\u{fdd3}'];

/// `text` as a part of a line between these marks, without any mark in it.
fn between(marks: [char; 2], text: &str) -> String {
    let marked = |c: char| ASIDE.contains(&c) || FILED.contains(&c);
    format!("{}{}{}", marks[0], text.replace(marked, ""), marks[1])
}

/// A part of a line of the log that stdout shows and the files do not keep ("…" in its place): what was said in a
/// conversation or typed into one, the names made from it, as a session's, and what another program, a plugin or a server
/// says, which may have any of it. Nothing in its form tells it from what may be kept.
pub fn aside(text: impl std::fmt::Display) -> String {
    between(ASIDE, &shown(&text.to_string()))
}

/// A part of a line of the log that the files have and stdout does not, whose lines stay as they were before there were
/// files: what stands for a part put `aside`, as the id of a session or the exit code of a command.
pub fn filed(text: impl std::fmt::Display) -> String {
    between(FILED, &shown_and_kept(&text.to_string()).1)
}

/// A session, or an automation, in a line of the log that has its name and its id: the files do not keep its name.
pub fn named(name: &str, id: &str) -> String {
    format!("{} ({id})", aside(name))
}

/// A session, or an automation, in a line of the log that has its name alone: the files have its id.
pub fn by_name(name: &str, id: &str) -> String {
    format!("{}{}", aside(name), filed(format!(" ({id})")))
}

/// A session's terminal in a line of the log: its name holds the start of the session's (managed::terminal_name), which
/// the files do not keep, and an end of its own.
pub fn terminal_label(terminal: &str) -> String {
    match terminal.strip_prefix("gasho-").and_then(|t| t.rsplit_once('-')) {
        Some((name, end)) => format!("gasho-{}-{end}", aside(name)),
        None => aside(terminal),
    }
}

/// What was being done as `e` failed, for a line of the log: the files have `stage` before `e`, which may keep nothing of
/// what another program said but a code.
pub fn at_stage(stage: &str, e: impl std::fmt::Display) -> String {
    format!("{}{e}", filed(format!("{stage}: ")))
}

/// Why JSON could not be read, in a line of the log. What does not fit the type it is read as is quoted, and may be
/// anything the JSON has: the files of the log have where it is.
pub fn json_error(e: &serde_json::Error) -> String {
    if !e.is_data() {
        return e.to_string();
    }
    // A value read already, and not a text, has no lines.
    let at = match e.line() {
        0 => String::new(),
        line => format!(", at line {line} column {}", e.column()),
    };
    format!("{}{}", aside(e), filed(format!(" (a value that does not fit{at})")))
}

/// Why it panicked, in a line of the log: the files do not keep the text that std quotes when it could not be cut where
/// it was asked to. (gasho-log leaves it out of the line of the panic itself.)
pub fn panic_reason(reason: &str) -> String {
    let told = gasho_log::without_quoted(reason);
    match &reason[told.len()..] {
        "" => reason.into(),
        quoted => format!("{told}{}", aside(quoted)),
    }
}

/// A text with parts put `aside` or `filed`, as a person sees it.
pub fn shown(text: &str) -> String {
    shown_and_kept(text).0
}

/// A line of the log as its files keep it.
#[cfg(test)]
pub fn kept(line: &str) -> String {
    shown_and_kept(line).1
}

/// A line of the log as stdout shows it, and as the files keep it. Of a text that was cut, a part may have lost its end.
pub fn shown_and_kept(line: &str) -> (String, String) {
    let mut shown = String::with_capacity(line.len());
    let mut kept = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(at) = rest.find([ASIDE[0], FILED[0]]) {
        let (before, marked) = rest.split_at(at);
        shown.push_str(before);
        kept.push_str(before);
        let is_aside = marked.starts_with(ASIDE[0]);
        let [start, end] = if is_aside { ASIDE } else { FILED };
        let marked = &marked[start.len_utf8()..];
        let (part, after) = marked.split_once(end).unwrap_or((marked, ""));
        if is_aside {
            shown.push_str(part);
            kept.push('…');
        } else {
            kept.push_str(part);
        }
        rest = after;
    }
    shown.push_str(rest);
    kept.push_str(rest);
    (shown, kept)
}

/// The words of a line that tells of a failure.
const FAILURES: [&str; 14] = [
    "could not ",
    "cannot ",
    "failed",
    "refused",
    "rejected",
    "did not start",
    "did not take",
    "did not tell",
    "does not run",
    "gave no ",
    "not sent",
    "nothing came from",
    "disconnected",
    "too large",
];

/// The level of a line, from its words: a warning when it tells of a failure.
fn level_of(line: &str) -> Level {
    if FAILURES.iter().any(|w| line.contains(w)) {
        Level::Warn
    } else {
        Level::Info
    }
}

/// Set in `run` when stdout is a plain file (runlog.rs), as launchd's is: what is on it is kept, so it has the lines as
/// the files of the log have them, also with those turned off. This hides their secrets then.
pub static KEPT_STDOUT: OnceLock<Redactor> = OnceLock::new();

/// Writes a line of `log!`, from `module`.
pub fn write_log(level: Option<Level>, module: &str, line: &str) {
    let (shown, kept) = shown_and_kept(line);
    write_log_as(level, module, &shown, &kept);
}

/// A line that stdout has as `shown`, and the files in other words, as `kept`.
pub fn write_log_as(level: Option<Level>, module: &str, shown: &str, kept: &str) {
    let level = level.unwrap_or_else(|| level_of(kept));
    let from = module.split_once("::").map_or("main", |(_, m)| m);
    #[cfg(test)]
    {
        // A test that failed while it looked at them does not have the others fail too.
        let logged = LOGGED.lock();
        logged.unwrap_or_else(|e| e.into_inner()).push(shown.into());
        let all = KEPT.lock();
        all.unwrap_or_else(|e| e.into_inner())
            .push((level, from.into(), kept.into()));
    }
    let secrets = KEPT_STDOUT.get();
    let shown = if secrets.is_some() { kept } else { shown };
    match (gasho_log::global(), secrets) {
        (Some(log), _) => log.write_as(level, from, kept, shown),
        (None, Some(secrets)) => print_log(&secrets.redact(shown)),
        (None, None) => print_log(shown),
    }
}

/// Shows a line of `log_local!`.
pub fn show_log(line: &str) {
    let line = shown(line);
    #[cfg(test)]
    LOGGED.lock().unwrap_or_else(|e| e.into_inner()).push(line.clone());
    if KEPT_STDOUT.get().is_some() {
        return;
    }
    match gasho_log::global() {
        Some(log) => log.only_mirror(level_of(&line), &line),
        None => print_log(&line),
    }
}

/// Prints a line of the log, without files of it: in every command but `run`, and in `run` with them turned off
/// (runlog.rs). One that cannot be written (stdout is on a full disk) is dropped: println! panics then, and the release
/// build aborts on a panic.
pub fn print_log(line: &str) {
    let line = format!("{} [gasho-daemon] {line}\n", iso_time(now_ms()));
    // The test harness keeps what print! writes with the test, but not what is written to stdout itself.
    #[cfg(test)]
    print!("{line}");
    #[cfg(not(test))]
    {
        use std::io::Write;
        let _ = std::io::stdout().write_all(line.as_bytes());
    }
}

/// Every line logged so far by the tests running in this process (all of them, at once), as stdout shows it: for those
/// that check that something is never logged.
#[cfg(test)]
pub static LOGGED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// LOGGED, as the files of the log keep it: the level, from where, and the text.
#[cfg(test)]
pub static KEPT: std::sync::Mutex<Vec<(Level, String, String)>> = std::sync::Mutex::new(Vec::new());

/// The lines of LOGGED with `what`.
#[cfg(test)]
pub fn shown_with(what: &str) -> Vec<String> {
    let all = LOGGED.lock().unwrap_or_else(|e| e.into_inner());
    all.iter().filter(|l| l.contains(what)).cloned().collect()
}

/// The lines of KEPT with `what`.
#[cfg(test)]
pub fn kept_with(what: &str) -> Vec<String> {
    let all = KEPT.lock().unwrap_or_else(|e| e.into_inner());
    all.iter()
        .map(|(_, _, l)| l)
        .filter(|l| l.contains(what))
        .cloned()
        .collect()
}

/// Checks that `line` was logged with `why`, which ends with what an agent offers, and that the files of the log have it
/// without that.
#[cfg(all(test, unix))]
pub fn assert_logged_without_offers(line: &str, why: &str) {
    let (before, offered) = why.rsplit_once("のは ").unwrap_or_else(|| panic!("{why}"));
    assert!(offered.contains('・') && offered.ends_with(" です。"), "{why}");
    assert_logged(&format!("{line} {why}"), &format!("{line} {before}のは … です。"));
}

/// Checks that stdout has had the line `shown`, and the files of the log the line `kept`.
#[cfg(test)]
pub fn assert_logged(shown: &str, kept: &str) {
    for (place, line, all) in [
        ("stdout has", shown, shown_with("")),
        ("the files have", kept, kept_with("")),
    ] {
        let last = &all[all.len().saturating_sub(40)..];
        assert!(
            all.iter().any(|l| l == line),
            "{place} no {line:?}, and last: {last:#?}"
        );
    }
}

/// The end of a test's program (sh) whose stderr a test needs: it goes past this only once what it wrote there before has
/// been read, as no pipe holds so much. `plan_usage::run_claude` does not wait for what is not read when it ends.
#[cfg(all(test, unix))]
pub const UNTIL_READ: &str = "head -c 200000 /dev/zero | tr '\\0' ' ' >&2";

/// Writes `text` to `file`, as a program that a test runs at once. Another process writes it: what this one has open to
/// write, a child that another test starts has open too, until its exec, and Linux runs no program that is open to
/// write ("Text file busy", 4rtofl/Gasho.Epic#1590).
#[cfg(all(test, windows))]
pub fn write_program(file: &Path, text: &str) {
    std::fs::write(file, text).unwrap();
}

#[cfg(all(test, unix))]
pub fn write_program(file: &Path, text: &str) {
    use std::io::Write;
    let mut sh = std::process::Command::new("/bin/sh")
        .args(["-c", r#"cat > "$1" && chmod 755 "$1""#, "sh"])
        .arg(file)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    sh.stdin.take().unwrap().write_all(text.as_bytes()).unwrap();
    assert!(sh.wait().unwrap().success(), "{}", file.display());
}

/// Runs the test `name` of `module` (module_path!()) again, in a process that writes at most `blocks` blocks of a file
/// (ulimit -f; with 0 it makes files, but writes not one byte): the write past them fails, as on a full disk, or ends
/// the process with `cut_short` (SIGXFSZ). `folder`, a variable and its value, tells the test that it is that process.
#[cfg(all(test, unix))]
pub fn test_again_with_little_room(
    module: &str,
    name: &str,
    blocks: u32,
    cut_short: bool,
    folder: (&str, &Path),
) -> std::process::Output {
    let trap = if cut_short { "" } else { "trap '' XFSZ; " };
    let (_, module) = module.split_once("::").unwrap();
    std::process::Command::new("sh")
        .arg("-c")
        .arg(format!("{trap}ulimit -f {blocks}; exec \"$0\" \"$@\""))
        .arg(std::env::current_exe().unwrap())
        .args(["--exact", &format!("{module}::{name}")])
        .env(folder.0, folder.1)
        .output()
        .unwrap()
}

/// Whether this is the process of the test `name` of `module` (module_path!()) alone: if not, runs it again in one, and
/// fails as it does. What the other tests open and start then does not count.
#[cfg(test)]
pub fn test_is_alone(module: &str, name: &str) -> bool {
    const ALONE: &str = "GASHO_TEST_ALONE";
    if std::env::var_os(ALONE).is_some() {
        return true;
    }
    let (_, module) = module.split_once("::").unwrap();
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &format!("{module}::{name}")])
        .env(ALONE, "1")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stdout);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success() && said.contains("1 passed"), "{said}{err}");
    false
}

/// For sh: a line for each descriptor it has besides its stdin, stdout and stderr, with its number and what it is (p: a
/// pipe, t: a terminal, o: another).
#[cfg(all(test, unix))]
pub const SAY_HELD: &str = "i=3; while [ $i -lt 100 ]; do if [ -e /dev/fd/$i ]; then \
    if [ -p /dev/fd/$i ]; then echo $i p; elif [ -t $i ]; then echo $i t; else echo $i o; fi; \
    fi; i=$((i+1)); done";

/// `path`, written as an absolute one of Unix, as an absolute one of this system, for the tests.
#[cfg(test)]
pub fn here(path: &str) -> String {
    if cfg!(windows) {
        gasho_os::fs::native(&format!("C:{path}"))
    } else {
        path.into()
    }
}

/// The soft limit of open files that the daemon runs with. launchd starts a service with 256, and the pipes of the
/// agents' commands started at once go past it now and then; setting it here raises it under a plist written before.
#[cfg(unix)]
const OPEN_FILES: libc::rlim_t = 4096;

/// The soft limit of open files to set, from the soft and hard ones now: OPEN_FILES, within the hard one, and never
/// lower than it is.
#[cfg(unix)]
fn raised_open_files(soft: libc::rlim_t, hard: libc::rlim_t) -> Option<libc::rlim_t> {
    let to = OPEN_FILES.min(hard);
    (to > soft).then_some(to)
}

/// Raises this process's soft limit of open files (what it starts inherits it): the limit before and after, or None
/// when it is already that high.
#[cfg(unix)]
pub fn raise_open_files() -> Result<Option<(libc::rlim_t, libc::rlim_t)>, String> {
    let mut l = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: getrlimit(2) and setrlimit(2) with a struct of ours.
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut l) } != 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    let Some(to) = raised_open_files(l.rlim_cur, l.rlim_max) else {
        return Ok(None);
    };
    let from = l.rlim_cur;
    l.rlim_cur = to;
    if unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &l) } != 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    Ok(Some((from, to)))
}

/// The length of a text as JavaScript counts it (UTF-16 code units).
pub fn js_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// `clip` of util.ts: the first `max` UTF-16 code units and how many more there were. A character cut in half (an
/// emoji at the end) becomes U+FFFD, where TypeScript would keep half of it.
pub fn clip(s: &str, max: usize) -> String {
    let len = js_len(s);
    if len <= max {
        return s.to_string();
    }
    let head: Vec<u16> = s.encode_utf16().take(max).collect();
    format!("{}… (+{} chars)", String::from_utf16_lossy(&head), len - max)
}

/// `str` of util.ts: the value when it is a string.
pub fn str_of(v: Option<&Value>) -> Option<&str> {
    v.and_then(Value::as_str)
}

/// A field of an object that is a non-empty string (where TypeScript tests it with `if (s)`).
pub fn non_empty<'a>(o: &'a Value, key: &str) -> Option<&'a str> {
    str_of(o.get(key)).filter(|s| !s.is_empty())
}

/// `inputSummary` of util.ts: the most telling field of a tool input, else the input as JSON, clipped.
pub fn input_summary(input: Option<&Value>, max: usize) -> String {
    let Some(i @ Value::Object(o)) = input else {
        return String::new();
    };
    let pick = [
        "command",
        "file_path",
        "path",
        "pattern",
        "url",
        "query",
        "description",
        "prompt",
    ]
    .iter()
    .find_map(|k| o.get(*k).filter(|v| !v.is_null()));
    match pick {
        Some(Value::String(s)) => clip(s, max),
        _ => clip(&crate::js::stringify(i), max),
    }
}

/// `os.tmpdir()`.
#[cfg(windows)]
pub fn tmp_dir() -> PathBuf {
    std::env::temp_dir().components().collect()
}

/// `os.tmpdir()`: TMPDIR without its trailing slash, else /tmp.
#[cfg(unix)]
pub fn tmp_dir() -> PathBuf {
    match std::env::var("TMPDIR") {
        Ok(t) if !t.is_empty() => {
            let trimmed = t.trim_end_matches('/');
            PathBuf::from(if trimmed.is_empty() { "/" } else { trimmed })
        }
        _ => PathBuf::from("/tmp"),
    }
}

/// `os.homedir()`.
pub fn home_dir() -> PathBuf {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(gasho_os::fs::root()))
}

/// `path.resolve(p)`: absolute, without `.` and `..`, as text (no symbolic link is followed).
pub fn resolve(p: &Path) -> PathBuf {
    let joined = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(p)
    };
    let mut out = PathBuf::from(if cfg!(windows) { "" } else { "/" });
    for c in gasho_os::fs::plain(&joined).components() {
        match c {
            // "C:", and the "\\" after it.
            Component::Prefix(_) | Component::RootDir if cfg!(windows) => out.push(c),
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(n) => out.push(n),
            _ => {}
        }
    }
    out
}

/// `path.relative(from, to)`, both made absolute first.
pub fn relative(from: &Path, to: &Path) -> PathBuf {
    let (from, to) = (resolve(from), resolve(to));
    let f: Vec<_> = from.components().collect();
    let t: Vec<_> = to.components().collect();
    let common = f.iter().zip(&t).take_while(|(a, b)| a == b).count();
    let mut out = PathBuf::new();
    for _ in common..f.len() {
        out.push("..");
    }
    for c in &t[common..] {
        out.push(c);
    }
    out
}

/// `isInside` of statusline.ts: whether `dir` is `root` or inside it.
pub fn is_inside(dir: &Path, root: &Path) -> bool {
    let rel = relative(root, dir);
    let first = rel.components().next();
    rel.as_os_str().is_empty() || !matches!(first, Some(Component::ParentDir)) && !rel.is_absolute()
}

/// How a command that was run failed: as Node.js's child_process tells it.
#[derive(Debug, Default)]
pub struct RunError {
    /// The command could not be started because it is not there (ENOENT).
    pub not_found: bool,
    /// It was stopped: it took too long, or wrote too much. Read by the parts that tell gh's errors.
    #[allow(dead_code)]
    pub killed: bool,
    #[allow(dead_code)]
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub message: String,
    /// It was not started: `message` is the system's.
    pub unstarted: bool,
}

impl RunError {
    /// It, in a line of the log: its message has what the command was given and said, so the files have how it ended.
    pub fn logged(&self) -> String {
        self.logged_as(&self.message)
    }

    /// `logged`, with `text` for its message.
    pub fn logged_as(&self, text: impl std::fmt::Display) -> String {
        if self.unstarted {
            return text.to_string();
        }
        let how = match self.code {
            _ if self.killed => "stopped, as it took too long or wrote too much".to_string(),
            Some(code) => format!("exit code {code}"),
            None => "no exit code".to_string(),
        };
        format!("{}{}", aside(text), filed(format!(" ({how})")))
    }
}

/// How to run a command (execFile's options, and exec.ts's).
pub struct Run<'a> {
    pub cwd: Option<&'a Path>,
    pub timeout: Duration,
    pub max_buffer: usize,
    pub env: &'a [(&'a str, &'a str)],
    /// In a process group of its own, stopped as a whole (exec.ts); else only the command is stopped (execFile).
    pub own_group: bool,
    /// With `env` only, not this process's environment (execFile's `env`).
    pub clear_env: bool,
    /// Written to its stdin, which is then closed; without it, its stdin is empty.
    pub stdin: Option<&'a [u8]>,
}

impl Default for Run<'_> {
    fn default() -> Self {
        Run {
            cwd: None,
            timeout: Duration::from_secs(30),
            max_buffer: 1024 * 1024,
            env: &[],
            own_group: false,
            clear_env: false,
            stdin: None,
        }
    }
}

fn signal(pid: Option<u32>, group: bool, sig: i32) {
    if let Some(pid) = pid {
        let pid = pid as i32;
        if group {
            process::signal_group(pid, sig);
        } else {
            process::signal(pid, sig);
        }
    }
}

/// Runs `cmd args…` without a shell: its stdout when it ends with 0, else why not. Over `timeout` or `max_buffer` of
/// output, it gets SIGTERM (its group, with `own_group`), and SIGKILL 5 s later.
pub async fn run(cmd: &str, args: &[&str], o: &Run<'_>) -> Result<String, RunError> {
    run_both(cmd, args, o).await.map(|(stdout, _)| stdout)
}

/// `run`, with what the command wrote to stderr too when it ends with 0.
pub async fn run_both(cmd: &str, args: &[&str], o: &Run<'_>) -> Result<(String, String), RunError> {
    let mut c = Command::new(process::program(cmd));
    c.args(args)
        .stdin(if o.stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(cwd) = o.cwd {
        c.current_dir(cwd);
    }
    if o.clear_env {
        c.env_clear();
    }
    for (k, v) in o.env {
        c.env(k, v);
    }
    let started = if o.own_group {
        process::spawn_group_async(&mut c)
    } else {
        c.spawn()
    };
    let mut child = match started {
        Ok(child) => child,
        Err(e) => {
            return Err(RunError {
                not_found: e.kind() == std::io::ErrorKind::NotFound,
                message: format!("{cmd}: {e}"),
                unstarted: true,
                ..RunError::default()
            });
        }
    };
    let pid = child.id();
    // Written while its output is read, so that a command that answers before reading all of it does not stop both.
    if let (Some(input), Some(mut stdin)) = (o.stdin, child.stdin.take()) {
        let input = input.to_vec();
        tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            let _ = stdin.write_all(&input).await;
        });
    }
    let (mut out, mut err) = (child.stdout.take(), child.stderr.take());
    let read = async {
        let (mut o_buf, mut e_buf) = (Vec::new(), Vec::new());
        let (mut o_done, mut e_done) = (out.is_none(), err.is_none());
        let mut chunk_o = [0u8; 8192];
        let mut chunk_e = [0u8; 8192];
        while !(o_done && e_done) {
            tokio::select! {
                r = async { out.as_mut().unwrap().read(&mut chunk_o).await }, if !o_done => match r {
                    Ok(0) | Err(_) => o_done = true,
                    Ok(n) => o_buf.extend_from_slice(&chunk_o[..n]),
                },
                r = async { err.as_mut().unwrap().read(&mut chunk_e).await }, if !e_done => match r {
                    Ok(0) | Err(_) => e_done = true,
                    Ok(n) => e_buf.extend_from_slice(&chunk_e[..n]),
                },
            }
            if o_buf.len() + e_buf.len() > o.max_buffer {
                return (o_buf, e_buf, true);
            }
        }
        (o_buf, e_buf, false)
    };
    let (stdout, stderr, killed, status) = match tokio::time::timeout(o.timeout, read).await {
        Ok((so, se, too_much)) => {
            if too_much {
                signal(pid, o.own_group, process::SIGTERM);
            }
            let status = wait_or_kill(&mut child, pid, o.own_group).await;
            (so, se, too_much, status)
        }
        Err(_) => {
            signal(pid, o.own_group, process::SIGTERM);
            let status = wait_or_kill(&mut child, pid, o.own_group).await;
            (Vec::new(), Vec::new(), true, status)
        }
    };
    let stdout = String::from_utf8_lossy(&stdout).into_owned();
    let stderr = String::from_utf8_lossy(&stderr).into_owned();
    match status {
        Some(0) if !killed => Ok((stdout, stderr)),
        code => Err(RunError {
            killed,
            code,
            message: format!("Command failed: {cmd} {}\n{stderr}", args.join(" ")),
            stdout,
            stderr,
            ..RunError::default()
        }),
    }
}

/// Waits for a child that was asked to end, killing it (or its group) when it has not ended in 5 s.
async fn wait_or_kill(child: &mut tokio::process::Child, pid: Option<u32>, group: bool) -> Option<i32> {
    match tokio::time::timeout(Duration::from_secs(5), child.wait()).await {
        Ok(Ok(s)) => s.code(),
        _ => {
            signal(pid, group, process::SIGKILL);
            child.wait().await.ok().and_then(|s| s.code())
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    // 4rtofl/Gasho.Daemon#637: what was said in a conversation is not told from what may be kept by its form.
    #[test]
    fn what_is_put_aside_is_shown_and_is_not_kept() {
        let name = aside("Merger with Contoso");
        crate::log!("removed session {name} (s-aside-1); closed its terminal {}", "t1");
        let shown = LOGGED.lock().unwrap().clone();
        assert!(shown.contains(&"removed session Merger with Contoso (s-aside-1); closed its terminal t1".to_string()));
        let kept = |of: &str| {
            let all = KEPT.lock().unwrap();
            all.iter().find(|(_, _, l)| l.contains(of)).cloned()
        };
        let (level, from, text) = kept("s-aside-1").unwrap();
        assert_eq!(text, "removed session … (s-aside-1); closed its terminal t1");
        assert_eq!((level, from.as_str()), (Level::Info, "util::tests"));

        // Whole lines, and a part that holds the marks itself: nothing of it gets out.
        crate::log_local!("a plugin says s-aside-2");
        assert!(LOGGED.lock().unwrap().iter().any(|l| l == "a plugin says s-aside-2"));
        assert!(kept("s-aside-2").is_none());
        let marked = aside(format!("a{}b{}c", aside("x"), aside("y")));
        crate::log!("s-aside-3 {marked} d");
        assert_eq!(kept("s-aside-3").unwrap().2, "s-aside-3 … d");
        assert_eq!(shown_and_kept(&marked), ("axbyc".to_string(), "…".to_string()));
        // Marks that came with the text from outside end nothing.
        let outside = aside("a\u{fdd1}b\u{fdd3}c");
        assert_eq!(shown_and_kept(&outside), ("abc".to_string(), "…".to_string()));
        assert_eq!(
            shown_and_kept("nothing aside"),
            ("nothing aside".into(), "nothing aside".into())
        );
    }

    #[test]
    fn what_is_filed_is_in_the_files_alone_also_within_what_is_put_aside() {
        let both = |line: &str| {
            let (shown, kept) = shown_and_kept(line);
            [shown, kept]
        };
        let name = by_name("Merger", "s-1");
        assert_eq!(
            both(&format!("\"{name}\" ended")),
            ["\"Merger\" ended", "\"… (s-1)\" ended"]
        );
        assert_eq!(both(&aside(&name)), ["Merger", "…"]);
        assert_eq!(both(&filed(&name)), ["", "… (s-1)"]);
        // Cut before the end of a part.
        let cut = |marked: String| marked[..marked.len() - ASIDE[1].len_utf8() - 1].to_string();
        assert_eq!(both(&cut(aside("Merger"))), ["Merge", "…"]);
        assert_eq!(both(&cut(filed("s-1"))), ["", "s-"]);
    }

    // 4rtofl/Gasho.Daemon#637: a command's error has what it was given and said.
    #[tokio::test]
    async fn the_files_of_the_log_have_how_a_command_ended_and_not_what_it_said() {
        let sh = async |script: &str| {
            let o = Run {
                timeout: Duration::from_millis(500),
                ..Run::default()
            };
            run("sh", &["-c", script], &o).await.unwrap_err()
        };
        let failed = sh("echo Contoso >&2; exit 3").await.logged();
        assert_eq!(kept(&failed), "… (exit code 3)");
        assert_eq!(
            shown(&failed),
            "Command failed: sh -c echo Contoso >&2; exit 3\nContoso\n"
        );
        let stopped = sh("exec sleep 600").await.logged();
        assert_eq!(kept(&stopped), "… (stopped, as it took too long or wrote too much)");
        let unstarted = run("/no/such/program", &["Contoso"], &Run::default())
            .await
            .unwrap_err();
        assert_eq!(kept(&unstarted.logged()), unstarted.message);
        assert!(!unstarted.message.contains("Contoso"), "{}", unstarted.message);
    }

    #[test]
    fn a_line_that_tells_of_a_failure_is_a_warning_whatever_a_name_in_it_says() {
        for (line, level) in [
            ("could not save /a/b No space left on device", Level::Warn),
            ("cannot read /a/b; starting without it", Level::Warn),
            ("plugin x: run failed: no", Level::Warn),
            ("the Gasho server rejected this machine (no)", Level::Warn),
            ("hub: disconnected (1006 )", Level::Warn),
            ("hub: connected to wss://a/ws/daemon", Level::Info),
            ("hibernated … (s1)", Level::Info),
            ("session.launch in /home/me/a from the control socket", Level::Info),
        ] {
            assert_eq!(level_of(line), level, "{line}");
        }
        crate::log!("hibernated {} (s-level-1)", aside("why it failed"));
        crate::log_warn!("all is well (s-level-2)");
        crate::log_error!("all is well (s-level-3)");
        let kept = KEPT.lock().unwrap();
        let of = |id: &str| kept.iter().find(|(_, _, l)| l.contains(id)).unwrap().0;
        assert_eq!(of("s-level-1"), Level::Info);
        assert_eq!(of("s-level-2"), Level::Warn);
        assert_eq!(of("s-level-3"), Level::Error);
    }

    // 4rtofl/Gasho.Epic#1590: what this process has open to write, a child that another thread starts has open too, until
    // its exec; and Linux runs no program that is open to write (ETXTBSY, "Text file busy").
    #[cfg(target_os = "linux")]
    #[test]
    fn a_program_that_a_test_writes_runs_at_once_while_other_threads_start_processes() {
        use std::os::unix::process::CommandExt;
        const ALONE: &str = "GASHO_TEST_PROGRAMS_ALONE";
        if std::env::var_os(ALONE).is_none() {
            // In a process of its own: the children below would keep open what the other tests write, too.
            let name = "util::tests::a_program_that_a_test_writes_runs_at_once_while_other_threads_start_processes";
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", name])
                .env(ALONE, "1")
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&out.stdout);
            assert!(out.status.success() && said.contains("1 passed"), "{said}");
            return;
        }
        let others: Vec<std::thread::JoinHandle<()>> = (0..4)
            .map(|_| {
                std::thread::spawn(|| {
                    loop {
                        let mut c = std::process::Command::new("/bin/sh");
                        c.args(["-c", ":"]);
                        // Later to its exec than most, so that what happens now and then happens in each run.
                        // SAFETY: only sleeps between fork and exec.
                        unsafe {
                            c.pre_exec(|| {
                                std::thread::sleep(Duration::from_millis(5));
                                Ok(())
                            });
                        }
                        assert!(c.status().unwrap().success());
                    }
                })
            })
            .collect();
        let dir = tempfile::tempdir().unwrap();
        // Long, so that it takes a while to write; sh reads no further than the exit.
        let text = format!("#!/bin/sh\necho ran\nexit\n{}", "#".repeat(1 << 20));
        let mut failed = Vec::new();
        for i in 0..300 {
            let program = dir.path().join(i.to_string());
            write_program(&program, &text);
            match std::process::Command::new(&program).output() {
                Ok(o) => assert_eq!(String::from_utf8_lossy(&o.stdout), "ran\n"),
                Err(e) => failed.push(e.to_string()),
            }
            std::fs::remove_file(&program).unwrap();
        }
        assert!(failed.is_empty(), "{} of 300: {failed:?}", failed.len());
        assert!(
            others.iter().all(|t| !t.is_finished()),
            "they start processes to the end"
        );
    }

    // 4rtofl/Gasho.Epic#1682: on macOS, std opens a pipe and only then marks it close-on-exec. What another thread starts
    // in between has the pipe too, and while it runs, the command's output does not end. gasho-daemon starts all it runs
    // on the one thread of its runtime, so nothing starts in between.
    #[test]
    fn commands_and_long_processes_started_at_once_have_no_pipe_of_one_another_and_each_command_returns_as_it_ends() {
        if !test_is_alone(
            module_path!(),
            "commands_and_long_processes_started_at_once_have_no_pipe_of_one_another_and_each_command_returns_as_it_ends",
        ) {
            return;
        }
        let rt = crate::runtime().unwrap();
        // The rounds below see a pipe that got away only now and then: with more threads, they could pass.
        assert_eq!(
            rt.handle().runtime_flavor(),
            tokio::runtime::RuntimeFlavor::CurrentThread,
            "with more threads, what gasho-daemon starts must be kept from the others' pipes in another way (macOS)"
        );
        async fn held() -> Result<String, RunError> {
            let o = Run {
                timeout: Duration::from_secs(20),
                ..Run::default()
            };
            run("/bin/sh", &["-c", SAY_HELD], &o).await
        }
        rt.block_on(async {
            // What the one that started the tests left open to them.
            let before = held().await.unwrap();
            for _ in 0..10 {
                let (mut commands, mut long) = (Vec::new(), Vec::new());
                for i in 0..10 {
                    if i % 5 == 2 {
                        // As the terminals and the relays: it runs on while the commands do.
                        long.push(tokio::spawn(async {
                            let mut c = Command::new("/bin/sleep");
                            c.arg("60")
                                .stdin(Stdio::null())
                                .stdout(Stdio::null())
                                .kill_on_drop(true);
                            c.spawn().unwrap()
                        }));
                    } else {
                        commands.push(tokio::spawn(held()));
                    }
                }
                for c in commands {
                    // One whose output did not end would be killed at the timeout.
                    assert_eq!(c.await.unwrap().unwrap(), before);
                }
                for l in long {
                    let mut l = l.await.unwrap();
                    assert!(l.try_wait().unwrap().is_none(), "it runs until the commands returned");
                    l.kill().await.unwrap();
                }
            }
        });
    }

    #[test]
    fn iso_time_is_as_javascript_writes_it() {
        assert_eq!(iso_time(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso_time(1_764_581_400_123), "2025-12-01T09:30:00.123Z");
        assert_eq!(iso_time(951_782_400_000), "2000-02-29T00:00:00.000Z");
    }

    #[test]
    fn raised_open_files_stays_within_the_hard_limit_and_never_lowers() {
        assert_eq!(raised_open_files(256, libc::RLIM_INFINITY), Some(OPEN_FILES));
        assert_eq!(raised_open_files(256, 1024), Some(1024));
        assert_eq!(raised_open_files(OPEN_FILES, libc::RLIM_INFINITY), None);
        assert_eq!(raised_open_files(65_536, libc::RLIM_INFINITY), None);
    }

    #[test]
    fn clip_counts_as_javascript() {
        assert_eq!(clip("abc", 3), "abc");
        assert_eq!(clip("abcdef", 3), "abc… (+3 chars)");
        assert_eq!(clip("日本語です", 2), "日本… (+3 chars)");
        // An emoji is two code units.
        assert_eq!(clip("😀😀", 3), "😀\u{fffd}… (+1 chars)");
    }

    #[test]
    fn input_summary_picks_as_util_ts() {
        let v: Value = serde_json::json!({"description": "d", "command": "ls -la"});
        assert_eq!(input_summary(Some(&v), 200), "ls -la");
        let v: Value = serde_json::json!({"command": 5, "b": 1});
        assert_eq!(input_summary(Some(&v), 200), r#"{"command":5,"b":1}"#);
        let v: Value = serde_json::json!({"command": null, "path": "p"});
        assert_eq!(input_summary(Some(&v), 200), "p");
        assert_eq!(input_summary(Some(&Value::String("x".into())), 200), "");
        assert_eq!(input_summary(None, 200), "");
    }

    #[test]
    fn paths_as_node() {
        assert_eq!(relative(Path::new("/a/b"), Path::new("/a/b/c/d")), PathBuf::from("c/d"));
        assert_eq!(relative(Path::new("/a/b"), Path::new("/a/x")), PathBuf::from("../x"));
        assert!(is_inside(Path::new("/a/b/c"), Path::new("/a/b")));
        assert!(is_inside(Path::new("/a/b"), Path::new("/a/b/")));
        assert!(!is_inside(Path::new("/a/bc"), Path::new("/a/b")));
        assert!(is_inside(Path::new("/a/b/..c"), Path::new("/a/b")));
        assert_eq!(resolve(Path::new("/a/./b/../c")), PathBuf::from("/a/c"));
    }

    // statusline.test.ts:110
    #[test]
    fn is_inside_tells_a_plugins_own_folder_from_the_rest() {
        let root = "/home/u/.local/share/gasho/plugin-data";
        let inside = |dir: &str, root: &str| is_inside(Path::new(dir), Path::new(root));
        assert!(inside(root, root));
        assert!(inside(&format!("{root}/usage"), root));
        assert!(inside(&format!("{root}/usage/"), &format!("{root}/")));
        assert!(!inside("/home/u/.local/share/gasho", root));
        assert!(!inside("/home/u/.local/share/gasho/plugin-data-old", root));
        assert!(!inside("/home/u/repo", root));
        assert!(inside(&format!("{root}/..data"), root));
    }

    #[tokio::test]
    async fn run_tells_why_it_failed() {
        let o = Run::default();
        assert_eq!(run("sh", &["-c", "printf hi"], &o).await.unwrap(), "hi");
        let e = run("sh", &["-c", "echo no >&2; exit 3"], &o).await.unwrap_err();
        assert_eq!((e.code, e.stderr.as_str(), e.killed), (Some(3), "no\n", false));
        assert!(run("gasho-no-such-command", &[], &o).await.unwrap_err().not_found);
        let quick = Run {
            timeout: Duration::from_millis(100),
            ..Run::default()
        };
        assert!(run("sleep", &["5"], &quick).await.unwrap_err().killed);
        let small = Run {
            max_buffer: 10,
            ..Run::default()
        };
        assert!(
            run("sh", &["-c", "yes | head -c 100000"], &small)
                .await
                .unwrap_err()
                .killed
        );
    }
}
