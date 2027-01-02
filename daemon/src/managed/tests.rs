// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// managed.test.ts (4rtofl/Gasho.Legacy 91a86d8), for what this version has of managed.ts.
use super::*;

fn session(id: &str, terminal: &str, pid: i64, cwd: &str, name: &str, launched_at: i64) -> ManagedSession {
    let mut m = ManagedSession::new(id, terminal, pid, cwd, name);
    m.launched_at = Int(launched_at);
    m
}

fn input(text: &str) -> QueuedInput {
    QueuedInput {
        text: text.into(),
        ..QueuedInput::default()
    }
}

/// The texts of inputs.
fn texts(inputs: &[QueuedInput]) -> Vec<&str> {
    inputs.iter().map(|i| i.text.as_str()).collect()
}

/// A saved record without the times its inputs were saved (`savedAt`), which the clock gives.
fn unstamped(mut v: Value) -> Value {
    match &mut v {
        Value::Object(o) => {
            o.shift_remove("savedAt");
            for x in o.values_mut() {
                *x = unstamped(x.take());
            }
        }
        Value::Array(a) => {
            for x in a.iter_mut() {
                *x = unstamped(x.take());
            }
        }
        _ => {}
    }
    v
}

/// What the daemon does on a save (Daemon::save_managed), without its lock.
fn save(a: &ManagedSessions) {
    std::fs::write(&a.file, a.saved_text()).unwrap();
}

fn load(file: &Path, keep: impl Fn(&ManagedSession) -> bool) -> ManagedSessions {
    let mut b = ManagedSessions::new(file.to_path_buf());
    for m in read_saved(file).unwrap_or_default() {
        if keep(&m) {
            b.add_loaded(m);
        }
    }
    b
}

/// On Windows, no program works without some of the system's own, and the names are written in any case.
#[cfg(windows)]
#[test]
fn clean_env_keeps_what_windows_and_its_programs_need() {
    let env = clean_env(
        &[
            ("Path", r"C:\Windows"),
            ("SYSTEMROOT", r"C:\Windows"),
            ("USERPROFILE", r"C:\Users\rg"),
            ("TEMP", r"C:\Users\rg\AppData\Local\Temp"),
            ("ANTHROPIC_API_KEY", "x"),
        ]
        .map(|(k, v)| (k.to_string(), v.to_string())),
    );
    assert_eq!(env["PATH"], r"C:\Windows");
    assert_eq!(env["SystemRoot"], r"C:\Windows");
    assert_eq!(env["USERPROFILE"], r"C:\Users\rg");
    assert!(env.contains_key("TEMP") && !env.contains_key("ANTHROPIC_API_KEY"));
    let own = own_clean_env();
    for k in gasho_os::process::SYSTEM_VARIABLES {
        assert_eq!(
            own.get(k).cloned(),
            std::env::var(k).ok().filter(|v| !v.is_empty()),
            "{k}"
        );
    }
}

#[test]
fn clean_env_keeps_only_what_claude_code_and_zellij_need() {
    let env: Vec<(String, String)> = [
        ("HOME", "/home/rg"),
        ("PATH", "/usr/bin"),
        ("USER", "rg"),
        ("CLAUDECODE", "1"),
        ("CLAUDE_CODE_SESSION_ID", "x"),
        ("ZELLIJ_SESSION_NAME", "main"),
        ("ZELLIJ", "0"),
        ("GASHO_HOOK_SECRET", "secret"),
    ]
    .iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    let env = clean_env(&env);
    assert_eq!(env.get("HOME").map(String::as_str), Some("/home/rg"));
    assert_eq!(env.get("TERM").map(String::as_str), Some("xterm-256color"));
    for k in [
        "CLAUDECODE",
        "CLAUDE_CODE_SESSION_ID",
        "ZELLIJ_SESSION_NAME",
        "ZELLIJ",
        "GASHO_HOOK_SECRET",
    ] {
        assert_eq!(env.get(k), None, "{k}");
    }
}

#[test]
fn terminal_names_are_safe_and_unique_per_launch() {
    assert_eq!(terminal_name("Bobert の作業", Some("ab12")), "gasho-bobert-ab12");
    assert_eq!(terminal_name("!!!", Some("ab12")), "gasho-session-ab12");
    assert_ne!(terminal_name("x", None), terminal_name("x", None));
    assert_eq!(terminal_name("x", None).len(), "gasho-x-".len() + 4);
}

#[test]
fn sessions_in_zellij_are_read_and_saved_the_way_those_daemons_save_them() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("managed.json");
    let old = serde_json::json!({ "sessionId": "s1", "zellijSession": "gasho-old-ab12", "pid": 1, "cwd": "/x", "name": "x", "launchedAt": 1 });
    let now = serde_json::json!({ "sessionId": "s2", "terminal": "gasho-new-cd34", "pid": 2, "cwd": "/y", "name": "y", "launchedAt": 2 });
    std::fs::write(&file, serde_json::to_string(&[&old, &now]).unwrap()).unwrap();
    let a = load(&file, |_| true);
    let seen: Vec<_> = a
        .all()
        .map(|m| (m.session_id.as_str(), m.terminal.as_str(), m.zellij))
        .collect();
    assert_eq!(seen, [("s1", "gasho-old-ab12", true), ("s2", "gasho-new-cd34", false)]);
    // Saved again, each in its own form: an older daemon still finds the session in zellij.
    save(&a);
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(saved, serde_json::json!([old, now]));
}

#[test]
fn managed_sessions_keep_their_input_queue_in_order_and_survive_a_reload() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("managed.json");
    let mut a = ManagedSessions::new(file.clone());
    a.add(session("s1", "z1", 1, "/x", "x", 1));
    a.add(session("s2", "z2", 2, "/y", "y", 2));
    save(&a);
    let one = QueuedInput {
        model: Some("sonnet".into()),
        ..input("one")
    };
    assert_eq!(a.enqueue("s1", one.clone()), 1);
    assert_eq!(a.enqueue("s1", input("two")), 2);
    let first = a.next("s1", false).unwrap();
    // Stamped with when it was put on the queue (see `QueuedInput::saved_at`).
    assert!(first.saved_at.is_some());
    assert_eq!(
        QueuedInput {
            saved_at: None,
            ..first.clone()
        },
        one
    );
    a.unshift("s1", first.clone());
    let again = [a.next("s1", false), a.next("s1", false), a.next("s1", false)];
    assert_eq!(again[0].as_ref(), Some(&first));
    assert_eq!(again[1].as_ref().map(|i| i.text.as_str()), Some("two"));
    assert_eq!(again[2], None);
    // s1's process is gone.
    let b = load(&file, |m| m.session_id == "s2");
    assert_eq!(b.all().map(|m| m.session_id.as_str()).collect::<Vec<_>>(), ["s2"]);
}

#[test]
fn a_session_goes_on_under_its_new_id_an_id_it_had_is_let_go_once_a_session_runs_under_it_again() {
    let mut a = ManagedSessions::new(PathBuf::from("/nonexistent/managed.json"));
    let ids = |a: &ManagedSessions| -> Vec<(String, Option<Vec<String>>)> {
        a.all()
            .map(|m| (m.session_id.clone(), m.previous_ids.clone()))
            .collect()
    };
    let v = |s: &[&str]| Some(s.iter().map(|x| x.to_string()).collect::<Vec<_>>());
    let add = |a: &mut ManagedSessions, id: &str, pid: i64| a.add(session(id, id, pid, "/x", id, 1));
    add(&mut a, "A", 1);
    a.rekey("A", "B");
    a.rekey("B", "C");
    assert_eq!(ids(&a), [("C".to_string(), v(&["A", "B"]))]);
    // /resume back to an earlier conversation: that id is the session's own again.
    a.rekey("C", "A");
    assert_eq!(ids(&a), [("A".to_string(), v(&["B", "C"]))]);
    // Another session that opens a conversation from before /clear runs under its id.
    add(&mut a, "B", 2);
    assert_eq!(ids(&a), [("A".to_string(), v(&["C"])), ("B".to_string(), None)]);
    add(&mut a, "D", 3);
    a.rekey("D", "C");
    assert_eq!(
        ids(&a),
        [
            ("A".to_string(), None),
            ("B".to_string(), None),
            ("C".to_string(), v(&["D"]))
        ]
    );
    assert!(a.needs_tmp_of("B") && a.needs_tmp_of("D"));
    // An id let go stays among the released ones: work started under it may still write to its folder.
    assert_eq!(a.get("A").unwrap().released_ids, v(&["B", "C"]));
    assert!(a.needs_tmp_of("C"));
    // The latest MAX_PREVIOUS_IDS ids are kept.
    let mut had = Vec::new();
    let mut id = "B".to_string();
    for i in 0..MAX_PREVIOUS_IDS + 5 {
        had.push(id.clone());
        let to = format!("b{i}");
        a.rekey(&id, &to);
        id = to;
    }
    assert_eq!(
        a.get(&id).unwrap().previous_ids.as_deref(),
        Some(&had[had.len() - MAX_PREVIOUS_IDS..])
    );
    assert_eq!(a.find("b10").map(|m| m.session_id.as_str()), Some(id.as_str()));
}

#[test]
fn the_saved_file_keeps_the_last_state_and_an_unreadable_one_is_none() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("managed.json");
    let mut a = ManagedSessions::new(file.clone());
    a.add(session("s1", "z1", 1, "/x", "x", 1));
    a.set_name("s1", "renamed");
    a.add(session("s2", "z2", 2, "/y", "y", 2));
    save(&a);
    let saved: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(
        saved.iter().map(|m| m["name"].as_str().unwrap()).collect::<Vec<_>>(),
        ["renamed", "y"]
    );
    // managed.test.ts:149: a file that cannot be read is logged (saved_of tells why); none yet is the first start, and
    // nothing is logged.
    for broken in [r#"[{"sessionId": "s1", "termi"#, "{}"] {
        std::fs::write(&file, broken).unwrap();
        assert_eq!(read_saved(&file), None);
        assert!(saved_of(&file).is_err(), "{broken}");
    }
    // 4rtofl/Gasho.Daemon#637: a value that does not fit is quoted in why, and not in the files of the log.
    std::fs::write(&file, r#"[{"sessionId": "s1", "pid": "Munson の買収"}]"#).unwrap();
    let why = saved_of(&file).unwrap_err();
    assert!(crate::util::shown(&why).contains("Munson の買収"), "{why}");
    assert_eq!(crate::util::kept(&why), "… (a value that does not fit)");
    std::fs::remove_file(&file).unwrap();
    assert_eq!(read_saved(&file), None);
    assert_eq!(saved_of(&file), Ok(None));
}

#[test]
fn commands_that_would_change_the_defaults_of_every_new_session_are_refused() {
    for text in [
        "/model",
        "/model sonnet",
        "  /model\nopus",
        "/MODEL haiku",
        "/effort",
        "/effort high",
        "/effort ultracode",
        "/effort ultracode on please",
    ] {
        assert!(refused_command(text).is_some(), "{text}");
    }
    for text in [
        "/effort ultracode on",
        "/effort ultracode off",
        " /effort ultracode on ",
        "/exit",
        "/models の説明をして",
        "model を変えて",
        "please /model",
        "/model-review を実行して",
        "/effort-estimate この課題",
        "/model:fast",
        "/faster",
        "fast にして",
    ] {
        assert_eq!(refused_command(text), None, "{text}");
    }
}

#[test]
fn fast_is_refused_with_or_without_on_and_off_and_pointed_to_the_tools_button() {
    for text in ["/fast", "/fast on", "/fast off", " /FAST On ", "/fast\non"] {
        assert_eq!(
            refused_command(text).as_deref(),
            Some("/fast は Gasho から送れません。入力欄のツールのボタンで切り替えてください。"),
            "{text}"
        );
    }
}

#[test]
fn commands_that_open_a_panel_and_do_nothing_until_it_is_answered_are_refused_with_what_to_do_instead() {
    for name in PANEL_COMMANDS {
        for text in [format!("/{name}"), format!("  /{} foo", name.to_uppercase())] {
            assert_eq!(
                refused_command(&text),
                Some(format!("/{name} は Gasho から送れません。ターミナルで送ってください。")),
                "{text}"
            );
        }
    }
    for name in BARE_PANEL_COMMANDS {
        assert_eq!(
            refused_command(&format!("/{name}")),
            Some(format!(
                "引数の無い /{name} は Gasho から送れません。引数を付けるか、ターミナルで送ってください。"
            ))
        );
        // With arguments, they act without a panel.
        assert_eq!(refused_command(&format!("/{name} x")), None, "/{name} x");
    }
    for text in ["/resume", "/resume 1f2e3d4c", "/continue"] {
        assert!(refused_command(text).unwrap().contains("過去の会話"), "{text}");
    }
    for text in ["/usage", "/cost", "/stats"] {
        assert!(refused_command(text).unwrap().contains("いちばん下の行"), "{text}");
    }
    // These open no panel, or one that is closed once typed (close_command_panel in launch.rs).
    for text in [
        "/context",
        "/clear",
        "/tasks",
        "/bashes",
        "/diff",
        "/copy",
        "/export out.md",
        "/add-dir ../other",
        "/mcp disable github",
        "/plugin install x@y",
        "/my-plugin:help",
        "/helpful-skill",
        "/resumes",
        "/status-report を書いて",
    ] {
        assert_eq!(refused_command(text), None, "{text}");
    }
}

// 4rtofl/Gasho.Epic#1749: what the bubble over the prompt box says.
#[test]
fn every_reason_an_input_is_refused_for_is_two_sentences_at_most_and_does_not_call_the_terminal_a_device() {
    let commands = PANEL_COMMANDS
        .iter()
        .chain(&BARE_PANEL_COMMANDS)
        .chain(&[
            "model", "effort", "fast", "resume", "continue", "usage", "cost", "stats",
        ])
        .map(|name| refused_command(&format!("/{name}")).unwrap_or_else(|| panic!("/{name}")));
    let shell = [("!", 0), ("!ls", 1)].map(|(body, files)| shell_input_problem(body, files).unwrap().to_string());
    let others = [crate::launch::TOO_LONG, crate::chat::CANNOT_READ_FILES].map(String::from);
    for reason in commands.chain(shell).chain(others) {
        assert!(reason.ends_with('。'), "{reason}");
        assert!(reason.matches('。').count() <= 2, "{reason}");
        assert!(!reason.contains("端末"), "{reason}");
        // How Claude Code works is not said.
        assert!(!reason.contains("操作を待つ") && !reason.contains("既定"), "{reason}");
    }
}

#[test]
fn safe_file_name_keeps_letters_of_any_script_and_the_extension_and_nothing_that_could_leave_the_folder() {
    assert_eq!(safe_file_name("画面 1.png"), "画面_1.png");
    assert_eq!(safe_file_name("../../etc/passwd"), "passwd");
    assert_eq!(safe_file_name("..\\secret.txt"), "secret.txt");
    assert_eq!(safe_file_name(".env"), "env");
    assert_eq!(safe_file_name("a;b|c$(d).sh"), "a_b_c_d_.sh");
    assert_eq!(safe_file_name(""), "file");
    let long = safe_file_name(&format!("{}.pdf", "x".repeat(150)));
    assert_eq!(long.len(), 100);
    assert!(long.ends_with(".pdf"));
    // Written in decomposed form (as macOS names files), it is saved composed.
    assert_eq!(safe_file_name("か\u{3099}.txt"), "が.txt");
}

#[test]
fn session_names_are_one_line_of_at_most_60_characters() {
    assert_eq!(session_name("  Bobert の調査  "), Ok("Bobert の調査".into()));
    assert!(session_name("   ").is_err());
    assert!(session_name(&"x".repeat(MAX_SESSION_NAME + 1)).is_err());
    assert_eq!(
        session_name(&"x".repeat(MAX_SESSION_NAME)),
        Ok("x".repeat(MAX_SESSION_NAME))
    );
    // /rename takes the rest of its line: a second line would be typed as a message of its own.
    assert!(session_name("一行目\n/model opus").is_err());
    assert!(session_name("tab\there").is_err());
    assert_eq!(rename_command("調査 その2"), "/rename 調査 その2");
    assert!(is_rename("/rename 調査") && is_rename("/name x") && is_rename("/rename"));
    assert!(!is_rename("/renamed") && !is_rename("rename this") && !is_rename("/model"));
}

// 4rtofl/Gasho.Daemon#512
#[test]
fn the_session_that_goes_on_with_a_work_is_named_after_it_once() {
    assert_eq!(handoff_name("調査"), "調査 の引き継ぎ");
    assert_eq!(handoff_name(&handoff_name("調査")), "調査 の引き継ぎ");
    let long = handoff_name(&"長".repeat(MAX_SESSION_NAME));
    assert!(long.ends_with(" の引き継ぎ"));
    assert_eq!(session_name(&long), Ok(long.clone()));
}

#[test]
fn a_rename_still_waiting_is_replaced_but_not_one_whose_enter_was_pressed_names_are_kept_on_save() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("managed.json");
    let mut a = ManagedSessions::new(file.clone());
    let mut m = session("s1", "z1", 1, "/x", "x", 1);
    m.fork_of = Some("s0".into());
    m.rest.insert("forkedAt".into(), Value::from(1));
    a.add(m);
    a.enqueue("s1", input("最初の指示"));
    a.enqueue("s1", input(&rename_command("a")));
    a.enqueue(
        "s1",
        QueuedInput {
            entered: true,
            entered_at: Some(Int(5)),
            ..input(&rename_command("b"))
        },
    );
    assert_eq!(a.drop_where("s1", |i| is_rename(&i.text)), 1);
    assert_eq!(
        a.waiting("s1").iter().map(|i| i.text.as_str()).collect::<Vec<_>>(),
        ["最初の指示", "/rename b"]
    );
    assert_eq!(a.drop_where("nobody", |_| true), 0);
    assert!(a.set_name("s1", "新しい名前"));
    assert!(!a.set_name("s1", "新しい名前"));
    assert!(!a.set_name("nobody", "x"));
    save(&a);
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(
        unstamped(saved),
        serde_json::json!([{
            "sessionId": "s1", "terminal": "z1", "pid": 1, "cwd": "/x", "name": "新しい名前", "launchedAt": 1, "forkOf": "s0", "promptHook": true, "forkedAt": 1,
            "inputs": [{ "text": "最初の指示" }, { "text": "/rename b", "entered": true, "enteredAt": 5 }]
        }])
    );
}

// hibernate.test.ts:140
#[test]
fn what_waits_for_a_session_is_saved_with_it_but_not_what_gasho_daemon_sends_on_its_own() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("managed.json");
    let mut a = ManagedSessions::new(file.clone());
    let mut asleep = session("asleep", "t1", 1, "/a", "a", 1);
    asleep.hibernated = Some(Hibernated {
        at: Int(2),
        effort: Some("low".into()),
        ..Hibernated::default()
    });
    a.add(asleep);
    a.add(session("awake", "t2", 2, "/b", "b", 1));
    a.enqueue(
        "asleep",
        QueuedInput {
            id: Some("r1".into()),
            ..input("続きを")
        },
    );
    a.enqueue(
        "asleep",
        QueuedInput {
            auto: true,
            ..input("/rename a")
        },
    );
    a.enqueue("awake", input("残る"));
    a.enqueue(
        "awake",
        QueuedInput {
            auto: true,
            ..input("/rename b")
        },
    );
    save(&a);
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(
        unstamped(saved[1]["inputs"].clone()),
        serde_json::json!([{ "text": "残る" }])
    );
    assert_eq!(saved[0].get("inputs"), None);

    let b = load(&file, |_| true);
    assert_eq!(
        b.get("asleep").unwrap().hibernated,
        Some(Hibernated {
            at: Int(2),
            effort: Some("low".into()),
            ..Hibernated::default()
        })
    );
    let waiting: Vec<(Option<String>, String)> = b
        .waiting("asleep")
        .iter()
        .map(|i| (i.id.clone(), i.text.clone()))
        .collect();
    assert_eq!(waiting, [(Some("r1".to_string()), "続きを".to_string())]);
    assert_eq!(texts(b.waiting("awake")), ["残る"]);
    assert_eq!(b.get("awake").unwrap().rest.get("inputs"), None);
}

#[test]
fn a_hibernated_sessions_inputs_are_kept_with_it_and_what_this_version_does_not_read_stays() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("managed.json");
    let saved = serde_json::json!([{
        "sessionId": "s1", "pid": 1, "cwd": "/x", "name": "x", "launchedAt": 1, "effort": "high", "scheduledAt": 7,
        "hibernated": { "at": 5, "model": "Opus 5.5", "inputs": [{ "id": "r1", "text": "続けて", "keptAt": 9, "typingAt": 10 }] },
        "terminal": "z1"
    }]);
    std::fs::write(&file, saved.to_string()).unwrap();
    let mut a = load(&file, |_| true);
    // Begun to be typed before the restart: the transcript tells whether it was (#15).
    assert!(a.waiting("s1")[0].recheck);
    assert_eq!(
        a.get("s1").unwrap().hibernated.as_ref().unwrap().rest.get("inputs"),
        None
    );
    // gasho-daemon's own inputs are not saved.
    a.enqueue(
        "s1",
        QueuedInput {
            auto: true,
            ..input("/rename x")
        },
    );
    save(&a);
    let again: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    let mut expected = saved.clone();
    expected[0]["hibernated"]["inputs"][0]["recheck"] = Value::Bool(true);
    assert_eq!(again, expected);
}

// hibernate.test.ts:586
#[test]
fn an_input_kept_for_a_session_stays_saved_while_it_is_typed_and_no_longer() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("managed.json");
    let mut a = ManagedSessions::new(file.clone());
    let mut m = session("s", "t", 1, "/a", "a", 1);
    m.woken_from = Some(Hibernated {
        at: Int(2),
        effort: Some("low".into()),
        ..Hibernated::default()
    });
    a.add(m);
    a.enqueue(
        "s",
        QueuedInput {
            id: Some("r1".into()),
            ..input("預けた発言")
        },
    );
    a.enqueue(
        "s",
        QueuedInput {
            id: Some("r2".into()),
            ..input("次の発言")
        },
    );
    assert!(a.keep_waiting("s"));
    let mut first = a.next("s", false).unwrap();
    first.typing_at = Some(Int(now_ms()));
    a.typing_as("s", &first);
    save(&a);

    let b = load(&file, |_| true);
    assert_eq!(b.waiting("s")[0].text, "預けた発言");
    assert!(b.waiting("s")[0].recheck);
    assert_eq!(b.waiting("s")[1].text, "次の発言");
    assert!(!b.waiting("s")[1].recheck);

    assert!(a.typed("s"));
    assert_eq!(a.next("s", false).unwrap().text, "次の発言");
    assert!(a.typed("s"));
    save(&a);
    let c = load(&file, |_| true);
    assert_eq!(c.pending("s"), 0);
    assert_eq!(c.get("s").unwrap().woken_from, None);
}

#[test]
fn an_input_stays_saved_while_it_is_typed_and_one_begun_is_looked_for_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("managed.json");
    let mut a = ManagedSessions::new(file.clone());
    a.add(session("s", "t", 1, "/a", "a", 1));
    a.enqueue(
        "s",
        QueuedInput {
            id: Some("r1".into()),
            ..input("/compact")
        },
    );
    a.enqueue("s", input("次の発言"));
    let mut first = a.next("s", false).unwrap();
    first.typing_at = Some(Int(now_ms()));
    a.typing_as("s", &first);
    save(&a);

    assert_eq!(read_saved(&file).unwrap()[0].inputs_read(), 2);
    let b = load(&file, |_| true);
    assert_eq!(
        b.waiting("s")
            .iter()
            .map(|i| (i.text.as_str(), i.recheck))
            .collect::<Vec<_>>(),
        [("/compact", true), ("次の発言", false)]
    );

    assert!(a.typed("s"));
    save(&a);
    assert_eq!(texts(load(&file, |_| true).waiting("s")), ["次の発言"]);
    // gasho-daemon's own input is not saved while it is typed either.
    a.unshift(
        "s",
        QueuedInput {
            auto: true,
            ..input("/rename a")
        },
    );
    assert!(a.next("s", false).unwrap().auto);
    save(&a);
    assert_eq!(texts(load(&file, |_| true).waiting("s")), ["次の発言"]);
    assert!(!a.typed("s"));
}

#[test]
fn inputs_sent_after_a_session_came_back_are_saved_with_the_one_kept_for_it_and_alone_once_that_is_typed() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("managed.json");
    let mut a = ManagedSessions::new(file.clone());
    let mut m = session("s", "t", 1, "/a", "a", 1);
    m.woken_from = Some(Hibernated {
        at: Int(2),
        ..Hibernated::default()
    });
    a.add(m);
    a.enqueue("s", input("預けた発言"));
    assert!(a.keep_waiting("s"));
    a.enqueue("s", input("戻ってからの発言"));
    save(&a);
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(saved[0]["wokenFrom"]["inputs"].as_array().map(Vec::len), Some(2));
    assert_eq!(saved[0].get("inputs"), None);
    assert_eq!(load(&file, |_| true).pending("s"), 2);

    assert_eq!(a.next("s", false).unwrap().text, "預けた発言");
    assert!(a.typed("s"));
    assert!(!a.has_kept("s"));
    save(&a);
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(saved[0].get("wokenFrom"), None);
    assert_eq!(
        unstamped(saved[0]["inputs"].clone()),
        serde_json::json!([{ "text": "戻ってからの発言" }])
    );
}

#[test]
fn the_next_input_while_claude_works_is_only_one_that_may_be_typed_then() {
    let mut a = ManagedSessions::new(PathBuf::from("/nonexistent/managed.json"));
    a.add(session("s1", "z1", 1, "/x", "x", 1));
    a.enqueue(
        "s1",
        QueuedInput {
            auto: true,
            ..input("/rename x")
        },
    );
    a.enqueue("s1", input("/compact"));
    assert_eq!(a.next_at("s1", false), Some(0));
    assert_eq!(a.next_at("s1", true), None);
    assert_eq!(a.pending_inputs("s1"), 1);
    a.drop_where("s1", |i| i.text == "/compact");
    a.enqueue(
        "s1",
        QueuedInput {
            while_busy: true,
            ..input("続けて")
        },
    );
    assert_eq!(a.next_at("s1", true), Some(1));
    // Begun before a restart, it may sit in Claude Code's own queue, which the transcript shows only once Claude takes
    // it: it is looked for once Claude has ended its work, whether its Enter was seen to be pressed or not.
    for entered in [false, true] {
        a.queues.get_mut("s1").unwrap()[1].recheck = true;
        a.queues.get_mut("s1").unwrap()[1].entered = entered;
        assert_eq!(a.next_at("s1", true), None);
        assert_eq!(a.next_at("s1", false), Some(0));
    }
}

#[test]
fn an_input_a_running_session_had_waiting_is_dropped_a_day_after_it_was_saved_but_not_one_for_a_hibernated_session() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("managed.json");
    let mut a = ManagedSessions::new(file.clone());
    a.add(session("s", "t", 1, "/a", "a", 1));
    a.enqueue("s", input("新しい指示"));
    assert!(a.waiting("s")[0].saved_at.is_some());
    // gasho-daemon's own are not saved, and need no time.
    a.enqueue(
        "s",
        QueuedInput {
            auto: true,
            ..input("/rename a")
        },
    );
    assert_eq!(a.waiting("s")[1].saved_at, None);
    save(&a);
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert!(saved[0]["inputs"][0]["savedAt"].is_i64());

    // A version that does not read `inputs` kept them for a day and more (gasho-daemon went back to it and up again).
    let day = INPUT_EXPIRY_MS;
    let now = now_ms();
    let old = serde_json::json!([
        {
            "sessionId": "s", "pid": 1, "cwd": "/a", "name": "a", "launchedAt": 1,
            "inputs": [
                { "id": "r1", "text": "!git push", "savedAt": now - day - 60_000, "typingAt": now - day },
                { "id": "r2", "text": "まだ間に合う指示", "savedAt": now - day + 60_000 },
                { "id": "r3", "text": "時刻の無い指示" }
            ],
            "terminal": "t"
        },
        {
            "sessionId": "h", "pid": 2, "cwd": "/b", "name": "b", "launchedAt": 1,
            "hibernated": { "at": 5, "inputs": [{ "id": "r4", "text": "戻ったら続けて", "savedAt": now - 7 * day }] },
            "terminal": "u"
        }
    ]);
    std::fs::write(&file, old.to_string()).unwrap();
    let mut b = load(&file, |_| true);
    assert_eq!(
        b.waiting("s").iter().map(|i| i.text.as_str()).collect::<Vec<_>>(),
        ["まだ間に合う指示", "時刻の無い指示"]
    );
    // Told once.
    let expired = b.take_expired("s");
    assert_eq!(
        expired.iter().map(|i| i.text.as_str()).collect::<Vec<_>>(),
        ["!git push"]
    );
    assert!(b.take_expired("s").is_empty());
    // A hibernated session's inputs wait for it however long.
    assert_eq!(b.waiting("h")[0].text, "戻ったら続けて");
    assert!(b.take_expired("h").is_empty());
    // Gone from the file once it is saved again.
    save(&b);
    let again: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(again[0]["inputs"].as_array().map(Vec::len), Some(2));
}

#[test]
fn shell_inputs_need_a_command_and_take_no_files() {
    assert!(shell_input_problem("!", 0).is_some());
    assert!(shell_input_problem("!  ", 0).is_some());
    assert!(shell_input_problem("!ls", 1).is_some());
    assert_eq!(shell_input_problem("!ls", 0), None);
    assert_eq!(shell_input_problem("ls", 3), None);
}

#[test]
fn uuids_are_version_4() {
    let id = random_uuid();
    let re = regex::Regex::new(r"^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$").unwrap();
    assert!(re.is_match(&id), "{id}");
    assert_ne!(id, random_uuid());
}
