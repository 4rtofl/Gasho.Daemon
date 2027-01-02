// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The mark of a worktree of a pull request from a fork (4rtofl/Gasho.Daemon#686). Its settings and instructions are the
// fork's, and Claude Code asks nothing about them when it trusts the repository: so nothing starts there until the person
// has said yes to its HEAD. Both are refs of the worktree alone, which the commits of the fork cannot write and which go
// with the worktree: the github-review plugin writes MARK, and gasho-daemon CONFIRMED.
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::log;
use crate::util::{Run, RunError, run};

/// Marks the worktree, whatever it points at.
const MARK: &str = "refs/worktree/gasho/fork";
/// The HEAD the person said yes to.
const CONFIRMED: &str = "refs/worktree/gasho/confirmed";

/// Why nothing starts in a marked worktree without the person's yes.
pub const UNCONFIRMED: &str = "fork の PR の worktree で、今の中身はまだ確かめられていないので、起動しませんでした。Gasho の画面の「新しいセッション」でこのフォルダーを選んで起動し、確かめてから、もう一度試してください。";
const UNREADABLE: &str =
    "fork の PR の worktree かどうかを git で読めなかったので、起動しませんでした。もう一度試してください。";
const WARNING: &str = "fork の PR の worktree です。起動すると、fork の作者が置いた設定と指示が読み込まれます。";
/// What an agent reads at the top of a worktree.
const NAMES: [&str; 4] = [".claude", "CLAUDE.md", "CLAUDE.local.md", ".mcp.json"];

/// The marked worktrees a folder is in whose HEAD the person has not said yes to.
pub struct Unconfirmed {
    /// Their top folders, with the HEAD to keep once the person said yes (none when it has no commit to name).
    tops: Vec<(PathBuf, Option<String>)>,
    /// What the person is asked with.
    pub warnings: Vec<String>,
}

async fn git(dir: &Path, args: &[&str]) -> Result<String, RunError> {
    let dir = dir.to_string_lossy();
    // No hook of the repository: one kept in the worktree would be the fork's (core.hooksPath).
    let no_hooks = format!("core.hooksPath={}", gasho_os::fs::no_folder());
    let all: Vec<&str> = ["-C", dir.as_ref(), "-c", no_hooks.as_str()]
        .into_iter()
        .chain(args.iter().copied())
        .collect();
    let o = Run {
        timeout: Duration::from_secs(15),
        env: &[("GIT_OPTIONAL_LOCKS", "0"), ("LC_ALL", "C")],
        ..Run::default()
    };
    run("git", &all, &o).await
}

/// Whether `top` is a worktree or a submodule whose git folder is there: its `.git` is a file that names it.
async fn is_linked(top: &Path) -> bool {
    let Ok(text) = tokio::fs::read_to_string(top.join(".git")).await else {
        return false;
    };
    match text.trim().strip_prefix("gitdir: ") {
        Some(dir) => tokio::fs::metadata(top.join(dir)).await.is_ok(),
        None => false,
    }
}

/// What `name` points at, among lines of "<refname> <objectname>".
fn pointed<'a>(refs: &'a str, name: &str) -> Option<&'a str> {
    refs.lines().find_map(|l| l.strip_prefix(name)?.strip_prefix(' '))
}

/// The marked worktrees `dir` is in (itself or a folder above it) that the person has yet to say yes to. None: it may
/// start as any folder. Err: why it cannot be told.
pub async fn unconfirmed(dir: &Path) -> Result<Option<Unconfirmed>, String> {
    let Ok(dir) = gasho_os::fs::real_path_async(dir).await else {
        return Ok(None);
    };
    let mut tops = Vec::new();
    let mut names: Vec<String> = Vec::new();
    // Found by their `.git`, which no commit can hold, and not by asking git from `dir`: a folder of the fork's can look
    // to git like a repository of its own.
    for top in dir.ancestors() {
        if tokio::fs::symlink_metadata(top.join(".git")).await.is_err() {
            continue;
        }
        let refs = git(
            top,
            &[
                "for-each-ref",
                "--format=%(refname) %(objectname)",
                "refs/worktree/gasho/",
            ],
        )
        .await;
        let refs = match refs {
            Ok(refs) => refs,
            Err(e) => {
                log!(
                    "could not read whether {} is a fork's worktree {}",
                    top.display(),
                    e.logged()
                );
                if is_linked(top).await {
                    return Err(UNREADABLE.into());
                }
                continue;
            }
        };
        if pointed(&refs, MARK).is_none() {
            continue;
        }
        let head = git(top, &["rev-parse", "-q", "--verify", "HEAD"]).await.ok();
        let head = head.map(|h| h.trim().to_string());
        if head.is_some() && head.as_deref() == pointed(&refs, CONFIRMED) {
            continue;
        }
        for name in NAMES {
            let Ok(found) = tokio::fs::symlink_metadata(top.join(name)).await else {
                continue;
            };
            let shown = if found.is_dir() {
                format!("{name}/")
            } else {
                name.to_string()
            };
            if !names.contains(&shown) {
                names.push(shown);
            }
        }
        tops.push((top.to_path_buf(), head));
    }
    if tops.is_empty() {
        return Ok(None);
    }
    let warnings = std::iter::once(WARNING.to_string()).chain(names).collect();
    Ok(Some(Unconfirmed { tops, warnings }))
}

impl Unconfirmed {
    /// Keeps that the person said yes to what these worktrees had when they were asked about.
    pub async fn confirm(&self) {
        for (top, head) in &self.tops {
            let Some(head) = head else { continue };
            if let Err(e) = git(top, &["update-ref", CONFIRMED, head]).await {
                // They are asked again the next time.
                log!(
                    "could not keep the yes to the fork's worktree {} {}",
                    top.display(),
                    e.logged()
                );
            }
        }
    }
}
