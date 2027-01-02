// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What a session's folder is in git: its GitHub repository, its worktree, and the repositories inside a folder that
// holds several (git.ts, the parts the list of sessions needs).
use std::path::{Path, PathBuf};
use std::time::Duration;

use futures_util::future::join_all;
use gasho_protocol::{GitHubRepo, RepoWorktree, SessionRepo, SessionWorktree};

use crate::util::{Run, RunError, relative, run};

/// Accepts https (optionally with credentials) and ssh remotes. Never returns the raw URL.
/// (`github\.com[:/]([^/\s]+)\/([^/\s]+?)(?:\.git)?\/?$` on the trimmed URL.)
pub fn parse_github_url(url: &str) -> Option<GitHubRepo> {
    let url = url.trim();
    let mut from = 0;
    // The regular expression takes the first "github.com" from which the rest matches.
    while let Some(at) = url[from..].find("github.com") {
        let start = from + at;
        let rest = &url[start + "github.com".len()..];
        if let Some(r) = match_owner_name(rest) {
            return Some(r);
        }
        from = start + 1;
    }
    None
}

fn match_owner_name(rest: &str) -> Option<GitHubRepo> {
    let rest = rest.strip_prefix([':', '/'])?;
    let path = rest.strip_suffix('/').unwrap_or(rest);
    let (owner, name) = path.split_once('/')?;
    let name = name.strip_suffix(".git").filter(|n| !n.is_empty()).unwrap_or(name);
    let ok = |s: &str| !s.is_empty() && !s.contains('/') && !s.chars().any(char::is_whitespace);
    if !ok(owner) || !ok(name) {
        return None;
    }
    Some(GitHubRepo {
        owner: owner.into(),
        name: name.into(),
        url: format!("https://github.com/{owner}/{name}"),
    })
}

pub async fn github_repo_of(cwd: &Path) -> Option<GitHubRepo> {
    github_repo_with(cwd, &[]).await
}

/// `github_repo_of`, with git given `env` too (the tests' global config).
pub async fn github_repo_with(cwd: &Path, env: &[(&str, &str)]) -> Option<GitHubRepo> {
    let cwd = cwd.to_string_lossy();
    let o = Run {
        timeout: Duration::from_secs(5),
        env,
        ..Run::default()
    };
    let out = run("git", &["-C", &cwd, "remote", "get-url", "origin"], &o)
        .await
        .ok()?;
    parse_github_url(&out)
}

/// Read-only git: no optional locks (git status would otherwise refresh the index), stable English output.
pub async fn git(cwd: &Path, args: &[&str]) -> Result<String, RunError> {
    git_with(cwd, args, &[]).await
}

/// `git`, for a repository inside a session's folder, whose config no one was asked about: nothing is fetched into
/// it, since a fetch runs the commands its config names (a partial clone fetches the objects it lacks as it is read).
/// ":" allows no protocol and comes before the config; GIT_NO_LAZY_FETCH stops the fetch itself where git knows it.
pub async fn git_of_nested(cwd: &Path, args: &[&str]) -> Result<String, RunError> {
    git_with(cwd, args, &[("GIT_ALLOW_PROTOCOL", ":"), ("GIT_NO_LAZY_FETCH", "1")]).await
}

/// `git`, with `env` too.
async fn git_with(cwd: &Path, args: &[&str], env: &[(&str, &str)]) -> Result<String, RunError> {
    let cwd = cwd.to_string_lossy();
    let all: Vec<&str> = ["-C", cwd.as_ref()].into_iter().chain(args.iter().copied()).collect();
    let env: Vec<(&str, &str)> = [("GIT_OPTIONAL_LOCKS", "0"), ("LC_ALL", "C")]
        .into_iter()
        .chain(env.iter().copied())
        .collect();
    let o = Run {
        timeout: Duration::from_secs(15),
        max_buffer: 32 * 1024 * 1024,
        env: &env,
        ..Run::default()
    };
    run("git", &all, &o).await
}

/// The branch checked out in `dir`, if any.
async fn branch_of(dir: &Path) -> Option<String> {
    git(dir, &["symbolic-ref", "--quiet", "--short", "HEAD"])
        .await
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// The worktree that contains `cwd`, and the repository it belongs to; none outside a repository.
pub async fn worktree_of(cwd: &Path) -> Option<SessionWorktree> {
    let out = git(cwd, &["rev-parse", "--show-toplevel", "--git-common-dir"])
        .await
        .ok()?;
    let mut lines = out.split('\n');
    let (top, common) = (
        lines.next().filter(|s| !s.is_empty())?,
        lines.next().filter(|s| !s.is_empty())?,
    );
    // The common folder is given relative to `cwd` in the main worktree ("../.git") and may go through a symbolic link,
    // so the worktrees of one repository would name it differently. `cwd` may be a link too: its ".." is that of the
    // folder it leads to.
    let shared = gasho_os::fs::real_path_async(cwd.join(common)).await.ok()?;
    let branch = branch_of(cwd).await;
    let repo = if shared.file_name().is_some_and(|n| n == ".git") {
        shared.parent().map(Path::to_path_buf).unwrap_or(shared)
    } else {
        shared
    };
    Some(SessionWorktree {
        path: gasho_os::fs::native(top),
        repo: repo.to_string_lossy().into_owned(),
        branch,
    })
}

/// The worktrees in `git worktree list --porcelain`, as git recorded their folders. A bare repository and a prunable
/// worktree are left out.
pub fn parse_worktree_list(out: &str) -> Vec<RepoWorktree> {
    split_blocks(out)
        .into_iter()
        .filter_map(|block| {
            let lines: Vec<&str> = block.split('\n').collect();
            let top = lines
                .iter()
                .find_map(|l| l.strip_prefix("worktree "))
                .filter(|t| !t.is_empty())?;
            if lines
                .iter()
                .any(|l| *l == "bare" || *l == "prunable" || l.starts_with("prunable "))
            {
                return None;
            }
            let branch = lines
                .iter()
                .find_map(|l| l.strip_prefix("branch refs/heads/"))
                .map(str::to_string);
            Some(RepoWorktree {
                path: gasho_os::fs::native(top),
                branch,
            })
        })
        .collect()
}

/// `out.split(/\n\n+/)`.
fn split_blocks(out: &str) -> Vec<&str> {
    let mut blocks = Vec::new();
    let mut rest = out;
    while let Some(at) = rest.find("\n\n") {
        blocks.push(&rest[..at]);
        rest = rest[at..].trim_start_matches('\n');
    }
    blocks.push(rest);
    blocks
}

/// The worktrees of the repository whose folder is `repo`, the main one first, named by their real folder.
pub async fn list_worktrees(repo: &Path) -> Result<Vec<RepoWorktree>, RunError> {
    list_worktrees_with(repo, &[]).await
}

/// `list_worktrees`, with git given `env` too (the tests' global config).
pub async fn list_worktrees_with(repo: &Path, env: &[(&str, &str)]) -> Result<Vec<RepoWorktree>, RunError> {
    let listed = parse_worktree_list(&git_with(repo, &["worktree", "list", "--porcelain"], env).await?);
    let found = join_all(listed.into_iter().map(|w| async move {
        let top = gasho_os::fs::real_path_async(&w.path).await.ok()?;
        Some(RepoWorktree {
            path: top.to_string_lossy().into_owned(),
            branch: w.branch,
        })
    }))
    .await;
    Ok(found.into_iter().flatten().collect())
}

/// The entries of a folder, as Node.js's readdir gives them: sorted by name.
async fn read_dir_sorted(dir: &Path) -> Vec<(String, std::fs::FileType)> {
    let mut out = Vec::new();
    if let Ok(mut rd) = tokio::fs::read_dir(dir).await {
        while let Ok(Some(e)) = rd.next_entry().await {
            if let Ok(t) = e.file_type().await {
                out.push((e.file_name().to_string_lossy().into_owned(), t));
            }
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// Git repositories below `dir` (not `dir` itself), at most `max_depth` folders down. A repository's own folders are
/// not searched further. Hidden folders, node_modules and symbolic links are skipped, and the search stops after
/// `max_dirs` folders or `max_repos` repositories.
pub async fn find_repos(dir: &Path, max_depth: usize, max_dirs: usize, max_repos: usize) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut visited = 0;
    // Depth first, in the order of the entries, as git.ts walks.
    let mut stack = vec![(dir.to_path_buf(), 0)];
    while let Some((d, depth)) = stack.pop() {
        if visited >= max_dirs || found.len() >= max_repos {
            break;
        }
        visited += 1;
        let entries = read_dir_sorted(&d).await;
        // .git is a folder in a normal clone and a file in a worktree or submodule.
        if depth > 0 && entries.iter().any(|(n, _)| n == ".git") {
            found.push(d);
            continue;
        }
        if depth == max_depth {
            continue;
        }
        for (name, t) in entries.into_iter().rev() {
            if !t.is_dir() || name.starts_with('.') || name == "node_modules" {
                continue;
            }
            stack.push((d.join(name), depth + 1));
        }
    }
    // As strings, as JavaScript sorts them ("a-b" before "a/b").
    found.sort_by(|a, b| a.as_os_str().cmp(b.as_os_str()));
    found
}

/// The repositories inside `cwd`, for a folder that is not itself in a repository: none when it is in one, or holds
/// none.
pub async fn nested_repos(cwd: &Path) -> Option<Vec<SessionRepo>> {
    let inside = git(cwd, &["rev-parse", "--is-inside-work-tree"])
        .await
        .is_ok_and(|s| s.trim() == "true");
    if inside {
        return None;
    }
    let dirs = find_repos(cwd, 2, 400, 50).await;
    if dirs.is_empty() {
        return None;
    }
    Some(
        join_all(dirs.iter().map(|d| async move {
            let (branch, github) = tokio::join!(branch_of(d), github_repo_of(d));
            SessionRepo {
                path: relative(cwd, d).to_string_lossy().into_owned(),
                branch,
                github,
            }
        }))
        .await,
    )
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn github_urls() {
        let r = parse_github_url("https://user:tok@github.com/4rtofl/Gasho.Daemon.git\n").unwrap();
        assert_eq!((r.owner.as_str(), r.name.as_str()), ("4rtofl", "Gasho.Daemon"));
        assert_eq!(r.url, "https://github.com/4rtofl/Gasho.Daemon");
        let r = parse_github_url("git@github.com:o/n").unwrap();
        assert_eq!((r.owner.as_str(), r.name.as_str()), ("o", "n"));
        assert_eq!(parse_github_url("https://github.com/o/n/").unwrap().name, "n");
        assert!(parse_github_url("https://gitlab.com/o/n").is_none());
        assert!(parse_github_url("https://github.com/o").is_none());
        assert!(parse_github_url("https://github.com/o/n/x").is_none());
    }

    #[test]
    fn worktree_list() {
        let out = "worktree /r\nHEAD abc\nbranch refs/heads/main\n\nworktree /r/w\nHEAD def\ndetached\n\nworktree /gone\nprunable gitdir file points to non-existent location\n\n";
        assert_eq!(
            parse_worktree_list(out),
            vec![
                RepoWorktree {
                    path: "/r".into(),
                    branch: Some("main".into())
                },
                RepoWorktree {
                    path: "/r/w".into(),
                    branch: None
                },
            ]
        );
        assert!(parse_worktree_list("worktree /b\nbare\n").is_empty());
    }

    #[tokio::test]
    async fn a_symbolic_link_to_a_folder_inside_a_repository_is_in_that_repository() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = std::fs::canonicalize(tmp.path()).unwrap();
        let (dotfiles, config) = (dir.join("dotfiles"), dir.join("config"));
        for repo in [&dotfiles, &config] {
            std::fs::create_dir(repo).unwrap();
            git(repo, &["init", "-q", "-b", "main"]).await.unwrap();
        }
        std::fs::create_dir_all(dotfiles.join("nvim/lua")).unwrap();
        // The one link is in no repository, the other in another one.
        for (link, to) in [(dir.join("lua"), "nvim/lua"), (config.join("nvim"), "nvim")] {
            std::os::unix::fs::symlink(dotfiles.join(to), &link).unwrap();
            assert_eq!(
                worktree_of(&link).await,
                Some(SessionWorktree {
                    path: dotfiles.to_string_lossy().into_owned(),
                    repo: dotfiles.to_string_lossy().into_owned(),
                    branch: Some("main".into()),
                })
            );
        }
    }

    #[tokio::test]
    async fn finds_the_repositories_inside_a_folder() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path();
        for d in [
            "a/.git",
            "b/c/.git",
            "b/c/d/.git",
            ".hidden/x/.git",
            "node_modules/y/.git",
            "e/f/g/.git",
        ] {
            std::fs::create_dir_all(p.join(d)).unwrap();
        }
        std::fs::create_dir_all(p.join("w")).unwrap();
        std::fs::write(p.join("w/.git"), "gitdir: /x").unwrap();
        let found = find_repos(p, 2, 400, 50).await;
        let rel: Vec<_> = found
            .iter()
            .map(|f| relative(p, f).to_string_lossy().into_owned())
            .collect();
        assert_eq!(rel, ["a", "b/c", "w"]);
        assert_eq!(find_repos(p, 2, 400, 1).await.len(), 1);
    }

    // git.test.ts:234
    #[tokio::test]
    async fn find_repos_stops_after_the_folder_limit() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..30 {
            std::fs::create_dir_all(dir.path().join(format!("d{i:02}/.git"))).unwrap();
        }
        // The folder searched is the first of the 11.
        assert_eq!(find_repos(dir.path(), 2, 11, 50).await.len(), 10);
        assert_eq!(find_repos(dir.path(), 2, 400, 5).await.len(), 5);
    }
}
