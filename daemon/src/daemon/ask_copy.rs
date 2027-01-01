// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// A question asked once of a copy (a fork) of a session, while the session works on (4rtofl/Gasho.Daemon#461): the
// session's agent, with its account and connection as session_run.rs decides them, forks the conversation, answers
// without tools (ask_copy/claude.rs, codex.rs, agy.rs), and leaves nothing. It is what the plugin kaimami did in its
// daemon.js, for the plugins that run as WebAssembly components and cannot reach ~/.claude or ~/.gemini.
//
// Each copy runs in a folder of its own, <the plugins' data folder>/_copies/<a UUID>/, where a Claude Code is no session
// of Gasho's (Daemon::runs_for_plugin). What it makes outside that folder is written down there first (copy.json), so
// that the next gasho-daemon removes it when this one ends in the middle (Daemon::sweep_copies). A copy holds the lock
// of its folder (`lock`), which goes with its gasho-daemon: a folder still locked is another gasho-daemon's, at work.
//
// The tests run stand-ins for claude, codex and agy, with no session at work. They do not notice when a new version of
// a real one leaves the copy's conversation somewhere else, or stops the session that is asked about.
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::{Semaphore, watch};
use tokio::time::Instant;

use super::Daemon;
use crate::accounts::{Agent, HOME};
use crate::claude_tmp::is_session_id;
use crate::history::project_dir_name;
use crate::log;
use crate::managed::random_uuid;
use crate::plugin_runs::{RunSpec, STOP};
use crate::util::{aside, is_inside};

mod agy;
mod claude;
mod codex;
mod proc;
#[cfg(test)]
mod tests;

/// The copies that run at once, of all the plugins together: the others wait for their turn, within their time.
const MAX_COPIES: usize = 8;
/// How long a copy may take, its wait for its turn included, in seconds.
const TIMEOUT: Duration = Duration::from_secs(90);
const MIN_SECONDS: u64 = 10;
const MAX_SECONDS: u64 = 110;
/// The effort Claude Code answers with when none is asked for: it thinks less, so that the answer comes sooner.
const EFFORT: &str = "low";

const STOPPED: &str = "覗くのを止めました。";
const BAD_ID: &str = "セッションの ID が正しくありません。";
const BAD_MODEL: &str = "セッションのモデルが正しくありません。";
const BAD_EFFORT: &str = "Effort が正しくありません。";

/// The folder of the copies in the plugins' data folder: no plugin's id begins with "_".
const FOLDER: &str = "_copies";
/// In a copy's folder: its lock, and what it leaves outside the folder.
const LOCK: &str = "lock";
const LEFT: &str = "copy.json";

/// How to ask a copy. The model and the effort are Claude Code's only.
#[derive(Clone, Debug)]
pub(crate) struct AskCopyOptions {
    /// None: the session's.
    pub model: Option<String>,
    /// None: EFFORT.
    pub effort: Option<String>,
    /// Kept between MIN_SECONDS and MAX_SECONDS.
    pub timeout: Duration,
}

impl Default for AskCopyOptions {
    fn default() -> Self {
        AskCopyOptions {
            model: None,
            effort: None,
            timeout: TIMEOUT,
        }
    }
}

/// Why a copy gave no answer.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum AskCopyError {
    /// For the person.
    Say(String),
    /// For the log.
    Log(String),
}

/// What stopped a copy.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Why {
    TimeIsUp,
    Asked,
}

/// How asking a copy failed, inside this module.
#[derive(Debug)]
enum Failed {
    Say(String),
    Log(String),
    Halted(Why),
}

impl Failed {
    fn say(text: impl Into<String>) -> Failed {
        Failed::Say(text.into())
    }

    fn log(what: &str, e: impl std::fmt::Display) -> Failed {
        Failed::Log(format!("{what}: {e}"))
    }
}

/// When a copy is to stop: its time is up, or one of `stops` says so (true, or its sender is gone).
struct Halt {
    until: Instant,
    stops: Option<[watch::Receiver<bool>; 3]>,
}

impl Halt {
    async fn wait(&self) -> Why {
        async fn told(mut stop: watch::Receiver<bool>) {
            let _ = stop.wait_for(|s| *s).await;
        }
        let asked = async {
            let Some([a, b, c]) = self.stops.clone() else {
                return std::future::pending().await;
            };
            tokio::select! {
                () = told(a) => {}
                () = told(b) => {}
                () = told(c) => {}
            }
        };
        tokio::select! {
            biased;
            () = asked => Why::Asked,
            () = tokio::time::sleep_until(self.until) => Why::TimeIsUp,
        }
    }
}

/// What a copy leaves outside its folder until it is cleaned up, kept in the folder (LEFT).
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
struct Left {
    /// Claude Code's folder in ~/.claude/projects/ for the copy's, with the link to the transcript.
    #[serde(skip_serializing_if = "Option::is_none")]
    claude_project: Option<PathBuf>,
    /// The conversation of agy's fork, and the account it was made with.
    #[serde(skip_serializing_if = "Option::is_none")]
    agy_conversation: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    agy_account: Option<String>,
}

/// One question, as each agent's way of asking gets it.
struct Job {
    session_id: String,
    /// The session's folder.
    cwd: String,
    /// The copy's own folder (its real path), where the agent runs.
    dir: PathBuf,
    prompt: String,
    /// Claude Code: the one asked for, None for that of the transcript. Codex and Antigravity: the session's, None to
    /// leave it to the agent.
    model: Option<String>,
    effort: String,
    account: String,
    spec: RunSpec,
    /// ~/.claude, whose projects/ every account's folder links to (accounts.rs).
    claude_dir: PathBuf,
    halt: Halt,
    left: Mutex<Left>,
}

impl Job {
    /// Writes down what the copy leaves, before it is made (agy's conversation: as soon as its id is known).
    fn mark(&self, change: impl FnOnce(&mut Left)) -> Result<(), Failed> {
        let mut left = self.left.lock().unwrap();
        change(&mut left);
        let tmp = self.dir.join(format!("{LEFT}.tmp"));
        serde_json::to_string(&*left)
            .map_err(std::io::Error::from)
            .and_then(|text| std::fs::write(&tmp, text))
            .and_then(|()| std::fs::rename(&tmp, self.dir.join(LEFT)))
            .map_err(|e| Failed::log("could not write down what a copy leaves", e))
    }
}

/// An id of a session or a conversation that may go into a path and among a command's arguments.
fn is_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && !id.starts_with('-')
        && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
}

/// A model's name, as an agent takes it.
fn is_model(model: &str) -> bool {
    (1..=100).contains(&model.len())
        && !model.starts_with('-')
        && model
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_.:[]/-".contains(&c))
}

/// The question as an argument of its own: one that begins with "-" would be read as an option.
fn as_argument(prompt: &str) -> String {
    if prompt.starts_with('-') {
        format!("\n{prompt}")
    } else {
        prompt.into()
    }
}

/// The first line of `text` that says something, cut to 200 characters.
fn first_line(text: &str) -> Option<String> {
    text.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(|l| l.chars().take(200).collect())
}

/// "覗けませんでした", with why when it is known.
fn not_answered(why: Option<&str>) -> Failed {
    Failed::Say(why.map_or_else(
        || "覗けませんでした。".to_string(),
        |why| format!("覗けませんでした（{why}）。"),
    ))
}

/// The copies of this gasho-daemon.
pub(crate) struct AskCopies {
    root: PathBuf,
    /// `root` without links, once there: the agents name the folder they run in so.
    real_root: OnceLock<PathBuf>,
    slots: Arc<Semaphore>,
    /// Set when gasho-daemon ends.
    closing: watch::Sender<bool>,
    /// The length of a second of a copy's time, in ms: the tests shorten it.
    second_ms: AtomicU64,
}

impl AskCopies {
    /// Whether none is asked, nor waits to be.
    pub(super) fn is_idle(&self) -> bool {
        self.slots.available_permits() == MAX_COPIES
    }

    pub(super) fn new(plugin_data_dir: &Path) -> AskCopies {
        AskCopies {
            root: plugin_data_dir.join(FOLDER),
            real_root: OnceLock::new(),
            slots: Arc::new(Semaphore::new(MAX_COPIES)),
            closing: watch::Sender::new(false),
            second_ms: AtomicU64::new(1000),
        }
    }

    /// Whether `cwd` is a copy's folder.
    pub(super) fn holds(&self, cwd: &Path) -> bool {
        is_inside(cwd, &self.root) || self.real_root.get().is_some_and(|r| is_inside(cwd, r))
    }

    /// Makes the folder of a copy: its real path, and its lock, held until the copy is cleaned up.
    fn make(&self) -> std::io::Result<(PathBuf, std::fs::File)> {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true).mode(0o700).create(&self.root)?;
        let root = self.root.canonicalize()?;
        let _ = self.real_root.set(root.clone());
        let dir = root.join(random_uuid());
        builder.recursive(false).create(&dir)?;
        let locked = std::fs::File::create(dir.join(LOCK)).and_then(|lock| {
            lock.try_lock().map_err(std::io::Error::from)?;
            Ok(lock)
        });
        match locked {
            Ok(lock) => Ok((dir, lock)),
            Err(e) => {
                let _ = std::fs::remove_dir_all(&dir);
                Err(e)
            }
        }
    }

    /// Stops every copy, and waits until each has been cleaned up: gasho-daemon ends. None starts after.
    pub(super) async fn stop_all(&self) {
        self.closing.send_replace(true);
        let all = u32::try_from(MAX_COPIES).unwrap_or(u32::MAX);
        let _ = tokio::time::timeout(STOP * 3, self.slots.acquire_many(all)).await;
    }
}

/// Removes what a copy left outside `dir`, then `dir`. `agy`: how to run agy with the account of its fork, and the
/// homes that hold its conversations. With `keep`, `dir` stays when agy could not remove the fork's conversation: the
/// next gasho-daemon tries once more.
async fn clean_up(dir: &Path, left: &Left, claude_dir: &Path, agy: Option<(&RunSpec, &[PathBuf])>, keep: bool) {
    let mut done = true;
    if let Some(project) = &left.claude_project {
        // Read back from a file after a crash: only the folder Claude Code would make for this one.
        if is_project_of(project, dir, claude_dir) {
            done &= remove(project).await;
        } else {
            log!("not removing {}: it is not a copy's", project.display());
        }
    }
    if let (Some(conversation), Some((spec, homes))) = (&left.agy_conversation, agy)
        && let Err(e) = agy::clean(conversation, spec, homes, dir).await
    {
        log!(
            "could not remove the conversation {conversation} of a copy {e}",
            e = aside(&e)
        );
        done = false;
    }
    if done || !keep {
        remove(dir).await;
    }
}

/// Whether `project` is the folder of ~/.claude/projects/ named after the copy's folder `dir`.
fn is_project_of(project: &Path, dir: &Path, claude_dir: &Path) -> bool {
    project
        == claude_dir
            .join("projects")
            .join(project_dir_name(&dir.to_string_lossy()))
}

/// Removes a folder, without following links: whether it is gone.
async fn remove(dir: &Path) -> bool {
    match tokio::fs::remove_dir_all(dir).await {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            log!("could not remove {} {e}", dir.display());
            false
        }
        _ => true,
    }
}

impl Daemon {
    /// Whether a copy of the session can be asked, or why not, for the person.
    pub(crate) fn can_ask_copy(&self, session_id: &str) -> Result<(), String> {
        self.session_runnable(session_id).map(|_| ())
    }

    /// Asks a copy of the session `session_id` once, and gives its answer. It returns, however it ends, once what the
    /// copy made is removed. It stops when `stop` says true or its sender is gone; when what is returned is let go of,
    /// the copy stops too, and is cleaned up behind.
    pub(crate) async fn ask_copy(
        &self,
        session_id: &str,
        prompt: String,
        options: AskCopyOptions,
        stop: watch::Receiver<bool>,
    ) -> Result<String, AskCopyError> {
        let say = |text: &str| AskCopyError::Say(text.into());
        let (agent, account) = self.session_runnable(session_id).map_err(AskCopyError::Say)?;
        if !is_id(session_id) {
            return Err(say(BAD_ID));
        }
        let model = match agent {
            Agent::Claude => options.model,
            Agent::Codex | Agent::Antigravity => self.copy_model(agent, session_id),
        };
        if model.as_deref().is_some_and(|m| !is_model(m)) {
            return Err(say(BAD_MODEL));
        }
        let effort = options.effort.unwrap_or_else(|| EFFORT.into());
        if !(1..=20).contains(&effort.len()) || !effort.bytes().all(|c| c.is_ascii_lowercase()) {
            return Err(say(BAD_EFFORT));
        }
        let cwd = self
            .state
            .lock()
            .unwrap()
            .tracked
            .get(session_id)
            .map(|i| i.cwd.clone())
            .unwrap_or_default();
        let copies = self.ask_copies.clone();
        let seconds = (options.timeout.as_secs_f64().round() as u64).clamp(MIN_SECONDS, MAX_SECONDS);
        let time = Duration::from_millis(copies.second_ms.load(Ordering::SeqCst) * seconds);
        // Gone with this call.
        let (_waited_for, gone) = watch::channel(false);
        let halt = Halt {
            until: Instant::now() + time,
            stops: Some([stop, gone, copies.closing.subscribe()]),
        };
        let spec = self.run_spec(agent, &account);
        let homes = self.agy_homes(&account, &spec);
        let claude_dir = self.cfg.claude_dir.clone();
        let session_id = session_id.to_string();
        let asked = tokio::spawn(async move {
            let _slot = tokio::select! {
                biased;
                why = halt.wait() => return Err(Failed::Halted(why)),
                slot = copies.slots.acquire() => slot,
            };
            // The lock goes last, once the folder is gone.
            let (dir, _lock) = copies
                .make()
                .map_err(|e| Failed::log("could not make the folder of a copy", e))?;
            let job = Job {
                session_id,
                cwd,
                dir,
                prompt,
                model,
                effort,
                account,
                spec,
                claude_dir,
                halt,
                left: Mutex::default(),
            };
            let answer = match agent {
                Agent::Claude => claude::ask(&job).await,
                Agent::Codex => codex::ask(&job).await,
                Agent::Antigravity => agy::ask(&job).await,
            };
            let left = job.left.lock().unwrap().clone();
            clean_up(
                &job.dir,
                &left,
                &job.claude_dir,
                Some((&job.spec, homes.as_slice())),
                true,
            )
            .await;
            answer
        });
        match asked.await {
            Ok(Ok(answer)) => Ok(answer),
            Ok(Err(Failed::Say(text))) => Err(AskCopyError::Say(text)),
            Ok(Err(Failed::Log(text))) => Err(AskCopyError::Log(text)),
            Ok(Err(Failed::Halted(Why::Asked))) => Err(say(STOPPED)),
            Ok(Err(Failed::Halted(Why::TimeIsUp))) => Err(AskCopyError::Say(format!(
                "{seconds} 秒のうちに答えが返らなかったので、止めました。"
            ))),
            Err(e) => Err(AskCopyError::Log(e.to_string())),
        }
    }

    /// The model a session of Codex or Antigravity runs on, as far as gasho-daemon knows it.
    fn copy_model(&self, agent: Agent, session_id: &str) -> Option<String> {
        let sessions = match agent {
            Agent::Codex => self.codex.sessions(),
            _ => self.antigravity.sessions(),
        };
        sessions
            .into_iter()
            .find(|s| s.session_id == session_id)
            .and_then(|s| s.model)
            .filter(|m| !m.is_empty())
    }

    /// The homes whose ~/.gemini may hold the conversations of an agy of `account`, which `spec` runs: that of "home",
    /// which every account links to, and the account's own, which agy makes what "home" does not have yet in.
    fn agy_homes(&self, account: &str, spec: &RunSpec) -> Vec<PathBuf> {
        let mut homes = vec![self.cfg.agy_home.clone()];
        if account != HOME
            && let Some((_, own)) = spec.env.iter().rfind(|(k, _)| k == "HOME")
        {
            homes.push(own.into());
        }
        homes
    }

    /// Removes what the copies left that a gasho-daemon ended in the middle of (when this one starts). A folder that is
    /// not of a copy's shape, or whose copy runs, is left as it is.
    pub(super) async fn sweep_copies(&self) {
        let Ok(root) = self.ask_copies.root.canonicalize() else {
            return;
        };
        let _ = self.ask_copies.real_root.set(root.clone());
        let Ok(entries) = std::fs::read_dir(&root) else {
            return;
        };
        let dirs: Vec<PathBuf> = entries
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()) && is_session_id(&e.file_name().to_string_lossy()))
            .map(|e| e.path())
            .collect();
        for dir in dirs {
            let Ok(lock) = std::fs::File::open(dir.join(LOCK)) else {
                // The lock is the first thing in it: without one, it is empty (or not ours).
                let _ = std::fs::remove_dir(&dir);
                continue;
            };
            if lock.try_lock().is_err() {
                continue;
            }
            let mut left: Left = std::fs::read_to_string(dir.join(LEFT))
                .ok()
                .and_then(|text| serde_json::from_str(&text).ok())
                .unwrap_or_default();
            // Never a session's own conversation.
            left.agy_conversation = left.agy_conversation.filter(|c| is_id(c) && !self.acp_has(c));
            log!("cleaning up the copy {} left before", dir.display());
            let account = self.agy_account(left.agy_account.as_deref());
            let agy = left.agy_conversation.is_some().then(|| {
                let spec = self.run_spec(Agent::Antigravity, &account);
                let homes = self.agy_homes(&account, &spec);
                (spec, homes)
            });
            let agy = agy.as_ref().map(|(spec, homes)| (spec, homes.as_slice()));
            clean_up(&dir, &left, &self.cfg.claude_dir, agy, false).await;
        }
    }
}
