// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use super::*;

// 完了の条件 7: only the names of the list.
#[test]
fn only_the_variables_of_the_list_are_given() {
    let env = |names: &[&str]| -> Vec<(String, String)> { names.iter().map(|n| (n.to_string(), "1".into())).collect() };
    assert_eq!(
        refused_name(&env(&["GIT_OPTIONAL_LOCKS", "LC_ALL", "LANG", "NO_COLOR"])),
        None
    );
    for name in [
        "PATH",
        "LD_PRELOAD",
        "GIT_SSH_COMMAND",
        "lang",
        "LANG ",
        "",
        "LC_CTYPE",
        "GH_HOST",
    ] {
        assert_eq!(refused_name(&env(&["LANG", name])), Some(name));
    }
}

// 完了の条件 8: PATH's absolute folders, never the folder the command runs in.
#[test]
fn a_program_is_looked_for_in_the_absolute_folders_of_path() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (dir.path().join("a"), dir.path().join("b"));
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();
    crate::util::write_program(&b.join("tool"), "#!/bin/sh\n");
    // Not one that runs.
    std::fs::write(a.join("tool"), "").unwrap();
    let path = std::env::join_paths([Path::new("."), Path::new(""), Path::new("bin"), &a, &b]).unwrap();
    assert_eq!(find_program("tool", Some(&path)), Some(b.join("tool")));
    assert_eq!(find_program("none", Some(&path)), None);
    assert_eq!(find_program("", Some(&path)), None);
    assert_eq!(find_program("tool", None), None);
    let relative = crate::util::relative(&std::env::current_dir().unwrap(), &b);
    assert!(relative.join("tool").is_file());
    assert_eq!(find_program("tool", Some(relative.as_os_str())), None);
    // What GASHO_CLAUDE_BIN names stays what runs.
    assert_eq!(find_program("/opt/claude", None), Some("/opt/claude".into()));
    assert!(find_program("bin/claude", None).unwrap().is_absolute());
}

// What a program looks for by its name (`#!/usr/bin/env node`) is not in the folder it runs in either.
#[test]
fn a_command_gets_only_the_absolute_folders_of_path() {
    let of = |path: &str| absolute_path(Some(OsStr::new(path)));
    assert_eq!(of("/a:/b c").unwrap(), "/a:/b c");
    assert_eq!(of(":/a::.:bin:../x:/b:").unwrap(), "/a:/b");
    // An empty PATH would be the folder it runs in.
    assert_eq!(of(""), None);
    assert_eq!(of(".:bin"), None);
    assert_eq!(absolute_path(None), None);
}

// 完了の条件 9・10: the folder a path leads to counts, not how it is written.
#[test]
fn a_folder_is_allowed_by_where_it_leads() {
    let dir = tempfile::tempdir().unwrap();
    let top = std::fs::canonicalize(dir.path()).unwrap();
    let (data, outside, session) = (top.join("data"), top.join("outside"), top.join("session"));
    for d in [data.join("work"), outside.clone(), session.join("inner")] {
        std::fs::create_dir_all(d).unwrap();
    }
    let link = |to: &Path, at: PathBuf| {
        std::os::unix::fs::symlink(to, &at).unwrap();
        at
    };
    let escape = link(&outside, data.join("escape"));
    let to_data = link(&data, top.join("to-data"));
    let to_session = link(&session, top.join("to-session"));
    std::fs::write(data.join("file"), "").unwrap();
    let of = |cwd: &Path| {
        folder(
            cwd,
            &[to_data.clone(), top.join("none")],
            std::slice::from_ref(&to_session),
        )
    };
    assert_eq!(of(&data), Some(data.clone()));
    assert_eq!(of(&data.join("work")), Some(data.join("work")));
    assert_eq!(of(&to_data.join("work/../work")), Some(data.join("work")));
    assert_eq!(of(&session), Some(session.clone()));
    for refused in [
        outside.clone(),
        data.join("../outside"),
        escape,
        data.join("none"),
        data.join("file"),
        top.join("none"),
        session.join("inner"),
        top.clone(),
        PathBuf::from("data"),
        PathBuf::new(),
    ] {
        assert_eq!(of(&refused), None, "{}", refused.display());
    }
}
