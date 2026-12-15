// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The folders sessions can start in (launchableFolders in managed.ts), the repositories they are in (foldersRepos),
// and the repositories registered with this gasho-daemon (repo.register) in repos.json in its state folder
// (RegisteredRepos in repos.ts), whose worktrees the sidebar lists also when they have no session.
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use futures_util::future::join_all;
use gasho_protocol::{FolderRepo, Int, RegisteredRepo};

use crate::git::{find_repos, github_repo_of, list_worktrees, worktree_of};
use crate::util::tmp_dir;

const UNREADABLE: &str = "リポジトリを読めません。フォルダーが無くなったか、git のリポジトリではなくなっています。";
/// Repositories named in the message when a folder holds several.
const NAMED: usize = 5;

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

/// The registered repositories (repos.json: their folders, in the order they were registered).
pub struct RegisteredRepos {
    file: PathBuf,
    paths: Vec<String>,
}

impl RegisteredRepos {
    pub fn new(file: PathBuf) -> Self {
        RegisteredRepos {
            file,
            paths: Vec::new(),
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

    /// Writes repos.json (0600, in a 0700 folder) as repos.ts does: the list, indented by two spaces. Callers hold the
    /// daemon's lock of the list, so one write runs at a time.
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
            crate::terminal::write_private(&self.file, &text)
        };
        if let Err(e) = write() {
            crate::log!("could not save {} {e}", self.file.display());
        }
    }

    /// The registered repositories with their worktrees, as git lists them now.
    pub async fn read(&self) -> Vec<RegisteredRepo> {
        join_all(self.paths.iter().map(|p| async move {
            let (worktrees, github) = tokio::join!(list_worktrees(Path::new(p)), github_repo_of(Path::new(p)));
            match worktrees {
                Ok(worktrees) => RegisteredRepo {
                    path: p.clone(),
                    github,
                    worktrees,
                    error: None,
                },
                Err(_) => RegisteredRepo {
                    path: p.clone(),
                    github: None,
                    worktrees: vec![],
                    error: Some(UNREADABLE.into()),
                },
            }
        }))
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let read = r.read().await;
        assert_eq!(read[0].error.as_deref(), Some(UNREADABLE));
        assert_eq!(
            serde_json::to_value(&read[0]).unwrap()["worktrees"],
            serde_json::json!([])
        );
    }

    #[tokio::test]
    async fn a_folder_registers_the_repository_it_is_in_once_and_the_list_is_saved_as_repos_ts_saves_it() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let repo = root.join("app");
        std::fs::create_dir_all(repo.join("src")).unwrap();
        let git = |args: &[&str]| {
            assert!(
                std::process::Command::new("git")
                    .args(args)
                    .current_dir(&repo)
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
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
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
    }
}
