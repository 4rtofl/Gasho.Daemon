// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use std::collections::HashSet;

use gasho_protocol::{AgentKind, CommandResult, OrchestrationEffort, SwitchField};
use serde_json::{Value, json};

use super::profiles::{Guide, defaults};
use super::{Collect, Delegate, Isolation, MAX_TASKS, MAX_WAIT_SECONDS, NAMES, RULE_TEXT, list};

/// An input went, and all it asked to switch was switched.
#[track_caller]
pub(crate) fn went(r: &CommandResult) {
    assert!(r.ok && r.unapplied.is_none() && r.warning.is_none(), "{r:?}");
}

/// An input went without the switch `field`, and why is told with `why` in it.
#[track_caller]
pub(crate) fn went_without(r: &CommandResult, field: SwitchField, why: &str) {
    assert!(r.ok, "{r:?}");
    assert_eq!(r.unapplied.as_deref(), Some(&[field][..]), "{r:?}");
    assert!(r.warning.as_deref().is_some_and(|w| w.contains(why)), "{r:?}");
}

/// An answer of orchestration_delegate on as many subtasks as one call takes, about as long as it gets: some started,
/// each in a worktree and past the models it was not given to, and the others did not, each with why.
pub(crate) fn long_answer() -> String {
    let reason = "Claude Code の 5 時間の利用枠を 95% まで使っています（リセット：12/25 21:42）";
    let passed = ["claude-opus-5-5", "claude-sonnet-5-5", "claude-haiku-5-5"]
        .map(|m| json!({ "from": { "agent": "claude", "model": m }, "reason": reason }));
    let files: Vec<String> = (0..20)
        .map(|n| format!(" M {}{n:02}.rs", "folder/".repeat(8)))
        .collect();
    let tasks: Vec<Value> = (0..MAX_TASKS)
        .map(|i| match i % 2 {
            0 => json!({
                "name": format!("作業 {i}"), "status": "started", "session": format!("00000000-0000-4000-8000-{i:012}"),
                "agent": "antigravity", "model": "gemini-4-carbon", "isolation": "worktree", "effort": "high",
                "rerouted": passed, "folder": format!("/home/{}work-{i}", "folder/".repeat(20)), "branch": format!("work-{i}"),
                "warning": "入っていない変更があります。".repeat(10), "notIncluded": files,
            }),
            _ => json!({ "name": format!("作業 {i}"), "status": "failed", "error": format!("候補 {i}：{reason}。").repeat(10) }),
        })
        .collect();
    json!({ "tasks": tasks }).to_string()
}

/// An answer of orchestration_collect on as many subtasks as one call of orchestration_delegate starts, each done in a
/// worktree and with a reply longer than its share of the answer (daemon/orchestration/collect.rs).
pub(crate) fn long_replies() -> String {
    let reply: String = "`src/main.rs` の \"入口\" を直しました。\n"
        .chars()
        .cycle()
        .take(1500)
        .collect();
    let files: Vec<String> = (0..10)
        .map(|n| format!(" {}{n:02}.rs | 12 ++++++------", "folder/".repeat(8)))
        .collect();
    let subtasks: Vec<Value> = (0..MAX_TASKS)
        .map(|i| {
            json!({
                "session": format!("00000000-0000-4000-8000-{i:012}"), "name": format!("作業 {i}"),
                "agent": "claude", "model": "opus", "status": "done", "reply": reply,
                "replyCut": "長いので、はじめを省いています。このセッションの ID だけを渡すと、長く読めます。",
                "changes": { "branch": format!("work-{i}"), "commits": ["0123456 入口を直す"], "diffStat": files, "uncommitted": [] },
            })
        })
        .collect();
    json!({ "subtasks": subtasks }).to_string()
}

#[test]
fn every_candidate_of_a_role_has_a_note_and_is_there_once() {
    let guide = Guide::default();
    for r in defaults().roles {
        assert!(!r.candidates.is_empty(), "{}", r.name);
        let once: HashSet<_> = r.candidates.iter().map(|c| (c.agent, &c.model)).collect();
        assert_eq!(once.len(), r.candidates.len(), "{}", r.name);
        for c in &r.candidates {
            let p = guide
                .profile(c.agent, None, &c.model)
                .unwrap_or_else(|| panic!("no profile of {}", c.model));
            assert!(!p.tags.is_empty() && !p.note.is_empty(), "{}", c.model);
        }
    }
    // A model whose makers say nothing of it that Gasho knows has none, and Qwen Code's are the person's own.
    assert!(guide.profile(AgentKind::Claude, None, "claude-mythos-5-2").is_none());
    assert!(guide.profile(AgentKind::Qwen, None, "qwen4-coder").is_none());
    assert!(guide.role("設計").is_some() && guide.role("調査").is_none());
}

// 4rtofl/Gasho.Daemon#655: as the person chose them (4rtofl/Gasho.Epic#2269).
#[test]
fn gashos_own_commander_and_the_candidates_of_its_roles_are_those_the_person_chose() {
    let own = serde_json::to_value(defaults()).unwrap();
    assert_eq!(
        own["commander"],
        json!({ "agent": "antigravity", "model": "gemini-4-neon" })
    );
    let roles: Vec<_> = own["roles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            let candidates: Vec<_> = r["candidates"]
                .as_array()
                .unwrap()
                .iter()
                .map(|c| json!([c["agent"], c["model"], c.get("effort")]))
                .collect();
            json!([r["name"], r.get("recommended"), candidates])
        })
        .collect();
    let neon = json!(["antigravity", "gemini-4-neon", null]);
    let helium = json!(["antigravity", "gemini-helium", null]);
    let opus = json!(["claude", "opus", null]);
    let sol = json!(["codex", "gpt-6.2-sol", null]);
    let astra = json!(["codex", "gpt-6.3-astra", null]);
    assert_eq!(
        json!(roles),
        json!([
            ["コード調査", { "effort": "low" }, [opus, sol, helium]],
            ["設計", { "effort": "high" }, [neon, ["claude", "opus", "high"], ["codex", "gpt-6.2-sol", "high"]]],
            ["設計レビュー", { "effort": "medium" }, [astra, opus, neon]],
            ["実装", { "effort": "medium", "hard": "xhigh" }, [opus, helium, sol]],
            ["コードレビュー", { "effort": "medium" }, [astra, opus, neon]],
            ["UI・フロントエンド", null, [opus, sol, neon]],
            ["軽量作業", null, [
                ["claude", "sonnet", null],
                ["codex", "gpt-6-luna", "xhigh"],
                ["antigravity", "gemini-4-hydrogen", null],
            ]],
        ])
    );
}

/// What the tools go by with these orchestration.settings: the commander, and the candidates of the role "設計".
fn chosen(settings: Value) -> (Value, Value) {
    let guide = Guide::new(serde_json::from_value(settings).unwrap());
    (json!(guide.commander), json!(guide.role("設計").unwrap().candidates))
}

// 4rtofl/Gasho.Daemon#655
#[test]
fn gashos_own_commander_and_candidates_hold_until_the_person_sets_theirs() {
    let own = serde_json::to_value(defaults()).unwrap();
    let (commander, candidates) = (&own["commander"], &own["roles"][1]["candidates"]);
    assert_eq!(chosen(json!({})), (commander.clone(), candidates.clone()));

    // Each replaces its own alone, whole: nothing of Gasho's is left in it.
    let theirs = json!({ "agent": "claude" });
    assert_eq!(
        chosen(json!({ "commander": theirs })),
        (theirs.clone(), candidates.clone())
    );
    let theirs = json!([{ "agent": "claude", "model": "opus" }]);
    assert_eq!(
        chosen(json!({ "roles": [{ "name": "設計", "candidates": theirs }] })),
        (commander.clone(), theirs.clone())
    );
}

// 4rtofl/Gasho.Daemon#507: the settings are the same for every working server, whatever version each runs.
#[test]
fn what_another_version_knows_and_this_one_does_not_leaves_the_rest_of_the_settings_as_they_are() {
    let settings = json!({
        "added": { "x": 1 },
        "commander": { "agent": "claude", "added": 1 },
        "models": [{ "agent": "claude", "model": "opus", "tags": ["設計"], "note": "", "added": 1 }],
        "roles": [
            // One of another version's own, of which only the effort level was changed.
            { "name": "別の版の役割", "effort": "high" },
            { "name": "実装", "effort": "ultra", "added": 1, "candidates": [
                { "agent": "another", "model": "x" },
                { "agent": "codex", "model": "gpt-6.2-sol", "effort": "ultra", "added": 1 },
            ] },
        ],
    });
    let guide = Guide::new(serde_json::from_value(settings).unwrap());
    assert_eq!(guide.roles.len(), defaults().roles.len() + 1);
    let role = guide.role("別の版の役割").unwrap();
    assert_eq!((role.effort, role.candidates.len()), (OrchestrationEffort::High, 0));
    let role = guide.role("実装").unwrap();
    assert_eq!(
        (role.effort, role.candidates.len()),
        (OrchestrationEffort::Recommended, 2)
    );
    let sol = &role.candidates[1];
    assert_eq!((sol.model.as_str(), sol.effort), ("gpt-6.2-sol", None));
    assert_eq!(guide.profile(AgentKind::Claude, None, "opus").unwrap().tags, ["設計"]);
}

// 4rtofl/Gasho.Daemon#511
#[test]
fn the_shares_of_the_limits_are_those_the_person_set_and_else_gashos() {
    let of = |settings: serde_json::Value| {
        let l = Guide::new(serde_json::from_value(settings).unwrap()).limits;
        (l.worker.0, l.commander.0)
    };
    for (settings, limits) in [
        (json!({}), (90, 95)),
        (json!({ "limits": {} }), (90, 95)),
        (json!({ "limits": { "worker": 70, "added": 1 } }), (70, 95)),
        (json!({ "limits": { "worker": 1, "commander": 100 } }), (1, 100)),
        // Not a share a limit can be spared from.
        (json!({ "limits": { "worker": 0, "commander": 101 } }), (90, 95)),
    ] {
        assert_eq!(of(settings.clone()), limits, "{settings}");
    }
}

#[test]
fn the_calls_take_what_their_schemas_say_and_nothing_else() {
    let tools = list();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, NAMES);
    let tasks = &tools[1]["inputSchema"]["properties"]["tasks"];
    assert_eq!(tasks["maxItems"], json!(MAX_TASKS));
    // The person can add roles while a session runs: what they are now, orchestration_roster says.
    let role = &tasks["items"]["properties"]["role"];
    assert_eq!((&role["type"], role.get("enum")), (&json!("string"), None));
    let wait = &tools[2]["inputSchema"]["properties"]["waitSeconds"];
    assert_eq!(wait["maximum"], json!(MAX_WAIT_SECONDS));

    let whole = json!({ "tasks": [{ "prompt": "調べる", "isolation": "read", "name": "調査", "role": "設計",
        "agent": "codex", "model": "gpt-6.3-astra", "account": "a", "effort": "high",
        "folder": "/other", "includeUncommitted": true }] });
    let mut said: Vec<&String> = whole["tasks"][0].as_object().unwrap().keys().collect();
    let mut schema: Vec<&String> = tasks["items"]["properties"].as_object().unwrap().keys().collect();
    said.sort();
    schema.sort();
    assert_eq!(said, schema);
    let d: Delegate = serde_json::from_value(whole).unwrap();
    assert_eq!(d.tasks[0].isolation, Isolation::Read);
    assert_eq!(d.tasks[0].agent, Some(AgentKind::Codex));
    // What an older gasho-daemon would refuse in the file of what the subtasks were given is not kept there.
    let kept = serde_json::to_value(&d.tasks[0]).unwrap();
    assert!(
        d.tasks[0].include_uncommitted && kept.get("includeUncommitted").is_none(),
        "{kept}"
    );
    for wrong in [
        json!({ "tasks": [{ "prompt": "x" }] }),
        json!({ "tasks": [{ "prompt": "x", "isolation": "none" }] }),
        // What it may do is not the caller's to say.
        json!({ "tasks": [{ "prompt": "x", "isolation": "read", "cwd": "/" }] }),
        json!({ "tasks": [{ "prompt": "x", "isolation": "read", "permissionMode": "bypassPermissions" }] }),
    ] {
        assert!(serde_json::from_value::<Delegate>(wrong.clone()).is_err(), "{wrong}");
    }
    let c: Collect = serde_json::from_value(json!({ "sessions": ["s"], "waitSeconds": 5 })).unwrap();
    assert_eq!((c.sessions.unwrap().len(), c.wait_seconds), (1, Some(5)));
    assert!(serde_json::from_value::<Collect>(json!({})).unwrap().sessions.is_none());
}

#[test]
fn a_session_is_told_when_the_effort_level_is_its_own_to_choose() {
    let tools = list();
    let effort = &tools[1]["inputSchema"]["properties"]["tasks"]["items"]["properties"]["effort"];
    for said in [&tools[0]["description"], &effort["description"], &json!(RULE_TEXT)] {
        let said = said.as_str().unwrap();
        assert!(said.contains("recommended") && said.contains("固定"), "{said}");
        assert!(said.contains("hard"), "{said}");
    }
}

// 4rtofl/Gasho.Daemon#571
#[test]
fn a_session_is_told_how_the_rest_of_a_long_reply_is_read() {
    let collect = &list()[2];
    assert!(collect["description"].as_str().unwrap().contains("replyCut"));
    let properties = &collect["inputSchema"]["properties"];
    assert_eq!(properties["replyFrom"]["type"], "integer");
    let sessions = properties["sessions"]["description"].as_str().unwrap();
    assert!(!sessions.contains("長く読める"), "{sessions}");
    assert!(RULE_TEXT.contains("replyCut"), "{RULE_TEXT}");
    let call = json!({ "sessions": ["s"], "replyFrom": 6000 });
    assert!(serde_json::from_value::<Collect>(call).is_ok());
}

// 4rtofl/Gasho.Daemon#572
#[test]
fn a_session_is_told_how_to_take_the_results_as_they_come() {
    let collect = &list()[2];
    let wait_for = &collect["inputSchema"]["properties"]["waitFor"];
    for each in wait_for["enum"].as_array().unwrap() {
        assert!(
            serde_json::from_value::<Collect>(json!({ "waitFor": each })).is_ok(),
            "{each}"
        );
    }
    assert!(serde_json::from_value::<Collect>(json!({ "waitFor": "first" })).is_err());
    for said in [&collect["description"], &json!(RULE_TEXT)] {
        let said = said.as_str().unwrap();
        assert!(
            said.contains("waitFor") && said.contains("残りの子の ID だけ"),
            "{said}"
        );
    }
}

// 4rtofl/Gasho.Daemon#551
#[test]
fn a_session_is_told_to_give_the_folder_of_another_repository_and_which_sessions_can() {
    assert!(RULE_TEXT.contains("別のリポジトリ"), "{RULE_TEXT}");
    let folder = &list()[1]["inputSchema"]["properties"]["tasks"]["items"]["properties"]["folder"];
    let said = folder["description"].as_str().unwrap();
    for word in [
        "別のリポジトリ",
        "絶対パス",
        "auto",
        "danger-full-access",
        "git リポジトリ",
        "Antigravity の auto",
        "1.6.7",
        ".git",
        "strict",
        "ask・deny",
    ] {
        assert!(said.contains(word), "{said}");
    }
}

// 4rtofl/Gasho.Daemon#569
#[test]
fn a_session_is_told_that_its_uncommitted_changes_are_not_in_a_worktree_and_where_it_reads_which() {
    let isolation = &list()[1]["inputSchema"]["properties"]["tasks"]["items"]["properties"]["isolation"];
    for said in [&isolation["description"], &json!(RULE_TEXT)] {
        let said = said.as_str().unwrap();
        assert!(
            said.contains("コミットしていない変更は入らない") && said.contains("notIncluded"),
            "{said}"
        );
    }
}

// 4rtofl/Gasho.Daemon#570
#[test]
fn a_session_is_told_how_to_give_its_uncommitted_changes_and_how_to_take_only_what_was_changed_after() {
    let include = &list()[1]["inputSchema"]["properties"]["tasks"]["items"]["properties"]["includeUncommitted"];
    for said in [&include["description"], &json!(RULE_TEXT)] {
        let said = said.as_str().unwrap();
        assert!(said.contains("base") && said.contains("マージ"), "{said}");
        // Not that of the session itself, when it gave the folder of another one.
        assert!(said.contains("任せた元のリポジトリ"), "{said}");
    }
    for own in ["このセッションのリポジトリ", "このセッションのフォルダーに"] {
        assert!(!RULE_TEXT.contains(own), "{own}");
    }
    assert!(RULE_TEXT.contains("includeUncommitted") && RULE_TEXT.contains("git apply"));
}

// 4rtofl/Gasho.Daemon#511
#[test]
fn a_session_is_told_what_a_usage_limit_does_to_the_work_it_gives() {
    let tools = list();
    for (tool, said) in [
        (0, &["limit"][..]),
        (1, &["rerouted", "limit", "リセット"]),
        (2, &["rerouted"]),
    ] {
        let description = tools[tool]["description"].as_str().unwrap();
        for word in said {
            assert!(
                description.contains("利用枠") && description.contains(word),
                "{description}"
            );
        }
    }
}

// 4rtofl/Gasho.Daemon#507
#[test]
fn a_session_is_told_the_roles_in_the_order_of_the_work_that_ends_in_code() {
    let flow: Vec<String> = defaults().roles.into_iter().take(5).map(|r| r.name).collect();
    assert!(RULE_TEXT.contains(&flow.join(" → ")), "{RULE_TEXT}");
}

// 4rtofl/Gasho.Daemon#550
#[test]
fn a_session_goes_on_without_an_answer_and_may_keep_small_work_and_what_it_was_given_as_a_subagent() {
    for said in [
        "返事を待たずに進めてよい",
        "小さな作業は、任せない判断でよい",
        "Subagent は、この 3 つをせず",
    ] {
        assert!(RULE_TEXT.contains(said), "{said}");
    }
}

// 4rtofl/Gasho.Daemon#622
#[test]
fn a_session_is_told_to_send_the_findings_of_a_review_back_to_the_subtask_that_wrote_the_code() {
    let section = RULE_TEXT.split("## 直したあとと、終わったあと\n\n").nth(1).unwrap();
    // As 4rtofl/Gasho.Epic#2210 has them.
    let rest = section
        .strip_prefix("コードレビューの指摘は、実装した子のセッションに `gasho-daemon session send <session>` で送り返して直させる（数行で済むもの、自分で実装したもの、子がもう無いときは、自分で直してよい）。重大な指摘を直さないと決めたら、理由を利用者に示す。")
        .expect(section);
    // Codex's sandbox does not reach gasho-daemon, and its rule has it ask for no way out of it but for a launch.
    assert!(
        rest.starts_with("このセッションが Codex なら、送り返さず、自分で直すか、指摘と直す差分の見方を指示文に入れて新しい子に任せる。"),
        "{rest}"
    );
}

/// What agy's run_command gives of `command`, in its sandbox or outside it. In the sandbox (agy 1.6.7), the folder of
/// PATH that gasho-daemon is in is there, but not the release that its link goes to.
#[cfg(unix)]
fn run_by_agy(command: &str, outside: bool) -> std::process::Output {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let release = dir.path().join("gasho-daemon");
    std::os::unix::fs::symlink(&release, bin.join("gasho-daemon")).unwrap();
    if outside {
        crate::util::write_program(&release, "#!/bin/sh\necho \"sent: $*\"\n");
    }
    let mut sh = std::process::Command::new("/bin/sh");
    sh.args(["-c", command]).env("PATH", &bin).output().unwrap()
}

// 4rtofl/Gasho.Daemon#622: a session of Antigravity was told of the command alone, which its sandbox does not find.
#[cfg(unix)]
#[test]
fn a_session_of_antigravity_is_told_to_send_back_from_outside_its_sandbox_where_gasho_daemon_is_found() {
    let send = "gasho-daemon session send s-2 --text 直して";
    let inside = run_by_agy(send, false);
    assert_eq!(inside.status.code(), Some(127), "{inside:?}");

    let told = RULE_TEXT
        .split("このセッションが Antigravity なら、")
        .nth(1)
        .and_then(|t| t.split("\n\n").next())
        .expect("what a session of Antigravity is told");
    let outside = told.starts_with("`gasho-daemon session send` は、run_command に BypassSandbox: true を付けて");
    let ran = run_by_agy(send, outside);
    assert_eq!(
        String::from_utf8_lossy(&ran.stdout),
        "sent: session send s-2 --text 直して\n",
        "{ran:?}"
    );

    // agy's own judgement of it stands, and nothing else of gasho-daemon's is said to run there.
    assert!(told.contains("断られたら、繰り返さず"), "{told}");
    assert_eq!(RULE_TEXT.matches("BypassSandbox").count(), 1);
}

// 4rtofl/Gasho.Daemon#580
#[test]
fn a_session_is_told_to_have_the_fixes_of_a_code_review_reviewed_again_before_it_is_done() {
    for said in [
        "重大な指摘（High など）を直したら",
        "直した差分だけを、もう一度コードレビューに任せてから完了とする",
        "元の指摘と、直した差分の見方",
        "軽い指摘だけなら、再レビューを省いてよい",
    ] {
        assert!(RULE_TEXT.contains(said), "{said}");
    }
}

// 4rtofl/Gasho.Daemon#580
#[test]
fn a_session_is_told_to_show_what_is_left_at_the_end_and_to_clean_up_only_when_the_person_says_so() {
    for said in [
        "結果をすべて受け取り、取り込みを終えたら",
        "取り込んだもの・取り込んでいないもの",
        "残っている worktree・ブランチ・子のセッション",
        "片付けるかを聞く",
        "返事があるまで片付けない",
        "取り込んでいない変更のあるものは、そう伝えて残す",
    ] {
        assert!(RULE_TEXT.contains(said), "{said}");
    }
}

// 4rtofl/Gasho.Daemon#580: by the commands gasho-daemon has, but in Codex, whose rule leaves them to the person.
#[test]
fn a_session_is_told_the_commands_that_clean_up_and_when_a_worktree_needs_force() {
    for (command, usage) in [
        ("worktree remove", crate::control::WORKTREE_USAGE),
        ("session remove", crate::control::SESSION_USAGE),
    ] {
        assert!(usage.contains(&format!("  {command} <")), "{usage}");
        assert!(RULE_TEXT.contains(&format!("gasho-daemon {command} <")), "{command}");
    }
    assert!(crate::control::WORKTREE_USAGE.contains("[--force]"));
    for said in [
        "リモートに無いコミット",
        "取り込んだと確かめたものだけ、--force を付ける",
        "ブランチは残る",
        "Codex なら",
    ] {
        assert!(RULE_TEXT.contains(said), "{said}");
    }
}
