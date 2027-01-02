// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The Reactions' messages and conversations, with the start of a session (Automations::started) and of a
// conversation's session (Automations::chats) recorded in their place.
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use gasho_protocol::{AutomationEventKind, AutomationSkip, HubToDaemon, Int};
use serde_json::{Value, json};

use super::super::Daemon;
use super::super::trial::tests::make;
use crate::automations::DAILY_LIMIT;
use crate::managed::ManagedSession;
use crate::sessions::AgentRow;
use crate::util::now_ms;

type Sent = tokio::sync::mpsc::UnboundedReceiver<String>;

fn daemon(dir: &Path) -> (Arc<Daemon>, Sent) {
    let (d, sent) = make(dir);
    *d.automations.started.lock().unwrap() = Some(Vec::new());
    *d.automations.chats.lock().unwrap() = Some(Vec::new());
    (d, sent)
}

/// What the daemon sent, until its answer to `request_id` (waited for a while): the answer, and what came before it.
async fn answer_to(sent: &mut Sent, request_id: &str) -> (Value, Vec<Value>) {
    let mut seen = Vec::new();
    for _ in 0..500 {
        while let Ok(m) = sent.try_recv() {
            let v: Value = serde_json::from_str(&m).unwrap();
            if v["type"] == "command.result" && v["requestId"] == request_id {
                return (v["result"].clone(), seen);
            }
            seen.push(v);
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("no answer to {request_id}");
}

fn drain(sent: &mut Sent) -> Vec<Value> {
    let mut seen = Vec::new();
    while let Ok(m) = sent.try_recv() {
        seen.push(serde_json::from_str(&m).unwrap());
    }
    seen
}

fn last<'a>(seen: &'a [Value], kind: &str) -> &'a Value {
    seen.iter().rev().find(|m| m["type"] == kind).unwrap_or(&Value::Null)
}

fn chats(d: &Daemon) -> Vec<(String, String, Option<String>)> {
    d.automations.chats.lock().unwrap().clone().unwrap()
}

fn started(d: &Daemon) -> Vec<(String, String, String, bool)> {
    d.automations.started.lock().unwrap().clone().unwrap()
}

fn listed(d: &Daemon, id: &str) -> Value {
    serde_json::to_value(d.store().automations.iter().find(|a| a.id == id)).unwrap()
}

/// Makes a draft from a screen (automation.create): its id and its conversation's session.
async fn create(d: &Arc<Daemon>, sent: &mut Sent, name: &str, emoji: Option<&str>) -> (String, String) {
    d.on_hub_message(HubToDaemon::AutomationCreate {
        request_id: format!("create {name}"),
        name: name.into(),
        emoji: emoji.map(String::from),
    });
    let (r, _) = answer_to(sent, &format!("create {name}")).await;
    assert_eq!(r["ok"], true, "{r}");
    (
        r["automationId"].as_str().unwrap().into(),
        r["sessionId"].as_str().unwrap().into(),
    )
}

async fn ask(d: &Arc<Daemon>, sent: &mut Sent, m: HubToDaemon) -> (Value, Vec<Value>) {
    let id = match &m {
        HubToDaemon::AutomationCreate { request_id, .. }
        | HubToDaemon::AutomationEdit { request_id, .. }
        | HubToDaemon::AutomationRemove { request_id, .. }
        | HubToDaemon::AutomationRun { request_id, .. }
        | HubToDaemon::AutomationChat { request_id, .. }
        | HubToDaemon::AutomationSet { request_id, .. } => request_id.clone(),
        m => panic!("not asked here: {m:?}"),
    };
    d.on_hub_message(m);
    answer_to(sent, &id).await
}

/// A session started from Gasho in `cwd`, as managed.json keeps it.
fn managed(d: &Daemon, id: &str, cwd: &Path, before: &[&str]) {
    let mut m = ManagedSession::new(id, &format!("t-{id}"), 1, &cwd.to_string_lossy(), "chat");
    if !before.is_empty() {
        m.previous_ids = Some(before.iter().map(|s| s.to_string()).collect());
    }
    d.managed().add(m);
}

fn schedule(folder: &Path, prompt: &str) -> Value {
    json!({ "name": "朝のまとめ", "trigger": { "type": "schedule", "at": "09:00" },
        "folder": { "type": "path", "path": folder.to_string_lossy() }, "prompt": prompt })
}

#[tokio::test]
async fn create_makes_a_draft_with_its_conversation_and_tells_them() {
    let dir = tempfile::tempdir().unwrap();
    let (d, mut sent) = daemon(dir.path());
    d.on_hub_message(HubToDaemon::AutomationCreate {
        request_id: "c".into(),
        name: "朝のまとめ".into(),
        emoji: Some("☀️".into()),
    });
    let (r, seen) = answer_to(&mut sent, "c").await;
    assert_eq!(r["ok"], true, "{r}");
    let id = r["automationId"].as_str().unwrap().to_string();
    assert_eq!(r["sessionId"], "chat1");
    // Told before the answer, so that a screen opens it at once.
    let told = &last(&seen, "automations")["automations"][0];
    assert_eq!(
        (
            &told["id"],
            &told["name"],
            &told["emoji"],
            &told["draft"],
            &told["enabled"],
            &told["chatSessionId"]
        ),
        (
            &json!(id),
            &json!("朝のまとめ"),
            &json!("☀️"),
            &json!(true),
            &json!(false),
            &json!("chat1")
        )
    );
    for absent in ["trigger", "folder", "prompt"] {
        assert!(told.get(absent).is_none(), "{absent}: {told}");
    }
    // Its conversation runs in its own folder, named after it, and is told which automation it changes.
    let folder = dir.path().join("data").join("reactions").join(&id);
    assert!(folder.is_dir());
    assert_eq!(
        chats(&d),
        [(folder.to_string_lossy().into_owned(), "朝のまとめ".to_string(), None)]
    );
    let rule = d.reaction_rule(&folder.to_string_lossy()).unwrap();
    assert!(rule.contains(&format!("gasho-daemon automation edit {id}")), "{rule}");
    assert!(rule.contains("朝のまとめ") && rule.contains("gasho:manage-gasho-automations"));
    assert!(
        d.reaction_rule(&dir.path().join("data").join("reactions").join("zzzz").to_string_lossy())
            .is_none()
    );
    assert!(d.reaction_rule(&dir.path().to_string_lossy()).is_none());
    let args = crate::session_args::reaction_args(None, None, &rule);
    assert!(
        args.contains(&"--allowedTools=Bash(gasho-daemon automation:*),Skill".to_string()),
        "{args:?}"
    );
    let prompts: Vec<_> = args.iter().filter(|a| *a == "--append-system-prompt").collect();
    assert_eq!(prompts.len(), 1);
    // Saved: it is there after a restart.
    let again = crate::automations::Store::load(dir.path());
    assert_eq!(again.automations[0].draft, Some(true));

    // The same name, a wrong emoji, a wrong name: refused, and nothing is started.
    for (name, emoji) in [("朝のまとめ", None), ("夜", Some("ab")), (" 夜", None), ("", None)] {
        let (r, _) = ask(
            &d,
            &mut sent,
            HubToDaemon::AutomationCreate {
                request_id: "c2".into(),
                name: name.into(),
                emoji: emoji.map(String::from),
            },
        )
        .await;
        assert_eq!(r["ok"], false, "{name}");
        assert!(r["error"].is_string());
    }
    assert_eq!(chats(&d).len(), 1);
    assert_eq!(d.store().automations.len(), 1);
}

#[tokio::test]
async fn nothing_is_made_when_its_conversation_does_not_start() {
    let dir = tempfile::tempdir().unwrap();
    let (d, mut sent) = make(dir.path());
    // No stand-in: the session cannot start here (no terminal).
    let (r, _) = ask(
        &d,
        &mut sent,
        HubToDaemon::AutomationCreate {
            request_id: "c".into(),
            name: "x".into(),
            emoji: None,
        },
    )
    .await;
    assert_eq!(r["ok"], false, "{r}");
    assert!(d.store().automations.is_empty());
    assert!(
        std::fs::read_dir(dir.path().join("data").join("reactions"))
            .map(|d| d.count())
            .unwrap_or(0)
            == 0
    );
}

#[tokio::test]
async fn its_conversation_defines_the_draft_and_a_run_keeps_the_reply() {
    let dir = tempfile::tempdir().unwrap();
    let (d, mut sent) = daemon(dir.path());
    let (id, _) = create(&d, &mut sent, "朝のまとめ", Some("☀️")).await;
    // A draft can neither be resumed nor run.
    let (r, _) = ask(
        &d,
        &mut sent,
        HubToDaemon::AutomationSet {
            request_id: "s".into(),
            id: id.clone(),
            enabled: true,
        },
    )
    .await;
    assert_eq!(r["ok"], false);
    let (r, _) = ask(
        &d,
        &mut sent,
        HubToDaemon::AutomationRun {
            request_id: "r".into(),
            id: id.clone(),
        },
    )
    .await;
    assert_eq!(
        (r["ok"].clone(), r["error"].clone()),
        (json!(false), json!(super::DRAFT_NOT_RUN))
    );

    // Its conversation: `gasho-daemon automation edit <id> --on schedule --at 09:00 --cwd … --prompt /cur`.
    let r = d
        .on_automation_control(
            "automation.update",
            &json!({ "id": id, "automation": schedule(dir.path(), "/cur") }),
        )
        .await;
    assert_eq!(r["ok"], true, "{r}");
    assert!(r["automation"].get("draft").is_none());
    assert_eq!(r["automation"]["enabled"], true);
    // Its emoji and its conversation stay.
    assert_eq!(r["automation"]["emoji"], "☀️");
    assert_eq!(r["automation"]["chatSessionId"], "chat1");
    drain(&mut sent);

    // Run now: an event of the kind "manual", told as it starts and again once the session replied.
    let (r, seen) = ask(
        &d,
        &mut sent,
        HubToDaemon::AutomationRun {
            request_id: "r2".into(),
            id: id.clone(),
        },
    )
    .await;
    assert_eq!(
        (r["ok"].clone(), r["sessionId"].clone()),
        (json!(true), json!("s1")),
        "{r}"
    );
    assert_eq!(
        started(&d),
        [(
            dir.path().to_string_lossy().into_owned(),
            "朝のまとめ".into(),
            "/cur".into(),
            false
        )]
    );
    let run = &last(&seen, "automationRun")["run"];
    assert_eq!(run["event"]["kind"], "manual");
    assert_eq!(run["sessionId"], "s1");
    assert!(run.get("finishedAt").is_none() && run.get("summary").is_none());
    d.automation_turn_ended(
        "s1",
        &json!({ "last_assistant_message": "  まとめました。\n\n| a | b |\n" }),
    );
    let seen = drain(&mut sent);
    let run = &last(&seen, "automationRun")["run"];
    assert_eq!(run["summary"], "まとめました。\n\n| a | b |");
    assert!(run["finishedAt"].as_i64().is_some_and(|t| t > 0));
    // The session's next turn is not the run's; another session's Stop is no run's.
    d.automation_turn_ended("s1", &json!({ "last_assistant_message": "続き" }));
    d.automation_turn_ended("s9", &json!({ "last_assistant_message": "?" }));
    assert!(last(&drain(&mut sent), "automationRun").is_null());
    let runs = d.store().runs_of(Some(&id), 10);
    assert_eq!(runs[0].summary.as_deref(), Some("まとめました。\n\n| a | b |"));
    assert_eq!(runs[0].event.kind, AutomationEventKind::Manual);
}

#[tokio::test]
async fn run_fills_the_placeholders_with_nothing_runs_a_paused_one_and_refuses_a_worktree() {
    let dir = tempfile::tempdir().unwrap();
    let (d, mut sent) = daemon(dir.path());
    let folder = dir.path().to_string_lossy().into_owned();
    let a = d
        .on_automation_control(
            "automation.add",
            &json!({ "automation": { "name": "返す", "trigger": { "type": "comment", "repo": "o/r" },
                "folder": { "type": "path", "path": folder }, "prompt": "{url} の #{number} に答えて", "enabled": false } }),
        )
        .await;
    let id = a["automation"]["id"].as_str().unwrap().to_string();
    let (r, _) = ask(
        &d,
        &mut sent,
        HubToDaemon::AutomationRun {
            request_id: "r".into(),
            id: id.clone(),
        },
    )
    .await;
    assert_eq!(r["ok"], true, "{r}");
    // The space that the empty {url} leaves at the start goes too (4rtofl/Gasho.Epic#1424).
    assert_eq!(started(&d)[0].2, "の # に答えて");

    let w = d
        .on_automation_control(
            "automation.add",
            &json!({ "automation": { "name": "直す", "trigger": { "type": "review", "repo": "o/r" },
                "folder": { "type": "worktree" }, "prompt": "/fix {number}" } }),
        )
        .await;
    let (r, _) = ask(
        &d,
        &mut sent,
        HubToDaemon::AutomationRun {
            request_id: "w".into(),
            id: w["automation"]["id"].as_str().unwrap().into(),
        },
    )
    .await;
    assert_eq!(r["error"], super::WORKTREE_NOT_RUN);
    let w = d
        .on_automation_control(
            "automation.add",
            &json!({ "automation": { "name": "答える", "trigger": { "type": "session", "in": dir.path().to_string_lossy() },
                "folder": { "type": "worktree" }, "prompt": "{session}" } }),
        )
        .await;
    let (r, _) = ask(
        &d,
        &mut sent,
        HubToDaemon::AutomationRun {
            request_id: "s".into(),
            id: w["automation"]["id"].as_str().unwrap().into(),
        },
    )
    .await;
    assert_eq!(r["error"], super::STOPPED_NOT_RUN);
    let (r, _) = ask(
        &d,
        &mut sent,
        HubToDaemon::AutomationRun {
            request_id: "n".into(),
            id: "nope".into(),
        },
    )
    .await;
    assert_eq!(r["error"], super::NO_SUCH_REACTION);

    // Past the day's limit: let pass, recorded and told, and answered with why.
    {
        let mut s = d.store();
        for i in 0..DAILY_LIMIT {
            let mut run = s.runs[0].clone();
            run.id = format!("x{i}");
            run.at = Int(now_ms());
            s.add_run(run);
        }
    }
    let (r, seen) = ask(
        &d,
        &mut sent,
        HubToDaemon::AutomationRun {
            request_id: "l".into(),
            id: id.clone(),
        },
    )
    .await;
    assert_eq!(r["ok"], false);
    assert!(r["error"].as_str().unwrap().contains("見送りました"));
    let run = &last(&seen, "automationRun")["run"];
    assert_eq!(run["skipped"], "dailyLimit");
    assert_eq!(
        d.store().runs_of(Some(&id), 1)[0].skipped,
        Some(AutomationSkip::DailyLimit)
    );
    assert_eq!(started(&d).len(), 1);
}

#[tokio::test]
async fn edit_renames_and_changes_the_emoji_and_keeps_the_definition() {
    let dir = tempfile::tempdir().unwrap();
    let (d, mut sent) = daemon(dir.path());
    let a = d
        .on_automation_control(
            "automation.add",
            &json!({ "automation": { "name": "朝", "emoji": "☀️", "trigger": { "type": "schedule", "at": "09:00" },
                "folder": { "type": "path", "path": dir.path().to_string_lossy() }, "prompt": "/cur" } }),
        )
        .await;
    let id = a["automation"]["id"].as_str().unwrap().to_string();
    let since = a["automation"]["activeSince"].clone();
    d.on_automation_control("automation.add", &json!({ "automation": schedule(dir.path(), "/cur") }))
        .await;
    let edit = |name: Option<&str>, emoji: Option<Option<&str>>| HubToDaemon::AutomationEdit {
        request_id: "e".into(),
        id: id.clone(),
        name: name.map(String::from),
        emoji: emoji.map(|e| e.map(String::from)),
    };
    let (r, seen) = ask(&d, &mut sent, edit(Some("朝の 9 時"), Some(Some("🌅")))).await;
    assert_eq!(r["ok"], true, "{r}");
    let told = &last(&seen, "automations")["automations"][0];
    assert_eq!((&told["name"], &told["emoji"]), (&json!("朝の 9 時"), &json!("🌅")));
    assert_eq!(told["activeSince"], since);
    assert_eq!(told["trigger"]["at"], "09:00");
    // Absent keeps the emoji; null takes it away.
    ask(&d, &mut sent, edit(Some("朝"), None)).await;
    assert_eq!(listed(&d, &id)["emoji"], "🌅");
    ask(&d, &mut sent, edit(None, Some(None))).await;
    assert!(listed(&d, &id).get("emoji").is_none());
    assert_eq!(listed(&d, &id)["name"], "朝");
    // Refused: another's name, a wrong emoji, an id not there.
    for m in [
        edit(Some("朝のまとめ"), None),
        edit(None, Some(Some("☀️☀️"))),
        edit(Some(""), None),
        HubToDaemon::AutomationEdit {
            request_id: "e".into(),
            id: "nope".into(),
            name: Some("x".into()),
            emoji: None,
        },
    ] {
        let (r, _) = ask(&d, &mut sent, m).await;
        assert_eq!(r["ok"], false, "{r}");
    }
    assert_eq!(listed(&d, &id)["name"], "朝");
}

#[tokio::test]
async fn remove_ends_its_conversation_and_takes_its_folder_away() {
    let dir = tempfile::tempdir().unwrap();
    let (d, mut sent) = daemon(dir.path());
    let (id, chat) = create(&d, &mut sent, "朝", None).await;
    let folder = dir.path().join("data").join("reactions").join(&id);
    // Its conversation, and one opened again in its folder; and a session elsewhere.
    managed(&d, &chat, &folder, &[]);
    managed(&d, "again", &folder, &[]);
    managed(&d, "other", dir.path(), &[]);
    let (other, _) = create(&d, &mut sent, "夜", None).await;
    let (r, seen) = ask(
        &d,
        &mut sent,
        HubToDaemon::AutomationRemove {
            request_id: "x".into(),
            id: id.clone(),
        },
    )
    .await;
    assert_eq!(r["ok"], true, "{r}");
    let told = &last(&seen, "automations")["automations"];
    assert_eq!(told.as_array().unwrap().len(), 1);
    assert_eq!(told[0]["id"], json!(other));
    let mut removed = d.automations.removed_chats.lock().unwrap().clone();
    removed.sort();
    assert_eq!(removed, ["again".to_string(), chat]);
    assert!(!folder.exists());
    let (r, _) = ask(
        &d,
        &mut sent,
        HubToDaemon::AutomationRemove {
            request_id: "y".into(),
            id: id.clone(),
        },
    )
    .await;
    assert_eq!(r["error"], super::NO_SUCH_REACTION);
    // `gasho-daemon automation remove` too.
    let r = d
        .on_automation_control("automation.remove", &json!({ "id": "夜" }))
        .await;
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(d.automations.removed_chats.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn chat_answers_its_session_follows_it_and_opens_its_conversation_again() {
    let dir = tempfile::tempdir().unwrap();
    let (d, mut sent) = daemon(dir.path());
    let (id, chat) = create(&d, &mut sent, "朝", None).await;
    let folder = dir.path().join("data").join("reactions").join(&id);
    let chat_of = async |d: &Arc<Daemon>, sent: &mut Sent| {
        let (r, _) = ask(
            d,
            sent,
            HubToDaemon::AutomationChat {
                request_id: "chat".into(),
                id: id.clone(),
            },
        )
        .await;
        assert_eq!(r["ok"], true, "{r}");
        r["sessionId"].as_str().unwrap().to_string()
    };
    // Its session is there: the same one.
    managed(&d, &chat, &folder, &[]);
    assert_eq!(chat_of(&d, &mut sent).await, chat);
    assert_eq!(chats(&d).len(), 1);
    // After /clear, by its id now.
    d.managed().remove(&chat);
    managed(&d, "cleared", &folder, &[&chat]);
    assert_eq!(chat_of(&d, &mut sent).await, "cleared");
    assert_eq!(listed(&d, &id)["chatSessionId"], "cleared");
    // Gone, with its conversation kept by Claude Code: opened again.
    d.managed().remove("cleared");
    let projects = dir.path().join("claude-dir").join("projects").join("-x");
    std::fs::create_dir_all(&projects).unwrap();
    std::fs::write(projects.join("cleared.jsonl"), "{}\n").unwrap();
    assert_eq!(chat_of(&d, &mut sent).await, "chat2");
    assert_eq!(chats(&d)[1].2.as_deref(), Some("cleared"));
    assert_eq!(listed(&d, &id)["chatSessionId"], "chat2");
    // Gone without a conversation (it never said anything): a new one in its folder.
    assert_eq!(chat_of(&d, &mut sent).await, "chat3");
    assert_eq!(
        chats(&d)[2],
        (folder.to_string_lossy().into_owned(), "朝".to_string(), None)
    );
    // Opened again by another way (session.resume): the session in its folder is its conversation.
    managed(&d, "resumed", &folder, &[]);
    d.emit_automations();
    assert_eq!(listed(&d, &id)["chatSessionId"], "resumed");

    // One added with `gasho-daemon automation add` has none until it is opened.
    let a = d
        .on_automation_control("automation.add", &json!({ "automation": schedule(dir.path(), "/cur") }))
        .await;
    let cli = a["automation"]["id"].as_str().unwrap().to_string();
    assert!(a["automation"].get("chatSessionId").is_none());
    let (r, _) = ask(
        &d,
        &mut sent,
        HubToDaemon::AutomationChat {
            request_id: "c2".into(),
            id: cli.clone(),
        },
    )
    .await;
    assert_eq!(r["sessionId"], "chat4");
    assert_eq!(listed(&d, &cli)["chatSessionId"], "chat4");
    assert!(Path::new(&chats(&d)[3].0).ends_with(Path::new("reactions").join(&cli)));
    let (r, _) = ask(
        &d,
        &mut sent,
        HubToDaemon::AutomationChat {
            request_id: "c3".into(),
            id: "nope".into(),
        },
    )
    .await;
    assert_eq!(r["ok"], false);
}

#[tokio::test]
async fn a_folder_kept_where_they_were_before_is_its_conversations_until_a_new_one_moves_it() {
    let dir = tempfile::tempdir().unwrap();
    let (d, mut sent) = daemon(dir.path());
    let a = d
        .on_automation_control("automation.add", &json!({ "automation": schedule(dir.path(), "/cur") }))
        .await;
    let id = a["automation"]["id"].as_str().unwrap().to_string();
    // In the automations' folder (~/.config/gasho), with what Claude Code wrote there.
    let old = dir.path().join("reactions").join(&id);
    std::fs::create_dir_all(old.join(".claude")).unwrap();
    std::fs::write(old.join(".claude/settings.local.json"), "{}").unwrap();
    let chat = async |d: &Arc<Daemon>, sent: &mut Sent, request_id: &str| {
        let (r, _) = ask(
            d,
            sent,
            HubToDaemon::AutomationChat {
                request_id: request_id.into(),
                id: id.clone(),
            },
        )
        .await;
        assert_eq!(r["ok"], true, "{r}");
        r["sessionId"].as_str().unwrap().to_string()
    };
    // A session there is its conversation.
    managed(&d, "before", &old, &[]);
    assert_eq!(chat(&d, &mut sent, "c1").await, "before");
    assert!(d.reaction_rule(&old.to_string_lossy()).is_some());
    // Gone without a conversation: a new one, in the folder moved out of ~/.config, in place of an empty one there.
    d.managed().remove("before");
    let new = dir.path().join("data").join("reactions").join(&id);
    std::fs::create_dir_all(&new).unwrap();
    assert_eq!(chat(&d, &mut sent, "c2").await, "chat1");
    assert_eq!(chats(&d)[0].0, new.to_string_lossy());
    assert!(new.join(".claude/settings.local.json").is_file());
    assert!(!old.exists());
    // Removed, both its folders go.
    std::fs::create_dir_all(&old).unwrap();
    let r = d.on_automation_control("automation.remove", &json!({ "id": id })).await;
    assert_eq!(r["ok"], true, "{r}");
    assert!(!new.exists() && !old.exists());
}

#[tokio::test]
async fn a_conversations_session_says_its_automation() {
    let dir = tempfile::tempdir().unwrap();
    let (d, mut sent) = daemon(dir.path());
    let (id, chat) = create(&d, &mut sent, "朝", None).await;
    managed(&d, &chat, &dir.path().join("data").join("reactions").join(&id), &[]);
    managed(&d, "work", dir.path(), &[]);
    // A session the automation started when it ran is not its conversation.
    d.managed().get_mut("work").unwrap().reaction_id = Some(id.clone());
    // A folder of an automation that is not there (any more).
    managed(&d, "gone", &dir.path().join("data").join("reactions").join("beef"), &[]);
    let info = |id: &str| {
        crate::daemon::new_session(&AgentRow {
            session_id: Some(id.into()),
            ..AgentRow::default()
        })
    };
    let view = d.launched_view(vec![info(&chat), info("work"), info("gone")]);
    assert_eq!(view[0].automation_id.as_deref(), Some(id.as_str()));
    assert_eq!(view[1].automation_id, None);
    assert_eq!(view[2].automation_id, None);
    // Its conversation was not started by a run of it.
    assert_eq!(view[0].reaction_id, None);
    assert_eq!(view[1].reaction_id.as_deref(), Some(id.as_str()));
}

#[tokio::test]
async fn a_conversations_session_says_its_automation_while_it_starts() {
    let dir = tempfile::tempdir().unwrap();
    let (d, mut sent) = daemon(dir.path());
    let views = |d: &Daemon| d.automations.chat_views.lock().unwrap().clone();
    // Made from a screen: before the draft is kept, what is sent says it (4rtofl/Gasho.Daemon#257).
    let (id, _) = create(&d, &mut sent, "朝", None).await;
    assert_eq!(views(&d), [Some(id.clone())]);
    let chat = async |d: &Arc<Daemon>, sent: &mut Sent, of: &str| {
        let (r, _) = ask(
            d,
            sent,
            HubToDaemon::AutomationChat {
                request_id: "chat".into(),
                id: of.into(),
            },
        )
        .await;
        assert_eq!(r["ok"], true, "{r}");
        r["sessionId"].as_str().unwrap().to_string()
    };
    // Its session gone without a conversation: a new one.
    assert_eq!(chat(&d, &mut sent, &id).await, "chat2");
    assert_eq!(chats(&d)[1].2, None);
    // Gone with its conversation kept by Claude Code: opened again.
    let projects = dir.path().join("claude-dir").join("projects").join("-x");
    std::fs::create_dir_all(&projects).unwrap();
    std::fs::write(projects.join("chat2.jsonl"), "{}\n").unwrap();
    assert_eq!(chat(&d, &mut sent, &id).await, "chat3");
    assert_eq!(chats(&d)[2].2.as_deref(), Some("chat2"));
    // One added with `gasho-daemon automation add`, opened for the first time.
    let a = d
        .on_automation_control("automation.add", &json!({ "automation": schedule(dir.path(), "/cur") }))
        .await;
    let cli = a["automation"]["id"].as_str().unwrap().to_string();
    assert_eq!(chat(&d, &mut sent, &cli).await, "chat4");
    assert_eq!(views(&d), [Some(id.clone()), Some(id.clone()), Some(id), Some(cli)]);
}

#[tokio::test]
async fn a_run_whose_session_ended_before_its_reply_is_finished_without_one() {
    let dir = tempfile::tempdir().unwrap();
    let (d, mut sent) = daemon(dir.path());
    let a = d
        .on_automation_control("automation.add", &json!({ "automation": schedule(dir.path(), "/cur") }))
        .await;
    let id = a["automation"]["id"].as_str().unwrap().to_string();
    let (r, _) = ask(
        &d,
        &mut sent,
        HubToDaemon::AutomationRun {
            request_id: "r".into(),
            id: id.clone(),
        },
    )
    .await;
    let session = r["sessionId"].as_str().unwrap().to_string();
    // It runs: nothing changes.
    managed(&d, &session, dir.path(), &[]);
    d.look_at_automations().await;
    assert!(d.store().runs[0].finished_at.is_none());
    // It was removed before it replied.
    d.managed().remove(&session);
    drain(&mut sent);
    d.look_at_automations().await;
    let run = d.store().runs[0].clone();
    assert!(run.finished_at.is_some() && run.summary.is_none());
    assert_eq!(last(&drain(&mut sent), "automationRun")["run"]["id"], json!(run.id));
}
