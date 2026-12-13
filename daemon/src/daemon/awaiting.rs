// What a session waits for before it goes on by itself (SessionInfo.awaiting; 4rtofl/Gasho.Epic#548), for the Beta
// feature activity-while-working. The agent says it with `gasho-daemon session wait --for … --then …` when it ends its
// turn to go on later by itself, and the screen then shows the turn as still at work, not as done. Gasho reads nothing
// of what the agent wrote: only whether it said so.
//
// Claude Code's sessions say it on the control socket (session.wait, with the caller's id). Codex's sandbox does not
// reach the control socket, and agy gives its commands no id of the conversation: for those, the command itself, as
// Codex's commandExecution or agy's tool_call has it, says it (wait_of_command), whether it ran or failed.
//
// What a session waits for is forgotten when its next turn starts: an input of the person's, or a notification the
// agent goes on with (UserPromptSubmit, which Codex's and agy's sessions also tell).
use std::collections::HashMap;
use std::sync::Mutex;

use gasho_protocol::{Int, SessionAwaiting, SessionInfo};

use super::Daemon;
use super::beta::ACTIVITY_WHILE_WORKING;
use crate::log;
use crate::util::now_ms;

/// At most this much of `--for` and `--then` is kept: they are a line of the screen.
const MAX_TEXT: usize = 500;

/// What each session waits for, by its id.
#[derive(Default)]
pub(crate) struct Awaiting(Mutex<HashMap<String, SessionAwaiting>>);

/// `--for` and `--then` of `gasho-daemon session wait`, as the command a session of Codex or agy ran has them: the
/// command must begin with the words `gasho-daemon session wait` (gasho-daemon by any path) and be one command (no
/// `&&`, `;`, `|`). A command that only has those words somewhere inside it is not one.
pub(crate) fn wait_of_command(command: &str) -> Option<(String, String)> {
    let words = shlex::split(command)?;
    if words
        .iter()
        .any(|w| matches!(w.as_str(), "&&" | "||" | ";" | "|" | "&"))
    {
        return None;
    }
    let program = words.first()?;
    if program.rsplit('/').next() != Some("gasho-daemon") || words.get(1..3) != Some(&["session".into(), "wait".into()])
    {
        return None;
    }
    let rest = &words[3..];
    let value = |name: &str| {
        let i = rest.iter().position(|w| w == name)?;
        rest.get(i + 1).filter(|v| !v.starts_with("--")).cloned()
    };
    Some((value("--for")?, value("--then")?))
}

fn clipped(text: &str) -> String {
    crate::util::clip(text.trim(), MAX_TEXT)
}

impl Daemon {
    /// The session says what it waits for (session.wait, or the command of a session of Codex or agy). Refused while
    /// the Beta feature is disabled, and for a session that Gasho did not start.
    pub(crate) fn set_awaiting(&self, session_id: &str, waits_for: &str, then: &str) -> Result<(), String> {
        if !self.beta_enabled(ACTIVITY_WHILE_WORKING) {
            return Err(format!(
                "the Beta feature {ACTIVITY_WHILE_WORKING} is not enabled: nothing is shown of the wait"
            ));
        }
        if waits_for.trim().is_empty() || then.trim().is_empty() {
            return Err("session wait needs --for and --then, neither empty".into());
        }
        let known = self.managed().has(session_id)
            || self.codex.sessions().iter().any(|s| s.session_id == session_id)
            || self.antigravity.sessions().iter().any(|s| s.session_id == session_id);
        if !known {
            return Err(format!("{session_id} is not a session that Gasho started"));
        }
        let awaiting = SessionAwaiting {
            for_: clipped(waits_for),
            then: clipped(then),
            at: Int(now_ms()),
        };
        log!("{session_id} waits for: {}", awaiting.for_);
        self.awaiting.0.lock().unwrap().insert(session_id.into(), awaiting);
        self.emit_sessions();
        Ok(())
    }

    /// A command that a session of Codex or agy started: `gasho-daemon session wait` says what it waits for.
    pub(crate) fn command_started(&self, session_id: &str, command: &str) {
        let Some((waits_for, then)) = wait_of_command(command) else {
            return;
        };
        if let Err(e) = self.set_awaiting(session_id, &waits_for, &then) {
            log!("{session_id} ran gasho-daemon session wait, which is not taken: {e}");
        }
    }

    /// A turn of the session started: what it waited for has come, or the person went on.
    pub(crate) fn turn_started(&self, session_id: &str) {
        if self.awaiting.0.lock().unwrap().remove(session_id).is_some() {
            self.emit_sessions();
        }
    }

    /// What the sessions wait for, as they are sent: none while the Beta feature is disabled.
    pub(crate) fn with_awaiting(&self, sessions: &mut [SessionInfo]) {
        let on = self.beta_enabled(ACTIVITY_WHILE_WORKING);
        let awaiting = self.awaiting.0.lock().unwrap();
        for i in sessions.iter_mut() {
            i.awaiting = on.then(|| awaiting.get(&i.session_id).cloned()).flatten();
        }
    }

    /// What the session waits for now (`gasho-daemon session list --json`).
    pub(crate) fn awaiting_of(&self, session_id: &str) -> Option<SessionAwaiting> {
        if !self.beta_enabled(ACTIVITY_WHILE_WORKING) {
            return None;
        }
        self.awaiting.0.lock().unwrap().get(session_id).cloned()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::beta::ACTIVITY_WHILE_WORKING;
    use super::super::new_session_for_tests;
    use super::super::trial::tests::make;
    use super::wait_of_command;
    use crate::managed::ManagedSession;

    #[tokio::test]
    async fn a_session_that_says_what_it_waits_for_shows_it_until_its_next_turn_starts_while_the_beta_feature_is_enabled()
     {
        let dir = tempfile::tempdir().unwrap();
        let (d, _sent) = make(dir.path());
        d.managed().add(ManagedSession::new("s1", "t", 1, "/w", "s1"));
        let wait = json!({ "op": "session.wait", "sessionId": "s1", "for": "CI の結果", "then": "落ちたら直す" });
        let shown = |d: &super::Daemon| {
            let mut one = [new_session_for_tests("s1", "/w")];
            d.with_awaiting(&mut one);
            one[0].awaiting.clone().map(|a| (a.for_, a.then))
        };
        let pair = Some(("CI の結果".to_string(), "落ちたら直す".to_string()));

        // Off (Stable): refused, and nothing is shown.
        let r = d.on_control(wait.clone()).await;
        assert_eq!(r["ok"], json!(false));
        assert!(r["error"].as_str().unwrap().contains(ACTIVITY_WHILE_WORKING));
        assert_eq!(shown(&d), None);

        d.on_beta(vec![ACTIVITY_WHILE_WORKING.into()]);
        assert_eq!(d.on_control(wait.clone()).await, json!({ "ok": true }));
        assert_eq!(shown(&d), pair);
        let listed = d.control_sessions();
        assert_eq!(listed[0]["awaiting"]["for"], json!("CI の結果"));
        assert!(listed[0]["awaiting"]["at"].as_i64().unwrap() > 0);
        // Only for a session Gasho started.
        let r = d
            .on_control(json!({ "op": "session.wait", "sessionId": "x", "for": "a", "then": "b" }))
            .await;
        assert_eq!(r["ok"], json!(false));

        // Another hook of the same turn leaves it; the next turn (a notification the agent goes on with) clears it.
        let hook = |event: &str| json!({ "hook_event_name": event, "session_id": "s1", "cwd": "/w", "prompt": "<task-notification>…" });
        d.on_hook(&hook("Stop"));
        assert_eq!(shown(&d), pair);
        d.on_hook(&hook("UserPromptSubmit"));
        assert_eq!(shown(&d), None);
        assert!(d.control_sessions()[0].get("awaiting").is_none());

        // A session of Codex or agy says it with the command it ran; any other command says nothing.
        d.command_started("s1", "gasho-daemon session list");
        assert_eq!(shown(&d), None);
        d.command_started("s1", "gasho-daemon session wait --for 'CI の結果' --then 落ちたら直す");
        assert_eq!(shown(&d), pair);

        // Disabled again: not shown, though kept until the next turn.
        d.on_beta(vec![]);
        assert_eq!(shown(&d), None);
        assert!(d.control_sessions()[0].get("awaiting").is_none());
    }

    // The mocks (mock_agents/) say what they wait for as the real agents do: Claude Code's on the control socket
    // (session.wait, as `gasho-daemon session wait` sends it), Codex's and agy's with the command as gasho-daemon reads
    // it from their commandExecution and tool_call. Each is shown, until the next turn starts.
    #[tokio::test]
    async fn what_the_mocks_wait_for_is_shown_as_what_the_real_agents_wait_for() {
        use crate::mock_agents::scenario::{self, Agent, Step};
        let dir = tempfile::tempdir().unwrap();
        let (d, _sent) = make(dir.path());
        d.managed().add(ManagedSession::new("s1", "t", 1, "/w", "s1"));
        d.on_beta(vec![ACTIVITY_WHILE_WORKING.into()]);
        let shown = |d: &super::Daemon| {
            let mut one = [new_session_for_tests("s1", "/w")];
            d.with_awaiting(&mut one);
            one[0].awaiting.clone().map(|a| (a.for_, a.then))
        };
        let mut seen = 0;
        for agent in Agent::ALL {
            for s in scenario::all().offered(agent) {
                for step in &s.steps {
                    let Step::Wait { waits_for, then } = step else { continue };
                    let command = scenario::wait_command(waits_for, then);
                    match agent {
                        Agent::Claude => {
                            let r = d.on_control(crate::control::wait_request("s1", waits_for, then)).await;
                            assert_eq!(r, json!({ "ok": true }));
                        }
                        Agent::Codex => {
                            let item = crate::mock_agents::codex::command_item("i1", &command, "/w", "", "inProgress");
                            d.command_started("s1", &crate::codex_sessions::command_of(&item).unwrap());
                        }
                        Agent::Antigravity => {
                            let call = crate::mock_agents::agy::tool_call("c1", &command, "pending");
                            d.command_started("s1", &crate::antigravity::command_line(&call).unwrap());
                        }
                    }
                    assert_eq!(shown(&d), pair(waits_for, then), "{agent:?} {}", s.id);
                    d.turn_started("s1");
                    assert_eq!(shown(&d), None);
                    seen += 1;
                }
            }
        }
        // The scenario "wait", in each agent.
        assert_eq!(seen, 3);
    }

    fn pair(a: &str, b: &str) -> Option<(String, String)> {
        Some((a.into(), b.into()))
    }

    #[test]
    fn a_wait_is_a_command_that_begins_with_gasho_daemon_session_wait() {
        assert_eq!(
            wait_of_command("gasho-daemon session wait --for 'CI の結果' --then 'PR を直す'"),
            pair("CI の結果", "PR を直す")
        );
        assert_eq!(
            wait_of_command("/home/u/.local/bin/gasho-daemon session wait --then \"直す\" --for \"CI\""),
            pair("CI", "直す")
        );
        // Both are needed.
        assert_eq!(wait_of_command("gasho-daemon session wait --for CI"), None);
        assert_eq!(wait_of_command("gasho-daemon session wait --for --then x"), None);
        // Not the command itself.
        assert_eq!(wait_of_command("echo gasho-daemon session wait --for a --then b"), None);
        assert_eq!(
            wait_of_command("cd /w && gasho-daemon session wait --for a --then b"),
            None
        );
        assert_eq!(
            wait_of_command("gasho-daemon session wait --for a --then b && rm -rf x"),
            None
        );
        assert_eq!(wait_of_command("gasho-daemon session list"), None);
        assert_eq!(wait_of_command("my-gasho-daemon session wait --for a --then b"), None);
        assert_eq!(wait_of_command("gasho-daemon session wait --for 'a --then b"), None);
    }
}
