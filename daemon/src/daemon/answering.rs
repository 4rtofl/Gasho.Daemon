// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Answering Claude Code's permission requests and Claude's questions from Gasho (permission.answer; the parts of
// daemon.ts that 4rtofl/Gasho.Daemon#15 moves): through the PermissionRequest hook the daemon holds (permissions.rs),
// or, for a session started from Gasho when it holds none (it restarted while the dialog was open, or the hook timed
// out), from the transcript, by the keys of Claude Code's dialog. Also which requests each session shows, on the
// screens and in `gasho-daemon session list` (4rtofl/Gasho.Epic#2066), and the answers of `gasho-daemon session answer`
// to a question (4rtofl/Gasho.Epic#1251).
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use gasho_protocol::{
    AskedQuestion, CommandResult, Int, PermissionDecision, PermissionRequestInfo, PlanMode, QuestionAnswer,
    QuestionUnanswerable, SessionInfo, SessionStatus,
};
use serde_json::{Value, json};
use tokio::time::Instant;

use super::Daemon;
use super::busy::failed;
use super::stopping::INTERRUPT_SETTLE;
use crate::control::failure;
use crate::dialogs::{permission_dialog, permission_dialog_text};
use crate::launch::result;
use crate::log;
use crate::managed::QueuedInput;
use crate::permissions::{
    AnswerDetails, OPEN_DIALOG, OPEN_QUESTION, QUESTION_NOT_HERE, answers_message, dialog_call,
    open_permission_request, open_question_request, question_answers, shown_call,
};
use crate::screen::{bottom_lines, question_dialog, squeeze};
use crate::util::{aside, by_name, clip};

const GONE: &str = "この確認には、すでに答えられています。";
const QUESTION_GONE: &str = "この質問には、すでに答えられています。";
/// Why an answer to a question that Claude Code asks in the terminal only is refused (as gasho-hub refuses it).
pub(crate) const TERMINAL_ONLY: &str = "この質問は Gasho から答えられなくなりました。ターミナルで答えてください。";
/// How the id of a question shown from the screen only starts (see undelivered_question).
const UNDELIVERED: &str = "undelivered:";
const NOT_STARTED_BY_GASHO: &str = "Gasho が起動した Claude Code のセッションではないので、答えられません。";
/// Why `session answer` refuses a session of Codex, Antigravity or Qwen Code.
const CLAUDE_ONLY: &str = "session answer は、Claude Code のセッションだけに使えます。このセッションが何を確認しているかは、gasho-daemon session list --json で見られます。";
const NO_QUESTION: &str = "このセッションは、いま質問を出していません。";
const NOT_A_QUESTION: &str =
    "このセッションは、質問ではなく、権限の確認か計画の承認で止まっています。session answer では答えられません。";
const ANOTHER_QUESTION: &str =
    "--id の質問は、いまの質問ではありません。答えを付けずに session answer を実行して、読み直してください。";
/// Why an answer to a permission dialog is refused that is not on the screen, or may be another call's.
const DIALOG_NOT_HERE: &str = "この確認は Gasho から答えられません。ターミナルか公式アプリで答えてください。";
/// Why an answer whose keys could not be pressed is refused.
const NOT_PRESSED: &str = "答えを送れませんでした。ターミナルか公式アプリで答えてください。";

/// Why a plan approved to go on in auto mode goes on asking before each edit.
pub(crate) const PLAN_NOT_AUTO: &str = "Fast がオンのあいだは auto mode を使えないので、計画を承認し、編集の前に確かめるモードで続けます。auto mode で続けるには、Fast をオフにしてください。";

/// What `--answer` says to a question: the option of that name, or else the text itself.
fn answer_of(q: &AskedQuestion, given: &str) -> QuestionAnswer {
    let given = given.trim();
    match q.options.iter().position(|o| o.label.trim() == given) {
        Some(i) => QuestionAnswer {
            picked: vec![Int(i as i64)],
            text: None,
        },
        None => QuestionAnswer {
            picked: Vec::new(),
            text: Some(given.into()),
        },
    }
}

fn is_question(r: &PermissionRequestInfo) -> bool {
    r.tool_name == "AskUserQuestion"
}

/// A request as `gasho-daemon session list --json` has it (see SESSION_USAGE).
fn listed_ask(r: &PermissionRequestInfo) -> Value {
    let kind = if is_question(r) || r.questions.is_some() {
        "question"
    } else if r.tool_name == "ExitPlanMode" {
        "plan"
    } else {
        "permission"
    };
    let mut o = json!({ "kind": kind });
    if let Some(s) = r.summary.as_deref().filter(|s| !s.is_empty()) {
        o["summary"] = json!(s);
    }
    if kind != "question" {
        o["toolName"] = json!(r.tool_name);
    } else if let Some(q) = &r.questions {
        o["questions"] = json!(q);
    }
    o
}

impl Daemon {
    /// The requests a session waits on now, as the screens show them.
    fn requests_of(&self, session_id: &str) -> Vec<PermissionRequestInfo> {
        let Some(info) = self.state.lock().unwrap().tracked.get(session_id).cloned() else {
            return Vec::new();
        };
        self.requests_in(vec![info]).remove(session_id).unwrap_or_default()
    }

    /// The requests that these sessions of Claude Code wait on, by session.
    pub(crate) fn requests_in(&self, tracked: Vec<SessionInfo>) -> HashMap<String, Vec<PermissionRequestInfo>> {
        let mut sessions = self.launched_view(tracked);
        self.with_permission_requests(&mut sessions);
        sessions
            .into_iter()
            .filter_map(|i| Some((i.session_id, i.permission_requests?)))
            .collect()
    }

    /// What a session waits for the person to answer, as `gasho-daemon session list --json` has it: `requests`, and
    /// the questions of its screen and browser tools. None while it asks nothing.
    pub(crate) fn listed_asks(&self, session_id: &str, requests: &[PermissionRequestInfo]) -> Option<Vec<Value>> {
        let mut of_tools = self.screen_questions(session_id);
        of_tools.extend(self.browsers.questions(session_id));
        let asks: Vec<Value> = requests.iter().chain(&of_tools).map(listed_ask).collect();
        (!asks.is_empty()).then_some(asks)
    }

    /// Claude's question that a session waits on now; None while it asks none (a permission or a plan to approve is
    /// no question).
    pub(super) fn question_of(&self, session_id: &str) -> Option<PermissionRequestInfo> {
        self.requests_of(session_id).into_iter().find(is_question)
    }

    /// `gasho-daemon session answer` (session.answer): Claude's question with its options, or, with `answers` (one for
    /// each of its questions, in their order), answers it as from a screen. `id`: only while it is this question. A
    /// permission and a plan are left to the person.
    pub(crate) async fn answer_from_control(
        self: &Arc<Self>,
        request_id: &str,
        session_id: &str,
        id: Option<&str>,
        answers: Option<&[String]>,
    ) -> Value {
        if self.codex.has(session_id) || self.acp_has(session_id) {
            return failure(CLAUDE_ONLY);
        }
        if !self.managed().has(session_id) {
            return failure(NOT_STARTED_BY_GASHO);
        }
        let requests = self.requests_of(session_id);
        let Some(q) = requests.iter().find(|r| is_question(r)) else {
            return failure(if requests.is_empty() {
                NO_QUESTION
            } else {
                NOT_A_QUESTION
            });
        };
        if id.is_some_and(|id| id != q.id) {
            return failure(ANOTHER_QUESTION);
        }
        let questions = match &q.questions {
            Some(questions) if q.unanswerable.is_none() => questions,
            _ => return failure(TERMINAL_ONLY),
        };
        let Some(answers) = answers else {
            return json!({ "ok": true, "id": q.id, "questions": questions });
        };
        if answers.len() != questions.len() {
            return failure(&format!(
                "問いは {} つです。--answer を、問いの順に 1 つずつ付けてください。",
                questions.len()
            ));
        }
        let given = questions.iter().zip(answers).map(|(q, a)| answer_of(q, a)).collect();
        let r = self
            .answer_permission(
                request_id,
                session_id,
                &q.id,
                PermissionDecision::Allow,
                Some(given),
                None,
                None,
            )
            .await;
        let mut v = serde_json::to_value(r).unwrap_or_else(|_| failure("could not answer"));
        v["id"] = json!(q.id);
        v
    }

    /// The requests each session waits on, as they are sent: those held through the hook, else (for a session started
    /// from Gasho) Claude's question or the permission dialog as the transcript and the screen show them.
    pub(crate) fn with_permission_requests(&self, sessions: &mut [SessionInfo]) {
        for i in sessions.iter_mut() {
            let held = self.busy.permissions.lock().unwrap().of(&i.session_id);
            i.permission_requests = held
                .or_else(|| self.open_question(i))
                .or_else(|| self.undelivered_question(i))
                .or_else(|| self.open_permission(i));
        }
    }

    /// Claude's question in Claude Code's dialog on the screen of a session started from Gasho, while it waits, that
    /// gasho-daemon knows nothing more of: no hook brought it (gasho-daemon was away or restarted while it was asked)
    /// and the transcript does not have it yet. Shown for the person to answer it in the terminal.
    fn undelivered_question(&self, info: &SessionInfo) -> Option<Vec<PermissionRequestInfo>> {
        if info.status != SessionStatus::Waiting {
            return None;
        }
        {
            let mg = self.managed();
            let m = mg.get(&info.session_id)?;
            if m.hibernated.is_some() {
                return None;
            }
        }
        let (question, at) = self
            .busy
            .asked
            .lock()
            .unwrap()
            .get(&info.session_id)?
            .question_shown
            .clone()?;
        Some(vec![PermissionRequestInfo {
            browser: None,
            id: format!("{UNDELIVERED}{}", info.session_id),
            tool_name: "AskUserQuestion".into(),
            input: String::new(),
            summary: question,
            at: gasho_protocol::Int(at),
            always: None,
            plan: None,
            questions: None,
            answer_as_message: None,
            unanswerable: Some(QuestionUnanswerable::Undelivered),
            screen: None,
        }])
    }

    /// Claude's question that gasho-daemon holds no hook for (see PermissionRequestInfo::answer_as_message): shown from
    /// the transcript while a session started from Gasho waits on it. A question with a hook held is shown from that
    /// instead.
    fn open_question(&self, info: &SessionInfo) -> Option<Vec<PermissionRequestInfo>> {
        let q = self
            .busy
            .asked
            .lock()
            .unwrap()
            .get(&info.session_id)?
            .question
            .clone()?;
        let answered = {
            let mg = self.managed();
            let m = mg.get(&info.session_id)?;
            // A hibernated session still asks the question it was left with, until that is answered (see
            // answer_asleep).
            match &m.hibernated {
                Some(h) => h.answered_question.as_deref() == Some(q.tool_use_id.as_str()),
                None => info.status != SessionStatus::Waiting,
            }
        };
        if answered {
            return None;
        }
        open_question_request(&q).map(|r| vec![r])
    }

    /// A permission dialog that gasho-daemon holds no hook for (see open_permission_request): shown from the transcript
    /// while a session started from Gasho waits on a permission prompt.
    fn open_permission(&self, info: &SessionInfo) -> Option<Vec<PermissionRequestInfo>> {
        if info.status != SessionStatus::Waiting
            || info.waiting_for.as_deref() != Some("permission prompt")
            || !self.managed().has(&info.session_id)
        {
            return None;
        }
        let asked = self.busy.asked.lock().unwrap().get(&info.session_id)?.clone();
        let c = dialog_call(asked.open_calls.as_deref(), asked.dialog.as_ref())?;
        Some(vec![open_permission_request(c)])
    }

    /// Answers a permission or a question from Gasho (permission.answer).
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn answer_permission(
        self: &Arc<Self>,
        request_id: &str,
        session_id: &str,
        permission_id: &str,
        decision: PermissionDecision,
        answers: Option<Vec<QuestionAnswer>>,
        mode: Option<PlanMode>,
        message: Option<String>,
    ) -> CommandResult {
        // Any decision but "deny" (one this version does not know too) allows, as permissions.ts does.
        if permission_id.starts_with(OPEN_QUESTION) {
            return self
                .answer_question(request_id, session_id, permission_id, decision, answers.as_deref())
                .await;
        }
        if permission_id.starts_with(UNDELIVERED)
            || self
                .busy
                .permissions
                .lock()
                .unwrap()
                .terminal_only(session_id, permission_id)
        {
            log!(
                "{}: refused an answer to Claude's question from Gasho: it is asked in the terminal only",
                self.session_label(session_id)
            );
            return failed(TERMINAL_ONLY);
        }
        let expired = self
            .busy
            .permissions
            .lock()
            .unwrap()
            .expired_question(session_id, permission_id);
        if let Some(input) = expired {
            return self
                .answer_expired(
                    request_id,
                    session_id,
                    permission_id,
                    decision,
                    answers.as_deref(),
                    &input,
                )
                .await;
        }
        if permission_id.starts_with(OPEN_DIALOG) {
            return self
                .answer_dialog(request_id, session_id, permission_id, decision, message.as_deref())
                .await;
        }
        // While fast mode is on, Claude Code cannot go on in auto mode: the plan goes on asking before each edit, and
        // the person is told why.
        let fast = self
            .state
            .lock()
            .unwrap()
            .tracked
            .get(session_id)
            .is_some_and(|i| i.fast == Some(true));
        let (mode, warning) = match mode {
            Some(PlanMode::Auto) if fast && decision != PermissionDecision::Deny => {
                (Some(PlanMode::Default), Some(PLAN_NOT_AUTO.to_string()))
            }
            m => (m, None),
        };
        let answered = self.busy.permissions.lock().unwrap().answer(
            session_id,
            permission_id,
            decision,
            AnswerDetails { answers, mode, message },
        );
        match answered {
            Ok(()) => {
                self.emit_sessions();
                CommandResult {
                    warning,
                    ..result(true)
                }
            }
            Err(e) => failed(&e),
        }
    }

    /// Answers a question shown from the transcript (see open_question). Esc closes Claude Code's dialog, as in the
    /// terminal: Claude is told the person declined it, and stops. The answers then go as the next message, typed once
    /// the session is idle like an input from Gasho. "deny" only closes the dialog. Nothing is pressed unless the
    /// session still waits and its screen shows the question.
    async fn answer_question(
        self: &Arc<Self>,
        request_id: &str,
        session_id: &str,
        permission_id: &str,
        decision: PermissionDecision,
        answers: Option<&[QuestionAnswer]>,
    ) -> CommandResult {
        let q = self
            .busy
            .asked
            .lock()
            .unwrap()
            .get(session_id)
            .and_then(|a| a.question.clone());
        let s = self.managed().get(session_id).map(|m| {
            (
                m.terminal.clone(),
                m.pid.0,
                by_name(&m.name, session_id),
                m.hibernated.is_some(),
            )
        });
        let (Some(q), Some((terminal, pid, name, hibernated))) = (q, s) else {
            return failed(QUESTION_GONE);
        };
        if format!("{OPEN_QUESTION}{}", q.tool_use_id) != permission_id {
            return failed(QUESTION_GONE);
        }
        let mut message = None;
        if decision != PermissionDecision::Deny {
            match question_answers(&q.input, answers) {
                Ok(a) => message = Some(answers_message(&a, hibernated)),
                Err(e) => return failed(&e),
            }
        }
        if hibernated {
            return self
                .answer_asleep(session_id, &name, &q.tool_use_id, request_id, message)
                .await;
        }
        if let Err(e) = self.close_question(&terminal, pid, &name).await {
            return failed(e);
        }
        self.settle_after_answer(session_id, request_id, message.clone()).await;
        answered_log(&name, message.is_some());
        CommandResult {
            queued: message.map(|_| true),
            ..result(true)
        }
    }

    /// Answers a question whose hook expired (Claude Code's timeout): Claude Code asks it in its own dialog in the
    /// terminal now, which is closed and answered as for a question shown from the transcript (see answer_question).
    /// Where its dialog cannot be reached from Gasho, the question is the terminal's only from then on.
    async fn answer_expired(
        self: &Arc<Self>,
        request_id: &str,
        session_id: &str,
        permission_id: &str,
        decision: PermissionDecision,
        answers: Option<&[QuestionAnswer]>,
        input: &serde_json::Map<String, serde_json::Value>,
    ) -> CommandResult {
        let mut message = None;
        if decision != PermissionDecision::Deny {
            match question_answers(input, answers) {
                Ok(a) => message = Some(answers_message(&a, false)),
                Err(e) => return failed(&e),
            }
        }
        let s = self
            .managed()
            .get(session_id)
            .filter(|m| m.hibernated.is_none())
            .map(|m| (m.terminal.clone(), m.pid.0, by_name(&m.name, session_id)));
        let Some((terminal, pid, name)) = s else {
            self.terminal_only(session_id, permission_id, "the session has no terminal of Gasho's");
            return failed(TERMINAL_ONLY);
        };
        match self.close_question(&terminal, pid, &name).await {
            Ok(()) => {}
            Err(QUESTION_GONE) => return failed(QUESTION_GONE),
            Err(_) => {
                self.terminal_only(session_id, permission_id, "its dialog could not be closed");
                return failed(TERMINAL_ONLY);
            }
        }
        self.busy.permissions.lock().unwrap().forget(permission_id);
        self.settle_after_answer(session_id, request_id, message.clone()).await;
        answered_log(&name, message.is_some());
        CommandResult {
            queued: message.map(|_| true),
            ..result(true)
        }
    }

    /// An expired question that Gasho cannot answer: shown as the terminal's only.
    fn terminal_only(&self, session_id: &str, permission_id: &str, why: &str) {
        let changed = self.busy.permissions.lock().unwrap().mark_terminal_only(permission_id);
        if changed {
            log!(
                "{}: Claude's question can no longer be answered from Gasho ({why}); it is answered in the terminal",
                self.session_label(session_id)
            );
            self.emit_sessions();
        }
    }

    /// Closes Claude's question in Claude Code's dialog with Esc, as in the terminal: only while the session waits and
    /// its screen shows the question (see question_dialog). Err is why not, as Gasho shows it; logged.
    async fn close_question(&self, terminal: &str, pid: i64, name: &str) -> Result<(), &'static str> {
        if self.current_status(pid).await != Some(SessionStatus::Waiting) {
            log!("{name}: did not answer Claude's question from Gasho: the session no longer waits for it");
            return Err(QUESTION_GONE);
        }
        let t = &self.l().terminals;
        let screen = t.screen(terminal).await.map(|s| s.plain).unwrap_or_default();
        if question_dialog(&screen).is_none() {
            log!(
                "{name}: did not answer Claude's question from Gasho: its dialog is not at the bottom of the screen \
                 ({})",
                aside(clip(&squeeze(&bottom_lines(&screen, 3).join(" ")), 200))
            );
            return Err(QUESTION_NOT_HERE);
        }
        if let Err(e) = t.keys(terminal, &["Esc"]).await {
            log!(
                "{name}: did not answer Claude's question from Gasho: Esc could not be pressed {e}",
                e = aside(&e)
            );
            return Err(NOT_PRESSED);
        }
        Ok(())
    }

    /// Answers the question a session was hibernated with. Its Claude Code has ended, and `claude --resume` does not
    /// bring the dialog back: the answers go as the next message, kept with the session and typed once it is back, as
    /// an input sent to it would be, and the session is brought back for them. "deny" only stops showing the question.
    async fn answer_asleep(
        self: &Arc<Self>,
        session_id: &str,
        name: &str,
        tool_use_id: &str,
        request_id: &str,
        message: Option<String>,
    ) -> CommandResult {
        {
            let mut mg = self.managed();
            if let Some(h) = mg.get_mut(session_id).and_then(|m| m.hibernated.as_mut()) {
                h.answered_question = Some(tool_use_id.into());
            }
            if let Some(text) = &message {
                mg.enqueue(
                    session_id,
                    QueuedInput {
                        id: Some(request_id.into()),
                        text: text.clone(),
                        ..QueuedInput::default()
                    },
                );
            }
        }
        self.save_managed().await;
        if message.is_some() {
            drop(self.wake(session_id));
        }
        self.emit_sessions();
        log!(
            "{name}: answered the question it was hibernated with{}",
            if message.is_some() {
                "; the answers go once it is back"
            } else {
                ""
            }
        );
        CommandResult {
            queued: message.map(|_| true),
            ..result(true)
        }
    }

    /// Answers a permission shown from the transcript (see open_permission) with the keys of Claude Code's dialog:
    /// "allow" puts the cursor on "Yes" and presses Enter; "deny" presses Esc, as "No" in the terminal: Claude stops,
    /// and a message given goes as the next message. Nothing is pressed unless the session still waits and its screen
    /// shows the dialog, about the call on the card (see shown_call): with two calls without a result, the dialog may
    /// be about the other.
    async fn answer_dialog(
        self: &Arc<Self>,
        request_id: &str,
        session_id: &str,
        permission_id: &str,
        decision: PermissionDecision,
        message: Option<&str>,
    ) -> CommandResult {
        let info = self.state.lock().unwrap().tracked.get(session_id).cloned();
        let shown = info
            .as_ref()
            .and_then(|i| self.open_permission(i))
            .and_then(|r| r.into_iter().next());
        let s = self
            .managed()
            .get(session_id)
            .map(|m| (m.terminal.clone(), m.pid.0, by_name(&m.name, session_id)));
        let Some((terminal, pid, name)) = s.filter(|_| shown.as_ref().is_some_and(|r| r.id == permission_id)) else {
            return failed(GONE);
        };
        if decision == PermissionDecision::Always {
            return failed("この確認では、今後も許可することはできません。");
        }
        if self.current_status(pid).await != Some(SessionStatus::Waiting) {
            return failed(GONE);
        }
        let missing = || {
            log!("{name}: did not answer Claude Code's permission dialog: it is not on the screen");
            failed(DIALOG_NOT_HERE)
        };
        let other = || {
            log!("{name}: did not answer Claude Code's permission dialog: it may be another call's");
            failed(DIALOG_NOT_HERE)
        };
        let t = &self.l().terminals;
        let read = || async {
            let screen = t.screen(&terminal).await.map(|s| s.plain).unwrap_or_default();
            let calls = self
                .busy
                .asked
                .lock()
                .unwrap()
                .get(session_id)
                .and_then(|a| a.open_calls.clone());
            // What the dialog shows, while it is about the call on the card.
            let dialog = permission_dialog_text(&screen).filter(|text| {
                shown_call(calls.as_deref(), text)
                    .is_some_and(|c| format!("{OPEN_DIALOG}{}", c.tool_use_id) == permission_id)
            });
            (permission_dialog(&screen), dialog)
        };
        let (mut options, mut dialog) = read().await;
        let Some(first) = options.clone() else {
            return missing();
        };
        if dialog.is_none() {
            return other();
        }
        let message = (decision == PermissionDecision::Deny)
            .then(|| message.map(crate::js::trim).filter(|m| !m.is_empty()))
            .flatten()
            .map(String::from);
        let keyed = async {
            let key = if decision == PermissionDecision::Deny {
                "Esc"
            } else {
                for _ in 0..first.len() {
                    if options.as_ref().is_none_or(|o| o[0].selected) {
                        break;
                    }
                    t.keys(&terminal, &["Up"]).await?;
                    tokio::time::sleep(Duration::from_millis(150)).await;
                    (options, dialog) = read().await;
                }
                if !options.as_ref().is_some_and(|o| o[0].selected) {
                    return Ok(Some(missing()));
                }
                "Enter"
            };
            // The dialog may have changed while the cursor moved (answered in the terminal, and the next one opened).
            let Some(dialog) = dialog else {
                return Ok(Some(other()));
            };
            // Told before the key is pressed: what comes after may be of Claude's next call.
            let held = self
                .busy
                .permissions
                .lock()
                .unwrap()
                .answering_by_keys(session_id, dialog);
            if let Err(e) = t.keys(&terminal, &[key]).await {
                self.busy.permissions.lock().unwrap().not_answered_by_keys(session_id);
                return Err(e);
            }
            if let Some(id) = held {
                self.busy.permissions.lock().unwrap().forget(&id);
            }
            Ok::<_, String>(None)
        }
        .await;
        match keyed {
            Ok(Some(refused)) => return refused,
            Ok(None) => {}
            Err(e) => {
                log!(
                    "{name}: could not answer Claude Code's permission dialog {e}",
                    e = aside(&e)
                );
                return failed(NOT_PRESSED);
            }
        }
        self.settle_after_answer(session_id, request_id, message.clone()).await;
        let word = serde_json::to_value(decision)
            .ok()
            .and_then(|v| v.as_str().map(String::from))
            .unwrap_or_default();
        log!("{name}: answered Claude Code's permission dialog ({word}) by its keys");
        CommandResult {
            queued: message.map(|_| true),
            ..result(true)
        }
    }

    /// After a dialog was answered by its keys: input waits until Claude Code has settled, a message given goes as the
    /// next message, and the session is read again soon.
    async fn settle_after_answer(self: &Arc<Self>, session_id: &str, request_id: &str, message: Option<String>) {
        self.l()
            .settle_until
            .lock()
            .unwrap()
            .insert(session_id.into(), Instant::now() + INTERRUPT_SETTLE);
        if let Some(text) = message {
            self.managed().enqueue(
                session_id,
                QueuedInput {
                    id: Some(request_id.into()),
                    text,
                    ..QueuedInput::default()
                },
            );
            self.save_managed().await;
        }
        self.schedule_refresh(Duration::from_millis(500));
        self.emit_sessions();
    }
}

fn answered_log(name: &str, with_message: bool) {
    log!(
        "{name}: closed Claude's question{}",
        if with_message {
            "; the answers go as the next message"
        } else {
            ""
        }
    );
}
