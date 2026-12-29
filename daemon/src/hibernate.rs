// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Sessions started from Gasho that nobody uses are hibernated: their Claude Code and terminal end, the session stays in
// Gasho, and `claude --resume` brings it back when it is used (hibernate.ts). What decides is kept here, free of the
// daemon, so that it can be tested alone; the daemon's part is in asleep.rs.

/// Claude Code's prompt cache lasts an hour, so a session left for longer reads its conversation again on the next
/// message whether it was stopped or not: hibernating it after that costs no extra usage.
pub const MIN_HIBERNATE_MINUTES: f64 = 60.0;
pub const DEFAULT_HIBERNATE_MINUTES: f64 = 90.0;

/// After how long without activity (ms) sessions are hibernated; None when it is turned off (`GASHO_HIBERNATE=off`).
/// `GASHO_HIBERNATE_AFTER_MINUTES` below the minimum counts as the minimum; one that is no number is ignored.
pub fn hibernate_after_ms(hibernate: Option<&str>, after_minutes: Option<&str>) -> Option<i64> {
    if hibernate.is_some_and(|h| h.trim().eq_ignore_ascii_case("off")) {
        return None;
    }
    let asked = after_minutes
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .and_then(|r| r.parse::<f64>().ok())
        .filter(|n| n.is_finite());
    let minutes = asked.map_or(DEFAULT_HIBERNATE_MINUTES, |a| a.max(MIN_HIBERNATE_MINUTES));
    Some((minutes * 60_000.0).round() as i64)
}

/// What is known about a session started from Gasho when deciding whether to hibernate it (HibernateFacts).
#[derive(Clone, Debug)]
pub struct HibernateFacts {
    /// It runs in zellij (started by gasho-daemon 0.10 or before).
    pub zellij: bool,
    /// This machine can start a terminal again, the session has a transcript to resume, and its folder is there.
    pub resumable: bool,
    /// The session's state in Gasho ("idle", "busy", …).
    pub status: String,
    /// Claude Code's own state ("shell" while shells or monitors run on, which Gasho shows as idle).
    pub claude_status: Option<String>,
    /// Background work still running.
    pub background: usize,
    /// Inputs waiting to be typed, and permission requests or questions waiting for an answer.
    pub pending_inputs: usize,
    pub permission_requests: usize,
    /// Claude's question (AskUserQuestion) has no answer in the transcript yet.
    pub question: bool,
    /// gasho-daemon is typing into it, switching its model, or otherwise working on it.
    pub operating: bool,
    /// Claude scheduled work in this process (CronCreate, ScheduleWakeup), which would be lost with it.
    pub scheduled: bool,
    /// What the prompt box holds: None when it is not shown (a dialog has the keys).
    pub typed: Option<String>,
    /// Someone has its terminal open (`gasho-daemon attach`).
    pub attached: bool,
    /// The permission mode under the prompt box: None when it cannot be told, or cannot be gone back to.
    pub permission_mode: Option<&'static str>,
    /// When it was last used, as far as each source knows: the latest counts.
    pub activity: Vec<Option<i64>>,
}

/// Whether a session has been left alone for `after_ms` and can be stopped without losing anything.
pub fn may_hibernate(f: &HibernateFacts, now: i64, after_ms: i64) -> bool {
    if f.zellij || !f.resumable {
        return false;
    }
    if f.status != "idle" || f.claude_status.as_deref().is_some_and(|s| s != "idle") {
        return false;
    }
    if f.background > 0 || f.pending_inputs > 0 || f.permission_requests > 0 || f.question {
        return false;
    }
    if f.operating || f.scheduled || f.attached || f.typed.as_deref() != Some("") {
        return false;
    }
    // Coming back in another mode could run what this one would have asked about.
    if f.permission_mode.is_none() {
        return false;
    }
    let last = f.activity.iter().map(|a| a.unwrap_or(0)).fold(0, i64::max);
    // Never used, as far as anything says: not known to be left alone.
    last > 0 && now - last >= after_ms
}

/// Why session.switchAccount refuses a session started from Gasho now: what it would lose if it were hibernated
/// (see switch_refused).
pub const SWITCH_IN_TURN: &str =
    "ターンの最中は、アカウントを切り替えられません。待ち状態になってから切り替えてください。";
pub const SWITCH_INPUT_WAITS: &str =
    "送る順番を待っている指示があります。送り終わって待ち状態になってから切り替えてください。";
pub const SWITCH_BACKGROUND: &str = "バックグラウンドの作業が動いています。終わるか止めてから切り替えてください。";
pub const SWITCH_SCHEDULED: &str = "セッションの中で予約した作業があります。終わるか取り消してから切り替えてください。";
pub const SWITCH_NO_CONVERSATION: &str = "まだ会話がないため、アカウントを切り替えられません。";
pub const SWITCH_OLD_TERMINAL: &str =
    "古い gasho-daemon が zellij で起動したセッションは、アカウントを切り替えられません。";
pub const SWITCH_NO_MODE: &str = "Claude Code の画面から許可のモードを読めないため、アカウントを切り替えられません。";

/// Why a session started from Gasho cannot be hibernated now to come back with another account (session.switchAccount),
/// or None when it can. As may_hibernate, but asked for by the person: it does not wait for the session to be left
/// alone, nor for its prompt box to be empty or for nobody to have its terminal open.
pub fn switch_refused(f: &HibernateFacts) -> Option<&'static str> {
    if f.zellij {
        return Some(SWITCH_OLD_TERMINAL);
    }
    // "shell": Claude Code's turn has ended, and shells or monitors run on in its background.
    let shells = f.claude_status.as_deref() == Some("shell");
    let turn = f.status != "idle"
        || f.claude_status.as_deref().is_some_and(|s| s != "idle" && s != "shell")
        || f.permission_requests > 0
        || f.question
        || f.operating;
    if turn {
        return Some(SWITCH_IN_TURN);
    }
    if f.pending_inputs > 0 {
        return Some(SWITCH_INPUT_WAITS);
    }
    if f.background > 0 || shells {
        return Some(SWITCH_BACKGROUND);
    }
    if f.scheduled {
        return Some(SWITCH_SCHEDULED);
    }
    if !f.resumable {
        return Some(SWITCH_NO_CONVERSATION);
    }
    f.permission_mode.is_none().then_some(SWITCH_NO_MODE)
}

/// What a session goes on with after a resume, which `claude --resume` does not bring back by itself (ResumeState).
#[derive(Clone, Debug, Default)]
pub struct ResumeState {
    /// "Opus 5.5", as Gasho shows it.
    pub model: Option<String>,
    pub effort: Option<String>,
    pub permission_mode: Option<String>,
}

/// The name to resume a session's model by. A reply records only the model ("Opus 4.6"), and `--model` without `[1m]`
/// would bring a session that used the 1M context window back with 200K: `named` are the names Claude Code gave that
/// model in full, the most reliable first. One of another model says nothing about this one.
pub fn resume_model(current: Option<&str>, named: &[Option<&str>]) -> Option<String> {
    let current = current?;
    let base = crate::transcript::base_model(current);
    Some(
        named
            .iter()
            .flatten()
            .find(|n| crate::transcript::base_model(n) == base)
            .map_or(current, |n| n)
            .to_string(),
    )
}

/// The value of `--model` for a model as Gasho names it: "Opus 5.5" is claude-opus-5-5, "Opus 4.6 (1M context)"
/// claude-opus-4-6[1m]. None for a name that says no such model: Claude Code then goes on with that of the last reply.
pub fn model_flag(name: Option<&str>) -> Option<String> {
    let re = regex::Regex::new(r"(?i)^(?:Claude\s+)?([a-z]+)\s+(\d+)(?:\.(\d+))?\s*(\(.*\))?\s*$").expect("a pattern");
    let m = re.captures(name?.trim())?;
    let minor = m.get(3).map(|v| format!("-{}", v.as_str())).unwrap_or_default();
    let id = format!("claude-{}-{}{minor}", m[1].to_lowercase(), &m[2]);
    let one_m = regex::Regex::new(r"(?i)\b1M\b").expect("a pattern");
    Some(if m.get(4).is_some_and(|x| one_m.is_match(x.as_str())) {
        format!("{id}[1m]")
    } else {
        id
    })
}

/// The arguments that bring a hibernated session back as it was. Claude Code goes back to its default effort, to the
/// model of the last reply (a switch made after that is lost), and after /clear to its default permission mode, as the
/// new transcript does not record the mode. These flags are for this session only: none is saved to the settings.
pub fn resume_args(session_id: &str, state: &ResumeState) -> Vec<String> {
    let mut args = vec!["--resume".to_string(), session_id.to_string()];
    if let Some(model) = model_flag(state.model.as_deref()) {
        args.extend(["--model".into(), model]);
    }
    if let Some(e) = &state.effort {
        args.extend(["--effort".into(), e.clone()]);
    }
    if let Some(p) = &state.permission_mode {
        args.extend(["--permission-mode".into(), p.clone()]);
    }
    args
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screen::permission_mode_shown;

    const HOUR: i64 = 3_600_000;
    const NOW: i64 = 1_800_000_000_000;
    const RULE: &str = "──────────────────────────────────────────────────";

    fn facts() -> HibernateFacts {
        HibernateFacts {
            zellij: false,
            resumable: true,
            status: "idle".into(),
            claude_status: Some("idle".into()),
            background: 0,
            pending_inputs: 0,
            permission_requests: 0,
            question: false,
            operating: false,
            scheduled: false,
            typed: Some(String::new()),
            attached: false,
            permission_mode: Some("auto"),
            activity: vec![Some(NOW - 2 * HOUR)],
        }
    }

    // 4rtofl/Gasho.Daemon#301: what a hibernation would lose refuses a switch of account, and only that.
    #[test]
    fn a_switch_of_account_is_refused_while_a_turn_runs_or_work_waits_but_not_for_being_used_lately() {
        // Used a moment ago, with its terminal open and something typed in its prompt box: it may be switched.
        let idle = HibernateFacts {
            activity: vec![Some(NOW - 1000)],
            attached: true,
            typed: Some("打ちかけ".into()),
            ..facts()
        };
        assert_eq!(switch_refused(&idle), None);
        assert!(!may_hibernate(&idle, NOW, HOUR));

        let refused = |f: HibernateFacts| switch_refused(&f);
        // A turn: working, asking for a permission or a question, or Gasho typing into it.
        for status in ["busy", "waiting", "unknown"] {
            assert_eq!(
                refused(HibernateFacts {
                    status: status.into(),
                    ..idle.clone()
                }),
                Some(SWITCH_IN_TURN)
            );
        }
        assert_eq!(
            refused(HibernateFacts {
                claude_status: Some("busy".into()),
                ..idle.clone()
            }),
            Some(SWITCH_IN_TURN)
        );
        assert_eq!(
            refused(HibernateFacts {
                permission_requests: 1,
                ..idle.clone()
            }),
            Some(SWITCH_IN_TURN)
        );
        assert_eq!(
            refused(HibernateFacts {
                question: true,
                ..idle.clone()
            }),
            Some(SWITCH_IN_TURN)
        );
        assert_eq!(
            refused(HibernateFacts {
                operating: true,
                ..idle.clone()
            }),
            Some(SWITCH_IN_TURN)
        );
        // What would be lost with its Claude Code.
        assert_eq!(
            refused(HibernateFacts {
                pending_inputs: 1,
                ..idle.clone()
            }),
            Some(SWITCH_INPUT_WAITS)
        );
        assert_eq!(
            refused(HibernateFacts {
                background: 1,
                ..idle.clone()
            }),
            Some(SWITCH_BACKGROUND)
        );
        assert_eq!(
            refused(HibernateFacts {
                claude_status: Some("shell".into()),
                ..idle.clone()
            }),
            Some(SWITCH_BACKGROUND)
        );
        assert_eq!(
            refused(HibernateFacts {
                scheduled: true,
                ..idle.clone()
            }),
            Some(SWITCH_SCHEDULED)
        );
        // What cannot come back as it was.
        assert_eq!(
            refused(HibernateFacts {
                resumable: false,
                ..idle.clone()
            }),
            Some(SWITCH_NO_CONVERSATION)
        );
        assert_eq!(
            refused(HibernateFacts {
                permission_mode: None,
                ..idle.clone()
            }),
            Some(SWITCH_NO_MODE)
        );
        assert_eq!(
            refused(HibernateFacts { zellij: true, ..idle }),
            Some(SWITCH_OLD_TERMINAL)
        );
    }

    #[test]
    fn the_time_before_hibernating_is_90_minutes_can_be_changed_down_to_an_hour_and_hibernating_can_be_turned_off() {
        assert_eq!(DEFAULT_HIBERNATE_MINUTES, 90.0);
        assert_eq!(hibernate_after_ms(None, None), Some(90 * 60_000));
        assert_eq!(hibernate_after_ms(None, Some("120")), Some(120 * 60_000));
        assert_eq!(hibernate_after_ms(None, Some("5")), Some(60 * 60_000));
        assert_eq!(hibernate_after_ms(None, Some("soon")), Some(90 * 60_000));
        assert_eq!(hibernate_after_ms(Some("off"), None), None);
        assert_eq!(hibernate_after_ms(Some("OFF"), Some("120")), None);
    }

    #[test]
    fn a_session_left_alone_long_enough_is_hibernated_and_the_latest_activity_of_any_source_counts() {
        let with = |activity: Vec<Option<i64>>| HibernateFacts { activity, ..facts() };
        assert!(may_hibernate(&facts(), NOW, HOUR));
        assert!(may_hibernate(&with(vec![Some(NOW - HOUR)]), NOW, HOUR));
        assert!(!may_hibernate(&with(vec![Some(NOW - HOUR + 1)]), NOW, HOUR));
        assert!(!may_hibernate(
            &with(vec![Some(NOW - 5 * HOUR), None, Some(NOW - 60_000)]),
            NOW,
            HOUR
        ));
        assert!(!may_hibernate(&with(vec![None]), NOW, HOUR));
    }

    #[test]
    fn a_session_that_is_used_or_cannot_come_back_as_it_was_is_not_hibernated() {
        let kept: Vec<(&str, HibernateFacts)> = vec![
            (
                "in zellij",
                HibernateFacts {
                    zellij: true,
                    ..facts()
                },
            ),
            (
                "that cannot be resumed",
                HibernateFacts {
                    resumable: false,
                    ..facts()
                },
            ),
            (
                "working",
                HibernateFacts {
                    status: "busy".into(),
                    ..facts()
                },
            ),
            (
                "waiting for an answer",
                HibernateFacts {
                    status: "waiting".into(),
                    ..facts()
                },
            ),
            (
                "in an unknown state",
                HibernateFacts {
                    status: "unknown".into(),
                    ..facts()
                },
            ),
            (
                "with shells running on, shown as idle",
                HibernateFacts {
                    claude_status: Some("shell".into()),
                    ..facts()
                },
            ),
            (
                "with background work",
                HibernateFacts {
                    background: 1,
                    ..facts()
                },
            ),
            (
                "with an input waiting",
                HibernateFacts {
                    pending_inputs: 1,
                    ..facts()
                },
            ),
            (
                "with a permission request",
                HibernateFacts {
                    permission_requests: 1,
                    ..facts()
                },
            ),
            (
                "with Claude's question unanswered",
                HibernateFacts {
                    question: true,
                    ..facts()
                },
            ),
            (
                "that gasho-daemon is working on",
                HibernateFacts {
                    operating: true,
                    ..facts()
                },
            ),
            (
                "with work scheduled in its process",
                HibernateFacts {
                    scheduled: true,
                    ..facts()
                },
            ),
            (
                "with text in its prompt box",
                HibernateFacts {
                    typed: Some("書きかけ".into()),
                    ..facts()
                },
            ),
            ("with a dialog open", HibernateFacts { typed: None, ..facts() }),
            (
                "with its terminal open",
                HibernateFacts {
                    attached: true,
                    ..facts()
                },
            ),
            (
                "whose permission mode cannot be told",
                HibernateFacts {
                    permission_mode: None,
                    ..facts()
                },
            ),
        ];
        for (what, f) in kept {
            assert!(!may_hibernate(&f, NOW, HOUR), "a session {what} is not hibernated");
        }
    }

    #[test]
    fn the_permission_mode_is_read_from_under_the_prompt_box_as_claude_code_2_1_327_draws_it_at_50_columns() {
        let screen = |footer: &[&str]| {
            let mut l = vec![RULE, "❯ ", RULE];
            l.extend(footer);
            l.push("");
            l.join("\n")
        };
        assert_eq!(
            permission_mode_shown(&screen(&["  ⏸ manual mode on · ? for shortcuts · ← for ag…"])),
            Some("manual")
        );
        assert_eq!(
            permission_mode_shown(&screen(&["  ⏵⏵ accept edits on (shift+tab to cycle) · ← f…"])),
            Some("acceptEdits")
        );
        assert_eq!(
            permission_mode_shown(&screen(&["  ⏸ plan mode on (shift+tab to cycle) · ← for a…"])),
            Some("plan")
        );
        assert_eq!(
            permission_mode_shown(&screen(&["  ⏵⏵ auto mode on (shift+tab to cycle) · ← for …"])),
            Some("auto")
        );
        assert_eq!(
            permission_mode_shown(&screen(&["  ⏵⏵ don't ask on (shift+tab to cycle) · ← for …"])),
            Some("dontAsk")
        );
        // Under a status line of the user's own.
        assert_eq!(
            permission_mode_shown(&screen(&["  main · 42%", "  ⏸ plan mode on"])),
            Some("plan")
        );
        // Starting in this one asks for a confirmation.
        assert_eq!(
            permission_mode_shown(&screen(&["  ⏵⏵ bypass permissions on (shift+tab to cycle)"])),
            None
        );
        // A session that gives subtasks is in it all the same.
        assert_eq!(
            crate::screen::mode_shown(&screen(&["  ⏵⏵ bypass permissions on (shift+tab to cycle)"])),
            Some("bypassPermissions")
        );
        assert_eq!(permission_mode_shown(&screen(&["  ? for shortcuts"])), None);
        // The conversation can quote it; only what is under the box counts.
        assert_eq!(
            permission_mode_shown(&["  ⏸ plan mode on", RULE, "❯ ", RULE, ""].join("\n")),
            None
        );
        assert_eq!(permission_mode_shown("  ⏸ plan mode on"), None);
    }

    #[test]
    fn a_resume_names_the_model_and_effort_level_the_session_had_for_claude_code_does_not_keep_them() {
        assert_eq!(model_flag(Some("Opus 5.5")).as_deref(), Some("claude-opus-5-5"));
        assert_eq!(model_flag(Some("Haiku 5.5")).as_deref(), Some("claude-haiku-5-5"));
        assert_eq!(model_flag(Some("Sonnet 4")).as_deref(), Some("claude-sonnet-4"));
        assert_eq!(
            model_flag(Some("Opus 4.6 (1M context)")).as_deref(),
            Some("claude-opus-4-6[1m]")
        );
        assert_eq!(
            model_flag(Some("Sonnet 5.5 (default)")).as_deref(),
            Some("claude-sonnet-5-5")
        );
        assert_eq!(model_flag(Some("<synthetic>")), None);
        assert_eq!(model_flag(None), None);
        let args = |model: Option<&str>, effort: Option<&str>, mode: Option<&str>| {
            resume_args(
                "id",
                &ResumeState {
                    model: model.map(String::from),
                    effort: effort.map(String::from),
                    permission_mode: mode.map(String::from),
                },
            )
        };
        assert_eq!(
            args(Some("Sonnet 5.5"), Some("xhigh"), None),
            ["--resume", "id", "--model", "claude-sonnet-5-5", "--effort", "xhigh"]
        );
        assert_eq!(args(None, None, None), ["--resume", "id"]);
        assert_eq!(
            args(None, None, Some("plan")),
            ["--resume", "id", "--permission-mode", "plan"]
        );
    }

    #[test]
    fn a_resume_keeps_the_1m_context_window_that_a_replys_record_does_not_mention() {
        let flag = |current: Option<&str>, named: &[Option<&str>]| model_flag(resume_model(current, named).as_deref());
        assert_eq!(
            flag(Some("Opus 4.6"), &[Some("Opus 4.6 (1M context)")]).as_deref(),
            Some("claude-opus-4-6[1m]")
        );
        assert_eq!(
            flag(Some("Opus 4.6"), &[None, Some("Opus 4.6 (1M context)")]).as_deref(),
            Some("claude-opus-4-6[1m]")
        );
        // The latest full name wins over the banner from when it started.
        assert_eq!(
            flag(Some("Opus 4.6"), &[Some("Opus 4.6"), Some("Opus 4.6 (1M context)")]).as_deref(),
            Some("claude-opus-4-6")
        );
        // Named for another model: nothing to go by.
        assert_eq!(
            flag(Some("Sonnet 5.5"), &[Some("Opus 4.6 (1M context)")]).as_deref(),
            Some("claude-sonnet-5-5")
        );
        assert_eq!(resume_model(None, &[Some("Opus 4.6 (1M context)")]), None);
    }
}
