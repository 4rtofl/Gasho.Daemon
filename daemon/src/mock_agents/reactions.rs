// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The sample Reactions of the mocks (4rtofl/Gasho.Epic#823; docs/mock-agents.md): automations with an emoji and
// without, a draft and a paused one, and their runs (with the session's reply, let pass, and run from a screen), put
// back at each start with the same ids, so that the Reactions' screens have something to show on the verification
// stage. They are kept in the mocks' folder (DaemonConfig::automations_dir), apart from the real ones: turned off, the
// mocks leave nothing that would run. Those enabled run at a time, or when a mock's session in the sample folder asks
// a question (/mock:question; 4rtofl/Gasho.Epic#1251), and start a session of the mocks there: GitHub is never read for
// them.
use std::path::Path;

use gasho_protocol::{
    Automation, AutomationCommentOn, AutomationDay, AutomationEvent, AutomationEventKind, AutomationFolder,
    AutomationRun, AutomationSessionState, AutomationSkip, AutomationTrigger, Int,
};

use crate::automations::{Store, session_state_word};

const HOUR: i64 = 3600 * 1000;
const DAY: i64 = 24 * HOUR;

/// The ids of the sample Reactions, and of their runs: those of an earlier start are replaced.
pub const SAMPLE_PREFIX: &str = "mock-";

fn automation(id: &str, name: &str, emoji: Option<&str>, now: i64) -> Automation {
    Automation {
        id: format!("{SAMPLE_PREFIX}{id}"),
        name: name.into(),
        emoji: emoji.map(String::from),
        draft: None,
        trigger: None,
        folder: None,
        prompt: None,
        chrome: None,
        enabled: true,
        created_at: Int(now - 7 * DAY),
        // Only the times from this start on run them.
        active_since: Int(now),
        last_run_at: None,
        error: None,
        chat_session_id: None,
    }
}

fn defined(mut a: Automation, trigger: AutomationTrigger, folder: AutomationFolder, prompt: &str) -> Automation {
    a.trigger = Some(trigger);
    a.folder = Some(folder);
    a.prompt = Some(prompt.into());
    a
}

fn event(kind: AutomationEventKind, at: i64) -> AutomationEvent {
    AutomationEvent {
        kind,
        at: Int(at),
        repo: None,
        number: None,
        title: None,
        url: None,
        author: None,
        reviewer: None,
        state: None,
        branch: None,
        session_id: None,
        cwd: None,
    }
}

/// The session `name` in `folder` (one that is not there) that stopped so at `at`.
fn stopped(state: AutomationSessionState, name: &str, folder: &str, at: i64) -> AutomationEvent {
    AutomationEvent {
        title: Some(name.into()),
        state: Some(session_state_word(state).into()),
        session_id: Some(format!("{SAMPLE_PREFIX}stopped")),
        cwd: Some(folder.into()),
        ..event(AutomationEventKind::Session, at)
    }
}

/// A run of `a` at `at` that started a session (one that is not there: the samples' sessions are not kept), which
/// replied `summary` `took` later.
fn replied(n: u32, a: &Automation, e: AutomationEvent, folder: &str, took: i64, summary: &str) -> AutomationRun {
    let at = e.at.0;
    AutomationRun {
        id: format!("{SAMPLE_PREFIX}run-{n}"),
        automation_id: a.id.clone(),
        name: a.name.clone(),
        at: Int(at),
        event: e,
        cwd: Some(folder.into()),
        session_id: Some(format!("{SAMPLE_PREFIX}session-{n}")),
        skipped: None,
        error: None,
        summary: Some(summary.into()),
        finished_at: Some(Int(at + took)),
    }
}

/// The sample Reactions and their runs (the oldest first), for the sample folder `folder`, as of `now`.
pub fn samples(folder: &str, now: i64) -> (Vec<Automation>, Vec<AutomationRun>) {
    let path = || AutomationFolder::Path(folder.into());
    let weekdays = vec![
        AutomationDay::Mon,
        AutomationDay::Tue,
        AutomationDay::Wed,
        AutomationDay::Thu,
        AutomationDay::Fri,
    ];
    let morning = defined(
        automation("morning", "朝のまとめ", Some("☀️"), now),
        AutomationTrigger::Schedule {
            at: "09:00".into(),
            days: Some(weekdays),
        },
        path(),
        "/cur",
    );
    let release = defined(
        automation("release", "リリースを見張る", Some("🚀"), now),
        AutomationTrigger::Schedule {
            at: "15:00".into(),
            days: None,
        },
        path(),
        "今日のリリースが出たかを確かめて",
    );
    let night = defined(
        automation("night", "夜の片付け", Some("🌙"), now),
        AutomationTrigger::Schedule {
            at: "23:00".into(),
            days: None,
        },
        path(),
        "/prume",
    );
    let mut comment = defined(
        automation("comment", "コメントに返す", None, now),
        AutomationTrigger::Comment {
            repo: "4rtofl/Gasho.Epic".into(),
            on: Some(AutomationCommentOn::Pr),
            author: None,
            body: Some("@claude".into()),
        },
        AutomationFolder::Worktree,
        "{url} のコメントに答えてください。",
    );
    comment.enabled = false;
    let weekly = defined(
        automation("weekly", "weekly report", None, now),
        AutomationTrigger::Schedule {
            at: "17:00".into(),
            days: Some(vec![AutomationDay::Fri]),
        },
        path(),
        "今週マージした PR を一覧にして",
    );
    let on_stop = |state, body: Option<&str>| AutomationTrigger::Session {
        in_: folder.into(),
        state: Some(state),
        body: body.map(String::from),
    };
    let answer = defined(
        automation("answer", "質問に答える", Some("💬"), now),
        on_stop(AutomationSessionState::Question, None),
        AutomationFolder::Worktree,
        "セッション {session}（{title}）の質問を gasho-daemon session answer で読み、答えてください。",
    );
    let mut confirm = defined(
        automation("confirm", "確認に答える", Some("❓"), now),
        on_stop(AutomationSessionState::Ended, Some("❓")),
        AutomationFolder::Worktree,
        "セッション {session}（{title}）の最後の返答を読み、gasho-daemon session send で答えてください。",
    );
    confirm.enabled = false;
    let mut draft = automation("draft", "nightly-e2e", Some("🧪"), now);
    draft.draft = Some(true);
    draft.enabled = false;

    let runs = vec![
        replied(
            1,
            &night,
            event(AutomationEventKind::Schedule, now - 3 * DAY),
            folder,
            3 * 60 * 1000,
            "マージ済みのワークツリー 4 つと、止まったセッション 2 つを片付けました。",
        ),
        replied(
            2,
            &morning,
            event(AutomationEventKind::Schedule, now - DAY - 2 * HOUR),
            folder,
            2 * 60 * 1000,
            "/cur の結果です。進んでいる Epic は 3 つです。\n\n| Epic | 状況 |\n|---|---|\n| 見本の Epic A | sub PR 2 件を実装中 |\n| 見本の Epic B | Epic の PR が Approve 待ち |\n| 見本の Epic C | sub-issue 6 件のうち 2 件がマージ済み |",
        ),
        replied(
            3,
            &release,
            event(AutomationEventKind::Schedule, now - 20 * HOUR),
            folder,
            2 * 60 * 1000,
            "今日のリリース 1.90.2 が出ていました。Web・Daemon・GPUI の 3 つがそろっています。",
        ),
        AutomationRun {
            id: format!("{SAMPLE_PREFIX}run-4"),
            automation_id: comment.id.clone(),
            name: comment.name.clone(),
            at: Int(now - 5 * HOUR),
            event: AutomationEvent {
                repo: Some("4rtofl/Gasho.Epic".into()),
                number: Some(Int(241)),
                title: Some("見本の PR".into()),
                url: Some("https://github.com/4rtofl/Gasho.Epic/pull/241#issuecomment-1".into()),
                author: Some("someone".into()),
                branch: Some("feat/241-sample".into()),
                ..event(AutomationEventKind::Comment, now - 5 * HOUR - 60 * 1000)
            },
            cwd: None,
            session_id: None,
            skipped: Some(AutomationSkip::NoWorktree),
            error: Some("ブランチ feat/241-sample の worktree がありません。".into()),
            summary: None,
            finished_at: None,
        },
        replied(
            5,
            &morning,
            event(AutomationEventKind::Schedule, now - 2 * HOUR),
            folder,
            2 * 60 * 1000,
            "/cur の結果です。昨日から、見本の Epic D が増えて 4 つになりました。止まっているものはありません。",
        ),
        replied(
            6,
            &morning,
            event(AutomationEventKind::Manual, now - 30 * 60 * 1000),
            folder,
            40 * 1000,
            "今すぐ動かしたので、/cur を流しました。2 時間前のまとめから変わったものはありません。",
        ),
        replied(
            7,
            &confirm,
            stopped(
                AutomationSessionState::Ended,
                "Issue #241 見本の実装",
                folder,
                now - 20 * 60 * 1000,
            ),
            folder,
            60 * 1000,
            "「どちらの進め方にしますか」に、A で進めるよう答えました。",
        ),
        replied(
            8,
            &answer,
            stopped(
                AutomationSessionState::Question,
                "Issue #242 見本のレビュー",
                folder,
                now - 10 * 60 * 1000,
            ),
            folder,
            60 * 1000,
            "「どの形でまとめますか」に、「表」と答えました。",
        ),
    ];
    let mut automations = vec![morning, release, night, comment, weekly, answer, confirm, draft];
    for a in automations.iter_mut() {
        a.last_run_at = runs.iter().filter(|r| r.automation_id == a.id).map(|r| r.at).max();
    }
    (automations, runs)
}

/// Puts the sample Reactions and their runs back in the automations' folder `dir` (the mocks'), for the sample folder
/// `folder`: those of an earlier start are replaced, the rest (made while the mocks ran) stay.
pub fn put_sample_reactions(dir: &Path, folder: &str) -> Result<(), String> {
    let (automations, runs) = samples(folder, crate::util::now_ms());
    let mut store = Store::load(dir);
    store.automations.retain(|a| !a.id.starts_with(SAMPLE_PREFIX));
    store.runs.retain(|r| !r.id.starts_with(SAMPLE_PREFIX));
    // The samples first, as if added before; their runs before those made since.
    let mut kept = automations;
    kept.append(&mut store.automations);
    store.automations = kept;
    let mut all = runs;
    all.append(&mut store.runs);
    all.sort_by_key(|r| r.at.0);
    store.runs = all;
    store.save_automations();
    store.save_runs();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_samples_have_each_kind_and_are_put_back_without_more_of_them() {
        let dir = tempfile::tempdir().unwrap();
        let w = &*crate::util::here("/w");
        let (automations, runs) = samples(w, 100 * DAY);
        // An emoji or not, a draft, a paused one; more than the sidebar shows.
        assert!(automations.iter().any(|a| a.emoji.is_some()));
        assert!(automations.iter().any(|a| a.emoji.is_none() && a.draft.is_none()));
        assert!(automations.iter().any(|a| a.draft == Some(true) && !a.enabled));
        assert!(automations.iter().any(|a| a.draft.is_none() && !a.enabled));
        assert!(automations.len() > 5);
        // Runs with a reply, let pass, and run from a screen; one Reaction has never run.
        assert!(runs.iter().any(|r| r.summary.is_some() && r.finished_at.is_some()));
        assert!(runs.iter().any(|r| r.skipped.is_some() && r.error.is_some()));
        assert!(runs.iter().any(|r| r.event.kind == AutomationEventKind::Manual));
        assert!(automations.iter().any(|a| a.draft.is_none() && a.last_run_at.is_none()));
        // Enabled ones run at a time, or when a session in the sample folder stops: GitHub is never read for them.
        for a in automations.iter().filter(|a| a.enabled) {
            let t = a.trigger.as_ref().unwrap();
            assert!(crate::automations::repo_of(t).is_none(), "{}", a.name);
        }
        // Both ways a session stops, and a run on each.
        for state in ["question", "ended"] {
            assert!(
                automations.iter().any(|a| matches!(&a.trigger,
                    Some(AutomationTrigger::Session { in_, state: Some(s), .. })
                        if in_ == w && crate::automations::session_state_word(*s) == state)),
                "{state}"
            );
            assert!(
                runs.iter().any(|r| r.event.kind == AutomationEventKind::Session
                    && r.event.state.as_deref() == Some(state)
                    && r.event.title.is_some()),
                "{state}"
            );
        }
        for e in automations.iter().filter_map(|a| a.emoji.as_deref()) {
            assert!(crate::automations::is_emoji(e), "{e}");
        }

        put_sample_reactions(dir.path(), w).unwrap();
        // One made while the mocks ran stays; the samples are not doubled.
        let mut store = Store::load(dir.path());
        let mut mine = store.automations[0].clone();
        mine.id = "a1".into();
        mine.name = "mine".into();
        store.automations.push(mine);
        store.save_automations();
        put_sample_reactions(dir.path(), w).unwrap();
        let store = Store::load(dir.path());
        assert_eq!(store.automations.len(), automations.len() + 1);
        assert_eq!(store.automations.last().unwrap().id, "a1");
        assert_eq!(store.runs.len(), runs.len());
        assert!(store.runs.windows(2).all(|w| w[0].at.0 <= w[1].at.0));
    }
}
