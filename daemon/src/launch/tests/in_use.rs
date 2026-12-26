// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What `claude agents` does not say of a worktree that a plugin asks to remove as unused: a Claude Code that runs there
// and is not listed, and one that is starting there (daemon/plugin_work.rs, daemon/starting.rs; 4rtofl/Gasho.Daemon#475,
// the numbers are of its 完了の条件). The forks and those that come back: asleep/tests.rs. Codex's and Antigravity's:
// daemon/codex/tests.rs, daemon/antigravity/tests.rs.
use super::plugins::{counting, unused};
use super::*;

const UNLISTED: &str = "一覧に出ていない";
const STARTING: &str = "起動している途中";

fn row(pid: i64, id: &str, cwd: &str) -> Value {
    json!({ "pid": pid, "sessionId": id, "cwd": cwd, "name": "外の作業", "status": "idle" })
}

// 13: one opened outside Gasho, which only Claude Code's file tells of.
#[test]
fn a_session_that_runs_but_is_not_listed_keeps_its_worktree() {
    let t = crate::worktrees::tests::setup();
    rt().block_on(async {
        let f = fixture();
        let (d, _sent) = f.daemon(Arc::new(FakeStart::new(&f)));
        let done = t.done.to_string_lossy().into_owned();
        let remove = || d.remove_unused_worktree(unused(&done));
        let (theirs, theirs_c) = child(false);
        // One elsewhere, and one that has ended, keep nothing.
        let (other, other_c) = child(false);
        f.registry(other, row(other, "other", &t.wip.to_string_lossy()));
        let (gone, gone_c) = child(false);
        f.registry(gone, row(gone, "gone", &done));
        kill_child(&gone_c);
        until("it to end", || !is_alive(gone)).await;

        f.registry(theirs, row(theirs, "theirs", &t.done.join("sub").to_string_lossy()));
        let why = remove().await.unwrap_err();
        assert!(why.contains(UNLISTED) && why.contains("外の作業"), "{why}");
        // Listed a moment ago, and left out since: it is still tracked, as one that may be listed again.
        f.write_agents(json!([row(theirs, "theirs", &done)]));
        d.refresh_wait().await;
        f.write_agents(json!([]));
        let why = remove().await.unwrap_err();
        assert!(why.contains(UNLISTED), "{why}");
        assert!(t.done.exists() && is_alive(theirs));

        // Listed, it goes with the worktree, as before.
        f.write_agents(json!([row(theirs, "theirs", &done)]));
        let r = remove().await.unwrap();
        assert_eq!(r.ended, Some(vec!["theirs".to_string()]), "{r:?}");
        assert!(!t.done.exists() && !is_alive(theirs) && is_alive(other));
        kill_child(&theirs_c);
        kill_child(&other_c);
    });
}

// 13: one Gasho started, also when Claude Code's file cannot be read.
#[test]
fn a_session_gasho_started_that_runs_but_is_not_listed_keeps_its_worktree() {
    let t = crate::worktrees::tests::setup();
    rt().block_on(async {
        let f = fixture();
        let (d, _sent) = f.daemon(Arc::new(FakeStart::new(&f)));
        let done = t.done.to_string_lossy().into_owned();
        let (mine, mine_c) = child(false);
        d.managed()
            .add(ManagedSession::new("mine", "t-mine", mine, &done, "done-impl"));
        let why = d.remove_unused_worktree(unused(&done)).await.unwrap_err();
        assert!(why.contains(UNLISTED) && why.contains("done-impl"), "{why}");
        assert!(t.done.exists() && is_alive(mine) && d.managed().has("mine"));
        // Once it has ended, nothing uses the worktree.
        kill_child(&mine_c);
        until("it to end", || !is_alive(mine)).await;
        let r = d.remove_unused_worktree(unused(&done)).await.unwrap();
        assert!(r.ok && !t.done.exists(), "{r:?}");
    });
}

// 13: also one left out while the changes are counted. "削除…" of a screen (worktree.remove) does not ask.
#[test]
fn a_session_left_out_of_the_list_while_the_changes_are_counted_keeps_its_worktree() {
    let t = crate::worktrees::tests::setup();
    rt().block_on(async {
        let f = fixture();
        let (d, _sent) = f.daemon(Arc::new(FakeStart::new(&f)));
        let done = t.done.to_string_lossy().into_owned();
        let (theirs, theirs_c) = child(false);
        f.registry(theirs, row(theirs, "theirs", &done));
        f.write_agents(json!([row(theirs, "theirs", &done)]));
        let (counts, go) = counting(&t);
        let left_out = async {
            until("the changes to be counted", || counts.exists()).await;
            f.write_agents(json!([]));
            std::fs::write(&go, "").unwrap();
        };
        let (r, ()) = tokio::join!(d.remove_unused_worktree(unused(&done)), left_out);
        let why = r.unwrap_err();
        assert!(why.contains(UNLISTED), "{why}");
        assert!(t.done.exists() && is_alive(theirs));
        let r = d.remove_worktree(&done, None, false, &[]).await;
        assert!(r.ok && !t.done.exists(), "{r:?}");
        kill_child(&theirs_c);
    });
}

/// A Claude Code that starts in `folder` and shows nothing until `shows`, with the process it runs as.
fn slow_start(f: &Fixture, folder: &str) -> (Arc<FakeStart>, i64, Arc<Mutex<Child>>) {
    let (pid, c) = child(false);
    let mut fake = FakeStart::new(f);
    fake.folder = folder.into();
    fake.pid = Mutex::new(pid);
    fake.blank_for = Some(Duration::from_secs(600));
    (Arc::new(fake), pid, c)
}

fn shows(fake: &FakeStart) {
    *fake.blank_until.lock().unwrap() = None;
}

/// Starts a session in `folder`, and waits until its Claude Code runs.
async fn starts(
    d: &Arc<Daemon>,
    fake: &FakeStart,
    folder: &str,
    trust: bool,
) -> tokio::task::JoinHandle<CommandResult> {
    let before = fake.started.lock().unwrap().len();
    let (d, folder) = (d.clone(), folder.to_string());
    let launching = tokio::spawn(async move {
        d.launch(&folder, Some("新しい作業"), trust, None, false, None, None, None)
            .await
    });
    until("Claude Code to start", || fake.started.lock().unwrap().len() > before).await;
    launching
}

// 14: from when a start is asked for until the session is listed; then it is a session as the others.
#[test]
fn a_worktree_a_session_is_starting_in_is_not_removed() {
    let t = crate::worktrees::tests::setup();
    rt().block_on(async {
        let f = fixture();
        let done = t.done.to_string_lossy().into_owned();
        let (fake, pid, c) = slow_start(&f, &done);
        let (d, _sent) = f.daemon(fake.clone());
        let launching = starts(&d, &fake, &done, true).await;
        let why = d.remove_unused_worktree(unused(&done)).await.unwrap_err();
        assert!(why.contains(STARTING), "{why}");
        assert!(t.done.exists() && is_alive(pid));
        shows(&fake);
        let r = launching.await.unwrap();
        assert!(r.ok, "{r:?}");
        let r = d.remove_unused_worktree(unused(&done)).await.unwrap();
        assert_eq!(r.ended, Some(vec![SID.to_string()]), "{r:?}");
        assert!(!t.done.exists() && !is_alive(pid));
        kill_child(&c);
    });
}

// 14: a start that failed, or was given up, keeps nothing.
#[test]
fn a_worktree_a_session_did_not_start_in_is_removed() {
    let t = crate::worktrees::tests::setup();
    rt().block_on(async {
        let f = fixture();
        let done = t.done.to_string_lossy().into_owned();
        let (fake, _, c) = slow_start(&f, &done);
        let (d, _sent) = f.daemon(fake.clone());
        let launching = starts(&d, &fake, &done, false).await;
        assert!(d.remove_unused_worktree(unused(&done)).await.is_err());
        launching.abort();
        assert!(launching.await.is_err());
        assert_eq!(d.worktree_in_use(&t.done, Duration::ZERO).await, None);

        let launching = starts(&d, &fake, &done, false).await;
        assert!(d.remove_unused_worktree(unused(&done)).await.is_err());
        shows(&fake);
        assert_eq!(launching.await.unwrap().needs_trust, Some(true));
        let r = d.remove_unused_worktree(unused(&done)).await.unwrap();
        assert!(r.ok && !t.done.exists(), "{r:?}");
        kill_child(&c);
    });
}

// 14: also one that begins while the changes are counted.
#[test]
fn a_worktree_a_session_begins_to_start_in_while_its_changes_are_counted_is_not_removed() {
    let t = crate::worktrees::tests::setup();
    rt().block_on(async {
        let f = fixture();
        let done = t.done.to_string_lossy().into_owned();
        let (fake, pid, c) = slow_start(&f, &done);
        let (d, _sent) = f.daemon(fake.clone());
        let (counts, go) = counting(&t);
        let mut launching = None;
        let begins = async {
            until("the changes to be counted", || counts.exists()).await;
            launching = Some(starts(&d, &fake, &done, true).await);
            std::fs::write(&go, "").unwrap();
        };
        let (r, ()) = tokio::join!(d.remove_unused_worktree(unused(&done)), begins);
        let why = r.unwrap_err();
        assert!(why.contains(STARTING), "{why}");
        shows(&fake);
        let r = launching.unwrap().await.unwrap();
        assert!(r.ok && t.done.exists() && is_alive(pid), "{r:?}");
        kill_child(&c);
    });
}

/// A Claude Code that takes its time to end: asked to (SIGTERM), it makes the file `asked`, and ends once `go` is there.
fn slow_to_end(asked: &Path, go: &Path) -> (i64, Arc<Mutex<Child>>) {
    child_running(&format!(
        "ends() {{ : >'{}'; while [ ! -e '{}' ]; do sleep 0.05; done; exit 0; }}\n\
         trap ends TERM; echo ready; while :; do sleep 0.05; done",
        asked.display(),
        go.display()
    ))
}

// 4rtofl/Gasho.Daemon#522, 5 (14 here): also one that begins while the sessions there are being ended.
#[test]
fn a_worktree_a_session_begins_to_start_in_while_the_others_are_ended_is_not_removed() {
    let t = crate::worktrees::tests::setup();
    rt().block_on(async {
        let f = fixture();
        let done = t.done.to_string_lossy().into_owned();
        let (fake, pid, c) = slow_start(&f, &done);
        let (d, _sent) = f.daemon(fake.clone());
        let (asked, go) = (t.dir.join("asked"), t.dir.join("go"));
        let (theirs, theirs_c) = slow_to_end(&asked, &go);
        f.registry(theirs, row(theirs, "theirs", &done));
        f.write_agents(json!([row(theirs, "theirs", &done)]));
        let mut launching = None;
        let begins = async {
            until("the session there to be asked to end", || asked.exists()).await;
            launching = Some(starts(&d, &fake, &done, true).await);
            assert!(is_alive(theirs));
            std::fs::write(&go, "").unwrap();
        };
        let (r, ()) = tokio::join!(d.remove_unused_worktree(unused(&done)), begins);
        let r = r.unwrap();
        let why = r.error.clone().unwrap_or_default();
        assert!(!r.ok && why.contains(STARTING), "{r:?}");
        assert!(why.contains("worktree は削除していません。"), "{why}");
        assert_eq!(r.ended, Some(vec!["theirs".to_string()]), "{r:?}");
        assert!(t.done.exists() && is_alive(pid) && !is_alive(theirs));
        shows(&fake);
        let r = launching.unwrap().await.unwrap();
        assert!(r.ok && t.done.exists() && is_alive(pid), "{r:?}");
        kill_child(&c);
        kill_child(&theirs_c);
    });
}
