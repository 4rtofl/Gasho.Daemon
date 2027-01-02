// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Sessions that Gasho starts itself (managed.ts): `claude --remote-control` running in a terminal of its own
// (terminal.rs; zellij for those that gasho-daemon 0.10 and before started). Gasho types into these (paste + Enter);
// the official apps can still use them. They are kept in managed.json in the state folder, in the form the
// TypeScript gasho-daemon reads and writes, with their waiting inputs, so that a restart of either keeps them.
// What this version does not use of a record yet (hibernation, forks, …) is kept as it was read.
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use gasho_protocol::{Int, SessionParent};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use unicode_normalization::UnicodeNormalization;

use crate::log;
use crate::mcp::StartOptions;
use crate::orchestration::Switched;
use crate::orchestration::access::Subtask;
use crate::util::{js_len, json_error, now_ms};

/// At most this many earlier ids are kept for a session (see `ManagedSession::previous_ids`).
pub const MAX_PREVIOUS_IDS: usize = 20;

/// Names of sessions started from Gasho: at most this many characters (as JavaScript counts them).
pub const MAX_SESSION_NAME: usize = 60;

fn is_false(b: &bool) -> bool {
    !*b
}

/// An input waiting to be typed, and what to switch first (for this session only); QueuedInput of managed.ts.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueuedInput {
    /// The request that asked for it, so its outcome goes back to that request only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub text: String,
    /// The model, effort level, ultracode and fast mode to switch to first (#15 switches them; kept as they were
    /// asked).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ultracode: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fast: Option<bool>,
    /// 「回答を簡略化」 from this input on (session.input's `simplify`): the session's own takes it when it is typed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub simplify: Option<bool>,
    /// The Gassho mode from this input on (session.input's `gasshoMode`), likewise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gassho_mode: Option<bool>,
    /// Plan mode to switch to first, or to leave.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<bool>,
    /// The session, started without them, is given the orchestration tools first (4rtofl/Gasho.Daemon#585).
    #[serde(default, skip_serializing_if = "is_false")]
    pub orchestration: bool,
    /// Typed while Claude works, too (#15): a text, with files or not (#96), but no switch and no command.
    #[serde(default, skip_serializing_if = "is_false")]
    pub while_busy: bool,
    /// Enter was pressed while Claude worked: the session being busy since says nothing about it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub entered_while_busy: bool,
    /// Enter was pressed for this text (at `entered_at`), but the prompt box still held it when Gasho stopped waiting.
    /// The text is never typed again (that could send it twice).
    #[serde(default, skip_serializing_if = "is_false")]
    pub entered: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entered_at: Option<Int>,
    /// The session was seen busy since Enter was pressed: Claude Code took it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub seen_busy: bool,
    /// Sent by gasho-daemon on its own, not asked for by anyone: it never empties a prompt box that holds text, and
    /// does not count as an input waiting.
    #[serde(default, skip_serializing_if = "is_false")]
    pub auto: bool,
    /// An automation's text, or one from the control socket (InputFrom): sent only while the prompt box takes it as a
    /// message.
    #[serde(default, skip_serializing_if = "is_false")]
    pub as_message: bool,
    /// Sent to a hibernated session, which has come back since (when, in ms): if its Claude Code ends before this is
    /// typed, the session is hibernated again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept_at: Option<Int>,
    /// When it was put on the queue (ms), and so first saved: one that a session that runs had waiting (`inputs` of its
    /// record) is dropped, not typed, when it is read back after INPUT_EXPIRY_MS. A version that does not know that
    /// field (1.9 or before) keeps it without reading it, so going back to one and up again would otherwise type
    /// inputs left days before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_at: Option<Int>,
    /// When typing this input began (ms), saved before the first key: only such an input may have been typed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub typing_at: Option<Int>,
    /// It may have been typed without Gasho knowing (see `typing_at`): the transcript tells (#15), once Claude is not
    /// working. An Enter pressed while Claude works puts the text in Claude Code's own queue, and the transcript has it
    /// only once Claude takes it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub recheck: bool,
}

/// A session Gasho started (ManagedSession of managed.ts).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedSession {
    pub session_id: String,
    /// The session's terminal, by name (gasho-<name>-xxxx; see terminal.rs). Saved as `terminal`, or as
    /// `zellijSession` for a session in zellij (see `zellij`).
    #[serde(skip)]
    pub terminal: String,
    /// The terminal is a zellij session: gasho-daemon 0.10 and before started it.
    #[serde(skip)]
    pub zellij: bool,
    /// Claude Code's PID.
    pub pid: Int,
    pub cwd: String,
    pub name: String,
    pub launched_at: Int,
    /// Started with `gasho-daemon session launch` from another session's Claude Code: that session, with the id it
    /// had then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launched_by: Option<SessionParent>,
    /// A fork: the session it was forked from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fork_of: Option<String>,
    /// Started with `--chrome` (Claude in Chrome).
    #[serde(default, skip_serializing_if = "is_false")]
    pub chrome: bool,
    /// Started without a name: it is to be named after its first message (#15).
    #[serde(default, skip_serializing_if = "is_false")]
    pub auto_name: bool,
    /// The profile it was started with (SessionProfile: "chat"), as it is saved; see chat.rs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// Its Claude Code, a chat, was started with Read for the files attached to it (chat::claude_chat_args). One
    /// started before files could be attached cannot open them until it is started again.
    #[serde(default, skip_serializing_if = "is_false")]
    pub reads_attachments: bool,
    /// Its Claude Code was started with the hook that tells Claude something with a message (session_args::prompt_hooks):
    /// one started by an older gasho-daemon is told nothing until it is started again.
    #[serde(default, skip_serializing_if = "is_false")]
    pub prompt_hook: bool,
    /// 「回答を簡略化」 is on (g2/simplify.rs): kept while it hibernates; a fork starts without it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub simplify: bool,
    /// It is in the Gassho mode (gassho_mode.rs): kept while it hibernates, and a fork is in it too.
    #[serde(default, skip_serializing_if = "is_false")]
    pub gassho_mode: bool,
    /// The account of Claude Code it was started with (accounts.rs: "home" or a UUID). It wakes, and its forks start,
    /// with that one while sessions pick their accounts (Daemon::claude_account_of). Absent from a session started
    /// before gasho-daemon kept it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// The person trusted its folder with the account it had before `account`, which is the same one: Claude Code's
    /// question about it is answered as the session next comes back (Daemon::trusted_before).
    #[serde(default, skip_serializing_if = "is_false")]
    pub trusted: bool,
    /// The ids the session had before, oldest first: /clear (and /resume) make Claude Code go on in the same process
    /// under a new id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_ids: Option<Vec<String>>,
    /// Earlier ids that another session has taken over by opening that conversation again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub released_ids: Option<Vec<String>>,
    /// The session is hibernated: its Claude Code and terminal have ended (`pid` and `terminal` are those it had), and
    /// `claude --resume` brings it back when it is used (hibernate.rs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hibernated: Option<Hibernated>,
    /// What it has just come back from, saved with the inputs waiting for it while one kept for it is still to be
    /// typed. After a restart of gasho-daemon they are typed then; if its Claude Code has ended meanwhile, it is
    /// hibernated again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub woken_from: Option<Hibernated>,
    /// Started without the screen tools (`gasho-daemon session launch --no-screen`): it is never given them, also
    /// when it is woken, opened again or forked (mcp::Tools::no_screen).
    #[serde(default, skip_serializing_if = "is_false")]
    pub no_screen: bool,
    /// Started with the tables of a reply (session.launch's `tables`, `gasho-daemon session launch --tables`, or
    /// launched from a session that has them; 4rtofl/Gasho.Daemon#343): kept when it is woken, opened again or forked
    /// (mcp::Tools::table).
    #[serde(default, skip_serializing_if = "is_false")]
    pub tables: bool,
    /// Started with the interactive cards of a reply (session.launch's `g2rusl`): kept as the tables are
    /// (mcp::Tools::g2rusl).
    #[serde(default, skip_serializing_if = "is_false")]
    pub g2rusl: bool,
    /// Started with the browser tools (session.launch's `browser`; 4rtofl/Gasho.Daemon#430): kept when it is woken,
    /// opened again or forked (mcp::Tools::browser).
    #[serde(default, skip_serializing_if = "is_false")]
    pub browser: bool,
    /// Started with the tool for the HTML in a reply (session.launch's `html`; 4rtofl/Gasho.Daemon#521): kept as the
    /// browser tools are (mcp::Tools::html).
    #[serde(default, skip_serializing_if = "is_false")]
    pub html: bool,
    /// Started with the orchestration tools (session.launch's `orchestration`; 4rtofl/Gasho.Daemon#500), or given them
    /// since with an input: kept as `tables` is (mcp::Tools::orchestration).
    #[serde(default, skip_serializing_if = "is_false")]
    pub orchestration: bool,
    /// How the person has switched them since; a fork has them so too.
    #[serde(default, skip_serializing_if = "Switched::is_default")]
    pub switched: Switched,
    /// The permission mode it was in before plan mode, by the name `--permission-mode` takes, while it is in plan mode
    /// and Gasho saw the one before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_plan: Option<String>,
    /// Started by orchestration_delegate: what it is kept to, also when it is woken or forked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtask: Option<Subtask>,
    /// Started by an automation when it ran (a Reaction; daemon/automations.rs): its id (SessionInfo.reactionId). It
    /// stays when the session hibernates and comes back, and across /clear; a fork, and a session this one starts with
    /// `gasho-daemon session launch`, have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reaction_id: Option<String>,
    /// What this version does not read (forkedAt, effort, scheduledAt, …), kept as it was.
    #[serde(flatten)]
    pub rest: Map<String, Value>,
}

/// A hibernated session: what it goes on with once it is brought back (Hibernated of managed.ts).
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Hibernated {
    #[serde(default)]
    pub at: Int,
    /// The model and effort level it used, as Gasho shows them; `claude --resume` does not keep them (see
    /// hibernate::resume_args).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ultracode: Option<bool>,
    /// Fast mode was on: Gasho's sessions start with it off (fastModePerSessionOptIn), so it is turned on again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fast: Option<bool>,
    /// The permission mode it was in: after /clear, `claude --resume` would not go back to it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<String>,
    /// Nothing was said in it: Claude Code has no conversation to resume, and is started anew under the same id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unused: Option<bool>,
    /// Renamed while hibernated: Claude Code is told with /rename once it runs again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub renamed: Option<bool>,
    /// Why it could not be brought back the last time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_error: Option<String>,
    /// The id of Claude's question it was left with, once that was answered from Gasho while it slept (#15).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered_question: Option<String>,
    /// The terminal it is being brought back in, saved before that terminal starts: a restart of gasho-daemon
    /// meanwhile takes that terminal over instead of starting a second Claude Code on the conversation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resuming_in: Option<String>,
    /// What this version does not read, kept as it was (and, only while it is read, the inputs saved with it).
    #[serde(flatten)]
    pub rest: Map<String, Value>,
}

impl ManagedSession {
    /// The profile it was started with (see chat::profile_of).
    pub fn profile(&self) -> Option<gasho_protocol::SessionProfile> {
        crate::chat::profile_of(self.profile.as_deref())
    }

    pub fn is_chat(&self) -> bool {
        self.profile().is_some()
    }

    /// When it was forked (`forkedAt`): its transcript starts with a copy of the conversation it was forked from.
    pub fn forked_at(&self) -> Option<i64> {
        self.rest.get("forkedAt").and_then(Int::from_json).map(|i| i.0)
    }

    /// The effort level last known of it (`effort`). After /clear, neither the new transcript nor the screen says it.
    pub fn effort(&self) -> Option<&str> {
        self.rest.get("effort").and_then(Value::as_str)
    }

    pub fn set_effort(&mut self, effort: &str) {
        self.rest.insert("effort".into(), Value::String(effort.into()));
    }

    /// When Claude last scheduled work in this Claude Code (`scheduledAt`: CronCreate, ScheduleWakeup). The work stays
    /// in the process after /clear, while the new transcript does not mention it; it is lost when the process ends.
    pub fn scheduled_at(&self) -> Option<i64> {
        self.rest.get("scheduledAt").and_then(Int::from_json).map(|i| i.0)
    }

    pub fn set_scheduled_at(&mut self, at: Option<i64>) {
        match at {
            Some(at) => self.rest.insert("scheduledAt".into(), Value::from(at)),
            None => self.rest.shift_remove("scheduledAt"),
        };
    }

    /// A session just started.
    pub fn new(session_id: &str, terminal: &str, pid: i64, cwd: &str, name: &str) -> ManagedSession {
        ManagedSession {
            session_id: session_id.into(),
            terminal: terminal.into(),
            zellij: false,
            pid: Int(pid),
            cwd: cwd.into(),
            name: name.into(),
            launched_at: Int(now_ms()),
            launched_by: None,
            fork_of: None,
            chrome: false,
            auto_name: false,
            profile: None,
            reads_attachments: false,
            prompt_hook: true,
            simplify: false,
            gassho_mode: false,
            account: None,
            trusted: false,
            previous_ids: None,
            released_ids: None,
            hibernated: None,
            woken_from: None,
            no_screen: false,
            tables: false,
            browser: false,
            html: false,
            g2rusl: false,
            orchestration: false,
            switched: Switched::default(),
            before_plan: None,
            subtask: None,
            reaction_id: None,
            rest: Map::new(),
        }
    }

    /// What its start asked for: it is started again with the same.
    pub fn start_options(&self) -> StartOptions {
        StartOptions {
            no_screen: self.no_screen,
            tables: self.tables,
            browser: self.browser,
            html: self.html,
            g2rusl: self.g2rusl,
            orchestration: self.orchestration,
            subtask: self.subtask.clone(),
            gassho_mode: self.gassho_mode,
        }
    }

    /// Keeps what its start asked for.
    pub fn set_start_options(&mut self, o: StartOptions) {
        let StartOptions {
            no_screen,
            tables,
            browser,
            html,
            g2rusl,
            orchestration,
            subtask,
            gassho_mode,
        } = o;
        self.no_screen = no_screen;
        self.tables = tables;
        self.browser = browser;
        self.html = html;
        self.g2rusl = g2rusl;
        self.orchestration = orchestration;
        self.subtask = subtask;
        self.gassho_mode = gassho_mode;
    }

    /// The record as it is saved: `terminal` (or `zellijSession`) after the rest, as managed.ts writes it.
    fn saved(&self, inputs: Option<(InputsIn, Vec<QueuedInput>)>) -> Value {
        let mut v = serde_json::to_value(self).unwrap_or(Value::Null);
        if let Some(o) = v.as_object_mut() {
            // What it came back from is saved only with the inputs kept for it: once they are typed, a restart must not
            // take it for a session that has just come back (one whose Claude Code has ended is then gone, not
            // hibernated again).
            if !matches!(inputs, Some((InputsIn::WokenFrom, _))) {
                o.remove("wokenFrom");
            }
            if let Some((within, inputs)) = inputs {
                let part = match within {
                    InputsIn::Hibernated => o.get_mut("hibernated").and_then(Value::as_object_mut),
                    InputsIn::WokenFrom => o.get_mut("wokenFrom").and_then(Value::as_object_mut),
                    InputsIn::Record => Some(&mut *o),
                };
                if let Some(part) = part {
                    part.insert(INPUTS.into(), serde_json::to_value(inputs).unwrap_or_default());
                }
            }
            let key = if self.zellij { "zellijSession" } else { "terminal" };
            o.insert(key.into(), Value::String(self.terminal.clone()));
        }
        v
    }

    /// How many inputs were saved with the record as it was read (`inputs`; see ManagedSessions::saved_text).
    pub fn inputs_read(&self) -> usize {
        self.rest.get(INPUTS).and_then(Value::as_array).map_or(0, Vec::len)
    }
}

/// The field the inputs waiting for a session are saved in.
const INPUTS: &str = "inputs";

/// How long after it was saved an input that a session that runs had waiting may still be typed after a restart
/// (see `QueuedInput::saved_at`).
pub const INPUT_EXPIRY_MS: i64 = 24 * 60 * 60 * 1000;

/// Where the inputs waiting for a session are saved in its record.
enum InputsIn {
    /// `hibernated.inputs`: typed once it is back.
    Hibernated,
    /// `wokenFrom.inputs`: it has come back, and an input kept for it is still to be typed.
    WokenFrom,
    /// `inputs`: it runs.
    Record,
}

/// A saved record: `terminal`, or `zellijSession` for a session in zellij (saved by gasho-daemon 0.10 or before).
fn session_of(v: Value) -> Result<ManagedSession, String> {
    let Value::Object(mut o) = v else {
        return Err("a session is not an object".into());
    };
    let (terminal, zellij) = match (o.remove("zellijSession"), o.remove("terminal")) {
        (Some(Value::String(z)), _) => (z, true),
        (_, Some(Value::String(t))) => (t, false),
        _ => (String::new(), false),
    };
    let mut m: ManagedSession = serde_json::from_value(Value::Object(o)).map_err(|e| json_error(&e))?;
    m.terminal = terminal;
    m.zellij = zellij;
    Ok(m)
}

/// The inputs saved in a part of a record (`inputs` of the record, of `hibernated` or of `wokenFrom`), taken out of it.
fn take_inputs(rest: Option<&mut Map<String, Value>>) -> Vec<QueuedInput> {
    match rest.and_then(|r| r.shift_remove(INPUTS)) {
        Some(v) => serde_json::from_value(v).unwrap_or_default(),
        None => Vec::new(),
    }
}

/// Reads managed.json. None when there is none yet (the first start), or when it cannot be read (logged; the sessions
/// it named are then taken as ones started outside Gasho).
pub fn read_saved(file: &Path) -> Option<Vec<ManagedSession>> {
    saved_of(file).unwrap_or_else(|e| {
        log!(
            "cannot read {}; starting without the sessions it kept {e}",
            file.display()
        );
        None
    })
}

/// managed.json as read: none when there is none yet, or why it cannot be read, as a line of the log has it.
fn saved_of(file: &Path) -> Result<Option<Vec<ManagedSession>>, String> {
    let text = match std::fs::read_to_string(file) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    let v = serde_json::from_str::<Value>(&text).map_err(|e| e.to_string())?;
    match v {
        Value::Array(a) => a.into_iter().map(session_of).collect::<Result<_, _>>().map(Some),
        _ => Err("not a list".to_string()),
    }
}

/// The sessions Gasho started and the input waiting for each (ManagedSessions of managed.ts). Saving is the daemon's
/// (`Daemon::save_managed`), one write at a time, of the sessions as they are when it runs.
pub struct ManagedSessions {
    pub file: PathBuf,
    sessions: IndexMap<String, ManagedSession>,
    queues: HashMap<String, Vec<QueuedInput>>,
    /// The input being typed into each session, if someone asked for it: off the queue, and still saved.
    typing: HashMap<String, QueuedInput>,
    /// When the input typed last into each session, if someone asked for it, began to be typed (ms).
    sent: HashMap<String, i64>,
    /// Inputs read from the file and dropped as too old (see `QueuedInput::saved_at`), until the screen is told.
    expired: HashMap<String, Vec<QueuedInput>>,
}

impl ManagedSessions {
    pub fn new(file: PathBuf) -> ManagedSessions {
        ManagedSessions {
            file,
            sessions: IndexMap::new(),
            queues: HashMap::new(),
            typing: HashMap::new(),
            sent: HashMap::new(),
            expired: HashMap::new(),
        }
    }

    /// A session read from the file and kept: its saved inputs wait again.
    pub fn add_loaded(&mut self, mut m: ManagedSession) {
        let id = m.session_id.clone();
        // A hibernated session's inputs wait for it however long; so do those kept for one that has come back. Both are
        // read by older versions too.
        let saved = [
            take_inputs(m.hibernated.as_mut().map(|h| &mut h.rest)),
            take_inputs(m.woken_from.as_mut().map(|h| &mut h.rest)),
        ];
        let mut inputs = saved.into_iter().find(|i| !i.is_empty()).unwrap_or_default();
        let running = take_inputs(Some(&mut m.rest));
        if inputs.is_empty() {
            let now = now_ms();
            let (old, fresh): (Vec<_>, Vec<_>) = running
                .into_iter()
                .partition(|i| i.saved_at.is_some_and(|at| now - at.0 > INPUT_EXPIRY_MS));
            if !old.is_empty() {
                log!(
                    "{}: dropping {} input(s) saved more than a day ago, not typed",
                    crate::util::named(&m.name, &id),
                    old.len()
                );
                self.expired.insert(id.clone(), old);
            }
            inputs = fresh;
        }
        self.sessions.insert(id.clone(), m);
        if !inputs.is_empty() {
            self.queues.insert(id.clone(), inputs);
        }
        self.recheck_typed(&id);
    }

    /// The file's text: the sessions as they are now, with the inputs waiting for each until they are typed, so that
    /// a restart of gasho-daemon keeps them. gasho-daemon's own are not kept: it sends them again if they are still
    /// needed. A hibernated session's wait for it to come back; those of one that has come back are saved with what it
    /// came back from while one kept for it is still to be typed.
    pub fn saved_text(&self) -> String {
        let list: Vec<Value> = self
            .sessions
            .values()
            .map(|m| {
                let inputs: Vec<QueuedInput> = self.inputs_to_save(&m.session_id).cloned().collect();
                if inputs.is_empty() {
                    m.saved(None)
                } else if m.hibernated.is_some() {
                    m.saved(Some((InputsIn::Hibernated, inputs)))
                } else if m.woken_from.is_some() && inputs.iter().any(|i| i.kept_at.is_some()) {
                    m.saved(Some((InputsIn::WokenFrom, inputs)))
                } else {
                    m.saved(Some((InputsIn::Record, inputs)))
                }
            })
            .collect();
        format!(
            "{}\n",
            serde_json::to_string_pretty(&list).unwrap_or_else(|_| "[]".into())
        )
    }

    /// The inputs waiting for a session that someone asked for, the one being typed first: those saved.
    fn inputs_to_save(&self, session_id: &str) -> impl Iterator<Item = &QueuedInput> {
        self.typing
            .get(session_id)
            .into_iter()
            .chain(self.queues.get(session_id).into_iter().flatten())
            .filter(|i| !i.auto)
    }

    /// Whether inputs kept for a session that has come back are still to be typed.
    pub fn has_kept(&self, session_id: &str) -> bool {
        self.inputs_to_save(session_id).any(|i| i.kept_at.is_some())
    }

    /// Gasho lost sight of the session: the inputs it had begun to type are looked for in the transcript first.
    pub fn recheck_typed(&mut self, session_id: &str) {
        for input in self.queues.get_mut(session_id).into_iter().flatten() {
            if input.typing_at.is_some() {
                input.recheck = true;
            }
        }
    }

    /// The session has come back: what waits for it stays saved until it is typed. Whether anything does.
    pub fn keep_waiting(&mut self, session_id: &str) -> bool {
        let now = now_ms();
        let mut any = false;
        for input in self
            .queues
            .get_mut(session_id)
            .into_iter()
            .flatten()
            .filter(|i| !i.auto)
        {
            input.kept_at.get_or_insert(Int(now));
            any = true;
        }
        any
    }

    /// The input taken with `next` is dealt with. Whether it was one saved, so that the file changes.
    pub fn typed(&mut self, session_id: &str) -> bool {
        self.typing.remove(session_id).is_some()
    }

    /// Whether an input that someone asked for is being typed into the session: it is on no queue.
    pub fn is_typing(&self, session_id: &str) -> bool {
        self.typing.contains_key(session_id)
    }

    /// When the last input that someone asked for began to be typed into the session (ms).
    pub fn sent_at(&self, session_id: &str) -> Option<i64> {
        self.sent.get(session_id).copied()
    }

    pub fn has(&self, session_id: &str) -> bool {
        self.sessions.contains_key(session_id)
    }

    pub fn get(&self, session_id: &str) -> Option<&ManagedSession> {
        self.sessions.get(session_id)
    }

    pub fn get_mut(&mut self, session_id: &str) -> Option<&mut ManagedSession> {
        self.sessions.get_mut(session_id)
    }

    /// The session that runs in `terminal` (a session's id changes with /clear; its terminal does not).
    pub fn by_terminal(&self, terminal: &str) -> Option<&ManagedSession> {
        self.sessions.values().find(|m| m.terminal == terminal)
    }

    /// The session that runs under `session_id`, or that had it before /clear: a page that has not yet heard of the
    /// new id still sends the one it shows.
    pub fn find(&self, session_id: &str) -> Option<&ManagedSession> {
        self.sessions.get(session_id).or_else(|| {
            self.sessions.values().find(|m| {
                m.previous_ids
                    .as_ref()
                    .is_some_and(|p| p.iter().any(|x| x == session_id))
            })
        })
    }

    pub fn all(&self) -> impl Iterator<Item = &ManagedSession> {
        self.sessions.values()
    }

    pub fn add(&mut self, m: ManagedSession) {
        let id = m.session_id.clone();
        self.sessions.insert(id.clone(), m);
        self.claim(&id);
    }

    /// `id` is a session's own now (an earlier conversation opened again): a session that had it before /clear lets it
    /// go, so that the notifications and attachments under it stay with the session that runs it.
    fn claim(&mut self, id: &str) {
        for m in self.sessions.values_mut() {
            if m.session_id == id {
                continue;
            }
            let Some(prev) = m.previous_ids.as_mut() else { continue };
            if !prev.iter().any(|x| x == id) {
                continue;
            }
            prev.retain(|x| x != id);
            if prev.is_empty() {
                m.previous_ids = None;
            }
            let mut released: Vec<String> = m
                .released_ids
                .take()
                .unwrap_or_default()
                .into_iter()
                .filter(|x| x != id)
                .collect();
            released.push(id.to_string());
            let skip = released.len().saturating_sub(MAX_PREVIOUS_IDS);
            m.released_ids = Some(released.split_off(skip));
        }
    }

    /// Whether a session kept here may still need the temporary folder of `id`: its own, an earlier one, or the one it
    /// was forked from.
    pub fn needs_tmp_of(&self, id: &str) -> bool {
        self.find(id).is_some()
            || self.sessions.values().any(|m| {
                m.fork_of.as_deref() == Some(id) || m.released_ids.as_ref().is_some_and(|r| r.iter().any(|x| x == id))
            })
    }

    /// Whether the name changed.
    pub fn set_name(&mut self, session_id: &str, name: &str) -> bool {
        match self.sessions.get_mut(session_id) {
            Some(m) if m.name != name => {
                m.name = name.to_string();
                true
            }
            _ => false,
        }
    }

    /// The session is named now, so it no longer takes a name from its first message. Whether it was still to.
    pub fn named(&mut self, session_id: &str) -> bool {
        match self.sessions.get_mut(session_id) {
            Some(m) if m.auto_name => {
                m.auto_name = false;
                true
            }
            _ => false,
        }
    }

    /// Takes waiting inputs off the queue that `matches`, except one whose Enter was pressed already (Claude Code may
    /// have taken it). Returns how many were taken off.
    pub fn drop_where(&mut self, session_id: &str, matches: impl Fn(&QueuedInput) -> bool) -> usize {
        let Some(q) = self.queues.get_mut(session_id) else {
            return 0;
        };
        let before = q.len();
        q.retain(|i| i.entered || !matches(i));
        before - q.len()
    }

    pub fn remove(&mut self, session_id: &str) {
        self.sessions.shift_remove(session_id);
        self.queues.remove(session_id);
        self.typing.remove(session_id);
        self.sent.remove(session_id);
        self.expired.remove(session_id);
    }

    /// The session goes on under the id `to` (see `ManagedSession::previous_ids`), with its waiting inputs.
    pub fn rekey(&mut self, from: &str, to: &str) -> bool {
        if self.sessions.contains_key(to) {
            return false;
        }
        let Some(at) = self.sessions.get_index_of(from) else {
            return false;
        };
        let (_, mut m) = self.sessions.shift_remove_index(at).expect("the session");
        // Back to an earlier conversation (/resume): that id is the session's again, not an earlier one.
        let mut prev: Vec<String> = m
            .previous_ids
            .take()
            .unwrap_or_default()
            .into_iter()
            .filter(|x| x != to)
            .collect();
        prev.push(from.to_string());
        let skip = prev.len().saturating_sub(MAX_PREVIOUS_IDS);
        m.previous_ids = Some(prev.split_off(skip));
        m.session_id = to.to_string();
        self.sessions.insert(to.to_string(), m);
        self.claim(to);
        if let Some(q) = self.queues.remove(from) {
            self.queues.insert(to.to_string(), q);
        }
        if let Some(t) = self.typing.remove(from) {
            self.typing.insert(to.to_string(), t);
        }
        if let Some(at) = self.sent.remove(from) {
            self.sent.insert(to.to_string(), at);
        }
        if let Some(e) = self.expired.remove(from) {
            self.expired.insert(to.to_string(), e);
        }
        true
    }

    /// The inputs dropped as too old when the session was read from the file, taken to tell the screen once.
    pub fn take_expired(&mut self, session_id: &str) -> Vec<QueuedInput> {
        self.expired.remove(session_id).unwrap_or_default()
    }

    pub fn enqueue(&mut self, session_id: &str, mut input: QueuedInput) -> usize {
        if !input.auto {
            input.saved_at.get_or_insert(Int(now_ms()));
        }
        let q = self.queues.entry(session_id.to_string()).or_default();
        q.push(input);
        q.len()
    }

    /// Where the input to type next waits (None: none). While Claude works (`busy`), it is the first one not
    /// gasho-daemon's own, and only if it may be typed then (see `QueuedInput::while_busy`) and is not to be looked
    /// for in the transcript first (see `QueuedInput::recheck`).
    pub fn next_at(&self, session_id: &str, busy: bool) -> Option<usize> {
        let q = self.queues.get(session_id)?;
        if !busy {
            return (!q.is_empty()).then_some(0);
        }
        let at = q.iter().position(|i| !i.auto)?;
        (q[at].while_busy && !q[at].recheck).then_some(at)
    }

    /// Takes the input to type next off the queue (see `next_at`).
    pub fn next(&mut self, session_id: &str, busy: bool) -> Option<QueuedInput> {
        let at = self.next_at(session_id, busy)?;
        let item = self.queues.get_mut(session_id)?.remove(at);
        if !item.auto {
            let sent_at = item.typing_at.map_or_else(now_ms, |at| at.0);
            self.sent.insert(session_id.to_string(), sent_at);
            self.typing.insert(session_id.to_string(), item.clone());
        }
        Some(item)
    }

    /// The input being typed has changed (marked as begun, or to be typed from the start): it is saved so.
    /// `next` gave a copy of it.
    pub fn typing_as(&mut self, session_id: &str, input: &QueuedInput) {
        if let Some(t) = self.typing.get_mut(session_id) {
            *t = input.clone();
        }
    }

    /// Puts an input back at the front, e.g. when sending it failed.
    pub fn unshift(&mut self, session_id: &str, input: QueuedInput) {
        self.typing.remove(session_id);
        self.sent.remove(session_id);
        self.queues.entry(session_id.to_string()).or_default().insert(0, input);
    }

    pub fn pending(&self, session_id: &str) -> usize {
        self.queues.get(session_id).map_or(0, Vec::len)
    }

    /// The input that is sent next, without taking it off the queue.
    pub fn peek_mut(&mut self, session_id: &str) -> Option<&mut QueuedInput> {
        self.queues.get_mut(session_id)?.first_mut()
    }

    /// None of the inputs waiting asks for the orchestration tools any more.
    pub fn ask_no_orchestration(&mut self, session_id: &str) {
        for input in self.queues.get_mut(session_id).into_iter().flatten() {
            input.orchestration = false;
        }
    }

    /// The inputs waiting, the next first.
    pub fn waiting(&self, session_id: &str) -> &[QueuedInput] {
        self.queues.get(session_id).map_or(&[], Vec::as_slice)
    }

    /// The inputs waiting that someone asked for (not gasho-daemon's own).
    pub fn pending_inputs(&self, session_id: &str) -> usize {
        self.waiting(session_id).iter().filter(|i| !i.auto).count()
    }
}

/// Claude Code's commands that open a panel in its terminal and wait there for the person, whatever follows them
/// (Claude Code 2.1.337, aliases included). /resume and /usage, refused too, have reasons of their own.
pub const PANEL_COMMANDS: [&str; 19] = [
    "help",
    "status",
    "permissions",
    "allowed-tools",
    "theme",
    "memory",
    "hooks",
    "rewind",
    "checkpoint",
    "undo",
    "skills",
    "release-notes",
    "privacy-settings",
    "feedback",
    "ide",
    "mobile",
    "ios",
    "android",
    "workflows",
];

/// …and those that open one only when nothing follows them: with arguments they act at once (`/export <file>`, `/mcp
/// disable <server>`, `/plugin install …`, `/add-dir <path>`).
pub const BARE_PANEL_COMMANDS: [&str; 8] = [
    "config",
    "settings",
    "mcp",
    "plugin",
    "plugins",
    "marketplace",
    "export",
    "add-dir",
];

/// Why Gasho does not type a command, or None when the text can be sent:
/// - `/model …` and `/effort …` (except `/effort ultracode on|off`, for this session only) would change Claude Code's
///   defaults for every new session, not only this one;
/// - `/fast`, `/fast on|off`: Gasho switches fast mode for this session only, puts back the default Claude Code
///   saves, and tells when it could not switch it (the tools button of the prompt);
/// - a command that opens a panel in Claude Code's terminal and does nothing until the person answers it there
///   (PANEL_COMMANDS, /resume and /usage, and BARE_PANEL_COMMANDS with nothing after them). Gasho cannot show the
///   panel, and closing it would do nothing either: the reason says what to do instead.
///
/// The reason is shown over the prompt box: what happened and what to do next, in two sentences at most, and nothing
/// of how Claude Code works (4rtofl/Gasho.Epic#1749).
///
/// Other commands are typed. When one opens a panel all the same (a plugin's, a newer Claude Code's, `/add-dir <path>`
/// asking whether to trust the folder), the panel is closed with Esc once typed (see close_command_panel): such a
/// command does what it does without its panel, or nothing.
pub fn refused_command(text: &str) -> Option<String> {
    let rest = text.trim_start().strip_prefix('/')?;
    let (name, args) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    let name = name.to_lowercase();
    let args: Vec<String> = args.split_whitespace().map(str::to_lowercase).collect();
    let instead = match name.as_str() {
        "model" => "入力欄のモデルの選択で切り替えてください。",
        "effort" if !matches!(args.as_slice(), [u, on] if u == "ultracode" && (on == "on" || on == "off")) => {
            "入力欄の Effort のボタンで切り替えてください。"
        }
        "fast" => "入力欄のツールのボタンで切り替えてください。",
        // With an id, too: Gasho has not been checked to follow the session through a conversation opened in it.
        "resume" | "continue" => "Gasho の過去の会話から開いてください。",
        "usage" | "cost" | "stats" => "使用量は、セッションの画面のいちばん下の行で見てください。",
        n if PANEL_COMMANDS.contains(&n) => "ターミナルで送ってください。",
        n if args.is_empty() && BARE_PANEL_COMMANDS.contains(&n) => {
            return Some(format!(
                "引数の無い /{name} は Gasho から送れません。引数を付けるか、ターミナルで送ってください。"
            ));
        }
        _ => return None,
    };
    Some(format!("/{name} は Gasho から送れません。{instead}"))
}

/// Why an input in Claude Code's shell mode ("!" and a command, `body` trimmed) cannot be typed, or None: one with
/// nothing after the "!", or one with files, which would be mentioned after the command and run by the shell too.
pub fn shell_input_problem(body: &str, files: usize) -> Option<&'static str> {
    let rest = body.strip_prefix('!')?;
    if rest.trim().is_empty() {
        return Some("「!」のあとに、実行するコマンドを入れてください。");
    }
    if files > 0 {
        return Some("シェルのコマンド（「!」で始まる入力）には、ファイルを添付できません。");
    }
    None
}

/// A file name that is safe on disk and in an `@path` mention: letters (any script), digits, dot, dash and underscore;
/// everything else becomes "_". The end of the name (with its extension) is kept when it is long.
pub fn safe_file_name(name: &str) -> String {
    let base = name.rsplit(['\\', '/']).next().unwrap_or("");
    let nfc: String = base.nfc().collect();
    let unsafe_run = regex::Regex::new(r"[^\p{L}\p{N}._-]+").expect("a pattern");
    let cleaned = unsafe_run.replace_all(&nfc, "_");
    let cleaned = cleaned.trim_start_matches(['.', '_']);
    // The last 100 UTF-16 units, as `slice(-100)` takes them.
    let mut tail: Vec<char> = Vec::new();
    let mut units = 0;
    for c in cleaned.chars().rev() {
        if units + c.len_utf16() > 100 {
            break;
        }
        units += c.len_utf16();
        tail.push(c);
    }
    let out: String = tail.into_iter().rev().collect();
    if out.is_empty() { "file".into() } else { out }
}

/// Checks a session's name for Gasho and for Claude Code's /rename, which takes the rest of its line. Returns the
/// name without spaces around it, or an error message.
pub fn session_name(name: &str) -> Result<String, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("名前を入れてください。".into());
    }
    if js_len(trimmed) > MAX_SESSION_NAME {
        return Err(format!("名前は{MAX_SESSION_NAME}文字までです。"));
    }
    if trimmed.chars().any(char::is_control) {
        return Err("名前に改行や制御文字は使えません。".into());
    }
    Ok(trimmed.to_string())
}

/// The name of a fork, when none is given: the session's name and "のフォーク", within the length allowed.
pub fn fork_name(of: &str) -> String {
    name_with(of, " のフォーク")
}

/// The name of the session that goes on with the work of `of`: once, however often it is handed on.
pub fn handoff_name(of: &str) -> String {
    const SUFFIX: &str = " の引き継ぎ";
    name_with(of.strip_suffix(SUFFIX).unwrap_or(of), SUFFIX)
}

fn name_with(of: &str, suffix: &str) -> String {
    let room = MAX_SESSION_NAME - js_len(suffix);
    let mut head = String::new();
    let mut units = 0;
    for c in of.chars() {
        if units + c.len_utf16() > room {
            break;
        }
        units += c.len_utf16();
        head.push(c);
    }
    format!("{}{suffix}", head.trim_end())
}

/// What renames a session in Claude Code (and its Remote Control session, so in the official apps too).
pub fn rename_command(name: &str) -> String {
    format!("/rename {name}")
}

/// Whether an input is a /rename (or its alias /name).
pub fn is_rename(text: &str) -> bool {
    let t = text.trim_start();
    ["/rename", "/name"].iter().any(|c| {
        t.strip_prefix(c)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
    })
}

/// Environment for the terminals and the Claude Code they start. Nothing else is inherited: the daemon may itself run
/// inside Claude Code or zellij (CLAUDECODE, ZELLIJ_SESSION_NAME, …), which would confuse both. XDG_RUNTIME_DIR lets
/// systemd-run reach the user's systemd. On Windows, with what the system and its programs need (SYSTEM_VARIABLES).
pub fn clean_env(env: &[(String, String)]) -> IndexMap<String, String> {
    let mut out: IndexMap<String, String> = [
        ("TERM", "xterm-256color"),
        ("COLORTERM", "truecolor"),
        ("LANG", "C.UTF-8"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    for k in [
        "HOME",
        "USER",
        "LOGNAME",
        "PATH",
        "SHELL",
        "LANG",
        "LC_ALL",
        "XDG_RUNTIME_DIR",
        "TMPDIR",
    ]
    .into_iter()
    .chain(gasho_os::process::SYSTEM_VARIABLES)
    {
        if let Some((_, v)) = env
            .iter()
            .find(|(name, v)| gasho_os::process::same_variable(name, k) && !v.is_empty())
        {
            out.insert(k.to_string(), v.clone());
        }
    }
    out
}

/// `clean_env` of this process's environment.
pub fn own_clean_env() -> IndexMap<String, String> {
    let env: Vec<(String, String)> = std::env::vars().collect();
    clean_env(&env)
}

/// A few random bytes, as hex.
pub fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    gasho_os::random::fill(&mut buf);
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

/// A random UUID (version 4), as `crypto.randomUUID()` gives.
pub fn random_uuid() -> String {
    let h = random_hex(16);
    let b = h.as_bytes();
    let variant = ['8', '9', 'a', 'b'][usize::from(b[16] % 4)];
    format!(
        "{}-{}-4{}-{}{}-{}",
        &h[0..8],
        &h[8..12],
        &h[13..16],
        variant,
        &h[17..20],
        &h[20..32]
    )
}

/// The name of a new session's terminal: "gasho-", the start of `label` in lowercase letters and digits, and a
/// random suffix. It names the terminal's socket and its systemd scope too, and `gasho-daemon attach` takes it.
pub fn terminal_name(label: &str, suffix: Option<&str>) -> String {
    let mut slug = String::new();
    let mut dash = false;
    for c in label.to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            slug.push(c);
            dash = false;
        } else if !dash {
            slug.push('-');
            dash = true;
        }
    }
    let slug: String = slug.trim_matches('-').chars().take(24).collect();
    let suffix = suffix.map_or_else(|| random_hex(2), str::to_string);
    format!(
        "gasho-{}-{suffix}",
        if slug.is_empty() { "session" } else { slug.as_str() }
    )
}

/// `systemd-run` arguments that run a command in a systemd user scope of its own (`<unit>.scope`): a session that
/// gasho-daemon's service started would otherwise end with each restart of gasho-daemon. `extra`: what this machine's
/// systemd-run needs to run the command as it is given (see NO_EXPANSION).
pub fn scope_args(unit: &str, extra: &[String]) -> Vec<String> {
    let mut args: Vec<String> = ["--user", "--scope", "--quiet", "--collect"].map(String::from).to_vec();
    args.extend(extra.iter().cloned());
    args.push(format!("--unit={unit}"));
    args.push("--".into());
    args
}

/// systemd 254 and later expand "$VAR" in the command that systemd-run runs, also with --scope:
/// `--expand-environment=no` runs the command as it is given. Older versions lack the switch, and expand nothing.
pub const NO_EXPANSION: &str = "--expand-environment=no";

/// Whether a process runs (`process.kill(pid, 0)`).
pub fn is_alive(pid: i64) -> bool {
    i32::try_from(pid).is_ok_and(gasho_os::process::is_alive)
}

/// Sends a signal to a process; nothing happens if it has ended.
pub fn signal(pid: i64, sig: i32) {
    if let Ok(pid) = i32::try_from(pid) {
        gasho_os::process::signal(pid, sig);
    }
}

#[cfg(test)]
mod tests;
