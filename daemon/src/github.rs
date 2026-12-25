// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The GitHub CLI (`gh`) of the working server, run for the plugins' daemon parts (ctx.github; github.ts and exec.ts).
// They ask gasho-daemon to run it rather than run it themselves, so that what several plugins and browsers ask again is
// answered from what gh said before: GitHub's API allows only so much an hour (GraphQL 5000 points).
use std::collections::HashMap;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::FutureExt;
use futures_util::future::{BoxFuture, Shared};
use indexmap::IndexMap;
use tokio::io::AsyncReadExt;
use tokio::process::Command;

use crate::util::{js_len, now_ms};

/// What a command printed, when it ended with 0.
#[derive(Clone, Debug, PartialEq)]
pub struct ExecOutput {
    pub stdout: String,
    pub stderr: String,
}

/// How a command ended: its exit code, or why it could not be started (`ENOENT`).
#[derive(Clone, Debug, PartialEq)]
pub enum ExecCode {
    Number(i64),
    Name(String),
}

/// Why a command failed, as exec.ts rejects (an Error with `code`, `killed`, `stdout` and `stderr`). `killed` and `code`
/// are absent from an error that is not the command's.
#[derive(Clone, Debug, PartialEq)]
pub struct ExecError {
    pub message: String,
    pub code: Option<ExecCode>,
    pub killed: Option<bool>,
    pub stdout: String,
    pub stderr: String,
}

impl ExecError {
    fn plain(message: &str) -> Self {
        ExecError {
            message: message.into(),
            code: None,
            killed: None,
            stdout: String::new(),
            stderr: String::new(),
        }
    }
}

pub type ExecAnswer = Result<ExecOutput, ExecError>;

/// After SIGTERM, a command gets this long before SIGKILL.
const EXEC_KILL: Duration = Duration::from_secs(5);

/// The name Node.js gives the error of a command that could not be started.
fn errno_name(e: &std::io::Error) -> Option<String> {
    let name = match e.raw_os_error()? {
        libc::ENOENT => "ENOENT",
        libc::EACCES => "EACCES",
        libc::EPERM => "EPERM",
        libc::ENOTDIR => "ENOTDIR",
        libc::ENOEXEC => "ENOEXEC",
        libc::E2BIG => "E2BIG",
        libc::ENOMEM => "ENOMEM",
        libc::EAGAIN => "EAGAIN",
        _ => return None,
    };
    Some(name.into())
}

fn signal_group(pid: Option<u32>, sig: i32) {
    if let Some(pid) = pid {
        // SAFETY: kill(2) of the process group of our child; it only sends a signal.
        unsafe { libc::kill(-(pid as i32), sig) };
    }
}

/// Runs a command without a shell or a terminal, in a process group of its own (stopped as a whole): exec.ts, for gh.
/// Over `timeout`, or over `max_buffer` bytes of output, the group gets SIGTERM, and SIGKILL 5 s later.
pub async fn exec(command: &str, args: &[String], timeout: Duration, max_buffer: usize) -> ExecAnswer {
    let mut c = Command::new(command);
    c.args(args)
        .env("GH_PROMPT_DISABLED", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    let mut child = match c.spawn() {
        Ok(child) => child,
        Err(e) => {
            let name = errno_name(&e);
            let what = name.clone().unwrap_or_else(|| e.to_string());
            return Err(ExecError {
                message: format!("{command}: spawn {command} {what}"),
                code: name.map(ExecCode::Name),
                killed: Some(false),
                stdout: String::new(),
                stderr: String::new(),
            });
        }
    };
    let pid = child.id();
    let mut out = child.stdout.take();
    let mut err = child.stderr.take();
    let (mut o_buf, mut e_buf) = (Vec::new(), Vec::new());
    let (mut chunk_o, mut chunk_e) = ([0u8; 8192], [0u8; 8192]);
    let mut size = 0usize;
    let mut killed = false;
    let mut too_much = false;
    let mut status: Option<Option<i32>> = None;
    let deadline = tokio::time::sleep(timeout);
    tokio::pin!(deadline);
    let mut kill_at: Option<std::pin::Pin<Box<tokio::time::Sleep>>> = None;
    // Asks the group to end (once), unless the command has ended.
    let stop = |killed: &mut bool, ended: bool, kill_at: &mut Option<_>| {
        if *killed || ended {
            return;
        }
        *killed = true;
        signal_group(pid, libc::SIGTERM);
        *kill_at = Some(Box::pin(tokio::time::sleep(EXEC_KILL)));
    };
    // Ends as Node.js's "close": the command has ended and its output is read to the end.
    while out.is_some() || err.is_some() || status.is_none() {
        tokio::select! {
            r = async { out.as_mut().unwrap().read(&mut chunk_o).await }, if out.is_some() => match r {
                Ok(0) | Err(_) => out = None,
                Ok(n) => {
                    size += n;
                    if size > max_buffer {
                        too_much = true;
                        stop(&mut killed, status.is_some(), &mut kill_at);
                    } else {
                        o_buf.extend_from_slice(&chunk_o[..n]);
                    }
                }
            },
            r = async { err.as_mut().unwrap().read(&mut chunk_e).await }, if err.is_some() => match r {
                Ok(0) | Err(_) => err = None,
                Ok(n) => {
                    size += n;
                    if size > max_buffer {
                        too_much = true;
                        stop(&mut killed, status.is_some(), &mut kill_at);
                    } else {
                        e_buf.extend_from_slice(&chunk_e[..n]);
                    }
                }
            },
            s = child.wait(), if status.is_none() => status = Some(s.ok().and_then(|s| s.code())),
            _ = &mut deadline, if !killed => stop(&mut killed, status.is_some(), &mut kill_at),
            _ = async { kill_at.as_mut().unwrap().await }, if kill_at.is_some() => {
                kill_at = None;
                signal_group(pid, libc::SIGKILL);
            }
        }
    }
    let stdout = String::from_utf8_lossy(&o_buf).into_owned();
    let stderr = String::from_utf8_lossy(&e_buf).into_owned();
    let code = status.flatten();
    // The command may have ended with 0 before what is over the limit was read: nothing was left to stop then.
    if code == Some(0) && !killed && !too_much {
        return Ok(ExecOutput { stdout, stderr });
    }
    let why = if too_much {
        "output too large".to_string()
    } else if killed {
        "stopped (took too long or was aborted)".to_string()
    } else {
        format!("exit code {}", code.map_or("null".into(), |c| c.to_string()))
    };
    Err(ExecError {
        message: format!("Command failed: {command} {} ({why})\n{stderr}", args.join(" ")),
        code: code.map(|c| ExecCode::Number(c.into())),
        killed: Some(killed),
        stdout,
        stderr,
    })
}

/// How old a stored answer may be when the asker does not say (seconds), and at most.
const MAX_AGE_SECONDS: i64 = 30;
const MAX_AGE_LIMIT_SECONDS: i64 = 600;
const TIMEOUT_MS: i64 = 30_000;
const MAX_TIMEOUT_MS: i64 = 120_000;
const MAX_BUFFER: i64 = 8 * 1024 * 1024;
const MAX_BUFFER_LIMIT: i64 = 32 * 1024 * 1024;
/// Answers kept, at most (the oldest go first).
const MAX_STORED: usize = 500;
const MAX_STORED_BYTES: usize = 64 * 1024 * 1024;
/// The tag of answers whose repository is not known: any write drops them.
const ANY: &str = "";

const READ_REPO: &str = "ctx.github.write: give the repository it changes as repo (owner/name)";

/// What a daemon part asks gh for (GitHubAsk).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GitHubAsk {
    pub args: Vec<String>,
    pub repo: Option<String>,
    pub max_age_seconds: Option<i64>,
    pub timeout_ms: Option<i64>,
    pub max_buffer: Option<i64>,
}

fn clamp(v: Option<i64>, min: i64, max: i64, fallback: i64) -> i64 {
    v.map_or(fallback, |v| v.clamp(min, max))
}

/// The time and the output limits gh is run with.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Limits {
    pub timeout: Duration,
    pub max_buffer: usize,
}

fn limits_of(ask: &GitHubAsk) -> Limits {
    Limits {
        timeout: Duration::from_millis(clamp(ask.timeout_ms, 1000, MAX_TIMEOUT_MS, TIMEOUT_MS) as u64),
        max_buffer: clamp(ask.max_buffer, 1024, MAX_BUFFER_LIMIT, MAX_BUFFER) as usize,
    }
}

/// "owner/name" in lower case, from owner/name, HOST/owner/name or a URL of the repository; none otherwise.
pub fn repo_key(s: Option<&str>) -> Option<String> {
    let s = s?.trim().to_lowercase();
    let s = match s.find("://") {
        Some(i) if i > 0 && s[..i].chars().all(|c| c.is_ascii_lowercase()) => &s[i + 3..],
        _ => &s[..],
    };
    let s = s.strip_suffix(".git").unwrap_or(s);
    let parts: Vec<&str> = s.split('/').filter(|p| !p.is_empty()).collect();
    (parts.len() >= 2).then(|| parts[parts.len() - 2..].join("/"))
}

/// The repository gh's arguments name: --repo / -R, or the path of `gh api repos/<owner>/<name>/…`.
pub fn repo_of_args(args: &[String]) -> Option<String> {
    for (i, a) in args.iter().enumerate() {
        if a == "--repo" || a == "-R" {
            return repo_key(args.get(i + 1).map(String::as_str));
        }
        if let Some(r) = a.strip_prefix("--repo=") {
            return repo_key(Some(r));
        }
        if let Some(r) = a.strip_prefix("-R")
            && !r.is_empty()
        {
            return repo_key(Some(r));
        }
    }
    if args.first().map(String::as_str) == Some("api") {
        for a in &args[1..] {
            let path = a.strip_prefix('/').unwrap_or(a);
            let Some(rest) = path.strip_prefix("repos/") else {
                continue;
            };
            let mut parts = rest.split(['/', '?', '#']);
            if let (Some(owner), Some(name)) = (parts.next(), parts.next())
                && !owner.is_empty()
                && !name.is_empty()
            {
                return repo_key(Some(&format!("{owner}/{name}")));
            }
        }
    }
    None
}

type Runner = Arc<dyn Fn(Vec<String>, Limits) -> BoxFuture<'static, ExecAnswer> + Send + Sync>;
type SharedAnswer = Shared<BoxFuture<'static, ExecAnswer>>;

struct Stored {
    tag: String,
    at: i64,
    answer: ExecOutput,
    bytes: usize,
}

struct Running {
    serial: u64,
    tag: String,
    answer: SharedAnswer,
}

#[derive(Default)]
struct Kept {
    stored: IndexMap<String, Stored>,
    stored_bytes: usize,
    running: HashMap<String, Running>,
    /// Counts the writes per tag: a read that ran across a write of its repository is not kept.
    writes: HashMap<String, u64>,
    serial: u64,
}

impl Kept {
    fn drop_key(&mut self, key: &str) {
        if let Some(v) = self.stored.shift_remove(key) {
            self.stored_bytes -= v.bytes;
        }
    }

    fn keep(&mut self, key: String, tag: String, answer: ExecOutput, now: i64) {
        self.drop_key(&key);
        let bytes = js_len(&answer.stdout) + js_len(&answer.stderr);
        self.stored.insert(
            key,
            Stored {
                tag,
                at: now,
                answer,
                bytes,
            },
        );
        self.stored_bytes += bytes;
        let old = now - MAX_AGE_LIMIT_SECONDS * 1000;
        while let Some((_, v)) = self.stored.first() {
            if v.at >= old && self.stored.len() <= MAX_STORED && self.stored_bytes <= MAX_STORED_BYTES {
                break;
            }
            if let Some((_, v)) = self.stored.shift_remove_index(0) {
                self.stored_bytes -= v.bytes;
            }
        }
    }

    fn forget(&mut self, repo: &str) {
        let tags = [repo, ANY];
        let gone: Vec<String> = self
            .stored
            .iter()
            .filter(|(_, v)| tags.contains(&v.tag.as_str()))
            .map(|(k, _)| k.clone())
            .collect();
        for k in gone {
            self.drop_key(&k);
        }
        self.running.retain(|_, v| !tags.contains(&v.tag.as_str()));
        for t in tags {
            *self.writes.entry(t.into()).or_default() += 1;
        }
    }
}

/// Runs gh for the plugins' daemon parts. A read is answered from what gh said for the same arguments if that is new
/// enough, and reads asked (with the same limits) while the same one runs wait for it, so gh runs once. A write runs gh,
/// then drops what is kept of its repository (and the answers whose repository is not known): the next read of them
/// runs gh again.
pub struct GitHubProxy {
    run: Runner,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    kept: Arc<Mutex<Kept>>,
}

impl GitHubProxy {
    pub fn new(gh_bin: String) -> Self {
        let run: Runner = Arc::new(move |args, l: Limits| {
            let gh = gh_bin.clone();
            async move { exec(&gh, &args, l.timeout, l.max_buffer).await }.boxed()
        });
        Self::with(run, Arc::new(now_ms))
    }

    fn with(run: Runner, now: Arc<dyn Fn() -> i64 + Send + Sync>) -> Self {
        GitHubProxy {
            run,
            now,
            kept: Arc::new(Mutex::new(Kept::default())),
        }
    }

    pub fn read(&self, ask: GitHubAsk) -> BoxFuture<'static, ExecAnswer> {
        let key = serde_json::to_string(&ask.args).unwrap_or_default();
        let tag = repo_key(ask.repo.as_deref())
            .or_else(|| repo_of_args(&ask.args))
            .unwrap_or_else(|| ANY.into());
        let max_age = clamp(ask.max_age_seconds, 0, MAX_AGE_LIMIT_SECONDS, MAX_AGE_SECONDS) * 1000;
        let mut kept = self.kept.lock().unwrap();
        if let Some(hit) = kept.stored.get(&key)
            && (self.now)() - hit.at < max_age
        {
            let answer = hit.answer.clone();
            return async move { Ok(answer) }.boxed();
        }
        let limits = limits_of(&ask);
        // Only reads with the same limits wait for one gh: one that may wait longer must not fail when another's ends.
        let run_key = serde_json::to_string(&(&ask.args, limits.timeout.as_millis() as u64, limits.max_buffer))
            .unwrap_or_default();
        if let Some(r) = kept.running.get(&run_key) {
            return r.answer.clone().boxed();
        }
        let writes = kept.writes.get(&tag).copied().unwrap_or(0);
        kept.serial += 1;
        let serial = kept.serial;
        let (store, now) = (self.kept.clone(), self.now.clone());
        let ran = (self.run)(ask.args.clone(), limits);
        let (t, rk) = (tag.clone(), run_key.clone());
        // Run to the end even when the one who asked first is gone: the others wait for it, and it is kept.
        let task = tokio::spawn(async move {
            let a = ran.await;
            let mut kept = store.lock().unwrap();
            if let Ok(out) = &a
                && kept.writes.get(&t).copied().unwrap_or(0) == writes
            {
                kept.keep(key, t, out.clone(), now());
            }
            if kept.running.get(&rk).is_some_and(|r| r.serial == serial) {
                kept.running.remove(&rk);
            }
            a
        });
        let answer = async move {
            task.await
                .unwrap_or_else(|e| Err(ExecError::plain(&format!("gh: {e}"))))
        }
        .boxed()
        .shared();
        kept.running.insert(
            run_key,
            Running {
                serial,
                tag,
                answer: answer.clone(),
            },
        );
        answer.boxed()
    }

    pub async fn write(&self, ask: GitHubAsk) -> ExecAnswer {
        let Some(repo) = repo_key(ask.repo.as_deref()) else {
            return Err(ExecError::plain(READ_REPO));
        };
        let a = (self.run)(ask.args.clone(), limits_of(&ask)).await;
        // Also when gh failed: it may have changed part of what it was asked to.
        self.kept.lock().unwrap().forget(&repo);
        a
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn repositories_as_github_ts() {
        assert_eq!(repo_key(Some("Owner/Name")).as_deref(), Some("owner/name"));
        assert_eq!(repo_key(Some("https://github.com/o/n.git")).as_deref(), Some("o/n"));
        assert_eq!(repo_key(Some("github.com/o/n")).as_deref(), Some("o/n"));
        assert_eq!(repo_key(Some("n")), None);
        assert_eq!(repo_of_args(&s(&["pr", "list", "-R", "a/b"])).as_deref(), Some("a/b"));
        assert_eq!(repo_of_args(&s(&["pr", "list", "--repo=a/b"])).as_deref(), Some("a/b"));
        assert_eq!(repo_of_args(&s(&["pr", "list", "-Ra/b"])).as_deref(), Some("a/b"));
        assert_eq!(
            repo_of_args(&s(&["api", "/repos/A/B/pulls?x=1"])).as_deref(),
            Some("a/b")
        );
        assert_eq!(repo_of_args(&s(&["api", "graphql"])), None);
    }

    /// A proxy whose gh counts its runs, answers with the arguments, and takes `delay`.
    fn counting(delay: Duration) -> (GitHubProxy, Arc<AtomicUsize>, Arc<AtomicI64>) {
        let runs = Arc::new(AtomicUsize::new(0));
        let clock = Arc::new(AtomicI64::new(1_000_000));
        let r = runs.clone();
        let run: Runner = Arc::new(move |args: Vec<String>, _| {
            let r = r.clone();
            async move {
                tokio::time::sleep(delay).await;
                let n = r.fetch_add(1, Ordering::SeqCst) + 1;
                Ok(ExecOutput {
                    stdout: format!("{} #{n}", args.join(" ")),
                    stderr: String::new(),
                })
            }
            .boxed()
        });
        let c = clock.clone();
        (
            GitHubProxy::with(run, Arc::new(move || c.load(Ordering::SeqCst))),
            runs,
            clock,
        )
    }

    fn ask(args: &[&str]) -> GitHubAsk {
        GitHubAsk {
            args: s(args),
            ..GitHubAsk::default()
        }
    }

    #[tokio::test]
    async fn reads_are_kept_and_shared() {
        let (p, runs, clock) = counting(Duration::from_millis(20));
        let (a, b) = tokio::join!(
            p.read(ask(&["pr", "list", "-R", "o/n"])),
            p.read(ask(&["pr", "list", "-R", "o/n"]))
        );
        assert_eq!(a.unwrap().stdout, "pr list -R o/n #1");
        assert_eq!(b.unwrap().stdout, "pr list -R o/n #1");
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        // New enough: from what was kept.
        clock.fetch_add(29_000, Ordering::SeqCst);
        assert_eq!(
            p.read(ask(&["pr", "list", "-R", "o/n"])).await.unwrap().stdout,
            "pr list -R o/n #1"
        );
        // Too old for the default 30 s, not for one that allows 60.
        clock.fetch_add(2000, Ordering::SeqCst);
        let older = GitHubAsk {
            max_age_seconds: Some(60),
            ..ask(&["pr", "list", "-R", "o/n"])
        };
        assert_eq!(p.read(older).await.unwrap().stdout, "pr list -R o/n #1");
        assert_eq!(
            p.read(ask(&["pr", "list", "-R", "o/n"])).await.unwrap().stdout,
            "pr list -R o/n #2"
        );
    }

    #[tokio::test]
    async fn a_write_drops_what_is_kept_of_its_repository() {
        let (p, runs, _) = counting(Duration::ZERO);
        p.read(ask(&["pr", "list", "-R", "o/n"])).await.unwrap();
        p.read(ask(&["pr", "list", "-R", "o/other"])).await.unwrap();
        p.read(ask(&["api", "graphql"])).await.unwrap();
        assert_eq!(runs.load(Ordering::SeqCst), 3);
        let no_repo = p.write(ask(&["pr", "merge"])).await.unwrap_err();
        assert_eq!(no_repo.message, READ_REPO);
        assert_eq!((no_repo.code, no_repo.killed), (None, None));
        let w = GitHubAsk {
            repo: Some("O/N".into()),
            ..ask(&["pr", "merge", "1"])
        };
        p.write(w).await.unwrap();
        assert_eq!(runs.load(Ordering::SeqCst), 4);
        // Its repository and the unknown one run again; the other is kept.
        p.read(ask(&["pr", "list", "-R", "o/n"])).await.unwrap();
        p.read(ask(&["api", "graphql"])).await.unwrap();
        p.read(ask(&["pr", "list", "-R", "o/other"])).await.unwrap();
        assert_eq!(runs.load(Ordering::SeqCst), 6);
    }

    /// What the gh of `controlled` was asked to run; it answers when the test says.
    struct Run {
        args: Vec<String>,
        limits: Limits,
        answer: Option<tokio::sync::oneshot::Sender<()>>,
    }

    type Runs = Arc<Mutex<Vec<Run>>>;

    /// A proxy whose gh answers "<args> #<run>" when the test calls `answer` (github.test.ts's `proxy`).
    fn controlled() -> (GitHubProxy, Runs, Arc<AtomicI64>) {
        let runs: Runs = Arc::new(Mutex::new(Vec::new()));
        let clock = Arc::new(AtomicI64::new(0));
        let r = runs.clone();
        let run: Runner = Arc::new(move |args: Vec<String>, limits| {
            let (tx, rx) = tokio::sync::oneshot::channel();
            let mut runs = r.lock().unwrap();
            let stdout = format!("{} #{}", args.join(" "), runs.len() + 1);
            runs.push(Run {
                args,
                limits,
                answer: Some(tx),
            });
            async move {
                let _ = rx.await;
                Ok(ExecOutput {
                    stdout,
                    stderr: String::new(),
                })
            }
            .boxed()
        });
        let c = clock.clone();
        (
            GitHubProxy::with(run, Arc::new(move || c.load(Ordering::SeqCst))),
            runs,
            clock,
        )
    }

    fn answer(runs: &Runs, i: usize) {
        let tx = runs.lock().unwrap()[i].answer.take().unwrap();
        tx.send(()).unwrap();
    }

    fn ran(runs: &Runs) -> usize {
        runs.lock().unwrap().len()
    }

    /// Asks for a read without waiting for its answer (`void p.read(…)`): gh runs on all the same.
    fn start(p: &GitHubProxy, ask: GitHubAsk) {
        drop(p.read(ask));
    }

    /// Lets the tasks that kept gh's answers run.
    async fn tick() {
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
    }

    fn limits(timeout_ms: u64, max_buffer: usize) -> Limits {
        Limits {
            timeout: Duration::from_millis(timeout_ms),
            max_buffer,
        }
    }

    // github.test.ts:54
    #[tokio::test]
    async fn a_read_with_other_limits_does_not_wait_for_gh_run_with_anothers() {
        let (p, runs, _) = controlled();
        let list = ["pr", "list", "--repo", "o/n"];
        let with = |timeout_ms: Option<i64>, max_buffer: Option<i64>| GitHubAsk {
            timeout_ms,
            max_buffer,
            ..ask(&list)
        };
        start(&p, with(Some(1000), None));
        start(&p, with(Some(120_000), None));
        start(&p, with(None, Some(1024)));
        // The same limits, given or not, still run gh once.
        start(&p, with(None, None));
        start(&p, with(Some(30_000), None));
        let mb8 = 8 * 1024 * 1024;
        assert_eq!(
            runs.lock().unwrap().iter().map(|r| r.limits).collect::<Vec<_>>(),
            [
                limits(1000, mb8),
                limits(120_000, mb8),
                limits(30_000, 1024),
                limits(30_000, mb8),
            ]
        );
    }

    // github.test.ts:74
    #[tokio::test]
    async fn the_limits_a_plugin_gives_with_a_fraction_are_rounded_to_whole_numbers() {
        let (p, runs, clock) = controlled();
        let list = ["pr", "list", "--repo", "o/n"];
        // As plugin_host reads them from the daemon part: the protocol's Int rounds a number with a fraction.
        let int = |v: &str| Some(serde_json::from_str::<gasho_protocol::Int>(v).unwrap().0);
        start(
            &p,
            GitHubAsk {
                timeout_ms: int("1500.4"),
                max_buffer: int("2048.5"),
                ..ask(&list)
            },
        );
        assert_eq!(runs.lock().unwrap()[0].limits, limits(1500, 2049));
        // The same limits as whole numbers wait for the same gh.
        start(
            &p,
            GitHubAsk {
                timeout_ms: Some(1500),
                max_buffer: Some(2049),
                ..ask(&list)
            },
        );
        assert_eq!(ran(&runs), 1);
        answer(&runs, 0);
        tick().await;
        // 0.4 seconds is 0 (gh runs again), 9.6 is 10.
        start(
            &p,
            GitHubAsk {
                max_age_seconds: int("0.4"),
                ..ask(&list)
            },
        );
        assert_eq!(ran(&runs), 2);
        answer(&runs, 1);
        tick().await;
        clock.fetch_add(9_800, Ordering::SeqCst);
        start(
            &p,
            GitHubAsk {
                max_age_seconds: int("9.6"),
                ..ask(&list)
            },
        );
        assert_eq!(ran(&runs), 2);
    }

    /// The ask of a `github` line of a daemon part, as plugin_host reads it.
    fn ask_of_line(limits: serde_json::Value) -> GitHubAsk {
        let mut line =
            serde_json::json!({"t": "github", "id": 1, "write": false, "args": ["pr", "list", "--repo", "o/n"]});
        line.as_object_mut()
            .unwrap()
            .extend(limits.as_object().unwrap().clone());
        match crate::plugin_host::from_host(line.to_string().as_bytes()) {
            Some(gasho_protocol::FromHost::Github {
                args,
                repo,
                max_age_seconds,
                timeout_ms,
                max_buffer,
                ..
            }) => GitHubAsk {
                args,
                repo,
                max_age_seconds: max_age_seconds.map(|v| v.0),
                timeout_ms: timeout_ms.map(|v| v.0),
                max_buffer: max_buffer.map(|v| v.0),
            },
            m => panic!("{line} is read as {m:?}"),
        }
    }

    // As github.ts's clamp: a limit that is no number is as not given, and a number past the range of i64 is as the
    // nearest end of it (so at the limit's bound). Before, such a line was dropped and the call waited until aborted.
    #[tokio::test]
    async fn the_limits_a_plugin_gives_that_are_no_number_or_too_large_are_the_default_or_the_bound() {
        let (p, runs, clock) = controlled();
        let mb8 = 8 * 1024 * 1024;
        start(
            &p,
            ask_of_line(serde_json::json!({"timeoutMs": "1000", "maxBuffer": true})),
        );
        start(
            &p,
            ask_of_line(serde_json::json!({"timeoutMs": 1e20, "maxBuffer": -1e20})),
        );
        start(
            &p,
            ask_of_line(serde_json::json!({"timeoutMs": -1e20, "maxBuffer": 18446744073709551615u64})),
        );
        start(
            &p,
            ask_of_line(serde_json::json!({"timeoutMs": [1000], "maxBuffer": {"n": 1}})),
        );
        assert_eq!(
            runs.lock().unwrap().iter().map(|r| r.limits).collect::<Vec<_>>(),
            [
                limits(30_000, mb8),
                limits(120_000, 1024),
                limits(1000, 32 * 1024 * 1024),
            ]
        );
        answer(&runs, 0);
        tick().await;
        // 100 s on: 1e20 seconds is at most 600 (kept), "1000" is the default 30 (gh runs again).
        clock.fetch_add(100_000, Ordering::SeqCst);
        start(&p, ask_of_line(serde_json::json!({"maxAgeSeconds": 1e20})));
        assert_eq!(ran(&runs), 3);
        start(&p, ask_of_line(serde_json::json!({"maxAgeSeconds": "1000"})));
        assert_eq!(ran(&runs), 4);
    }

    // github.test.ts:94
    #[tokio::test]
    async fn a_write_drops_what_is_kept_of_its_repository_and_a_read_that_ran_across_it_is_not_kept() {
        let (p, runs, _) = controlled();
        let pulls = ["pr", "list", "--repo", "o/n"];
        let issue = ["api", "repos/o/n/issues/1"];
        let other = ["pr", "list", "-R", "o/other"];
        let search = ["search", "prs", "--author", "@me"];
        for args in [&pulls[..], &issue, &other, &search] {
            start(&p, ask(args));
        }
        for i in 0..4 {
            answer(&runs, i);
        }
        tick().await;
        assert_eq!(ran(&runs), 4);

        // Asked before the write ends: what gh says may be from before it.
        start(
            &p,
            GitHubAsk {
                max_age_seconds: Some(0),
                ..ask(&pulls)
            },
        );
        let write = GitHubAsk {
            repo: Some("o/n".into()),
            ..ask(&["issue", "edit", "1", "--repo", "o/n", "--add-assignee", "@me"])
        };
        let (written, ()) = tokio::join!(p.write(write), async {
            tick().await;
            answer(&runs, 5);
        });
        written.unwrap();
        answer(&runs, 4);
        tick().await;

        let before = ran(&runs);
        for args in [&pulls[..], &issue, &other, &search] {
            start(&p, ask(args));
        }
        // o/n and the search (its repository is not known) run gh again; o/other is answered from what was kept.
        assert_eq!(
            runs.lock().unwrap()[before..]
                .iter()
                .map(|r| r.args.clone())
                .collect::<Vec<_>>(),
            [s(&pulls), s(&issue), s(&search)]
        );
        let e = p.write(ask(&["issue", "comment", "1"])).await.unwrap_err();
        assert!(e.message.contains("repo"), "{}", e.message);
    }

    #[tokio::test]
    async fn exec_fails_as_exec_ts() {
        let ok = exec(
            "sh",
            &s(&["-c", "printf out; printf err >&2"]),
            Duration::from_secs(5),
            1024,
        )
        .await
        .unwrap();
        assert_eq!((ok.stdout.as_str(), ok.stderr.as_str()), ("out", "err"));
        let e = exec("sh", &s(&["-c", "echo no >&2; exit 3"]), Duration::from_secs(5), 1024)
            .await
            .unwrap_err();
        assert_eq!(
            e.message,
            "Command failed: sh -c echo no >&2; exit 3 (exit code 3)\nno\n"
        );
        assert_eq!((e.code, e.killed), (Some(ExecCode::Number(3)), Some(false)));
        let e = exec("gasho-no-such-command", &[], Duration::from_secs(5), 1024)
            .await
            .unwrap_err();
        assert_eq!(e.message, "gasho-no-such-command: spawn gasho-no-such-command ENOENT");
        assert_eq!(e.code, Some(ExecCode::Name("ENOENT".into())));
        let e = exec("sleep", &s(&["5"]), Duration::from_millis(100), 1024)
            .await
            .unwrap_err();
        assert!(
            e.message.ends_with("(stopped (took too long or was aborted))\n"),
            "{}",
            e.message
        );
        assert_eq!(e.killed, Some(true));
        let e = exec("sh", &s(&["-c", "yes | head -c 100000"]), Duration::from_secs(5), 10)
            .await
            .unwrap_err();
        assert!(e.message.contains("(output too large)"), "{}", e.message);
    }

    // The end of sh is known before what it left behind writes: `$$` is there until exec has waited for it.
    #[tokio::test]
    async fn output_over_the_limit_fails_also_when_the_command_has_ended_with_0_before_it_is_read() {
        let late = s(&[
            "-c",
            "(while kill -0 $$ 2>/dev/null; do sleep 0.05; done; head -c 100 /dev/zero) & exit 0",
        ]);
        let e = exec("/bin/sh", &late, Duration::from_secs(10), 99).await.unwrap_err();
        assert!(e.message.contains("(output too large)"), "{}", e.message);
        assert_eq!((e.code, e.killed), (Some(ExecCode::Number(0)), Some(false)));
        // Up to the limit, all of it is there.
        let ok = exec("/bin/sh", &late, Duration::from_secs(10), 100).await.unwrap();
        assert_eq!(ok.stdout.len(), 100);
    }

    // plugins.test.ts:524
    #[tokio::test]
    async fn a_command_that_takes_too_long_is_stopped_with_the_processes_it_started_and_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("pid");
        // Long enough for sh to write the pid on a busy machine.
        let script = format!("sleep 60 & echo $! > \"{}\"; wait", pid_file.display());
        let e = exec("/bin/sh", &s(&["-c", &script]), Duration::from_secs(2), 1024)
            .await
            .unwrap_err();
        assert!(
            e.message.starts_with("Command failed: /bin/sh -c ")
                && e.message.contains(" (stopped (took too long or was aborted))"),
            "{}",
            e.message
        );
        assert_eq!(e.killed, Some(true));
        let pid: i32 = std::fs::read_to_string(&pid_file).unwrap().trim().parse().unwrap();
        // SAFETY: kill(2) with no signal only asks whether the process is there.
        let alive = || unsafe { libc::kill(pid, 0) } == 0;
        let until = std::time::Instant::now() + Duration::from_secs(10);
        while alive() && std::time::Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(!alive());
    }

    // plugins.test.ts:554. Only what gh is run with: the commands of ctx.exec, with a folder and an environment of
    // their own, are run by the plugin SDK in the daemon part's own process now, not by gasho-daemon.
    #[tokio::test]
    async fn a_command_runs_where_it_is_told_never_asked_anything_by_gh_or_git_and_only_with_arguments_as_strings() {
        let said = exec(
            "/bin/sh",
            &s(&["-c", r#"echo "$GH_PROMPT_DISABLED $GIT_TERMINAL_PROMPT $NO_COLOR""#]),
            Duration::from_secs(5),
            1024,
        )
        .await
        .unwrap();
        assert_eq!(said.stdout, "1 0 1\n");
    }
}
