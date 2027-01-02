// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The messages sent to a session at a time (ScheduledMessage, schedule.create, schedule.edit, schedule.cancel,
// `gasho-daemon session send --at`; 4rtofl/Gasho.Epic#849). gasho-daemon keeps
// them in scheduled-messages.json beside managed.json, so that they are sent with no screen open and are still there
// after a restart. At its time, a message is typed into its session as `gasho-daemon session send` types one (but one
// made from a screen that starts with "!" runs in Claude Code's shell, as it would from there): no agent is asked
// anything to keep or send it.
//
// One whose time passed while gasho-daemon was stopped is not sent: it is "failed" when gasho-daemon starts. One whose
// session is not there at its time, or that cannot be typed, is "failed" too. Those failed stay until cancelled, at most
// MAX_FAILED of them.
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gasho_protocol::{CommandResult, DaemonToHub, ScheduledMessage, ScheduledMessageState};
use tokio::sync::Notify;

use super::Daemon;
use crate::launch::{InputFrom, MAX_INPUT, Switches, TOO_LONG, error, result};
use crate::log;
use crate::managed::random_uuid;
use crate::terminal::replace_private;
use crate::util::{aside, iso_time, js_len, json_error, now_ms};

/// At most this many failed messages are kept: past it, the one due earliest is let go. The newest failures are the
/// ones the person has yet to see, and refusing new messages for old failures would stop the feature until someone
/// cleans the list.
const MAX_FAILED: usize = 50;

/// What the id of a message that the control socket was given begins with. It is kept in the id, not in a field of its
/// own: a gasho-daemon from before this, when the person goes back to it, reads none of the messages in a file with a
/// field it does not know.
const FROM_CONTROL: &str = "control-";

/// The longest the loop that sends them sleeps before it reads the clock again. Its sleep is measured on a clock that
/// stops while the machine sleeps, so a message due meanwhile is sent within this once the machine wakes.
const LOOK_AGAIN: Duration = Duration::from_secs(30);

pub(crate) const STOPPED: &str = "gasho-daemon が止まっていたあいだに送る時刻を過ぎたので、送りませんでした";
pub(crate) const NO_SESSION: &str = "送る時刻に、送り先のセッションがありませんでした";
const PAST: &str = "送る時刻が過ぎています。これから先の日時を選んでください。";
const UNKNOWN: &str = "この予約はありません。送ったか、取り消されています。";

/// The messages kept, the earliest made first.
pub(crate) struct Scheduled {
    file: PathBuf,
    messages: Mutex<Vec<ScheduledMessage>>,
    /// Held from a change of the list until the file has it, so that the file ends with the last list. Taken before
    /// `messages`, which is free meanwhile: reading the list does not wait for the file.
    saving: Mutex<()>,
    /// Told when the times may have changed: the loop that sends them reads them again.
    changed: Notify,
    /// The list as last told the Gasho server on this connection (JSON).
    sent: Mutex<Option<String>>,
}

impl Scheduled {
    /// Reads `file` (none when there is none, or when it cannot be read: logged). Those whose time is before `now`
    /// were due while gasho-daemon was stopped: they fail (STOPPED).
    pub(crate) fn load(file: PathBuf, now: i64) -> Scheduled {
        let messages = match std::fs::read_to_string(&file) {
            Ok(text) => serde_json::from_str::<Vec<ScheduledMessage>>(&text).unwrap_or_else(|e| {
                log!(
                    "cannot read {}; starting without the scheduled messages {}",
                    file.display(),
                    json_error(&e)
                );
                Vec::new()
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => {
                log!(
                    "cannot read {}; starting without the scheduled messages {e}",
                    file.display()
                );
                Vec::new()
            }
        };
        let s = Scheduled {
            file,
            messages: Mutex::new(messages),
            saving: Mutex::new(()),
            changed: Notify::new(),
            sent: Mutex::new(None),
        };
        s.change(|list| {
            let mut missed = false;
            for m in list.iter_mut() {
                if m.state == ScheduledMessageState::Waiting && *m.send_at <= now {
                    fail(m, STOPPED);
                    missed = true;
                }
            }
            if missed {
                log!("scheduled messages due while gasho-daemon was stopped were not sent");
                let_go_of_failed(list);
            }
            missed
        });
        s
    }

    pub(crate) fn list(&self) -> Vec<ScheduledMessage> {
        self.messages.lock().expect("scheduled messages' lock").clone()
    }

    fn add(&self, m: ScheduledMessage) {
        self.change(|list| {
            list.push(m);
            true
        });
    }

    /// Sends the message `id` at `send_at`; one that failed waits again. Whether it is kept.
    fn edit(&self, id: &str, send_at: i64) -> bool {
        self.change(|list| {
            let Some(m) = list.iter_mut().find(|m| m.id == id) else {
                return false;
            };
            m.send_at = send_at.into();
            m.state = ScheduledMessageState::Waiting;
            m.error = None;
            true
        })
    }

    /// Takes the message `id` away. Whether it was kept.
    fn cancel(&self, id: &str) -> bool {
        self.change(|list| {
            let before = list.len();
            list.retain(|m| m.id != id);
            list.len() != before
        })
    }

    /// The session goes on under another id (/clear): its messages go to it there.
    pub(crate) fn rekey(&self, from: &str, to: &str) {
        self.change(|list| {
            let mut moved = false;
            for m in list.iter_mut().filter(|m| m.session_id == from) {
                m.session_id = to.to_string();
                moved = true;
            }
            moved
        });
    }

    /// Takes away the messages waiting whose time is not after `now`, to be sent.
    fn take_due(&self, now: i64) -> Vec<ScheduledMessage> {
        let mut due = Vec::new();
        self.change(|list| {
            let (now_due, rest): (Vec<_>, Vec<_>) = std::mem::take(list)
                .into_iter()
                .partition(|m| m.state == ScheduledMessageState::Waiting && *m.send_at <= now);
            *list = rest;
            due = now_due;
            !due.is_empty()
        });
        due
    }

    /// Keeps `m`, taken to be sent, as failed: `why`.
    fn failed(&self, mut m: ScheduledMessage, why: &str) {
        fail(&mut m, why);
        self.change(|list| {
            let at = list.partition_point(|o| o.created_at <= m.created_at);
            list.insert(at, m);
            let_go_of_failed(list);
            true
        });
    }

    /// When the next message waiting is due.
    fn next_at(&self) -> Option<i64> {
        self.messages
            .lock()
            .expect("scheduled messages' lock")
            .iter()
            .filter(|m| m.state == ScheduledMessageState::Waiting)
            .map(|m| *m.send_at)
            .min()
    }

    /// Changes the list with `f`, and when it says it changed it, saves it and wakes the loop that sends them. One
    /// change at a time, until it is saved.
    fn change(&self, f: impl FnOnce(&mut Vec<ScheduledMessage>) -> bool) -> bool {
        let _one = self.saving.lock().expect("scheduled messages' lock");
        let text = {
            let mut list = self.messages.lock().expect("scheduled messages' lock");
            if !f(&mut list) {
                return false;
            }
            serde_json::to_string(&*list).expect("scheduled messages are JSON")
        };
        if let Err(e) = replace_private(&self.file, &format!("{text}\n")) {
            log!("could not save {} {e}", self.file.display());
        }
        self.changed.notify_one();
        true
    }
}

fn fail(m: &mut ScheduledMessage, why: &str) {
    m.state = ScheduledMessageState::Failed;
    m.error = Some(why.to_string());
}

/// Past MAX_FAILED failed messages, lets go of those due earliest.
fn let_go_of_failed(list: &mut Vec<ScheduledMessage>) {
    let failed = |m: &ScheduledMessage| m.state == ScheduledMessageState::Failed;
    let mut over = list.iter().filter(|m| failed(m)).count().saturating_sub(MAX_FAILED);
    while over > 0 {
        let Some(earliest) = list
            .iter()
            .enumerate()
            .filter(|(_, m)| failed(m))
            .min_by_key(|(_, m)| *m.send_at)
            .map(|(i, _)| i)
        else {
            return;
        };
        list.remove(earliest);
        over -= 1;
    }
}

impl Daemon {
    fn scheduled(&self) -> &Scheduled {
        &self.launched.scheduled
    }

    /// Whether a message can be typed into the session `id`: one Gasho started (also by an id it had before /clear),
    /// or one of Codex, Antigravity or Qwen Code. Its id now, if so.
    fn typable(&self, id: &str) -> Option<String> {
        if let Some(m) = self.managed().find(id) {
            return Some(m.session_id.clone());
        }
        (self.codex.has(id) || self.acp_has(id)).then(|| id.to_string())
    }

    /// schedule.create, `from` a screen (InputFrom::Scheduled) or the control socket.
    pub(crate) fn schedule_create(&self, session_id: &str, text: &str, send_at: i64, from: InputFrom) -> CommandResult {
        let now = now_ms();
        if send_at <= now {
            return error(PAST);
        }
        if text.trim().is_empty() {
            return error("入力が空です。");
        }
        if js_len(text) > MAX_INPUT {
            return error(TOO_LONG);
        }
        let Some(session_id) = self.typable(session_id) else {
            return error("このセッションには予約できません。予約できるのは、Gasho から入力できるセッションだけです。");
        };
        let mut id = random_uuid();
        if from == InputFrom::Control {
            id.insert_str(0, FROM_CONTROL);
        }
        self.scheduled().add(ScheduledMessage {
            id: id.clone(),
            session_id,
            text: text.to_string(),
            send_at: send_at.into(),
            created_at: now.into(),
            state: ScheduledMessageState::Waiting,
            error: None,
        });
        log!("a message is scheduled for {}", iso_time(send_at));
        self.emit_scheduled();
        CommandResult {
            scheduled_id: Some(id),
            ..result(true)
        }
    }

    /// schedule.edit.
    pub(crate) fn schedule_edit(&self, id: &str, send_at: i64) -> CommandResult {
        if send_at <= now_ms() {
            return error(PAST);
        }
        if !self.scheduled().edit(id, send_at) {
            return error(UNKNOWN);
        }
        self.emit_scheduled();
        result(true)
    }

    /// schedule.cancel.
    pub(crate) fn schedule_cancel(&self, id: &str) -> CommandResult {
        if !self.scheduled().cancel(id) {
            return error(UNKNOWN);
        }
        self.emit_scheduled();
        result(true)
    }

    pub(crate) fn scheduled_messages(&self) -> Vec<ScheduledMessage> {
        self.scheduled().list()
    }

    /// Tells the Gasho server the list when it changed since it was last told.
    pub(crate) fn emit_scheduled(&self) {
        if !self.hub.connected() {
            return;
        }
        let messages = self.scheduled().list();
        let json = serde_json::to_string(&messages).expect("scheduled messages are JSON");
        {
            let mut sent = self.scheduled().sent.lock().expect("scheduled messages' lock");
            if sent.as_deref() == Some(json.as_str()) {
                return;
            }
            *sent = Some(json);
        }
        self.hub.send(DaemonToHub::ScheduledMessages { messages });
    }

    /// Connected again: the Gasho server is told the list again.
    pub(crate) fn scheduled_on_ready(&self) {
        *self.scheduled().sent.lock().expect("scheduled messages' lock") = None;
    }

    /// Sends each message at its time, for as long as gasho-daemon runs.
    pub(crate) fn start_scheduled(self: &Arc<Self>) {
        let d = self.clone();
        tokio::spawn(async move {
            loop {
                let now = now_ms();
                let due = d.scheduled().take_due(now);
                if !due.is_empty() {
                    d.emit_scheduled();
                }
                for m in due {
                    let d = d.clone();
                    tokio::spawn(async move { d.send_scheduled(m).await });
                }
                let wait = d.scheduled().next_at().map_or(LOOK_AGAIN, |at| {
                    Duration::from_millis(u64::try_from(at - now).unwrap_or(0)).min(LOOK_AGAIN)
                });
                tokio::select! {
                    () = tokio::time::sleep(wait) => {}
                    () = d.scheduled().changed.notified() => {}
                }
            }
        });
    }

    /// Types `m` into its session as `gasho-daemon session send` does; kept as failed when it cannot be.
    async fn send_scheduled(self: &Arc<Self>, m: ScheduledMessage) {
        let Some(session_id) = self.typable(&m.session_id) else {
            log!("a scheduled message was not sent: {} is not there", m.session_id);
            self.scheduled().failed(m, NO_SESSION);
            self.emit_scheduled();
            return;
        };
        let from = if m.id.starts_with(FROM_CONTROL) {
            InputFrom::Control
        } else {
            InputFrom::Scheduled
        };
        let r = self
            .input_from(
                &format!("scheduled-{}", m.id),
                &session_id,
                &m.text,
                Switches::default(),
                Vec::new(),
                from,
            )
            .await;
        if r.ok {
            log!(
                "sent the message scheduled for {} to {session_id}",
                iso_time(*m.send_at)
            );
            return;
        }
        let why = format!("送れませんでした：{}", r.error.unwrap_or_default());
        log!("a scheduled message was not sent to {session_id}: {}", aside(&why));
        self.scheduled().failed(m, &why);
        self.emit_scheduled();
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Barrier;

    use gasho_protocol::HubToDaemon;
    use serde_json::{Value, json};
    use tokio::sync::mpsc::UnboundedReceiver;

    use super::*;
    use crate::daemon::trial::tests::{last_of, make};
    use crate::managed::ManagedSession;
    use crate::util::LOGGED;

    fn message(id: &str, send_at: i64, state: ScheduledMessageState) -> ScheduledMessage {
        ScheduledMessage {
            id: id.into(),
            session_id: "s1".into(),
            text: "続けて".into(),
            send_at: send_at.into(),
            created_at: 0.into(),
            state,
            error: None,
        }
    }

    // 4rtofl/Gasho.Epic#849: kept across a restart; one due while gasho-daemon was stopped fails, and is not sent.
    #[test]
    fn messages_are_kept_across_a_restart_and_one_due_while_stopped_fails_with_why() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("scheduled-messages.json");
        let s = Scheduled::load(file.clone(), 0);
        s.add(message("early", 1_000, ScheduledMessageState::Waiting));
        s.add(message("late", 5_000, ScheduledMessageState::Waiting));
        s.rekey("s1", "s2");

        let again = Scheduled::load(file.clone(), 2_000);
        let list = again.list();
        assert_eq!(list.len(), 2, "{list:?}");
        assert_eq!(list[0].state, ScheduledMessageState::Failed);
        assert_eq!(list[0].error.as_deref(), Some(STOPPED));
        assert_eq!(list[1].state, ScheduledMessageState::Waiting);
        assert!(list.iter().all(|m| m.session_id == "s2"));
        assert!(again.take_due(2_000).is_empty(), "a failed message is not sent");
        assert_eq!(again.next_at(), Some(5_000));
        // Saved as failed: started again, it says so still.
        assert_eq!(Scheduled::load(file, 2_000).list(), again.list());
    }

    #[test]
    fn a_message_due_is_taken_once_a_changed_time_holds_and_a_cancelled_one_is_never_due() {
        let dir = tempfile::tempdir().unwrap();
        let s = Scheduled::load(dir.path().join("scheduled-messages.json"), 0);
        s.add(message("a", 1_000, ScheduledMessageState::Waiting));
        s.add(message("b", 1_000, ScheduledMessageState::Waiting));
        s.add(message("c", 1_000, ScheduledMessageState::Waiting));
        assert!(s.edit("b", 3_000));
        assert!(s.cancel("c"));
        assert!(!s.cancel("c"));
        assert!(!s.edit("c", 3_000));
        let due: Vec<String> = s.take_due(1_000).into_iter().map(|m| m.id).collect();
        assert_eq!(due, ["a"]);
        assert!(s.take_due(2_000).is_empty());
        let due: Vec<String> = s.take_due(3_000).into_iter().map(|m| m.id).collect();
        assert_eq!(due, ["b"]);
        assert!(s.list().is_empty());
    }

    #[test]
    fn a_failed_message_goes_back_in_its_place_and_waits_again_once_its_time_is_changed() {
        let dir = tempfile::tempdir().unwrap();
        let s = Scheduled::load(dir.path().join("scheduled-messages.json"), 0);
        let mut first = message("first", 1_000, ScheduledMessageState::Waiting);
        first.created_at = 1.into();
        let mut second = message("second", 9_000, ScheduledMessageState::Waiting);
        second.created_at = 2.into();
        s.add(first);
        s.add(second);
        let due = s.take_due(1_000).pop().unwrap();
        s.failed(due, NO_SESSION);
        let list = s.list();
        assert_eq!(
            (list[0].id.as_str(), &list[0].state),
            ("first", &ScheduledMessageState::Failed)
        );
        assert_eq!(list[0].error.as_deref(), Some(NO_SESSION));
        assert!(s.edit("first", 5_000));
        let list = s.list();
        assert_eq!(
            (&list[0].state, &list[0].error),
            (&ScheduledMessageState::Waiting, &None)
        );
    }

    #[test]
    fn past_the_most_failed_kept_those_due_earliest_are_let_go() {
        let dir = tempfile::tempdir().unwrap();
        let s = Scheduled::load(dir.path().join("scheduled-messages.json"), 0);
        for n in 0..=MAX_FAILED as i64 {
            s.add(message(&n.to_string(), 100 + n, ScheduledMessageState::Waiting));
        }
        s.add(message("waiting", 10_000, ScheduledMessageState::Waiting));
        let due = s.take_due(1_000);
        for m in due {
            s.failed(m, NO_SESSION);
        }
        let list = s.list();
        assert_eq!(list.len(), MAX_FAILED + 1, "the most failed kept, and the one waiting");
        assert!(!list.iter().any(|m| m.id == "0"), "the one due earliest is let go");
        assert!(list.iter().any(|m| m.id == "waiting"));
    }

    // 4rtofl/Gasho.Epic#1516: two messages due at once that both fail, while another is cancelled and one is added.
    #[test]
    fn messages_changed_at_once_are_saved_as_they_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("scheduled-messages.json");
        let s = Scheduled::load(file.clone(), 0);
        // Saves overlap for a moment only: over this many rounds, some do.
        for round in 1..=200 {
            s.add(message("due-1", 1_000, ScheduledMessageState::Waiting));
            s.add(message("due-2", 1_000, ScheduledMessageState::Waiting));
            let due = s.take_due(1_000);
            assert_eq!(due.len(), 2);
            let (s, at_once) = (&s, &Barrier::new(4));
            std::thread::scope(|threads| {
                for m in due {
                    threads.spawn(move || {
                        at_once.wait();
                        s.failed(m, NO_SESSION);
                    });
                }
                threads.spawn(move || {
                    at_once.wait();
                    s.cancel(&format!("added-{}", round - 1));
                });
                threads.spawn(move || {
                    at_once.wait();
                    s.add(message(
                        &format!("added-{round}"),
                        9_000,
                        ScheduledMessageState::Waiting,
                    ));
                });
            });
            assert_eq!(Scheduled::load(file.clone(), 0).list(), s.list(), "round {round}");
        }
    }

    #[test]
    fn a_list_that_cannot_be_saved_is_logged_and_kept_and_is_saved_whole_at_the_next_change() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing");
        let file = missing.join("scheduled-messages.json");
        let s = Scheduled::load(file.clone(), 0);
        s.add(message("a", 5_000, ScheduledMessageState::Waiting));
        let why = format!("could not save {} ", file.display());
        let logged = LOGGED.lock().unwrap().iter().any(|line| line.starts_with(&why));
        assert!(logged);
        assert_eq!(s.list().len(), 1);

        std::fs::create_dir(&missing).unwrap();
        s.add(message("b", 5_000, ScheduledMessageState::Waiting));
        assert_eq!(s.list().len(), 2);
        assert_eq!(Scheduled::load(file, 0).list(), s.list());
    }

    #[test]
    fn what_changes_nothing_is_not_saved() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("scheduled-messages.json");
        let s = Scheduled::load(file.clone(), 0);
        s.add(message("a", 5_000, ScheduledMessageState::Waiting));
        std::fs::remove_file(&file).unwrap();
        assert!(!s.edit("none", 6_000));
        assert!(!s.cancel("none"));
        s.rekey("none", "s2");
        assert!(s.take_due(1_000).is_empty());
        assert!(!file.exists());
    }

    /// A gasho-daemon in `dir` that started the session s1.
    fn with_session(dir: &Path) -> (Arc<Daemon>, UnboundedReceiver<String>) {
        let (d, sent) = make(dir);
        d.managed().add(ManagedSession::new("s1", "z", 1, "/x", "n"));
        (d, sent)
    }

    /// The result of a command from a screen, and the last list of scheduled messages sent before it (Null if none).
    async fn command(d: &Arc<Daemon>, sent: &mut UnboundedReceiver<String>, m: HubToDaemon) -> (Value, Value) {
        d.on_hub_message(m);
        let mut list = Value::Null;
        loop {
            let m: Value = serde_json::from_str(&sent.recv().await.unwrap()).unwrap();
            if m["type"] == "scheduledMessages" {
                list = m["messages"].clone();
            }
            if m["type"] == "command.result" {
                break (m["result"].clone(), list);
            }
        }
    }

    /// What was sent so far, read once (last_of reads all): the last message of a kind, Null if none.
    fn told(sent: &mut UnboundedReceiver<String>) -> impl Fn(&str) -> Value + use<> {
        let mut all = Vec::new();
        while let Ok(m) = sent.try_recv() {
            all.push(serde_json::from_str::<Value>(&m).unwrap());
        }
        move |kind: &str| {
            all.iter()
                .rev()
                .find(|m| m["type"] == kind)
                .cloned()
                .unwrap_or(Value::Null)
        }
    }

    fn create(session_id: &str, send_at: i64) -> HubToDaemon {
        HubToDaemon::ScheduleCreate {
            request_id: "r".into(),
            session_id: session_id.into(),
            text: "続けて".into(),
            send_at: send_at.into(),
        }
    }

    #[tokio::test]
    async fn a_screen_makes_changes_and_cancels_a_message_and_is_told_the_list_at_each_change() {
        let dir = tempfile::tempdir().unwrap();
        let (d, mut sent) = with_session(dir.path());
        // Said once connected, with no Beta feature to enable (4rtofl/Gasho.Daemon#343).
        d.on_ready();
        let last = told(&mut sent);
        assert_eq!(last("capabilities")["canScheduleMessages"], true);
        assert_eq!(last("scheduledMessages")["messages"], json!([]));

        // A time not after gasho-daemon's clock is refused, and so is a session it cannot type into.
        let (past, _) = command(&d, &mut sent, create("s1", now_ms() - 1)).await;
        assert_eq!(past["error"], PAST);
        let (unknown, _) = command(&d, &mut sent, create("nope", now_ms() + 60_000)).await;
        assert_eq!(unknown["ok"], false);

        let at = now_ms() + 60_000;
        let (made, list) = command(&d, &mut sent, create("s1", at)).await;
        assert_eq!(made["ok"], true, "{made}");
        let id = made["scheduledId"].as_str().unwrap().to_string();
        assert_eq!(list[0]["id"], id.as_str());
        assert_eq!(list[0]["sessionId"], "s1");
        assert_eq!(list[0]["text"], "続けて");
        assert_eq!(list[0]["sendAt"], at);
        assert_eq!(list[0]["state"], "waiting");

        let edit = |send_at: i64| HubToDaemon::ScheduleEdit {
            request_id: "r".into(),
            id: id.clone(),
            send_at: send_at.into(),
        };
        let (past, _) = command(&d, &mut sent, edit(now_ms() - 1)).await;
        assert_eq!(past["error"], PAST);
        let (edited, list) = command(&d, &mut sent, edit(at + 900_000)).await;
        assert_eq!(edited["ok"], true);
        assert_eq!(list[0]["sendAt"], at + 900_000);

        let cancel = || HubToDaemon::ScheduleCancel {
            request_id: "r".into(),
            id: id.clone(),
        };
        let (cancelled, list) = command(&d, &mut sent, cancel()).await;
        assert_eq!(cancelled["ok"], true);
        assert_eq!(list, json!([]));
        let (again, _) = command(&d, &mut sent, cancel()).await;
        assert_eq!(again["error"], UNKNOWN);

        // What an older Gasho server sends of the Beta features changes nothing.
        command(&d, &mut sent, create("s1", at)).await;
        d.on_hub_message(serde_json::from_str(r#"{"type":"beta","enabled":[]}"#).unwrap());
        let last = told(&mut sent);
        assert!(last("scheduledMessages").is_null(), "the list did not change");
        assert_eq!(d.scheduled_messages().len(), 1);
        let (r, _) = command(&d, &mut sent, create("s1", at)).await;
        assert_eq!(r["ok"], true, "{r}");
    }

    #[tokio::test]
    async fn a_message_whose_session_is_not_there_at_its_time_fails_with_why_and_is_kept_after_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let (d, mut sent) = with_session(dir.path());
        assert!(
            d.schedule_create("s1", "続けて", now_ms() + 100, InputFrom::Scheduled)
                .ok
        );
        d.managed().remove("s1");
        d.start_scheduled();
        let failed = loop {
            let m: Value = serde_json::from_str(&sent.recv().await.unwrap()).unwrap();
            if m["type"] == "scheduledMessages" && m["messages"][0]["state"] == "failed" {
                break m["messages"][0].clone();
            }
        };
        assert_eq!(failed["error"], NO_SESSION);

        // Started again, it lists it as it was, and says it once connected.
        let (d, mut sent) = make(dir.path());
        d.on_ready();
        assert_eq!(last_of(&mut sent, "scheduledMessages")["messages"][0], failed);
    }
}
