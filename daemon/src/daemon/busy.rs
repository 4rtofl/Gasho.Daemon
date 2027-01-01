// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What the sessions Gasho starts need beyond typing text while they are idle (the parts of daemon.ts that
// 4rtofl/Gasho.Daemon#15 moves): the hooks the daemon holds (a PermissionRequest until it is answered, a PreToolUse
// while a message is typed as Claude works), the switches typed with an input (the model and the effort level through
// Claude Code's /model picker, ultracode with /effort ultracode, fast mode with /fast, plan mode with /plan and
// Shift+Tab), the user's messages the transcript recorded (to tell whether an Enter taken late went through, and
// whether an input kept over a restart was typed), and the name a session takes from its first message. Stopping Claude
// and its background work is in stopping.rs; the answers to permissions and questions are in answering.rs.
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gasho_protocol::{
    EffortLevel, HubToDaemon, PermissionDecision, SessionInfo, SessionModel, SessionStatus, SwitchField,
    TranscriptBlock, TranscriptEntry, TranscriptEntryRole,
};
use serde_json::Value;
use tokio::sync::oneshot;
use tokio::time::Instant;

use super::Daemon;
use crate::dialogs::{DialogText, EFFORT_LEVELS, picker_effort, picker_option, switched_for_session, title_name};
use crate::hooks::Hold;
use crate::launch::{InputOutcome, TypeResult, error, result};
use crate::log;
use crate::managed::{QueuedInput, is_rename, rename_command, session_name};
use crate::model_catalog::alias;
use crate::models::{model_name, same_model};
use crate::permissions::PermissionRequests;
use crate::screen::{
    MoreModels, PLAN, QuestionDialog, Screen, dialog_open, mode_shown, model_picker_options, more_models,
    permission_mode_shown, prompt_box_lines, prompt_fast, prompt_rule_ultracode, switch_question,
};
use crate::terminal::BoxFuture;
use crate::tool_hold::{HeldTools, ToolHold};
use crate::transcript::{OpenCall, Question, TranscriptMeta, TranscriptTail, find_transcript};
use crate::util::{clip, now_ms};

/// How long a message typed while Claude works holds its next tool call at most, under the 5 s Claude Code waits for a
/// hook.
const TOOL_HOLD: Duration = Duration::from_secs(3);
/// The most presses of Shift+Tab that go round Claude Code's permission modes, whichever it has (see set_plan).
const MODES_ROUND: usize = 6;
/// How many of a session's user messages are kept (see note_prompts).
const PROMPTS_KEPT: usize = 20;

/// What a session's transcript and screen say it asks: Claude's question, the tool calls without a result, and the
/// permission dialog on the screen (sessions started from Gasho). Kept as the transcript and the screen are read, for
/// the list of sessions (see with_permission_requests).
#[derive(Clone, Default)]
pub(super) struct Asked {
    pub(super) question: Option<Question>,
    pub(super) open_calls: Option<Vec<OpenCall>>,
    pub(super) dialog: Option<DialogText>,
    /// Claude's question in Claude Code's dialog on the screen (sessions started from Gasho), as last read: its question
    /// line, and since when it is shown (ms).
    pub(super) question_shown: Option<(Option<String>, i64)>,
}

/// What the daemon keeps for #15.
#[derive(Default)]
pub(crate) struct Busy {
    /// Keeps a session's next tool call waiting while a message is typed into it as Claude works.
    pub(crate) tool_hold: Mutex<ToolHold>,
    /// Permission requests held until they are answered (in Gasho, or elsewhere).
    pub(crate) permissions: Mutex<PermissionRequests>,
    /// The user's messages Claude Code recorded lately, per session (when each was seen, and its text): to tell whether
    /// an Enter it took late went through.
    prompts: Mutex<HashMap<String, Vec<(i64, String)>>>,
    /// Sessions whose /rename to the name from the first message was sent (or is being typed), until Claude Code records
    /// it.
    pub(crate) title_sent: Mutex<HashSet<String>>,
    /// When each session was last asked to stop (see stopping.rs).
    pub(super) last_stop: Mutex<HashMap<String, Instant>>,
    pub(super) asked: Mutex<HashMap<String, Asked>>,
    /// The clock of the tool hold, when a test has stopped it (it moves only when told).
    #[cfg(test)]
    pub(crate) clock: Mutex<Option<Instant>>,
}

/// The switches an input needs, compared with the session's state (see switches_needed).
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Needed {
    pub(crate) model: Option<SessionModel>,
    pub(crate) effort: Option<EffortLevel>,
    pub(crate) ultracode: Option<bool>,
    pub(crate) fast: Option<bool>,
}

/// What Gasho says when turning fast mode on took the session out of auto mode.
pub(crate) const AUTO_LEFT: &str =
    "Fast をオンにしたので、auto mode から外れました（Fast がオンのあいだは auto mode を使えません）。";

/// How long /fast is given to say what it did.
const FAST_WAIT: Duration = Duration::from_secs(5);

/// Whether a model has no fast mode (Claude Code's fast mode is for Fable 5.2, Opus 5.5 and Opus 5; with another
/// model, `/fast on` switches the session to Opus).
fn without_fast(name: &str) -> bool {
    regex::Regex::new(r"(?i)\b(sonnet|haiku)\b")
        .expect("a pattern")
        .is_match(name)
}

/// The row of the /model picker an option is on, counting the "More models" line, which the cursor stops on too.
fn row_of(option: usize, more: Option<&MoreModels>) -> usize {
    option + usize::from(more.is_some_and(|m| option >= m.after))
}

/// Why a switch typed before an input stopped it.
pub(crate) enum SwitchError {
    /// Claude Code did not show that it took the Enter of a command ("/model", "/effort ultracode …", "/fast"). It may still take
    /// it, so nothing else is typed now (keys typed behind it could land in what it opens); the input is tried again
    /// later.
    EnterNotTaken(&'static str),
    /// The terminal could not be used, or a /model picker could not be closed.
    Failed(String),
}

impl From<String> for SwitchError {
    fn from(e: String) -> SwitchError {
        SwitchError::Failed(e)
    }
}

fn effort_name(e: EffortLevel) -> &'static str {
    match e {
        EffortLevel::Low => "Low",
        EffortLevel::Medium => "Medium",
        EffortLevel::High => "High",
        EffortLevel::Xhigh => "xHigh",
        EffortLevel::Max => "Max",
        EffortLevel::Unrecognized => "?",
    }
}

/// A protocol enum from the word it is written as ("opus", "high"); None for one this version does not know.
fn parse_word<T: serde::de::DeserializeOwned>(w: Option<&str>) -> Option<T> {
    serde_json::from_value(Value::String(w?.to_string())).ok()
}

/// What stepping the /model picker's effort level came to (see step_effort).
#[derive(Debug, PartialEq)]
enum Stepped {
    Set,
    /// The model does not have the level: put back as it was.
    Unsupported,
    /// The picker shows no effort level: nothing pressed.
    Unread,
    /// The level could not be put back.
    Lost,
}

/// The text of a user's message (its text blocks), or None for another entry.
fn user_text(e: &TranscriptEntry) -> Option<String> {
    if e.role != TranscriptEntryRole::User || e.is_sidechain == Some(true) {
        return None;
    }
    let text: Vec<&str> = e
        .blocks
        .iter()
        .filter_map(|b| match b {
            TranscriptBlock::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    let text = text.join("\n");
    (!text.is_empty()).then_some(text)
}

/// A slash command the user ran, as the transcript shows it (`/name args`, a system entry; see transcript.rs's
/// command_note), or None for another entry.
fn command_text(e: &TranscriptEntry) -> Option<String> {
    if e.role != TranscriptEntryRole::System || e.is_sidechain == Some(true) || e.compaction.is_some() {
        return None;
    }
    match e.blocks.as_slice() {
        [TranscriptBlock::Text { text, .. }] if text.starts_with('/') => Some(text.clone()),
        _ => None,
    }
}

/// The user's messages in a transcript, slash commands too, and when each was recorded (None when it does not say).
async fn user_prompts(file: PathBuf) -> Vec<(Option<i64>, String)> {
    let mut out = Vec::new();
    let mut meta = TranscriptMeta::default();
    TranscriptTail::new(file)
        .read(&mut meta, |_, entries| {
            for e in &entries {
                if let Some(text) = user_text(e).or_else(|| command_text(e)) {
                    out.push((e.ts.as_deref().and_then(crate::js::date_parse), text));
                }
            }
        })
        .await;
    out
}

/// `text` without blanks (JavaScript's `\s`).
fn no_blanks(text: &str) -> String {
    text.chars().filter(|c| !crate::js::is_space(*c)).collect()
}

impl Daemon {
    /// The clock of the tool hold (moved by the tests).
    pub(crate) fn busy_now(&self) -> Instant {
        let now = Instant::now();
        #[cfg(test)]
        let now = self.busy.clock.lock().unwrap().unwrap_or(now);
        now
    }

    // ---- the hooks held ----

    /// A hook the daemon holds: a PermissionRequest until it is answered here or elsewhere, a PreToolUse while a
    /// message is typed into its session. None for the others, and for a plugin's own Claude Code, which is no session
    /// of Gasho's (Gasho does not answer for it).
    pub(crate) fn hold_hook(self: &Arc<Self>, payload: &Value) -> Option<Hold> {
        let event = payload.get("hook_event_name").and_then(Value::as_str)?;
        if !matches!(event, "PermissionRequest" | "PreToolUse") || self.is_from_plugin(payload) {
            return None;
        }
        if event == "PreToolUse" {
            let reply = self
                .busy
                .tool_hold
                .lock()
                .unwrap()
                .pre_tool_use(payload, self.busy_now());
            return Some(Hold { reply, dropped: None });
        }
        let (tx, reply) = oneshot::channel();
        let (id, changed) = self.busy.permissions.lock().unwrap().add(payload, tx, now_ms());
        if changed {
            let tool = payload.get("tool_name").and_then(Value::as_str).unwrap_or("");
            let sid = payload.get("session_id").and_then(Value::as_str).unwrap_or("");
            let what = if tool == "AskUserQuestion" {
                "Claude's question"
            } else {
                "a permission request"
            };
            log!(
                "{}: holds the hook of {what} ({tool}) until it is answered",
                self.session_label(sid)
            );
            self.emit_sessions();
        }
        let d = self.clone();
        let dropped = id.map(|id| -> Box<dyn FnOnce() + Send> {
            Box::new(move || {
                let Some(gone) = d.busy.permissions.lock().unwrap().dropped(&id) else {
                    return;
                };
                let name = d.session_label(&gone.session_id);
                if gone.expired {
                    // Answered from Gasho on its dialog (see answer_expired): only in a terminal of Gasho's.
                    let reachable = d.managed().has(&gone.session_id);
                    if !reachable {
                        d.busy.permissions.lock().unwrap().mark_terminal_only(&id);
                    }
                    log!(
                        "{name}: the hook of Claude's question «{}» ended before an answer (Claude Code's timeout); \
                         Claude Code asks it in the terminal now{}",
                        crate::util::aside(clip(&gone.summary, 80)),
                        if reachable {
                            ", where Gasho answers it"
                        } else {
                            "; it is answered there only"
                        }
                    );
                } else {
                    log!(
                        "{name}: the hook of {} ended before an answer; let go of the request",
                        gone.tool_name
                    );
                }
                d.emit_sessions();
            })
        });
        Some(Hold { reply, dropped })
    }

    /// A session's name for the log (util::named), with its id; its id alone when it has none.
    pub(crate) fn session_label(&self, session_id: &str) -> String {
        let name = self
            .managed()
            .get(session_id)
            .map(|m| m.name.clone())
            .filter(|n| !n.is_empty())
            .or_else(|| {
                self.state
                    .lock()
                    .unwrap()
                    .tracked
                    .get(session_id)
                    .and_then(|i| i.name.clone())
            });
        match name {
            Some(n) => crate::util::named(&n, session_id),
            None => session_id.to_string(),
        }
    }

    /// Another hook of a session (not a plugin's): what it says of the tool calls that may open a dialog, and of the
    /// requests answered elsewhere. A message that waited for a tool call to end can go in now, before Claude's next
    /// step.
    pub(crate) fn hook_seen(self: &Arc<Self>, payload: &Value) {
        let now = self.busy_now();
        self.busy.tool_hold.lock().unwrap().observe(payload, now);
        // A tool call: Claude works, and a dialog that opens now is no command's panel (see flush_in).
        if let Some(id) = payload
            .get("session_id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            && matches!(
                payload.get("hook_event_name").and_then(Value::as_str),
                Some("PreToolUse" | "PostToolUse" | "PostToolUseFailure" | "PermissionRequest")
            )
        {
            self.saw_work(id);
        }
        if self.busy.permissions.lock().unwrap().observe(payload) {
            self.emit_sessions();
        }
        let has_session = payload
            .get("session_id")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty());
        if has_session
            && matches!(
                payload.get("hook_event_name").and_then(Value::as_str),
                Some("PostToolUse" | "PostToolUseFailure")
            )
        {
            self.flush_waiting_inputs();
        }
    }

    /// A session's state as just read: a request whose dialog has closed is let go of. Returns whether the requests
    /// changed.
    pub(crate) fn saw_status(&self, session_id: &str, status: SessionStatus) -> bool {
        if status == SessionStatus::Busy {
            self.saw_work(session_id);
        }
        self.busy.permissions.lock().unwrap().status(session_id, status)
    }

    /// Sessions no longer running: their requests are let go of, and what they asked is forgotten.
    pub(crate) fn sessions_gone(&self, ids: &[String]) {
        let mut p = self.busy.permissions.lock().unwrap();
        let mut asked = self.busy.asked.lock().unwrap();
        let mut prompts = self.busy.prompts.lock().unwrap();
        let mut worked = self.l().worked_at.lock().unwrap();
        for id in ids {
            p.settle_session(id);
            worked.remove(id);
            asked.remove(id);
            prompts.remove(id);
        }
    }

    /// Holds the session's next tool calls while a message is typed into it as Claude works, if no permission dialog
    /// can open meanwhile (see ToolHold). The hold ends by itself in TOOL_HOLD.
    pub(crate) fn hold_tools(self: &Arc<Self>, session_id: &str) -> Option<HeldTools> {
        let held = self
            .busy
            .tool_hold
            .lock()
            .unwrap()
            .hold(session_id, TOOL_HOLD, self.busy_now())?;
        let d = Arc::downgrade(self);
        let id = session_id.to_string();
        tokio::spawn(async move {
            tokio::time::sleep(TOOL_HOLD).await;
            if let Some(d) = d.upgrade() {
                let now = d.busy_now();
                d.busy.tool_hold.lock().unwrap().release(&id, held, now);
            }
        });
        Some(held)
    }

    /// Ends a hold of the session's tool calls; returns how many waited.
    pub(crate) fn release_tools(&self, session_id: &str, held: HeldTools) -> usize {
        let now = self.busy_now();
        self.busy.tool_hold.lock().unwrap().release(session_id, held, now)
    }

    // ---- what the transcripts say ----

    /// Keeps what a session's transcript says it asks (its question and its calls without a result).
    pub(super) fn note_asked(&self, session_id: &str, meta: &TranscriptMeta) {
        let mut asked = self.busy.asked.lock().unwrap();
        let a = asked.entry(session_id.into()).or_default();
        a.question = meta.question.clone();
        a.open_calls = meta.open_calls.clone();
    }

    /// Keeps the permission dialog and Claude's question on the screen of a session started from Gasho, as last read.
    pub(crate) fn note_dialog(&self, session_id: &str, dialog: Option<DialogText>, question: Option<QuestionDialog>) {
        let newly = {
            let mut asked = self.busy.asked.lock().unwrap();
            let a = asked.entry(session_id.into()).or_default();
            a.dialog = dialog;
            let newly = question.is_some() && a.question_shown.is_none() && a.question.is_none();
            a.question_shown = question.map(|q| {
                let since = match &a.question_shown {
                    Some((_, at)) => *at,
                    None => now_ms(),
                };
                (q.question, since)
            });
            newly
        };
        if newly && self.busy.permissions.lock().unwrap().of(session_id).is_none() {
            log!(
                "{}: Claude's question is on the screen, but no hook brought it; it is answered in the terminal",
                self.session_label(session_id)
            );
        }
    }

    /// Keeps the last user messages of a session.
    pub(super) fn note_prompts(&self, session_id: &str, entries: &[TranscriptEntry]) {
        let mut all = self.busy.prompts.lock().unwrap();
        let list = all.entry(session_id.into()).or_default();
        for e in entries {
            if let Some(text) = user_text(e) {
                list.push((now_ms(), text));
            }
        }
        let over = list.len().saturating_sub(PROMPTS_KEPT);
        list.drain(..over);
    }

    /// Whether Claude Code recorded `text` as a user message since `since` (ms).
    pub(crate) fn prompt_taken(&self, session_id: &str, text: &str, since: i64) -> bool {
        // Claude Code records a command for the shell without its "!". After a space (a chat's, see
        // chat::claude_chat_text), the "!" is part of the message.
        let body = text
            .strip_prefix('!')
            .unwrap_or_else(|| text.trim_start_matches(crate::js::is_space));
        // The first 24 UTF-16 units, as JavaScript slices.
        let mut head = String::new();
        let mut units = 0;
        for c in no_blanks(body).chars() {
            if units + c.len_utf16() > 24 {
                break;
            }
            units += c.len_utf16();
            head.push(c);
        }
        self.busy
            .prompts
            .lock()
            .unwrap()
            .get(session_id)
            .is_some_and(|l| l.iter().any(|(at, t)| *at >= since && no_blanks(t).contains(&head)))
    }

    /// Whether the session's transcript is followed (it has one).
    pub(crate) async fn follows_transcript(&self, session_id: &str) -> bool {
        match self.reading.get(session_id) {
            Some(c) => self.read_conversation(session_id, &c).await.tail.is_some(),
            None => false,
        }
    }

    /// Reads what was appended to the transcripts now (as the poll every second does). Boxed: reading them may start
    /// typing a /rename (name_after_title), and typing reads them.
    pub(crate) fn read_tails_now(self: &Arc<Self>) -> BoxFuture<'static, ()> {
        let d = self.clone();
        Box::pin(async move { d.poll_tails().await })
    }

    /// Whether the transcript has a kept input that typing had begun on, as the whole message, since typing began: the
    /// same words said earlier are another message.
    pub(crate) async fn typed_before_restart(&self, session_id: &str, item: &QueuedInput) -> bool {
        let followed = match self.reading.get(session_id) {
            Some(c) => self.read_conversation(session_id, &c).await.transcript.clone(),
            None => None,
        };
        let Some(file) = (match followed {
            Some(f) => Some(f),
            None => find_transcript(&self.cfg.claude_dir, session_id).await,
        }) else {
            return false;
        };
        let same = |text: &str| {
            let t = text.replace("<bash-input>", "").replace("</bash-input>", "");
            let t = t.trim_start_matches(crate::js::is_space);
            no_blanks(t.strip_prefix('!').unwrap_or(t))
        };
        let since = item.typing_at.or(item.kept_at).map_or(0, |i| i.0);
        let wanted = same(&item.text);
        user_prompts(file)
            .await
            .iter()
            // A message whose time is not recorded counts (NaN < since is false).
            .any(|(at, text)| at.is_none_or(|a| a >= since) && same(text) == wanted)
    }

    /// How many times the session's transcript says the model was switched for this session only.
    async fn session_switches(&self, session_id: &str) -> i64 {
        match self.reading.get(session_id) {
            Some(c) => self
                .read_conversation(session_id, &c)
                .await
                .meta
                .session_switches
                .unwrap_or(0),
            None => 0,
        }
    }

    // ---- the name from the first message ----

    /// After a read of a transcript (`custom_title` changed or not): a session started from Gasho takes the name Claude
    /// Code has just recorded for it, and one started without a name is named after its first message. Returns whether
    /// the session changed.
    pub(super) async fn after_tail(
        self: &Arc<Self>,
        session_id: &str,
        named: bool,
        custom_title: Option<String>,
        title: Option<String>,
    ) -> bool {
        let mut changed = false;
        if named && self.follow_name(session_id, custom_title.as_deref()).await {
            changed = true;
        }
        if self
            .name_after_title(session_id, custom_title.is_some(), title.as_deref())
            .await
        {
            changed = true;
        }
        changed
    }

    /// A session started from Gasho takes the name Claude Code has just recorded for it (`custom-title`): the one asked
    /// for with /rename, or another when a live session on this machine holds that name already, or one given in the
    /// session's own terminal. Not while a /rename asked for from Gasho still waits: the newer name would be undone
    /// until it is sent. A name from the first message still waiting gives way instead: it is not sent. Only names
    /// recorded while the transcript is followed count, never older ones (a fork's copy may hold its source's).
    async fn follow_name(&self, session_id: &str, recorded: Option<&str>) -> bool {
        let Some(recorded) = recorded.filter(|r| !r.is_empty()) else {
            return false;
        };
        let Ok(name) = session_name(recorded) else {
            return false;
        };
        {
            let mut mg = self.managed();
            if !mg.has(session_id) || mg.waiting(session_id).iter().any(|i| is_rename(&i.text) && !i.auto) {
                return false;
            }
            let dropped = mg.drop_where(session_id, |i| i.auto && is_rename(&i.text));
            let named = mg.named(session_id);
            let renamed = mg.set_name(session_id, &name);
            if dropped == 0 && !named && !renamed {
                return false;
            }
            if renamed {
                log!(
                    "{session_id} is now named \"{}\" (recorded by Claude Code)",
                    crate::util::aside(&name)
                );
            }
        }
        self.save_managed().await;
        true
    }

    /// A session started from Gasho without a name is named after its first message, with the title Claude Code gives
    /// the conversation from it (`ai-title`, recorded once, soon after the first message): in Gasho at once, and in
    /// Claude Code with /rename (also its Remote Control name, so the name in the official apps), sent like an input
    /// once the session is idle, but never over text in the prompt box. Done once Claude Code records a name
    /// (follow_name), so only once, and not when it was named otherwise first; a /rename lost with a restart of
    /// gasho-daemon is sent again.
    async fn name_after_title(self: &Arc<Self>, session_id: &str, has_custom_title: bool, title: Option<&str>) -> bool {
        let Some(title) = title.filter(|t| !t.is_empty()) else {
            return false;
        };
        let auto = self
            .managed()
            .get(session_id)
            .is_some_and(|m| m.auto_name && m.hibernated.is_none());
        if !auto {
            return false;
        }
        if has_custom_title {
            // Named in Claude Code already (seen when the transcript is read anew, as after a restart of gasho-daemon).
            let named = self.managed().named(session_id);
            if named {
                self.save_managed().await;
            }
            return false;
        }
        // Sent, or waiting to be.
        if self.busy.title_sent.lock().unwrap().contains(session_id)
            || self.managed().waiting(session_id).iter().any(|i| i.auto)
        {
            return false;
        }
        let Some(name) = title_name(title) else {
            return false;
        };
        let renamed = {
            let mut mg = self.managed();
            let renamed = mg.set_name(session_id, &name);
            mg.enqueue(
                session_id,
                QueuedInput {
                    text: rename_command(&name),
                    auto: true,
                    ..QueuedInput::default()
                },
            );
            renamed
        };
        if renamed {
            log!(
                "{session_id} is named \"{}\" after its first message",
                crate::util::aside(&name)
            );
            self.save_managed().await;
        }
        // Usually still busy with the first message: then a refresh once it is done sends the /rename.
        let d = self.clone();
        let id = session_id.to_string();
        tokio::spawn(async move {
            if let Err(e) = d.flush_input(&id).await {
                log!("could not send /rename to {id} yet {e}");
            }
        });
        renamed
    }

    // ---- switching with an input ----

    /// The switches asked for with an input, as the session needs them: compared with its state first, so what an
    /// earlier try switched is not switched again.
    pub(crate) fn switches_needed(&self, session_id: &str, item: &QueuedInput) -> Needed {
        let info: Option<SessionInfo> = self.state.lock().unwrap().tracked.get(session_id).cloned();
        let model = parse_word::<SessionModel>(item.model.as_deref())
            .filter(|m| crate::model_catalog::is_value(m))
            .filter(|m| {
                let models = self.state.lock().unwrap().models.clone();
                let catalog = self.catalog_of_session(session_id);
                !same_model(
                    models.as_ref(),
                    catalog.as_deref(),
                    info.as_ref().and_then(|i| i.model.as_deref()),
                    m,
                )
            });
        let effort = parse_word::<EffortLevel>(item.effort.as_deref())
            .filter(|e| *e != EffortLevel::Unrecognized)
            .filter(|e| Some(*e) != info.as_ref().and_then(|i| i.effort));
        let ultracode = item
            .ultracode
            .filter(|u| Some(*u) != info.as_ref().and_then(|i| i.ultracode));
        let fast = item.fast.filter(|f| Some(*f) != info.as_ref().and_then(|i| i.fast));
        Needed {
            model,
            effort,
            ultracode,
            fast,
        }
    }

    /// Waits until the screen satisfies `done` (polling every 200 ms, up to `ms`), as waitForScreen does.
    async fn wait_picker(&self, terminal: &str, done: impl Fn(&Screen) -> bool, ms: Duration) -> Option<Screen> {
        self.wait_screen(terminal, done, ms, Duration::from_millis(200)).await
    }

    /// Moves the /model picker's cursor by `steps` rows (down when more than 0).
    async fn move_cursor(&self, terminal: &str, steps: i64) -> Result<(), String> {
        if steps == 0 {
            return Ok(());
        }
        let key = if steps > 0 { "Down" } else { "Up" };
        let keys = vec![key; steps.unsigned_abs() as usize];
        self.l().terminals.keys(terminal, &keys).await
    }

    /// Switches the model and/or the effort level for this session only, through Claude Code's /model picker: the
    /// cursor is moved to the model (it starts on the current one), ←/→ step the effort level, and "s" applies both to
    /// this session only. Enter would save them as the default for every new session, so Enter is never pressed on a
    /// model: only on "More models", to open the other models of the account's list (4rtofl/Gasho.Epic#1159), which are
    /// found by the list's names. What could not be switched goes into `out`.
    pub(crate) async fn switch_model(
        self: &Arc<Self>,
        terminal: &str,
        session_id: &str,
        model: Option<SessionModel>,
        effort: Option<EffortLevel>,
        out: &mut InputOutcome,
    ) -> Result<(), SwitchError> {
        let what = match (&model, effort) {
            (Some(_), Some(_)) => "いまのモデルと Effort",
            (Some(_), None) => "いまのモデル",
            _ => "いまの Effort",
        };
        // Nothing is switched: the session keeps its model and effort level.
        let kept = |out: &mut InputOutcome, why: &str| {
            out.warnings.push(format!("{why}{what}のまま送ります。"));
            if model.is_some() {
                out.unapplied.push(SwitchField::Model);
            }
            if effort.is_some() {
                out.unapplied.push(SwitchField::Effort);
            }
        };
        let t = &self.l().terminals;
        let switches_before = self.session_switches(session_id).await;
        let typed = self.type_input(terminal, "/model", false, false, None).await?;
        if typed == TypeResult::Unsure {
            return Err(SwitchError::EnterNotTaken("/model"));
        }
        if typed == TypeResult::NotTyped {
            kept(out, "モデルの選択画面を開けませんでした。");
            return Ok(());
        }
        macro_rules! give_up {
            ($why:expr) => {{
                self.close_picker(terminal).await?;
                kept(out, AsRef::<str>::as_ref(&$why));
                return Ok(());
            }};
        }
        let Some(opened) = self
            .wait_picker(
                terminal,
                |s| !model_picker_options(&s.plain).is_empty(),
                Duration::from_secs(3),
            )
            .await
        else {
            give_up!("モデルの選択画面を開けませんでした。");
        };
        // An API connection's picker names its own model for every one of Claude's.
        if !self.runs_on_api(session_id) {
            self.remember_models(&opened.plain).await;
        }
        let mut options = model_picker_options(&opened.plain);
        let mut more = more_models(&opened.plain);
        let cursor_at = options.iter().position(|o| o.cursor);
        let mut target = cursor_at;
        if let Some(m) = &model {
            let catalog = self.catalog_of_session(session_id);
            let catalog = catalog.as_deref();
            let name = model_name(self.state.lock().unwrap().models.as_ref(), catalog, m);
            // The row the cursor is on.
            let mut from = match more.as_ref().filter(|x| x.cursor) {
                Some(x) => x.after,
                None => row_of(cursor_at.unwrap_or(0), more.as_ref()),
            };
            let mut found = picker_option(&options, m, catalog);
            // Another of the account's models, not shown: among those "More models" opens.
            let listed = alias(m).is_none() && catalog.is_some_and(|c| c.iter().any(|x| x.value == m.as_str()));
            if found.is_none()
                && listed
                && let Some(after) = more.as_ref().filter(|x| !x.open).map(|x| x.after)
            {
                self.move_cursor(terminal, after as i64 - from as i64).await?;
                if self
                    .wait_picker(
                        terminal,
                        |s| more_models(&s.plain).is_some_and(|x| x.cursor && !x.open),
                        Duration::from_secs(3),
                    )
                    .await
                    .is_none()
                {
                    give_up!("モデルを選べませんでした。");
                }
                // On "More models", Enter only opens it.
                t.keys(terminal, &["Enter"]).await?;
                let Some(open) = self
                    .wait_picker(
                        terminal,
                        |s| {
                            more_models(&s.plain).is_some_and(|x| x.open)
                                && model_picker_options(&s.plain).len() > after
                        },
                        Duration::from_secs(3),
                    )
                    .await
                else {
                    give_up!("ほかのモデルの一覧を開けませんでした。");
                };
                options = model_picker_options(&open.plain);
                more = more_models(&open.plain);
                from = after;
                found = picker_option(&options, m, catalog);
            }
            let Some(to) = found else {
                give_up!(format!("{name} はこのセッションでは選べません。"));
            };
            target = Some(to);
            self.move_cursor(terminal, row_of(to, more.as_ref()) as i64 - from as i64)
                .await?;
            if self
                .wait_picker(
                    terminal,
                    |s| model_picker_options(&s.plain).get(to).is_some_and(|o| o.cursor),
                    Duration::from_secs(3),
                )
                .await
                .is_none()
            {
                give_up!("モデルを選べませんでした。");
            }
        } else if !cursor_at.is_some_and(|c| options[c].current) {
            // Effort only: "s" applies the model under the cursor too, so it must be the one the session uses (✔).
            give_up!("選択画面で、いまのモデルが見つかりませんでした。");
        }
        // The effort level the picker must show when "s" is pressed (None: the picker shows none).
        let mut level = None;
        if let Some(e) = effort {
            let (outcome, shown) = self.step_effort(terminal, e).await?;
            level = shown;
            if outcome != Stepped::Set {
                let why = format!(
                    "Effort を {} にできませんでした{}。",
                    effort_name(e),
                    if outcome == Stepped::Unsupported {
                        "（このモデルでは選べません）"
                    } else {
                        ""
                    }
                );
                if outcome == Stepped::Lost || model.is_none() {
                    give_up!(why);
                }
                // The level is as it was; the model is still switched.
                out.warnings.push(format!("{why}モデルだけ切り替えます。"));
                out.unapplied.push(SwitchField::Effort);
            }
        }
        // Right before "s": the cursor must still be on the row to apply, and the picker must show the level to apply
        // (an arrow key taken late would have changed it).
        let ready = self
            .wait_picker(
                terminal,
                |s| {
                    target.is_some_and(|to| model_picker_options(&s.plain).get(to).is_some_and(|o| o.cursor))
                        && (level.is_none() || picker_effort(&s.plain) == level)
                },
                Duration::from_secs(3),
            )
            .await;
        if ready.is_none() {
            give_up!("モデルを選べませんでした。");
        }
        t.keys(terminal, &["s"]).await?;
        // In a conversation Claude Code has cached, switching asks first, because the whole history is read again. The
        // switch was asked for in Gasho, so the answer is "Yes" (still for this session only). Any other question with
        // the same choices (a hook may ask to confirm) is for the person, and the switch is cancelled. Done when the
        // transcript records a new "… for this session only" (the screen can still show earlier ones); a session whose
        // transcript is not followed yet falls back to the output of the latest /model on the screen.
        let mut note = None;
        let mut answered = false;
        let mut done = false;
        for _ in 0..40 {
            if done {
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
            let Ok(s) = t.screen(terminal).await else { continue };
            if let Some(q) = switch_question(&s.plain) {
                if answered {
                    continue; // answered already; the question is going away
                }
                if !q.about_cache || !q.on_yes {
                    give_up!("Claude Code が切り替えの確認を求めたので、切り替えませんでした。");
                }
                t.keys(terminal, &["Enter"]).await?;
                answered = true;
                note = Some(format!(
                    "{}を切り替えたので、次の返答では会話の履歴を読み直します（時間とトークンが多くかかります）。",
                    if model.is_some() { "モデル" } else { "Effort " }
                ));
                continue;
            }
            if dialog_open(&s.plain) || prompt_box_lines(&s.plain).is_none() {
                continue;
            }
            done = if self.follows_transcript(session_id).await {
                self.read_tails_now().await;
                self.session_switches(session_id).await > switches_before
            } else {
                switched_for_session(&s.plain)
            };
        }
        if !done {
            self.close_picker(terminal).await?;
            out.warnings
                .push("モデルと Effort を切り替えられたか確かめられませんでした。".into());
            return Ok(());
        }
        out.warnings.extend(note);
        Ok(())
    }

    /// Steps the /model picker's effort level to `to` with ←/→, one press at a time, reading the picker after each: a
    /// model may lack some levels, and the picker then skips them. When `to` cannot be reached, the level is put back.
    /// Returns what that came to, and what the picker shows at the end, when known.
    async fn step_effort(&self, terminal: &str, to: EffortLevel) -> Result<(Stepped, Option<EffortLevel>), String> {
        let at = |e: EffortLevel| EFFORT_LEVELS.iter().position(|x| *x == e).unwrap_or(0) as i64;
        let walk = |from: EffortLevel, goal: EffortLevel| async move {
            let mut now = from;
            for _ in 0..EFFORT_LEVELS.len() {
                if now == goal {
                    break;
                }
                let key = if at(goal) > at(now) { "Right" } else { "Left" };
                self.l().terminals.keys(terminal, &[key]).await?;
                let moved = self
                    .wait_picker(
                        terminal,
                        |s| picker_effort(&s.plain).is_some_and(|e| e != now),
                        Duration::from_millis(1500),
                    )
                    .await;
                // It did not move: the last level in that direction.
                let Some(next) = moved.and_then(|s| picker_effort(&s.plain)) else {
                    break;
                };
                let passed = (at(next) - at(goal)) * (at(now) - at(goal)) < 0;
                now = next;
                if passed {
                    break; // the model skips `goal`
                }
            }
            Ok::<EffortLevel, String>(now)
        };
        let first = self.wait_picker(terminal, |_| true, Duration::from_secs(3)).await;
        let Some(before) = first.and_then(|s| picker_effort(&s.plain)) else {
            return Ok((Stepped::Unread, None));
        };
        let reached = walk(before, to).await?;
        if reached == to {
            return Ok((Stepped::Set, Some(to)));
        }
        if reached == before {
            return Ok((Stepped::Unsupported, Some(before)));
        }
        let back = walk(reached, before).await?;
        Ok(if back == before {
            (Stepped::Unsupported, Some(before))
        } else {
            (Stepped::Lost, None)
        })
    }

    /// Turns ultracode on or off for this session only (`/effort ultracode on|off`; the effort level stays).
    pub(crate) async fn set_ultracode(
        &self,
        terminal: &str,
        on: bool,
        out: &mut InputOutcome,
    ) -> Result<(), SwitchError> {
        let failed = |out: &mut InputOutcome| {
            out.warnings.push(format!(
                "Ultracode を{}にできませんでした。",
                if on { "オン" } else { "オフ" }
            ));
            out.unapplied.push(SwitchField::Ultracode);
        };
        let command = if on {
            "/effort ultracode on"
        } else {
            "/effort ultracode off"
        };
        match self.type_input(terminal, command, false, false, None).await? {
            TypeResult::Unsure => return Err(SwitchError::EnterNotTaken("/effort ultracode")),
            TypeResult::NotTyped => {
                failed(out);
                return Ok(());
            }
            TypeResult::Sent => {}
        }
        // The mark in the rule above the prompt box must show the new state twice in a row: a frame being redrawn can
        // lack the rule's label for a moment.
        let seen = Mutex::new(0);
        let done = self
            .wait_picker(
                terminal,
                |s| {
                    let mut n = seen.lock().unwrap();
                    *n = if prompt_rule_ultracode(&s.plain) == Some(on) {
                        *n + 1
                    } else {
                        0
                    };
                    *n >= 2
                },
                Duration::from_secs(3),
            )
            .await;
        if done.is_none() {
            failed(out);
        }
        Ok(())
    }

    /// The name of the model the session uses once `switched` (the model just switched to, if any) is applied, when that
    /// model has no fast mode; None otherwise, and when it is not known. The account's list of Claude Code's models
    /// says which have it (supportsFastMode; 4rtofl/Gasho.Epic#1159), and is then the second of the answer; without it,
    /// Sonnet and Haiku have none.
    fn model_without_fast(&self, session_id: &str, switched: Option<&SessionModel>) -> Option<(String, bool)> {
        let (models, current) = {
            let s = self.state.lock().unwrap();
            (
                s.models.clone(),
                s.tracked.get(session_id).and_then(|i| i.model.clone()),
            )
        };
        let catalog = self.catalog_of_session(session_id);
        let name = match switched {
            Some(m) if m.as_str() == "default" => models
                .as_ref()
                .and_then(|x| x.options.iter().find(|o| o.id.as_str() == "default"))
                .map(|o| o.name.clone()),
            Some(m) => Some(model_name(models.as_ref(), catalog.as_deref(), m)),
            None => current,
        }?;
        let listed = catalog
            .as_deref()
            .and_then(|c| match switched.filter(|m| alias(m).is_none()) {
                Some(m) => c.iter().find(|x| x.value == m.as_str()),
                None => {
                    let base = crate::transcript::base_model(&name).trim().to_lowercase();
                    c.iter().find(|x| x.display_name.to_lowercase() == base)
                }
            });
        match listed {
            Some(x) => (x.fast != Some(true)).then_some((name, true)),
            None => without_fast(&name).then_some((name, false)),
        }
    }

    /// What the transcript says of /fast: how many of its outputs were read, the state the latest one says, and Claude
    /// Code's reason when the latest did not switch it.
    async fn fast_record(&self, session_id: &str) -> (i64, Option<bool>, Option<String>) {
        match self.reading.get(session_id) {
            Some(c) => {
                let c = self.read_conversation(session_id, &c).await;
                (c.meta.fast_records, c.meta.fast, c.meta.fast_refused.clone())
            }
            None => (0, None, None),
        }
    }

    /// The user's settings of the account the session runs with, where Claude Code saves fast mode.
    fn fast_settings_of(&self, session_id: &str) -> Option<PathBuf> {
        let account = self.claude_account_of(session_id)?;
        Some(self.accounts.claude_settings(&account))
    }

    /// The permission mode that the screen shows under the prompt box twice in a row, once it is one that `wanted` takes:
    /// a frame being redrawn can lack it, or still show the one before.
    async fn mode_on_screen(&self, terminal: &str, wanted: impl Fn(&str) -> bool) -> Option<&'static str> {
        let seen = Mutex::new(None);
        let shown = self
            .wait_picker(
                terminal,
                |s| {
                    let now = mode_shown(&s.plain).filter(|m| wanted(m));
                    now.is_some() && std::mem::replace(&mut *seen.lock().unwrap(), now) == now
                },
                Duration::from_secs(3),
            )
            .await?;
        mode_shown(&shown.plain)
    }

    /// Puts the session in plan mode (`/plan`), or back in the mode it was in before (Shift+Tab, which goes round the
    /// modes: no command names one). It is left in no other: one that asks the person about less than the mode before
    /// would be a permission they did not give.
    pub(crate) async fn set_plan(
        self: &Arc<Self>,
        terminal: &str,
        session_id: &str,
        on: bool,
        out: &mut InputOutcome,
    ) -> Result<(), SwitchError> {
        let failed = |out: &mut InputOutcome, why: &str| {
            let what = if on { "オン" } else { "オフ" };
            out.warnings.push(format!("Plan を{what}にできませんでした。{why}"));
            out.unapplied.push(SwitchField::Plan);
        };
        let Some(mode) = self.mode_on_screen(terminal, |_| true).await else {
            failed(out, "Claude Code の画面から、許可のモードを読めませんでした。");
            return Ok(());
        };
        if on == (mode == PLAN) {
            self.note_plan(session_id, mode, None);
            return Ok(());
        }
        if on {
            // Kept first: the /plan may be taken after Gasho stopped waiting for it.
            if let Some(m) = self.managed().get_mut(session_id) {
                m.before_plan = Some(mode.into());
            }
            self.save_managed().await;
            if self.type_plan(terminal).await? {
                self.note_plan(session_id, PLAN, None);
            } else {
                self.note_plan(session_id, mode, None);
                failed(out, "/plan を打っても、許可のモードが変わりませんでした。");
            }
            return Ok(());
        }
        // Not known of one that was in plan mode already when Gasho first heard of its mode: the one that asks.
        let back = self
            .managed()
            .get(session_id)
            .and_then(|m| m.before_plan.clone())
            .unwrap_or_else(|| "manual".into());
        let mut at = Some(mode);
        let mut why = "前のモードに戻れなかったため、Plan のままにしています。";
        for _ in 0..MODES_ROUND {
            if let Err(e) = self.l().terminals.keys(terminal, &["Shift Tab"]).await {
                log!("{session_id}: could not press Shift+Tab {e}");
                why = "この端末は、更新する前の gasho-daemon が用意したもので、Shift+Tab を送れません。セッションが休止して再開したあとは、切り替えられます。";
                break;
            }
            let before = at;
            at = self.mode_on_screen(terminal, |m| Some(m) != before).await;
            if at == Some(back.as_str()) {
                self.note_plan(session_id, &back, None);
                return Ok(());
            }
            if at.is_none_or(|m| m == PLAN) {
                break;
            }
        }
        if at == Some(PLAN) || self.type_plan(terminal).await? {
            self.note_plan(session_id, PLAN, None);
        } else {
            why = "前のモードに戻れませんでした。ターミナルで、許可のモードを確かめてください。";
        }
        failed(out, why);
        Ok(())
    }

    /// Types /plan, which leaves a session in plan mode as it is. Whether it is in plan mode then.
    async fn type_plan(&self, terminal: &str) -> Result<bool, SwitchError> {
        match self.type_input(terminal, "/plan", false, false, None).await? {
            TypeResult::Unsure => Err(SwitchError::EnterNotTaken("/plan")),
            TypeResult::NotTyped => Ok(false),
            TypeResult::Sent => Ok(self.mode_on_screen(terminal, |m| m == PLAN).await.is_some()),
        }
    }

    /// Turns fast mode on or off for this session only (`/fast on|off`). Not typed when the model has no fast mode
    /// (`switched`: the model the input switched to). Done when the transcript records what /fast printed ("Fast mode
    /// ON"; Claude Code's reason when it refused, which the warning quotes), or, for a session whose transcript is not
    /// followed yet, when the screen shows the `↯` (or no longer does) twice in a row. `fastMode` in the account's
    /// settings is put back as it was before (see fast_setting.rs). Turning it on leaves auto mode, which the warning
    /// tells.
    pub(crate) async fn set_fast(
        self: &Arc<Self>,
        terminal: &str,
        session_id: &str,
        on: bool,
        switched: Option<SessionModel>,
        out: &mut InputOutcome,
    ) -> Result<(), SwitchError> {
        let what = if on { "オン" } else { "オフ" };
        let failed = |out: &mut InputOutcome, why: Option<&str>| {
            out.warnings.push(match why {
                Some(w) => format!("Fast を{what}にできませんでした。Claude Code：{w}"),
                None => format!("Fast を{what}にできませんでした。"),
            });
            out.unapplied.push(SwitchField::Fast);
        };
        if on && let Some((name, listed)) = self.model_without_fast(session_id, switched.as_ref()) {
            out.warnings.push(if listed {
                format!("{name} には Fast が無いので、Fast をオンにしませんでした。")
            } else {
                format!(
                    "{name} には Fast が無いので、Fast をオンにしませんでした（Fast は Fable 5.2・Opus 5.5・Opus 5 で使えます）。"
                )
            });
            out.unapplied.push(SwitchField::Fast);
            return Ok(());
        }
        let t = &self.l().terminals;
        let settings = self.fast_settings_of(session_id);
        let remembered = settings.as_deref().map(crate::fast_setting::remember);
        if let Some(Err(e)) = &remembered {
            log!("{session_id}: cannot read fastMode before /fast {e}");
        }
        let mode_before = t
            .screen(terminal)
            .await
            .ok()
            .and_then(|s| permission_mode_shown(&s.plain));
        let followed = self.follows_transcript(session_id).await;
        let (records_before, _, _) = self.fast_record(session_id).await;
        let command = if on { "/fast on" } else { "/fast off" };
        let typed = self.type_input(terminal, command, false, false, None).await;
        // Whatever came of it, the default Claude Code saved is put back.
        if let (Some(file), Some(Ok(before))) = (settings, remembered) {
            self.put_back_fast_setting(session_id, file, before);
        }
        match typed? {
            TypeResult::Unsure => return Err(SwitchError::EnterNotTaken("/fast")),
            TypeResult::NotTyped => {
                failed(out, None);
                return Ok(());
            }
            TypeResult::Sent => {}
        }
        let mut answered = false;
        let mut seen = 0;
        let mut outcome: Option<Result<bool, Option<String>>> = None;
        let step = Duration::from_millis(200);
        for _ in 0..(FAST_WAIT.as_millis() / step.as_millis()) {
            tokio::time::sleep(step).await;
            let Ok(s) = t.screen(terminal).await else { continue };
            // Like a model switch, a change of fast mode reads the whole history again: Claude Code may ask first.
            if let Some(q) = switch_question(&s.plain) {
                if answered {
                    continue;
                }
                if !q.about_cache || !q.on_yes {
                    t.keys(terminal, &["Esc"]).await?;
                    out.warnings
                        .push("Claude Code が切り替えの確認を求めたので、Fast を切り替えませんでした。".into());
                    out.unapplied.push(SwitchField::Fast);
                    return Ok(());
                }
                t.keys(terminal, &["Enter"]).await?;
                answered = true;
                continue;
            }
            if dialog_open(&s.plain) || prompt_box_lines(&s.plain).is_none() {
                continue;
            }
            if followed {
                self.read_tails_now().await;
                let (records, state, refused) = self.fast_record(session_id).await;
                if records > records_before {
                    outcome = Some(match refused {
                        Some(why) => Err(Some(why)),
                        None => state.ok_or(None),
                    });
                    break;
                }
            } else {
                seen = if prompt_fast(&s.plain) == on { seen + 1 } else { 0 };
                if seen >= 2 {
                    outcome = Some(Ok(on));
                    break;
                }
            }
        }
        match outcome {
            Some(Ok(now)) if now == on => {}
            Some(Err(Some(why))) => {
                failed(out, Some(&why));
                return Ok(());
            }
            _ => {
                failed(out, None);
                return Ok(());
            }
        }
        let changed = {
            let mut s = self.state.lock().unwrap();
            s.tracked
                .get_mut(session_id)
                .is_some_and(|i| i.fast.replace(on) != Some(on))
        };
        if changed {
            self.emit_sessions();
        }
        if answered {
            out.warnings.push(
                "Fast を切り替えたので、次の返答では会話の履歴を読み直します（時間とトークンが多くかかります）。"
                    .into(),
            );
        }
        if on && mode_before == Some("auto") {
            let left = self
                .wait_picker(
                    terminal,
                    |s| prompt_box_lines(&s.plain).is_some() && permission_mode_shown(&s.plain) != Some("auto"),
                    Duration::from_secs(1),
                )
                .await;
            if left.is_some() {
                out.warnings.push(AUTO_LEFT.into());
            }
        }
        Ok(())
    }

    /// Puts `fastMode` in `file` back as it was before /fast, now and again a little later: Claude Code saves it as it
    /// switches, and may write the file after it has printed what it did.
    fn put_back_fast_setting(&self, session_id: &str, file: PathBuf, before: crate::fast_setting::Remembered) {
        let label = session_id.to_string();
        tokio::spawn(async move {
            for wait in [500, 1500, 3000] {
                tokio::time::sleep(Duration::from_millis(wait)).await;
                match crate::fast_setting::put_back(&file, &before) {
                    Ok(true) => log!(
                        "{label}: put fastMode in {} back as it was before /fast",
                        file.display()
                    ),
                    Ok(false) => {}
                    Err(e) => {
                        log!("{label}: cannot put fastMode back {e}");
                        return;
                    }
                }
            }
        });
    }

    // ---- the messages of the Gasho server ----

    /// The Gasho server's requests that are #15's: stopping Claude and its background work, and answering a permission
    /// or a question. Others are given back.
    pub(crate) fn on_busy_message(self: &Arc<Self>, m: HubToDaemon) -> Option<HubToDaemon> {
        use HubToDaemon as H;
        let d = self.clone();
        let (request_id, work): (String, BoxFuture<'static, gasho_protocol::CommandResult>) = match m {
            H::SessionInterrupt { request_id, session_id } => {
                (request_id, Box::pin(async move { d.interrupt(&session_id).await }))
            }
            H::SessionStopTask {
                request_id,
                session_id,
                task_id,
            } => (
                request_id,
                Box::pin(async move { d.stop_tasks(&session_id, task_id.as_deref(), None).await }),
            ),
            H::PermissionAnswer {
                request_id,
                session_id,
                permission_id,
                decision,
                answers,
                mode,
                message,
            } => {
                let id = request_id.clone();
                (
                    request_id,
                    Box::pin(async move {
                        // Not once it is told: what it says to that may come first.
                        let at = now_ms();
                        let r = d
                            .answer_permission(&id, &session_id, &permission_id, decision, answers, mode, message)
                            .await;
                        if r.ok && decision == PermissionDecision::Deny {
                            d.reroutes.refused(&session_id, at);
                        }
                        r
                    }),
                )
            }
            other => return Some(other),
        };
        let d = self.clone();
        tokio::spawn(async move {
            let result = work.await;
            d.hub
                .send(gasho_protocol::DaemonToHub::CommandResult { request_id, result });
        });
        None
    }
}

/// A CommandResult that went through, with a warning.
pub(super) fn warned(warning: String) -> gasho_protocol::CommandResult {
    gasho_protocol::CommandResult {
        warning: Some(warning),
        ..result(true)
    }
}

/// A CommandResult that failed.
pub(super) fn failed(e: &str) -> gasho_protocol::CommandResult {
    error(e)
}

#[cfg(test)]
mod tests;
