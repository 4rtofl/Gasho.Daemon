// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Subtasks whose worktrees are made with the uncommitted changes of the session that gives them
// (4rtofl/Gasho.Daemon#570).
use super::*;

/// What git answers in `folder`, whose index it does not write.
fn git_in(folder: &str, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(folder)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim_end().to_string()
}

fn write(folder: &str, name: &str, text: &str) {
    let file = Path::new(folder).join(name);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, text).unwrap();
}

fn read(folder: &str, name: &str) -> Option<String> {
    std::fs::read_to_string(Path::new(folder).join(name)).ok()
}

/// A repository with one file changed, one staged and then changed again, one deleted, a new one, an ignored one, and
/// something in its stash.
fn changed(f: &Fixture) {
    repository(f);
    let work = &f.folder;
    for (name, text) in [
        ("a.txt", "a\n"),
        ("b.txt", "b\n"),
        ("gone.txt", ""),
        (".gitignore", "ignored/\n"),
    ] {
        write(work, name, text);
    }
    commit_in(work, &["add", "--all"]);
    commit_in(work, &["commit", "--quiet", "-m", "files"]);
    write(work, "a.txt", "stashed\n");
    commit_in(work, &["stash", "--quiet"]);
    write(work, "b.txt", "staged\n");
    commit_in(work, &["add", "b.txt"]);
    write(work, "b.txt", "after\n");
    // As long as it was, and at about the time the index was written: only its text tells that it changed.
    write(work, "a.txt", "A\n");
    std::fs::remove_file(Path::new(work).join("gone.txt")).unwrap();
    write(work, "新しい/c.txt", "c\n");
    write(work, "ignored/d.txt", "d\n");
}

/// What giving a subtask leaves as it is: the index, the branch, the stash and the files.
fn state(folder: &str) -> (Vec<u8>, Vec<String>, Vec<Option<String>>) {
    let index = std::fs::read(Path::new(folder).join(".git/index")).unwrap();
    let git = [
        &["symbolic-ref", "HEAD"][..],
        &["rev-parse", "HEAD"],
        &["stash", "list", "--format=%H"],
        &["status", "--porcelain", "--untracked-files=all"],
    ];
    let files = ["a.txt", "b.txt", "gone.txt", "新しい/c.txt", "ignored/d.txt"];
    (
        index,
        git.map(|args| git_in(folder, args)).to_vec(),
        files.map(|name| read(folder, name)).to_vec(),
    )
}

/// Takes what the subtask `started` changed itself to the repository `into`, as RULE_TEXT says to.
pub(super) fn take(started: &Value, into: &str) {
    let (folder, base) = (started["folder"].as_str().unwrap(), started["base"].as_str().unwrap());
    let tmp = tempfile::tempdir().unwrap();
    let patch = tmp.path().join("patch").to_string_lossy().into_owned();
    commit_in(folder, &["add", "-A"]);
    commit_in(
        folder,
        &["diff", "--cached", "--binary", &format!("--output={patch}"), base],
    );
    commit_in(into, &["apply", &patch]);
}

fn task(more: Value) -> Value {
    let mut t =
        json!({ "prompt": "直す", "isolation": "worktree", "name": "fix", "role": "実装", "includeUncommitted": true });
    t.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    t
}

/// A session of Antigravity that gives subtasks in the folder of `f`: its id, and its server's key.
async fn giving(f: &mut Fixture) -> (Arc<Daemon>, UnboundedReceiver<String>, String, Value) {
    f.mcp_program = Some("/opt/gasho/current/gasho-daemon".into());
    let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
    let (id, key) = giver(f, &d, &mut sent).await;
    (d, sent, id, key)
}

#[tokio::test]
async fn a_subtask_asked_for_with_the_uncommitted_changes_has_them_and_they_stay_where_they_are() {
    let mut f = Fixture::new();
    changed(&f);
    let (d, _sent, _, key) = giving(&mut f).await;
    let before = state(&f.folder);
    let told = delegated(&d, &key, json!([task(json!({}))])).await.remove(0);
    assert_eq!(not_included(&told), (None, None), "{told}");
    assert_eq!(state(&f.folder), before);

    let folder = told["folder"].as_str().unwrap();
    let files = ["a.txt", "b.txt", "gone.txt", "新しい/c.txt", "ignored/d.txt"].map(|name| read(folder, name));
    let has = |text: &str| Some(text.to_string());
    assert_eq!(files, [has("A\n"), has("after\n"), None, has("c\n"), None]);
    // They are one commit on the one checked out where the work is given, from which the subtask starts.
    let base = told["base"].as_str().unwrap();
    assert_eq!(git_in(folder, &["rev-parse", "HEAD"]), base);
    assert_eq!(
        git_in(folder, &["rev-parse", "HEAD^"]),
        git_in(&f.folder, &["rev-parse", "HEAD"])
    );
    assert_eq!(git_in(folder, &["status", "--porcelain"]), "");
}

#[tokio::test]
async fn a_subtask_starts_at_the_commit_checked_out_unless_there_are_changes_that_it_is_asked_for_with() {
    let mut f = Fixture::new();
    changed(&f);
    let (d, _sent, _, key) = giving(&mut f).await;
    let head = git_in(&f.folder, &["rev-parse", "HEAD"]);
    let plain = json!({ "prompt": "直す", "isolation": "worktree", "role": "実装" });
    for asked in [plain, task(json!({ "includeUncommitted": false }))] {
        let told = delegated(&d, &key, json!([asked])).await.remove(0);
        let folder = told["folder"].as_str().unwrap();
        assert_eq!(git_in(folder, &["rev-parse", "HEAD"]), head);
        assert_eq!(read(folder, "a.txt").as_deref(), Some("a\n"));
        assert!(told.get("base").is_none(), "{told}");
    }
    // Asked for, with nothing to include.
    commit_in(&f.folder, &["add", "--all"]);
    commit_in(&f.folder, &["commit", "--quiet", "-m", "all"]);
    let told = delegated(&d, &key, json!([task(json!({}))])).await.remove(0);
    assert_eq!(told["base"], git_in(&f.folder, &["rev-parse", "HEAD"]), "{told}");
    assert_eq!(not_included(&told), (None, None));
}

#[tokio::test]
async fn only_what_a_subtask_changed_itself_is_collected_and_can_be_taken_over_the_changes_it_was_given() {
    let mut f = Fixture::new();
    changed(&f);
    let (d, _sent, _, key) = giving(&mut f).await;
    let started = delegated(&d, &key, json!([task(json!({ "prompt": "区切り：直す" }))]))
        .await
        .remove(0);
    let folder = started["folder"].as_str().unwrap();
    // One of the files that it was given changed.
    write(folder, "a.txt", "A\nmore\n");
    commit_in(folder, &["commit", "--quiet", "--all", "-m", "a を直す"]);
    write(folder, "e.txt", "e\n");
    f.agy.release();
    let told = told(&d, &key).await;
    assert_eq!(told["status"], "done", "{told}");
    let c = &told["changes"];
    assert_eq!(c["commits"].as_array().unwrap().len(), 1, "{c}");
    assert!(c["commits"][0].as_str().unwrap().ends_with("a を直す"), "{c}");
    let diff = c["diffStat"].as_array().unwrap();
    assert!(diff.len() == 2 && diff[0].as_str().unwrap().contains("a.txt"), "{c}");
    assert_eq!(c["uncommitted"], json!(["?? e.txt"]));

    take(&started, &f.folder);
    let files = ["a.txt", "b.txt", "e.txt"].map(|name| read(&f.folder, name).unwrap());
    assert_eq!(files, ["A\nmore\n", "after\n", "e\n"]);
}

#[tokio::test]
async fn a_subtask_in_the_folder_itself_does_not_start_when_it_is_asked_for_with_the_uncommitted_changes() {
    let mut f = Fixture::new();
    changed(&f);
    let (d, _sent, id, key) = giving(&mut f).await;
    let told = delegated(&d, &key, json!([task(json!({ "isolation": "read" }))]))
        .await
        .remove(0);
    assert_eq!(told["status"], "failed", "{told}");
    assert!(told["error"].as_str().unwrap().contains("includeUncommitted"), "{told}");
    assert!(started_by(&d, &id).is_empty());
}

#[tokio::test]
async fn a_subtask_whose_uncommitted_changes_cannot_be_included_does_not_start_and_leaves_nothing() {
    let mut f = Fixture::new();
    repository(&f);
    // git reads no change with it, and would make a worktree all the same.
    write(&f.folder, ".git/index", "broken");
    let (d, _sent, id, key) = giving(&mut f).await;
    let told = delegated(&d, &key, json!([task(json!({}))])).await.remove(0);
    assert_eq!(told["status"], "failed", "{told}");
    let why = told["error"].as_str().unwrap();
    assert!(why.contains("持ち込めなかった") && why.contains("index"), "{why}");
    assert!(started_by(&d, &id).is_empty());
    assert_eq!(worktrees(&f).len(), 1);
    assert_eq!(git_in(&f.folder, &["branch", "--format=%(refname:short)"]), "main");
}

#[tokio::test]
async fn the_changes_in_submodules_and_in_other_repositories_inside_are_told_as_not_included() {
    let mut f = Fixture::new();
    repository(&f);
    let other = f.tmp.path().join("other").to_string_lossy().into_owned();
    std::fs::create_dir(&other).unwrap();
    repository_in(&other);
    write(&other, "s.txt", "s\n");
    commit_in(&other, &["add", "s.txt"]);
    commit_in(&other, &["commit", "--quiet", "-m", "s"]);
    let allow = ["-c", "protocol.file.allow=always"];
    let add: [&str; 5] = ["submodule", "--quiet", "add", &other, "sub"];
    commit_in(&f.folder, &[&allow[..], &add].concat());
    commit_in(&f.folder, &["commit", "--quiet", "-m", "sub"]);
    write(&f.folder, "sub/s.txt", "changed\n");
    let inner = format!("{}/inner", f.folder);
    std::fs::create_dir(&inner).unwrap();
    repository_in(&inner);
    write(&f.folder, "a.txt", "a\n");

    let (d, _sent, _, key) = giving(&mut f).await;
    let told = delegated(&d, &key, json!([task(json!({}))])).await.remove(0);
    let (warning, files) = not_included(&told);
    assert!(warning.is_some_and(|w| w.contains("持ち込めませんでした")), "{told}");
    assert_eq!(files, Some(&json!([" M sub", "?? inner/"])));
    assert_eq!(read(told["folder"].as_str().unwrap(), "a.txt").as_deref(), Some("a\n"));
}

#[tokio::test]
async fn a_subtask_given_the_uncommitted_changes_goes_on_from_the_same_commit_on_the_next_model_of_its_role() {
    let mut f = Fixture::new();
    changed(&f);
    f.agy.world.lock().unwrap().spent.insert(CARBON, QUOTA);
    let (d, _sent, parent, key) = giving(&mut f).await;
    let first = delegated(&d, &key, json!([task(json!({ "prompt": "区切り：直す" }))]))
        .await
        .remove(0);
    assert_eq!(first["model"], CARBON);
    let folder = first["folder"].as_str().unwrap();
    write(folder, "half.txt", "半分\n");
    f.agy.release();
    until(|| started_by(&d, &parent).len() == 2).await;
    let next = started_by(&d, &parent)
        .into_iter()
        .find(|s| first["session"] != s.session_id)
        .unwrap()
        .session_id;
    until(|| !f.agy.conversation(&next).unwrap().said.is_empty()).await;
    assert_eq!(f.agy.conversation(&next).unwrap().cwd, folder);
    assert_eq!(git_in(folder, &["rev-parse", "HEAD"]), first["base"].as_str().unwrap());
    f.agy.release();
    let told = told(&d, &key).await;
    assert_eq!(
        (&told["session"], &told["status"]),
        (&json!(next), &json!("done")),
        "{told}"
    );
    // What it was given is no change of its own.
    let c = &told["changes"];
    assert_eq!((&c["commits"], &c["diffStat"]), (&json!([]), &json!([])), "{c}");
    assert_eq!(c["uncommitted"], json!(["?? half.txt"]));
    assert_eq!(worktrees(&f).len(), 2);
}
