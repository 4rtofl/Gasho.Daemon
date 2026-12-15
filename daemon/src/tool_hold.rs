// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Holds a session's next tool call while gasho-daemon types a message into it as Claude works (tool-hold.ts of
// 4rtofl/Gasho.Legacy's gasho-daemon): a permission dialog that opens as Enter is pressed takes the Enter as a yes.
// Claude Code checks a tool call's permission only once its PreToolUse hooks have answered, so no dialog opens while
// gasho-daemon holds the answer to its PreToolUse. The times are given by the caller (Busy::now), so that the tests can
// move the clock.
use std::collections::{HashMap, HashSet};
use std::time::Duration;

use serde_json::Value;
use tokio::sync::oneshot;
use tokio::time::Instant;

/// How long a tool call may still open a permission dialog after its PreToolUse was answered: other PreToolUse hooks
/// may still run, and in auto mode a model decides on the permission first, which takes seconds.
pub const DIALOG_MAY_OPEN: Duration = Duration::from_secs(15);
/// How long after a PermissionRequest its dialog may not be drawn yet: Claude Code sends the hook as it opens it.
pub const DIALOG_DRAWN: Duration = Duration::from_secs(2);

/// A tool call waiting for a hold to end: its id (None without one), and the answer to its PreToolUse (always empty).
type Waiting = (Option<String>, oneshot::Sender<Option<Value>>);

struct Hold {
    /// Tells this hold from a later one of the same session (see release).
    nth: u64,
    waiting: Vec<Waiting>,
}

/// A hold of a session's tool calls (see ToolHold::hold).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HeldTools {
    pub nth: u64,
    /// When the hold ends by itself, still under the 5 s Claude Code waits for a hook.
    pub until: Instant,
}

#[derive(Default)]
pub struct ToolHold {
    /// Sessions whose hooks reach gasho-daemon, every one since a turn of theirs began: a UserPromptSubmit came.
    seen: HashSet<String>,
    /// By session: the tool calls answered (by their tool_use_id), and until when each may open a dialog.
    calls: HashMap<String, HashMap<String, Instant>>,
    /// By session: until when a dialog that has just opened may not be drawn yet.
    drawing: HashMap<String, Instant>,
    holds: HashMap<String, Hold>,
    unnamed: u64,
    holds_made: u64,
}

fn str_at<'a>(p: &'a Value, key: &str) -> Option<&'a str> {
    p.get(key).and_then(Value::as_str)
}

impl ToolHold {
    /// A hook other than PreToolUse.
    pub fn observe(&mut self, p: &Value, now: Instant) {
        let Some(id) = str_at(p, "session_id").filter(|s| !s.is_empty()) else {
            return;
        };
        match str_at(p, "hook_event_name") {
            Some("UserPromptSubmit") => {
                self.seen.insert(id.into());
            }
            Some("PostToolUse" | "PostToolUseFailure") => {
                if let (Some(call), Some(calls)) = (str_at(p, "tool_use_id"), self.calls.get_mut(id)) {
                    calls.remove(call);
                }
            }
            Some("PermissionRequest") => {
                self.drawing.insert(id.into(), now + DIALOG_DRAWN);
            }
            Some("SessionEnd") => {
                self.seen.remove(id);
                self.calls.remove(id);
                self.drawing.remove(id);
            }
            _ => {}
        }
    }

    /// A PreToolUse: the answer (with no decision) comes at once, or when the hold on its session ends.
    pub fn pre_tool_use(&mut self, p: &Value, now: Instant) -> oneshot::Receiver<Option<Value>> {
        let (tx, rx) = oneshot::channel();
        let id = str_at(p, "session_id").filter(|s| !s.is_empty());
        let call = str_at(p, "tool_use_id").map(String::from);
        match id.and_then(|id| self.holds.get_mut(id)) {
            Some(h) => h.waiting.push((call, tx)),
            None => {
                let _ = tx.send(None);
                if let Some(id) = id {
                    self.answered(id, call, now);
                }
            }
        }
        rx
    }

    /// A tool call of the session has been answered: it may open a dialog for a while. Without an id, its end cannot
    /// be told: it is taken as able to open a dialog for as long as any call.
    fn answered(&mut self, session_id: &str, call: Option<String>, now: Instant) {
        let key = call.unwrap_or_else(|| {
            self.unnamed += 1;
            format!("unnamed-{}", self.unnamed)
        });
        self.calls
            .entry(session_id.into())
            .or_default()
            .insert(key, now + DIALOG_MAY_OPEN);
    }

    /// Holds the session's next tool calls for `ms` at most, if no dialog can open meanwhile: its hooks reach
    /// gasho-daemon, and none of its tool calls may still open one. None when it cannot hold. The caller ends the hold
    /// (release) once `until` has come, if not before.
    pub fn hold(&mut self, session_id: &str, ms: Duration, now: Instant) -> Option<HeldTools> {
        if self.holds.contains_key(session_id) || !self.quiet(session_id, now) {
            return None;
        }
        self.holds_made += 1;
        let nth = self.holds_made;
        self.holds.insert(
            session_id.into(),
            Hold {
                nth,
                waiting: Vec::new(),
            },
        );
        Some(HeldTools { nth, until: now + ms })
    }

    /// Ends a hold: the tool calls that waited go on. Returns how many waited (0 when the hold had ended already).
    pub fn release(&mut self, session_id: &str, held: HeldTools, now: Instant) -> usize {
        if self.holds.get(session_id).is_none_or(|h| h.nth != held.nth) {
            return 0;
        }
        let h = self.holds.remove(session_id).expect("the hold");
        let n = h.waiting.len();
        for (call, tx) in h.waiting {
            let _ = tx.send(None);
            self.answered(session_id, call, now);
        }
        n
    }

    fn quiet(&mut self, session_id: &str, now: Instant) -> bool {
        if !self.seen.contains(session_id) || self.drawing.get(session_id).is_some_and(|d| *d > now) {
            return false;
        }
        let Some(calls) = self.calls.get_mut(session_id) else {
            return true;
        };
        if calls.values().any(|until| *until > now) {
            return false;
        }
        calls.clear();
        true
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const SID: &str = "s1";

    fn hook(name: &str, call: Option<&str>) -> Value {
        let mut v = json!({ "hook_event_name": name, "session_id": SID });
        if let Some(c) = call {
            v["tool_use_id"] = json!(c);
        }
        v
    }

    #[test]
    fn a_hold_needs_the_hooks_seen_and_no_tool_call_or_dialog_that_may_still_open_one() {
        let mut t = ToolHold::default();
        let mut now = Instant::now();
        let ms = Duration::from_secs(3);
        // No hook seen since a turn began: they may not reach gasho-daemon.
        assert_eq!(t.hold(SID, ms, now), None);
        t.observe(&hook("UserPromptSubmit", None), now);
        // A tool call has gone on to its permission check.
        let mut rx = t.pre_tool_use(&hook("PreToolUse", Some("t1")), now);
        assert!(rx.try_recv().is_ok());
        assert_eq!(t.hold(SID, ms, now), None);
        t.observe(&hook("PostToolUse", Some("t1")), now);
        let held = t.hold(SID, ms, now).unwrap();
        assert_eq!(held.until, now + ms);
        // One hold at a time; a tool call waits for it to end.
        assert_eq!(t.hold(SID, ms, now), None);
        let mut waiting = t.pre_tool_use(&hook("PreToolUse", Some("t2")), now);
        assert!(waiting.try_recv().is_err());
        assert_eq!(t.release(SID, held, now), 1);
        assert!(waiting.try_recv().is_ok());
        assert_eq!(t.release(SID, held, now), 0);
        // That call can open a dialog for a while, even without its end.
        now += DIALOG_MAY_OPEN - Duration::from_millis(1);
        assert_eq!(t.hold(SID, ms, now), None);
        now += Duration::from_millis(1);
        let held = t.hold(SID, ms, now).unwrap();
        t.release(SID, held, now);
        // A dialog that has just opened may not be drawn yet.
        t.observe(&hook("PermissionRequest", None), now);
        assert_eq!(t.hold(SID, ms, now), None);
        now += DIALOG_DRAWN;
        assert!(t.hold(SID, ms, now).is_some());
        // Another session's tool calls never wait.
        let mut other = t.pre_tool_use(&json!({ "hook_event_name": "PreToolUse", "session_id": "s2" }), now);
        assert!(other.try_recv().is_ok());
    }
}
