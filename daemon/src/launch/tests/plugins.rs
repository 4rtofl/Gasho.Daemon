// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What a plugin's component does with sessions and worktrees (daemon/plugin_work.rs; 4rtofl/Gasho.Daemon#475, the
// numbers are of its 完了の条件). Codex's: daemon/codex/tests.rs.
use gasho_protocol::{SessionAwaiting, SessionInfoHibernation};
use gasho_wasm_host::core::LaunchOptions;

use super::*;
use crate::daemon::plugin_work::{RemoveUnused, used_by};

fn options(f: &Fixture) -> LaunchOptions {
    LaunchOptions {
        cwd: folder_of(f),
        name: Some("p".into()),
        trust: true,
        ..Default::default()
    }
}

// 3: without a model, the one picked in Gasho's settings, with its effort level; one there is not is told.
#[test]
fn a_session_a_plugin_starts_has_the_models_picked_in_gasho_unless_it_says_another() {
    rt().block_on(async {
        let set = |change: fn(&mut LaunchOptions)| async move {
            let f = fixture();
            let fake = Arc::new(FakeStart::new(&f));
            let (d, _) = f.daemon(fake.clone());
            d.accounts.set_catalog_for_tests(
                "home",
                serde_json::from_value(json!([{ "value": "claude-mythos-5-2", "displayName": "Mythos 5.2" }])).unwrap(),
            );
            d.on_launch_message(HubToDaemon::LaunchDefaults {
                effort: Some(EffortLevel::High),
                model: Some(SessionModel("opus".into())),
            });
            let mut o = options(&f);
            change(&mut o);
            let r = d.launch_for_plugin(o).await;
            assert_eq!(r.session_id.as_deref(), Some(SID), "{r:?}");
            let args = fake.started.lock().unwrap()[0].args.clone();
            (args[1..5].to_vec(), r.warning)
        };
        let (args, warning) = set(|_| {}).await;
        assert_eq!(args, ["--model", "opus", "--effort", "high"]);
        assert_eq!(warning, None);
        let (args, warning) = set(|o| o.model = Some("claude-mythos-5-2".into())).await;
        assert_eq!(args, ["--model", "claude-mythos-5-2", "--effort", "high"]);
        assert_eq!(warning, None);
        let (args, warning) = set(|o| o.effort = Some("low".into())).await;
        assert_eq!((args[3].as_str(), warning), ("low", None));
        // One that is not in the account's list is tried, and the person told.
        let (args, warning) = set(|o| o.model = Some("claude-gone-1".into())).await;
        assert_eq!(args[1], "claude-gone-1");
        assert!(warning.unwrap().contains("claude-gone-1"));
        // What Claude Code could not be given is left, for what the person picked.
        let (args, warning) = set(|o| {
            o.model = Some("a b".into());
            o.effort = Some("huge".into());
        })
        .await;
        assert_eq!(args, ["--model", "opus", "--effort", "high"]);
        let warning = warning.unwrap();
        assert!(warning.contains("a b") && warning.contains("huge"), "{warning}");
    });
}

#[test]
fn a_plugin_starts_no_agent_nor_profile_that_is_not_known() {
    rt().block_on(async {
        let f = fixture();
        let fake = Arc::new(FakeStart::new(&f));
        let (d, _) = f.daemon(fake.clone());
        for change in [
            (|o: &mut LaunchOptions| o.agent = Some("newer".into())) as fn(&mut LaunchOptions),
            |o| o.profile = Some("poem".into()),
        ] {
            let mut o = options(&f);
            change(&mut o);
            let r = d.launch_for_plugin(o).await;
            assert!(r.error.unwrap().contains("更新してください"));
        }
        assert!(fake.started.lock().unwrap().is_empty());
    });
}

// 4: as a start from a screen that shows them.
#[test]
fn a_session_a_plugin_starts_with_tables_has_the_guide_to_them() {
    rt().block_on(async {
        for tables in [true, false] {
            let f = fixture();
            let fake = Arc::new(FakeStart::new(&f));
            let (d, _) = f.daemon_with_mcp(fake.clone());
            let r = d.launch_for_plugin(LaunchOptions { tables, ..options(&f) }).await;
            assert_eq!(r.session_id.as_deref(), Some(SID), "{r:?}");
            let args = fake.started.lock().unwrap()[0].args.clone();
            let at = args.iter().position(|a| a == "--append-system-prompt").unwrap();
            assert_eq!(args[at + 1].contains(crate::visuals::TABLE_RULE_TEXT), tables);
            assert_eq!(d.managed().get(SID).unwrap().tables, tables);
        }
    });
}

// 4rtofl/Gasho.Daemon#500: only the person's screen gives the orchestration tools.
#[test]
fn a_session_a_plugin_starts_has_no_orchestration_tools() {
    rt().block_on(async {
        let f = fixture();
        let fake = Arc::new(FakeStart::new(&f));
        let (d, _) = f.daemon_with_mcp(fake.clone());
        let r = d.launch_for_plugin(options(&f)).await;
        assert_eq!(r.session_id.as_deref(), Some(SID), "{r:?}");
        let args = fake.started.lock().unwrap()[0].args.clone();
        assert!(!args.iter().any(|a| a.contains("orchestration")), "{args:?}");
        let started = d.managed().get(SID).unwrap().start_options();
        assert!(!started.orchestration && started.subtask.is_none());
    });
}

// 5: each thing that keeps a worktree from being removed.
#[test]
fn a_session_uses_its_worktree_while_it_works_waits_or_was_used_a_short_while_ago() {
    const NOW: i64 = 1_000_000;
    let minute = Duration::from_secs(60);
    let idle = || {
        let mut i = crate::daemon::new_session_for_tests("s1", "/w");
        i.name = Some("直す".into());
        i.status = SessionStatus::Idle;
        i.started_at = Some(Int(1000));
        i.last_activity_at = Some(Int(NOW - 60_000));
        i
    };
    assert_eq!(used_by(&idle(), &[], minute, NOW), None);
    type Change = fn(&mut SessionInfo);
    let changes: [(Change, &str); 9] = [
        (|i| i.status = SessionStatus::Busy, "作業中"),
        (|i| i.hibernation = Some(SessionInfoHibernation::Resuming), "作業中"),
        (|i| i.status = SessionStatus::Waiting, "答えを待って"),
        (|i| i.pending_inputs = Some(Int(1)), "入力が待って"),
        (
            |i| {
                i.background =
                    serde_json::from_value(json!([{ "id": "b", "kind": "shell", "title": "build" }])).unwrap()
            },
            "裏で作業中",
        ),
        (
            |i| {
                i.awaiting = Some(SessionAwaiting {
                    at: Int(1),
                    for_: "CI の結果".into(),
                    then: "直す".into(),
                })
            },
            "CI の結果",
        ),
        (|i| i.last_activity_at = Some(Int(NOW - 59_999)), "使ったばかり"),
        // Just started, with nothing said in it yet.
        (
            |i| {
                i.last_activity_at = None;
                i.started_at = Some(Int(NOW - 10));
            },
            "使ったばかり",
        ),
        (
            |i| {
                i.permission_requests =
                    serde_json::from_value(json!([{ "id": "p", "toolName": "Bash", "input": "{}", "at": 1 }])).unwrap()
            },
            "答えを待って",
        ),
    ];
    for (change, said) in changes {
        let mut i = idle();
        change(&mut i);
        let why = used_by(&i, &[], minute, NOW).unwrap_or_else(|| panic!("{said}: not used"));
        assert!(why.contains(said) && why.contains("直す"), "{why}");
    }
    let mut scheduled: gasho_protocol::ScheduledMessage = serde_json::from_value(json!({
        "id": "m", "sessionId": "s0", "text": "続けて", "sendAt": NOW + 5000, "createdAt": 1, "state": "waiting",
    }))
    .unwrap();
    let mut i = idle();
    assert_eq!(used_by(&i, std::slice::from_ref(&scheduled), minute, NOW), None);
    // By an id the session had before too.
    i.previous_session_ids = Some(vec!["s0".into()]);
    let why = used_by(&i, std::slice::from_ref(&scheduled), minute, NOW).unwrap();
    assert!(why.contains("予約"), "{why}");
    // One that failed is not to be sent.
    scheduled.state = gasho_protocol::ScheduledMessageState::Failed;
    assert_eq!(used_by(&i, &[scheduled], minute, NOW), None);
}

// 5: the worktree and its sessions stay while they are used, and go as with remove otherwise.
#[test]
fn a_worktree_that_is_used_is_not_removed_and_one_that_is_not_goes_with_its_sessions() {
    let t = crate::worktrees::tests::setup();
    rt().block_on(async {
        let f = fixture();
        let fake = Arc::new(FakeStart::new(&f));
        let (d, _) = f.daemon(fake.clone());
        let done = t.done.to_string_lossy().into_owned();
        let (mine, mine_c) = child(false);
        f.write_agents(
            json!([{ "pid": mine, "sessionId": "mine", "cwd": done, "name": "done-impl", "status": "idle" }]),
        );
        f.registry(mine, json!({ "pid": mine, "sessionId": "mine", "status": "busy" }));
        d.managed()
            .add(ManagedSession::new("mine", "t-mine", mine, &done, "done-impl"));
        let remove = || d.remove_unused_worktree(unused(&done));
        assert!(remove().await.unwrap_err().contains("作業中"));
        f.registry(mine, json!({ "pid": mine, "sessionId": "mine", "status": "idle" }));
        let id = d
            .schedule_create("mine", "続けて", crate::util::now_ms() + 600_000, InputFrom::Scheduled)
            .scheduled_id
            .unwrap();
        assert!(remove().await.unwrap_err().contains("予約"));
        assert!(t.done.exists() && is_alive(mine));
        assert!(d.schedule_cancel(&id).ok);
        // As remove: refused for its changes, then removed with its session.
        std::fs::write(t.done.join("new.txt"), "x").unwrap();
        assert_eq!(remove().await.unwrap().changes.map(|c| c.uncommitted.0), Some(1));
        std::fs::remove_file(t.done.join("new.txt")).unwrap();
        let r = remove().await.unwrap();
        assert_eq!(r.ended, Some(vec!["mine".to_string()]), "{r:?}");
        assert!(!t.done.exists() && !is_alive(mine));
        kill_child(&mine_c);
    });
}

pub(super) fn unused(path: &str) -> RemoveUnused {
    RemoveUnused {
        path: path.into(),
        branch: None,
        force: false,
        pushed: Vec::new(),
        unused_for: Duration::ZERO,
    }
}

/// Has git wait as it counts the changes of the worktree "done", from when the first file is there until the second is:
/// to count them, it reads a file whose time has changed through a filter, which waits.
pub(super) fn counting(t: &crate::worktrees::tests::Repo) -> (PathBuf, PathBuf) {
    let (counts, go) = (t.dir.join("counts"), t.dir.join("go"));
    let filter = t.dir.join("filter");
    let script = format!(
        "#!/bin/sh\n: >'{}'\nwhile [ ! -e '{}' ]; do sleep 0.05; done\nexec cat\n",
        counts.display(),
        go.display()
    );
    crate::util::write_program(&filter, &script);
    t.run(&t.repo, &["config", "filter.wait.clean", &filter.to_string_lossy()]);
    let info = t.repo.join(".git/info");
    std::fs::create_dir_all(&info).unwrap();
    std::fs::write(info.join("attributes"), "*.txt filter=wait\n").unwrap();
    std::fs::File::options()
        .write(true)
        .open(t.done.join("done-work.txt"))
        .unwrap()
        .set_modified(std::time::SystemTime::now() - Duration::from_secs(3600))
        .unwrap();
    (counts, go)
}

// 9: without the Gasho server, no plugin knows which screens show a worktree: it stays, also when the connection is lost
// while its changes are counted, and for the 30 seconds after it was made.
#[test]
fn a_worktree_is_not_removed_as_unused_without_the_gasho_server() {
    let t = crate::worktrees::tests::setup();
    rt().block_on(async {
        let f = fixture();
        let (d, _sent) = f.daemon(Arc::new(FakeStart::new(&f)));
        let done = t.done.to_string_lossy().into_owned();
        d.hub.set_connected_for_tests(None);
        let why = d.remove_unused_worktree(unused(&done)).await.unwrap_err();
        assert!(why.contains("Gasho サーバーとつながっていない"), "{why}");
        assert!(t.done.exists());

        let (counts, go) = counting(&t);
        d.hub.set_connected_for_tests(Some(Duration::from_secs(31)));
        let lost = async {
            until("the changes to be counted", || counts.exists()).await;
            d.hub.set_connected_for_tests(None);
            std::fs::write(&go, "").unwrap();
        };
        let (r, ()) = tokio::join!(d.remove_unused_worktree(unused(&done)), lost);
        let why = r.unwrap_err();
        assert!(why.contains("Gasho サーバーとつながっていない"), "{why}");
        assert!(t.done.exists());

        // Counting takes less than what is left of the 30 seconds.
        d.hub.set_connected_for_tests(Some(Duration::from_secs(5)));
        let why = d.remove_unused_worktree(unused(&done)).await.unwrap_err();
        assert!(why.contains("つながり直したばかり"), "{why}");
        assert!(t.done.exists());

        d.hub.set_connected_for_tests(Some(Duration::from_secs(31)));
        let r = d.remove_unused_worktree(unused(&done)).await.unwrap();
        assert!(r.ok && !t.done.exists(), "{r:?}");
    });
}

// 10: nor when the sessions could not be read just before, as one that works there may not be known. "削除…" of a screen
// (worktree.remove) removes it all the same, as before.
#[test]
fn a_worktree_is_not_removed_as_unused_when_the_sessions_could_not_be_read() {
    let t = crate::worktrees::tests::setup();
    rt().block_on(async {
        let f = fixture();
        let (d, _sent) = f.daemon(Arc::new(FakeStart::new(&f)));
        let done = t.done.to_string_lossy().into_owned();
        let not_read = async || {
            std::fs::write(&f.agents, "not json").unwrap();
            let why = d.remove_unused_worktree(unused(&done)).await.unwrap_err();
            assert!(why.contains("セッションの一覧を読めなかった"), "{why}");
            assert!(t.done.exists());
        };
        // Never read since gasho-daemon started.
        not_read().await;
        // Read: what keeps it is its changes.
        f.write_agents(json!([]));
        std::fs::write(t.done.join("new.txt"), "x").unwrap();
        let r = d.remove_unused_worktree(unused(&done)).await.unwrap();
        assert_eq!(r.changes.map(|c| c.uncommitted.0), Some(1));
        std::fs::remove_file(t.done.join("new.txt")).unwrap();
        // Read before, and not this time.
        not_read().await;
        d.hub.set_connected_for_tests(None);
        let r = d.remove_worktree(&done, None, false, &[]).await;
        assert!(r.ok && !t.done.exists(), "{r:?}");
    });
}

// 10: where there is no Claude Code, it has no sessions: a worktree there is removed as before.
#[test]
fn a_worktree_that_is_not_used_is_removed_where_there_is_no_claude_code() {
    let t = crate::worktrees::tests::setup();
    rt().block_on(async {
        let f = fixture();
        std::fs::remove_file(&f.claude).unwrap();
        let (d, _sent) = f.daemon(Arc::new(FakeStart::new(&f)));
        let r = d
            .remove_unused_worktree(unused(&t.done.to_string_lossy()))
            .await
            .unwrap();
        assert!(r.ok && !t.done.exists(), "{r:?}");
    });
}
