// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What the screens are told of the sessions of subtasks (SessionInfo.subtask; 4rtofl/Gasho.Epic#1941): whose subtask
// each has, by what it was given (reroute.rs), and how its last turn ended. That is what orchestration_collect would
// tell (collect.rs), which reads the conversation for it: so it is looked for once a turn, when the sessions are sent
// with the turn over, and kept with what the session was given. A hook does not do for when: Claude Code runs none as
// the person stops it.
use std::sync::{Arc, Weak};
use std::time::Duration;

use gasho_protocol::{SessionInfo, SessionSubtaskOutcome};

use super::super::Daemon;
use super::collect::{LOOK_EVERY, State, state_of};

/// How long after a turn is over it is looked at: how it ended is written at about that time.
const WRITTEN_AFTER: Duration = Duration::from_millis(300);

impl Daemon {
    /// Marks those of subtasks among the sessions, as they are sent.
    pub(crate) fn with_subtasks(&self, sessions: &mut [SessionInfo]) {
        for i in sessions {
            let goes_on = state_of(i).is_some();
            i.subtask = self.reroutes.mark(&i.session_id);
            if let Some(s) = i.subtask.as_mut().filter(|_| goes_on) {
                s.outcome = None;
            }
        }
    }

    /// `sessions` are about to be sent: has how the last turn ended looked for of each subtask that does not tell it
    /// though its turn is over, and forgets that of those that go on.
    pub(crate) fn see_subtasks(&self, sessions: &[SessionInfo]) {
        for i in sessions {
            let Some(s) = i.subtask.as_ref().filter(|s| s.replaced_by.is_none()) else {
                continue;
            };
            let id = &i.session_id;
            if state_of(i).is_some() {
                self.reroutes.keep_outcome(id, None);
            } else if s.outcome.is_none()
                && let Some(d) = self.me.get().and_then(Weak::upgrade)
                && self.reroutes.look(id)
            {
                tokio::spawn(d.see_outcome(id.clone()));
            }
        }
    }

    /// Looks for how the last turn of the session `id` ended until that is known or it goes on, and tells the screens.
    async fn see_outcome(self: Arc<Self>, id: String) {
        tokio::time::sleep(WRITTEN_AFTER).await;
        loop {
            let turn = self.reroutes.turn(&id);
            let info = self.plugin_sessions().into_iter().find(|s| s.session_id == id);
            let over = |i: &SessionInfo| state_of(i).is_none() && self.reroutes.now(&id) == id;
            let Some(info) = info.filter(over) else {
                break;
            };
            let outcome = match self.state_at_end(&info).await {
                State::Working | State::Waiting(_) => {
                    tokio::time::sleep(LOOK_EVERY).await;
                    continue;
                }
                State::Done(_) => SessionSubtaskOutcome::Done,
                State::Cut(..) | State::Failed(_) => SessionSubtaskOutcome::Failed,
            };
            if self.reroutes.ended(&id, turn, outcome) {
                break;
            }
        }
        self.reroutes.looked(&id);
        // Also when it goes on: a turn that was over again before this let go of it has not been looked at.
        self.emit_sessions();
    }
}
