// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Subtasks given another folder than that of the session that gives them (4rtofl/Gasho.Daemon#551).
use super::*;

/// A session of Claude Code in the repository `work`, and another repository beside it. The subtasks are Qwen Code's.
struct Two {
    f: Fixture,
    d: Arc<Daemon>,
    _sent: UnboundedReceiver<String>,
    key: Value,
    other: String,
}

impl Two {
    async fn in_mode(mode: &str) -> Two {
        let f = Fixture::with_qwen();
        repository(&f);
        let other = std::fs::canonicalize(f.tmp.path()).unwrap().join("other");
        std::fs::create_dir(&other).unwrap();
        let other = other.to_string_lossy().into_owned();
        repository_in(&other);
        let (d, _sent) = f.daemon(Some(AgentStatus::Available));
        d.refresh_qwen().await;
        let key = claude_giver(&f, &d);
        d.note_permission_mode(&json!({ "session_id": "claude-1", "permission_mode": mode }));
        Two {
            f,
            d,
            _sent,
            key,
            other,
        }
    }

    fn path(&self, name: &str) -> String {
        self.f.tmp.path().join(name).to_string_lossy().into_owned()
    }

    async fn give(&self, tasks: Vec<Value>) -> Vec<Value> {
        delegated(&self.d, &self.key, json!(tasks)).await
    }

    fn cwd_of(&self, told: &Value) -> String {
        let id = told["session"].as_str().unwrap_or_else(|| panic!("{told}"));
        self.f.agy.conversation(id).unwrap().cwd
    }

    /// The first message of a subtask.
    async fn first(&self, told: &Value) -> String {
        let id = told["session"].as_str().unwrap_or_else(|| panic!("{told}"));
        until(|| !self.f.agy.conversation(id).unwrap().said.is_empty()).await;
        self.f.agy.conversation(id).unwrap().said[0].1.clone()
    }
}

fn task(isolation: &str, more: Value) -> Value {
    let mut t = json!({ "prompt": "進める", "isolation": isolation, "name": "fix", "agent": "qwen", "model": CARBON });
    t.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    t
}

#[tokio::test]
async fn a_subtask_that_changes_files_in_another_repository_has_its_worktree_and_branch_there() {
    let t = Two::in_mode("auto").await;
    // Through ".." and a link: it is the folder they lead to.
    std::os::unix::fs::symlink(&t.other, t.path("link")).unwrap();
    let told = t
        .give(vec![task("worktree", json!({ "folder": t.path("work/../link") }))])
        .await
        .remove(0);
    assert_eq!(told["status"], "started", "{told}");
    let (folder, branch) = (told["folder"].as_str().unwrap(), told["branch"].as_str().unwrap());
    assert_eq!(folder, format!("{}-worktrees/{branch}", t.other));
    assert_eq!(t.cwd_of(&told), folder);
    assert_eq!(worktrees_in(&t.other), [t.other.as_str(), folder]);
    assert_eq!(worktrees(&t.f).len(), 1);
    let said = t.first(&told).await;
    assert!(said.contains(&format!("ブランチ {branch}")), "{said}");
}

// 4rtofl/Gasho.Daemon#569
#[tokio::test]
async fn a_subtask_in_another_repository_is_told_with_the_uncommitted_changes_of_that_one() {
    let t = Two::in_mode("auto").await;
    std::fs::write(t.path("work/here.txt"), "").unwrap();
    let there = || task("worktree", json!({ "folder": t.other }));
    assert_eq!(not_included(&t.give(vec![there()]).await[0]), (None, None));
    std::fs::write(t.path("other/there.txt"), "").unwrap();
    let told = t.give(vec![there()]).await.remove(0);
    let (warning, files) = not_included(&told);
    assert!(warning.is_some_and(|w| w.contains("入っていません")), "{told}");
    assert_eq!(files, Some(&json!(["?? there.txt"])));
}

// 4rtofl/Gasho.Daemon#570
#[tokio::test]
async fn what_a_subtask_changed_over_the_uncommitted_changes_of_another_repository_is_taken_there() {
    let t = Two::in_mode("auto").await;
    let file = |folder: &str, name: &str| Path::new(folder).join(name);
    let repositories = [(t.f.folder.as_str(), "own\n"), (t.other.as_str(), "other\n")];
    for (folder, text) in repositories {
        std::fs::write(file(folder, "a.txt"), "a\n").unwrap();
        commit_in(folder, &["add", "a.txt"]);
        commit_in(folder, &["commit", "--quiet", "-m", "a"]);
        std::fs::write(file(folder, "a.txt"), text).unwrap();
    }
    let more = json!({ "folder": t.other, "includeUncommitted": true });
    let told = t.give(vec![task("worktree", more)]).await.remove(0);
    let made = told["folder"].as_str().unwrap_or_else(|| panic!("{told}"));
    assert_eq!(std::fs::read_to_string(file(made, "a.txt")).unwrap(), "other\n");
    std::fs::write(file(made, "a.txt"), "other\nfixed\n").unwrap();
    std::fs::write(file(made, "new.txt"), "").unwrap();

    carried::take(&told, &t.other);
    let texts = repositories.map(|(folder, _)| std::fs::read_to_string(file(folder, "a.txt")).unwrap());
    assert_eq!(texts, ["own\n", "other\nfixed\n"]);
    let new = repositories.map(|(folder, _)| file(folder, "new.txt").exists());
    assert_eq!(new, [false, true]);
}

#[tokio::test]
async fn a_subtask_that_changes_nothing_works_in_the_other_folder_itself() {
    let t = Two::in_mode("auto").await;
    let told = t.give(vec![task("read", json!({ "folder": t.other }))]).await.remove(0);
    assert_eq!(
        (&told["status"], &told["folder"], told.get("branch")),
        (&json!("started"), &json!(t.other), None),
        "{told}"
    );
    assert_eq!(t.cwd_of(&told), t.other);
    assert_eq!((worktrees_in(&t.other).len(), worktrees(&t.f).len()), (1, 1));
    let said = t.first(&told).await;
    assert!(
        said.contains("ファイルは変えないでください") && !said.contains("任せた側と同じフォルダー"),
        "{said}"
    );
}

#[tokio::test]
async fn without_a_folder_or_with_the_givers_own_a_subtask_works_where_it_always_did() {
    // Also for one that may give no other folder.
    let t = Two::in_mode("acceptEdits").await;
    std::os::unix::fs::symlink(&t.f.folder, t.path("link")).unwrap();
    for more in [json!({}), json!({ "folder": t.path("link") })] {
        let told = t
            .give(vec![task("read", more.clone()), task("worktree", more.clone())])
            .await;
        assert_eq!(t.cwd_of(&told[0]), t.f.folder, "{more}");
        assert!(told[0].get("folder").is_none(), "{}", told[0]);
        let said = t.first(&told[0]).await;
        assert!(said.contains("任せた側と同じフォルダー"), "{said}");
        let folder = told[1]["folder"].as_str().unwrap();
        assert!(folder.contains("/work-worktrees/fix-"), "{folder}");
        assert_eq!(t.cwd_of(&told[1]), folder);
    }
    assert_eq!((worktrees(&t.f).len(), worktrees_in(&t.other).len()), (3, 1));
}

#[tokio::test]
async fn a_subtask_whose_folder_cannot_be_used_does_not_start_and_the_others_do() {
    let t = Two::in_mode("auto").await;
    std::fs::create_dir(t.path("plain")).unwrap();
    std::fs::write(t.path("file"), "").unwrap();
    let told = t
        .give(vec![
            task("read", json!({ "folder": t.path("gone") })),
            task("worktree", json!({ "folder": t.path("plain") })),
            task("read", json!({ "folder": t.path("file") })),
            task("read", json!({ "folder": "../other" })),
            task("read", json!({ "folder": t.path("plain") })),
            task("worktree", json!({ "folder": t.other })),
        ])
        .await;
    for (i, why) in [
        (0, "フォルダーがありません"),
        (1, "git のリポジトリではない"),
        (2, "フォルダーがありません"),
        (3, "絶対パス"),
    ] {
        assert_eq!(told[i]["status"], "failed", "{}", told[i]);
        assert!(told[i]["error"].as_str().unwrap().contains(why), "{}", told[i]);
    }
    assert_eq!(
        (&told[4]["status"], &told[5]["status"]),
        (&json!("started"), &json!("started"))
    );
    assert_eq!(t.d.qwen.sessions().len(), 2);
}

#[tokio::test]
async fn a_session_that_asks_before_it_leaves_its_folder_gives_no_other_one() {
    for mode in ["acceptEdits", "default", "plan"] {
        let t = Two::in_mode(mode).await;
        let told = t
            .give(vec![
                task("worktree", json!({ "folder": t.other })),
                task("read", json!({ "folder": t.other })),
                // Inside of its own it is another one too, with settings of its own.
                task("read", json!({ "folder": t.path("work/.git") })),
                task("read", json!({})),
            ])
            .await;
        for refused in &told[..3] {
            let why = refused["error"].as_str().unwrap_or_else(|| panic!("{mode}: {refused}"));
            assert!(why.contains("フォルダーの外") && why.contains("利用者"), "{why}");
        }
        assert_eq!(told[3]["status"], "started", "{mode}: {}", told[3]);
        assert_eq!(worktrees_in(&t.other).len(), 1);
    }

    // Antigravity asks before it writes outside of its folder in its auto mode too.
    let mut f = Fixture::with_qwen();
    f.mcp_program = Some("/opt/gasho/current/gasho-daemon".into());
    let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
    d.refresh_qwen().await;
    let (_, key) = giver(&f, &d, &mut sent).await;
    let other = f.tmp.path().to_string_lossy();
    let told = delegated(&d, &key, json!([task("read", json!({ "folder": other }))])).await;
    assert!(
        told[0]["error"].as_str().unwrap().contains("フォルダーの外"),
        "{}",
        told[0]
    );
}

#[tokio::test]
async fn an_agent_that_may_go_by_the_settings_of_the_other_folder_is_not_given_it() {
    let t = Two::in_mode("auto").await;
    // What agy does in a folder that the person has not trusted is not known.
    let agy = json!({ "folder": t.other, "agent": "antigravity" });
    let told = t.give(vec![task("read", agy)]).await.remove(0);
    assert!(told["error"].as_str().unwrap().contains("Antigravity"), "{told}");

    // A role goes on to its next candidate.
    let candidates = json!([{ "agent": "antigravity", "model": CARBON }, { "agent": "qwen", "model": CARBON }]);
    let settings = json!({ "roles": [{ "name": "設計", "candidates": candidates }] });
    let m = json!({ "type": "orchestration.settings", "settings": settings });
    t.d.on_hub_message(serde_json::from_value(m).unwrap());
    let role = |more: Value| {
        let mut r = json!({ "prompt": "進める", "isolation": "read", "role": "設計" });
        r.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        r
    };
    let told = t.give(vec![role(json!({ "folder": t.other })), role(json!({}))]).await;
    assert_eq!(
        (&told[0]["agent"], &told[1]["agent"]),
        (&json!("qwen"), &json!("antigravity"))
    );

    std::fs::create_dir(format!("{}/.qwen", t.other)).unwrap();
    std::fs::write(format!("{}/.qwen/settings.json", t.other), "{}").unwrap();
    let told = t
        .give(vec![
            task("read", json!({ "folder": t.other })),
            role(json!({ "folder": t.other })),
        ])
        .await;
    for t in &told {
        assert!(t["error"].as_str().unwrap().contains(".qwen/settings.json"), "{t}");
    }
}

#[tokio::test]
async fn what_a_subtask_changed_in_another_repository_is_collected_with_its_reply() {
    let t = Two::in_mode("auto").await;
    let more = json!({ "folder": t.other, "prompt": "区切り：直す" });
    let started = t.give(vec![task("worktree", more)]).await.remove(0);
    let folder = started["folder"].as_str().unwrap();
    std::fs::write(Path::new(folder).join("a.txt"), "a\n").unwrap();
    commit_in(folder, &["add", "a.txt"]);
    commit_in(folder, &["commit", "--quiet", "-m", "a を足す"]);
    std::fs::write(Path::new(folder).join("b.txt"), "b\n").unwrap();
    t.f.agy.release();
    let told = told(&t.d, &t.key).await;
    assert_eq!(told["status"], "done", "{told}");
    assert!(told["reply"].as_str().unwrap().contains("書きおわり。"), "{told}");
    let c = &told["changes"];
    assert_eq!(c["branch"], started["branch"]);
    assert!(c["commits"][0].as_str().unwrap().ends_with("a を足す"), "{c}");
    assert!(c["diffStat"][0].as_str().unwrap().contains("a.txt"), "{c}");
    assert_eq!(c["uncommitted"], json!(["?? b.txt"]));
}
