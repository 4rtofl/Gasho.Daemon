// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The sample messages to send at a time of the mocks (4rtofl/Gasho.Epic#849; docs/mock-agents.md): one waiting, one
// that failed because gasho-daemon was stopped at its time, and one whose session was not there, put back at each
// start with the same ids, so that the screens of the scheduled messages have each state to show on the verification
// stage. They go to the sample conversation of Claude Code (opened, it is that session), and the last to a session that
// is never there.
use std::path::Path;

use gasho_protocol::{Int, ScheduledMessage, ScheduledMessageState};

use super::SAMPLE_CLAUDE;
use super::reactions::SAMPLE_PREFIX;
use crate::daemon::scheduled::{NO_SESSION, STOPPED};

const HOUR: i64 = 3600 * 1000;
const QUARTER: i64 = 15 * 60 * 1000;

fn message(id: &str, session_id: &str, text: &str, send_at: i64, now: i64) -> ScheduledMessage {
    ScheduledMessage {
        id: format!("{SAMPLE_PREFIX}{id}"),
        session_id: session_id.into(),
        text: text.into(),
        send_at: Int(send_at),
        created_at: Int(now - 26 * HOUR),
        state: ScheduledMessageState::Waiting,
        error: None,
    }
}

fn failed(mut m: ScheduledMessage, why: &str) -> ScheduledMessage {
    m.state = ScheduledMessageState::Failed;
    m.error = Some(why.into());
    m
}

/// The samples, as of `now`.
fn samples(now: i64) -> Vec<ScheduledMessage> {
    // On a quarter of an hour, as the screens offer them.
    let next_day = (now + 24 * HOUR).div_euclid(QUARTER) * QUARTER;
    vec![
        message(
            "scheduled-waiting",
            SAMPLE_CLAUDE,
            "使用量が戻ったので、続きをお願いします。",
            next_day,
            now,
        ),
        failed(
            message(
                "scheduled-stopped",
                SAMPLE_CLAUDE,
                "朝の結果をまとめてください。",
                now - 2 * HOUR,
                now,
            ),
            STOPPED,
        ),
        failed(
            message(
                "scheduled-no-session",
                &format!("{SAMPLE_PREFIX}session-gone"),
                "レビューの指摘を直してください。",
                now - 5 * HOUR,
                now,
            ),
            NO_SESSION,
        ),
    ]
}

/// Puts the samples back in `file` (gasho-daemon's scheduled-messages.json), in place of those of an earlier start;
/// the messages made meanwhile stay.
pub fn put_sample_messages(file: &Path) -> Result<(), String> {
    let kept: Vec<ScheduledMessage> = match std::fs::read_to_string(file) {
        Ok(text) => serde_json::from_str(&text).map_err(|e| format!("{}: {e}", file.display()))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(format!("{}: {e}", file.display())),
    };
    let mut list = samples(crate::util::now_ms());
    list.extend(kept.into_iter().filter(|m| !m.id.starts_with(SAMPLE_PREFIX)));
    let text = serde_json::to_string(&list).map_err(|e| e.to_string())?;
    crate::terminal::write_private(file, &format!("{text}\n")).map_err(|e| format!("{}: {e}", file.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::scheduled::Scheduled;

    #[test]
    fn the_samples_are_put_back_at_each_start_beside_the_messages_made_and_load_in_each_state() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("scheduled-messages.json");
        put_sample_messages(&file).unwrap();
        let mut made = samples(0).remove(0);
        made.id = "made".into();
        let mut list: Vec<ScheduledMessage> = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        list.push(made);
        std::fs::write(&file, serde_json::to_string(&list).unwrap()).unwrap();
        put_sample_messages(&file).unwrap();

        let loaded = Scheduled::load(file, crate::util::now_ms()).list();
        let states: Vec<(&str, ScheduledMessageState, Option<&str>)> = loaded
            .iter()
            .map(|m| (m.id.as_str(), m.state, m.error.as_deref()))
            .collect();
        assert_eq!(
            states,
            [
                ("mock-scheduled-waiting", ScheduledMessageState::Waiting, None),
                ("mock-scheduled-stopped", ScheduledMessageState::Failed, Some(STOPPED)),
                (
                    "mock-scheduled-no-session",
                    ScheduledMessageState::Failed,
                    Some(NO_SESSION)
                ),
                ("made", ScheduledMessageState::Failed, Some(STOPPED)),
            ]
        );
        assert_eq!(*loaded[0].send_at % QUARTER, 0);
    }
}
