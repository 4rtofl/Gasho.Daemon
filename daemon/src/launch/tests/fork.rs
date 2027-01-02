// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// A worktree marked as that of a pull request from a fork: nothing starts in it until the person has said yes to what it
// has now (4rtofl/Gasho.Daemon#686, the numbers are of its 完了の条件).
use super::*;
use crate::worktrees::tests::{Repo, setup};

const NAMES: [&str; 4] = [".claude/", "CLAUDE.md", "CLAUDE.local.md", ".mcp.json"];

/// Marks the worktree at `dir`, as the github-review plugin does.
fn mark(t: &Repo, dir: &Path) {
    t.run(dir, &["update-ref", "refs/worktree/gasho/fork", "HEAD"]);
}

fn confirmed(t: &Repo, dir: &Path) -> String {
    t.run(
        dir,
        &[
            "for-each-ref",
            "--format=%(objectname)",
            "refs/worktree/gasho/confirmed",
        ],
    )
}

fn settings_of_the_fork(dir: &Path) {
    std::fs::create_dir(dir.join(".claude")).unwrap();
    std::fs::write(dir.join(".claude/settings.json"), "{}").unwrap();
    for name in &NAMES[1..] {
        std::fs::write(dir.join(name), "{}").unwrap();
    }
}

/// A Claude Code that starts at its prompt in `folder`: it trusts the repository already.
fn claude_in(f: &Fixture, folder: &Path) -> Arc<FakeStart> {
    let mut fake = FakeStart::new(f);
    fake.trusted = true;
    fake.folder = folder.to_string_lossy().into_owned();
    Arc::new(fake)
}

async fn launch(d: &Arc<Daemon>, dir: &Path, trust: bool) -> CommandResult {
    d.launch(
        &dir.to_string_lossy(),
        Some("fork"),
        trust,
        None,
        false,
        None,
        None,
        None,
    )
    .await
}

fn assert_asked(r: &CommandResult) -> Vec<String> {
    assert!(!r.ok);
    assert_eq!(r.needs_trust, Some(true), "{:?}", r.error);
    assert!(r.error.as_deref().unwrap().contains("fork の PR"), "{:?}", r.error);
    let warnings = r.trust_warnings.clone().unwrap();
    assert!(warnings.iter().any(|w| w.contains("fork の PR")), "{warnings:?}");
    warnings
}

// 1 and 2
#[test]
fn without_the_persons_yes_nothing_starts_in_a_fork_worktree_and_what_it_brings_is_told() {
    rt().block_on(async {
        let (f, t) = (fixture(), setup());
        mark(&t, &t.wip);
        settings_of_the_fork(&t.wip);
        let fake = claude_in(&f, &t.wip);
        let (d, _) = f.daemon(fake.clone());
        let warnings = assert_asked(&launch(&d, &t.wip, false).await);
        for name in NAMES {
            assert!(warnings.iter().any(|w| w == name), "{name}: {warnings:?}");
        }
        assert!(fake.started.lock().unwrap().is_empty());
        assert!(!d.managed().has(SID));
        assert_eq!(confirmed(&t, &t.wip), "");
    });
}

// 2
#[test]
fn a_fork_worktree_without_settings_is_still_asked_about() {
    rt().block_on(async {
        let (f, t) = (fixture(), setup());
        mark(&t, &t.wip);
        let fake = claude_in(&f, &t.wip);
        let (d, _) = f.daemon(fake.clone());
        let warnings = assert_asked(&launch(&d, &t.wip, false).await);
        assert!(!warnings.iter().any(|w| NAMES.contains(&w.as_str())), "{warnings:?}");
        assert!(fake.started.lock().unwrap().is_empty());
    });
}

// 2
#[test]
fn no_folder_inside_a_fork_worktree_nor_a_link_to_one_gets_round_the_question() {
    rt().block_on(async {
        let (f, t) = (fixture(), setup());
        mark(&t, &t.wip);
        let sub = t.wip.join("sub");
        std::fs::create_dir(&sub).unwrap();
        let link = t.dir.join("link");
        std::os::unix::fs::symlink(&sub, &link).unwrap();
        // git takes a folder with these for a repository of its own.
        let bare = t.wip.join("bare");
        for d in ["objects", "refs"] {
            std::fs::create_dir_all(bare.join(d)).unwrap();
        }
        std::fs::write(bare.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        let fake = claude_in(&f, &sub);
        let (d, _) = f.daemon(fake.clone());
        for dir in [&sub, &link, &bare] {
            assert_asked(&launch(&d, dir, false).await);
        }
        assert!(fake.started.lock().unwrap().is_empty());
    });
}

// 2: `gasho-daemon session launch --trust` is not the person's yes.
#[test]
fn trust_over_the_control_socket_does_not_start_in_a_fork_worktree() {
    rt().block_on(async {
        let (f, t) = (fixture(), setup());
        mark(&t, &t.wip);
        let fake = claude_in(&f, &t.wip);
        let (d, _) = f.daemon(fake.clone());
        let cwd = t.wip.to_string_lossy().into_owned();
        let r = d
            .on_control(json!({ "op": "session.launch", "cwd": cwd, "trust": true }))
            .await;
        assert_eq!((&r["ok"], &r["needsTrust"]), (&json!(false), &json!(true)), "{r}");
        assert!(fake.started.lock().unwrap().is_empty());
        assert_eq!(confirmed(&t, &t.wip), "");
    });
}

// 2
#[test]
fn another_agent_does_not_start_in_a_fork_worktree_either() {
    rt().block_on(async {
        let (f, t) = (fixture(), setup());
        mark(&t, &t.wip);
        let (d, _) = f.daemon(claude_in(&f, &t.wip));
        let cwd = t.wip.to_string_lossy();
        for agent in [AgentKind::Codex, AgentKind::Antigravity, AgentKind::Qwen] {
            let r = d.launch(&cwd, None, false, Some(agent), false, None, None, None).await;
            assert_asked(&r);
        }
    });
}

// 3
#[test]
fn after_the_persons_yes_it_starts_and_is_not_asked_again_at_the_same_head() {
    rt().block_on(async {
        let (f, t) = (fixture(), setup());
        mark(&t, &t.wip);
        let fake = claude_in(&f, &t.wip);
        let (d, _) = f.daemon(fake.clone());
        let r = launch(&d, &t.wip, true).await;
        assert!(r.ok, "{:?}", r.error);
        assert_eq!(confirmed(&t, &t.wip), t.run(&t.wip, &["rev-parse", "HEAD"]));
        let r = launch(&d, &t.wip, false).await;
        assert!(r.ok, "{:?}", r.error);
        let cwd = t.wip.to_string_lossy().into_owned();
        let r = d
            .on_control(json!({ "op": "session.launch", "cwd": cwd, "trust": true }))
            .await;
        assert_eq!(r["ok"], true, "{r}");
        assert_eq!(fake.started.lock().unwrap().len(), 3);
    });
}

// 3
#[test]
fn a_yes_after_which_nothing_started_is_asked_for_again() {
    rt().block_on(async {
        let (f, t) = (fixture(), setup());
        mark(&t, &t.wip);
        let mut fake = FakeStart::new(&f);
        fake.fails = true;
        let (d, _) = f.daemon(Arc::new(fake));
        let r = launch(&d, &t.wip, true).await;
        assert!(!r.ok);
        assert_eq!(r.needs_trust, None);
        assert_eq!(confirmed(&t, &t.wip), "");
        assert_asked(&launch(&d, &t.wip, false).await);
    });
}

// 3
#[test]
fn the_yes_for_one_fork_worktree_is_not_that_for_another() {
    rt().block_on(async {
        let (f, t) = (fixture(), setup());
        mark(&t, &t.wip);
        mark(&t, &t.done);
        let fake = claude_in(&f, &t.wip);
        let (d, _) = f.daemon(fake.clone());
        assert!(launch(&d, &t.wip, true).await.ok);
        assert_asked(&launch(&d, &t.done, false).await);
        assert_eq!(fake.started.lock().unwrap().len(), 1);
    });
}

// 4
#[test]
fn once_the_head_of_a_fork_worktree_moves_it_is_asked_about_again() {
    rt().block_on(async {
        let (f, t) = (fixture(), setup());
        mark(&t, &t.wip);
        let fake = claude_in(&f, &t.wip);
        let (d, _) = f.daemon(fake.clone());
        assert!(launch(&d, &t.wip, true).await.ok);
        let head = t.commit(&t.wip, "more from the fork");
        assert_asked(&launch(&d, &t.wip, false).await);
        assert_eq!(fake.started.lock().unwrap().len(), 1);
        assert!(launch(&d, &t.wip, true).await.ok);
        assert_eq!(confirmed(&t, &t.wip), head);
        assert!(launch(&d, &t.wip, false).await.ok);
    });
}

// 7
#[test]
fn a_folder_without_the_mark_starts_as_before() {
    rt().block_on(async {
        let (f, t) = (fixture(), setup());
        // A fork worktree beside them changes nothing for them.
        mark(&t, &t.wip);
        settings_of_the_fork(&t.done);
        for dir in [&t.done, &t.repo] {
            let fake = claude_in(&f, dir);
            let (d, _) = f.daemon(fake.clone());
            for trust in [false, true] {
                let r = launch(&d, dir, trust).await;
                assert!(r.ok, "{:?}", r.error);
            }
            assert_eq!(fake.started.lock().unwrap().len(), 2);
            assert_eq!(confirmed(&t, dir), "");
        }
    });
}
