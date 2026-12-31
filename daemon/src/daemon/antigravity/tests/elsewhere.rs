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

    // Antigravity in auto mode (from 1.6.7) still asks outside a git repository.
    let mut f = Fixture::with_qwen();
    f.mcp_program = Some("/opt/gasho/current/gasho-daemon".into());
    let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
    d.state.lock().unwrap().antigravity.as_mut().unwrap().version = Some("1.6.7".into());
    d.refresh_qwen().await;
    let (_, key) = giver(&f, &d, &mut sent).await;
    let other = f.tmp.path().to_string_lossy();
    let told = delegated(&d, &key, json!([task("read", json!({ "folder": other }))])).await;
    assert!(
        told[0]["error"].as_str().unwrap().contains("git リポジトリの外"),
        "{}",
        told[0]
    );
}

#[tokio::test]
async fn an_antigravity_session_in_auto_mode_gives_subtasks_in_another_git_repository_but_not_outside() {
    let mut f = Fixture::with_qwen();
    f.mcp_program = Some("/opt/gasho/current/gasho-daemon".into());
    repository(&f);
    let root = std::fs::canonicalize(f.tmp.path()).unwrap();
    let other = root.join("other");
    let sub = other.join("crate");
    let sub_src = root.join("sub-src");
    let plain = root.join("plain");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::create_dir(&sub_src).unwrap();
    std::fs::create_dir(&plain).unwrap();
    let other_str = other.to_string_lossy().into_owned();
    let sub_str = sub.to_string_lossy().into_owned();
    let sub_src_str = sub_src.to_string_lossy().into_owned();
    repository_in(&other_str);
    repository_in(&sub_src_str);
    commit_in(
        &other_str,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "--quiet",
            &sub_src_str,
            "mod",
        ],
    );
    let sub_mod = other.join("mod");
    let sub_objects = other.join(".git/modules/mod/objects");
    let link_to_sub_objects = other.join("link-to-git");
    std::os::unix::fs::symlink(&sub_objects, &link_to_sub_objects).unwrap();

    let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
    d.state.lock().unwrap().antigravity.as_mut().unwrap().version = Some("1.6.7".into());
    d.refresh_qwen().await;
    let (_, key) = giver(&f, &d, &mut sent).await;

    let allowed = delegated(
        &d,
        &key,
        json!([
            task("read", json!({ "folder": other_str })),
            task("read", json!({ "folder": sub_str })),
            task("read", json!({ "folder": sub_mod.to_string_lossy() })),
            task("worktree", json!({ "folder": other_str })),
        ]),
    )
    .await;

    assert_eq!(
        (&allowed[0]["status"], &allowed[0]["folder"]),
        (&json!("started"), &json!(other_str)),
        "{}",
        allowed[0]
    );
    assert_eq!(
        (&allowed[1]["status"], &allowed[1]["folder"]),
        (&json!("started"), &json!(sub_str)),
        "{}",
        allowed[1]
    );
    assert_eq!(
        (&allowed[2]["status"], &allowed[2]["folder"]),
        (&json!("started"), &json!(sub_mod.to_string_lossy())),
        "{}",
        allowed[2]
    );
    assert_eq!(allowed[3]["status"], "started", "{}", allowed[3]);
    let wt = allowed[3]["folder"].as_str().unwrap();
    assert_eq!(worktrees_in(&other_str), [other_str.as_str(), wt]);
    assert_eq!(worktrees(&f).len(), 1);

    let refused = delegated(
        &d,
        &key,
        json!([
            task("read", json!({ "folder": plain.to_string_lossy() })),
            task("read", json!({ "folder": other.join(".git").to_string_lossy() })),
            task("read", json!({ "folder": sub_objects.to_string_lossy() })),
            task("read", json!({ "folder": link_to_sub_objects.to_string_lossy() })),
            // An Antigravity child is still refused in an untrusted folder.
            task("read", json!({ "folder": other_str, "agent": "antigravity" })),
        ]),
    )
    .await;

    for t in &refused[..4] {
        assert_eq!(t["status"], "failed", "{t}");
        assert!(t["error"].as_str().unwrap().contains("git リポジトリの外"), "{t}");
    }
    assert_eq!(refused[4]["status"], "failed", "{}", refused[4]);
    assert!(
        refused[4]["error"].as_str().unwrap().contains("Antigravity"),
        "{}",
        refused[4]
    );

    // Benign settings.json (non-strict, empty ask/deny) still allows delegation to a git repository.
    let agy_dir = f.tmp.path().join("agy-home").join(crate::accounts::AGY_DIR);
    std::fs::create_dir_all(&agy_dir).unwrap();
    std::fs::write(
        agy_dir.join("settings.json"),
        r#"{ "toolPermission": "request-review", "permissions": { "allow": ["command(ls)"], "ask": [], "deny": [] } }"#,
    )
    .unwrap();
    let told = delegated(&d, &key, json!([task("read", json!({ "folder": other_str }))])).await;
    assert_eq!(told[0]["status"], "started", "{}", told[0]);
}

#[tokio::test]
async fn an_antigravity_session_does_not_leave_its_folder_when_agy_is_old_unknown_strict_has_ask_or_deny_or_unreadable()
{
    let mut f = Fixture::with_qwen();
    f.mcp_program = Some("/opt/gasho/current/gasho-daemon".into());
    repository(&f);
    let other = std::fs::canonicalize(f.tmp.path()).unwrap().join("other");
    std::fs::create_dir(&other).unwrap();
    let other_str = other.to_string_lossy().into_owned();
    repository_in(&other_str);

    let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
    d.refresh_qwen().await;
    let (parent, key) = giver(&f, &d, &mut sent).await;
    let agy_dir = f.tmp.path().join("agy-home").join(crate::accounts::AGY_DIR);
    let settings = agy_dir.join("settings.json");

    // Older than 1.6.7 (Fixture defaults to 1.5.25), 1.6.6, and unknown version.
    for version in [Some("1.5.25"), Some("1.6.6"), None] {
        d.state.lock().unwrap().antigravity.as_mut().unwrap().version = version.map(String::from);
        let told = delegated(
            &d,
            &key,
            json!([
                task("read", json!({ "folder": other_str })),
                task("worktree", json!({ "folder": other_str })),
            ]),
        )
        .await;
        for t in &told {
            assert_eq!(t["status"], "failed", "{version:?}: {t}");
            assert!(t["error"].as_str().unwrap().contains("1.6.7"), "{version:?}: {t}");
        }
    }

    // 1.6.7 with strict toolPermission, ask/deny rules, invalid JSON, or unreadable settings.json.
    d.state.lock().unwrap().antigravity.as_mut().unwrap().version = Some("1.6.7".into());
    std::fs::create_dir_all(&agy_dir).unwrap();
    for (body, why) in [
        (r#"{ "toolPermission": "strict" }"#, "strict"),
        (r#"{ "permissions": { "ask": ["write_file(*)"] } }"#, "ask"),
        (r#"{ "permissions": { "deny": ["command(rm *)"] } }"#, "deny"),
        ("{ not json", "settings.json"),
    ] {
        std::fs::write(&settings, body).unwrap();
        let told = delegated(&d, &key, json!([task("read", json!({ "folder": other_str }))])).await;
        assert_eq!(told[0]["status"], "failed", "{body}: {}", told[0]);
        assert!(told[0]["error"].as_str().unwrap().contains(why), "{body}: {}", told[0]);
    }
    std::fs::remove_file(&settings).unwrap();
    std::fs::create_dir(&settings).unwrap();
    let told = delegated(&d, &key, json!([task("read", json!({ "folder": other_str }))])).await;
    assert_eq!(told[0]["status"], "failed", "{}", told[0]);
    assert!(
        told[0]["error"].as_str().unwrap().contains("settings.json"),
        "{}",
        told[0]
    );
    std::fs::remove_dir(&settings).unwrap();

    // Non-auto Antigravity (e.g. plan mode) still refuses even with 1.6.7 and default settings.
    let switches = Switches {
        plan: Some(true),
        ..Switches::default()
    };
    went(&d.input("plan", &parent, "計画", switches, Vec::new()).await);
    until(|| d.antigravity.access(&parent) == Access::Read).await;
    let told = delegated(&d, &key, json!([task("read", json!({ "folder": other_str }))])).await;
    assert_eq!(told[0]["status"], "failed", "{}", told[0]);
    assert!(
        told[0]["error"].as_str().unwrap().contains("フォルダーの外"),
        "{}",
        told[0]
    );
    assert_eq!(worktrees_in(&other_str).len(), 1);
}

#[tokio::test]
async fn an_antigravity_session_checks_its_own_accounts_settings_json() {
    let mut f = Fixture::with_qwen();
    f.mcp_program = Some("/opt/gasho/current/gasho-daemon".into());
    repository(&f);
    let other = std::fs::canonicalize(f.tmp.path()).unwrap().join("other");
    std::fs::create_dir(&other).unwrap();
    let other_str = other.to_string_lossy().into_owned();
    repository_in(&other_str);

    let (d, mut sent) = with_agy_accounts(&f);
    d.state.lock().unwrap().antigravity.as_mut().unwrap().version = Some("1.6.7".into());
    d.refresh_qwen().await;

    // Home has no settings.json, while AGY_A has its own strict settings.json.
    let acc_a_settings = f
        .tmp
        .path()
        .join("accounts/antigravity")
        .join(AGY_A)
        .join(crate::accounts::AGY_DIR)
        .join("settings.json");
    std::fs::write(&acc_a_settings, r#"{ "toolPermission": "strict" }"#).unwrap();

    let launch_giver = async |req: &str, account: Option<&str>, sent: &mut UnboundedReceiver<String>| {
        let mut launch = json!({
            "type": "session.launch",
            "requestId": req,
            "cwd": f.folder,
            "agent": "antigravity",
            "orchestration": true,
        });
        if let Some(account) = account {
            launch["account"] = json!(account);
        }
        let r = ask(&d, sent, &mut Vec::new(), serde_json::from_value(launch).unwrap()).await;
        assert_eq!(r["ok"], true, "{r}");
        f.agy.received("session/new").last().unwrap()["params"]["mcpServers"][0]["env"][0]["value"].clone()
    };

    let key_a = launch_giver("giver-a", Some(AGY_A), &mut sent).await;
    let key_b = launch_giver("giver-b", Some(AGY_B), &mut sent).await;

    let refused = delegated(&d, &key_a, json!([task("read", json!({ "folder": other_str }))])).await;
    assert_eq!(refused[0]["status"], "failed", "{}", refused[0]);
    assert!(
        refused[0]["error"].as_str().unwrap().contains("strict"),
        "{}",
        refused[0]
    );

    let allowed = delegated(&d, &key_b, json!([task("read", json!({ "folder": other_str }))])).await;
    assert_eq!(allowed[0]["status"], "started", "{}", allowed[0]);

    // Switching the default account after launch does not change the HOME of an already running agy:
    // both a session launched without specifying an account and one whose saved account is None keep
    // checking the account their running process started with (AGY_A, strict), not the new default (AGY_B).
    assert_eq!(
        d.accounts.set_default(crate::accounts::Agent::Antigravity, AGY_A).await,
        Ok(true)
    );
    let key_default = launch_giver("giver-default", None, &mut sent).await;
    let opts = StartOptions {
        orchestration: true,
        ..StartOptions::default()
    };
    let (unsaved_id, _) = d
        .antigravity
        .start(&f.folder, None, None, None, None, None, false, &opts, None)
        .await
        .unwrap();
    d.bind_screen_key("unsaved-key", &unsaved_id);
    assert_eq!(
        d.accounts.set_default(crate::accounts::Agent::Antigravity, AGY_B).await,
        Ok(true)
    );
    for key in [&key_default, &json!("unsaved-key")] {
        let refused = delegated(&d, key, json!([task("read", json!({ "folder": other_str }))])).await;
        assert_eq!(refused[0]["status"], "failed", "{key}: {}", refused[0]);
        assert!(
            refused[0]["error"].as_str().unwrap().contains("strict"),
            "{key}: {}",
            refused[0]
        );
    }

    // Even with saved.account == None, the session is tracked as using AGY_A, refuses delegation if AGY_A is removed
    // while its process is still alive, and is stopped on move_account.
    assert!(d.antigravity.sessions_with_account(AGY_A).contains(&unsaved_id));
    assert!(
        d.accounts
            .logout(crate::accounts::Agent::Antigravity, AGY_A)
            .await
            .is_ok()
    );
    let refused = delegated(
        &d,
        &json!("unsaved-key"),
        json!([task("read", json!({ "folder": other_str }))]),
    )
    .await;
    assert_eq!(refused[0]["status"], "failed", "{}", refused[0]);
    assert!(
        refused[0]["error"].as_str().unwrap().contains("読めないため"),
        "{}",
        refused[0]
    );
    d.antigravity.move_account(AGY_A, Some(AGY_B.into())).await;
    until(|| {
        d.antigravity
            .sessions()
            .into_iter()
            .find(|s| s.session_id == unsaved_id)
            .is_some_and(|s| s.hibernation.is_some())
    })
    .await;
}

#[tokio::test]
async fn a_reattached_antigravity_relay_keeps_checking_the_account_it_started_with() {
    let mut f = Fixture::with_nothing_set();
    let qwen = f.tmp.path().join("qwen");
    crate::util::write_program(&qwen, "#!/bin/sh\necho 0.20.1\n");
    f.qwen = qwen.to_string_lossy().into_owned();
    TEST_AGY.lock().unwrap().push((f.qwen.clone(), f.agy.clone()));
    f.mcp_program = Some("/opt/gasho/current/gasho-daemon".into());
    repository(&f);
    let other = std::fs::canonicalize(f.tmp.path()).unwrap().join("other");
    std::fs::create_dir(&other).unwrap();
    let other_str = other.to_string_lossy().into_owned();
    repository_in(&other_str);

    let (d, _sent) = with_agy_accounts(&f);
    d.state.lock().unwrap().antigravity.as_mut().unwrap().version = Some("1.6.7".into());
    let acc_a_settings = f
        .tmp
        .path()
        .join("accounts/antigravity")
        .join(AGY_A)
        .join(crate::accounts::AGY_DIR)
        .join("settings.json");
    std::fs::write(&acc_a_settings, r#"{ "toolPermission": "strict" }"#).unwrap();
    assert_eq!(
        d.accounts.set_default(crate::accounts::Agent::Antigravity, AGY_A).await,
        Ok(true)
    );
    let opts = StartOptions {
        orchestration: true,
        ..StartOptions::default()
    };
    let (id, _) = d
        .antigravity
        .start(&f.folder, None, None, None, None, None, false, &opts, None)
        .await
        .unwrap();
    assert_eq!(f.relays().len(), 1);

    // Restart gasho-daemon so it reattaches to the live relay, then switch the default to AGY_B.
    d.exit().await;
    drop(d);
    let (d, _sent) = f.daemon(Some(AgentStatus::Available));
    d.state.lock().unwrap().antigravity.as_mut().unwrap().version = Some("1.6.7".into());
    d.refresh_qwen().await;
    d.antigravity.load().await;
    assert_eq!(d.antigravity.access(&id), Access::Auto);
    d.bind_screen_key("relay-key", &id);
    assert_eq!(
        d.accounts.set_default(crate::accounts::Agent::Antigravity, AGY_B).await,
        Ok(true)
    );
    let refused = delegated(
        &d,
        &json!("relay-key"),
        json!([task("read", json!({ "folder": other_str }))]),
    )
    .await;
    assert_eq!(refused[0]["status"], "failed", "{}", refused[0]);
    assert!(
        refused[0]["error"].as_str().unwrap().contains("strict"),
        "{}",
        refused[0]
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
