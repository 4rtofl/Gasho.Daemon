// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The folders sessions can start in (launchableFolders in managed.ts), the repositories they are in (foldersRepos),
// and the repositories registered with this gasho-daemon (repo.register) in repos.json in its state folder
// (RegisteredRepos in repos.ts), whose worktrees the sidebar lists also when they have no session.
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use futures_util::future::join_all;
use gasho_protocol::{FolderRepo, GitHubRepo, Int, RegisteredRepo, RepoWorktree};

use crate::git::{find_repos, github_repo_with, list_worktrees, list_worktrees_with, worktree_of};
use crate::util::{home_dir, tmp_dir};

const UNREADABLE: &str = "リポジトリを読めません。フォルダーが無くなったか、git のリポジトリではなくなっています。";
/// Repositories named in the message when a folder holds several.
const NAMED: usize = 5;
/// How often the registered repositories are read with git whatever their files say: for what the fingerprint does
/// not see (a file the config includes, for one).
const FULL_READ: Duration = Duration::from_secs(5 * 60);

/// Folders Claude Code already trusts (from ~/.claude.json, an internal file) plus the given ones, if they exist; not
/// the home folder itself, nor scratch folders.
pub async fn launchable_folders(home: &Path, extra: &[String]) -> Vec<String> {
    let mut candidates: Vec<String> = Vec::new();
    let mut add = |d: String| {
        if !candidates.contains(&d) {
            candidates.push(d);
        }
    };
    for e in extra {
        add(e.clone());
    }
    if let Ok(text) = tokio::fs::read_to_string(home.join(".claude.json")).await
        && let Ok(data) = serde_json::from_str::<serde_json::Value>(&text)
        && let Some(projects) = data.get("projects").and_then(|p| p.as_object())
    {
        for (dir, p) in projects {
            if p.get("hasTrustDialogAccepted") == Some(&serde_json::Value::Bool(true)) {
                add(dir.clone());
            }
        }
    }
    let under = |dir: &str, root: &str| dir == root || dir.starts_with(&format!("{root}/"));
    let home = home.to_string_lossy();
    let tmp = tmp_dir();
    let tmp = tmp.to_string_lossy();
    let mut out = Vec::new();
    for dir in candidates {
        if dir == home || (under(&dir, &tmp) && !under(&dir, &home)) {
            continue;
        }
        if tokio::fs::metadata(&dir).await.is_ok_and(|m| m.is_dir()) {
            out.push(dir);
        }
    }
    out.sort();
    out
}

/// The repository `dir` is in, or else the one repository whose worktrees are directly inside it; or why there is none.
async fn repo_of(dir: &Path) -> Result<String, String> {
    if let Some(w) = worktree_of(dir).await {
        return Ok(w.repo);
    }
    let inside = join_all(
        find_repos(dir, 1, 400, 50)
            .await
            .into_iter()
            .map(|d| async move { worktree_of(&d).await }),
    )
    .await;
    let repos: BTreeSet<String> = inside.into_iter().flatten().map(|w| w.repo).collect();
    match repos.len() {
        1 => Ok(repos.into_iter().next().expect("one")),
        0 => Err("このフォルダーは git のリポジトリの中になく、直下にもリポジトリがありません。".into()),
        n => {
            let names: Vec<String> = repos
                .iter()
                .take(NAMED)
                .map(|r| {
                    let base = Path::new(r)
                        .file_name()
                        .map(|b| b.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    base.strip_suffix(".git").map(String::from).unwrap_or(base)
                })
                .collect();
            let more = if n > NAMED {
                format!(" ほか {} 個", n - NAMED)
            } else {
                String::new()
            };
            Err(format!(
                "このフォルダーの直下には、別々のリポジトリが {n} 個あります（{}{more}）。登録するリポジトリのフォルダーを選んでください。",
                names.join("、")
            ))
        }
    }
}

/// The repositories that `folders` are in, each once, with how many worktrees each has.
pub async fn folders_repos(folders: &[String]) -> Vec<FolderRepo> {
    let found = join_all(folders.iter().map(|f| repo_of(Path::new(f)))).await;
    let repos: BTreeSet<String> = found.into_iter().filter_map(Result::ok).collect();
    let counted = join_all(repos.into_iter().map(|p| async move {
        let w = list_worktrees(Path::new(&p)).await.ok()?;
        Some(FolderRepo {
            path: p,
            worktree_count: Int(w.len() as i64),
        })
    }))
    .await;
    counted.into_iter().flatten().collect()
}

/// The registered repositories (repos.json: their folders, in the order they were registered), and what git answered
/// for each when they were last read.
pub struct RegisteredRepos {
    file: PathBuf,
    paths: Vec<String>,
    known: HashMap<String, Known>,
    /// The global config files (~/.gitconfig and the like) as they were at the last read.
    global: Option<Vec<u8>>,
    /// When the next read is with git for each repository, whatever their fingerprints say.
    full_due: Option<Instant>,
    global_configs: Vec<PathBuf>,
    /// Given to git besides this process's environment (the tests' global config).
    git_env: Vec<(String, String)>,
    /// How many times git was started to read them (for the tests).
    #[cfg(test)]
    gits: usize,
}

/// What git answered for a registered repository, and what its files were before it was asked.
struct Known {
    fingerprint: Option<Fingerprint>,
    /// None: git could not list them.
    worktrees: Option<Vec<RepoWorktree>>,
    github: Option<GitHubRepo>,
}

/// What git's answers for a repository are made of, read without git (the contents, not the times, of its files).
#[derive(Clone, PartialEq)]
struct Fingerprint {
    /// Its config, which `git remote get-url` reads (and `git worktree list`: core.worktree, core.bare).
    config: Vec<u8>,
    /// Its HEADs, its worktrees, and where their folders are.
    layout: Vec<u8>,
}

/// The global config files git reads, as git finds them.
fn global_configs() -> Vec<PathBuf> {
    let home = home_dir();
    let xdg = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|x| !x.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"));
    let mut files: Vec<PathBuf> = std::env::var_os("GIT_CONFIG_GLOBAL")
        .map(PathBuf::from)
        .into_iter()
        .collect();
    files.push(home.join(".gitconfig"));
    files.push(xdg.join("git").join("config"));
    files
}

/// Adds `data` to `out` under `tag`, so that no two different lists of parts come out the same.
fn put(out: &mut Vec<u8>, tag: &str, data: Option<&[u8]>) {
    out.extend_from_slice(tag.as_bytes());
    match data {
        Some(d) => {
            out.extend_from_slice(format!(" {}:", d.len()).as_bytes());
            out.extend_from_slice(d);
        }
        None => out.push(b'-'),
    }
    out.push(b'\n');
}

fn real(p: &Path) -> Option<Vec<u8>> {
    use std::os::unix::ffi::OsStringExt;
    std::fs::canonicalize(p).ok().map(|p| p.into_os_string().into_vec())
}

/// A path written in a file of git's, relative to `base`.
fn path_in(base: &Path, text: &[u8]) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let text = text.trim_ascii();
    (!text.is_empty()).then(|| base.join(std::ffi::OsStr::from_bytes(text)))
}

/// The git folder of the repository `repo` and its common folder (they differ in a linked worktree): its `.git`
/// folder, or the folders its `.git` file leads to, or `repo` itself when it is a git folder (a bare repository, or
/// the one of a submodule in .git/modules). None when they cannot be found.
fn git_dirs(repo: &Path) -> Option<(PathBuf, PathBuf)> {
    let dot = repo.join(".git");
    match std::fs::metadata(&dot) {
        Ok(m) if m.is_dir() => Some((dot.clone(), dot)),
        Ok(m) if m.is_file() => {
            let text = std::fs::read(&dot).ok()?;
            let git_dir = path_in(repo, text.split(|b| *b == b'\n').next()?.strip_prefix(b"gitdir:")?)?;
            let common = match std::fs::read(git_dir.join("commondir")) {
                Ok(c) => path_in(&git_dir, &c)?,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => git_dir.clone(),
                Err(_) => return None,
            };
            Some((git_dir, common))
        }
        Ok(_) => None,
        Err(_) => (repo.join("HEAD").is_file() && repo.join("config").is_file())
            .then(|| (repo.to_path_buf(), repo.to_path_buf())),
    }
}

/// The core.worktree of a config: the main worktree of a git folder that is not in it (a submodule's).
fn core_worktree(config: &[u8]) -> Option<Vec<u8>> {
    let mut core = false;
    let mut found = None;
    for line in config.split(|b| *b == b'\n') {
        let line = line.trim_ascii();
        if let Some(header) = line.strip_prefix(b"[") {
            let name = header.split(|b| *b == b']').next().unwrap_or_default().trim_ascii();
            core = name.eq_ignore_ascii_case(b"core");
        } else if core && let Some(at) = line.iter().position(|b| *b == b'=') {
            let (key, value) = (line[..at].trim_ascii(), line[at + 1..].trim_ascii());
            if key.eq_ignore_ascii_case(b"worktree") {
                found = Some(
                    value
                        .strip_prefix(b"\"")
                        .and_then(|v| v.strip_suffix(b"\""))
                        .unwrap_or(value)
                        .to_vec(),
                );
            }
        }
    }
    found
}

/// The fingerprint of the repository `repo`: the contents of its config and HEAD, the names of its worktrees and their
/// HEAD, gitdir and lock, whether the folder each gitdir names is there, and the real folders of its worktrees. None
/// when its git folder cannot be found (it is then read with git each time).
fn fingerprint(repo: &Path) -> Option<Fingerprint> {
    let (git_dir, common) = git_dirs(repo)?;
    let config = std::fs::read(common.join("config")).ok();
    let mut layout = Vec::new();
    put(&mut layout, "main", real(repo).as_deref());
    if let Some(w) = config
        .as_deref()
        .and_then(core_worktree)
        .and_then(|w| path_in(&git_dir, &w))
    {
        put(&mut layout, "core.worktree", real(&w).as_deref());
    }
    put(&mut layout, "HEAD", std::fs::read(git_dir.join("HEAD")).ok().as_deref());
    if git_dir != common {
        put(
            &mut layout,
            "common HEAD",
            std::fs::read(common.join("HEAD")).ok().as_deref(),
        );
    }
    let mut names: Vec<std::ffi::OsString> = match std::fs::read_dir(common.join("worktrees")) {
        Ok(rd) => rd.filter_map(|e| e.ok().map(|e| e.file_name())).collect(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(_) => return None,
    };
    names.sort();
    for name in names {
        use std::os::unix::ffi::OsStrExt;
        let d = common.join("worktrees").join(&name);
        put(&mut layout, "worktree", Some(name.as_bytes()));
        put(&mut layout, "HEAD", std::fs::read(d.join("HEAD")).ok().as_deref());
        let gitdir = std::fs::read(d.join("gitdir")).ok();
        put(&mut layout, "gitdir", gitdir.as_deref());
        put(&mut layout, "locked", d.join("locked").exists().then_some(&[][..]));
        if let Some(to) = gitdir.as_deref().and_then(|g| path_in(&d, g)) {
            put(&mut layout, "there", to.exists().then_some(&[][..]));
            put(&mut layout, "folder", to.parent().and_then(real).as_deref());
        }
    }
    Some(Fingerprint {
        config: config.unwrap_or_default(),
        layout,
    })
}

/// What one read asks git for a repository.
struct Ask {
    list: bool,
    github: bool,
}

impl RegisteredRepos {
    pub fn new(file: PathBuf) -> Self {
        RegisteredRepos {
            file,
            paths: Vec::new(),
            known: HashMap::new(),
            global: None,
            full_due: None,
            global_configs: global_configs(),
            git_env: Vec::new(),
            #[cfg(test)]
            gits: 0,
        }
    }

    pub async fn load(&mut self) {
        let saved = tokio::fs::read_to_string(&self.file)
            .await
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok());
        self.paths = match saved {
            Some(serde_json::Value::Array(a)) => a
                .into_iter()
                .filter_map(|p| p.as_str().filter(|p| p.starts_with('/')).map(str::to_string))
                .collect(),
            _ => Vec::new(),
        };
    }

    /// Registers the repository that the folder `dir` is in: its own folder, also when `dir` is in another of its
    /// worktrees. Outside a repository, `dir` may be the folder that a repository and its worktrees are kept side by
    /// side in. Returns the repository's folder.
    pub async fn register(&mut self, dir: &Path) -> Result<String, String> {
        if !tokio::fs::metadata(dir).await.is_ok_and(|m| m.is_dir()) {
            return Err(format!("フォルダーがありません：{}", dir.display()));
        }
        let repo = repo_of(dir).await?;
        if !self.paths.contains(&repo) {
            self.paths.push(repo.clone());
            self.save().await;
        }
        Ok(repo)
    }

    pub async fn unregister(&mut self, repo: &str) {
        if !self.paths.iter().any(|p| p == repo) {
            return;
        }
        self.paths.retain(|p| p != repo);
        self.save().await;
    }

    /// Writes repos.json (0600, in a 0700 folder) as repos.ts does: the list, indented by two spaces. A save that fails
    /// leaves the list saved before. Callers hold the daemon's lock of the list, so one write runs at a time.
    async fn save(&self) {
        use std::os::unix::fs::DirBuilderExt;
        let text = format!(
            "{}\n",
            serde_json::to_string_pretty(&self.paths).unwrap_or_else(|_| "[]".into())
        );
        let write = || -> std::io::Result<()> {
            if let Some(dir) = self.file.parent() {
                std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
            }
            crate::terminal::replace_private(&self.file, &text)
        };
        if let Err(e) = write() {
            crate::log!("could not save {} {e}", self.file.display());
        }
    }

    /// The registered repositories with their worktrees, as git lists them now. Git is asked only about what the
    /// files of a repository say may have changed since it was last asked (its config: its GitHub repository; the rest:
    /// its worktrees), unless `fresh`, and at least every five minutes, when it is asked about each.
    pub async fn read(&mut self, fresh: bool) -> Vec<RegisteredRepo> {
        let now = Instant::now();
        let all = fresh || self.full_due.is_none_or(|due| now >= due);
        if all {
            self.full_due = Some(now + FULL_READ);
        }
        self.known.retain(|p, _| self.paths.contains(p));
        // Read before git is asked: a change made while it answers is seen by the next read.
        let (paths, files) = (self.paths.clone(), self.global_configs.clone());
        let n = paths.len();
        let (global, prints) = tokio::task::spawn_blocking(move || {
            let mut global = Vec::new();
            for f in &files {
                put(&mut global, "global", std::fs::read(f).ok().as_deref());
            }
            (
                global,
                paths.iter().map(|p| fingerprint(Path::new(p))).collect::<Vec<_>>(),
            )
        })
        .await
        .unwrap_or_else(|_| (Vec::new(), vec![None; n]));
        let global_changed = self.global.as_ref() != Some(&global);
        self.global = Some(global);
        let asks: Vec<Ask> = self
            .paths
            .iter()
            .zip(&prints)
            .map(|(p, print)| match (self.known.get(p), print) {
                (Some(k), Some(print)) if !all && k.worktrees.is_some() => match &k.fingerprint {
                    Some(before) => {
                        let config = before.config != print.config;
                        Ask {
                            list: config || before.layout != print.layout,
                            github: config || global_changed,
                        }
                    }
                    None => Ask {
                        list: true,
                        github: true,
                    },
                },
                _ => Ask {
                    list: true,
                    github: true,
                },
            })
            .collect();
        #[cfg(test)]
        {
            self.gits += asks
                .iter()
                .map(|a| usize::from(a.list) + usize::from(a.github))
                .sum::<usize>();
        }
        let env: Vec<(&str, &str)> = self.git_env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        let known = &self.known;
        let answers = join_all(self.paths.iter().zip(&asks).map(|(p, ask)| {
            let env = &env;
            async move {
                let before = known.get(p);
                let path = Path::new(p);
                let worktrees = async {
                    match before {
                        Some(k) if !ask.list => k.worktrees.clone(),
                        _ => list_worktrees_with(path, env).await.ok(),
                    }
                };
                let github = async {
                    match before {
                        Some(k) if !ask.github => k.github.clone(),
                        _ => github_repo_with(path, env).await,
                    }
                };
                tokio::join!(worktrees, github)
            }
        }))
        .await;
        let mut out = Vec::with_capacity(n);
        for ((p, print), (worktrees, github)) in self.paths.iter().zip(prints).zip(answers) {
            out.push(match &worktrees {
                Some(w) => RegisteredRepo {
                    path: p.clone(),
                    github: github.clone(),
                    worktrees: w.clone(),
                    error: None,
                },
                None => RegisteredRepo {
                    path: p.clone(),
                    github: None,
                    worktrees: vec![],
                    error: Some(UNREADABLE.into()),
                },
            });
            self.known.insert(
                p.clone(),
                Known {
                    fingerprint: print,
                    worktrees,
                    github,
                },
            );
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::worktrees::tests::{Repo, setup};

    fn s(p: &Path) -> String {
        p.to_string_lossy().into_owned()
    }

    /// The repository of `t` registered, its git given the global config `t.dir/gitconfig` (empty at first).
    fn registered(t: &Repo, repo: &Path) -> RegisteredRepos {
        let global = t.dir.join("gitconfig");
        if !global.exists() {
            std::fs::write(&global, "").unwrap();
        }
        let mut r = RegisteredRepos::new(t.dir.join("repos.json"));
        r.paths = vec![s(repo)];
        r.global_configs = vec![global.clone()];
        r.git_env = vec![
            ("GIT_CONFIG_GLOBAL".into(), s(&global)),
            ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
        ];
        r
    }

    /// What git answers now, read anew.
    async fn truth(t: &Repo, repo: &Path) -> Vec<RegisteredRepo> {
        registered(t, repo).read(true).await
    }

    /// After `change`, the next read asks git again and gives what git answers now, which is not what it gave before.
    async fn sees(r: &mut RegisteredRepos, t: &Repo, repo: &Path, what: &str, change: impl FnOnce()) {
        let before = r.read(false).await;
        let gits = r.gits;
        change();
        let after = r.read(false).await;
        assert!(r.gits > gits, "{what}: git was not asked");
        assert_ne!(after, before, "{what}: the answer did not change");
        assert_eq!(after, truth(t, repo).await, "{what}");
        let gits = r.gits;
        assert_eq!(r.read(false).await, after, "{what}");
        assert_eq!(r.gits, gits, "{what}: git was asked again with nothing changed");
    }

    /// After `change`, the next read does not ask git, and what it gives is still what git answers.
    async fn unseen(r: &mut RegisteredRepos, t: &Repo, repo: &Path, what: &str, change: impl FnOnce()) {
        r.read(false).await;
        let gits = r.gits;
        change();
        let after = r.read(false).await;
        assert_eq!(r.gits, gits, "{what}: git was asked");
        assert_eq!(after, truth(t, repo).await, "{what}");
    }

    #[tokio::test]
    async fn a_repository_is_read_with_git_again_only_when_its_files_changed() {
        let t = setup();
        let repo = t.repo.clone();
        let mut r = registered(&t, &repo);
        let first = r.read(false).await;
        assert_eq!(r.gits, 2);
        assert_eq!(first[0].worktrees.len(), 3);
        assert_eq!(r.read(false).await, first);
        assert_eq!(r.gits, 2);

        // What does not change the list: commits, fetches, packed refs.
        unseen(&mut r, &t, &repo, "commit", || {
            t.commit(&t.repo, "more");
        })
        .await;
        unseen(&mut r, &t, &repo, "commit in a worktree", || {
            t.commit(&t.wip, "more wip");
        })
        .await;
        unseen(&mut r, &t, &repo, "fetch", || {
            t.run(&t.repo, &["fetch", "origin"]);
        })
        .await;
        unseen(&mut r, &t, &repo, "pack-refs", || {
            t.run(&t.repo, &["pack-refs", "--all"]);
        })
        .await;

        let new = t.dir.join("repo-new");
        sees(&mut r, &t, &repo, "worktree add", || {
            t.run(&t.repo, &["worktree", "add", "-b", "feat/new", &s(&new)]);
        })
        .await;
        sees(&mut r, &t, &repo, "switch in a worktree", || {
            t.run(&t.wip, &["switch", "-c", "feat/other"]);
        })
        .await;
        sees(&mut r, &t, &repo, "switch in the main worktree", || {
            t.run(&t.repo, &["switch", "-c", "feat/main"]);
        })
        .await;
        sees(&mut r, &t, &repo, "branch -m", || {
            t.run(&t.repo, &["branch", "-m", "feat/other", "feat/renamed"]);
        })
        .await;
        sees(&mut r, &t, &repo, "detach", || {
            t.run(&t.wip, &["switch", "--detach"]);
        })
        .await;
        sees(&mut r, &t, &repo, "rm -rf of a worktree", || {
            std::fs::remove_dir_all(&t.done).unwrap();
        })
        .await;
        let moved = t.dir.join("repo-moved");
        sees(&mut r, &t, &repo, "worktree move", || {
            t.run(&t.repo, &["worktree", "move", &s(&new), &s(&moved)]);
        })
        .await;
        sees(&mut r, &t, &repo, "worktree remove", || {
            t.run(&t.repo, &["worktree", "remove", &s(&moved)]);
        })
        .await;
        sees(&mut r, &t, &repo, "remote set-url", || {
            t.run(&t.repo, &["remote", "set-url", "origin", "https://github.com/o/a.git"]);
        })
        .await;
        assert_eq!(r.read(false).await[0].github.as_ref().unwrap().name, "a");
        sees(&mut r, &t, &repo, "insteadOf in the global config", || {
            std::fs::write(
                t.dir.join("gitconfig"),
                "[url \"https://github.com/o/b.git\"]\n\tinsteadOf = https://github.com/o/a.git\n",
            )
            .unwrap();
        })
        .await;
        assert_eq!(r.read(false).await[0].github.as_ref().unwrap().name, "b");
    }

    #[tokio::test]
    async fn a_read_asked_for_anew_and_one_every_five_minutes_ask_git() {
        let t = setup();
        let mut r = registered(&t, &t.repo);
        r.read(false).await;
        r.read(false).await;
        assert_eq!(r.gits, 2);
        r.read(true).await;
        assert_eq!(r.gits, 4);
        r.read(false).await;
        assert_eq!(r.gits, 4);
        r.full_due = Some(Instant::now());
        r.read(false).await;
        assert_eq!(r.gits, 6);
        r.read(false).await;
        assert_eq!(r.gits, 6);
    }

    #[tokio::test]
    async fn a_worktree_added_to_a_registered_submodule_is_seen() {
        let t = setup();
        let sup = t.dir.join("sup");
        t.run(&t.dir, &["init", "-q", "-b", "main", &s(&sup)]);
        t.run(
            &sup,
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                "-q",
                &s(&t.remote),
                "sub",
            ],
        );
        // As repo.register registers it: the submodule's git folder, in .git/modules.
        let mut reg = RegisteredRepos::new(t.dir.join("state").join("repos.json"));
        let module = reg.register(&sup.join("sub")).await.unwrap();
        assert_eq!(module, s(&sup.join(".git").join("modules").join("sub")));
        let module = PathBuf::from(module);
        let mut r = registered(&t, &module);
        let first = r.read(false).await;
        assert_eq!(first[0].worktrees.len(), 1);
        let gits = r.gits;
        assert_eq!(r.read(false).await, first);
        assert_eq!(r.gits, gits);
        let w = t.dir.join("sub-w");
        sees(&mut r, &t, &module, "worktree add in a submodule", || {
            t.run(&sup.join("sub"), &["worktree", "add", "-b", "feat/sub", &s(&w)]);
        })
        .await;
        assert_eq!(r.read(false).await[0].worktrees.len(), 2);
    }

    #[tokio::test]
    async fn launchable_folders_as_managed_ts() {
        let home = tempfile::tempdir().unwrap();
        let h = home.path();
        let a = h.join("a");
        let b = h.join("b");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let json = serde_json::json!({"projects": {
            a.to_str().unwrap(): {"hasTrustDialogAccepted": true},
            b.to_str().unwrap(): {"hasTrustDialogAccepted": false},
            h.join("gone").to_str().unwrap(): {"hasTrustDialogAccepted": true},
            h.to_str().unwrap(): {"hasTrustDialogAccepted": true},
        }});
        std::fs::write(h.join(".claude.json"), json.to_string()).unwrap();
        let found = launchable_folders(h, &[b.to_string_lossy().into_owned()]).await;
        assert_eq!(
            found,
            vec![a.to_string_lossy().into_owned(), b.to_string_lossy().into_owned()]
        );
    }

    #[tokio::test]
    async fn registered_repos_keep_the_absolute_paths() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("repos.json");
        std::fs::write(&file, r#"["/nowhere/repo", "relative", 3]"#).unwrap();
        let mut r = RegisteredRepos::new(file);
        r.load().await;
        assert_eq!(r.paths, ["/nowhere/repo"]);
        let read = r.read(false).await;
        assert_eq!(read[0].error.as_deref(), Some(UNREADABLE));
        assert_eq!(
            serde_json::to_value(&read[0]).unwrap()["worktrees"],
            serde_json::json!([])
        );
    }

    /// A new repository in the folder `repo`, with one commit.
    fn new_repo(repo: &Path) {
        std::fs::create_dir_all(repo).unwrap();
        let git = |args: &[&str]| {
            assert!(
                std::process::Command::new("git")
                    .args(args)
                    .current_dir(repo)
                    .output()
                    .unwrap()
                    .status
                    .success()
            )
        };
        git(&["init", "-q"]);
        git(&[
            "-c",
            "user.email=a@b",
            "-c",
            "user.name=a",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "x",
        ]);
    }

    /// The repositories read from `file`, as when gasho-daemon starts again.
    async fn saved(file: &Path) -> Vec<String> {
        let mut r = RegisteredRepos::new(file.to_path_buf());
        r.load().await;
        r.paths
    }

    #[tokio::test]
    async fn a_folder_registers_the_repository_it_is_in_once_and_the_list_is_saved_as_repos_ts_saves_it() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let repo = root.join("app");
        new_repo(&repo);
        std::fs::create_dir(repo.join("src")).unwrap();
        let file = root.join("state").join("repos.json");
        let mut r = RegisteredRepos::new(file.clone());
        let app = repo.to_string_lossy().into_owned();
        assert_eq!(r.register(&repo.join("src")).await, Ok(app.clone()));
        // The folder it is kept in, beside nothing else: that one repository.
        assert_eq!(r.register(&root).await, Ok(app.clone()));
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            format!("[\n  {}\n]\n", serde_json::json!(app))
        );
        // Nothing else is left beside it, and only its owner reads it.
        let alone = || {
            use std::os::unix::fs::PermissionsExt;
            let names: Vec<_> = std::fs::read_dir(root.join("state"))
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .collect();
            assert_eq!(names, ["repos.json"]);
            assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        };
        alone();
        assert!(
            r.register(&root.join("state"))
                .await
                .unwrap_err()
                .contains("リポジトリがありません")
        );
        assert!(
            r.register(&root.join("gone"))
                .await
                .unwrap_err()
                .contains("フォルダーがありません")
        );
        r.unregister(&app).await;
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "[]\n");
        alone();
    }

    // 4rtofl/Gasho.Epic#1582: the save is made in this test's own executable, started again where a file can be made
    // but not one byte written (ulimit -f 0): with SIGXFSZ ignored the write fails, as on a full disk; else the process
    // ends at the write.
    #[tokio::test]
    async fn a_save_that_fails_or_is_cut_short_leaves_the_list_as_it_was() {
        use std::os::unix::process::ExitStatusExt;
        const DIR: &str = "GASHO_TEST_REPOS_SAVE_DIR";
        if let Some(dir) = std::env::var_os(DIR).map(PathBuf::from) {
            let mut r = RegisteredRepos::new(dir.join("repos.json"));
            r.load().await;
            r.register(&dir.join("b")).await.unwrap();
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let (a, b) = (root.join("a"), root.join("b"));
        new_repo(&a);
        new_repo(&b);
        let file = root.join("repos.json");
        RegisteredRepos::new(file.clone()).register(&a).await.unwrap();
        assert_eq!(saved(&file).await, [s(&a)]);

        let (_, module) = module_path!().split_once("::").unwrap();
        let test = format!("{module}::a_save_that_fails_or_is_cut_short_leaves_the_list_as_it_was");
        for (trap, code, signal) in [("trap '' XFSZ; ", Some(0), None), ("", None, Some(libc::SIGXFSZ))] {
            let out = std::process::Command::new("sh")
                .arg("-c")
                .arg(format!("{trap}ulimit -f 0; exec \"$0\" \"$@\""))
                .arg(std::env::current_exe().unwrap())
                .args(["--exact", &test])
                .env(DIR, &root)
                .output()
                .unwrap();
            assert_eq!((out.status.code(), out.status.signal()), (code, signal), "{out:?}");
            assert_eq!(saved(&file).await, [s(&a)], "{trap:?}");
        }

        // Where it can be written again, the next save writes the whole list.
        let mut r = RegisteredRepos::new(file.clone());
        r.load().await;
        r.register(&b).await.unwrap();
        assert_eq!(saved(&file).await, [s(&a), s(&b)]);
    }

    #[tokio::test]
    async fn a_list_that_cannot_be_saved_is_logged_and_kept_and_is_saved_whole_at_the_next_change() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let (a, b) = (root.join("a"), root.join("b"));
        new_repo(&a);
        new_repo(&b);
        // A file where the folder of the list should be.
        let state = root.join("state");
        std::fs::write(&state, "").unwrap();
        let file = state.join("repos.json");
        let mut r = RegisteredRepos::new(file.clone());
        assert_eq!(r.register(&a).await, Ok(s(&a)));
        let why = format!("could not save {} ", file.display());
        let logged = crate::util::LOGGED
            .lock()
            .unwrap()
            .iter()
            .any(|line| line.starts_with(&why));
        assert!(logged);
        assert_eq!(r.paths, [s(&a)]);

        std::fs::remove_file(&state).unwrap();
        r.register(&b).await.unwrap();
        assert_eq!(saved(&file).await, [s(&a), s(&b)]);
    }
}
