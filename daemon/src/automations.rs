// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The automations (4rtofl/Gasho.Epic#251; Gasho.Hub's docs/automations.md): an event on GitHub or a time that starts a
// session in a folder and sends it a prompt. This keeps them, what they ran (the runs) and the events done with in the
// state folder, checks a definition and tells whether an event is one of an automation's. Reading GitHub is github.rs's,
// the times schedule.rs's; the daemon's part (daemon/automations.rs) runs them.
pub mod github;
pub mod schedule;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use gasho_protocol::{
    Automation, AutomationChecksConclusion, AutomationCommentOn, AutomationDay, AutomationEvent, AutomationEventKind,
    AutomationFolder, AutomationReviewState, AutomationRun, AutomationTrigger, Int,
};
use serde::{Deserialize, Serialize};

use crate::log;

/// Sessions started a day (from the working server's midnight), by all the automations together.
pub const DAILY_LIMIT: usize = 20;
/// The runs kept, the latest.
pub const RUNS_KEPT: usize = 500;
/// How far back from the last read a read of GitHub looks again: its search may list a change a little late.
pub const OVERLAP_MS: i64 = 5 * 60 * 1000;
/// How far back the events done with are kept, at least: a schedule looks back a week, and a read of GitHub takes the
/// reviews and comments this far back (not only those after the read began), as a read that lists a whole page goes on
/// from its last one, and the next ones may have reviews and comments older than it.
pub const KEPT_MS: i64 = 8 * 24 * 3600 * 1000;
/// The words of a prompt filled in with the event's.
pub const PLACEHOLDERS: [&str; 6] = ["number", "repo", "branch", "url", "author", "title"];
const MAX_NAME: usize = 80;
const MAX_FILTER: usize = 1000;
const MAX_PROMPT: usize = 20_000;

/// An event, as read from GitHub or a schedule: what an automation's trigger is matched against, and what its prompt is
/// filled in with.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Event {
    /// The same event has the same key, read again or not: "review:<id>", "comment:<id>",
    /// "checks:<repo>#<number>@<commit>:<state>", "schedule:<ms>", "review-request:<id>" (a request made again is
    /// another).
    pub key: String,
    pub kind: Kind,
    pub at: i64,
    pub repo: Option<String>,
    pub number: Option<i64>,
    pub title: Option<String>,
    pub url: Option<String>,
    /// Who reviewed or commented; for a review requested, who opened the pull request.
    pub author: Option<String>,
    /// Of whom a review was requested (its login).
    pub reviewer: Option<String>,
    /// Who gh is logged in as, when the event was read: what a reviewer "@me" is.
    pub viewer: Option<String>,
    /// A review's verdict, the checks' conclusion ("success", "failure").
    pub state: Option<String>,
    pub branch: Option<String>,
    /// A review's or comment's text, matched against `body`.
    pub body: Option<String>,
    /// Of a pull request (a comment may be of an issue).
    pub pr: bool,
    /// A pull request from a fork: its branch is not one of the repository's.
    pub fork: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    #[default]
    Review,
    Checks,
    Comment,
    Schedule,
    ReviewRequest,
}

impl Event {
    pub fn protocol(&self) -> AutomationEvent {
        AutomationEvent {
            kind: match self.kind {
                Kind::Review => AutomationEventKind::Review,
                Kind::Checks => AutomationEventKind::Checks,
                Kind::Comment => AutomationEventKind::Comment,
                Kind::Schedule => AutomationEventKind::Schedule,
                Kind::ReviewRequest => AutomationEventKind::ReviewRequest,
            },
            at: Int(self.at),
            repo: self.repo.clone(),
            number: self.number.map(Int),
            title: self.title.clone(),
            url: self.url.clone(),
            author: self.author.clone(),
            reviewer: self.reviewer.clone(),
            state: self.state.clone(),
            branch: self.branch.clone(),
        }
    }
}

/// The repository an automation reads on GitHub ("owner/name"), for a trigger of GitHub's.
pub fn repo_of(t: &AutomationTrigger) -> Option<&str> {
    match t {
        AutomationTrigger::Review { repo, .. }
        | AutomationTrigger::Checks { repo, .. }
        | AutomationTrigger::Comment { repo, .. }
        | AutomationTrigger::ReviewRequest { repo, .. } => Some(repo),
        AutomationTrigger::Schedule { .. } | AutomationTrigger::Unrecognized => None,
    }
}

fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// The login "@me" stands for: the one gh is logged in as.
pub const ME: &str = "@me";

/// Whether the event is one the trigger starts on (its time left aside).
pub fn matches(t: &AutomationTrigger, e: &Event) -> bool {
    let repo = |r: &str| e.repo.as_deref().is_some_and(|x| same(x, r));
    let author = |a: &Option<String>| {
        a.as_deref()
            .is_none_or(|a| e.author.as_deref().is_some_and(|x| same(x, a)))
    };
    let body = |b: &Option<String>| {
        b.as_deref()
            .is_none_or(|b| e.body.as_deref().is_some_and(|x| x.contains(b)))
    };
    match t {
        AutomationTrigger::Review {
            repo: r,
            author: a,
            state,
            body: b,
        } => {
            e.kind == Kind::Review
                && repo(r)
                && author(a)
                && body(b)
                && state.is_none_or(|s| e.state.as_deref() == Some(review_state_word(s)))
        }
        AutomationTrigger::Checks { repo: r, conclusion } => {
            e.kind == Kind::Checks
                && repo(r)
                && conclusion.is_none_or(|c| e.state.as_deref() == Some(conclusion_word(c)))
        }
        AutomationTrigger::Comment {
            repo: r,
            on,
            author: a,
            body: b,
        } => {
            e.kind == Kind::Comment
                && repo(r)
                && author(a)
                && body(b)
                && on.is_none_or(|on| (on == AutomationCommentOn::Pr) == e.pr)
        }
        AutomationTrigger::ReviewRequest {
            repo: r,
            reviewer,
            author: a,
        } => {
            let reviewer = reviewer.as_deref().is_none_or(|who| {
                let who = if same(who, ME) { e.viewer.as_deref() } else { Some(who) };
                who.is_some_and(|who| e.reviewer.as_deref().is_some_and(|x| same(x, who)))
            });
            e.kind == Kind::ReviewRequest && repo(r) && author(a) && reviewer
        }
        AutomationTrigger::Schedule { .. } | AutomationTrigger::Unrecognized => false,
    }
}

pub fn review_state_word(s: AutomationReviewState) -> &'static str {
    match s {
        AutomationReviewState::Approved => "approved",
        AutomationReviewState::ChangesRequested => "changes_requested",
        AutomationReviewState::Commented => "commented",
        AutomationReviewState::Unrecognized => "",
    }
}

pub fn conclusion_word(c: AutomationChecksConclusion) -> &'static str {
    match c {
        AutomationChecksConclusion::Success => "success",
        AutomationChecksConclusion::Failure => "failure",
        AutomationChecksConclusion::Unrecognized => "",
    }
}

/// Whether the trigger's event is always of a pull request: one whose branch a worktree can have checked out.
fn of_pull_requests(t: &AutomationTrigger) -> bool {
    match t {
        AutomationTrigger::Review { .. }
        | AutomationTrigger::Checks { .. }
        | AutomationTrigger::ReviewRequest { .. } => true,
        AutomationTrigger::Comment { on, .. } => *on == Some(AutomationCommentOn::Pr),
        AutomationTrigger::Schedule { .. } | AutomationTrigger::Unrecognized => false,
    }
}

/// The placeholders written in a prompt ("{number}"): a word of a-z between braces.
fn placeholders(prompt: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let mut rest = prompt;
    while let Some(open) = rest.find('{') {
        rest = &rest[open + 1..];
        let word = rest.split('}').next().unwrap_or_default();
        if rest.len() > word.len() && !word.is_empty() && word.bytes().all(|b| b.is_ascii_lowercase()) {
            found.push(word);
        }
    }
    found
}

/// The prompt with the event's values in place of its placeholders.
pub fn fill(prompt: &str, e: &Event) -> String {
    let value = |p: &str| match p {
        "number" => e.number.map(|n| n.to_string()),
        "repo" => e.repo.clone(),
        "branch" => e.branch.clone(),
        "url" => e.url.clone(),
        "author" => e.author.clone(),
        "title" => e.title.clone(),
        _ => None,
    };
    let mut out = String::new();
    let mut rest = prompt;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        match after.find('}').filter(|&close| PLACEHOLDERS.contains(&&after[..close])) {
            Some(close) => {
                // In one pass, so that a value is not filled in again; the values are typed into the session's
                // terminal, so they bring no control characters.
                let v = value(&after[..close]).unwrap_or_default();
                out.extend(v.chars().filter(|c| !c.is_control()));
                rest = &after[close + 1..];
            }
            None => {
                out.push('{');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

fn is_repo(s: &str) -> bool {
    let mut parts = s.split('/');
    let ok = |p: Option<&str>| {
        p.is_some_and(|p| {
            !p.is_empty() && p.len() <= 100 && p.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        })
    };
    ok(parts.next()) && ok(parts.next()) && parts.next().is_none()
}

fn filter_ok(v: &Option<String>) -> bool {
    v.as_deref()
        .is_none_or(|v| !v.is_empty() && v.chars().count() <= MAX_FILTER && !v.contains(['\n', '\r']))
}

/// What a definition gets wrong (the folder's being there aside), in words for the person; None when it is right.
pub fn check(name: &str, trigger: &AutomationTrigger, folder: &AutomationFolder, prompt: &str) -> Option<String> {
    let name_len = name.chars().count();
    if name.trim() != name || name_len == 0 || name_len > MAX_NAME || name.chars().any(char::is_control) {
        return Some(format!(
            "名前は、前後に空白の無い 1〜{MAX_NAME} 文字にしてください（改行は入れられません）。"
        ));
    }
    if let Some(repo) = repo_of(trigger)
        && !is_repo(repo)
    {
        return Some(format!(
            "リポジトリは GitHub の owner/name の形で指定してください：{repo}"
        ));
    }
    match trigger {
        AutomationTrigger::Review {
            author, body, state, ..
        } => {
            if *state == Some(AutomationReviewState::Unrecognized) {
                return Some("レビューの判定は approved・changes_requested・commented のどれかです。".into());
            }
            if !filter_ok(author) || !filter_ok(body) {
                return Some(format!(
                    "付けた人と本文の文字は、改行の無い 1〜{MAX_FILTER} 文字にしてください。"
                ));
            }
        }
        AutomationTrigger::Checks { conclusion, .. } => {
            if *conclusion == Some(AutomationChecksConclusion::Unrecognized) {
                return Some("CI の結果は success・failure のどちらかです。".into());
            }
        }
        AutomationTrigger::Comment { author, body, on, .. } => {
            if *on == Some(AutomationCommentOn::Unrecognized) {
                return Some("コメントの付く先は issue・pr のどちらかです。".into());
            }
            if !filter_ok(author) || !filter_ok(body) {
                return Some(format!(
                    "付けた人と本文の文字は、改行の無い 1〜{MAX_FILTER} 文字にしてください。"
                ));
            }
        }
        AutomationTrigger::ReviewRequest { reviewer, author, .. } => {
            if !filter_ok(reviewer) || !filter_ok(author) {
                return Some(format!(
                    "頼まれた人と PR を立てた人は、改行の無い 1〜{MAX_FILTER} 文字にしてください。"
                ));
            }
            if reviewer.as_deref().is_some_and(|r| r.contains('/')) {
                return Some(
                    "チームへのレビューの依頼では起動できません。頼まれた人の login を指定してください。".into(),
                );
            }
        }
        AutomationTrigger::Schedule { at, days } => {
            if schedule::clock_of(at).is_none() {
                return Some(format!("時刻は HH:MM（00:00〜23:59）で指定してください：{at}"));
            }
            if let Some(days) = days {
                let mut seen = days.clone();
                seen.sort_by_key(|d| *d as u8);
                seen.dedup();
                if days.is_empty() || seen.len() != days.len() || days.contains(&AutomationDay::Unrecognized) {
                    return Some("曜日は sun・mon・tue・wed・thu・fri・sat を重ねずに指定してください。".into());
                }
            }
        }
        AutomationTrigger::Unrecognized => return Some("この gasho-daemon の知らない出来事です。".into()),
    }
    match folder {
        AutomationFolder::Worktree if !of_pull_requests(trigger) => {
            return Some(
                "PR のブランチの worktree で起動できるのは、レビュー・CI・PR のコメント・レビューの依頼の自動処理だけです。フォルダーを指定してください。"
                    .into(),
            );
        }
        AutomationFolder::Path(p) if !Path::new(p).is_absolute() => {
            return Some(format!("フォルダーは絶対パスで指定してください：{p}"));
        }
        AutomationFolder::Unrecognized => return Some("この gasho-daemon の知らないフォルダーの決め方です。".into()),
        _ => {}
    }
    let prompt_len = prompt.chars().count();
    if prompt.trim().is_empty() || prompt_len > MAX_PROMPT {
        return Some(format!("送る文は 1〜{MAX_PROMPT} 文字にしてください。"));
    }
    for p in placeholders(prompt) {
        if !PLACEHOLDERS.contains(&p) {
            return Some(format!(
                "送る文の {{{p}}} は埋められません。使えるのは {} です。",
                PLACEHOLDERS.map(|p| format!("{{{p}}}")).join("・")
            ));
        }
        let has = match p {
            "branch" => of_pull_requests(trigger),
            _ => repo_of(trigger).is_some(),
        };
        if !has {
            return Some(format!("送る文の {{{p}}} は、この出来事では埋められません。"));
        }
    }
    None
}

/// The events done with, and when each repository was read last: kept so that an event starts an automation once,
/// also when gasho-daemon starts again.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Events {
    /// "<automation id> <event key>" → the event's time.
    pub done: BTreeMap<String, i64>,
    /// The repository ("owner/name", lower case) → when its last read began (ms).
    pub read: BTreeMap<String, i64>,
}

impl Events {
    pub fn key(automation: &str, event: &str) -> String {
        format!("{automation} {event}")
    }

    /// Forgets the events that no read looks at any more: older than every repository's last read (less the overlap),
    /// and older than KEPT_MS.
    pub fn prune(&mut self, now: i64) {
        let oldest_read = self.read.values().min().copied().unwrap_or(now);
        let before = (oldest_read - 2 * OVERLAP_MS).min(now - KEPT_MS);
        self.done.retain(|_, at| *at >= before);
    }
}

/// The automations, their runs and the events done with, as kept in the state folder.
pub struct Store {
    dir: PathBuf,
    /// In the order they were added.
    pub automations: Vec<Automation>,
    /// The latest last.
    pub runs: Vec<AutomationRun>,
    pub events: Events,
}

const AUTOMATIONS_FILE: &str = "automations.json";
const RUNS_FILE: &str = "automation-runs.json";
const EVENTS_FILE: &str = "automation-events.json";

#[derive(Serialize, Deserialize, Default)]
struct AutomationsFile {
    #[serde(default)]
    automations: Vec<Automation>,
}

#[derive(Serialize, Deserialize, Default)]
struct RunsFile {
    #[serde(default)]
    runs: Vec<AutomationRun>,
}

fn read_json<T: for<'de> Deserialize<'de> + Default>(file: &Path) -> T {
    match std::fs::read_to_string(file) {
        Ok(text) => serde_json::from_str(&text).unwrap_or_else(|e| {
            log!("{}: cannot read it ({e}); starting without it", file.display());
            T::default()
        }),
        Err(_) => T::default(),
    }
}

/// Written beside the file and renamed over it, only its owner can read it: an exit while writing leaves the last one.
fn write_json(file: &Path, v: &impl Serialize) {
    let write = || -> std::io::Result<()> {
        use std::os::unix::fs::DirBuilderExt;
        if let Some(dir) = file.parent() {
            std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
        }
        let text = serde_json::to_string_pretty(v).map_err(std::io::Error::other)? + "\n";
        let tmp = PathBuf::from(format!("{}.{}.tmp", file.display(), std::process::id()));
        crate::terminal::write_private(&tmp, &text)?;
        std::fs::rename(&tmp, file)
    };
    if let Err(e) = write() {
        log!("could not save {} {e}", file.display());
    }
}

impl Store {
    pub fn load(dir: &Path) -> Store {
        let automations: AutomationsFile = read_json(&dir.join(AUTOMATIONS_FILE));
        let runs: RunsFile = read_json(&dir.join(RUNS_FILE));
        Store {
            dir: dir.to_path_buf(),
            // One this version cannot run is left out (it could not be written again either).
            automations: automations
                .automations
                .into_iter()
                .filter(|a| check(&a.name, &a.trigger, &a.folder, &a.prompt).is_none())
                .collect(),
            runs: runs.runs,
            events: read_json(&dir.join(EVENTS_FILE)),
        }
    }

    pub fn save_automations(&self) {
        write_json(
            &self.dir.join(AUTOMATIONS_FILE),
            &AutomationsFile {
                automations: self.automations.clone(),
            },
        );
    }

    pub fn save_runs(&self) {
        write_json(
            &self.dir.join(RUNS_FILE),
            &RunsFile {
                runs: self.runs.clone(),
            },
        );
    }

    pub fn save_events(&self) {
        write_json(&self.dir.join(EVENTS_FILE), &self.events);
    }

    /// The automation an id names, or else a name.
    pub fn find(&self, id_or_name: &str) -> Option<usize> {
        self.automations
            .iter()
            .position(|a| a.id == id_or_name)
            .or_else(|| self.automations.iter().position(|a| a.name == id_or_name))
    }

    pub fn add_run(&mut self, run: AutomationRun) {
        if let Some(a) = self.automations.iter_mut().find(|a| a.id == run.automation_id) {
            a.last_run_at = Some(run.at);
        }
        self.runs.push(run);
        let over = self.runs.len().saturating_sub(RUNS_KEPT);
        self.runs.drain(..over);
    }

    /// The sessions started since `since` (the day's midnight).
    pub fn started_since(&self, since: i64) -> usize {
        self.runs
            .iter()
            .filter(|r| r.session_id.is_some() && r.at.0 >= since)
            .count()
    }

    /// The runs of the automation `id` (or of all), the latest first, at most `limit`.
    pub fn runs_of(&self, id: Option<&str>, limit: usize) -> Vec<AutomationRun> {
        self.runs
            .iter()
            .rev()
            .filter(|r| id.is_none_or(|id| r.automation_id == id))
            .take(limit)
            .cloned()
            .collect()
    }
}

#[cfg(test)]
mod tests;
