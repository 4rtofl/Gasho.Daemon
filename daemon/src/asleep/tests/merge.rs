// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The sessions of a row of Claude Code's accounts that is the account of another (4rtofl/Gasho.Epic#2156): when they go
// to the row that is kept, and that none is ended for it while it works. The rows and their folders are
// accounts/tests/merge.rs's.
use super::*;
use crate::accounts::Agent;

/// Another account added from Gasho.
const OTHER: &str = "6f9619ff-8b86-d011-b42d-00c04fc964ff";

fn who(org: &str, trusted: &[&str]) -> String {
    let projects: serde_json::Map<String, Value> = trusted
        .iter()
        .map(|f| (f.to_string(), json!({ "hasTrustDialogAccepted": true })))
        .collect();
    json!({
        "oauthAccount": { "emailAddress": "same@example.com", "accountUuid": "acc-1", "organizationUuid": org },
        "projects": projects,
    })
    .to_string()
}

fn row_of(s: &Setup, id: &str) -> PathBuf {
    s.dir.join("accounts/claude").join(id)
}

/// "home" and the account ACCOUNT are logged in to one account, and the session runs with ACCOUNT, which trusts its
/// folder. The fake `claude` says an account is logged out while its folder holds a file `logged-out`, and keeps what
/// it is asked in claude-calls.log.
async fn twice() -> Setup {
    let s = setup().await;
    crate::util::write_program(
        Path::new(&s.claude),
        &format!(
            r#"#!/bin/sh
if [ "$1" = auth ]; then
  echo "$2" >> '{log}'
  if [ -e "${{CLAUDE_CONFIG_DIR:-{home}}}/logged-out" ]; then echo '{{"loggedIn":false}}'; exit 1; fi
  echo '{{"loggedIn":true,"authMethod":"claude.ai"}}'; exit 0
fi
cat '{agents}'
"#,
            log = s.dir.join("claude-calls.log").display(),
            home = s.claude_dir.display(),
            agents = s.dir.join("agents.json").display(),
        ),
    );
    std::fs::write(s.claude_dir.join(".claude.json"), who("org-1", &[])).unwrap();
    std::fs::write(s.claude_dir.join(".credentials.json"), "home's login").unwrap();
    std::fs::write(row_of(&s, ACCOUNT).join(".claude.json"), who("org-1", &[&s.folder])).unwrap();
    std::fs::write(row_of(&s, ACCOUNT).join(".credentials.json"), "the row's login").unwrap();
    s.d.managed().get_mut(SID).unwrap().account = Some(ACCOUNT.into());
    s.d.save_managed().await;
    s
}

fn rows(d: &Daemon) -> Vec<String> {
    let listed = d.accounts.machine(true, false, false).claude.unwrap().accounts;
    listed.into_iter().map(|a| a.id).collect()
}

/// The session as gasho-daemon keeps it asleep, its Claude Code ended.
async fn asleep(s: &Setup) {
    s.d.hibernate(SID, "auto").await;
    s.term.agents(json!([]));
    s.d.refresh_wait().await;
    assert!(hibernated(&s.d, SID).is_some());
}

fn merged(s: &Setup, d: &Daemon) {
    assert_eq!(rows(d), ["home"]);
    assert!(!row_of(s, ACCOUNT).exists());
    assert_eq!(d.managed().get(SID).unwrap().account.as_deref(), Some("home"));
    assert_eq!(s.saved()[0].account.as_deref(), Some("home"));
    assert_eq!(
        std::fs::read_to_string(s.claude_dir.join(".credentials.json")).unwrap(),
        "home's login"
    );
    let calls = std::fs::read_to_string(s.dir.join("claude-calls.log")).unwrap();
    assert!(!calls.contains("logout"), "{calls}");
}

/// Both are there still, with the session as it was.
fn untouched(s: &Setup, d: &Daemon) {
    assert_eq!(rows(d), ["home", ACCOUNT]);
    assert!(row_of(s, ACCOUNT).join(".credentials.json").is_file());
    assert_eq!(d.managed().get(SID).unwrap().account.as_deref(), Some(ACCOUNT));
}

/// Conditions 1, 2 and 13.
#[test]
fn a_hibernated_session_of_the_row_goes_on_as_the_same_conversation_with_home() {
    rt().block_on(async {
        let s = twice().await;
        asleep(&s).await;
        s.d.merge_same_accounts().await;
        merged(&s, &s.d);
        // It was not brought back for it.
        assert!(s.term.t().started.is_empty());

        assert!(s.d.wake_asked(SID).ok);
        waking(&s.d).await;
        assert!(hibernated(&s.d, SID).is_none());
        assert_eq!(s.term.t().started[0].args[1..3], ["--resume", SID]);
        assert_eq!(config_dir(&s, 0), None);
        assert_eq!(account_of(&s).as_deref(), Some("home"));
    });
}

/// Conditions 3, 4 and 5: what keeps a session from being hibernated keeps it, and the row, as they are.
#[test]
fn a_session_at_work_is_not_ended_and_keeps_the_row_until_it_sleeps_while_new_ones_start_with_home() {
    rt().block_on(async {
        // Also where sessions do not hibernate by themselves.
        for after in [Some(HOUR), None] {
            for work in ["turn", "background", "scheduled"] {
                let mut s = twice().await;
                s.d.accounts.set_default(Agent::Claude, ACCOUNT).await.unwrap();
                (s.d, s.sent) = make_hibernating(&s.dir, &s.claude_dir, &s.claude, &s.term, END_WAIT, None, after);
                let mut m = ManagedSession::new(SID, "t1", s.first.0, &s.folder, "眠るセッション");
                m.launched_at = Int(now_ms() - 5 * HOUR);
                m.account = Some(ACCOUNT.into());
                s.d.managed().add(m);
                if work == "turn" {
                    let mut busy = row(s.first.0, SID, &s.folder);
                    busy["status"] = json!("busy");
                    s.term.agents(json!([busy]));
                }
                s.d.refresh_wait().await;
                match work {
                    "background" => {
                        let task: gasho_protocol::BackgroundTask = serde_json::from_value(
                            json!({ "id": "b1", "kind": "shell", "title": "run", "startedAt": now_ms() }),
                        )
                        .unwrap();
                        let mut state = s.d.state.lock().unwrap();
                        state.tracked.get_mut(SID).unwrap().background = Some(vec![task]);
                    }
                    "scheduled" => {
                        let at = now_ms() - 4 * HOUR;
                        s.d.managed().get_mut(SID).unwrap().set_scheduled_at(Some(at));
                    }
                    _ => {}
                }
                s.d.hibernate_idle().await;
                s.d.merge_same_accounts().await;
                assert!(!signalled(&s.first.1), "{after:?} {work}");
                assert!(hibernated(&s.d, SID).is_none());
                untouched(&s, &s.d);
                // The default has gone already, and nothing new starts with the row.
                assert_eq!(s.d.accounts.default_id(Agent::Claude), "home");
                for asked in [Some(ACCOUNT), None] {
                    let start = s.d.account_to_start(None, asked, Some(ACCOUNT.into()));
                    assert_eq!(start.as_deref(), Ok("home"), "{asked:?}");
                }
                assert!(!s.d.accounts.set_default(Agent::Claude, ACCOUNT).await.unwrap());

                // Its work is over.
                if let Some(i) = s.d.state.lock().unwrap().tracked.get_mut(SID) {
                    i.background = None;
                }
                s.d.managed().get_mut(SID).unwrap().set_scheduled_at(None);
                s.term.agents(json!([row(s.first.0, SID, &s.folder)]));
                s.d.refresh_wait().await;
                if after.is_some() {
                    // Not ended for the merge: it hibernates as it would have, and comes back when it is used.
                    s.d.merge_same_accounts().await;
                    assert!(!signalled(&s.first.1), "{work}");
                    untouched(&s, &s.d);
                    s.d.hibernate_idle().await;
                    s.term.agents(json!([]));
                    s.d.refresh_wait().await;
                    s.d.merge_same_accounts().await;
                    assert!(s.term.t().started.is_empty());
                } else {
                    // It never sleeps by itself: once nothing is left in the prompt cache, it goes on with "home".
                    s.d.merge_same_accounts().await;
                    assert!(signalled(&s.first.1), "{work}");
                    assert_eq!(s.term.t().started.len(), 1);
                    assert_eq!(s.term.t().started[0].args[1..3], ["--resume", SID]);
                    assert_eq!(config_dir(&s, 0), None);
                    assert!(hibernated(&s.d, SID).is_none());
                }
                merged(&s, &s.d);
            }
        }
    });
}

#[test]
fn where_sessions_do_not_hibernate_one_used_lately_or_open_in_a_terminal_is_not_ended_for_it() {
    rt().block_on(async {
        for why in ["used", "typed", "open"] {
            let mut s = twice().await;
            (s.d, s.sent) = make_hibernating(&s.dir, &s.claude_dir, &s.claude, &s.term, END_WAIT, None, None);
            let mut m = ManagedSession::new(SID, "t1", s.first.0, &s.folder, "眠るセッション");
            m.launched_at = Int(now_ms() - if why == "used" { HOUR / 2 } else { 5 * HOUR });
            m.account = Some(ACCOUNT.into());
            s.d.managed().add(m);
            s.d.refresh_wait().await;
            match why {
                "typed" => s.term.t().typed = "打ちかけ".into(),
                "open" => s.term.t().viewers = 1,
                _ => {}
            }
            s.d.merge_same_accounts().await;
            assert!(!signalled(&s.first.1), "{why}");
            untouched(&s, &s.d);
        }
    });
}

#[test]
fn a_session_that_does_not_come_back_with_home_goes_on_with_the_row_and_is_not_tried_again() {
    rt().block_on(async {
        let mut s = twice().await;
        (s.d, s.sent) = make_hibernating(&s.dir, &s.claude_dir, &s.claude, &s.term, END_WAIT, None, None);
        let mut m = ManagedSession::new(SID, "t1", s.first.0, &s.folder, "眠るセッション");
        m.launched_at = Int(now_ms() - 5 * HOUR);
        m.account = Some(ACCOUNT.into());
        s.d.managed().add(m);
        s.d.refresh_wait().await;
        s.term.t().fail_once = true;
        s.d.merge_same_accounts().await;
        untouched(&s, &s.d);
        assert!(hibernated(&s.d, SID).is_none());
        assert_eq!(config_dir(&s, 0), Some(account_dir(&s)));

        s.d.managed().get_mut(SID).unwrap().launched_at = Int(now_ms() - 5 * HOUR);
        s.d.merge_same_accounts().await;
        assert_eq!(s.term.t().started.len(), 1);
        untouched(&s, &s.d);
    });
}

/// Condition 2, before the session was seen to: it is woken, or forked, while the row waits.
#[test]
fn a_session_of_a_row_that_waits_wakes_and_forks_with_the_one_kept() {
    rt().block_on(async {
        let s = twice().await;
        s.d.merge_same_accounts().await;
        untouched(&s, &s.d);
        *s.term.listed_as.lock().unwrap() = FORK.into();
        let r = s.d.fork(SID, None, None, None).await;
        assert!(r.ok, "{r:?}");
        assert_eq!(config_dir(&s, 0), None);
        assert_eq!(s.d.managed().get(FORK).unwrap().account.as_deref(), Some("home"));

        let s = twice().await;
        s.d.merge_same_accounts().await;
        asleep(&s).await;
        assert!(s.d.wake_asked(SID).ok);
        waking(&s.d).await;
        assert!(hibernated(&s.d, SID).is_none());
        assert_eq!(config_dir(&s, 0), None);
        assert_eq!(account_of(&s).as_deref(), Some("home"));
        assert_eq!(s.saved()[0].account.as_deref(), Some("home"));
        // Nothing uses the row any more.
        s.d.merge_same_accounts().await;
        merged(&s, &s.d);
    });
}

/// Condition 10.
#[test]
fn while_home_is_logged_out_neither_the_rows_the_default_nor_the_sessions_change() {
    rt().block_on(async {
        let s = twice().await;
        s.d.accounts.set_default(Agent::Claude, ACCOUNT).await.unwrap();
        asleep(&s).await;
        let out = s.claude_dir.join("logged-out");
        std::fs::write(&out, "").unwrap();
        s.d.merge_same_accounts().await;
        untouched(&s, &s.d);
        assert_eq!(s.saved()[0].account.as_deref(), Some(ACCOUNT));
        assert_eq!(s.d.accounts.default_id(Agent::Claude), ACCOUNT);
        assert_eq!(s.d.account_to_start(None, Some(ACCOUNT), None).as_deref(), Ok(ACCOUNT));

        // Condition 7: logged in later, it is seen to then.
        std::fs::remove_file(&out).unwrap();
        s.d.merge_same_accounts().await;
        merged(&s, &s.d);
        assert_eq!(s.d.accounts.default_id(Agent::Claude), "home");
    });
}

/// Conditions 8 and 9.
#[test]
fn the_session_of_another_organizations_row_stays_with_it() {
    rt().block_on(async {
        for own in [who("org-2", &[]), "{}".into()] {
            let s = twice().await;
            std::fs::write(row_of(&s, ACCOUNT).join(".claude.json"), own).unwrap();
            asleep(&s).await;
            s.d.merge_same_accounts().await;
            untouched(&s, &s.d);
        }
    });
}

/// Condition 6.
#[test]
fn of_two_rows_added_the_sessions_of_the_one_gone_go_on_with_the_default() {
    rt().block_on(async {
        let mut s = twice().await;
        std::fs::write(s.claude_dir.join(".claude.json"), who("org-home", &[])).unwrap();
        std::fs::create_dir_all(row_of(&s, OTHER)).unwrap();
        std::fs::write(row_of(&s, OTHER).join(".claude.json"), who("org-1", &[])).unwrap();
        let saved = json!({ "claude": { "default": OTHER, "accounts": [ACCOUNT, OTHER] } });
        std::fs::write(s.dir.join("accounts.json"), saved.to_string()).unwrap();
        asleep(&s).await;
        (s.d, s.sent) = s.make();
        s.d.load_managed().await;
        s.d.merge_same_accounts().await;
        assert_eq!(rows(&s.d), ["home", OTHER]);
        assert!(!row_of(&s, ACCOUNT).exists());
        assert_eq!(s.d.accounts.default_id(Agent::Claude), OTHER);
        assert!(s.d.wake_asked(SID).ok);
        waking(&s.d).await;
        assert_eq!(
            config_dir(&s, 0),
            Some(row_of(&s, OTHER).to_string_lossy().into_owned())
        );
    });
}

/// Condition 11: wherever gasho-daemon stops, the session's account is saved, and the next start goes on.
#[test]
fn stopped_anywhere_on_the_way_the_session_has_a_saved_account_and_the_next_start_ends_it() {
    rt().block_on(async {
        for stop in ["sessions", "files", "list", "folder"] {
            let mut s = twice().await;
            s.d.accounts.set_default(Agent::Claude, ACCOUNT).await.unwrap();
            asleep(&s).await;
            std::fs::create_dir_all(row_of(&s, ACCOUNT).join("plans")).unwrap();
            std::fs::write(row_of(&s, ACCOUNT).join("plans/p.md"), "a plan").unwrap();
            // What cannot be done there is as far as a stopped gasho-daemon came.
            let in_the_way = match stop {
                "sessions" => Some(s.dir.join("managed.json")),
                "files" => Some(s.dir.join("accounts/merged")),
                "list" => Some(s.dir.join("accounts.json.tmp")),
                _ => None,
            };
            match (stop, &in_the_way) {
                ("sessions", Some(file)) => {
                    // The sessions cannot be saved: a folder is where the file goes.
                    std::fs::rename(file, s.dir.join("managed.kept")).unwrap();
                    std::fs::create_dir_all(file.join("x")).unwrap();
                }
                ("list", Some(file)) => {
                    s.d.accounts.set_default(Agent::Claude, "home").await.unwrap();
                    std::fs::create_dir(file).unwrap();
                }
                (_, Some(file)) => std::fs::write(file, "").unwrap(),
                _ => {}
            }
            s.d.merge_same_accounts().await;
            match (stop, &in_the_way) {
                ("sessions", Some(file)) => {
                    std::fs::remove_dir_all(file).unwrap();
                    std::fs::rename(s.dir.join("managed.kept"), file).unwrap();
                }
                ("list", Some(file)) => std::fs::remove_dir(file).unwrap(),
                (_, Some(file)) => std::fs::remove_file(file).unwrap(),
                _ => {
                    // It came to the end: as if the folder, and a session that was not saved in time, were still there.
                    std::fs::create_dir_all(row_of(&s, ACCOUNT).join("plans")).unwrap();
                    std::fs::write(row_of(&s, ACCOUNT).join("plans/late.md"), "late").unwrap();
                    let text = std::fs::read_to_string(s.dir.join("managed.json")).unwrap();
                    let text = text.replace("\"account\": \"home\"", &format!("\"account\": \"{ACCOUNT}\""));
                    assert!(text.contains(ACCOUNT), "{text}");
                    std::fs::write(s.dir.join("managed.json"), text).unwrap();
                }
            }

            (s.d, s.sent) = s.make();
            s.d.load_managed().await;
            let account = s.d.managed().get(SID).unwrap().account.clone().unwrap();
            if stop == "folder" {
                assert_eq!(s.d.claude_account_of(SID).as_deref(), Some("home"));
                assert_eq!(
                    std::fs::read_to_string(s.claude_dir.join("plans/late.md")).unwrap(),
                    "late"
                );
            } else {
                assert!(s.d.accounts.has(Agent::Claude, &account), "{stop}");
                assert!(row_of(&s, ACCOUNT).join(".credentials.json").is_file(), "{stop}");
            }
            s.d.merge_same_accounts().await;
            merged(&s, &s.d);
            assert_eq!(s.d.accounts.default_id(Agent::Claude), "home");
            assert_eq!(
                std::fs::read_to_string(s.claude_dir.join("plans/p.md")).unwrap(),
                "a plan",
                "{stop}"
            );
        }
    });
}

/// The one kept is another person's by now: the conversation is not sent to them.
#[test]
fn a_session_of_an_id_gone_does_not_go_to_another_persons_login() {
    rt().block_on(async {
        let mut s = twice().await;
        asleep(&s).await;
        s.d.merge_same_accounts().await;
        merged(&s, &s.d);
        s.d.managed().get_mut(SID).unwrap().account = Some(ACCOUNT.into());
        std::fs::write(s.claude_dir.join(".claude.json"), who("org-2", &[])).unwrap();
        s.d.merge_same_accounts().await;
        assert_eq!(account_of(&s).as_deref(), Some(ACCOUNT));
        assert!(s.d.account_to_start(None, Some(ACCOUNT), None).is_err());
        assert!(s.d.wake_asked(SID).ok);
        waking(&s.d).await;
        assert!(s.term.t().started.is_empty());
        let shown = s.shown().unwrap();
        assert!(shown["resumeError"].as_str().unwrap().contains("ログアウト"), "{shown}");
    });
}

/// "home" does not trust the folder yet: Claude Code asks, and the person's answer with the row is given once.
#[test]
fn a_folder_trusted_with_the_row_is_trusted_with_home_as_the_session_comes_back_there() {
    rt().block_on(async {
        for by in ["merged", "waiting"] {
            let s = twice().await;
            if by == "waiting" {
                s.d.merge_same_accounts().await;
                untouched(&s, &s.d);
            }
            asleep(&s).await;
            if by == "merged" {
                s.d.merge_same_accounts().await;
                merged(&s, &s.d);
            }
            s.term.t().asks_trust = Some(false);
            assert!(s.d.wake_asked(SID).ok);
            waking(&s.d).await;
            assert!(hibernated(&s.d, SID).is_none(), "{by}");
            assert_eq!(s.term.t().asks_trust, None);
            assert_eq!(config_dir(&s, 0), None);

            // It is asked again some day: that is the person's to answer.
            asleep(&s).await;
            s.term.t().asks_trust = Some(false);
            assert!(s.d.wake_asked(SID).ok);
            waking(&s.d).await;
            assert!(hibernated(&s.d, SID).is_some(), "{by}");
            assert_eq!(s.term.t().asks_trust, Some(false));
        }
    });
}

#[test]
fn a_folder_without_a_record_of_trust_with_the_row_is_not_trusted_for_the_person() {
    rt().block_on(async {
        for own in [who("org-1", &[]), who("org-1", &["/another/folder"])] {
            for by in ["merged", "waiting"] {
                let mut s = twice().await;
                std::fs::write(row_of(&s, ACCOUNT).join(".claude.json"), &own).unwrap();
                if by == "waiting" {
                    s.d.merge_same_accounts().await;
                }
                asleep(&s).await;
                if by == "merged" {
                    s.d.merge_same_accounts().await;
                }
                s.term.t().asks_trust = Some(false);
                assert!(s.d.wake_asked(SID).ok);
                waking(&s.d).await;
                assert_eq!(s.term.t().asks_trust, Some(false), "{by}");
                assert!(hibernated(&s.d, SID).is_some());
                let shown = s.shown().unwrap();
                assert!(shown["resumeError"].as_str().unwrap().contains("信頼"), "{shown}");
            }
        }
    });
}
