// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use super::*;

#[test]
fn the_versions_of_git_and_the_github_cli_are_read() {
    for (said, version) in [
        (
            "gh version 2.108.0 (2026-12-20)\nhttps://github.com/x\n",
            Some("2.108.0"),
        ),
        ("git version 2.43.0\n", Some("2.43.0")),
        ("git version 2.39.5 (Apple Git-154)\n", Some("2.39.5")),
        ("git version\n", None),
        ("xcode-select: note: no developer tools were found\n", None),
        ("", None),
    ] {
        assert_eq!(version_of(said).as_deref(), version, "{said:?}");
    }
}

#[test]
fn the_login_of_the_github_cli_is_read_of_the_active_account_of_github_com() {
    for (said, login) in [
        (r#"{"hosts":{}}"#, AgentStatus::LoginRequired),
        (
            r#"{"hosts":{"github.com":[{"state":"success","active":true}]}}"#,
            AgentStatus::Available,
        ),
        (
            r#"{"hosts":{"github.com":[{"state":"error","error":"HTTP 401: Bad credentials","active":false},{"state":"success","active":true}]}}"#,
            AgentStatus::Available,
        ),
        (
            r#"{"hosts":{"github.com":[{"state":"error","error":"HTTP 401: Bad credentials","active":true}]}}"#,
            AgentStatus::LoginRequired,
        ),
        (
            r#"{"hosts":{"github.com":[{"state":"error","error":"dial tcp: lookup api.github.com: no such host","active":true}]}}"#,
            AgentStatus::Unknown,
        ),
        (
            r#"{"hosts":{"github.com":[{"state":"timeout","active":true}]}}"#,
            AgentStatus::Unknown,
        ),
        ("not JSON", AgentStatus::Unknown),
    ] {
        assert_eq!(gh_login_of(said), login, "{said}");
    }
}

#[test]
fn the_code_and_the_page_are_found_in_what_the_github_cli_says() {
    assert_eq!(
        code_in("! First copy your one-time code: ABCD-1234").as_deref(),
        Some("ABCD-1234")
    );
    assert_eq!(code_in("! Your one-time code is not here"), None);
    assert_eq!(
        url_in("Open this URL to continue in your web browser: https://github.com/login/device").as_deref(),
        Some("https://github.com/login/device")
    );
    assert_eq!(url_in("Open http://github.com/login/device"), None);
}

#[test]
fn what_is_logged_has_no_email_address_and_what_is_told_no_colors() {
    assert_eq!(for_log("sent to <a.b@example.invalid>, ok"), "sent to <…>, ok");
    // The files of the log have how it failed, and not what a program said (4rtofl/Gasho.Daemon#637).
    for (why, kept) in [
        (
            "導入が失敗しました（終了コード 1）。\nno room for Contoso",
            "導入が失敗しました（終了コード 1）。\n…",
        ),
        (
            "https://example.invalid/x を取れませんでした：Contoso",
            "https://example.invalid/x を取れませんでした：…",
        ),
        (
            "/x/install.sh: Permission denied (os error 13)",
            "/x/install.sh: Permission denied (os error 13)",
        ),
    ] {
        assert_eq!(crate::util::shown(&logged(why)), why);
        assert_eq!(crate::util::kept(&logged(why)), kept);
    }
    assert_eq!(
        last_said("one\n\x1b[31mtwo\x1b[0m\r\n\n  three  \n"),
        "one\ntwo\n  three"
    );
    let long = (0..20).map(|i| format!("line {i}\n")).collect::<String>();
    assert_eq!(last_said(&long), "line 14\nline 15\nline 16\nline 17\nline 18\nline 19");
}

#[test]
fn a_program_beside_gasho_daemons_path_is_linked_where_it_is_found() {
    let dir = tempfile::tempdir().unwrap();
    let o = Sources {
        home: dir.path().join("home"),
        ..Sources::official()
    };
    let state = dir.path().join("state");
    let program = "gasho-test-tool-nowhere-on-path";
    assert_eq!(link(&o, &state, program), Ok(false));
    assert!(!state.exists());
    std::fs::create_dir_all(o.bin()).unwrap();
    crate::util::write_program(&o.bin().join(program), "#!/bin/sh\n");
    // Twice: a link there before (to a program since gone, say) is replaced.
    for _ in 0..2 {
        link(&o, &state, program).unwrap();
        assert!(crate::install::executable(&own_bin(&state).join(program)));
    }
}

// The command the person runs on macOS, where Git comes with Apple's tools.
#[test]
fn git_on_macos_needs_the_command_line_tools() {
    let o = Sources {
        os: "macos",
        ..Sources::official()
    };
    let needs = needs(&o, SetupToolId::Git).unwrap();
    assert_eq!(needs.command.as_deref(), Some("xcode-select --install"));
}

// The archives of the GitHub CLI for macOS are zips, which ditto unpacks.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn the_github_cli_is_unpacked_from_a_zip() {
    let dir = tempfile::tempdir().unwrap();
    let name = "gh_2.108.0_macOS_arm64";
    let bin = dir.path().join("made").join(name).join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("gh"), "the program").unwrap();
    let zip = dir.path().join("made.zip");
    let (from, to) = (bin.parent().unwrap().to_string_lossy(), zip.to_string_lossy());
    run(
        "/usr/bin/ditto",
        &["-c", "-k", "--keepParent", &from, &to],
        &Run::default(),
    )
    .await
    .unwrap();
    let to = dir.path().join("gh");
    unpack_gh(name, std::fs::read(&zip).unwrap(), dir.path(), &to)
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(to).unwrap(), "the program");
}
