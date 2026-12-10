// What the Gasho screen reads of a session (the parts of daemon.ts that #3 moves): a page of its conversation, the
// git graph of its repository, the folders and files of its folder (and a text file written back), the files Claude
// sent in it and those the user attached to it, the skills its Claude Code takes, and the plan's usage limits.
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use gasho_protocol::{CommandResult, DaemonToHub, GitHubRepo, HubToDaemon, SessionRepo};

use super::{Daemon, GITHUB_CACHE, REPOS_CACHE, failed, fresh, spawn};
use crate::files::{list_dir, read_file_at, write_file_at};
use crate::git::{github_repo_of, nested_repos};
use crate::git_graph::read_git_graph;
use crate::log;
use crate::media::{MediaFailed, attached_file, read_media_part};
use crate::skills::{SkillPlaces, list_skills};
use crate::util::home_dir;

const NO_SESSION: &str = "このセッションは見つかりません。";

fn ok() -> CommandResult {
    CommandResult {
        ok: true,
        error: None,
        ..failed("")
    }
}

impl Daemon {
    /// Answers what the Gasho server asks to read; gives back what is not of these.
    pub(super) fn on_read_message(self: &Arc<Self>, m: HubToDaemon) -> Option<HubToDaemon> {
        use HubToDaemon as H;
        match m {
            H::TranscriptGet {
                request_id,
                session_id,
                before,
                limit,
                turns,
            } => spawn(self, move |d| async move {
                d.send_transcript_page(request_id, session_id, before, limit, turns == Some(true))
                    .await
            }),
            H::GitGraphGet {
                request_id,
                session_id,
                repo,
            } => spawn(self, move |d| async move {
                d.send_git_graph(request_id, session_id, repo).await
            }),
            H::DirGet {
                request_id,
                session_id,
                path,
            } => spawn(self, move |d| async move {
                let r = match d.folder_of(&session_id).await {
                    Some(root) => list_dir(&root, &path).await.map_err(|e| e.error),
                    None => Err(NO_SESSION.into()),
                };
                let (dir, error) = match r {
                    Ok(dir) => (Some(dir), None),
                    Err(e) => (None, Some(e)),
                };
                d.hub.send(DaemonToHub::Dir {
                    request_id,
                    session_id,
                    path,
                    dir,
                    error,
                });
            }),
            H::FileGet {
                request_id,
                session_id,
                path,
            } => spawn(self, move |d| async move {
                let r = match d.folder_of(&session_id).await {
                    Some(root) => read_file_at(&root, &path).await.map_err(|e| e.error),
                    None => Err(NO_SESSION.into()),
                };
                let (file, error) = match r {
                    Ok(file) => (Some(file), None),
                    Err(e) => (None, Some(e)),
                };
                d.hub.send(DaemonToHub::File {
                    request_id,
                    session_id,
                    path,
                    file,
                    error,
                });
            }),
            H::MediaGet {
                request_id,
                session_id,
                path,
                offset,
                length,
            } => spawn(self, move |d| async move {
                // Only one that the session's conversation sent, wherever it is (Claude sends screenshots from its
                // scratchpad, outside the session's folder), or one the user attached to it, in its attachment folders.
                let file = match d.sent_file(&session_id, &path).await {
                    Some(true) => Ok(path),
                    sent => match attached_file(&d.attachment_dirs(&session_id), &path).await {
                        Some(file) => file,
                        None if sent.is_none() => Err(MediaFailed {
                            error: NO_SESSION.into(),
                            not_found: true,
                        }),
                        None => Err(MediaFailed {
                            error: "この会話で Claude が送ったファイルでも、添付したファイルでもありません。".into(),
                            not_found: false,
                        }),
                    },
                };
                let read = match file {
                    Ok(file) => read_media_part(&file, offset, length).await,
                    Err(e) => Err(e),
                };
                let reply = match read {
                    Ok(part) => DaemonToHub::Media {
                        request_id,
                        media: Some(part),
                        error: None,
                        not_found: None,
                    },
                    Err(e) => DaemonToHub::Media {
                        request_id,
                        media: None,
                        error: Some(e.error),
                        not_found: e.not_found.then_some(true),
                    },
                };
                d.hub.send(reply);
            }),
            H::UsageGet => spawn(self, |d| async move {
                let m = match d.reading.plan_usage.read().await {
                    Ok(usage) => DaemonToHub::Usage {
                        usage: Some(usage),
                        error: None,
                    },
                    Err(error) => {
                        log!("could not read the plan's usage limits {error}");
                        DaemonToHub::Usage {
                            usage: None,
                            error: Some(error),
                        }
                    }
                };
                d.hub.send(m);
            }),
            H::SessionSkills { request_id, session_id } => spawn(self, move |d| async move {
                let result = d.skills(&session_id).await;
                d.hub.send(DaemonToHub::CommandResult { request_id, result });
            }),
            H::FileWrite {
                request_id,
                session_id,
                path,
                content,
                base_hash,
                create,
            } => spawn(self, move |d| async move {
                let create = create == Some(true);
                let result = match d.folder_of(&session_id).await {
                    None => failed(NO_SESSION),
                    Some(root) => match write_file_at(&root, &path, &content, base_hash.as_deref(), create).await {
                        Ok(written) => {
                            let verb = if create { "made" } else { "wrote" };
                            log!("{verb} {} ({} bytes)", root.join(&path).display(), written.size);
                            CommandResult {
                                written: Some(written),
                                ..ok()
                            }
                        }
                        Err(e) => CommandResult {
                            conflict: e.conflict.then_some(true),
                            ..failed(&e.error)
                        },
                    },
                };
                d.hub.send(DaemonToHub::CommandResult { request_id, result });
            }),
            m => return Some(m),
        }
        None
    }

    /// The folder of a session this daemon knows, of either agent.
    async fn folder_of(&self, session_id: &str) -> Option<PathBuf> {
        // Codex's sessions are known before the Gasho server is connected to.
        if let Some(cwd) = self
            .codex
            .cwd_of(session_id)
            .or_else(|| self.antigravity.cwd_of(session_id))
        {
            return Some(PathBuf::from(cwd));
        }
        self.tracked_session(session_id).await.map(|i| PathBuf::from(i.cwd))
    }

    async fn github_of(&self, cwd: &Path) -> Option<GitHubRepo> {
        let key = cwd.to_string_lossy().into_owned();
        if let Some(hit) = fresh(&self.state.lock().unwrap().github, &key, GITHUB_CACHE) {
            return hit;
        }
        let repo = github_repo_of(cwd).await;
        self.state
            .lock()
            .unwrap()
            .github
            .insert(key, (Instant::now(), repo.clone()));
        repo
    }

    async fn repos_of(&self, cwd: &Path) -> Option<Vec<SessionRepo>> {
        let key = cwd.to_string_lossy().into_owned();
        if let Some(hit) = fresh(&self.state.lock().unwrap().repos, &key, REPOS_CACHE) {
            return hit;
        }
        let repos = nested_repos(cwd).await;
        self.state
            .lock()
            .unwrap()
            .repos
            .insert(key, (Instant::now(), repos.clone()));
        repos
    }

    /// The folder of a session's repository: its own folder, or `repo` inside it. Only sessions this daemon tracks,
    /// and only a repository it found inside the folder, never a path the browser made up.
    async fn repo_dir(&self, session_id: &str, repo: Option<&str>) -> Result<PathBuf, String> {
        let Some(cwd) = self.folder_of(session_id).await else {
            return Err(NO_SESSION.into());
        };
        let Some(repo) = repo else { return Ok(cwd) };
        match self.repos_of(&cwd).await.into_iter().flatten().find(|r| r.path == repo) {
            Some(found) => Ok(cwd.join(found.path)),
            None => Err("このリポジトリは見つかりません。".into()),
        }
    }

    /// Branches and history of the repository the session works in.
    async fn send_git_graph(&self, request_id: String, session_id: String, repo: Option<String>) {
        let (graph, error) = match self.repo_dir(&session_id, repo.as_deref()).await {
            Err(e) => (None, Some(e)),
            Ok(dir) => {
                let (graph, github) = tokio::join!(read_git_graph(&dir), self.github_of(&dir));
                match graph {
                    Ok(mut g) => {
                        g.github = github;
                        (Some(g), None)
                    }
                    Err(e) => {
                        let text = e.message;
                        let error = if text.to_lowercase().contains("not a git repository") {
                            "このフォルダーは Git のリポジトリではありません。".to_string()
                        } else {
                            format!(
                                "Git の情報を読めませんでした：{}",
                                text.split('\n').next().unwrap_or("")
                            )
                        };
                        (None, Some(error))
                    }
                }
            }
        };
        self.hub.send(DaemonToHub::GitGraph {
            request_id,
            session_id,
            repo,
            graph,
            error,
        });
    }

    /// The skills and commands a session's Claude Code takes after "/".
    async fn skills(&self, session_id: &str) -> CommandResult {
        // Codex's sessions have none (answered in codex.rs).
        let Some(info) = self.tracked_session(session_id).await else {
            return failed(NO_SESSION);
        };
        let (cwd, worktree) = (PathBuf::from(info.cwd), info.worktree);
        let skills = list_skills(&SkillPlaces {
            claude_dir: self.cfg.claude_dir.clone(),
            claude_json: home_dir().join(".claude.json"),
            cwd,
            worktree,
            // The sessions Gasho starts load its plugin (session_args.rs).
            plugin_dirs: if self.launched.managed.lock().unwrap().has(session_id) {
                self.launched.plugin_dir.iter().cloned().collect()
            } else {
                Vec::new()
            },
        })
        .await;
        CommandResult {
            skills: Some(skills),
            ..ok()
        }
    }
}
