// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The sessions that stopped, as the events that start an automation (`--on session`; 4rtofl/Gasho.Epic#1251): one that
// asks a question that can be answered from Gasho, and one whose turn ended. The question is read, at each look, from
// what the screens show of it; the end of a turn is noted as its Stop hook comes, for only that has the reply. Both are
// kept with the events done with (automations.rs's Events), so that a restart of gasho-daemon neither loses one nor
// starts a session on it again. Without an enabled automation of such a trigger, nothing is noted nor read.
//
// Left out: the sessions Gasho did not start, those an automation started and those of an automation's conversation
// (else one answering another could go on forever), a turn that ended with `gasho-daemon session wait` (awaiting.rs),
// and a permission or a plan to approve, which only the person answers.
use gasho_protocol::{AskedQuestion, Automation, AutomationSessionState, AutomationTrigger, SessionStatus};
use serde_json::Value;

use super::Daemon;
use super::automations::Due;
use crate::automations::{
    EndedTurn, Event, Events, KEPT_MS, Kind, OpenQuestion, definition, matches, session_state_word,
};
use crate::permissions::{OPEN_QUESTION, asked_questions};
use crate::util::now_ms;

/// A Stop this soon after another is the same end of a turn: the person's own hooks bring it to Gasho as well as the
/// one its sessions have.
const SAME_STOP_MS: i64 = 10_000;

/// What `--body` is looked for in, and what tells a question from the next one: the words of all it asks.
fn text_of(questions: &[AskedQuestion]) -> String {
    let texts: Vec<&str> = questions.iter().map(|q| q.question.as_str()).collect();
    texts.join("\n")
}

fn starts_on(a: &Automation, e: &Event) -> bool {
    a.trigger.as_ref().is_some_and(|t| matches(t, e))
}

impl Daemon {
    /// The enabled automations that start on a session that stopped so.
    fn automations_of_stops(&self, how: AutomationSessionState) -> Vec<Automation> {
        let of = |t: &AutomationTrigger| match t {
            AutomationTrigger::Session { state, .. } => state.is_none_or(|s| s == how),
            _ => false,
        };
        self.store()
            .automations
            .iter()
            .filter(|a| a.enabled && definition(a).is_some_and(|(t, _, _)| of(t)))
            .cloned()
            .collect()
    }

    /// The session `session_id` that stopped so at `at`, as an event; `body` is its question or its reply. None for a
    /// session whose stops start nothing.
    fn stop_event(&self, session_id: &str, how: AutomationSessionState, at: i64, body: &str) -> Option<Event> {
        let (cwd, name) = {
            let mg = self.managed();
            let m = mg.get(session_id)?;
            (m.cwd.clone(), m.name.clone())
        };
        if self.reaction_of_folder(&cwd).is_some() || self.reaction_that_started(session_id).is_some() {
            return None;
        }
        let state = session_state_word(how);
        Some(Event {
            key: format!("session:{session_id}:{state}:{at}"),
            kind: Kind::Session,
            at,
            title: Some(name),
            state: Some(state.into()),
            body: Some(body.into()),
            session_id: Some(session_id.into()),
            cwd: Some(cwd),
            ..Event::default()
        })
    }

    /// A turn of a session ended (its Stop hook, with Claude's reply): noted with the automations that start on it. A
    /// turn that a Stop hook has go on ends once more: the last reply is what counts, and it is still the one turn.
    pub(super) fn note_ended_turn(&self, session_id: &str, payload: &Value) {
        let automations = self.automations_of_stops(AutomationSessionState::Ended);
        if automations.is_empty() {
            return;
        }
        let now = now_ms();
        let before = self.store().events.ended.get(session_id).cloned();
        let goes_on = payload.get("stop_hook_active") == Some(&Value::Bool(true));
        let at = before
            .as_ref()
            .map(|t| t.at)
            .filter(|at| goes_on || now - at < SAME_STOP_MS)
            .unwrap_or(now);
        let reply = payload
            .get("last_assistant_message")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let turn = if self.awaiting_of(session_id).is_some() {
            None
        } else {
            self.stop_event(session_id, AutomationSessionState::Ended, at, reply)
                .map(|e| EndedTurn {
                    at,
                    automations: automations
                        .iter()
                        .filter(|a| starts_on(a, &e))
                        .map(|a| a.id.clone())
                        .collect(),
                })
        };
        if turn == before {
            return;
        }
        let mut s = self.store();
        match turn {
            Some(t) => s.events.ended.insert(session_id.into(), t),
            None => s.events.ended.remove(session_id),
        };
        s.save_events();
    }

    /// A turn of the session started: how it stopped before is over.
    pub(super) fn forget_stopped_turn(&self, session_id: &str) {
        let mut s = self.store();
        let ended = s.events.ended.remove(session_id).is_some();
        let asked = s.events.asked.remove(session_id).is_some();
        if ended || asked {
            s.save_events();
        }
    }

    /// The question a session asks now, while it can be answered from Gasho.
    fn open_question_now(&self, session_id: &str) -> Option<OpenQuestion> {
        let r = self.question_of(session_id).filter(|r| r.unanswerable.is_none())?;
        let text = text_of(r.questions.as_deref()?);
        let in_transcript = self
            .busy
            .asked
            .lock()
            .unwrap()
            .get(session_id)
            .and_then(|a| a.question.clone());
        let call = in_transcript
            .filter(|q| asked_questions(&q.input).is_some_and(|x| text_of(&x) == text))
            .map(|q| q.tool_use_id);
        Some(OpenQuestion {
            // The transcript may not tell when.
            at: if r.at.0 > 0 { r.at.0 } else { now_ms() },
            text,
            request: (!r.id.starts_with(OPEN_QUESTION)).then_some(r.id),
            call,
        })
    }

    /// The question as it was first seen, with what is known of it now; kept so.
    fn known_question(&self, session_id: &str, q: OpenQuestion) -> OpenQuestion {
        let mut s = self.store();
        let before = s.events.asked.get(session_id).cloned();
        let known = match &before {
            Some(b) if b.same(&q) => OpenQuestion {
                at: b.at,
                text: q.text,
                request: q.request.or_else(|| b.request.clone()),
                call: q.call.or_else(|| b.call.clone()),
            },
            _ => q,
        };
        if before.as_ref() != Some(&known) {
            s.events.asked.insert(session_id.into(), known.clone());
            s.save_events();
        }
        known
    }

    /// The sessions that stopped and start an enabled automation not done with that yet, the oldest first.
    pub(super) fn stopped_sessions(&self, now: i64) -> Vec<Due> {
        let mut found: Vec<(Automation, Event)> = Vec::new();
        let on_question = self.automations_of_stops(AutomationSessionState::Question);
        if !on_question.is_empty() {
            let ids: Vec<String> = self.managed().all().map(|m| m.session_id.clone()).collect();
            for id in ids {
                let Some(q) = self.open_question_now(&id) else {
                    continue;
                };
                let q = self.known_question(&id, q);
                let Some(e) = self.stop_event(&id, AutomationSessionState::Question, q.at, &q.text) else {
                    continue;
                };
                for a in on_question.iter().filter(|a| starts_on(a, &e)) {
                    found.push((a.clone(), e.clone()));
                }
            }
        }
        let on_ended = self.automations_of_stops(AutomationSessionState::Ended);
        if !on_ended.is_empty() {
            let ended = self.store().events.ended.clone();
            for (id, turn) in ended {
                let Some(e) = self.stop_event(&id, AutomationSessionState::Ended, turn.at, "") else {
                    continue;
                };
                for a in on_ended.iter().filter(|a| turn.automations.contains(&a.id)) {
                    found.push((a.clone(), e.clone()));
                }
            }
        }
        let s = self.store();
        let mut due: Vec<Due> = found
            .into_iter()
            .filter(|(a, e)| {
                // What is done with is forgotten after KEPT_MS.
                e.at >= a.active_since.0.max(now - KEPT_MS) && !s.events.done.contains_key(&Events::key(&a.id, &e.key))
            })
            .map(|(a, e)| Due {
                automation: a.id,
                event: e,
            })
            .collect();
        due.sort_by_key(|d| d.event.at);
        due
    }

    /// Whether the session of `e` (one of stopped_sessions) still stands as it stopped: the same question is open, or
    /// no turn has started since and Claude is done. One that a Stop hook has go on is not done yet, and is looked at
    /// again.
    pub(super) async fn still_stopped(&self, e: &Event) -> bool {
        let Some(id) = e.session_id.as_deref() else {
            return false;
        };
        if e.state.as_deref() == Some(session_state_word(AutomationSessionState::Question)) {
            let Some(q) = self.open_question_now(id) else {
                return false;
            };
            return self
                .store()
                .events
                .asked
                .get(id)
                .is_some_and(|known| known.at == e.at && known.same(&q));
        }
        // None for a hibernated session: it has no Claude Code, and has not gone on.
        let pid = {
            let mg = self.managed();
            let Some(m) = mg.get(id) else {
                return false;
            };
            // A message from Gasho waits to be typed: the person has answered.
            if mg.pending_inputs(id) > 0 {
                return false;
            }
            m.hibernated.is_none().then_some(m.pid.0)
        };
        if let Some(pid) = pid
            && self.current_status(pid).await != Some(SessionStatus::Idle)
        {
            return false;
        }
        self.store().events.ended.get(id).is_some_and(|t| t.at == e.at)
    }
}
