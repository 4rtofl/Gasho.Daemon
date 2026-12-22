// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The issues and pull requests that the cards of a reply's numbers show (github.refs; 4rtofl/Gasho.Epic#1156), read
// with the working server's GitHub CLI (`gh api graphql`, with gh's own login) in one query. GitHub's API allows only
// so much an hour (GraphQL 5000 points), and a card is opened again and again: what was read of a number is kept 60 s,
// a number asked while it is read waits for that read, and once GitHub says its limit was reached it is not asked for
// a minute.
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use futures_util::FutureExt;
use futures_util::future::{BoxFuture, Shared};
use gasho_protocol::{
    GitHubRefAuthor, GitHubRefItem, GitHubRefItemChecks, GitHubRefItemChecksState, GitHubRefItemKind,
    GitHubRefItemState, GitHubRefItemStateReason, GitHubRefItemSubIssues, GitHubRefKey, GitHubRefResult,
    GitHubRefsError, Int,
};
use regex::Regex;
use serde_json::Value;

use crate::folders::{NO_GH, gh_logged_out, github_unreachable, last_said};
use crate::github::{ExecCode, ExecError, exec};
use crate::util::now_ms;

/// How many numbers one github.refs asks at most.
pub const MAX_REFS: usize = 20;
/// How long what was read of a number is kept (ms).
const KEEP_MS: i64 = 60_000;
/// How long GitHub is not asked once it said its limit was reached (ms).
const LIMITED_MS: i64 = 60_000;
/// gh's time for one query: the Gasho server waits about 15 s for the answer.
const TIMEOUT: Duration = Duration::from_secs(10);
const BUFFER: usize = 4 * 1024 * 1024;

const RATE_LIMITED: &str = "GitHub の API の上限に当たりました。しばらくしてから、もう一度開いてください。";
const LOGGED_OUT: &str = "この working server の GitHub CLI（gh）のログインが切れています。working server で gh auth login を実行してください。";

/// What a card shows of an issue or a pull request. `state` has an alias for each: GraphQL refuses one name of two
/// enum types (IssueState, PullRequestState) in the same selection.
const FRAGMENT: &str = "fragment Ref on IssueOrPullRequest { __typename \
     ... on Issue { title url issueState: state stateReason createdAt closedAt \
     author { __typename login avatarUrl(size: 64) } labels(first: 20) { nodes { name } } comments { totalCount } \
     subIssuesSummary { total completed } } \
     ... on PullRequest { title url prState: state isDraft createdAt closedAt mergedAt \
     author { __typename login avatarUrl(size: 64) } labels(first: 20) { nodes { name } } comments { totalCount } \
     additions deletions changedFiles headRefName baseRefName \
     commits(last: 1) { nodes { commit { statusCheckRollup { state contexts(first: 1) { totalCount \
     checkRunCountsByState { state count } statusContextCountsByState { state count } } } } } } } }";

/// Why GitHub could not be read: githubError, and the error for the person.
#[derive(Clone, Debug, PartialEq)]
pub struct RefsFailed {
    pub kind: GitHubRefsError,
    pub message: String,
}

impl RefsFailed {
    fn new(kind: GitHubRefsError, message: impl Into<String>) -> Self {
        RefsFailed {
            kind,
            message: message.into(),
        }
    }
}

/// A number of a repository, its owner and name in lower case (GitHub does not tell them by case).
type Key = (String, String, i64);
type Read = Arc<HashMap<Key, Option<GitHubRefItem>>>;
type Batch = Shared<BoxFuture<'static, Result<Read, RefsFailed>>>;

#[derive(Default)]
struct Kept {
    /// What was read of each number, and when (ms).
    stored: HashMap<Key, (i64, Option<GitHubRefItem>)>,
    /// The numbers being read, with the read (its serial).
    running: HashMap<Key, (u64, Batch)>,
    serial: u64,
    /// Until when GitHub is not asked (ms): it said its limit was reached.
    limited_until: i64,
}

/// Reads GitHub's issues and pull requests for github.refs, keeping what was read (see the top of this file).
pub struct GitHubRefs {
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    kept: Arc<Mutex<Kept>>,
}

impl Default for GitHubRefs {
    fn default() -> Self {
        Self::with_clock(Arc::new(now_ms))
    }
}

fn key_of(r: &GitHubRefKey) -> Key {
    (r.owner.to_lowercase(), r.repo.to_lowercase(), r.number.0)
}

/// Whether GitHub may have this number: an owner's name and a repository's name as GitHub makes them, and a number
/// from 1. One that cannot is null without asking.
fn may_be(r: &GitHubRefKey) -> bool {
    static OWNER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9_-]{0,38}$").unwrap());
    static REPO: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9._-]{1,100}$").unwrap());
    r.number.0 >= 1 && OWNER.is_match(&r.owner) && REPO.is_match(&r.repo) && r.repo != "." && r.repo != ".."
}

impl GitHubRefs {
    pub(crate) fn with_clock(now: Arc<dyn Fn() -> i64 + Send + Sync>) -> Self {
        GitHubRefs {
            now,
            kept: Arc::new(Mutex::new(Kept::default())),
        }
    }

    /// github.refs: what `gh` (its path) reads of these numbers (1 to MAX_REFS), each once, in the order asked. Those
    /// kept and those being read are not asked again; the others are asked in one query.
    pub async fn read(&self, gh: &str, refs: &[GitHubRefKey]) -> Result<Vec<GitHubRefResult>, RefsFailed> {
        if refs.is_empty() || refs.len() > MAX_REFS {
            return Err(RefsFailed::new(
                GitHubRefsError::Failed,
                format!("github.refs は 1〜{MAX_REFS} 件の番号で頼んでください。"),
            ));
        }
        let mut asked: Vec<(&GitHubRefKey, Key)> = Vec::new();
        for r in refs {
            let k = key_of(r);
            if !asked.iter().any(|(_, a)| *a == k) {
                asked.push((r, k));
            }
        }
        let mut found: HashMap<Key, Option<GitHubRefItem>> = HashMap::new();
        let mut waits: Vec<Batch> = Vec::new();
        {
            let now = (self.now)();
            let mut kept = self.kept.lock().unwrap();
            kept.stored.retain(|_, (at, _)| now - *at < KEEP_MS);
            let mut missing = Vec::new();
            let mut serials = Vec::new();
            for (r, k) in &asked {
                if !may_be(r) {
                    found.insert(k.clone(), None);
                } else if let Some((_, item)) = kept.stored.get(k) {
                    found.insert(k.clone(), item.clone());
                } else if let Some((serial, b)) = kept.running.get(k) {
                    if !serials.contains(serial) {
                        serials.push(*serial);
                        waits.push(b.clone());
                    }
                } else {
                    missing.push(k.clone());
                }
            }
            if !missing.is_empty() {
                if now < kept.limited_until {
                    return Err(RefsFailed::new(GitHubRefsError::RateLimit, RATE_LIMITED));
                }
                kept.serial += 1;
                let serial = kept.serial;
                let batch = self.start(gh, missing.clone(), serial);
                for k in missing {
                    kept.running.insert(k, (serial, batch.clone()));
                }
                waits.push(batch);
            }
        }
        for b in waits {
            let read = b.await?;
            for (_, k) in &asked {
                if !found.contains_key(k)
                    && let Some(item) = read.get(k)
                {
                    found.insert(k.clone(), item.clone());
                }
            }
        }
        Ok(asked
            .into_iter()
            .map(|(r, k)| GitHubRefResult {
                owner: r.owner.clone(),
                repo: r.repo.clone(),
                number: r.number,
                item: found.remove(&k).flatten(),
            })
            .collect())
    }

    /// Reads these numbers with one gh, to the end even when the one who asked is gone (the others wait for it), and
    /// keeps what it read.
    fn start(&self, gh: &str, keys: Vec<Key>, serial: u64) -> Batch {
        let (gh, kept, now) = (gh.to_string(), self.kept.clone(), self.now.clone());
        let task = tokio::spawn(async move {
            let r = fetch(&gh, &keys).await;
            let mut k = kept.lock().unwrap();
            let at = now();
            match &r {
                Ok(read) => {
                    for (key, item) in read {
                        k.stored.insert(key.clone(), (at, item.clone()));
                    }
                }
                Err(e) if e.kind == GitHubRefsError::RateLimit => k.limited_until = at + LIMITED_MS,
                Err(_) => {}
            }
            for key in &keys {
                if k.running.get(key).is_some_and(|(s, _)| *s == serial) {
                    k.running.remove(key);
                }
            }
            r.map(Arc::new)
        });
        async move {
            task.await.unwrap_or_else(|e| {
                Err(RefsFailed::new(
                    GitHubRefsError::Failed,
                    format!("GitHub から取れませんでした：{e}"),
                ))
            })
        }
        .boxed()
        .shared()
    }
}

/// The numbers by repository, the repositories in the order first asked.
fn by_repo(keys: &[Key]) -> Vec<((String, String), Vec<i64>)> {
    let mut repos: Vec<((String, String), Vec<i64>)> = Vec::new();
    for (o, r, n) in keys {
        match repos.iter_mut().find(|(k, _)| k.0 == *o && k.1 == *r) {
            Some((_, ns)) => ns.push(*n),
            None => repos.push(((o.clone(), r.clone()), vec![*n])),
        }
    }
    repos
}

/// gh's arguments for one query of these numbers: `r<i>` the i-th repository (its owner and name given as the
/// variables `o<i>` and `r<i>`), and in it `n<number>` each of its numbers.
fn query_args(repos: &[((String, String), Vec<i64>)]) -> Vec<String> {
    let mut vars = Vec::new();
    let mut body = String::new();
    let mut given = Vec::new();
    for (i, ((o, r), ns)) in repos.iter().enumerate() {
        vars.push(format!("$o{i}: String!, $r{i}: String!"));
        body.push_str(&format!(" r{i}: repository(owner: $o{i}, name: $r{i}) {{"));
        for n in ns {
            body.push_str(&format!(" n{n}: issueOrPullRequest(number: {n}) {{ ...Ref }}"));
        }
        body.push_str(" }");
        given.extend(["-f".to_string(), format!("o{i}={o}"), "-f".into(), format!("r{i}={r}")]);
    }
    let mut args = vec![
        "api".to_string(),
        "graphql".into(),
        "-f".into(),
        format!("query=query({}) {{{body} }} {FRAGMENT}", vars.join(", ")),
    ];
    args.extend(given);
    args
}

/// Reads these numbers with one query. A repository that is not there (or cannot be seen) and a number it does not
/// have are null: GraphQL says NOT_FOUND (FORBIDDEN, when an organization's rules keep gh's login out) for those, and gh
/// ends with 1, but prints what it read.
async fn fetch(gh: &str, keys: &[Key]) -> Result<HashMap<Key, Option<GitHubRefItem>>, RefsFailed> {
    let repos = by_repo(keys);
    let (stdout, failed) = match exec(gh, &query_args(&repos), TIMEOUT, BUFFER).await {
        Ok(out) => (out.stdout, None),
        Err(e) if e.code == Some(ExecCode::Name("ENOENT".into())) => {
            return Err(RefsFailed::new(GitHubRefsError::GhMissing, NO_GH));
        }
        Err(e) if e.killed == Some(true) => {
            return Err(RefsFailed::new(
                GitHubRefsError::Failed,
                "GitHub から、時間内に取れませんでした。",
            ));
        }
        Err(e) => (e.stdout.clone(), Some(e)),
    };
    let body: Option<Value> = serde_json::from_str(&stdout).ok();
    let errors = body
        .as_ref()
        .and_then(|b| b["errors"].as_array().cloned())
        .unwrap_or_default();
    if errors.iter().any(|e| e["type"] == "RATE_LIMITED") {
        return Err(RefsFailed::new(GitHubRefsError::RateLimit, RATE_LIMITED));
    }
    let only_missing = errors
        .iter()
        .all(|e| matches!(e["type"].as_str(), Some("NOT_FOUND" | "FORBIDDEN")));
    match body.as_ref().map(|b| &b["data"]) {
        Some(data) if data.is_object() && only_missing => Ok(read_of(data, &repos)),
        _ => Err(why(failed.as_ref(), &errors)),
    }
}

/// What the query read of each number.
fn read_of(data: &Value, repos: &[((String, String), Vec<i64>)]) -> HashMap<Key, Option<GitHubRefItem>> {
    let mut read = HashMap::new();
    for (i, ((o, r), ns)) in repos.iter().enumerate() {
        let repo = &data[format!("r{i}")];
        for n in ns {
            read.insert((o.clone(), r.clone(), *n), item_of(&repo[format!("n{n}")]));
        }
    }
    read
}

/// An issue or a pull request as GraphQL gave it (FRAGMENT); none when it is neither, or lacks what a card needs.
fn item_of(v: &Value) -> Option<GitHubRefItem> {
    let text = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(String::from);
    let int = |v: &Value| v.as_i64().map(Int);
    let (kind, state) = match v["__typename"].as_str()? {
        "Issue" => (
            GitHubRefItemKind::Issue,
            match v["issueState"].as_str()? {
                "OPEN" => GitHubRefItemState::Open,
                "CLOSED" => GitHubRefItemState::Closed,
                _ => return None,
            },
        ),
        "PullRequest" => (
            GitHubRefItemKind::Pr,
            match v["prState"].as_str()? {
                "OPEN" => GitHubRefItemState::Open,
                "CLOSED" => GitHubRefItemState::Closed,
                "MERGED" => GitHubRefItemState::Merged,
                _ => return None,
            },
        ),
        _ => return None,
    };
    let issue = kind == GitHubRefItemKind::Issue;
    let pr = |v: &Value| if issue { None } else { int(v) };
    let a = &v["author"];
    Some(GitHubRefItem {
        kind,
        title: text(&v["title"])?,
        url: text(&v["url"])?,
        state,
        state_reason: match v["stateReason"].as_str() {
            Some("COMPLETED") if issue => Some(GitHubRefItemStateReason::Completed),
            Some("NOT_PLANNED") if issue => Some(GitHubRefItemStateReason::NotPlanned),
            Some("REOPENED") if issue => Some(GitHubRefItemStateReason::Reopened),
            Some("DUPLICATE") if issue => Some(GitHubRefItemStateReason::Duplicate),
            _ => None,
        },
        draft: !issue && v["isDraft"] == true,
        author: text(&a["login"]).map(|login| GitHubRefAuthor {
            login,
            avatar_url: text(&a["avatarUrl"]).unwrap_or_default(),
            bot: a["__typename"] == "Bot",
        }),
        created_at: text(&v["createdAt"])?,
        closed_at: text(&v["closedAt"]),
        merged_at: if issue { None } else { text(&v["mergedAt"]) },
        labels: v["labels"]["nodes"]
            .as_array()
            .map(|ns| ns.iter().filter_map(|n| text(&n["name"])).collect())
            .unwrap_or_default(),
        comments: int(&v["comments"]["totalCount"]).unwrap_or(Int(0)),
        sub_issues: issue
            .then(|| {
                let s = &v["subIssuesSummary"];
                Some(GitHubRefItemSubIssues {
                    completed: int(&s["completed"])?,
                    total: int(&s["total"])?,
                })
            })
            .flatten(),
        additions: pr(&v["additions"]),
        deletions: pr(&v["deletions"]),
        changed_files: pr(&v["changedFiles"]),
        head_ref_name: if issue { None } else { text(&v["headRefName"]) },
        base_ref_name: if issue { None } else { text(&v["baseRefName"]) },
        checks: if issue {
            None
        } else {
            checks_of(&v["commits"]["nodes"][0]["commit"]["statusCheckRollup"])
        },
    })
}

/// The checks of a pull request's last commit: check runs and commit statuses, counted by GitHub (a pull request can
/// have more of them than a page). None when it has none, or gh's login may not read them.
fn checks_of(rollup: &Value) -> Option<GitHubRefItemChecks> {
    let contexts = &rollup["contexts"];
    let total = contexts["totalCount"].as_i64().filter(|n| *n > 0)?;
    let counted = |states: &[&str]| -> i64 {
        ["checkRunCountsByState", "statusContextCountsByState"]
            .iter()
            .filter_map(|k| contexts[k].as_array())
            .flatten()
            .filter(|c| c["state"].as_str().is_some_and(|s| states.contains(&s)))
            .filter_map(|c| c["count"].as_i64())
            .sum()
    };
    let going = counted(&["EXPECTED", "IN_PROGRESS", "PENDING", "QUEUED", "REQUESTED", "WAITING"]).min(total);
    let failed = counted(&["ACTION_REQUIRED", "ERROR", "FAILURE", "STARTUP_FAILURE", "TIMED_OUT"]);
    let state = if failed > 0 || matches!(rollup["state"].as_str(), Some("FAILURE" | "ERROR")) {
        GitHubRefItemChecksState::Failure
    } else if going > 0 {
        GitHubRefItemChecksState::Pending
    } else {
        GitHubRefItemChecksState::Success
    };
    Some(GitHubRefItemChecks {
        state,
        done: Int(total - going),
        total: Int(total),
    })
}

/// Why the query read nothing, from what gh and GraphQL said.
fn why(failed: Option<&ExecError>, errors: &[Value]) -> RefsFailed {
    static BAD_TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)HTTP 401|Bad credentials").unwrap());
    static LIMIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)rate limit").unwrap());
    let said: Vec<&str> = errors.iter().filter_map(|e| e["message"].as_str()).collect();
    let text = format!("{}\n{}", failed.map_or("", |e| e.stderr.as_str()), said.join("\n"));
    if let Some(m) = gh_logged_out(&text) {
        return RefsFailed::new(GitHubRefsError::GhAuth, m);
    }
    if BAD_TOKEN.is_match(&text) {
        return RefsFailed::new(GitHubRefsError::GhAuth, LOGGED_OUT);
    }
    if LIMIT.is_match(&text) {
        return RefsFailed::new(GitHubRefsError::RateLimit, RATE_LIMITED);
    }
    if let Some(m) = github_unreachable(&text) {
        return RefsFailed::new(GitHubRefsError::Failed, m);
    }
    let fallback = failed.map_or("gh の答えを読めませんでした", |e| e.message.as_str());
    RefsFailed::new(
        GitHubRefsError::Failed,
        format!("GitHub から取れませんでした：{}", last_said(&text, fallback)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicI64, Ordering};

    /// A folder of the test's own.
    fn tmp() -> (tempfile::TempDir, PathBuf) {
        let t = tempfile::Builder::new().prefix("gasho-refs-").tempdir().unwrap();
        let dir = std::fs::canonicalize(t.path()).unwrap();
        (t, dir)
    }

    /// A fake `gh` (as GASHO_GH_BIN names it) that logs each run's arguments on one line, then runs `body` (sh).
    fn fake_gh(dir: &Path, name: &str, body: &str) -> (String, PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let gh = dir.join(name);
        let log = dir.join(format!("{name}.log"));
        std::fs::write(
            &gh,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" | tr '\\n' ' ' >> '{}'\necho >> '{}'\n{body}\n",
                log.display(),
                log.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
        (gh.to_string_lossy().into_owned(), log)
    }

    /// The runs of a fake gh, each its arguments.
    fn runs(log: &Path) -> Vec<String> {
        std::fs::read_to_string(log)
            .unwrap_or_default()
            .lines()
            .filter(|l| !l.is_empty())
            .map(String::from)
            .collect()
    }

    fn key(owner: &str, repo: &str, number: i64) -> GitHubRefKey {
        GitHubRefKey {
            owner: owner.into(),
            repo: repo.into(),
            number: Int(number),
        }
    }

    /// A clock the test moves (ms since the epoch).
    fn clock() -> (Arc<AtomicI64>, GitHubRefs) {
        let at = Arc::new(AtomicI64::new(1_000_000));
        let a = at.clone();
        (at, GitHubRefs::with_clock(Arc::new(move || a.load(Ordering::SeqCst))))
    }

    /// What GitHub answers for o/r#1 (an issue), o/r#2 (a merged pull request), o/r#9999 (none) and gone/x (a repository
    /// that does not exist): gh prints the answer and ends with 1, as it does when GraphQL says an error.
    const MIXED: &str = r#"cat <<'EOF'
{"data":{"r0":{"n1":{"__typename":"Issue","title":"カードを出す","url":"https://github.com/o/r/issues/1","issueState":"CLOSED","stateReason":"COMPLETED","createdAt":"2026-12-01T00:00:00Z","closedAt":"2026-12-02T00:00:00Z","author":{"__typename":"User","login":"alice","avatarUrl":"https://avatars.githubusercontent.com/u/1?v=4"},"labels":{"nodes":[{"name":"beta"},{"name":"ui-ux"}]},"comments":{"totalCount":3},"subIssuesSummary":{"total":3,"completed":2}},"n2":{"__typename":"PullRequest","title":"github.refs を足す","url":"https://github.com/o/r/pull/2","prState":"MERGED","isDraft":false,"createdAt":"2026-12-03T00:00:00Z","closedAt":"2026-12-04T00:00:00Z","mergedAt":"2026-12-04T00:00:00Z","author":{"__typename":"Bot","login":"gasho-bot","avatarUrl":"https://avatars.githubusercontent.com/in/2?v=4"},"labels":{"nodes":[]},"comments":{"totalCount":0},"additions":120,"deletions":7,"changedFiles":5,"headRefName":"feat/335-github-refs","baseRefName":"main","commits":{"nodes":[{"commit":{"statusCheckRollup":{"state":"PENDING","contexts":{"totalCount":12,"checkRunCountsByState":[{"state":"SUCCESS","count":7},{"state":"SKIPPED","count":1},{"state":"IN_PROGRESS","count":2},{"state":"QUEUED","count":1}],"statusContextCountsByState":[{"state":"SUCCESS","count":1},{"state":"PENDING","count":0}]}}}}]}},"n9999":null},"r1":null},"errors":[{"type":"NOT_FOUND","path":["r0","n9999"],"message":"Could not resolve to an issue or pull request with the number of 9999."},{"type":"NOT_FOUND","path":["r1"],"message":"Could not resolve to a Repository with the name 'gone/x'."}]}
EOF
echo 'gh: Could not resolve to an issue or pull request with the number of 9999.' >&2
exit 1"#;

    #[tokio::test]
    async fn the_issues_and_pull_requests_asked_are_read_in_one_query_and_those_not_there_are_null() {
        let (_t, dir) = tmp();
        let (gh, log) = fake_gh(&dir, "gh", MIXED);
        let (_, refs) = clock();
        let got = refs
            .read(
                &gh,
                &[
                    key("o", "r", 1),
                    key("o", "r", 2),
                    key("o", "r", 9999),
                    key("gone", "x", 5),
                    key("o", "r", 1),
                ],
            )
            .await
            .unwrap();
        // Each number once, in the order asked, as it was asked.
        let asked: Vec<_> = got
            .iter()
            .map(|r| (r.owner.as_str(), r.repo.as_str(), r.number.0))
            .collect();
        assert_eq!(
            asked,
            [("o", "r", 1), ("o", "r", 2), ("o", "r", 9999), ("gone", "x", 5)]
        );

        let issue = got[0].item.clone().unwrap();
        assert_eq!(issue.kind, GitHubRefItemKind::Issue);
        assert_eq!(issue.title, "カードを出す");
        assert_eq!(issue.url, "https://github.com/o/r/issues/1");
        assert_eq!(issue.state, GitHubRefItemState::Closed);
        assert_eq!(issue.state_reason, Some(GitHubRefItemStateReason::Completed));
        assert!(!issue.draft);
        let alice = issue.author.clone().unwrap();
        assert_eq!((alice.login.as_str(), alice.bot), ("alice", false));
        assert_eq!(alice.avatar_url, "https://avatars.githubusercontent.com/u/1?v=4");
        assert_eq!(issue.created_at, "2026-12-01T00:00:00Z");
        assert_eq!(issue.closed_at.as_deref(), Some("2026-12-02T00:00:00Z"));
        assert_eq!(issue.merged_at, None);
        assert_eq!(issue.labels, ["beta", "ui-ux"]);
        assert_eq!(issue.comments, Int(3));
        let sub = issue.sub_issues.clone().unwrap();
        assert_eq!((sub.completed, sub.total), (Int(2), Int(3)));
        assert_eq!((issue.additions, issue.head_ref_name), (None, None));

        let pr = got[1].item.clone().unwrap();
        assert_eq!(pr.kind, GitHubRefItemKind::Pr);
        assert_eq!(pr.state, GitHubRefItemState::Merged);
        assert_eq!(pr.state_reason, None);
        assert!(!pr.draft);
        assert!(pr.author.as_ref().unwrap().bot);
        assert_eq!(pr.merged_at.as_deref(), Some("2026-12-04T00:00:00Z"));
        assert_eq!(pr.labels, Vec::<String>::new());
        assert_eq!(pr.comments, Int(0));
        assert_eq!(pr.sub_issues, None);
        assert_eq!(
            (pr.additions, pr.deletions, pr.changed_files),
            (Some(Int(120)), Some(Int(7)), Some(Int(5)))
        );
        assert_eq!(pr.head_ref_name.as_deref(), Some("feat/335-github-refs"));
        assert_eq!(pr.base_ref_name.as_deref(), Some("main"));
        // 4rtofl/Gasho.Daemon#410: the checks of its last commit, all of them counted.
        let checks = pr.checks.clone().unwrap();
        assert_eq!(
            (checks.state, checks.done, checks.total),
            (GitHubRefItemChecksState::Pending, Int(9), Int(12))
        );
        assert_eq!(issue.checks, None);

        // No such number, no such repository: null, and written as null.
        assert_eq!(got[2].item, None);
        assert_eq!(got[3].item, None);
        let json = serde_json::to_value(&got[3]).unwrap();
        assert_eq!(json["item"], serde_json::Value::Null);

        // One run of gh, one query: a repository each, the owner and the name given as variables.
        let runs = runs(&log);
        assert_eq!(runs.len(), 1, "{runs:?}");
        let run = &runs[0];
        assert!(run.starts_with("api graphql"), "{run}");
        assert!(run.contains("r0: repository(owner: $o0, name: $r0)"), "{run}");
        assert!(run.contains("r1: repository(owner: $o1, name: $r1)"), "{run}");
        assert!(run.contains("n9999: issueOrPullRequest(number: 9999)"), "{run}");
        assert_eq!(run.matches("n1: issueOrPullRequest").count(), 1, "{run}");
        for v in ["o0=o", "r0=r", "o1=gone", "r1=x"] {
            assert!(run.contains(v), "{v}: {run}");
        }
    }

    #[test]
    fn the_checks_of_a_pull_request_are_failed_going_on_or_passed_and_none_without_any() {
        use GitHubRefItemChecksState::{Failure, Pending, Success};
        let read = |state: &str, total: i64, runs: &[(&str, i64)], statuses: &[(&str, i64)]| {
            let counts = |c: &[(&str, i64)]| -> Vec<Value> {
                c.iter()
                    .map(|(s, n)| serde_json::json!({ "state": s, "count": n }))
                    .collect()
            };
            checks_of(&serde_json::json!({ "state": state, "contexts": { "totalCount": total,
                "checkRunCountsByState": counts(runs), "statusContextCountsByState": counts(statuses) } }))
            .map(|c| (c.state, c.done.0, c.total.0))
        };
        assert_eq!(
            read("SUCCESS", 6, &[("SUCCESS", 4), ("SKIPPED", 1)], &[("SUCCESS", 1)]),
            Some((Success, 6, 6))
        );
        // One that failed already says so while the others go on.
        assert_eq!(
            read("PENDING", 5, &[("FAILURE", 1), ("QUEUED", 3)], &[("SUCCESS", 1)]),
            Some((Failure, 2, 5))
        );
        assert_eq!(
            read("PENDING", 3, &[("SUCCESS", 2)], &[("EXPECTED", 1)]),
            Some((Pending, 2, 3))
        );
        assert_eq!(read("FAILURE", 1, &[("CANCELLED", 1)], &[]), Some((Failure, 1, 1)));
        assert_eq!(read("SUCCESS", 0, &[], &[]), None);
        assert_eq!(checks_of(&Value::Null), None);
    }

    #[tokio::test]
    async fn a_number_read_within_60_seconds_is_not_asked_of_github_again_nor_one_being_read() {
        let (_t, dir) = tmp();
        let (gh, log) = fake_gh(&dir, "gh", &format!("sleep 0.3\n{MIXED}"));
        let (at, refs) = clock();

        // Asked twice at once: one run of gh.
        let one = [key("o", "r", 1)];
        let (a, b) = tokio::join!(refs.read(&gh, &one), refs.read(&gh, &one));
        assert_eq!(a.unwrap()[0].item.as_ref().unwrap().title, "カードを出す");
        assert_eq!(b.unwrap()[0].item.as_ref().unwrap().title, "カードを出す");
        assert_eq!(runs(&log).len(), 1);

        // Again within 60 s, also by another case of its name: not asked.
        at.fetch_add(59_000, Ordering::SeqCst);
        let again = refs.read(&gh, &[key("O", "R", 1)]).await.unwrap();
        assert_eq!(again[0].item.as_ref().unwrap().title, "カードを出す");
        assert_eq!(again[0].owner, "O");
        assert_eq!(runs(&log).len(), 1);

        // With one not read yet: only that one is asked.
        refs.read(&gh, &[key("o", "r", 1), key("o", "r", 2)]).await.unwrap();
        let all = runs(&log);
        assert_eq!(all.len(), 2, "{all:?}");
        assert!(
            all[1].contains("n2: issueOrPullRequest") && !all[1].contains("n1: issueOrPullRequest"),
            "{}",
            all[1]
        );

        // Past 60 s: asked again.
        at.fetch_add(2_000, Ordering::SeqCst);
        refs.read(&gh, &[key("o", "r", 1)]).await.unwrap();
        assert_eq!(runs(&log).len(), 3);
    }

    #[tokio::test]
    async fn why_github_could_not_be_read_no_gh_not_logged_in_the_limit_reached() {
        let (_t, dir) = tmp();
        let one = [key("o", "r", 1)];

        let (_, refs) = clock();
        let no_gh = dir.join("no-gh").to_string_lossy().into_owned();
        let e = refs.read(&no_gh, &one).await.unwrap_err();
        assert_eq!(e.kind, GitHubRefsError::GhMissing);
        assert!(e.message.contains("GitHub CLI（gh）がありません"), "{}", e.message);

        let (logged_out, _) = fake_gh(
            &dir,
            "lo",
            "echo 'To get started with GitHub CLI, please run:  gh auth login' >&2\necho 'Alternatively, populate the GH_TOKEN environment variable with a GitHub API authentication token.' >&2\nexit 4",
        );
        let e = refs.read(&logged_out, &one).await.unwrap_err();
        assert_eq!(e.kind, GitHubRefsError::GhAuth);
        assert!(e.message.contains("ログインしていません"), "{}", e.message);

        let (bad_token, _) = fake_gh(
            &dir,
            "bad",
            "echo 'HTTP 401: Bad credentials (https://api.github.com/graphql)' >&2\nexit 1",
        );
        assert_eq!(
            refs.read(&bad_token, &one).await.unwrap_err().kind,
            GitHubRefsError::GhAuth
        );

        let (other, other_log) = fake_gh(&dir, "other", "echo 'something odd' >&2\nexit 1");
        let e = refs.read(&other, &one).await.unwrap_err();
        assert_eq!(e.kind, GitHubRefsError::Failed);
        assert!(e.message.contains("something odd"), "{}", e.message);
        // What failed is not kept: asked again.
        refs.read(&other, &one).await.unwrap_err();
        assert_eq!(runs(&other_log).len(), 2);

        // GitHub's limit: said in GraphQL's errors, or by the REST API's 403.
        let (limited, limited_log) = fake_gh(
            &dir,
            "limited",
            r#"echo '{"errors":[{"type":"RATE_LIMITED","message":"API rate limit exceeded for user ID 1."}]}'
echo 'gh: API rate limit exceeded for user ID 1.' >&2
exit 1"#,
        );
        let (_, refs) = clock();
        let e = refs.read(&limited, &one).await.unwrap_err();
        assert_eq!(e.kind, GitHubRefsError::RateLimit);
        assert!(e.message.contains("上限"), "{}", e.message);
        // Once GitHub said so, it is not asked for a while.
        assert_eq!(
            refs.read(&limited, &[key("o", "r", 2)]).await.unwrap_err().kind,
            GitHubRefsError::RateLimit
        );
        assert_eq!(runs(&limited_log).len(), 1);

        let (secondary, _) = fake_gh(
            &dir,
            "secondary",
            "echo 'HTTP 403: You have exceeded a secondary rate limit. Please wait a few minutes before you try again.' >&2\nexit 1",
        );
        let (_, refs) = clock();
        assert_eq!(
            refs.read(&secondary, &one).await.unwrap_err().kind,
            GitHubRefsError::RateLimit
        );
    }

    #[tokio::test]
    async fn from_1_to_20_numbers_are_asked_and_those_that_cannot_be_github_s_are_null_without_asking() {
        let (_t, dir) = tmp();
        let (gh, log) = fake_gh(&dir, "gh", MIXED);
        let (_, refs) = clock();
        assert_eq!(refs.read(&gh, &[]).await.unwrap_err().kind, GitHubRefsError::Failed);
        let many: Vec<_> = (1..=21).map(|n| key("o", "r", n)).collect();
        assert_eq!(refs.read(&gh, &many).await.unwrap_err().kind, GitHubRefsError::Failed);
        assert_eq!(runs(&log).len(), 0);

        let odd = refs
            .read(
                &gh,
                &[
                    key("o", "r", 0),
                    key("o\"x", "r", 1),
                    key("o", "r/../x", 1),
                    key("", "r", 1),
                ],
            )
            .await
            .unwrap();
        assert!(odd.iter().all(|r| r.item.is_none()), "{odd:?}");
        assert_eq!(runs(&log).len(), 0);
    }
}
