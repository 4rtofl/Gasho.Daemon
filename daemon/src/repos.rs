// The folders sessions can start in (launchableFolders in managed.ts), the repositories they are in (foldersRepos),
// and the repositories registered with this gasho-daemon in repos.json in its state folder (RegisteredRepos in
// repos.ts). repo.register and repo.unregister come with the operations on folders; the file is only read here.
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use futures_util::future::join_all;
use gasho_protocol::{FolderRepo, Int, RegisteredRepo};

use crate::git::{find_repos, github_repo_of, list_worktrees, worktree_of};
use crate::util::tmp_dir;

const UNREADABLE: &str = "リポジトリを読めません。フォルダーが無くなったか、git のリポジトリではなくなっています。";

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

/// The repository `dir` is in, or else the one repository whose worktrees are directly inside it.
async fn repo_of(dir: &Path) -> Option<String> {
    if let Some(w) = worktree_of(dir).await {
        return Some(w.repo);
    }
    let inside = join_all(
        find_repos(dir, 1, 400, 50)
            .await
            .into_iter()
            .map(|d| async move { worktree_of(&d).await }),
    )
    .await;
    let repos: BTreeSet<String> = inside.into_iter().flatten().map(|w| w.repo).collect();
    if repos.len() == 1 {
        repos.into_iter().next()
    } else {
        None
    }
}

/// The repositories that `folders` are in, each once, with how many worktrees each has.
pub async fn folders_repos(folders: &[String]) -> Vec<FolderRepo> {
    let found = join_all(folders.iter().map(|f| repo_of(Path::new(f)))).await;
    let repos: BTreeSet<String> = found.into_iter().flatten().collect();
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
}
