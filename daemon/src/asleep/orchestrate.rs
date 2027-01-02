// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// An input's `orchestration: true` to a session of Claude Code started without the orchestration tools
// (4rtofl/Gasho.Daemon#585). Claude Code takes MCP servers only as it starts, so the session is hibernated and brought
// back with them, as a switch of account does (switch.rs), before the input is typed.
use std::sync::Arc;

use crate::daemon::Daemon;
use crate::hibernate::{HibernateFacts, SWITCH_IN_TURN, SWITCH_NO_MODE, SWITCH_OLD_TERMINAL, switch_refused};
use crate::launch::error;
use crate::log;
use crate::managed::ManagedSession;
use crate::orchestration::Switched;
use crate::sessions::read_registry;
use crate::transcript::find_transcript;

const NOT_HIBERNATED: &str = "セッションを休止できなかったため、開き直していません。";

/// What switch_refused says of a switch of account, said of the tools.
fn why(refused: &'static str) -> &'static str {
    match refused {
        SWITCH_IN_TURN => "作業中か、確認を待っています。待ち状態になってから、もう一度オンにしてください。",
        SWITCH_OLD_TERMINAL => "古い gasho-daemon が zellij で起動したセッションは、開き直せません。",
        SWITCH_NO_MODE => "Claude Code の画面から許可のモードを読めないため、開き直せません。",
        other => other,
    }
}

impl ManagedSession {
    /// The session, hibernated, comes back with the orchestration tools. One gone on with keeps the instructions of its
    /// start, so the rule on them is told with its next message; one started anew has it in them.
    pub(crate) fn give_orchestration(&mut self) {
        let anew = self.hibernated.as_ref().is_some_and(|h| h.unused == Some(true));
        self.orchestration = true;
        self.switched = if anew { Switched::default() } else { Switched::GIVEN };
    }
}

impl Daemon {
    /// Gives the session the orchestration tools that its next input asks for: why not, if it cannot be, with the
    /// session as it was (hibernated, when it does not come back even so) and nothing asking for them any more.
    pub(crate) async fn give_orchestration(self: &Arc<Self>, id: &str) -> Result<(), String> {
        let given = self.come_back_with_orchestration(id).await;
        if let Err(why) = &given {
            log!(
                "{} ({id}) goes on without the orchestration tools: {why}",
                self.session_label(id)
            );
            self.managed().ask_no_orchestration(id);
            self.save_managed().await;
        }
        given
    }

    async fn come_back_with_orchestration(self: &Arc<Self>, id: &str) -> Result<(), String> {
        let Some((cwd, pid)) = self.managed().get(id).map(|m| (m.cwd.clone(), m.pid.0)) else {
            return Err(NOT_HIBERNATED.into());
        };
        // Its own state is read now: the list may not have heard yet that its turn ended. The inputs that wait are
        // typed once it is back.
        let claude_status = read_registry(&self.cfg.claude_dir, gasho_protocol::Int(pid))
            .await
            .and_then(|r| r.status);
        let refused = |f: &HibernateFacts| {
            switch_refused(&HibernateFacts {
                resumable: true,
                status: "idle".into(),
                claude_status: claude_status.clone(),
                pending_inputs: 0,
                ..f.clone()
            })
        };
        let mode = self.ready_to_switch(id, refused).await.map_err(why)?;
        let followed = self
            .conversation_state(id)
            .await
            .is_some_and(|c| c.transcript.is_some());
        let unused = !followed && find_transcript(&self.cfg.claude_dir, id).await.is_none();
        // Between the two, it would show as one that sleeps.
        let _starting = self.launched.starting.begin(&cwd);
        self.hibernate_with(id, mode, |m| {
            if let Some(h) = m.hibernated.as_mut() {
                h.unused = unused.then_some(true);
            }
            m.give_orchestration();
        })
        .await;
        let hibernated = self.managed().get(id).is_some_and(|m| m.hibernated.is_some());
        let woken = if hibernated {
            self.wake(id).await
        } else {
            error(NOT_HIBERNATED)
        };
        if woken.ok {
            log!("{} ({id}) goes on with the orchestration tools", self.session_label(id));
            return Ok(());
        }
        if let Some(m) = self.managed().get_mut(id) {
            m.orchestration = false;
            m.switched = Switched::default();
        }
        // Its `resumeError` says why not, when it does not.
        self.wake(id).await;
        Err(woken.error.unwrap_or_default())
    }
}
