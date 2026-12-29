// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The usage limits of the mock agents (4rtofl/Gasho.Daemon#511): a step Limit of a scenario marks the limit of the model
// it runs on as nearly used up, or used up, in the mocks' folder, and every mock tells its usage by that mark until the
// limit is reset, a few minutes later. One limit is marked at a time: with another's used up, a step that would stop at
// its own goes on, as the session does that takes over from the one that stopped.
use std::path::Path;

use serde::{Deserialize, Serialize};

const FILE: &str = "limit.json";
/// How long after it was marked a limit is reset: long enough to look at, short enough to try it again.
pub const RESETS_MS: i64 = 5 * 60_000;

pub const CODEX: &str = "codex";
pub const AGY: &str = "antigravity";
pub const QWEN: &str = "qwen";

/// What Codex's mock ends a turn with that stops at its limit.
pub const CODEX_TEXT: &str = "You've hit your usage limit. Try again later.";
/// The same of Qwen Code's: its own words before those of the server of its model.
pub const QWEN_TEXT: &str = "Quota exhausted: Your weekly quota has been exceeded. It will reset at a later time.";

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Limit {
    /// Nearly used up: the turn goes on.
    Near,
    /// Used up: the turn stops, as the agent's do.
    Reached,
}

#[derive(Debug, Deserialize, Serialize)]
struct Mark {
    /// CODEX, AGY, QWEN, or one of Claude Code's (Claude::who).
    who: String,
    percent: u64,
    resets_at: i64,
}

fn mark(home: &Path, now: i64) -> Option<Mark> {
    let text = std::fs::read(home.join(FILE)).ok()?;
    serde_json::from_slice(&text).ok().filter(|m: &Mark| m.resets_at > now)
}

/// The share (%) of the limit of `who` that is marked as used, and when it is reset (ms); none when it is not marked.
pub fn used(home: &Path, who: &str, now: i64) -> Option<(u64, i64)> {
    mark(home, now)
        .filter(|m| m.who == who)
        .map(|m| (m.percent, m.resets_at))
}

/// Does a step Limit of `who`: when the turn stops there, when the limit is reset (ms).
pub fn step(home: &Path, who: &str, limit: Limit, now: i64) -> Option<i64> {
    if limit == Limit::Reached && mark(home, now).is_some_and(|m| m.percent >= 100 && m.who != who) {
        return None;
    }
    let m = Mark {
        who: who.into(),
        percent: if limit == Limit::Near { 96 } else { 100 },
        resets_at: now + RESETS_MS,
    };
    let _ = super::write_file(&home.join(FILE), &serde_json::to_string(&m).unwrap_or_default());
    (limit == Limit::Reached).then_some(m.resets_at)
}

/// A limit of Claude Code's: the week of Opus's or Sonnet's, or the 5 hours of all.
pub struct Claude {
    pub who: &'static str,
    /// As rate_limit_info names it (rateLimitType).
    pub kind: &'static str,
    /// As the message calls it ("You've hit your … limit").
    pub name: &'static str,
}

impl Claude {
    /// The one that the model `id` stops at.
    pub fn of(id: &str) -> Claude {
        let (who, kind, name) = if id.contains("opus") {
            ("claude-opus", "seven_day_opus", "Opus")
        } else if id.contains("sonnet") {
            ("claude-sonnet", "seven_day_sonnet", "Sonnet")
        } else {
            ("claude", "five_hour", "session")
        };
        Claude { who, kind, name }
    }
}

/// What agy's mock says last in a turn that stops at its limit, `left` ms before it is reset: as agy 1.6.4 did, which
/// ends such a turn without an error.
pub fn agy_text(left: i64) -> String {
    let s = left / 1000;
    format!(
        "\n⚠ Individual quota reached. Please upgrade your subscription to increase your limits. Resets in {}h{}m{}s.\n",
        s / 3600,
        s / 60 % 60,
        s % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    // 4rtofl/Gasho.Daemon#511
    #[test]
    fn a_limit_is_marked_until_it_is_reset_and_another_model_goes_on_past_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let opus = Claude::of("claude-opus-5-5").who;
        assert_eq!(used(home, opus, 0), None);
        assert_eq!(step(home, opus, Limit::Near, 1000), None);
        assert_eq!(used(home, opus, 1000), Some((96, 1000 + RESETS_MS)));
        // Near is no reason for another to go on.
        assert_eq!(step(home, AGY, Limit::Reached, 2000), Some(2000 + RESETS_MS));
        assert_eq!((used(home, opus, 2000), used(home, AGY, 2000).unwrap().0), (None, 100));
        assert_eq!(step(home, CODEX, Limit::Reached, 3000), None);
        assert_eq!(step(home, AGY, Limit::Reached, 3000), Some(3000 + RESETS_MS));
        let later = 3000 + RESETS_MS;
        assert_eq!(used(home, AGY, later), None);
        assert_eq!(step(home, CODEX, Limit::Reached, later), Some(later + RESETS_MS));
        // As the real ones are told from other failures.
        let hit = crate::orchestration::limits::antigravity_hit(&agy_text(RESETS_MS), 7).unwrap();
        assert_eq!(hit.resets_at, Some(7 + RESETS_MS));
    }
}
