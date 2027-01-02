// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What the Gasho screen reads of a session (the parts of daemon.ts that #3 moves): a page of its conversation, the
// git graph of its repository, the folders and files of its folder (and a text file written back), the files Claude
// sent in it and those the user attached to it, the skills its Claude Code takes, and the plan's usage limits (those of
// each saved account). And the folders inside any folder (folder.list), GitHub's issues and pull requests that the
// numbers in a reply name (github.refs), and which worktrees' folders are gone (worktree.check).
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use gasho_protocol::{
    AntigravityUsage, CodexLimits, CommandResult, DaemonToHub, GitHubRepo, HubToDaemon, PlanUsage, SessionRepo,
    UsageAgent,
};

use super::{Daemon, GITHUB_CACHE, REPOS_CACHE, failed, fresh, spawn};
use crate::accounts::Agent;
use crate::codex_limits::{limits_of, snapshot_of_read};
use crate::files::{list_dir, read_file_at, write_file_at};
use crate::folder_list::{READ_TIMEOUT, list_folders};
use crate::git::{github_repo_of, nested_repos};
use crate::git_graph::{read_git_graph, read_nested_git_graph};
use crate::log;
use crate::media::{MediaFailed, file_in, mime_of, read_media_part};
use crate::skills::{SkillPlaces, list_skills};
use crate::util::{aside, filed, home_dir, now_ms};
use crate::worktrees::gone_folders;

const NO_SESSION: &str = "このセッションは見つかりません。";
const NOT_SHOWN: &str = "この会話で Claude が送ったファイルでも、添付したファイルでも、セッションのフォルダーの中のファイルでもありません。";

/// The usage limits of a plan: Claude Code's, Codex's or Antigravity's.
pub(super) enum Limits {
    Claude(PlanUsage),
    Codex(CodexLimits),
    Antigravity(AntigravityUsage),
}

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
            H::FolderList { request_id, path } => spawn(self, move |d| async move {
                let result = match list_folders(path.as_deref(), READ_TIMEOUT).await {
                    Ok(folders) => CommandResult {
                        folders: Some(folders),
                        ..ok()
                    },
                    Err(e) => failed(&e),
                };
                d.hub.send(DaemonToHub::CommandResult { request_id, result });
            }),
            H::FileGet {
                request_id,
                session_id,
                path,
                encoding,
            } => spawn(self, move |d| async move {
                let r = match d.folder_of(&session_id).await {
                    Some(root) => read_file_at(&root, &path, encoding.as_deref())
                        .await
                        .map_err(|e| e.error),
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
                let read = match d.media_file(&session_id, &path).await {
                    Ok(file) => read_media_part(&file, offset, length).await.map(|mut part| {
                        // `file` is where a link leads, which can have any name.
                        part.mime = mime_of(&path).into();
                        part
                    }),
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
            H::UsageGet { agent, account } => spawn(self, move |d| async move {
                let (mut usage, mut codex, mut antigravity, mut error) = (None, None, None, None);
                match d.usage_of(agent, account.as_deref()).await {
                    Ok(Limits::Claude(u)) => usage = Some(u),
                    Ok(Limits::Codex(l)) => codex = Some(l),
                    Ok(Limits::Antigravity(a)) => antigravity = Some(a),
                    Err(e) => {
                        log!("could not read the plan's usage limits {e}", e = aside(&e));
                        error = Some(e);
                    }
                }
                d.hub.send(DaemonToHub::Usage {
                    agent,
                    account,
                    usage,
                    codex,
                    antigravity,
                    error,
                });
            }),
            H::SessionSkills { request_id, session_id } => spawn(self, move |d| async move {
                let result = d.skills(&session_id).await;
                d.hub.send(DaemonToHub::CommandResult { request_id, result });
            }),
            H::GithubRefs { request_id, refs } => spawn(self, move |d| async move {
                let result = match d.github_refs.read(&d.cfg.gh_bin, &refs).await {
                    Ok(read) => CommandResult {
                        github_refs: Some(read),
                        ..ok()
                    },
                    Err(e) => {
                        log!(
                            "could not read GitHub's issues and pull requests: {}{}",
                            aside(&e.message),
                            filed(format!(" ({:?})", e.kind))
                        );
                        CommandResult {
                            github_error: Some(e.kind),
                            ..failed(&e.message)
                        }
                    }
                };
                d.hub.send(DaemonToHub::CommandResult { request_id, result });
            }),
            H::GithubRefsResolve {
                request_id,
                session_id,
                message_key,
                text,
                numbers,
                context,
                default_repo,
                repos,
            } => spawn(self, move |d| async move {
                let env = match d.claude_account_of(&session_id) {
                    Some(account) => d.accounts.prepare(Agent::Claude, &account),
                    None => d.accounts.default_env(Agent::Claude),
                };
                let context = context.unwrap_or_default();
                let repos = repos.unwrap_or_default();
                let req = crate::github_ref_resolve::ResolveRequest {
                    session_id: &session_id,
                    message_key: &message_key,
                    text: &text,
                    numbers: &numbers,
                    context: &context,
                    default_repo: default_repo.as_ref(),
                    repos: &repos,
                };
                let result = match d.github_ref_resolver.resolve(&d.cfg.claude_bin, &req, &env).await {
                    Ok(resolved) => CommandResult {
                        resolved_git_hub_refs: Some(resolved),
                        ..ok()
                    },
                    Err(e) => {
                        log!("could not resolve GitHub refs from context: {e}", e = aside(&e));
                        failed(&e)
                    }
                };
                d.hub.send(DaemonToHub::CommandResult { request_id, result });
            }),
            H::WorktreeCheck { request_id, paths } => spawn(self, move |d| async move {
                let result = CommandResult {
                    gone: Some(gone_folders(paths).await),
                    ..ok()
                };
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

    /// The usage limits of `agent`'s account `account`: when neither is given, those of Claude Code's
    /// default account, as before.
    pub(super) async fn usage_of(&self, agent: Option<UsageAgent>, account: Option<&str>) -> Result<Limits, String> {
        const NOT_READ: &str = "この種類のエージェントの使用量は読めません。";
        let agent = match agent {
            None | Some(UsageAgent::Claude) => Agent::Claude,
            Some(UsageAgent::Codex) => Agent::Codex,
            Some(UsageAgent::Antigravity) => Agent::Antigravity,
            Some(UsageAgent::Unrecognized) => return Err(NOT_READ.into()),
        };
        let default = self.accounts.default_id(agent);
        let read = self.read_usage(agent, account.unwrap_or(&default)).await?;
        self.limits_read(agent, account.unwrap_or(&default), &read);
        Ok(read)
    }

    /// Codex's are read on the app-server of the account `id` when the sessions have one running, else on one of its
    /// own; Antigravity's with `agy usage`.
    async fn read_usage(&self, agent: Agent, id: &str) -> Result<Limits, String> {
        if !self.accounts.has(agent, id) {
            return Err("このアカウントは保存されていません。".into());
        }
        // Its API has no plan of claude.ai to read.
        if self.accounts.is_api(id) {
            return Err("API 接続には、プランの使用量がありません。".into());
        }
        if agent == Agent::Claude {
            let env = self.accounts.env(agent, id);
            return self.reading.plan_usage.read(id, env).await.map(Limits::Claude);
        }
        if agent == Agent::Antigravity {
            let agy = self.accounts.read_agy_usage(id);
            return Ok(Limits::Antigravity(self.reading.agy_usage.read(id, agy).await));
        }
        // Over codex-acp (the setting codex-acp): its quota, read on its process of the account while one runs.
        let over_acp = match self.codex_acp.read_limits_now(id).await {
            Some(r) => Some(r),
            None => self.accounts.read_codex_quota(id).await,
        };
        if let Some(read) = over_acp {
            return read
                .map_err(|e| {
                    log!(
                        "codex-acp did not tell the usage limits of the account {id} {e}",
                        e = aside(&e)
                    );
                    "Codex の使用量の上限を読めませんでした。".to_string()
                })?
                .map(Limits::Codex)
                .ok_or_else(|| {
                    "このアカウントの Codex は、使用量の上限を伝えませんでした（API キーでのログインなど）。".into()
                });
        }
        let answer = match self.codex.read_limits_now(id).await {
            Some(answer) => answer,
            None => self.accounts.read_codex_limits(id).await,
        }
        .map_err(|e| {
            log!(
                "Codex did not tell the usage limits of the account {id} {e}",
                e = aside(&e)
            );
            "Codex の使用量の上限を読めませんでした。".to_string()
        })?;
        limits_of(snapshot_of_read(&answer), None, now_ms())
            .map(Limits::Codex)
            .ok_or_else(|| {
                "このアカウントの Codex は、使用量の上限を伝えませんでした（API キーでのログインなど）。".into()
            })
    }

    /// The file at `path` that media.get asks for, to read, or why it is not read. Only one in the session's folder, whose
    /// files the screen reads by file.get too, one the user attached to it, in its attachment folders, or one that its
    /// conversation sent, wherever it is (Claude sends screenshots from its scratchpad, outside the session's folder).
    async fn media_file(&self, session_id: &str, path: &str) -> Result<PathBuf, MediaFailed> {
        // First what is known without a wait: the Gasho server asks for a file part by part.
        if let Some(file) = self.file_in_folders(session_id, path).await {
            return file;
        }
        // As send_transcript_page: what the conversation sent is known once it is followed. The folder of a session of
        // Claude Code not started from Gasho is known then too, and before its transcript is read, which sent_file waits
        // for.
        if self.reading.get(session_id).is_none() {
            self.first_refresh().await;
        }
        if let Some(file) = self.file_in_folders(session_id, path).await {
            return file;
        }
        let sent = self.sent_file(session_id, path).await;
        if sent == Some(true) {
            return Ok(path.into());
        }
        let known = sent.is_some() || self.media_folder(session_id).is_some();
        Err(MediaFailed {
            error: if known { NOT_SHOWN } else { NO_SESSION }.into(),
            not_found: !known,
        })
    }

    /// As media_file, of the attachment folders and the folder of the session, as far as they are known now.
    async fn file_in_folders(&self, session_id: &str, path: &str) -> Option<Result<PathBuf, MediaFailed>> {
        let mut dirs = self.attachment_dirs(session_id);
        dirs.extend(self.media_folder(session_id));
        file_in(&dirs, path).await
    }

    /// As known_folder, and of a session started from Gasho that is not followed yet, or no more by the id it had before
    /// /clear, the folder it was started in.
    fn media_folder(&self, session_id: &str) -> Option<PathBuf> {
        self.known_folder(session_id)
            .or_else(|| self.managed().find(session_id).map(|m| PathBuf::from(&m.cwd)))
    }

    /// The folder of a session this daemon knows, of either agent.
    async fn folder_of(&self, session_id: &str) -> Option<PathBuf> {
        match self.known_folder(session_id) {
            Some(folder) => Some(folder),
            None => self.tracked_session(session_id).await.map(|i| PathBuf::from(i.cwd)),
        }
    }

    /// As folder_of, without a wait for the first refresh.
    fn known_folder(&self, session_id: &str) -> Option<PathBuf> {
        // Codex's sessions are known before the Gasho server is connected to.
        self.codex
            .cwd_of(session_id)
            .or_else(|| self.antigravity.cwd_of(session_id))
            .or_else(|| self.qwen.cwd_of(session_id))
            .or_else(|| self.codex_acp.cwd_of(session_id))
            .or_else(|| self.tracked_info(session_id).map(|i| i.cwd))
            .map(PathBuf::from)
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
                // With `repo`, one inside the session's folder, whose config no one was asked about.
                let nested = repo.is_some();
                let read = async {
                    if nested {
                        read_nested_git_graph(&dir).await
                    } else {
                        read_git_graph(&dir).await
                    }
                };
                let (graph, github) = tokio::join!(read, self.github_of(&dir));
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
            // The claude.ai account of the session's account, while sessions pick theirs; else home's, as before.
            claude_json: match self.claude_account_of(session_id) {
                Some(account) => self.accounts.claude_json(&account),
                None => home_dir().join(".claude.json"),
            },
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

#[cfg(all(test, unix))]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::time::Duration;

    use gasho_protocol::{HubToDaemon, UsageAgent};
    use serde_json::{Value, json};

    use super::super::new_session_for_tests;
    use super::super::trial::tests::{last_of, make};
    use crate::accounts::{Accounts, AccountsOptions};
    use crate::plan_usage::PlanUsageReader;

    const CLAUDE_ID: &str = "00000000-0000-4000-8000-00000000000c";
    const CODEX_ID: &str = "00000000-0000-4000-8000-00000000000d";
    const AGY_ID: &str = "00000000-0000-4000-8000-00000000000e";

    fn script(path: &std::path::Path, text: &str) -> String {
        crate::util::write_program(path, text);
        path.to_string_lossy().into_owned()
    }

    type Sent = tokio::sync::mpsc::UnboundedReceiver<String>;

    /// The next usage the daemon sends.
    async fn usage(sent: &mut Sent) -> Value {
        loop {
            let m: Value = serde_json::from_str(&sent.recv().await.unwrap()).unwrap();
            if m["type"] == "usage" {
                return m;
            }
        }
    }

    #[tokio::test]
    async fn usage_get_reads_the_limits_of_the_account_it_names() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        // An account of each agent besides home.
        std::fs::write(
            root.join("accounts.json"),
            json!({
                "claude": { "default": "home", "accounts": [CLAUDE_ID] },
                "codex": { "default": "home", "accounts": [CODEX_ID] },
                "antigravity": { "default": "home", "accounts": [AGY_ID] },
            })
            .to_string(),
        )
        .unwrap();
        for (agent, id) in [("claude", CLAUDE_ID), ("codex", CODEX_ID), ("antigravity", AGY_ID)] {
            std::fs::create_dir_all(root.join("accounts").join(agent).join(id)).unwrap();
        }
        // Claude Code's get_usage answers 10 for home (no CLAUDE_CONFIG_DIR) and 20 for another account; Codex's
        // app-server 30 for home and 40 for another (CODEX_HOME).
        let claude = script(
            &root.join("claude"),
            r#"#!/bin/sh
read a; read b
p=10; [ -n "$CLAUDE_CONFIG_DIR" ] && p=20
echo '{"type":"control_response","response":{"subtype":"success","request_id":"usage","response":{"rate_limits":{"seven_day":{"utilization":'$p'}}}}}'
"#,
        );
        let codex_home = root.join("codex-home");
        std::fs::create_dir_all(&codex_home).unwrap();
        let codex = script(
            &root.join("codex"),
            &format!(
                r#"#!/bin/sh
p=40; [ "$CODEX_HOME" = '{}' ] && p=30
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/^{{"id":\([0-9]*\),.*/\1/p')
  case "$line" in
    *'"method":"account/rateLimits/read"'*) echo "{{\"id\":$id,\"result\":{{\"rateLimits\":{{\"primary\":{{\"usedPercent\":$p}}}}}}}}";;
    *) [ -n "$id" ] && echo "{{\"id\":$id,\"result\":{{}}}}";;
  esac
done
"#,
                codex_home.display()
            ),
        );
        // agy tells a quarter used of home's Gemini week; the other account is not logged in.
        let agy = script(
            &root.join("agy"),
            r#"#!/bin/sh
case "$HOME" in */accounts/antigravity/*) echo 'Error: Please sign in to view account usage.' >&2; exit 1;; esac
echo '{"command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","description":"Models within this group: Gemini 4 Neon","buckets":[{"window":"weekly","remaining_fraction":0.75,"reset_time":"2026-12-20T10:53:03Z"},{"window":"5h","remaining_fraction":1}]}]}}}'
"#,
        );
        let (d, mut sent) = make(root);
        let mut d = Arc::into_inner(d).expect("the only Arc of the daemon");
        d.reading.plan_usage = PlanUsageReader::new(claude.clone(), root.join("_usage"));
        d.accounts = Accounts::load(AccountsOptions {
            state_dir: root.to_path_buf(),
            claude_home: root.join("claude-dir"),
            claude_json: root.join(".claude.json"),
            codex_home: Some(codex_home),
            agy_home: root.join("agy-home"),
            claude_bin: claude,
            codex_bin: codex,
            agy_bin: agy,
            codex_acp: None,
            changed: Arc::new(|| {}),
        });
        let d = Arc::new(d);
        let ask = async |sent: &mut Sent, agent: Option<UsageAgent>, account: Option<&str>| {
            d.on_hub_message(HubToDaemon::UsageGet {
                agent,
                account: account.map(String::from),
            });
            usage(sent).await
        };

        // Without an agent or an account: the default account of Claude Code.
        let m = ask(&mut sent, None, None).await;
        assert_eq!(m["usage"]["sevenDay"]["percent"], json!(10.0));
        assert_eq!(m["usage"]["account"], json!("home"));
        assert!(m.get("agent").is_none() && m.get("account").is_none() && m.get("error").is_none());

        // The capabilities say an account's can be read.
        d.emit_capabilities();
        assert_eq!(last_of(&mut sent, "capabilities")["canReadAccountUsage"], json!(true));

        let m = ask(&mut sent, Some(UsageAgent::Claude), Some(CLAUDE_ID)).await;
        assert_eq!(m["usage"]["sevenDay"]["percent"], json!(20.0));
        assert_eq!(m["usage"]["account"], json!(CLAUDE_ID));
        assert_eq!((&m["agent"], &m["account"]), (&json!("claude"), &json!(CLAUDE_ID)));
        // Each account's is kept apart.
        assert_eq!(
            ask(&mut sent, None, None).await["usage"]["sevenDay"]["percent"],
            json!(10.0)
        );

        // Codex's, from an app-server of its own for the account (the sessions' app-server is not running).
        let m = ask(&mut sent, Some(UsageAgent::Codex), Some(CODEX_ID)).await;
        assert_eq!(m["codex"]["primary"]["percent"], json!(40.0));
        assert!(m.get("usage").is_none() && m.get("error").is_none());
        assert_eq!((&m["agent"], &m["account"]), (&json!("codex"), &json!(CODEX_ID)));
        let m = ask(&mut sent, Some(UsageAgent::Codex), None).await;
        assert_eq!(m["codex"]["primary"]["percent"], json!(30.0));
        assert!(m.get("account").is_none());

        // An account that is not saved is not read.
        let m = ask(&mut sent, Some(UsageAgent::Codex), Some(CLAUDE_ID)).await;
        assert_eq!(m["error"], json!("このアカウントは保存されていません。"));

        // Antigravity's, with no Beta feature to enable (4rtofl/Gasho.Daemon#343).
        let m = ask(&mut sent, Some(UsageAgent::Antigravity), None).await;
        assert_eq!(m["antigravity"]["groups"][0]["name"], json!("Gemini Models"));
        assert_eq!(m["antigravity"]["groups"][0]["models"], json!(["Gemini 4 Neon"]));
        assert_eq!(m["antigravity"]["groups"][0]["weekly"]["percent"], json!(25.0));
        assert_eq!(m["antigravity"]["groups"][0]["fiveHour"], json!({ "percent": 0.0 }));
        assert!(m.get("error").is_none() && m.get("usage").is_none());
        // An account agy cannot read (not logged in): no groups, not an error.
        let m = ask(&mut sent, Some(UsageAgent::Antigravity), Some(AGY_ID)).await;
        assert_eq!(m["antigravity"]["groups"], json!([]));
        assert_eq!((&m["agent"], &m["account"]), (&json!("antigravity"), &json!(AGY_ID)));
        assert!(m.get("error").is_none());
    }

    // 4rtofl/Gasho.Epic#1156: github.refs, read with the working server's gh, and canReadGitHubRefs, with no Beta
    // feature to enable (4rtofl/Gasho.Daemon#343).
    #[tokio::test]
    async fn github_s_issues_and_pull_requests_are_read_and_said() {
        let dir = tempfile::tempdir().unwrap();
        let gh = dir.path().join("gh");
        crate::util::write_program(
            &gh,
            r#"#!/bin/sh
echo '{"data":{"r0":{"n7":{"__typename":"Issue","title":"t","url":"https://github.com/o/r/issues/7","issueState":"OPEN","createdAt":"2026-12-20T00:00:00Z","author":null,"labels":{"nodes":[]},"comments":{"totalCount":0},"subIssuesSummary":{"total":0,"completed":0}}}}}'
"#,
        );
        let (d, mut sent) = make(dir.path());
        let mut d = Arc::into_inner(d).expect("the only Arc of the daemon");
        d.cfg.gh_bin = gh.to_string_lossy().into_owned();
        let d = Arc::new(d);

        d.emit_capabilities();
        assert_eq!(last_of(&mut sent, "capabilities")["canReadGitHubRefs"], json!(true));
        d.on_hub_message(HubToDaemon::GithubRefs {
            request_id: "g".into(),
            refs: vec![gasho_protocol::GitHubRefKey {
                owner: "o".into(),
                repo: "r".into(),
                number: gasho_protocol::Int(7),
            }],
        });
        let on = loop {
            let m: Value = serde_json::from_str(&sent.recv().await.unwrap()).unwrap();
            if m["type"] == "command.result" && m["requestId"] == "g" {
                break m["result"].clone();
            }
        };
        assert_eq!(on["ok"], json!(true), "{on}");
        assert_eq!(on["githubRefs"][0]["number"], json!(7), "{on}");
        assert_eq!(on["githubRefs"][0]["item"]["kind"], json!("issue"), "{on}");
        assert_eq!(on["githubRefs"][0]["item"]["state"], json!("open"), "{on}");
        assert_eq!(on["githubRefs"][0]["item"]["author"], json!(null), "{on}");
        assert_eq!(
            on["githubRefs"][0]["item"]["subIssues"],
            json!({ "completed": 0, "total": 0 }),
            "{on}"
        );
    }

    // 4rtofl/Gasho.Epic#2117 / 4rtofl/Gasho.Daemon#588: github.refs.resolve announces canResolveGitHubRefs,
    // resolves bare `#number` via Haiku, caches repeat calls, and returns an error when Claude Code is absent.
    #[tokio::test]
    async fn github_refs_resolve_uses_haiku_and_caches_and_announces_capability() {
        let dir = tempfile::tempdir().unwrap();
        let claude = dir.path().join("claude");
        let line = json!({
            "type": "result",
            "subtype": "success",
            "is_error": false,
            "result": r#"{"results":{"123":{"owner":"4rtofl","repo":"Gasho.GPUI"},"1":null}}"#,
        });
        crate::util::write_program(
            &claude,
            &format!(
                "#!/bin/sh\n\
                 count=$(cat \"{0}/count\" 2>/dev/null || echo 0)\n\
                 printf '%s' $((count + 1)) > \"{0}/count\"\n\
                 cat >/dev/null\n\
                 printf '%s\\n' '{1}'\n",
                dir.path().display(),
                line.to_string().replace('\'', "'\\''")
            ),
        );
        let (d, mut sent) = make(dir.path());
        let mut d = Arc::into_inner(d).expect("the only Arc of the daemon");
        d.cfg.claude_bin = claude.to_string_lossy().into_owned();
        let d = Arc::new(d);

        d.emit_capabilities();
        let caps = last_of(&mut sent, "capabilities");
        assert_eq!(caps["canResolveGitHubRefs"], json!(true));
        assert_eq!(caps["canReadGitHubRefs"], json!(true));

        let send_resolve = |request_id: &str| {
            d.on_hub_message(HubToDaemon::GithubRefsResolve {
                request_id: request_id.into(),
                session_id: "0b5f7a4e-2a3b-4c5d-8e9f-0a1b2c3d4e5f".into(),
                message_key: "m1".into(),
                text: "#123 と #1".into(),
                numbers: vec![gasho_protocol::Int(123), gasho_protocol::Int(1)],
                context: Some(vec![gasho_protocol::GitHubRefContextTurn {
                    role: gasho_protocol::GitHubRefContextTurnRole::User,
                    text: "Gasho.GPUI の件".into(),
                }]),
                default_repo: Some(gasho_protocol::GitHubRefRepo {
                    owner: "4rtofl".into(),
                    repo: "Gasho.Epic".into(),
                }),
                repos: Some(vec![gasho_protocol::GitHubRefRepo {
                    owner: "4rtofl".into(),
                    repo: "Gasho.GPUI".into(),
                }]),
            });
        };

        send_resolve("r1");
        let first = loop {
            let m: Value = serde_json::from_str(&sent.recv().await.unwrap()).unwrap();
            if m["type"] == "command.result" && m["requestId"] == "r1" {
                break m["result"].clone();
            }
        };
        assert_eq!(first["ok"], json!(true), "{first}");
        assert_eq!(
            first["resolvedGitHubRefs"],
            json!([
                { "number": 123, "repo": { "owner": "4rtofl", "repo": "Gasho.GPUI" } },
                { "number": 1, "repo": null },
            ]),
            "{first}"
        );

        // Second request for the same message hits the cache and does not re-run Haiku.
        send_resolve("r2");
        let second = loop {
            let m: Value = serde_json::from_str(&sent.recv().await.unwrap()).unwrap();
            if m["type"] == "command.result" && m["requestId"] == "r2" {
                break m["result"].clone();
            }
        };
        assert_eq!(second, first);
        assert_eq!(std::fs::read_to_string(dir.path().join("count")).unwrap(), "1");
    }

    // 4rtofl/Gasho.Epic#1082: worktree.check names the folders that are not there, as they were asked, and those only: one
    // that cannot be looked at may be there, and a path that is not absolute is no worktree's.
    #[tokio::test]
    async fn only_the_folders_that_are_not_there_are_said_gone() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let dir = tempfile::tempdir().unwrap();
        let (d, mut sent) = make(dir.path());
        d.emit_capabilities();
        assert_eq!(last_of(&mut sent, "capabilities")["canCheckWorktrees"], json!(true));

        let at = |name: &str| dir.path().join(name).to_string_lossy().into_owned();
        std::fs::create_dir_all(at("locked/worktree")).unwrap();
        std::fs::write(at("file"), "").unwrap();
        symlink(at("gone"), at("link")).unwrap();
        let lock = |mode| std::fs::set_permissions(at("locked"), std::fs::Permissions::from_mode(mode)).unwrap();
        lock(0o000);
        let too_long = at(&"n".repeat(300));
        let mut check = async |paths: &[&str]| {
            let m = json!({ "type": "worktree.check", "requestId": "w", "paths": paths });
            d.on_hub_message(serde_json::from_value(m).unwrap());
            loop {
                let m: Value = serde_json::from_str(&sent.recv().await.unwrap()).unwrap();
                if m["type"] == "command.result" && m["requestId"] == "w" {
                    break m["result"].clone();
                }
            }
        };
        let there: [&str; 8] = [
            &at(""),
            &at("locked/worktree"),
            &at("file/worktree"),
            &too_long,
            "",
            "gone",
            "./gone",
            "~/gone",
        ];
        let none_gone = check(&there).await;
        let gone: [&str; 3] = [&at("gone"), &at("gone/deeper/"), &at("link")];
        let some_gone = check(&[&there[..4], &gone[..], &there[4..]].concat()).await;
        lock(0o700);
        assert_eq!(none_gone, json!({ "ok": true, "gone": [] }));
        assert_eq!(some_gone, json!({ "ok": true, "gone": gone }));
    }

    /// What folder.list answers of the folder `path`.
    async fn listed(d: &Arc<super::Daemon>, sent: &mut Sent, path: &str) -> Value {
        let m = json!({ "type": "folder.list", "requestId": "f", "path": path });
        d.on_hub_message(serde_json::from_value(m).unwrap());
        loop {
            let m: Value = serde_json::from_str(&sent.recv().await.unwrap()).unwrap();
            if m["type"] == "command.result" && m["requestId"] == "f" {
                break m["result"].clone();
            }
        }
    }

    // 4rtofl/Gasho.Daemon#669, 1 and 8: a folder no session is in.
    #[tokio::test]
    async fn the_folders_directly_inside_a_folder_are_told_by_name_and_no_files() {
        let dir = tempfile::tempdir().unwrap();
        let (d, mut sent) = make(dir.path());
        d.emit_capabilities();
        assert_eq!(last_of(&mut sent, "capabilities")["canListFolders"], json!(true));

        let root = dir.path().join("root");
        for name in ["b10", "B2/inner", "a", ".hidden", "作業 フォルダー"] {
            std::fs::create_dir_all(root.join(name)).unwrap();
        }
        std::fs::write(root.join("a file"), "").unwrap();
        // However the path is written, it is told as one plain absolute path.
        let asked = format!("{}/a/../", root.display());
        let r = listed(&d, &mut sent, &asked).await;
        let names = [".hidden", "a", "B2", "b10", "作業 フォルダー"];
        assert_eq!(
            r,
            json!({ "ok": true, "folders": {
                "path": root,
                "home": crate::util::home_dir(),
                "entries": names.map(|name| json!({ "name": name })),
            } })
        );
    }

    // 4rtofl/Gasho.Daemon#669, 3
    #[tokio::test]
    async fn a_link_to_a_folder_is_told_as_a_folder_and_no_other_link() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let (d, mut sent) = make(dir.path());
        let root = dir.path().join("root");
        std::fs::create_dir_all(root.join("folder")).unwrap();
        std::fs::write(root.join("file"), "").unwrap();
        for (target, link) in [
            ("folder", "a link"),
            ("..", "up"),
            ("file", "to a file"),
            ("gone", "broken"),
            ("loop", "loop"),
        ] {
            symlink(target, root.join(link)).unwrap();
        }
        let r = listed(&d, &mut sent, root.to_str().unwrap()).await;
        assert_eq!(
            r["folders"]["entries"],
            json!([{ "name": "a link" }, { "name": "folder" }, { "name": "up" }]),
            "{r}"
        );
    }

    // 4rtofl/Gasho.Daemon#669, 4
    #[tokio::test]
    async fn repositories_and_worktrees_are_told_with_the_branch_checked_out() {
        let dir = tempfile::tempdir().unwrap();
        let (d, mut sent) = make(dir.path());
        let t = crate::worktrees::tests::setup();
        t.run(&t.repo, &["worktree", "add", "--detach", "../repo-detached"]);
        t.run(&t.repo, &["init", "-b", "feat/first", "../without-commits"]);
        std::fs::create_dir_all(t.dir.join("plain/.git")).unwrap();
        let r = listed(&d, &mut sent, t.dir.to_str().unwrap()).await;
        assert_eq!(
            r["folders"]["entries"],
            json!([
                { "name": "plain" },
                { "name": "remote.git", "git": true, "branch": "main" },
                { "name": "repo", "git": true, "branch": "main" },
                { "name": "repo-detached", "git": true },
                { "name": "repo-done", "git": true, "branch": "feat/done" },
                { "name": "repo-wip", "git": true, "branch": "feat/wip" },
                { "name": "without-commits", "git": true, "branch": "feat/first" },
            ]),
            "{r}"
        );
    }

    // 4rtofl/Gasho.Daemon#669, 5 and 6
    #[tokio::test]
    async fn a_folder_that_cannot_be_read_is_told_denied_among_the_others_and_why_when_it_is_asked_for() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let (d, mut sent) = make(dir.path());
        let root = dir.path().join("root");
        let at = |name: &str| root.join(name).to_string_lossy().into_owned();
        for name in ["after", "locked", "before"] {
            std::fs::create_dir_all(at(name)).unwrap();
        }
        std::fs::write(at("file"), "").unwrap();
        let lock = |mode| std::fs::set_permissions(at("locked"), std::fs::Permissions::from_mode(mode)).unwrap();
        lock(0o000);
        let all = listed(&d, &mut sent, &at("")).await;
        let locked = listed(&d, &mut sent, &at("locked")).await;
        lock(0o700);
        assert_eq!(
            all["folders"]["entries"],
            json!([{ "name": "after" }, { "name": "before" }, { "name": "locked", "denied": true }]),
            "{all}"
        );
        let why = |error: String| json!({ "ok": false, "error": error });
        assert_eq!(
            locked,
            why(format!("このフォルダーを読む権限がありません：{}", at("locked")))
        );
        let gone = listed(&d, &mut sent, &at("gone")).await;
        assert_eq!(gone, why(format!("フォルダーがありません：{}", at("gone"))));
        let file = listed(&d, &mut sent, &at("file")).await;
        assert_eq!(file, why(format!("フォルダーではありません：{}", at("file"))));
        for relative in ["", "root", "./root", "~/root"] {
            let r = listed(&d, &mut sent, relative).await;
            assert_eq!(
                r,
                why("フォルダーを絶対パスで指定してください。".into()),
                "{relative:?}"
            );
        }
    }

    // 4rtofl/Gasho.Daemon#669, 7
    #[tokio::test]
    async fn no_more_folders_than_the_most_are_told_and_that_there_are_more() {
        let dir = tempfile::tempdir().unwrap();
        let (d, mut sent) = make(dir.path());
        let root = dir.path().join("root");
        let most = crate::files::MAX_ENTRIES;
        for n in 1..=most {
            std::fs::create_dir_all(root.join(n.to_string())).unwrap();
        }
        let root = root.to_str().unwrap();
        let names = |r: &Value| -> Vec<String> {
            let entries = r["folders"]["entries"].as_array().unwrap_or_else(|| panic!("{r}"));
            entries.iter().map(|e| e["name"].as_str().unwrap().into()).collect()
        };
        let all: Vec<String> = (1..=most).map(|n| n.to_string()).collect();
        let r = listed(&d, &mut sent, root).await;
        assert_eq!(names(&r), all);
        assert_eq!(r["folders"].get("truncated"), None);

        std::fs::create_dir(format!("{root}/{}", most + 1)).unwrap();
        let r = listed(&d, &mut sent, root).await;
        assert_eq!(names(&r), all);
        assert_eq!(r["folders"]["truncated"], json!(true));
    }

    // The git graph of a repository inside the session's folder runs no command of that repository's config
    // (4rtofl/Gasho.Daemon#682). Each test asks the daemon by git.graph.get, and first runs git itself, to know that
    // the repository it made does run the command.

    /// A folder with the session's folder `work` in it, whose repository `repo` has the branch main with one commit of
    /// the files `a` and `b`, and the program `mark`, which leaves the file `ran` when it is run.
    struct Graphs {
        dir: tempfile::TempDir,
        work: PathBuf,
        repo: PathBuf,
        mark: String,
    }

    impl Graphs {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let work = dir.path().join("work");
            let repo = work.join("repo");
            std::fs::create_dir_all(&repo).unwrap();
            let ran = dir.path().join("ran");
            let mark = script(
                &dir.path().join("mark"),
                &format!("#!/bin/sh\necho ran >> '{}'\nexit 1\n", ran.display()),
            );
            let g = Graphs { dir, work, repo, mark };
            g.git(&["init", "-q", "-b", "main"]);
            std::fs::write(g.repo.join("a"), "1\n").unwrap();
            std::fs::write(g.repo.join("b"), "1\n").unwrap();
            g.git(&["add", "a", "b"]);
            g.git(&["commit", "-q", "-m", "one"]);
            g
        }

        fn command(&self, args: &[&str]) -> std::process::Command {
            let mut c = std::process::Command::new("git");
            c.args(["-c", "user.name=T", "-c", "user.email=t@example.com"])
                .args(["-c", "commit.gpgSign=false", "-c", "tag.gpgSign=false", "-C"])
                .arg(&self.repo)
                .args(args);
            c
        }

        fn git(&self, args: &[&str]) -> String {
            let o = self.command(args).output().unwrap();
            assert!(o.status.success(), "{args:?}: {}", String::from_utf8_lossy(&o.stderr));
            String::from_utf8(o.stdout).unwrap().trim().to_string()
        }

        fn set(&self, key: &str, value: &str) {
            self.git(&["config", key, value]);
        }

        fn ran(&self) -> bool {
            self.dir.path().join("ran").exists()
        }

        /// git itself, with `args`, runs the program on this repository.
        fn runs_with_git(&self, args: &[&str]) {
            self.command(args).output().unwrap();
            assert!(self.ran(), "{args:?} runs no command: the test would prove nothing");
            std::fs::remove_file(self.dir.path().join("ran")).unwrap();
        }

        /// The git.graph the daemon answers for a session in `cwd`.
        async fn ask(&self, cwd: &Path, repo: Option<&str>) -> Value {
            let (d, mut sent) = make(self.dir.path());
            d.state
                .lock()
                .unwrap()
                .tracked
                .insert("s1".into(), new_session_for_tests("s1", &cwd.to_string_lossy()));
            d.on_hub_message(HubToDaemon::GitGraphGet {
                request_id: "g".into(),
                session_id: "s1".into(),
                repo: repo.map(String::from),
            });
            loop {
                let m = tokio::time::timeout(Duration::from_secs(60), sent.recv()).await;
                let m: Value = serde_json::from_str(&m.expect("no git.graph").unwrap()).unwrap();
                if m["type"] == "git.graph" {
                    return m;
                }
            }
        }

        /// The graph of `repo`, inside the session's folder.
        async fn nested(&self) -> Value {
            self.ask(&self.work, Some("repo")).await
        }

        fn partial_clone(&self) {
            self.set("core.repositoryformatversion", "1");
            self.set("extensions.partialClone", "origin");
            self.set("remote.origin.promisor", "true");
        }

        fn remove_object(&self, hash: &str) {
            let (folder, name) = hash.split_at(2);
            std::fs::remove_file(self.repo.join(".git/objects").join(folder).join(name)).unwrap();
        }
    }

    fn subjects(m: &Value) -> Vec<&str> {
        let commits = m["graph"]["commits"].as_array();
        let commits = commits.unwrap_or_else(|| panic!("no graph: {m}"));
        commits.iter().map(|c| c["subject"].as_str().unwrap()).collect()
    }

    /// The graph came with its branch main and its one commit.
    fn shows_main(m: &Value) {
        assert!(m.get("error").is_none(), "{m}");
        assert_eq!(subjects(m), ["one"]);
        assert_eq!(m["graph"]["head"], "main");
        assert_eq!(m["graph"]["branches"][0]["name"], "main");
    }

    #[tokio::test]
    async fn the_graph_of_a_repository_inside_runs_no_command_of_its_status() {
        let g = Graphs::new();
        g.set("core.fsmonitor", &g.mark);
        std::fs::write(g.repo.join("a"), "2\n").unwrap();
        g.runs_with_git(&["status", "--porcelain=v2"]);

        let m = g.nested().await;
        assert!(!g.ran());
        shows_main(&m);
    }

    #[tokio::test]
    async fn the_graph_of_a_repository_inside_runs_no_filter_of_its_config() {
        let g = Graphs::new();
        g.set("filter.any.clean", &g.mark);
        std::fs::write(g.repo.join(".git/info/attributes"), "* filter=any\n").unwrap();
        std::fs::write(g.repo.join("a"), "2\n").unwrap();
        g.runs_with_git(&["status", "--porcelain=v2"]);
        std::fs::write(g.repo.join("a"), "3\n").unwrap();

        let m = g.nested().await;
        assert!(!g.ran());
        shows_main(&m);
    }

    // A partial clone fetches the objects it does not have, with the command its remote names: git log does so for
    // the blob of mailmap.blob.
    #[tokio::test]
    async fn the_graph_of_a_partial_clone_inside_fetches_nothing_for_its_log() {
        let g = Graphs::new();
        g.partial_clone();
        g.set("remote.origin.url", &g.dir.path().join("none").to_string_lossy());
        g.set("remote.origin.uploadpack", &g.mark);
        g.set("mailmap.blob", &"1".repeat(40));
        g.runs_with_git(&["log", "--format=%s"]);

        let m = g.nested().await;
        assert!(!g.ran());
        shows_main(&m);
    }

    // for-each-ref reads the object of an annotated tag, and fetches it when it is not there; over ssh, with
    // core.sshCommand.
    #[tokio::test]
    async fn the_graph_of_a_partial_clone_inside_fetches_nothing_for_its_branches_and_tags() {
        let g = Graphs::new();
        g.git(&["tag", "-a", "v1", "-m", "v1"]);
        g.remove_object(&g.git(&["rev-parse", "v1"]));
        g.partial_clone();
        g.set("remote.origin.url", "ssh://example.invalid/repo");
        g.set("core.sshCommand", &g.mark);
        g.set("protocol.ssh.allow", "always");
        g.runs_with_git(&["for-each-ref", "--format=%(*objectname)", "refs/tags"]);

        g.nested().await;
        assert!(!g.ran());
    }

    #[tokio::test]
    async fn the_graph_of_a_repository_inside_checks_no_signature() {
        let g = Graphs::new();
        let tree = g.git(&["rev-parse", "HEAD^{tree}"]);
        // A commit with a signature of each kind git checks, each with its own program.
        for (branch, kind) in [
            ("pgp", "PGP SIGNATURE"),
            ("x509", "SIGNED MESSAGE"),
            ("ssh", "SSH SIGNATURE"),
        ] {
            let commit = format!(
                "tree {tree}\nauthor T <t@example.com> 1700000000 +0000\ncommitter T <t@example.com> 1700000000 +0000\ngpgsig -----BEGIN {kind}-----\n \n abc\n -----END {kind}-----\n\n{branch}\n"
            );
            let file = g.dir.path().join(branch);
            std::fs::write(&file, commit).unwrap();
            let hash = g.git(&["hash-object", "-t", "commit", "-w", &file.to_string_lossy()]);
            g.git(&["update-ref", &format!("refs/heads/{branch}"), &hash]);
        }
        let signers = g.dir.path().join("signers");
        std::fs::write(&signers, "").unwrap();
        g.set("log.showSignature", "true");
        g.set("gpg.ssh.allowedSignersFile", &signers.to_string_lossy());
        for (key, branch) in [
            ("gpg.program", "pgp"),
            ("gpg.x509.program", "x509"),
            ("gpg.ssh.program", "ssh"),
        ] {
            g.set(key, &g.mark);
            g.runs_with_git(&["log", "--format=%s", branch]);
        }

        let m = g.nested().await;
        assert!(!g.ran());
        let mut got = subjects(&m);
        got.sort_unstable();
        assert_eq!(got, ["one", "pgp", "ssh", "x509"]);
    }

    /// One staged change, one unstaged one and one untracked file.
    fn change(g: &Graphs) {
        std::fs::write(g.repo.join("a"), "22\n").unwrap();
        g.git(&["add", "a"]);
        std::fs::write(g.repo.join("b"), "22\n").unwrap();
        std::fs::write(g.repo.join("c"), "new\n").unwrap();
    }

    #[tokio::test]
    async fn the_graph_of_a_repository_inside_has_no_counts_of_changes_and_is_the_same_otherwise() {
        let g = Graphs::new();
        g.git(&["tag", "-a", "v1", "-m", "v1"]);
        change(&g);

        let nested = g.nested().await;
        shows_main(&nested);
        assert!(nested["graph"].get("changes").is_none(), "{nested}");
        let mut own = g.ask(&g.repo, None).await;
        own["graph"].as_object_mut().unwrap().remove("changes");
        assert_eq!(nested["graph"], own["graph"]);
    }

    #[tokio::test]
    async fn the_graph_of_the_sessions_own_repository_counts_its_changes() {
        let g = Graphs::new();
        change(&g);

        let m = g.ask(&g.repo, None).await;
        shows_main(&m);
        assert_eq!(
            m["graph"]["changes"],
            json!({ "staged": 1, "unstaged": 1, "untracked": 1 })
        );
    }
}
