// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The Reactions (4rtofl/Gasho.Epic#823): the screens' name for the automations. A screen makes one as a draft with a
// name and an emoji (automation.create), renames it (automation.edit), removes it (automation.remove), runs it now
// (automation.run), and talks with it in its conversation: a session of Claude Code that gasho-daemon starts in the
// automation's own empty folder (reactions/<id>, DaemonConfig::reactions_dir), told by its rule
// (session_args::reaction_args) to change that automation only, with the skill manage-gasho-automations. The folder
// tells the sessions of a conversation (SessionInfo.automationId), also once one is opened again or woken: one in the
// automations' folder too, where they were kept before (4rtofl/Gasho.Epic#892), until it goes to reactions_dir with a
// new conversation (start_chat). Nothing
// starts a conversation's session by itself: automation.create does, and automation.chat when a screen opens one that
// has none (or whose session is gone).
use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use gasho_protocol::{Automation, AutomationFolder, CommandResult, DaemonToHub, HubToDaemon, Int};
use serde_json::{Value, json};

use super::Daemon;
use crate::automations::{Event, Kind, check_emoji, check_name, definition, of_sessions};
use crate::launch::{error, result};
use crate::log;
use crate::managed::random_hex;
use crate::util::{aside, by_name, now_ms};

pub(super) const DRAFT_NOT_RUN: &str =
    "作りかけの Reaction は、いつ何をするかが決まるまで動かせません。会話で決めてください。";
const WORKTREE_NOT_RUN: &str =
    "PR のブランチの worktree で動く Reaction は、動かす PR が決まらないので、今すぐ動かせません。";
const STOPPED_NOT_RUN: &str =
    "止まったセッションのフォルダーで動く Reaction は、止まったセッションが決まらないので、今すぐ動かせません。";
const NO_SUCH_REACTION: &str = "その Reaction はありません。";

/// The rule a Reaction's conversation is given (appended to the system prompt; session_args::reaction_args): which
/// automation it changes, and how.
pub(crate) fn reaction_rule(id: &str, name: &str) -> String {
    format!(
        "この会話は、Gasho の Reaction（gasho-daemon の自動処理）の 1 つ、ID {id} の会話である（今の名前は「{name}」。名前と絵文字は画面からも変わる）。利用者はこの会話で、この Reaction がいつ（GitHub の出来事・決まった時刻・ほかのセッションが止まったとき）、どのフォルダーで、何を送るかを決め、直す。\n\
- 決める・直す・止める・再開するときは、スキル gasho:manage-gasho-automations に従い、この Reaction だけを `gasho-daemon automation edit {id} …`（止めるのは `gasho-daemon automation pause {id}`、再開は `gasho-daemon automation resume {id}`）で直す。ほかの自動処理は作らず、直さず、消さない（`automation add` と `automation remove` は使わない。Reaction を消すのは画面のごみ箱から）。\n\
- コマンドは `gasho-daemon automation …` の形のまま実行する（前に変数やパスを付けない。この形は許可を聞かずに動く）。\n\
- 今の決めは `gasho-daemon automation list` の id が {id} のもの、動いた記録は `gasho-daemon automation runs {id}` で読める。作りかけ（\"draft\": true）のあいだは、いつ何をするかが決まっていない。`--on`・`--worktree` か `--cwd`・`--prompt` をまとめて渡すと、作りかけでなくなり有効になる。\n\
- 頼まれた文で出来事・条件・フォルダー・送る文が決まるなら、確かめを挟まずに直し、決めたこと（出来事・条件・フォルダー・送る文）を表にして返す。決まらないところがあれば、直す前に聞く。\n\
- Reaction が動いた結果（起動したセッションの最後の返答）は、Gasho の画面がこの会話に投稿として並べる。この会話から動かすのではない。"
    )
}

/// Whether a folder's name can be an automation's id (random_hex's, or a sample's): letters, digits and "-".
fn is_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 100 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

impl Daemon {
    /// The automation whose conversation's folder `dir` is (reactions/<id>, or one kept where they were before), whether
    /// or not the automation is there.
    pub(crate) fn reaction_of_folder(&self, dir: &str) -> Option<String> {
        let dir = crate::util::resolve(Path::new(dir));
        let parent = dir.parent()?;
        let inside = |root: &Path| {
            parent == crate::util::resolve(root) || std::fs::canonicalize(root).is_ok_and(|r| r == parent)
        };
        let id = dir.file_name()?.to_str()?;
        ((inside(&self.cfg.reactions_dir) || inside(&self.cfg.old_reactions_dir())) && is_id(id))
            .then(|| id.to_string())
    }

    /// The rule of the conversation in `dir`, when it is the folder of an automation that is there (or being made).
    pub(crate) fn reaction_rule(&self, dir: &str) -> Option<String> {
        let id = self.reaction_of_folder(dir)?;
        let name = self
            .store()
            .automations
            .iter()
            .find(|a| a.id == id)
            .map(|a| a.name.clone())
            .or_else(|| self.automations.making.lock().unwrap().get(&id).cloned())?;
        Some(reaction_rule(&id, &name))
    }

    /// The ids of the automations there are, and of those being made (automation.create): the sessions in their folders
    /// are their conversations, also in what is sent while the one of a draft starts, before the draft is kept.
    pub(crate) fn automation_ids(&self) -> HashSet<String> {
        let mut ids: HashSet<String> = self.store().automations.iter().map(|a| a.id.clone()).collect();
        ids.extend(self.automations.making.lock().unwrap().keys().cloned());
        ids
    }

    /// The sessions started from Gasho in the folder of the automation `id`, the latest started last.
    fn sessions_of_reaction(&self, id: &str) -> Vec<String> {
        let mut found: Vec<(i64, String)> = self
            .managed()
            .all()
            .filter(|m| self.reaction_of_folder(&m.cwd).as_deref() == Some(id))
            .map(|m| (m.launched_at.0, m.session_id.clone()))
            .collect();
        found.sort();
        found.into_iter().map(|(_, id)| id).collect()
    }

    /// An automation's chatSessionId follows its conversation: to its id now after /clear (an id it had before), or to
    /// a session opened again in its folder (session.resume) once the one it named is gone. Saved when it changes.
    pub(super) fn follow_chat_ids(&self) {
        let sessions: Vec<(String, String, Vec<String>)> = {
            let mg = self.managed();
            mg.all()
                .filter_map(|m| {
                    let id = self.reaction_of_folder(&m.cwd)?;
                    Some((id, m.session_id.clone(), m.previous_ids.clone().unwrap_or_default()))
                })
                .collect()
        };
        if sessions.is_empty() {
            return;
        }
        let mut s = self.store();
        let mut changed = false;
        for a in s.automations.iter_mut() {
            let Some(chat) = a.chat_session_id.clone() else {
                continue;
            };
            let mine: Vec<_> = sessions.iter().filter(|(id, _, _)| *id == a.id).collect();
            if mine.iter().any(|(_, now, _)| *now == chat) {
                continue;
            }
            let now = mine
                .iter()
                .find(|(_, _, before)| before.contains(&chat))
                .or_else(|| mine.last())
                .map(|(_, now, _)| now.clone());
            if let Some(now) = now {
                log!(
                    "automation {}: its conversation is the session {now} now",
                    by_name(&a.name, &a.id)
                );
                a.chat_session_id = Some(now);
                changed = true;
            }
        }
        if changed {
            s.save_automations();
        }
    }

    // ---- the Gasho server (canReactions) ----

    /// Answers automation.create, automation.edit, automation.remove, automation.run and automation.chat; gives back
    /// the rest.
    pub(super) fn on_reaction_message(self: &Arc<Self>, m: HubToDaemon) -> Option<HubToDaemon> {
        let d = self.clone();
        let (request_id, work): (String, BoxFuture<'static, CommandResult>) = match m {
            HubToDaemon::AutomationCreate {
                request_id,
                name,
                emoji,
            } => (
                request_id,
                Box::pin(async move { d.create_reaction(&name, emoji.as_deref()).await }),
            ),
            HubToDaemon::AutomationEdit {
                request_id,
                id,
                name,
                emoji,
            } => (
                request_id,
                Box::pin(async move { d.edit_reaction(&id, name.as_deref(), emoji) }),
            ),
            HubToDaemon::AutomationRemove { request_id, id } => (
                request_id,
                Box::pin(async move {
                    let there = d.store().automations.iter().any(|a| a.id == id);
                    match there {
                        false => error(NO_SUCH_REACTION),
                        true => d.remove_automation(&id).await.map_or_else(error, |_| result(true)),
                    }
                }),
            ),
            HubToDaemon::AutomationRun { request_id, id } => {
                (request_id, Box::pin(async move { d.run_reaction(&id).await }))
            }
            HubToDaemon::AutomationChat { request_id, id } => {
                (request_id, Box::pin(async move { d.reaction_chat(&id).await }))
            }
            m => return Some(m),
        };
        let d = self.clone();
        tokio::spawn(async move {
            let result = work.await;
            d.hub.send(DaemonToHub::CommandResult { request_id, result });
        });
        None
    }

    /// Makes a draft automation named `name` with `emoji`, and starts the session of its conversation: nothing is kept
    /// when that does not start.
    async fn create_reaction(self: &Arc<Self>, name: &str, emoji: Option<&str>) -> CommandResult {
        if let Some(why) = check_name(name).or_else(|| emoji.and_then(check_emoji)) {
            return error(why);
        }
        let taken = |d: &Daemon| {
            d.store().automations.iter().any(|a| a.name == name)
                || d.automations.making.lock().unwrap().values().any(|n| n == name)
        };
        let _one = self.automations.chatting.lock().await;
        if taken(self) {
            return error(format!("同じ名前の Reaction があります：{name}"));
        }
        let ids = self.automation_ids();
        let id = std::iter::repeat_with(|| random_hex(4))
            .find(|id| !ids.contains(id))
            .unwrap_or_default();
        // Its session's rule names it while it starts (reaction_rule).
        self.automations
            .making
            .lock()
            .unwrap()
            .insert(id.clone(), name.to_string());
        let started = self.start_chat(&id, name, None).await;
        self.automations.making.lock().unwrap().remove(&id);
        let session_id = match started {
            Ok(s) => s,
            Err(why) => {
                log!(
                    "automation {}: its conversation did not start ({why}); nothing was made",
                    aside(name),
                    why = aside(&why)
                );
                let _ = std::fs::remove_dir_all(self.cfg.reactions_dir.join(&id));
                return error(why);
            }
        };
        let now = now_ms();
        let a = Automation {
            id: id.clone(),
            name: name.to_string(),
            emoji: emoji.map(String::from),
            draft: Some(true),
            trigger: None,
            folder: None,
            prompt: None,
            chrome: None,
            enabled: false,
            created_at: Int(now),
            active_since: Int(now),
            last_run_at: None,
            error: None,
            chat_session_id: Some(session_id.clone()),
        };
        {
            let mut s = self.store();
            s.automations.push(a);
            s.save_automations();
        }
        log!(
            "automation {} made as a draft, its conversation the session {session_id}",
            by_name(name, &id)
        );
        self.emit_automations();
        self.emit_sessions();
        CommandResult {
            automation_id: Some(id),
            session_id: Some(session_id),
            ..result(true)
        }
    }

    /// Renames an automation and changes its emoji (Some(None) takes it away); its definition stays.
    fn edit_reaction(&self, id: &str, name: Option<&str>, emoji: Option<Option<String>>) -> CommandResult {
        if let Some(why) = name
            .and_then(check_name)
            .or_else(|| emoji.as_ref().and_then(|e| e.as_deref()).and_then(check_emoji))
        {
            return error(why);
        }
        {
            let mut s = self.store();
            let Some(i) = s.automations.iter().position(|a| a.id == id) else {
                return error(NO_SUCH_REACTION);
            };
            if let Some(name) = name
                && s.automations.iter().enumerate().any(|(j, a)| j != i && a.name == name)
            {
                return error(format!("同じ名前の Reaction があります：{name}"));
            }
            let a = &mut s.automations[i];
            if let Some(name) = name {
                a.name = name.to_string();
            }
            if let Some(emoji) = emoji {
                a.emoji = emoji;
            }
            log!("automation {} renamed or given another emoji", by_name(&a.name, &a.id));
            s.save_automations();
        }
        self.emit_automations();
        result(true)
    }

    /// Removes the automation `id` (or of that name), and the sessions of its conversation with its folder. Its runs
    /// stay.
    pub(super) async fn remove_automation(self: &Arc<Self>, id: &str) -> Result<Automation, String> {
        let a = {
            let mut st = self.store();
            let i = st.find(id).ok_or(super::automations::NO_SUCH)?;
            let a = st.automations.remove(i);
            st.save_automations();
            a
        };
        log!("automation {} removed", by_name(&a.name, &a.id));
        self.emit_automations();
        let mut sessions = self.sessions_of_reaction(&a.id);
        if let Some(chat) = &a.chat_session_id
            && !sessions.contains(chat)
            && self.managed().find(chat).is_some()
        {
            sessions.push(chat.clone());
        }
        for session in sessions {
            self.remove_chat_session(&session).await;
        }
        for folder in [
            self.cfg.reactions_dir.join(&a.id),
            self.cfg.old_reactions_dir().join(&a.id),
        ] {
            if folder.is_dir()
                && let Err(e) = std::fs::remove_dir_all(&folder)
            {
                log!("could not remove {}: {e}", folder.display());
            }
        }
        Ok(a)
    }

    /// Removes a session of a conversation from Gasho, ending its Claude Code (session.remove).
    async fn remove_chat_session(self: &Arc<Self>, session_id: &str) {
        #[cfg(test)]
        if self.automations.chats.lock().unwrap().is_some() {
            self.automations
                .removed_chats
                .lock()
                .unwrap()
                .push(session_id.to_string());
            return;
        }
        let r = self.remove(session_id).await;
        if !r.ok {
            log!(
                "could not remove the session {session_id} of a Reaction's conversation: {}",
                aside(r.error.unwrap_or_default())
            );
        }
    }

    /// Runs an automation now, as an event of the kind "manual": also a paused one, not a draft, nor one whose folder is
    /// a pull request's worktree.
    async fn run_reaction(self: &Arc<Self>, id: &str) -> CommandResult {
        let Some(a) = self.store().automations.iter().find(|a| a.id == id).cloned() else {
            return error(NO_SUCH_REACTION);
        };
        let Some((trigger, folder, _)) = definition(&a) else {
            return error(DRAFT_NOT_RUN);
        };
        if matches!(folder, AutomationFolder::Worktree) {
            return error(if of_sessions(trigger) {
                STOPPED_NOT_RUN
            } else {
                WORKTREE_NOT_RUN
            });
        }
        let now = now_ms();
        let event = Event {
            key: format!("manual:{now}"),
            kind: Kind::Manual,
            at: now,
            ..Event::default()
        };
        log!("automation {} run from a screen", by_name(&a.name, &a.id));
        let run = self.start_run(&a, &event).await;
        match run.session_id {
            Some(session_id) => CommandResult {
                session_id: Some(session_id),
                warning: run.error,
                ..result(true)
            },
            None => error(run.error.unwrap_or_else(|| "起動できませんでした。".into())),
        }
    }

    /// The session of an automation's conversation: the one it has (by its id now), else one opened again in its folder,
    /// else its conversation opened again (when Claude Code has its transcript), else a new one.
    async fn reaction_chat(self: &Arc<Self>, id: &str) -> CommandResult {
        let _one = self.automations.chatting.lock().await;
        self.follow_chat_ids();
        let Some(a) = self.store().automations.iter().find(|a| a.id == id).cloned() else {
            return error(NO_SUCH_REACTION);
        };
        let there = a
            .chat_session_id
            .as_deref()
            .and_then(|chat| self.managed().find(chat).map(|m| m.session_id.clone()));
        if let Some(session_id) = there.or_else(|| self.sessions_of_reaction(id).pop()) {
            self.set_chat_session(id, &session_id);
            return CommandResult {
                session_id: Some(session_id),
                ..result(true)
            };
        }
        let resume_from = match &a.chat_session_id {
            Some(old)
                if crate::transcript::find_transcript(&self.cfg.claude_dir, old)
                    .await
                    .is_some() =>
            {
                Some(old.clone())
            }
            _ => None,
        };
        match self.start_chat(id, &a.name, resume_from.as_deref()).await {
            Ok(session_id) => {
                log!(
                    "automation {}: its conversation {} as the session {session_id}",
                    by_name(&a.name, &a.id),
                    if resume_from.is_some() {
                        "opened again"
                    } else {
                        "started"
                    }
                );
                self.set_chat_session(id, &session_id);
                self.emit_sessions();
                CommandResult {
                    session_id: Some(session_id),
                    ..result(true)
                }
            }
            Err(why) => error(why),
        }
    }

    /// Notes the session of an automation's conversation, saved and told when it changes.
    fn set_chat_session(&self, id: &str, session_id: &str) {
        let changed = {
            let mut s = self.store();
            let changed = s
                .automations
                .iter_mut()
                .find(|a| a.id == id)
                .filter(|a| a.chat_session_id.as_deref() != Some(session_id))
                .map(|a| a.chat_session_id = Some(session_id.to_string()))
                .is_some();
            if changed {
                s.save_automations();
            }
            changed
        };
        if changed {
            self.emit_automations();
        }
    }

    /// Starts the session of the conversation of the automation `id` in its folder (made when it is not there), named
    /// `name`, or opens the conversation `resume_from` again there: its rule comes with it (reaction_rule). The folder
    /// is the automation's own and empty: Claude Code's question whether to trust it is answered.
    async fn start_chat(self: &Arc<Self>, id: &str, name: &str, resume_from: Option<&str>) -> Result<String, String> {
        let dir = self.cfg.reactions_dir.join(id);
        {
            use std::os::unix::fs::DirBuilderExt;
            let make = |d: &Path| {
                std::fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(d)
                    .map_err(|e| format!("会話のフォルダーを作れませんでした（{}）：{e}", d.display()))
            };
            make(&self.cfg.reactions_dir)?;
            // A new conversation takes the folder kept where they were before with it, with what Claude Code wrote
            // there (.claude/settings.local.json), in place of an empty one (made when an old conversation was opened
            // again: that is opened in the folder its transcript names, so that folder stays).
            let old = self.cfg.old_reactions_dir().join(id);
            if resume_from.is_none() && old != dir && old.is_dir() {
                match std::fs::rename(&old, &dir) {
                    Ok(()) => log!("moved {} to {}", old.display(), dir.display()),
                    Err(e) => log!("could not move {} to {}: {e}", old.display(), dir.display()),
                }
            }
            make(&dir)?;
        }
        let dir = dir.to_string_lossy().into_owned();
        #[cfg(test)]
        if self.automations.chats.lock().unwrap().is_some() {
            return Ok(self.stand_in_chat(dir, name, resume_from));
        }
        if let Some(old) = resume_from {
            let r = self.resume(old, None).await;
            return match (r.ok, r.session_id) {
                (true, Some(id)) => Ok(id),
                _ => Err(r.error.unwrap_or_else(|| "会話を開き直せませんでした。".into())),
            };
        }
        let r = self
            .on_control(json!({ "op": "session.launch", "cwd": dir, "name": name, "trust": true }))
            .await;
        match r.get("sessionId").and_then(Value::as_str) {
            Some(id) if r.get("ok") == Some(&Value::Bool(true)) => Ok(id.to_string()),
            _ => Err(r
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("会話のセッションを起動できませんでした。")
                .to_string()),
        }
    }

    /// The tests' stand-in for start_chat: notes the session it would have started, and the automation that a session
    /// in its folder is said to be the conversation of while it starts (as a real one is there before its answer).
    #[cfg(test)]
    fn stand_in_chat(&self, dir: String, name: &str, resume_from: Option<&str>) -> String {
        let session_id = {
            let mut chats = self.automations.chats.lock().unwrap();
            let chats = chats.as_mut().expect("the tests' stand-in");
            chats.push((dir.clone(), name.into(), resume_from.map(String::from)));
            format!("chat{}", chats.len())
        };
        let terminal = format!("t-{session_id}");
        self.managed().add(crate::managed::ManagedSession::new(
            &session_id,
            &terminal,
            1,
            &dir,
            name,
        ));
        let info = crate::daemon::new_session_for_tests(&session_id, &dir);
        let said = self.launched_view(vec![info]).pop().and_then(|i| i.automation_id);
        self.managed().remove(&session_id);
        self.automations.chat_views.lock().unwrap().push(said);
        session_id
    }
}

#[cfg(test)]
mod tests;
