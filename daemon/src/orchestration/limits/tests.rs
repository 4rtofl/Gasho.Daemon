// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use serde_json::json;

use super::*;

const HOUR: i64 = 3_600_000;

fn claude_plan(more: Value) -> Vec<Window> {
    let mut u = json!({ "at": 0, "available": true, "models": [] });
    u.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    windows_of_claude(&serde_json::from_value::<PlanUsage>(u).unwrap())
}

// 4rtofl/Gasho.Daemon#511
#[test]
fn a_model_is_spared_for_the_windows_it_is_in_and_not_for_those_of_other_models() {
    let of = |windows: &[Window], id: &str, name: &str| {
        near(windows, id, name, 90.0, 0).map(|w| (w.name.clone(), w.minutes, w.percent))
    };
    // Claude Code: the 5 hours and the week of all models, and the week of one.
    let sonnet = claude_plan(json!({
        "fiveHour": { "percent": 10.0, "resetsAt": HOUR },
        "sevenDay": { "percent": 60.0, "resetsAt": 9 * HOUR },
        "sevenDaySonnet": { "percent": 90.0, "resetsAt": 9 * HOUR },
        "models": [{ "name": "Opus", "percent": 89.9, "resetsAt": 9 * HOUR }],
    }));
    assert_eq!(
        of(&sonnet, "sonnet", "Sonnet 5.5"),
        Some((Some("Sonnet".into()), Some(WEEK), Some(90.0)))
    );
    for id in ["opus", "haiku", "fable"] {
        assert_eq!(of(&sonnet, id, id), None, "{id}");
    }
    let opus = claude_plan(json!({ "models": [{ "name": "Opus", "percent": 93.0 }] }));
    // By the name of the model: "claude-opus-5-5" is one too.
    for id in ["opus", "claude-opus-5-5"] {
        assert_eq!(
            of(&opus, id, "x"),
            Some((Some("Opus".into()), None, Some(93.0))),
            "{id}"
        );
    }
    assert_eq!(of(&opus, "sonnet", "Sonnet 5.5"), None);
    let all = claude_plan(json!({ "fiveHour": { "percent": 100.0, "resetsAt": HOUR } }));
    assert_eq!(of(&all, "haiku", "Haiku"), Some((None, Some(FIVE_HOURS), Some(100.0))));

    // Codex: each is of all of its models.
    let codex: CodexLimits = serde_json::from_value(json!({
        "at": 0,
        "primary": { "percent": 20.0, "minutes": 300, "resetsAt": HOUR },
        "secondary": { "percent": 95.0, "minutes": 10080, "resetsAt": 9 * HOUR },
    }))
    .unwrap();
    assert_eq!(
        of(&windows_of_codex(&codex), "gpt-6.2-sol", "Sol"),
        Some((None, Some(WEEK), Some(95.0)))
    );

    // Antigravity: a group's, by the names of its models.
    let agy: AntigravityUsage = serde_json::from_value(json!({ "at": 0, "groups": [
        { "name": "Gemini Models", "models": ["Gemini Neon", "Gemini Carbon"],
          "fiveHour": { "percent": 97.0, "resetsAt": HOUR }, "weekly": { "percent": 40.0 } },
        { "name": "Claude and GPT models", "models": ["Claude Sonnet 5.5"], "weekly": { "percent": 0.0 } },
    ] }))
    .unwrap();
    let agy = windows_of_antigravity(&agy);
    assert_eq!(
        of(&agy, "gemini-4-neon", "Gemini Neon"),
        Some((Some("Gemini Models".into()), Some(FIVE_HOURS), Some(97.0)))
    );
    assert_eq!(of(&agy, "claude-sonnet-5-5", "Claude Sonnet 5.5"), None);
}

#[test]
fn a_window_that_was_reset_is_no_reason_and_of_several_the_one_reset_last_is_told() {
    let windows = claude_plan(json!({
        "fiveHour": { "percent": 99.0, "resetsAt": HOUR },
        "sevenDay": { "percent": 92.0, "resetsAt": 9 * HOUR },
    }));
    let resets = |now: i64| near(&windows, "opus", "Opus", 90.0, now).map(|w| w.resets_at);
    assert_eq!(resets(0), Some(Some(9 * HOUR)));
    assert_eq!(resets(9 * HOUR), None);
}

/// A line of Claude Code's transcript: a turn that ended with an error of the API, with what a real one had besides.
fn claude_line(text: &str, more: Value) -> String {
    let mut v = json!({ "type": "assistant", "isSidechain": false, "isApiErrorMessage": true, "error": "rate_limit",
        "message": { "model": "<synthetic>", "role": "assistant", "content": [{ "type": "text", "text": text }] } });
    v.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    v.to_string()
}

// As Claude Code 2.1.337 to 2.1.354 wrote them; the texts, as https://code.claude.com/docs/en/errors has them.
#[test]
fn claude_code_stopped_at_a_limit_of_the_plan_and_not_at_too_many_requests_at_a_time() {
    let said = |line: &str| claude_error(line).and_then(|e| claude_hit(&e));
    let told = |kind: &str| {
        claude_line(
            "You've hit your session limit · resets 3:45pm",
            json!({ "apiError": "usage_limit_reached", "apiErrorParams": { "rate_limit_info": {
                "status": "rejected", "resetsAt": 1_790_000_000, "rateLimitType": kind } } }),
        )
    };
    let at = Some(1_790_000_000_000);
    for (kind, models, minutes) in [
        ("five_hour", Models::All, FIVE_HOURS),
        ("seven_day", Models::All, WEEK),
        ("seven_day_opus", Models::Family("Opus".into()), WEEK),
        ("seven_day_sonnet", Models::Family("Sonnet".into()), WEEK),
    ] {
        let hit = said(&told(kind)).unwrap();
        assert_eq!(hit.resets_at, at, "{kind}");
        let w = hit.window.unwrap();
        assert_eq!(
            (w.models, w.minutes, w.resets_at),
            (models, Some(minutes), at),
            "{kind}"
        );
    }
    // One not known, and only the text of an older version.
    let other = said(&told("another")).unwrap();
    assert_eq!((other.window, other.resets_at), (None, at));
    let text = claude_line("You've hit your Opus limit · resets Dec 27, 3pm", json!({}));
    assert_eq!(said(&text), Some(Hit::default()));

    for text in [
        "API Error: Server is temporarily limiting requests (not your usage limit) · Rate limited",
        "API Error: Request rejected (429) · this may be a temporary capacity issue",
    ] {
        assert_eq!(said(&claude_line(text, json!({}))), None, "{text}");
    }
    let overloaded = claude_line("API Error: 529 Overloaded", json!({ "error": "server_error" }));
    assert_eq!(said(&overloaded), None);
}

#[test]
fn only_what_the_conversation_of_claude_code_ends_with_is_its_error() {
    let limit = claude_line(
        "You've hit your session limit",
        json!({ "apiError": "usage_limit_reached" }),
    );
    let line = |v: Value| v.to_string();
    let user = line(json!({ "type": "user", "message": { "role": "user", "content": "続けて" } }));
    // What is written after it says nothing of the turn.
    for after in [
        line(json!({ "type": "system", "subtype": "turn_duration" })),
        line(json!({ "type": "user", "isMeta": true, "message": { "role": "user", "content": "x" } })),
        line(json!({ "type": "assistant", "isSidechain": true, "message": { "role": "assistant", "content": [] } })),
        "{\"type\":\"assis".into(),
    ] {
        assert!(
            claude_error(&format!("{user}\n{limit}\n{after}\n")).is_some(),
            "{after}"
        );
    }
    // It went on since, or the turn has not failed.
    assert_eq!(claude_error(&format!("{limit}\n{user}\n")), None);
    assert_eq!(claude_error(""), None);
}

// TurnError.codexErrorInfo of `codex app-server generate-json-schema` (0.180.0).
#[test]
fn codex_stopped_at_what_the_plan_or_the_person_lets_it_spend_and_not_at_what_passes() {
    let turn = |info: Value| json!({ "status": "failed", "error": { "message": "x", "codexErrorInfo": info } });
    for info in [
        "usageLimitExceeded",
        "apiKeySpendLimitExceeded",
        "projectSpendLimitExceeded",
        "organizationSpendLimitExceeded",
    ] {
        assert!(codex_spent(&turn(json!(info))), "{info}");
    }
    for info in [
        json!("rateLimitExceeded"),
        json!("serverOverloaded"),
        json!("contextWindowExceeded"),
        json!({ "responseTooManyFailedAttempts": { "httpStatusCode": 429 } }),
        Value::Null,
    ] {
        assert!(!codex_spent(&turn(info.clone())), "{info}");
    }
    assert!(!codex_spent(&json!({ "status": "completed", "error": null })));
}

// As agy 1.6.4 ended a turn (2026-12-25).
#[test]
fn antigravity_stopped_at_its_quota_when_it_says_so_last_and_not_when_a_resource_is_exhausted() {
    let quota =
        "\n⚠ Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 4h20m47s.\n";
    let left = 4 * HOUR + 20 * 60_000 + 47_000;
    let hit = antigravity_hit(&format!("途中まで進めました。{quota}"), 1000).unwrap();
    assert_eq!((hit.window, hit.resets_at), (None, Some(1000 + left)));
    let untold = antigravity_hit("⚠ third-party quota reached.", 0).unwrap();
    assert_eq!(untold.resets_at, None);
    for said in [
        "Resource has been exhausted (e.g. check quota).",
        "⚠ Resource has been exhausted (e.g. check quota).",
        // Spoken of, not stopped at.
        "ログに「⚠ Individual quota reached.」とありました。",
        &format!("{quota}続けます。"),
        "",
    ] {
        assert_eq!(antigravity_hit(said, 0), None, "{said}");
    }
}

#[test]
fn how_long_it_is_until_a_quota_is_reset_is_read_in_its_units() {
    for (text, ms) in [
        ("47s.", Some(47_000)),
        ("4h20m47s.", Some(4 * HOUR + 20 * 60_000 + 47_000)),
        ("6d2h", Some(146 * HOUR)),
        ("soon", None),
        ("", None),
        ("99999999999999999999h", None),
    ] {
        assert_eq!(duration_ms(text), ms, "{text}");
    }
}

#[test]
fn the_window_stopped_at_is_the_one_the_agent_named_else_the_used_up_one_of_the_model_else_its_own() {
    let read = claude_plan(json!({
        "fiveHour": { "percent": 30.0, "resetsAt": HOUR },
        "sevenDay": { "percent": 100.0, "resetsAt": 9 * HOUR },
    }));
    let week = Hit {
        window: Some(Window {
            percent: None,
            ..read[1].clone()
        }),
        resets_at: Some(9 * HOUR),
    };
    assert_eq!(week.window_in(&read, AgentKind::Claude, "opus", "Opus"), read[1]);
    let untold = |agent: AgentKind, read: &[Window]| Hit::default().window_in(read, agent, "m", "M");
    assert_eq!(untold(AgentKind::Claude, &read), read[1]);
    // Nothing read tells: Codex's limits are of all of its models; of the others, only this one is known to have stopped.
    let of = |w: Window, id: &str| w.models.have(id, id);
    assert!(of(untold(AgentKind::Codex, &read[..1]), "other"));
    let own = untold(AgentKind::Antigravity, &[]);
    assert_eq!((own.percent, own.resets_at), (None, None));
    assert!(of(own.clone(), "m") && !of(own, "other"));
}

#[test]
fn a_limit_is_told_with_its_agent_its_window_how_much_is_used_and_when_it_is_reset() {
    let reason = |v: Value| reason_of(&serde_json::from_value::<OrchestrationLimit>(v).unwrap());
    let at = 1_790_000_000_000_i64;
    let when = local_time(at).unwrap();
    for (limit, told) in [
        (
            json!({ "agent": "claude", "kind": "near", "percent": 93.7, "resetsAt": at, "window": { "minutes": 10080, "name": "Opus" } }),
            format!("Claude Code の Opus の週の利用枠を 93% まで使っています（リセット：{when}）"),
        ),
        (
            json!({ "agent": "codex", "kind": "reached", "percent": 100.0, "resetsAt": at, "window": { "minutes": 300 } }),
            format!("Codex の 5 時間の利用枠の上限に達しています（リセット：{when}）"),
        ),
        (
            json!({ "agent": "antigravity", "kind": "reached", "window": {} }),
            "Antigravity の利用枠の上限に達しています（リセットの時刻は分かりません）".to_string(),
        ),
    ] {
        assert_eq!(reason(limit), told);
    }
}

// As Qwen Code 0.30.0 answers session/prompt: seen of it but for `subscriptionQuota` and 429, which its code has.
#[test]
fn qwen_code_stopped_at_its_quota_when_its_error_says_so_and_not_when_it_failed_otherwise() {
    let exhausted = "Quota exhausted: Your weekly quota has been exceeded. It will reset at 2026-12-30 09:00:00 UTC.";
    let details = |text: &str| Some(json!({ "details": text }));
    let own = |quota: Value| Some(json!({ "details": "x", "subscriptionQuota": quota }));
    for (message, data, resets_at) in [
        (exhausted, details(exhausted), None),
        (exhausted, None, None),
        ("Internal error", details(exhausted), None),
        (
            "x",
            own(json!({ "type": "subscription_quota", "resetAt": 1_790_000_000 })),
            Some(1_790_000_000_000),
        ),
        ("x", own(json!({ "type": "subscription_quota" })), None),
    ] {
        let hit = qwen_hit(message, data.as_ref());
        assert_eq!(
            hit,
            Some(Hit {
                window: None,
                resets_at
            }),
            "{message} {data:?}"
        );
    }
    for (message, data) in [
        ("Rate limit exceeded. Try again later.", None),
        ("Internal error", details("401 Incorrect API key provided.")),
        ("Internal error", details("The log says \"Quota exhausted: \".")),
    ] {
        assert_eq!(qwen_hit(message, data.as_ref()), None, "{message} {data:?}");
    }
}
