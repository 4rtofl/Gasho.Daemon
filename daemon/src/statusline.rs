// What Claude Code reports to its status line, for the sessions Gasho starts: the context window and the Claude.ai
// plan's usage limits (statusline.ts). The relay (gasho-terminal-host statusline-relay) posts it to /statusline.
use gasho_protocol::{ContextWindow, Int, PlanLimits, UsageWindow};
use serde_json::Value;

use crate::util::{js_len, str_of};

/// What a status line update says about a session.
#[derive(Debug, PartialEq)]
pub struct StatusLineReport {
    pub session_id: String,
    pub context: Option<ContextWindow>,
    pub limits: Option<PlanLimits>,
}

/// A finite number from 0 to `max`.
fn count(v: Option<&Value>, max: f64) -> Option<f64> {
    v.and_then(Value::as_f64)
        .filter(|n| n.is_finite() && *n >= 0.0 && *n <= max)
}

/// `v && typeof v === "object"`: an object, or an array.
fn object(v: Option<&Value>) -> Option<&Value> {
    v.filter(|v| v.is_object() || v.is_array())
}

fn window_of(v: Option<&Value>, now: i64) -> Option<UsageWindow> {
    let w = object(v)?;
    let percent = count(w.get("used_percentage"), 1000.0)?;
    // Unix time in seconds; up to a year ahead.
    let resets_at = count(w.get("resets_at"), now as f64 / 1000.0 + 366.0 * 86_400.0)?;
    Some(UsageWindow {
        percent,
        resets_at: Int::from_f64(resets_at * 1000.0)?,
    })
}

/// The context window and the plan's limits in what the relay sent (`session_id`, `context_window` and
/// `rate_limits`). The context window counts once the session has replied (`current_usage`); before that, Claude Code
/// knows only its size. Its token counts are integers in the protocol: a fraction is rounded.
pub fn status_line_of(body: &Value, now: i64) -> Option<StatusLineReport> {
    object(Some(body))?;
    let session_id = str_of(body.get("session_id")).filter(|s| !s.is_empty() && js_len(s) <= 200)?;
    let mut report = StatusLineReport {
        session_id: session_id.to_string(),
        context: None,
        limits: None,
    };
    if let Some(c) = object(body.get("context_window"))
        && object(c.get("current_usage")).is_some()
    {
        let used = count(c.get("total_input_tokens"), 1e9);
        let size = count(c.get("context_window_size"), 1e9);
        let percent = count(c.get("used_percentage"), 100.0);
        if let (Some(used), Some(size), Some(percent)) = (used, size, percent)
            && size > 0.0
            && let (Some(used), Some(size)) = (Int::from_f64(used), Int::from_f64(size))
        {
            report.context = Some(ContextWindow {
                used,
                size,
                percent,
                at: Int(now),
            });
        }
    }
    if let Some(r) = object(body.get("rate_limits")) {
        let five_hour = window_of(r.get("five_hour"), now);
        let seven_day = window_of(r.get("seven_day"), now);
        if five_hour.is_some() || seven_day.is_some() {
            report.limits = Some(PlanLimits {
                five_hour,
                seven_day,
                at: Int(now),
            });
        }
    }
    Some(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const NOW: i64 = 1_764_547_200_000;

    #[test]
    fn reads_the_context_window_once_the_session_replied() {
        let body = json!({"session_id":"s","context_window":{"total_input_tokens":1000,"context_window_size":200000,"used_percentage":0.5,"current_usage":{}}});
        let r = status_line_of(&body, NOW).unwrap();
        assert_eq!(
            serde_json::to_value(r.context).unwrap(),
            json!({"used":1000,"size":200000,"percent":0.5,"at":NOW})
        );
        let before = json!({"session_id":"s","context_window":{"total_input_tokens":0,"context_window_size":200000,"used_percentage":0}});
        assert_eq!(status_line_of(&before, NOW).unwrap().context, None);
    }

    #[test]
    fn rounds_what_the_protocol_has_as_integers() {
        let body = json!({"session_id":"s","context_window":{"total_input_tokens":1000.6,"context_window_size":2e5,"used_percentage":1,"current_usage":{}}});
        let c = status_line_of(&body, NOW).unwrap().context.unwrap();
        assert_eq!((c.used, c.size), (Int(1001), Int(200_000)));
        let text = json!({"session_id":"s","context_window":{"total_input_tokens":"1000","context_window_size":2e5,"used_percentage":1,"current_usage":{}}});
        assert_eq!(status_line_of(&text, NOW).unwrap().context, None);
    }

    #[test]
    fn reads_the_limits() {
        let body = json!({"session_id":"s","rate_limits":{"five_hour":{"used_percentage":12.5,"resets_at":1764550000.4},"seven_day":{"used_percentage":-1,"resets_at":1}}});
        let l = status_line_of(&body, NOW).unwrap().limits.unwrap();
        assert_eq!(
            serde_json::to_value(l).unwrap(),
            json!({"fiveHour":{"percent":12.5,"resetsAt":1764550000400_i64},"at":NOW})
        );
        let far = json!({"session_id":"s","rate_limits":{"five_hour":{"used_percentage":1,"resets_at":9e12}}});
        assert_eq!(status_line_of(&far, NOW).unwrap().limits, None);
    }

    #[test]
    fn needs_a_session_id() {
        assert_eq!(status_line_of(&json!({"session_id":""}), NOW), None);
        assert_eq!(status_line_of(&json!({"session_id":"x".repeat(201)}), NOW), None);
        assert_eq!(status_line_of(&json!("s"), NOW), None);
    }

    // statusline.test.ts:47
    #[test]
    fn status_line_of_leaves_out_what_does_not_look_right() {
        let window = json!({
            "total_input_tokens": 45615,
            "total_output_tokens": 50,
            "context_window_size": 1000000,
            "current_usage": {"input_tokens": 2, "output_tokens": 50, "cache_creation_input_tokens": 17761, "cache_read_input_tokens": 27852},
            "used_percentage": 5,
            "remaining_percentage": 95
        });
        assert_eq!(status_line_of(&Value::Null, NOW), None);
        assert_eq!(status_line_of(&json!({"context_window": window}), NOW), None);
        assert_eq!(status_line_of(&json!({"session_id": "x".repeat(201)}), NOW), None);
        let mut odd_window = window.clone();
        odd_window["used_percentage"] = json!(140);
        let odd = json!({
            "session_id": "s1",
            "context_window": odd_window,
            "rate_limits": {"seven_day": {"used_percentage": "35", "resets_at": 1794988800}, "five_hour": {"used_percentage": 3}}
        });
        assert_eq!(
            status_line_of(&odd, NOW),
            Some(StatusLineReport {
                session_id: "s1".into(),
                context: None,
                limits: None
            })
        );
    }
}
