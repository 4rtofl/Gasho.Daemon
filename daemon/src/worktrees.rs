// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Removing a worktree of a repository (worktree.remove; worktrees.ts): which folders may be removed, what would be
// lost, and the removal itself. The sessions in the worktree are ended by the daemon before `remove_worktree` runs. Also
// which worktrees' folders are gone (worktree.check), and the worktrees made for subtasks (daemon/orchestration), and
// what was changed in them.
use std::path::{Path, PathBuf};
use std::time::Duration;

use gasho_os::fs::native;
use gasho_protocol::{Int, WorktreeChanges};
use serde::Serialize;

use crate::git::{list_worktrees, worktree_of};
use crate::managed::random_hex;
use crate::util::{Run, RunError, run};

/// `git worktree remove` deletes the folder's files, node_modules included: it may take a while. So may
/// `git worktree add`, which writes every file of the commit.
const FILES_TIMEOUT: Duration = Duration::from_secs(90);

/// git as git.ts runs it (`git(cwd, args, timeoutMs)`): no optional locks, stable English output.
async fn git(cwd: &Path, args: &[&str], timeout: Duration) -> Result<String, RunError> {
    git_with(cwd, args, timeout, &[], None).await
}

/// `git`, with `env` too, and with `stdin` written to it.
async fn git_with(
    cwd: &Path,
    args: &[&str],
    timeout: Duration,
    env: &[(&str, &str)],
    stdin: Option<&[u8]>,
) -> Result<String, RunError> {
    let cwd = cwd.to_string_lossy();
    let all: Vec<&str> = ["-C", cwd.as_ref()].into_iter().chain(args.iter().copied()).collect();
    let env = [&[("GIT_OPTIONAL_LOCKS", "0"), ("LC_ALL", "C")][..], env].concat();
    let o = Run {
        timeout,
        max_buffer: 32 * 1024 * 1024,
        env: &env,
        stdin,
        ..Run::default()
    };
    run("git", &all, &o).await
}

const QUICK: Duration = Duration::from_secs(15);

/// The setting with which git runs none of the repository's hooks.
fn no_hooks() -> String {
    format!("core.hooksPath={}", gasho_os::fs::no_folder())
}

/// A worktree that may be removed.
#[derive(Clone, Debug, PartialEq)]
pub struct RemovableWorktree {
    /// Its top folder, as git names it (a real path).
    pub path: String,
    /// The folder of its repository's main worktree.
    pub repo: String,
    pub branch: Option<String>,
}

/// Whether `top` is the main worktree of its repository: its git folder is the one that the repository's worktrees
/// share, where each of the others has a folder of its own. Its place in `git worktree list` does not tell: a bare
/// repository has no main worktree, and that of a submodule is listed by its git folder.
async fn is_main_worktree(top: &Path) -> Option<bool> {
    let out = git(top, &["rev-parse", "--git-dir", "--git-common-dir"], QUICK)
        .await
        .ok()?;
    let mut lines = out.lines();
    let own = gasho_os::fs::real_path_async(top.join(lines.next()?)).await.ok()?;
    let shared = gasho_os::fs::real_path_async(top.join(lines.next()?)).await.ok()?;
    Some(own == shared)
}

/// The worktree whose top folder is `dir`, when it may be removed: one that `git worktree list` lists, other than the
/// repository's main worktree. Any other folder is refused.
pub async fn removable_worktree(dir: &str) -> Result<RemovableWorktree, String> {
    if !Path::new(dir).is_absolute() {
        return Err("フォルダーを絶対パスで指定してください。".into());
    }
    let Ok(real) = gasho_os::fs::real_path_async(dir).await else {
        return Err(format!("フォルダーがありません：{dir}"));
    };
    let real = real.to_string_lossy().into_owned();
    let Some(own) = worktree_of(Path::new(&real)).await else {
        return Err("このフォルダーは git のリポジトリではありません。".into());
    };
    if own.path != real {
        return Err(
            "worktree の中のフォルダーは削除できません。worktree のフォルダーそのものを指定してください。".into(),
        );
    }
    match is_main_worktree(Path::new(&real)).await {
        Some(false) => {}
        Some(true) => {
            return Err("リポジトリの main の worktree（リポジトリのフォルダーそのもの）は削除できません。".into());
        }
        None => return Err("このフォルダーの git の情報を読めませんでした。".into()),
    }
    let listed = list_worktrees(Path::new(&own.repo)).await.unwrap_or_default();
    let Some(found) = listed.into_iter().find(|w| w.path == real) else {
        return Err("このフォルダーは、リポジトリの worktree の一覧にありません。".into());
    };
    Ok(RemovableWorktree {
        path: real,
        repo: own.repo,
        branch: found.branch,
    })
}

/// Those of `paths` whose folder is not there (worktree.check), as they were given. One that cannot be looked at for
/// another reason (no permission, a disk that fails) may be there, and a path that is not absolute names no worktree.
pub async fn gone_folders(paths: Vec<String>) -> Vec<String> {
    let mut gone = Vec::new();
    for path in paths {
        if Path::new(&path).is_absolute()
            && let Err(e) = tokio::fs::metadata(&path).await
            && e.kind() == std::io::ErrorKind::NotFound
        {
            gone.push(path);
        }
    }
    gone
}

fn is_sha(s: &str) -> bool {
    (7..=40).contains(&s.len()) && s.chars().all(|c| c.is_ascii_hexdigit())
}

/// Whether the repository of the worktree `dir` is bare and has no remote branches: `git clone --bare` takes the
/// remote's branches as its own, and is not set up to fetch them as the remote's.
async fn bare_without_remote_branches(dir: &Path) -> bool {
    if !git(dir, &["for-each-ref", "--count=1", "refs/remotes"], QUICK)
        .await
        .is_ok_and(|refs| refs.trim().is_empty())
    {
        return false;
    }
    let Ok(shared) = git(dir, &["rev-parse", "--git-common-dir"], QUICK).await else {
        return false;
    };
    // Asked there: in a worktree the answer is always "false".
    git(
        &dir.join(shared.trim_end_matches('\n')),
        &["rev-parse", "--is-bare-repository"],
        QUICK,
    )
    .await
    .is_ok_and(|bare| bare.trim() == "true")
}

/// What removing the worktree would lose: uncommitted changes (untracked files included, ignored ones not), and the
/// commits of its HEAD that no remote branch has (in a bare repository without remote branches, that no other branch
/// has). Commits given as `pushed` (and those before them) count as pushed, such as the head of a pull request merged
/// by squashing, whose branch on GitHub was then deleted.
pub async fn worktree_changes(dir: &Path, pushed: &[String]) -> Result<WorktreeChanges, String> {
    let status = git(dir, &["status", "--porcelain", "--untracked-files=all"], QUICK)
        .await
        .map_err(|e| e.message)?;
    let uncommitted = status.split('\n').filter(|l| !l.trim().is_empty()).count() as i64;
    if git(dir, &["rev-parse", "--verify", "--quiet", "HEAD"], QUICK)
        .await
        .is_err()
    {
        return Ok(WorktreeChanges {
            uncommitted: Int(uncommitted),
            unpushed: Int(0),
        });
    }
    // A commit this clone does not have cannot be one of HEAD's.
    let mut known = Vec::new();
    let mut seen = Vec::new();
    for s in pushed.iter().filter(|s| is_sha(s)) {
        if seen.contains(s) {
            continue;
        }
        seen.push(s.clone());
        let spec = format!("{s}^{{commit}}");
        if let Ok(out) = git(dir, &["rev-parse", "--verify", "--quiet", &spec], QUICK).await
            && !out.trim().is_empty()
        {
            known.push(out.trim().to_string());
        }
    }
    let mut other_branches = Vec::new();
    if bare_without_remote_branches(dir).await {
        // Not by the short name git gives, which is "heads/…" when a tag has the same one: --exclude would miss it.
        if let Ok(head) = git(dir, &["symbolic-ref", "--quiet", "HEAD"], QUICK).await
            && let Some(own) = head.trim().strip_prefix("refs/heads/")
        {
            other_branches.push(format!("--exclude={own}"));
        }
        other_branches.push("--branches".to_string());
    }
    let mut args = vec!["rev-list", "--count", "HEAD", "--not", "--remotes"];
    args.extend(other_branches.iter().map(String::as_str));
    args.extend(known.iter().map(String::as_str));
    // Without "--" git refuses "HEAD" in a folder that has something of that name.
    args.push("--");
    let out = git(dir, &args, QUICK).await.map_err(|e| e.message)?;
    Ok(WorktreeChanges {
        uncommitted: Int(uncommitted),
        unpushed: Int(out.trim().parse().unwrap_or(0)),
    })
}

/// Says what keeps a worktree from being removed, or None when nothing would be lost.
pub fn changes_problem(c: &WorktreeChanges) -> Option<String> {
    let mut parts = Vec::new();
    if c.uncommitted.0 > 0 {
        parts.push(format!("未コミットの変更が {} 件", c.uncommitted.0));
    }
    if c.unpushed.0 > 0 {
        parts.push(format!("push していない commit が {} 件", c.unpushed.0));
    }
    if parts.is_empty() {
        return None;
    }
    Some(format!(
        "この worktree には{}あるため、削除していません。",
        parts.join("、")
    ))
}

fn git_message(e: &RunError) -> String {
    let text = if e.stderr.trim().is_empty() {
        &e.message
    } else {
        &e.stderr
    };
    let lines: Vec<&str> = text.trim().split('\n').take(3).collect();
    lines.join(" ").chars().take(400).collect()
}

/// A worktree made for a subtask (daemon/orchestration/delegate.rs).
#[derive(Debug)]
pub struct AddedWorktree {
    pub worktree: RemovableWorktree,
    /// The folder in it that stands for the one it was made from.
    pub cwd: PathBuf,
    /// The commit it was made at.
    pub base: String,
}

/// Makes a worktree `name` of the repository of `cwd`, on a new branch of the same name, at the commit `at` or else the
/// one checked out there: in `<repository>-worktrees` beside the repository, or beside `cwd`'s own worktree when that is
/// in such a folder. The hooks of the repository are not run.
pub async fn add_worktree(cwd: &Path, name: &str, at: Option<&str>) -> Result<AddedWorktree, String> {
    // The superproject of a submodule: beside the submodule itself, the worktree would be a new file of it.
    let asked = [
        "rev-parse",
        "--show-toplevel",
        "--show-prefix",
        "--show-superproject-working-tree",
    ];
    let Ok(out) = git(cwd, &asked, QUICK).await else {
        return Err("このフォルダーは git のリポジトリではないため、worktree を作れません。".into());
    };
    let mut lines = out.lines();
    let top = PathBuf::from(native(lines.next().unwrap_or_default()));
    let inside = native(lines.next().unwrap_or_default());
    let outer = lines.next().map_or_else(|| top.clone(), |outer| native(outer).into());
    let at = at.unwrap_or("HEAD");
    let Ok(base) = git(cwd, &["rev-parse", "--verify", "--quiet", at], QUICK).await else {
        return Err("このリポジトリにはまだコミットがないため、worktree を作れません。".into());
    };
    let base = base.trim().to_string();
    let beside = top.parent().filter(|p| {
        p.file_name()
            .is_some_and(|n| n.to_string_lossy().ends_with("-worktrees"))
    });
    let folder = match (beside, outer.parent(), top.file_name()) {
        (Some(p), _, _) => p.to_path_buf(),
        (None, Some(p), Some(own)) => p.join(format!("{}-worktrees", own.to_string_lossy())),
        _ => return Err(format!("worktree を置く場所がありません：{}", top.display())),
    };
    let path = folder.join(name);
    let shown = path.to_string_lossy().into_owned();
    let no_hooks = no_hooks();
    let args: [&str; 9] = ["-c", &no_hooks, "worktree", "add", "--quiet", "-b", name, &shown, &base];
    git(cwd, &args, FILES_TIMEOUT)
        .await
        .map_err(|e| format!("worktree を作れませんでした：{}", git_message(&e)))?;
    let same = path.join(inside);
    Ok(AddedWorktree {
        cwd: if same.is_dir() { same } else { path },
        worktree: RemovableWorktree {
            path: shown,
            repo: top.to_string_lossy().into_owned(),
            branch: Some(name.into()),
        },
        base,
    })
}

/// How many uncommitted changes are listed.
const UNCOMMITTED_SHOWN: usize = 20;

/// Lists each uncommitted change. No program that the repository's settings name to watch the files is run.
const STATUS: [&str; 7] = [
    "-c",
    "core.fsmonitor=false",
    "-c",
    "core.quotePath=false",
    "status",
    "--porcelain",
    "--untracked-files=all",
];

/// The first of `changes`, and how many more there are.
fn first_of<'a>(changes: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut lines: Vec<String> = changes.map(String::from).collect();
    let over = lines.len().saturating_sub(UNCOMMITTED_SHOWN);
    if over > 0 {
        lines.truncate(UNCOMMITTED_SHOWN);
        lines.push(format!("… ほか {over} 件"));
    }
    lines
}

/// The uncommitted changes in the worktree of `cwd`, which one that add_worktree makes at its commit does not have: the
/// lines of `git status --porcelain`, with each untracked file, and how many more there are.
pub async fn uncommitted(cwd: &Path) -> Result<Vec<String>, String> {
    let out = git(cwd, &STATUS, QUICK).await.map_err(|e| git_message(&e))?;
    Ok(first_of(out.lines()))
}

/// The uncommitted changes of a worktree as a commit, for add_worktree.
#[derive(Debug)]
pub struct Carried {
    /// Its parent is the commit checked out there, which it is itself when there is nothing to carry.
    pub commit: String,
    /// What it does not have, as `uncommitted` lists it: the changes in submodules and in other repositories inside.
    pub left: Vec<String>,
}

/// Makes a commit of the uncommitted changes in the worktree of `cwd`, with its untracked files and without its ignored
/// ones. The files, the index, the branches and the stash there stay as they are: it is made with a copy of the index,
/// and is on no branch.
pub async fn carry_uncommitted(cwd: &Path) -> Result<Carried, String> {
    let scratch = std::env::temp_dir().join(format!("gasho-index-{}", random_hex(8)));
    let carried = carry_with(cwd, &scratch).await;
    let _ = tokio::fs::remove_dir_all(&scratch).await;
    carried
}

async fn carry_with(cwd: &Path, scratch: &Path) -> Result<Carried, String> {
    let asked = [
        "rev-parse",
        "--show-toplevel",
        "--git-path",
        "index",
        "HEAD",
        "HEAD^{tree}",
    ];
    let out = git(cwd, &asked, QUICK).await.map_err(|e| git_message(&e))?;
    let [top, index, head, tree] = out.lines().collect::<Vec<_>>()[..] else {
        return Err(format!("git rev-parse の答えを読めませんでした：{out}"));
    };
    let copy = scratch.join("index");
    gasho_os::fs::create_private_dir(scratch)
        .and_then(|()| copy_index(&cwd.join(index), &copy))
        .map_err(|e| format!("index を写せませんでした：{e}"))?;
    let copy = copy.to_string_lossy();
    let no_hooks = no_hooks();
    let git = async |args: &[&str], stdin: Option<&[u8]>| {
        let quiet = ["-c", "core.fsmonitor=false", "-c", &no_hooks];
        let env = [
            ("GIT_INDEX_FILE", copy.as_ref()),
            ("GIT_AUTHOR_NAME", "Gasho"),
            ("GIT_AUTHOR_EMAIL", "gasho@localhost"),
            ("GIT_COMMITTER_NAME", "Gasho"),
            ("GIT_COMMITTER_EMAIL", "gasho@localhost"),
        ];
        git_with(Path::new(top), &[&quiet[..], args].concat(), FILES_TIMEOUT, &env, stdin)
            .await
            .map_err(|e| git_message(&e))
    };
    git(&["add", "--update"], None).await?;
    let untracked = git(&["ls-files", "-z", "--others", "--exclude-standard"], None).await?;
    // Another repository inside is listed as a folder. `git add --all` would take it for a submodule.
    let files: String = untracked
        .split_inclusive('\0')
        .filter(|f| !f.ends_with("/\0"))
        .collect();
    let add = ["update-index", "--add", "--remove", "-z", "--stdin"];
    git(&add, Some(files.as_bytes())).await?;
    let now = git(&["write-tree"], None).await?;
    let now = now.trim();
    let commit = if now == tree {
        head.to_string()
    } else {
        let message = "任せたときの、コミットしていない変更（Gasho）";
        let made = git(&["commit-tree", now, "-p", head, "-m", message], None).await?;
        made.trim().to_string()
    };
    // What still differs from the index that has all of it.
    let status = git(&STATUS, None).await?;
    let left = status.lines().filter(|l| l.as_bytes().get(1) != Some(&b' '));
    Ok(Carried {
        commit,
        left: first_of(left),
    })
}

/// Copies the index `from`, if there is one, with its time: git takes a file changed since that for one that may differ,
/// and by a later one would miss a change made just after the index was written.
fn copy_index(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut from = match std::fs::File::open(from) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        opened => opened?,
    };
    let mut to = std::fs::File::create(to)?;
    std::io::copy(&mut from, &mut to)?;
    to.set_modified(from.metadata()?.modified()?)
}

/// What was done in a subtask's worktree, in short: the first of each, and how many there are.
#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Changes {
    /// None when no branch is checked out.
    pub branch: Option<String>,
    /// `git log --oneline`, the latest first.
    pub commits: Vec<String>,
    /// `git diff --stat` from the start to the files as they are now.
    pub diff_stat: Vec<String>,
    /// `git status --porcelain`: what is not committed.
    pub uncommitted: Vec<String>,
}

/// How many lines of each of Changes are given.
const CHANGES_SHOWN: usize = 30;
const CHANGES_TIMEOUT: Duration = Duration::from_secs(8);

/// What was changed in the worktree `top` since its commit `base`. No program that the repository's settings name to
/// watch the files or to compare them is run.
pub async fn changes_since(top: &Path, base: &str) -> Result<Changes, String> {
    let lines = async |args: &[&str]| -> Result<Vec<String>, String> {
        let all: Vec<&str> = ["-c", "core.fsmonitor=false", "-c", "core.quotePath=false"]
            .into_iter()
            .chain(args.iter().copied())
            .collect();
        let out = git(top, &all, CHANGES_TIMEOUT)
            .await
            .map_err(|e| format!("変更を読めませんでした：{}", git_message(&e)))?;
        let mut lines: Vec<String> = out.lines().map(String::from).collect();
        // The last line of a diffstat is its total.
        let total = lines.pop();
        let over = lines.len().saturating_sub(CHANGES_SHOWN);
        if over > 0 {
            lines.truncate(CHANGES_SHOWN);
            lines.push(format!("… ほか {over} 行"));
        }
        lines.extend(total);
        Ok(lines)
    };
    let since = format!("{base}..HEAD");
    let log = ["log", "--oneline", "--no-decorate", &since];
    let diff = [
        "diff",
        "--stat=100",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--ignore-submodules=all",
        base,
    ];
    let (branch, commits, diff_stat, uncommitted) = tokio::join!(
        git(top, &["symbolic-ref", "--quiet", "--short", "HEAD"], CHANGES_TIMEOUT),
        lines(&log),
        lines(&diff),
        lines(&["status", "--porcelain", "--ignore-submodules=all"]),
    );
    Ok(Changes {
        branch: branch.ok().map(|b| b.trim().to_string()),
        commits: commits?,
        diff_stat: diff_stat?,
        uncommitted: uncommitted?,
    })
}

/// Removes the worktree (`git worktree remove`; with `force`, also with changes, and when locked), then, with
/// `delete_branch`, its branch (`git branch -D`: a branch merged by squashing is not merged as git sees it). A branch
/// that cannot be deleted leaves a warning: the worktree is gone by then.
pub async fn remove_worktree(
    w: &RemovableWorktree,
    force: bool,
    delete_branch: bool,
) -> Result<Option<String>, String> {
    let mut args = vec!["worktree", "remove"];
    if force {
        args.extend(["--force", "--force"]);
    }
    args.push(&w.path);
    git(Path::new(&w.repo), &args, FILES_TIMEOUT)
        .await
        .map_err(|e| format!("git worktree remove が失敗しました：{}", git_message(&e)))?;
    let (true, Some(branch)) = (delete_branch, w.branch.as_deref()) else {
        return Ok(None);
    };
    match git(Path::new(&w.repo), &["branch", "-D", branch], QUICK).await {
        Ok(_) => Ok(None),
        Err(e) => Ok(Some(format!(
            "worktree は削除しましたが、ブランチ {branch} は削除できませんでした：{}",
            git_message(&e)
        ))),
    }
}

#[cfg(all(test, unix))]
pub(crate) mod tests {
    use super::*;
    use std::path::PathBuf;

    /// A repository pushed to a bare remote, with two worktrees beside it: "done" (pushed) and "wip".
    pub(crate) struct Repo {
        _tmp: tempfile::TempDir,
        pub dir: PathBuf,
        pub repo: PathBuf,
        pub remote: PathBuf,
        pub done: PathBuf,
        pub wip: PathBuf,
    }

    impl Repo {
        pub fn run(&self, cwd: &Path, args: &[&str]) -> String {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(cwd)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8(out.stdout).unwrap().trim().to_string()
        }

        pub fn commit(&self, cwd: &Path, msg: &str) -> String {
            let file: String = msg.chars().map(|c| if c.is_alphanumeric() { c } else { '-' }).collect();
            std::fs::write(cwd.join(format!("{file}.txt")), msg).unwrap();
            self.run(cwd, &["add", "-A"]);
            self.run(
                cwd,
                &[
                    "-c",
                    "user.name=Ama",
                    "-c",
                    "user.email=a@example.com",
                    "commit",
                    "-m",
                    msg,
                ],
            );
            self.run(cwd, &["rev-parse", "HEAD"])
        }

        pub fn branches(&self) -> Vec<String> {
            let mut b: Vec<String> = self
                .run(&self.repo, &["branch", "--format=%(refname:short)"])
                .split('\n')
                .map(String::from)
                .collect();
            b.sort();
            b
        }
    }

    pub(crate) fn setup() -> Repo {
        let tmp = tempfile::Builder::new().prefix("gasho-wt-").tempdir().unwrap();
        let dir = std::fs::canonicalize(tmp.path()).unwrap();
        let t = Repo {
            remote: dir.join("remote.git"),
            repo: dir.join("repo"),
            done: dir.join("repo-done"),
            wip: dir.join("repo-wip"),
            dir: dir.clone(),
            _tmp: tmp,
        };
        let s = |p: &Path| p.to_string_lossy().into_owned();
        t.run(&dir, &["init", "--bare", "-b", "main", &s(&t.remote)]);
        t.run(&dir, &["init", "-b", "main", &s(&t.repo)]);
        t.commit(&t.repo, "first");
        t.run(&t.repo, &["remote", "add", "origin", &s(&t.remote)]);
        t.run(&t.repo, &["push", "-u", "origin", "main"]);
        t.run(&t.repo, &["worktree", "add", "-b", "feat/done", &s(&t.done)]);
        t.commit(&t.done, "done work");
        t.run(&t.done, &["push", "origin", "feat/done"]);
        t.run(&t.repo, &["worktree", "add", "-b", "feat/wip", &s(&t.wip)]);
        t
    }

    fn rt() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    fn s(p: &Path) -> String {
        p.to_string_lossy().into_owned()
    }

    // 4rtofl/Gasho.Daemon#500
    #[test]
    fn a_worktree_is_added_beside_the_repository_on_a_branch_of_its_own_without_running_the_repositorys_hooks() {
        let t = setup();
        rt().block_on(async {
            let head = t.run(&t.repo, &["rev-parse", "HEAD"]);
            crate::util::write_program(
                &t.repo.join(".git/hooks/post-checkout"),
                "#!/bin/sh\ntouch ran-the-hook\n",
            );
            // Not committed: it stays behind.
            std::fs::write(t.repo.join("draft.txt"), "x").unwrap();
            let w = add_worktree(&t.repo, "fix-1", None).await.unwrap();
            let folder = t.dir.join("repo-worktrees");
            assert_eq!(w.cwd, folder.join("fix-1"));
            assert_eq!(
                (w.base.as_str(), w.worktree.branch.as_deref()),
                (head.as_str(), Some("fix-1"))
            );
            assert_eq!(t.run(&w.cwd, &["rev-parse", "--abbrev-ref", "HEAD"]), "fix-1");
            assert_eq!(t.run(&w.cwd, &["status", "--porcelain"]), "");
            assert!(!w.cwd.join("ran-the-hook").exists());
            // Its name taken: nothing is made.
            assert!(add_worktree(&t.repo, "fix-1", None).await.is_err());

            // From a folder in a worktree there: beside it, in the same folder of the commit checked out there.
            let inner = w.cwd.join("crates/a");
            std::fs::create_dir_all(&inner).unwrap();
            std::fs::write(inner.join("a.txt"), "a").unwrap();
            let base = t.commit(&w.cwd, "inner");
            let v = add_worktree(&inner, "fix-2", None).await.unwrap();
            assert_eq!(
                (v.cwd.clone(), v.base.as_str()),
                (folder.join("fix-2/crates/a"), base.as_str())
            );
            assert!(v.cwd.join("a.txt").exists());

            for a in [&v, &w] {
                assert_eq!(remove_worktree(&a.worktree, true, true).await, Ok(None));
                assert!(!Path::new(&a.worktree.path).exists());
            }
            assert!(!t.branches().iter().any(|b| b.starts_with("fix-")));
            let e = add_worktree(&t.dir, "fix-3", None).await.unwrap_err();
            assert!(e.contains("git のリポジトリではない"), "{e}");
        });
    }

    #[test]
    fn what_was_changed_in_a_worktree_since_it_was_made_is_told_in_short() {
        let t = setup();
        rt().block_on(async {
            let w = add_worktree(&t.repo, "fix-1", None).await.unwrap();
            let none = changes_since(&w.cwd, &w.base).await.unwrap();
            assert_eq!(none.branch.as_deref(), Some("fix-1"));
            assert!(none.commits.is_empty() && none.diff_stat.is_empty() && none.uncommitted.is_empty());

            for i in 0..39 {
                std::fs::write(w.cwd.join(format!("画面{i:02}.txt")), "x\n").unwrap();
            }
            t.commit(&w.cwd, "many");
            std::fs::write(w.cwd.join("画面00.txt"), "y\n").unwrap();
            std::fs::write(w.cwd.join("new.txt"), "n\n").unwrap();
            let c = changes_since(&w.cwd, &w.base).await.unwrap();
            assert_eq!(c.commits.len(), 1);
            // The first of them, how many more there are, and the total.
            assert_eq!(c.diff_stat.len(), CHANGES_SHOWN + 2);
            assert!(c.diff_stat[1].contains("画面00.txt"), "{c:?}");
            assert_eq!(c.diff_stat[CHANGES_SHOWN], "… ほか 10 行");
            assert!(c.diff_stat[CHANGES_SHOWN + 1].contains("40 files changed"), "{c:?}");
            assert_eq!(c.uncommitted, [" M 画面00.txt", "?? new.txt"]);
        });
    }

    #[test]
    fn only_a_worktree_that_git_lists_other_than_the_main_one_may_be_removed() {
        let t = setup();
        rt().block_on(async {
            assert_eq!(
                removable_worktree(&s(&t.done)).await,
                Ok(RemovableWorktree {
                    path: s(&t.done),
                    repo: s(&t.repo),
                    branch: Some("feat/done".into())
                })
            );
            assert!(
                removable_worktree(&s(&t.repo))
                    .await
                    .unwrap_err()
                    .contains("main の worktree")
            );
            std::fs::create_dir(t.done.join("sub")).unwrap();
            assert!(
                removable_worktree(&s(&t.done.join("sub")))
                    .await
                    .unwrap_err()
                    .contains("worktree の中のフォルダー")
            );
            let plain = t.dir.join("plain");
            std::fs::create_dir(&plain).unwrap();
            assert!(
                removable_worktree(&s(&plain))
                    .await
                    .unwrap_err()
                    .contains("git のリポジトリではありません")
            );
            assert!(
                removable_worktree(&s(&t.dir.join("nothing")))
                    .await
                    .unwrap_err()
                    .contains("フォルダーがありません")
            );
            assert!(removable_worktree("relative").await.unwrap_err().contains("絶対パス"));
            // Another repository's clone is its own main worktree.
            let other = t.dir.join("other");
            t.run(&t.dir, &["clone", "-q", &s(&t.remote), &s(&other)]);
            assert!(
                removable_worktree(&s(&other))
                    .await
                    .unwrap_err()
                    .contains("main の worktree")
            );
        });
    }

    #[test]
    fn the_main_worktree_of_a_submodule_may_not_be_removed_and_the_ones_beside_it_may() {
        let t = setup();
        let url = s(&t.remote);
        t.run(
            &t.repo,
            &["-c", "protocol.file.allow=always", "submodule", "add", &url, "sub"],
        );
        let sub = t.repo.join("sub");
        let linked = t.dir.join("sub-wt");
        t.run(&sub, &["worktree", "add", "-b", "feat/sub", &s(&linked)]);
        rt().block_on(async {
            for main in [&sub, &t.repo] {
                let refused = removable_worktree(&s(main)).await.unwrap_err();
                assert!(
                    refused.contains("main の worktree") && refused.contains("削除できません"),
                    "{refused}"
                );
            }
            assert_eq!(
                removable_worktree(&s(&linked)).await.unwrap().branch.as_deref(),
                Some("feat/sub")
            );
        });
    }

    /// `git clone --bare` of the remote, whose branches it has as its own (main and feat/done), with no worktree.
    fn bare_clone(t: &Repo) -> PathBuf {
        let bare = t.dir.join("bare.git");
        t.run(&t.dir, &["clone", "-q", "--bare", &s(&t.remote), &s(&bare)]);
        bare
    }

    #[test]
    fn every_worktree_of_a_bare_repository_is_removed_the_last_one_too() {
        let t = setup();
        let bare = bare_clone(&t);
        let (one, two) = (t.dir.join("one"), t.dir.join("two"));
        t.run(&bare, &["worktree", "add", "-b", "one", &s(&one)]);
        t.run(&bare, &["worktree", "add", "-b", "two", &s(&two)]);
        rt().block_on(async {
            for (top, branch) in [(&one, "one"), (&two, "two")] {
                let w = removable_worktree(&s(top)).await.unwrap();
                assert_eq!(
                    w,
                    RemovableWorktree {
                        path: s(top),
                        repo: s(&bare),
                        branch: Some(branch.into())
                    }
                );
                assert_eq!(changes_problem(&worktree_changes(top, &[]).await.unwrap()), None);
                assert_eq!(remove_worktree(&w, false, false).await, Ok(None));
                assert!(!top.exists());
            }
        });
    }

    #[test]
    fn in_a_bare_clone_the_commits_no_other_branch_has_are_not_pushed() {
        let t = setup();
        let bare = bare_clone(&t);
        let (one, detached) = (t.dir.join("one"), t.dir.join("detached"));
        t.run(&bare, &["worktree", "add", "-b", "one", &s(&one)]);
        t.run(&bare, &["worktree", "add", "--detach", &s(&detached), "main"]);
        // git's short name of the branch is then "heads/one".
        t.run(&bare, &["tag", "one"]);
        // core.bare is then no longer in the config its worktrees read.
        t.run(&one, &["sparse-checkout", "set", "--no-cone", "/*"]);
        rt().block_on(async {
            for (top, msg) in [(&one, "on one"), (&detached, "on no branch")] {
                assert_eq!(worktree_changes(top, &[]).await.unwrap().unpushed, Int(0));
                t.commit(top, msg);
                assert_eq!(worktree_changes(top, &[]).await.unwrap().unpushed, Int(1));
            }
            // Once it has the remote's branches, those tell what is pushed, as in any other repository.
            t.run(
                &bare,
                &["config", "remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"],
            );
            t.run(&bare, &["fetch", "-q"]);
            t.run(&bare, &["branch", "copy", "refs/heads/one"]);
            assert_eq!(worktree_changes(&one, &[]).await.unwrap().unpushed, Int(1));
        });
    }

    #[test]
    fn a_worktree_with_a_folder_named_head_is_removed() {
        let t = setup();
        // On macOS "head" is the same name; elsewhere only "HEAD" is what git takes for the revision.
        std::fs::create_dir(t.done.join("HEAD")).unwrap();
        rt().block_on(async {
            assert_eq!(
                worktree_changes(&t.done, &[]).await,
                Ok(WorktreeChanges {
                    uncommitted: Int(0),
                    unpushed: Int(0)
                })
            );
            let w = removable_worktree(&s(&t.done)).await.unwrap();
            assert_eq!(remove_worktree(&w, false, false).await, Ok(None));
            assert!(!t.done.exists());
        });
    }

    #[test]
    fn a_pushed_worktree_is_removed_with_its_branch_and_without_delete_branch_the_branch_stays() {
        let t = setup();
        rt().block_on(async {
            assert_eq!(
                worktree_changes(&t.done, &[]).await,
                Ok(WorktreeChanges {
                    uncommitted: Int(0),
                    unpushed: Int(0)
                })
            );
            let w = removable_worktree(&s(&t.done)).await.unwrap();
            assert_eq!(remove_worktree(&w, false, true).await, Ok(None));
            assert!(!t.done.exists());
            assert_eq!(t.branches(), ["feat/wip", "main"]);
            assert!(!t.run(&t.repo, &["worktree", "list"]).contains("repo-done"));
            let w = removable_worktree(&s(&t.wip)).await.unwrap();
            remove_worktree(&w, false, false).await.unwrap();
            assert!(!t.wip.exists());
            assert_eq!(t.branches(), ["feat/wip", "main"]);
        });
    }

    #[test]
    fn uncommitted_changes_and_unpushed_commits_are_counted_and_git_refuses_them_without_force() {
        let t = setup();
        rt().block_on(async {
            t.commit(&t.wip, "local one");
            t.commit(&t.wip, "local two");
            std::fs::write(t.wip.join("first.txt"), "changed").unwrap();
            std::fs::write(t.wip.join("new.txt"), "untracked").unwrap();
            // Ignored files are not changes that would be lost.
            std::fs::write(t.wip.join(".gitignore"), "build/\n").unwrap();
            std::fs::create_dir(t.wip.join("build")).unwrap();
            std::fs::write(t.wip.join("build").join("out.js"), "x").unwrap();
            let changes = worktree_changes(&t.wip, &[]).await.unwrap();
            assert_eq!(
                changes,
                WorktreeChanges {
                    uncommitted: Int(3),
                    unpushed: Int(2)
                }
            );
            assert!(
                changes_problem(&changes)
                    .unwrap()
                    .contains("未コミットの変更が 3 件、push していない commit が 2 件")
            );
            assert_eq!(
                changes_problem(&WorktreeChanges {
                    uncommitted: Int(0),
                    unpushed: Int(0)
                }),
                None
            );
            let w = removable_worktree(&s(&t.wip)).await.unwrap();
            assert!(
                remove_worktree(&w, false, false)
                    .await
                    .unwrap_err()
                    .contains("git worktree remove が失敗しました")
            );
            assert!(t.wip.exists());
            // force removes it with the changes, and -D deletes the branch git sees as not merged.
            assert_eq!(remove_worktree(&w, true, true).await, Ok(None));
            assert!(!t.wip.exists());
            assert_eq!(t.branches(), ["feat/done", "main"]);
        });
    }

    #[test]
    fn commits_given_as_pushed_count_as_pushed() {
        let t = setup();
        rt().block_on(async {
            let unpushed = |pushed: Vec<String>| {
                let wip = t.wip.clone();
                async move { worktree_changes(&wip, &pushed).await.unwrap().unpushed.0 }
            };
            let first = t.commit(&t.wip, "pr one");
            let head = t.commit(&t.wip, "pr two");
            assert_eq!(unpushed(vec![]).await, 2);
            // The head of the pull request, and those before it; abbreviated SHAs too.
            assert_eq!(unpushed(vec![head.clone()]).await, 0);
            assert_eq!(unpushed(vec![head[..10].to_string()]).await, 0);
            assert_eq!(unpushed(vec![first]).await, 1);
            // A commit after the pull request's head is still not pushed.
            t.commit(&t.wip, "after merge");
            assert_eq!(unpushed(vec![head]).await, 1);
            // A SHA this clone does not have, or that is no SHA, is ignored.
            assert_eq!(unpushed(vec!["f".repeat(40), "--all".into()]).await, 3);
        });
    }

    #[test]
    fn a_branch_that_cannot_be_deleted_leaves_a_warning_with_the_worktree_gone() {
        let t = setup();
        rt().block_on(async {
            let mut w = removable_worktree(&s(&t.done)).await.unwrap();
            // git keeps a branch checked out in another worktree (main is, in the repository's folder).
            w.branch = Some("main".into());
            let warning = remove_worktree(&w, false, true).await.unwrap().unwrap();
            assert!(
                warning.contains("worktree は削除しましたが、ブランチ main は削除できませんでした"),
                "{warning}"
            );
            assert!(!t.done.exists());
            assert_eq!(t.branches(), ["feat/done", "feat/wip", "main"]);
        });
    }
}
