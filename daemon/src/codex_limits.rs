// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The usage limits of the plan Codex uses, from its app-server's account/rateLimits/read and account/rateLimits/updated
// (4rtofl/Gasho.Epic#56). They are the account's: codex_sessions.rs keeps one copy and puts it in every session of
// Codex. The app-server tells an update only to the clients of the thread that replied, so what Codex is used for
// outside Gasho shows at the next reply of a session of Gasho's, or the next connection. Over codex-acp (the setting
// codex-acp, 4rtofl/Gasho.Daemon#349), they are read of its quota (quota/status, quota/status_update) in the same shape.
use gasho_protocol::{CodexLimitWindow, CodexLimits, Int};
use serde_json::Value;

/// The limit Codex's own use counts against. The app-server may tell others (`limitId`), which Gasho leaves out.
const CODEX_LIMIT: &str = "codex";

/// A window of a snapshot (RateLimitWindow): None without its share. Codex gives times in seconds.
fn window_of(w: Option<&Value>) -> Option<CodexLimitWindow> {
    let w = w?;
    let percent = w.get("usedPercent").and_then(Value::as_f64)?;
    Some(CodexLimitWindow {
        percent,
        minutes: w.get("windowDurationMins").and_then(Int::from_json).filter(|m| m.0 > 0),
        resets_at: w
            .get("resetsAt")
            .and_then(Value::as_f64)
            .and_then(|s| Int::from_f64(s * 1000.0)),
    })
}

/// The limits a snapshot (RateLimitSnapshot) tells at `now`, or None when it tells nothing to go by: one of another
/// limit, and one without windows (the app-server also tells the credits alone). An update keeps the limits known
/// before then; an answer to a read leaves none (codex_sessions.rs). A snapshot without the plan keeps the plan known
/// `before`.
pub fn limits_of(snapshot: Option<&Value>, before: Option<&CodexLimits>, now: i64) -> Option<CodexLimits> {
    let s = snapshot.filter(|s| s.is_object())?;
    if s.get("limitId")
        .and_then(Value::as_str)
        .is_some_and(|id| id != CODEX_LIMIT)
    {
        return None;
    }
    let (primary, secondary) = (window_of(s.get("primary")), window_of(s.get("secondary")));
    if primary.is_none() && secondary.is_none() {
        return None;
    }
    let plan = s
        .get("planType")
        .and_then(Value::as_str)
        .filter(|p| !p.is_empty())
        .map(String::from)
        .or_else(|| before.and_then(|b| b.plan.clone()));
    Some(CodexLimits {
        primary,
        secondary,
        plan,
        at: Int(now),
    })
}

/// The minutes of a window as codex-acp writes it (formatRateLimitWindow of its RateLimitsMap.ts): "P7D", "PT5H",
/// "PT90M". Another (a month) has none.
fn minutes_of(window: &str) -> Option<i64> {
    let n = |s: &str| s.parse::<i64>().ok().filter(|n| *n > 0);
    if let Some(t) = window.strip_prefix("PT") {
        return match (t.strip_suffix('H'), t.strip_suffix('M')) {
            (Some(h), _) => n(h).map(|h| h * 60),
            (_, Some(m)) => n(m),
            _ => None,
        };
    }
    window
        .strip_prefix('P')?
        .strip_suffix('D')
        .and_then(n)
        .map(|d| d * 1440)
}

/// A meter of codex-acp's quota (QuotaMeter) as a window: None without its share.
fn window_of_meter(m: &Value) -> Option<CodexLimitWindow> {
    Some(CodexLimitWindow {
        percent: m.get("usedPercent").and_then(Value::as_f64)?,
        minutes: m.get("window").and_then(Value::as_str).and_then(minutes_of).map(Int),
        resets_at: m
            .get("resetsAt")
            .and_then(Value::as_str)
            .and_then(crate::antigravity::ms_of_iso)
            .map(Int),
    })
}

/// The limits codex-acp's quota (quota/status's answer, quota/status_update; its AccountQuota.ts) tells at `now`: the
/// meters `primary` and `secondary` of the pool `codex`, Codex's own limit, as limits_of reads them of the app-server.
/// Its other pools (another limit, the credits) are left out, as limits_of leaves them. codex-acp tells no plan:
/// `plan` is the one its auth/status names. None when the pool has no window.
pub fn limits_of_quota(quota: &Value, plan: Option<&str>, now: i64) -> Option<CodexLimits> {
    let pool = quota
        .get("pools")?
        .as_array()?
        .iter()
        .find(|p| p.get("poolId").and_then(Value::as_str) == Some(CODEX_LIMIT))?;
    let meter = |id: &str| {
        pool.get("meters")
            .and_then(Value::as_array)?
            .iter()
            .find(|m| m.get("meterId").and_then(Value::as_str) == Some(id))
            .and_then(window_of_meter)
    };
    let (primary, secondary) = (meter("primary"), meter("secondary"));
    if primary.is_none() && secondary.is_none() {
        return None;
    }
    Some(CodexLimits {
        primary,
        secondary,
        plan: plan.filter(|p| !p.is_empty()).map(String::from),
        at: Int(now),
    })
}

/// The snapshot of the limit `codex` in an answer to account/rateLimits/read.
pub fn snapshot_of_read(r: &Value) -> Option<&Value> {
    r.get("rateLimitsByLimitId")
        .and_then(|by| by.get(CODEX_LIMIT))
        .or_else(|| r.get("rateLimits"))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_snapshot_gives_its_windows_in_ms_and_its_plan() {
        let s = json!({
            "limitId": "codex",
            "primary": { "usedPercent": 3, "windowDurationMins": 43200, "resetsAt": 1_799_249_850 },
            "secondary": null,
            "planType": "free",
        });
        let l = limits_of(Some(&s), None, 7).unwrap();
        assert_eq!(
            l.primary,
            Some(CodexLimitWindow {
                percent: 3.0,
                minutes: Some(Int(43200)),
                resets_at: Some(Int(1_799_249_850_000)),
            })
        );
        assert_eq!(l.secondary, None);
        assert_eq!(l.plan.as_deref(), Some("free"));
        assert_eq!(l.at, Int(7));
    }

    #[test]
    fn another_limit_and_a_snapshot_without_windows_tell_nothing_and_a_missing_plan_stays() {
        let before = limits_of(
            Some(&json!({ "primary": { "usedPercent": 10 }, "planType": "plus" })),
            None,
            1,
        );
        let other = json!({ "limitId": "codex_other", "primary": { "usedPercent": 50 } });
        assert_eq!(limits_of(Some(&other), before.as_ref(), 2), None);
        let credits =
            json!({ "primary": null, "secondary": null, "credits": { "hasCredits": true, "unlimited": false } });
        assert_eq!(limits_of(Some(&credits), before.as_ref(), 2), None);
        assert_eq!(limits_of(Some(&Value::Null), before.as_ref(), 2), None);
        let later = limits_of(Some(&json!({ "secondary": { "usedPercent": 20 } })), before.as_ref(), 3).unwrap();
        assert_eq!(later.primary, None);
        assert_eq!(later.secondary.map(|w| w.percent), Some(20.0));
        assert_eq!(later.plan.as_deref(), Some("plus"));
    }

    #[test]
    fn codex_acps_quota_gives_the_windows_of_the_pool_codex_in_ms_with_the_plan_given() {
        let q = json!({ "pools": [
            { "poolId": "codex_other", "meters": [{ "meterId": "primary", "usedPercent": 90, "window": "PT5H" }] },
            { "poolId": "codex", "meters": [
                { "meterId": "secondary", "usedPercent": 3, "window": "P7D" },
                { "meterId": "primary", "usedPercent": 42.5, "window": "PT5H", "resetsAt": "2026-12-20T18:00:00.000Z" },
            ] },
            { "poolId": "credits", "meters": [{ "meterId": "balance", "unit": "credits", "remaining": 10 }] },
        ] });
        let l = limits_of_quota(&q, Some("plus"), 7).unwrap();
        assert_eq!(
            l.primary,
            Some(CodexLimitWindow {
                percent: 42.5,
                minutes: Some(Int(300)),
                resets_at: Some(Int(1_797_789_600_000)),
            })
        );
        assert_eq!(
            l.secondary,
            Some(CodexLimitWindow {
                percent: 3.0,
                minutes: Some(Int(10080)),
                resets_at: None,
            })
        );
        assert_eq!(l.plan.as_deref(), Some("plus"));
        assert_eq!(l.at, Int(7));
        let minutes = |w: &str| {
            let q = json!({ "pools": [{ "poolId": "codex", "meters": [{ "meterId": "primary", "usedPercent": 1, "window": w }] }] });
            limits_of_quota(&q, None, 0).unwrap().primary.unwrap().minutes
        };
        assert_eq!(minutes("PT90M"), Some(Int(90)));
        assert_eq!(minutes("P1M"), None);
        // An account without a quota source, or a pool without windows, tells nothing to go by.
        assert_eq!(limits_of_quota(&json!({ "pools": [] }), Some("plus"), 0), None);
        let credits = json!({ "pools": [{ "poolId": "codex", "state": "available", "meters": [] }] });
        assert_eq!(limits_of_quota(&credits, None, 0), None);
    }

    #[test]
    fn a_read_gives_the_snapshot_of_the_limit_codex() {
        let r = json!({
            "rateLimits": { "limitId": "codex_other", "primary": { "usedPercent": 50 } },
            "rateLimitsByLimitId": { "codex": { "limitId": "codex", "primary": { "usedPercent": 5 } } },
        });
        assert_eq!(snapshot_of_read(&r).unwrap()["primary"]["usedPercent"], 5);
        let old = json!({ "rateLimits": { "primary": { "usedPercent": 6 } } });
        assert_eq!(snapshot_of_read(&old).unwrap()["primary"]["usedPercent"], 6);
    }
}
