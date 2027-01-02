// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use super::*;

/// A PreToolUse of agy as its hooks get it (4rtofl/Gasho.Daemon#97's check, agy 1.5.25): `tool` writing `path`, in
/// a conversation whose folder is `cwd`.
fn call(tool: &str, path: &str, cwd: &Path) -> Value {
    let cwd = cwd.to_string_lossy();
    json!({
        "hookEventName": "PreToolUse",
        "conversationId": "c1",
        "rootConversationId": "c1",
        "cwd": cwd,
        "workspacePaths": [cwd],
        "toolCall": { "id": "call_1", "name": tool, "args": { "Path": path, "Content": "x" } },
        "lastUserInput": "write it",
        "modelName": "gemini-4-neon",
        "stepIdx": 3,
        "artifactDirectoryPath": "/a",
        "transcriptPath": "/t"
    })
}

fn decision(input: &Value) -> String {
    decide(Some(input), true)["decision"].as_str().unwrap().to_string()
}

#[test]
fn a_write_outside_the_workspace_is_asked_about_and_one_inside_is_left_to_agy() {
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().join("work");
    std::fs::create_dir_all(work.join("src")).unwrap();
    let inside = work.join("src/new.rs");
    // Inside: a new file, one there already, and a file in a folder not there yet.
    assert_eq!(decision(&call("write_file", &inside.to_string_lossy(), &work)), "allow");
    std::fs::write(&inside, "").unwrap();
    assert_eq!(decision(&call("edit_file", &inside.to_string_lossy(), &work)), "allow");
    let deeper = work.join("a/b/c.txt");
    assert_eq!(decision(&call("write_file", &deeper.to_string_lossy(), &work)), "allow");
    // Outside: /tmp (where agy asks nothing), beside the workspace, and its parent.
    assert_eq!(decision(&call("write_file", "/tmp/agy-check.txt", &work)), "force_ask");
    let beside = dir.path().join("work2/x.txt");
    assert_eq!(
        decision(&call("write_file", &beside.to_string_lossy(), &work)),
        "force_ask"
    );
    let parent = dir.path().join("x.txt");
    assert_eq!(
        decision(&call("edit_file", &parent.to_string_lossy(), &work)),
        "force_ask"
    );
    // The reason says why.
    let answer = decide(Some(&call("write_file", "/tmp/x", &work)), true);
    assert_eq!(answer["reason"], OUTSIDE);
}

#[test]
fn relative_paths_dots_and_links_are_taken_as_the_file_system_takes_them() {
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().join("work");
    let out = dir.path().join("out");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::create_dir_all(&out).unwrap();
    // Relative to cwd: inside, and out of it by `..`.
    assert_eq!(decision(&call("write_file", "src/x.rs", &work)), "allow");
    assert_eq!(decision(&call("write_file", "../out/x.txt", &work)), "force_ask");
    assert_eq!(decision(&call("write_file", "./a/../b.txt", &work)), "allow");
    // An absolute path that leaves the workspace by `..`, also through a folder not there.
    let up = format!("{}/../out/x.txt", work.display());
    assert_eq!(decision(&call("write_file", &up, &work)), "force_ask");
    let up = format!("{}/none/../../out/x.txt", work.display());
    assert_eq!(decision(&call("write_file", &up, &work)), "force_ask");
    // A link inside the workspace that leads out of it, to a folder and to a file.
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&out, work.join("link")).unwrap();
        let through = work.join("link/x.txt");
        assert_eq!(
            decision(&call("write_file", &through.to_string_lossy(), &work)),
            "force_ask"
        );
        std::fs::write(out.join("f.txt"), "").unwrap();
        std::os::unix::fs::symlink(out.join("f.txt"), work.join("f.txt")).unwrap();
        let file = work.join("f.txt");
        assert_eq!(
            decision(&call("edit_file", &file.to_string_lossy(), &work)),
            "force_ask"
        );
        // A workspace reached through a link is the folder it leads to.
        let alias = dir.path().join("alias");
        std::os::unix::fs::symlink(&work, &alias).unwrap();
        let inside = work.join("y.txt");
        assert_eq!(
            decision(&call("write_file", &inside.to_string_lossy(), &alias)),
            "allow"
        );
    }
    // A workspace reached through a link (macOS's temporary folders are under a link): what is written inside it,
    // also by a relative path, by `..` through a folder not there, and as the link names it, is inside.
    #[cfg(unix)]
    {
        let alias = dir.path().join("alias-of-work");
        std::os::unix::fs::symlink(&work, &alias).unwrap();
        for p in ["src/x.rs", "./a/../b.txt", "none/../c.txt"] {
            assert_eq!(decision(&call("write_file", p, &alias)), "allow", "{p}");
        }
        let named = alias.join("none/../d.txt");
        assert_eq!(decision(&call("write_file", &named.to_string_lossy(), &alias)), "allow");
        assert_eq!(decision(&call("write_file", &named.to_string_lossy(), &work)), "allow");
        assert_eq!(decision(&call("write_file", "../out/x.txt", &alias)), "force_ask");
        // `..` goes up from where a link led, not from the link.
        let back = work.join("link/../x.txt");
        assert_eq!(
            decision(&call("write_file", &back.to_string_lossy(), &work)),
            "force_ask"
        );
    }
    // A file URI is a path.
    let root = if cfg!(windows) { "/" } else { "" };
    let uri = format!("file://{root}{}/z.txt", work.display());
    assert_eq!(decision(&call("write_file", &uri, &work)), "allow");
}

#[test]
fn the_workspace_is_any_of_its_folders_else_cwd() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (dir.path().join("a"), dir.path().join("b"));
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();
    let mut input = call("write_file", &b.join("x").to_string_lossy(), &a);
    assert_eq!(decision(&input), "force_ask");
    input["workspacePaths"] = json!([a.to_string_lossy(), b.to_string_lossy()]);
    assert_eq!(decision(&input), "allow");
    // No workspace folders: cwd is the workspace.
    input["workspacePaths"] = json!([]);
    assert_eq!(decision(&input), "force_ask");
    input["toolCall"]["args"]["Path"] = json!(a.join("x").to_string_lossy());
    assert_eq!(decision(&input), "allow");
    input.as_object_mut().unwrap().remove("workspacePaths");
    assert_eq!(decision(&input), "allow");
    // Neither: no file is inside.
    input.as_object_mut().unwrap().remove("cwd");
    assert_eq!(decision(&input), "force_ask");
}

#[test]
fn what_cannot_be_read_is_asked_about_in_gasho_and_left_to_agy_outside_it() {
    let work = tempfile::tempdir().unwrap();
    let mut no_path = call("write_file", "", work.path());
    assert_eq!(decision(&no_path), "force_ask");
    no_path["toolCall"]["args"].as_object_mut().unwrap().remove("Path");
    assert_eq!(decision(&no_path), "force_ask");
    assert_eq!(decide(Some(&no_path), true)["reason"], NO_PATH);
    // A relative path with no cwd.
    let mut relative = call("write_file", "x.txt", work.path());
    relative.as_object_mut().unwrap().remove("cwd");
    assert_eq!(decision(&relative), "force_ask");
    // Not JSON (no input).
    assert_eq!(decide(None, true)["decision"], "force_ask");
    // In an agy Gasho did not start: allow, whatever it is.
    assert_eq!(decide(None, false), json!({ "decision": "allow" }));
    assert_eq!(decide(Some(&no_path), false), json!({ "decision": "allow" }));
    let outside = call("write_file", "/tmp/x", work.path());
    assert_eq!(decide(Some(&outside), false), json!({ "decision": "allow" }));
}

// 4rtofl/Gasho.Daemon#610
#[test]
fn every_write_of_a_session_that_is_to_change_no_file_is_refused_with_why_and_the_others_are_answered_as_before() {
    let work = tempfile::tempdir().unwrap();
    let inside = work.path().join("x.rs");
    for tool in ["write_file", "edit_file"] {
        for path in [&*inside.to_string_lossy(), "/tmp/x", ""] {
            let input = call(tool, path, work.path());
            assert_eq!(
                answer(Some(&input), READ_SESSION),
                json!({ "decision": "deny", "reason": READ_ONLY }),
                "{tool} {path}"
            );
            assert_eq!(answer(Some(&input), "1"), decide(Some(&input), true));
            assert_eq!(answer(Some(&input), ""), decide(Some(&input), false));
        }
    }
    // Not JSON (no input).
    assert_eq!(answer(None, READ_SESSION)["decision"], "deny");
}

// 4rtofl/Gasho.Daemon#610
#[test]
fn the_hook_is_installed_only_while_its_entry_is_there_turned_on_and_runs_this_program() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("hooks.json");
    let program = Path::new("/h/current/gasho-daemon");
    assert!(!installed(&file, program));
    install(&file, program, false).unwrap();
    assert!(installed(&file, program));
    assert!(!installed(&file, Path::new("/other/gasho-daemon")));
    let mut off = hook_entry(program);
    off["enabled"] = json!(false);
    for text in [json!({ "gasho": off }).to_string(), "{}".into(), "[]".into()] {
        std::fs::write(&file, &text).unwrap();
        assert!(!installed(&file, program), "{text}");
    }
}

#[test]
fn the_entry_runs_the_hook_for_the_tools_that_write() {
    let entry = hook_entry(Path::new("/h/gasho/current/gasho-daemon"));
    assert_eq!(
        entry,
        json!({ "PreToolUse": [{ "matcher": "write_file|edit_file", "hooks": [{ "type": "command", "command": "'/h/gasho/current/gasho-daemon' 'antigravity-hook'", "timeout": 10 }] }] })
    );
    assert_eq!(hooks_file(Path::new("/h")), Path::new("/h/.gemini/config/hooks.json"));
}

#[test]
fn install_adds_gashos_entry_keeping_the_others_and_uninstall_takes_it_alone_away() {
    let dir = tempfile::tempdir().unwrap();
    let file = hooks_file(dir.path());
    let program = Path::new("/h/current/gasho-daemon");
    // No file (nor its folder): written, no backup.
    assert_eq!(entry_of(None, program), Entry::Missing);
    assert_eq!(
        install(&file, program, false).unwrap(),
        Changed::Written { backup: None }
    );
    let text = std::fs::read_to_string(&file).unwrap();
    assert_eq!(entry_of(Some(&text), program), Entry::Installed);
    assert_eq!(entry_of(Some(&text), Path::new("/other/gasho-daemon")), Entry::Other);
    // There already: not written again.
    assert_eq!(install(&file, program, false).unwrap(), Changed::Kept);
    // The person's own hooks are kept, with the backup of the file as it was.
    let own = json!({
        "mine": { "PreToolUse": [{ "matcher": "run_command", "hooks": [{ "command": "/x/check.sh" }] }] },
        "gasho": { "PreToolUse": [] }
    });
    let own_text = crate::js::stringify_pretty(&own);
    std::fs::write(&file, &own_text).unwrap();
    let backup = PathBuf::from(format!("{}.bak", file.display()));
    assert_eq!(
        install(&file, program, false).unwrap(),
        Changed::Written {
            backup: Some(backup.clone())
        }
    );
    assert_eq!(std::fs::read_to_string(&backup).unwrap(), own_text);
    let now: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(now["mine"], own["mine"]);
    assert_eq!(now["gasho"], hook_entry(program));
    // Uninstall: only Gasho's entry goes; once gone, nothing is written.
    assert!(matches!(
        uninstall(&file).unwrap(),
        Changed::Written { backup: Some(_) }
    ));
    let now: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(now, json!({ "mine": own["mine"] }));
    assert_eq!(uninstall(&file).unwrap(), Changed::Kept);
    assert_eq!(uninstall(&dir.path().join("none.json")).unwrap(), Changed::Kept);
}

#[cfg(unix)]
#[test]
fn the_backup_of_the_hooks_file_is_for_the_user_alone() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    let set_mode = |p: &Path, m: u32| std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("hooks.json");
    let backup = dir.path().join("hooks.json.bak");
    let program = Path::new("/h/current/gasho-daemon");
    std::fs::write(&file, "{}").unwrap();
    set_mode(&file, 0o600);
    std::fs::write(&backup, "older").unwrap();
    set_mode(&backup, 0o644);
    install(&file, program, false).unwrap();
    assert_eq!(std::fs::read_to_string(&backup).unwrap(), "{}");
    assert_eq!(mode(&backup), 0o600);
    assert_eq!(mode(&file), 0o600);
    // Nothing to write: the one there is closed all the same.
    set_mode(&backup, 0o644);
    assert_eq!(install(&file, program, false).unwrap(), Changed::Kept);
    assert_eq!(mode(&backup), 0o600);
}

#[test]
fn an_entry_the_person_turned_off_is_not_written_over_and_an_older_one_is() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("hooks.json");
    let mut entry = hook_entry(Path::new("/old/gasho-daemon"));
    std::fs::write(&file, json!({ "gasho": entry }).to_string()).unwrap();
    // Another program (an older install): written over.
    assert!(matches!(
        install(&file, Path::new("/new/gasho-daemon"), false).unwrap(),
        Changed::Written { .. }
    ));
    // Turned off in agy's /hooks: kept as it is.
    entry["enabled"] = json!(false);
    let text = json!({ "gasho": entry }).to_string();
    std::fs::write(&file, &text).unwrap();
    assert_eq!(
        install(&file, Path::new("/new/gasho-daemon"), false).unwrap(),
        Changed::TurnedOff
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
    assert_eq!(entry_of(Some(&text), Path::new("/old/gasho-daemon")), Entry::TurnedOff);
    // `antigravity-hooks install` puts it back all the same.
    assert!(matches!(
        install(&file, Path::new("/new/gasho-daemon"), true).unwrap(),
        Changed::Written { .. }
    ));
    let now = std::fs::read_to_string(&file).unwrap();
    assert_eq!(entry_of(Some(&now), Path::new("/new/gasho-daemon")), Entry::Installed);
}

#[test]
fn a_launch_puts_the_entry_in_saying_so_once_and_not_after_it_was_taken_out_or_turned_off() {
    let dir = tempfile::tempdir().unwrap();
    let (file, state) = (dir.path().join("config/hooks.json"), dir.path().join("state"));
    std::fs::create_dir_all(&state).unwrap();
    let program = Path::new("/h/current/gasho-daemon");
    // The first launch puts it in and says so; the next ones say nothing.
    let said = ensure(&file, &state, program).unwrap();
    assert!(
        said.contains("Antigravity の hook を") && said.contains("に入れました"),
        "{said}"
    );
    assert!(ensure(&file, &state, program).is_none());
    // Gone (taken out by hand, or the file removed): put in again.
    std::fs::remove_file(&file).unwrap();
    assert!(ensure(&file, &state, program).unwrap().contains("に入れました"));
    // Taken out with `antigravity-hooks uninstall`: left out, and each launch says the hook is off.
    uninstall(&file).unwrap();
    std::fs::write(state.join(OFF_FILE), "").unwrap();
    for _ in 0..2 {
        assert!(ensure(&file, &state, program).unwrap().contains("hook を外している"));
    }
    let text = std::fs::read_to_string(&file).unwrap();
    assert_eq!(entry_of(Some(&text), program), Entry::Missing);
    // Turned off in agy: the same.
    std::fs::remove_file(state.join(OFF_FILE)).unwrap();
    let mut entry = hook_entry(program);
    entry["enabled"] = json!(false);
    std::fs::write(&file, json!({ "gasho": entry }).to_string()).unwrap();
    assert!(ensure(&file, &state, program).unwrap().contains("hook を外している"));
    // A file that cannot be read: said, and left alone.
    std::fs::write(&file, "[]").unwrap();
    assert!(ensure(&file, &state, program).unwrap().contains("入れられませんでした"));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "[]");
}

#[test]
fn doctor_tells_the_entry_apart() {
    use crate::setup::Level;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("hooks.json");
    let program = Path::new("/h/current/gasho-daemon");
    let level = |agy: bool| check(&file, dir.path(), program, agy).map(|c| (c.level, c.hint.is_some()));
    // No agy and no entry: nothing to say.
    assert_eq!(level(false), None);
    assert_eq!(level(true), Some((Level::Ok, false)));
    install(&file, program, false).unwrap();
    assert_eq!(level(false), Some((Level::Ok, false)));
    install(&file, Path::new("/old/gasho-daemon"), false).unwrap();
    assert_eq!(level(true), Some((Level::Warn, true)));
    uninstall(&file).unwrap();
    std::fs::write(dir.path().join(OFF_FILE), "").unwrap();
    assert_eq!(level(true), Some((Level::Warn, true)));
}

#[test]
fn a_hooks_file_that_is_not_an_object_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("hooks.json");
    for text in ["[1]", "{ not json"] {
        std::fs::write(&file, text).unwrap();
        assert!(install(&file, Path::new("/p"), false).is_err());
        assert!(uninstall(&file).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
        assert_eq!(entry_of(Some(text), Path::new("/p")), Entry::Unreadable);
    }
    // An empty file is taken as no hooks.
    std::fs::write(&file, "").unwrap();
    assert!(matches!(
        install(&file, Path::new("/p"), false).unwrap(),
        Changed::Written { .. }
    ));
}

#[test]
fn the_hook_of_a_chat_allows_searching_and_reading_the_web_and_denies_every_other_tool() {
    let web = |tool: &str| {
        json!({
            "hookEventName": "PreToolUse",
            "cwd": "/chat",
            "toolCall": { "id": "call_1", "name": tool, "args": { "Url": "https://example.com", "Query": "天気" } },
        })
    };
    assert_eq!(decide_chat(Some(&web("search_web"))), json!({ "decision": "allow" }));
    for tool in [
        "read_url_content",
        "run_command",
        "read_file",
        "view_file",
        "write_file",
        "edit_file",
        "list_dir",
        "grep_search",
        "invoke_subagent",
        "mcp_tool",
        "browser_subagent",
        "search_web_extra",
        "",
    ] {
        let answer = decide_chat(Some(&web(tool)));
        assert_eq!(answer["decision"], "deny", "{tool}");
        assert_eq!(answer["reason"], CHAT_ONLY);
    }
    // Nothing read, or no tool's name: denied.
    assert_eq!(decide_chat(None)["decision"], "deny");
    assert_eq!(
        decide_chat(Some(&json!({ "toolCall": { "name": 3 } })))["decision"],
        "deny"
    );
    assert_eq!(decide_chat(Some(&json!("search_web")))["decision"], "deny");
}
