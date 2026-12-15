// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What Claude Code reports to its status line, for the sessions Gasho starts: the context window, the Claude.ai plan's
// usage limits (statusline.ts) and whether fast mode is on. The relay (gasho-terminal-host statusline-relay) posts it
// to /statusline.
use gasho_protocol::{ContextWindow, Int, PlanLimits, UsageWindow};
use serde_json::Value;

use crate::util::{js_len, str_of};

/// What a status line update says about a session.
#[derive(Debug, PartialEq)]
pub struct StatusLineReport {
    pub session_id: String,
    pub context: Option<ContextWindow>,
    pub limits: Option<PlanLimits>,
    /// `fast_mode`: whether fast mode is on for the session.
    pub fast: Option<bool>,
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
/// knows only its size. The tokens in it are the latest reply's input, cache writes and cache reads (`current_usage`).
/// Its share is those tokens over `context_window_size`, rounded to a whole number as Claude Code rounds; not
/// `used_percentage`, which is of the auto-compact window when there is one. Its token counts are integers in the
/// protocol: a fraction is rounded.
pub fn status_line_of(body: &Value, now: i64) -> Option<StatusLineReport> {
    object(Some(body))?;
    let session_id = str_of(body.get("session_id")).filter(|s| !s.is_empty() && js_len(s) <= 200)?;
    let mut report = StatusLineReport {
        session_id: session_id.to_string(),
        context: None,
        limits: None,
        fast: body.get("fast_mode").and_then(Value::as_bool),
    };
    if let Some(c) = object(body.get("context_window"))
        && let Some(u) = object(c.get("current_usage"))
    {
        let used = ["input_tokens", "cache_creation_input_tokens", "cache_read_input_tokens"]
            .iter()
            .map(|k| count(u.get(k), 1e9))
            .sum::<Option<f64>>()
            .filter(|n| *n <= 1e9);
        let size = count(c.get("context_window_size"), 1e9);
        if let (Some(used), Some(size)) = (used, size)
            && let (Some(used), Some(size)) = (Int::from_f64(used), Int::from_f64(size))
            && size.0 > 0
        {
            // Math.round(used / size * 100), kept to 0-100.
            let percent = (used.0 as f64 / size.0 as f64 * 100.0).round().min(100.0);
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
        let usage = json!({"input_tokens":10,"output_tokens":20,"cache_creation_input_tokens":300,"cache_read_input_tokens":690});
        let body = json!({"session_id":"s","context_window":{"total_input_tokens":1000,"context_window_size":200000,"used_percentage":0.5,"current_usage":usage}});
        let r = status_line_of(&body, NOW).unwrap();
        assert_eq!(
            serde_json::to_value(r.context).unwrap(),
            json!({"used":1000,"size":200000,"percent":1.0,"at":NOW})
        );
        let before = json!({"session_id":"s","context_window":{"total_input_tokens":0,"context_window_size":200000,"used_percentage":0}});
        assert_eq!(status_line_of(&before, NOW).unwrap().context, None);
        let null = json!({"session_id":"s","context_window":{"total_input_tokens":0,"context_window_size":200000,"used_percentage":0,"current_usage":null}});
        assert_eq!(status_line_of(&null, NOW).unwrap().context, None);
    }

    // The tokens of the latest reply, over the window's size (300,287 / 1,000,000).
    #[test]
    fn counts_the_tokens_of_the_latest_reply() {
        let body = json!({"session_id":"s","context_window":{
            "total_input_tokens": 121117,
            "total_output_tokens": 4210,
            "context_window_size": 1000000,
            "current_usage": {"input_tokens": 3, "output_tokens": 812, "cache_creation_input_tokens": 1520, "cache_read_input_tokens": 298764},
            "used_percentage": 30,
            "remaining_percentage": 70
        }});
        let c = status_line_of(&body, NOW).unwrap().context.unwrap();
        assert_eq!((c.used, c.size, c.percent), (Int(300_287), Int(1_000_000), 30.0));
    }

    // used_percentage is of the auto-compact window (about 400,000 here), not of context_window_size (#102).
    #[test]
    fn works_the_share_out_of_the_size_not_used_percentage() {
        let window = json!({
            "total_input_tokens": 183862,
            "context_window_size": 1000000,
            "current_usage": {"input_tokens": 6, "output_tokens": 377, "cache_creation_input_tokens": 2104, "cache_read_input_tokens": 181752},
            "used_percentage": 46,
            "remaining_percentage": 54
        });
        let c = status_line_of(&json!({"session_id":"s","context_window":window}), NOW)
            .unwrap()
            .context
            .unwrap();
        assert_eq!((c.used, c.size, c.percent), (Int(183_862), Int(1_000_000), 18.0));
        // It needs no used_percentage, and leaves out one that does not look right.
        for v in [Value::Null, json!(140), json!("46")] {
            let mut w = window.clone();
            w["used_percentage"] = v.clone();
            let c = status_line_of(&json!({"session_id":"s","context_window":w}), NOW)
                .unwrap()
                .context;
            assert_eq!(c.map(|c| c.percent), Some(18.0), "{v}");
        }
        let mut w = window.clone();
        w.as_object_mut().unwrap().remove("used_percentage");
        let c = status_line_of(&json!({"session_id":"s","context_window":w}), NOW)
            .unwrap()
            .context;
        assert_eq!(c.map(|c| c.percent), Some(18.0));
    }

    // Rounded as Math.round, and no more than 100 when the context is over the size.
    #[test]
    fn rounds_the_share_to_a_whole_number_from_0_to_100() {
        let share = |used: f64, size: f64| {
            let body = json!({"session_id":"s","context_window":{"context_window_size":size,
                "current_usage":{"input_tokens":used,"cache_creation_input_tokens":0,"cache_read_input_tokens":0}}});
            status_line_of(&body, NOW).unwrap().context.map(|c| c.percent)
        };
        assert_eq!(share(0.0, 200_000.0), Some(0.0));
        assert_eq!(share(999.0, 200_000.0), Some(0.0));
        assert_eq!(share(1000.0, 200_000.0), Some(1.0));
        assert_eq!(share(184_999.0, 1_000_000.0), Some(18.0));
        assert_eq!(share(185_000.0, 1_000_000.0), Some(19.0));
        assert_eq!(share(200_000.0, 200_000.0), Some(100.0));
        assert_eq!(share(250_000.0, 200_000.0), Some(100.0));
        assert_eq!(share(1000.0, 0.0), None);
        assert_eq!(share(1000.0, 0.4), None);
    }

    #[test]
    fn needs_every_part_of_the_latest_reply() {
        let usage = json!({"input_tokens":10,"cache_creation_input_tokens":300,"cache_read_input_tokens":690});
        let with = |key: &str, v: Value| {
            let mut u = usage.clone();
            if v.is_null() {
                u.as_object_mut().unwrap().remove(key);
            } else {
                u[key] = v;
            }
            json!({"session_id":"s","context_window":{"total_input_tokens":1000,"context_window_size":200000,"used_percentage":0.5,"current_usage":u}})
        };
        for key in ["input_tokens", "cache_creation_input_tokens", "cache_read_input_tokens"] {
            for v in [Value::Null, json!("10"), json!(-1), json!(2e9)] {
                assert_eq!(
                    status_line_of(&with(key, v.clone()), NOW).unwrap().context,
                    None,
                    "{key}: {v}"
                );
            }
        }
        let over = json!({"session_id":"s","context_window":{"context_window_size":200000,"used_percentage":0.5,
            "current_usage":{"input_tokens":6e8,"cache_creation_input_tokens":6e8,"cache_read_input_tokens":0}}});
        assert_eq!(status_line_of(&over, NOW).unwrap().context, None);
    }

    #[test]
    fn rounds_what_the_protocol_has_as_integers() {
        let body = json!({"session_id":"s","context_window":{"context_window_size":2e5,"used_percentage":1,
            "current_usage":{"input_tokens":0.3,"cache_creation_input_tokens":0.3,"cache_read_input_tokens":1000}}});
        let c = status_line_of(&body, NOW).unwrap().context.unwrap();
        assert_eq!((c.used, c.size), (Int(1001), Int(200_000)));
        let text = json!({"session_id":"s","context_window":{"context_window_size":2e5,"used_percentage":1,
            "current_usage":{"input_tokens":0,"cache_creation_input_tokens":0,"cache_read_input_tokens":"1000"}}});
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
        odd_window["context_window_size"] = json!(0);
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
                limits: None,
                fast: None,
            })
        );
    }

    #[test]
    fn fast_mode_is_read_when_it_is_a_boolean() {
        let fast = |v: Value| {
            status_line_of(&json!({"session_id": "s1", "fast_mode": v}), NOW)
                .unwrap()
                .fast
        };
        assert_eq!(fast(json!(true)), Some(true));
        assert_eq!(fast(json!(false)), Some(false));
        assert_eq!(fast(json!("true")), None);
        assert_eq!(status_line_of(&json!({"session_id": "s1"}), NOW).unwrap().fast, None);
    }
}
