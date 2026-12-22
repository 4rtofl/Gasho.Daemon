// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// setup.test.ts and node-path.test.ts: the service's files, the PATH it gets, the checks of `doctor`, and the Node.js
// the service names.
use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;

use super::*;
use crate::install::{binary_in, copy_argv, layout_in, managed_argv};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/service");

/// The service's file the TypeScript gasho-daemon 0.41.0 writes (on Linux x64).
fn fixture(name: &str) -> String {
    std::fs::read_to_string(Path::new(FIXTURES).join(name)).unwrap()
}

/// The command the TypeScript gasho-daemon 0.41.0's `service install` writes (TS_SERVICE_SCRIPT on current's package).
fn ts_argv(node: &str, layout: &Layout) -> Vec<String> {
    vec![
        "/bin/sh".into(),
        "-c".into(),
        TS_SERVICE_SCRIPT.into(),
        "gasho-daemon".into(),
        node.into(),
        ts_package_in(&layout.current).to_string_lossy().into_owned(),
        "native/linux-x64/gasho-daemon".into(),
    ]
}

#[test]
fn the_services_files_are_written_as_the_typescript_gasho_daemon_writes_them_and_each_form_is_told_apart() {
    let layout = layout_in(Path::new("/home/u/.local/share/gasho/daemon"));
    let node = "/opt/node 24/bin/node";
    let path = service_path(
        node,
        Some("/usr/bin:/home/u/.npm/_npx/x/node_modules/.bin:/opt/node 24/bin:/home/u/100%/bin"),
    );
    let ts = ts_argv(node, &layout);
    let input = ServiceInput {
        argv: &ts,
        cwd: "/home/u",
        path: &path,
        home: "/home/u",
    };
    // Byte for byte the TypeScript one's, given its command: the rest of the file is the same in either.
    assert_eq!(systemd_unit(&input), fixture("gasho-daemon.service"));
    assert_eq!(launchd_plist(&input), fixture("local.gasho.daemon.plist"));
    for text in [fixture("gasho-daemon.service"), fixture("local.gasho.daemon.plist")] {
        assert_eq!(service_form(&text, &layout), Some(ServiceForm::TsScript));
        assert_eq!(service_node(&text).as_deref(), Some(node));
    }
    // The form `gasho-daemon install` writes: read back as it was written, with the Node.js for the TypeScript one.
    let argv = managed_argv(node, &layout);
    let input = ServiceInput { argv: &argv, ..input };
    for text in [systemd_unit(&input), launchd_plist(&input)] {
        assert_eq!(service_form(&text, &layout), Some(ServiceForm::Script));
        assert_eq!(
            service_argv(&text).unwrap(),
            [argv.clone(), vec!["run".into()]].concat()
        );
        assert_eq!(service_node(&text).as_deref(), Some(node));
    }
    // The form the TypeScript `service install` wrote before 0.41.0, and another layout's.
    let cli = vec![node.to_string(), cli_in(&layout.current).to_string_lossy().into_owned()];
    let before = systemd_unit(&ServiceInput { argv: &cli, ..input });
    assert_eq!(service_form(&before, &layout), Some(ServiceForm::Cli));
    let elsewhere = layout_in(Path::new("/elsewhere"));
    assert_eq!(service_form(&systemd_unit(&input), &elsewhere), None);
    assert_eq!(service_form("nothing", &layout), None);
}

#[test]
fn the_services_script_runs_as_systemd_and_launchd_give_it_its_words() {
    // systemd gives ExecStart's words unquoted, with "$$" as "$": what service_argv reads back runs the script.
    let dir = tempfile::tempdir().unwrap();
    let layout = layout_in(dir.path());
    let version = dir.path().join("versions/1.0.0");
    let binary = binary_in(&version);
    std::fs::create_dir_all(&version).unwrap();
    std::fs::write(&binary, "#!/bin/sh\necho \"rust $*\"\n").unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::os::unix::fs::symlink("versions/1.0.0", &layout.current).unwrap();
    let argv = managed_argv("/no/node", &layout);
    let path = "/usr/bin:/bin";
    let unit = systemd_unit(&ServiceInput {
        argv: &argv,
        cwd: "/",
        path,
        home: "/h",
    });
    let words = service_argv(&unit).unwrap();
    let out = std::process::Command::new(&words[0])
        .args(&words[1..])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), "rust run\n");
}

#[test]
fn versions_are_read_from_what_the_tools_print_and_compared() {
    assert_eq!(version_of("v24.22.2"), Some([24, 22, 2]));
    assert_eq!(version_of("zellij 0.45.1"), Some([0, 45, 1]));
    assert_eq!(version_of("2.1.323 (Claude Code)"), Some([2, 1, 323]));
    assert_eq!(version_of("git version 2.43"), Some([2, 43, 0]));
    assert_eq!(version_of("no version"), None);
    assert!(at_least(&[0, 45, 1], &[0, 45]));
    assert!(!at_least(&[0, 44, 9], &[0, 45]));
    assert!(at_least(&[25, 0, 0], &[24]));
}

#[test]
fn the_service_gets_nodes_folder_first_then_the_shells_path_each_once_without_what_npx_puts_on_it() {
    assert_eq!(
        service_path("/opt/node/bin/node", Some("/usr/bin:/opt/node/bin:/home/u/.local/bin")),
        "/opt/node/bin:/usr/bin:/home/u/.local/bin"
    );
    assert_eq!(service_path("/usr/bin/node", None), "/usr/bin");
    // No Node.js found ("node", as node_of says then): the shell's PATH alone.
    assert_eq!(service_path("node", Some("/usr/bin:/bin")), "/usr/bin:/bin");
    let npx_path = [
        "/home/u/.npm/_npx/24d82d1acaca0cc6/node_modules/.bin",
        "/home/u/node_modules/.bin",
        "/home/node_modules/.bin",
        "/node_modules/.bin",
        "/opt/node/lib/node_modules/npm/node_modules/@npmcli/run-script/lib/node-gyp-bin",
        "/opt/node/bin",
        "/home/u/.local/bin",
        "/usr/bin",
    ]
    .join(":");
    assert_eq!(
        service_path("/opt/node/bin/node", Some(&npx_path)),
        "/opt/node/bin:/home/u/.local/bin:/usr/bin"
    );
}

#[test]
fn the_systemd_unit_quotes_its_command_and_escapes_percent_and_the_launchd_agent_escapes_xml() {
    let repo = "/home/u/repos/Gasho 100%";
    let argv = vec!["/opt/node 24/bin/node".to_string(), format!("{repo}/x")];
    let input = ServiceInput {
        argv: &argv,
        cwd: repo,
        path: "/opt/node 24/bin:/usr/bin",
        home: "/home/u",
    };
    let unit = systemd_unit(&input);
    assert!(unit.contains("\nWorkingDirectory=/home/u/repos/Gasho 100%%\n"));
    assert!(unit.contains("\nExecStart=\"/opt/node 24/bin/node\" \"/home/u/repos/Gasho 100%%/x\" run\n"));
    assert!(unit.contains("\nEnvironment=\"PATH=/opt/node 24/bin:/usr/bin\"\n"));
    let mac = "/Users/u/Gasho & <co>'s";
    let argv = vec!["/opt/node 24/bin/node".to_string(), format!("{mac}/x")];
    let plist = launchd_plist(&ServiceInput {
        argv: &argv,
        cwd: mac,
        path: "/usr/bin",
        home: "/Users/u",
    });
    assert!(plist.contains("<string>/Users/u/Gasho &amp; &lt;co&gt;'s/x</string>"));
    assert!(!plist.contains("& <co>"));
    assert!(plist.contains("<string>/Users/u/Library/Logs/gasho-daemon.log</string>"));
}

#[test]
fn the_checks_are_listed_with_their_marks_the_names_lined_up_and_a_summary() {
    let text = format_checks(
        &[
            check(Level::Ok, "Node.js", "24.22.2", None),
            check(
                Level::Warn,
                "GitHub CLI",
                "ログインしていません",
                Some("gh auth login".into()),
            ),
            check(Level::Fail, "登録", "ありません", Some("register".into())),
        ],
        "0.9.0",
    );
    let lines: Vec<&str> = text.split('\n').collect();
    assert_eq!(lines[0], "gasho-daemon 0.9.0 のセットアップの確認");
    assert_eq!(lines[2], "✓ Node.js     24.22.2");
    assert_eq!(lines[3], "! GitHub CLI  ログインしていません");
    assert_eq!(lines[4], "    → gh auth login");
    assert_eq!(lines[5], "✗ 登録        ありません");
    assert!(text.contains("✗ が 1 件あります"));
}

#[test]
fn doctor_takes_the_relays_hooks_for_installed_and_asks_for_them_again_in_place_of_http_ones() {
    let file = Path::new("/h/.claude/settings.json");
    let dir = tempfile::tempdir().unwrap();
    let program = &dir.path().join("gasho-daemon");
    std::fs::write(program, "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let of = |hooks: serde_json::Value| {
        let c = hooks_check(&serde_json::json!({ "hooks": hooks }).to_string(), file, 7741, program);
        (c.level, c.detail)
    };
    let all = crate::hooks::hooks_config(program, 7741);
    assert_eq!(
        of(all.clone()),
        (Level::Ok, "/h/.claude/settings.json に入っています".into())
    );
    let mut without = all.clone();
    without.as_object_mut().unwrap().remove("PermissionRequest");
    assert_eq!(of(without), (Level::Warn, "PermissionRequest が入っていません".into()));
    let http = serde_json::json!({ "Stop": [{ "hooks": [{ "type": "http", "url": "http://127.0.0.1:7741/hooks" }] }] });
    assert_eq!(of(http), (Level::Warn, "古い形（HTTP）です".into()));
    // Another daemon's port.
    assert_eq!(
        of(crate::hooks::hooks_config(program, 7811)),
        (Level::Warn, "入っていません".into())
    );
}

// 4rtofl/Gasho.Epic#1425
#[test]
fn doctor_takes_gasho_daemon_for_running_by_its_hook_socket_and_tells_what_keeps_the_hooks_from_arriving() {
    let socket = Path::new("/state/hooks-7741.sock");
    let of = |answers: bool, status: Option<serde_json::Value>| -> Vec<(Level, String)> {
        daemon_checks("gasho-daemon", 7741, socket, answers, status.as_ref())
            .into_iter()
            .map(|c| (c.level, c.detail))
            .collect()
    };
    let runs = (Level::Ok, "動いています（/state/hooks-7741.sock）".to_string());
    let well = serde_json::json!({ "ok": true, "hookSocketError": null, "hookPortError": null });
    assert_eq!(of(true, Some(well)), std::slice::from_ref(&runs));
    // Another program has the port: the hooks arrive, and only the sessions an older version started lose something.
    let taken = serde_json::json!({ "ok": true, "hookPortError": "Address already in use" });
    assert_eq!(
        of(true, Some(taken)),
        [
            runs,
            (
                Level::Warn,
                "127.0.0.1:7741 が使えません（Address already in use）".into()
            )
        ]
    );
    // It runs, without its hook socket.
    let without = serde_json::json!({ "ok": true, "hookSocketError": "the path is too long" });
    assert_eq!(
        of(false, Some(without)),
        [(
            Level::Warn,
            "動いていますが、hook を受けられません（/state/hooks-7741.sock: the path is too long）".into()
        )]
    );
    assert_eq!(of(false, None), [(Level::Warn, "動いていません".into())]);
}

#[test]
fn doctor_fails_the_relays_hooks_whose_program_is_gone_and_warns_of_one_other_than_this() {
    let file = Path::new("/h/.claude/settings.json");
    let dir = tempfile::tempdir().unwrap();
    let make = |name: &str, mode: u32| {
        let p = dir.path().join(name);
        std::fs::write(&p, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(mode)).unwrap();
        p
    };
    let current = make("current-gasho-daemon", 0o755);
    let built = make("it's built", 0o755);
    let not_runnable = make("not-runnable", 0o644);
    let of = |hooks_program: &Path| {
        let hooks = crate::hooks::hooks_config(hooks_program, 7741);
        let c = hooks_check(&serde_json::json!({ "hooks": hooks }).to_string(), file, 7741, &current);
        (c.level, c.detail)
    };
    // Built from a clone, then removed (cargo clean) or moved: every hook would fail.
    let gone = dir.path().join("target/release/gasho-daemon");
    assert_eq!(
        of(&gone),
        (
            Level::Fail,
            format!("動かすプログラムがありません（{}）", gone.display())
        )
    );
    assert_eq!(
        of(&not_runnable),
        (
            Level::Fail,
            format!("動かすプログラムがありません（{}）", not_runnable.display())
        )
    );
    assert_eq!(
        of(Path::new("")),
        (Level::Fail, "動かすプログラムがありません（（空））".into())
    );
    // There and runnable, but not the gasho-daemon hooks install would write now.
    assert_eq!(
        of(&built),
        (
            Level::Warn,
            format!(
                "{} を動かします（今の gasho-daemon は {}）",
                built.display(),
                current.display()
            )
        )
    );
    assert_eq!(of(&current).0, Level::Ok);
}

#[test]
fn claude_in_chrome_the_native_messaging_host_is_looked_for_in_each_browsers_folder_and_the_program_it_names_must_run()
{
    let dir = tempfile::tempdir().unwrap();
    let chrome = dir.path().join("chrome");
    let edge = dir.path().join("edge");
    let dirs = vec![("Chrome", chrome.clone()), ("Edge", edge.clone())];
    let none = chrome_host_check(&dirs);
    assert_eq!(none.level, Level::Ok);
    assert!(none.detail.contains("このマシンの Chrome にはつながりません"));

    std::fs::create_dir_all(&edge).unwrap();
    let gone = dir.path().join("gone.sh");
    std::fs::write(edge.join(CHROME_HOST), serde_json::json!({ "path": gone }).to_string()).unwrap();
    let broken = chrome_host_check(&dirs);
    assert_eq!(broken.level, Level::Warn);
    assert!(
        broken
            .detail
            .contains("Edge の native messaging host が起動するプログラムがありません")
    );

    let program = dir.path().join("host.sh");
    std::fs::write(&program, "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::create_dir_all(&chrome).unwrap();
    std::fs::write(
        chrome.join(CHROME_HOST),
        serde_json::json!({ "path": program }).to_string(),
    )
    .unwrap();
    let ok = chrome_host_check(&dirs);
    assert_eq!(ok.level, Level::Ok);
    assert!(ok.detail.starts_with("Chrome の native messaging host があります"));
}

// setup.test.ts:349
#[test]
fn the_browsers_folders_of_native_messaging_hosts_are_those_of_macos_and_linux() {
    let home = Path::new("/h");
    assert_eq!(
        native_host_dirs_on(home, "macos")[0],
        (
            "Chrome",
            PathBuf::from("/h/Library/Application Support/Google/Chrome/NativeMessagingHosts")
        )
    );
    assert_eq!(
        native_host_dirs_on(home, "linux")[0],
        ("Chrome", PathBuf::from("/h/.config/google-chrome/NativeMessagingHosts"))
    );
    assert_eq!(native_host_dirs_on(home, "windows"), []);
    // This machine's are those of its system.
    assert_eq!(native_host_dirs(home), native_host_dirs_on(home, std::env::consts::OS));
}

#[test]
fn homebrews_folder_for_a_version_of_node_is_recognized_and_the_service_names_a_link_that_stays() {
    assert_eq!(
        cellar_node("/opt/homebrew/Cellar/node/26.13.0_1/bin/node"),
        Some(("/opt/homebrew".into(), "node".into()))
    );
    assert_eq!(
        cellar_node("/usr/local/Cellar/node@24/24.22.2/bin/node"),
        Some(("/usr/local".into(), "node@24".into()))
    );
    for other in [
        "/opt/homebrew/bin/node",
        "/opt/homebrew/opt/node/bin/node",
        "/home/u/.local/opt/node-v24.22.2-linux-x64/bin/node",
        "/home/u/.nvm/versions/node/v24.22.2/bin/node",
    ] {
        assert_eq!(cellar_node(other), None);
    }
    let cellar = "/opt/homebrew/Cellar/node/26.13.0_1/bin/node";
    let links = |map: HashMap<&'static str, &'static str>| {
        move |f: &str| {
            if f == cellar {
                Some(cellar.to_string())
            } else {
                map.get(f).map(|s| s.to_string())
            }
        }
    };
    let opt = links(HashMap::from([("/opt/homebrew/opt/node/bin/node", cellar)]));
    assert_eq!(stable_node(cellar, &opt), "/opt/homebrew/opt/node/bin/node");
    let bin = links(HashMap::from([("/opt/homebrew/bin/node", cellar)]));
    assert_eq!(stable_node(cellar, &bin), "/opt/homebrew/bin/node");
    // bin/node is another formula's (node@24 linked), opt/node is gone: the Cellar path stays.
    let other = links(HashMap::from([(
        "/opt/homebrew/bin/node",
        "/opt/homebrew/Cellar/node@24/24.22.2/bin/node",
    )]));
    assert_eq!(stable_node(cellar, &other), cellar);
    let never = |_: &str| -> Option<String> { panic!("not looked up") };
    for node in ["/home/u/.local/opt/node-v24.22.2-linux-x64/bin/node", "/usr/bin/node"] {
        assert_eq!(stable_node(node, &never), node);
    }
}

// node-path.test.ts:42
#[test]
fn a_keg_only_node_24_not_linked_in_bin_gets_its_link_in_opt() {
    // A Homebrew prefix: Cellar/node@24/<version>/bin/node, and opt/node@24 linked to it; no bin/node.
    let tmp = tempfile::Builder::new().prefix("gasho-brew-").tempdir().unwrap();
    let prefix = std::fs::canonicalize(tmp.path()).unwrap();
    let keg = prefix.join("Cellar/node@24/24.22.2");
    std::fs::create_dir_all(keg.join("bin")).unwrap();
    std::fs::write(keg.join("bin/node"), "").unwrap();
    std::fs::create_dir(prefix.join("opt")).unwrap();
    std::os::unix::fs::symlink("../Cellar/node@24/24.22.2", prefix.join("opt/node@24")).unwrap();
    let node = realpath(&keg.join("bin/node").to_string_lossy()).unwrap();
    assert_eq!(
        stable_node(&node, &realpath),
        prefix.join("opt/node@24/bin/node").to_string_lossy()
    );
}

#[test]
fn the_nodejs_of_a_services_file_is_read_back_and_doctor_warns_about_homebrews_folder_for_one_version() {
    let argv = vec!["/opt/n%de \"x\"/bin/node".to_string(), "/h/cli.js".into()];
    let input = ServiceInput {
        argv: &argv,
        cwd: "/h",
        path: "/usr/bin",
        home: "/h",
    };
    assert_eq!(
        service_node(&systemd_unit(&input)).as_deref(),
        Some("/opt/n%de \"x\"/bin/node")
    );
    let argv = vec!["/a&b/<n>/node".to_string(), "/h/cli.js".into()];
    assert_eq!(
        service_node(&launchd_plist(&ServiceInput { argv: &argv, ..input })).as_deref(),
        Some("/a&b/<n>/node")
    );
    assert_eq!(
        service_node("ExecStart=/usr/bin/node /h/cli.js run\n").as_deref(),
        Some("/usr/bin/node")
    );
    assert_eq!(service_node("nothing here"), None);

    let unit = |node: &str| {
        let argv = vec![node.to_string(), "/h/cli.js".into()];
        launchd_plist(&ServiceInput {
            argv: &argv,
            cwd: "/h",
            path: "/usr/bin",
            home: "/h",
        })
    };
    let cellar = "/opt/homebrew/Cellar/node/26.13.0_1/bin/node";
    let warn = service_node_check(&unit(cellar), "npx gasho-daemon", &|_| {
        "/opt/homebrew/opt/node/bin/node".into()
    })
    .unwrap();
    assert_eq!(warn.level, Level::Warn);
    assert!(warn.detail.contains("26.13.0_1"));
    assert!(
        warn.hint
            .as_deref()
            .unwrap()
            .contains("/opt/homebrew/opt/node/bin/node")
    );
    let same = service_node_check(&unit(cellar), "npx gasho-daemon", &|n| n.into()).unwrap();
    assert!(same.hint.unwrap().contains("版が変わっても変わらないパス"));
    let ok = service_node_check(&unit("/opt/homebrew/opt/node/bin/node"), "x", &|n| n.into()).unwrap();
    assert_eq!(ok.level, Level::Ok);
    assert_eq!(service_node_check("", "x", &|n| n.into()), None);
}

#[test]
fn on_macos_launchd_starts_the_copy_itself_and_the_agent_of_the_form_before_is_rewritten_to_it_only_as_written() {
    let layout = layout_in(Path::new("/Users/u/.local/share/gasho/daemon"));
    let node = "/opt/homebrew/opt/node/bin/node";
    let path = service_path(node, Some("/usr/bin:/bin"));
    let plist = |argv: &[String]| {
        launchd_plist(&ServiceInput {
            argv,
            cwd: "/Users/u",
            path: &path,
            home: "/Users/u",
        })
    };
    // The program launchd starts (launchctl print's program) is the copy, at the path that stays across versions:
    // macOS keeps what the user allowed by that path.
    let copy = plist(&copy_argv(&layout));
    assert_eq!(service_form(&copy, &layout), Some(ServiceForm::Copy));
    assert_eq!(
        service_argv(&copy).unwrap(),
        ["/Users/u/.local/share/gasho/daemon/gasho-daemon", "run"]
    );
    // It names no Node.js: the TypeScript one runs on the first node on the service's PATH, Node.js's folder first.
    assert_eq!(service_node(&copy), None);
    assert!(path.starts_with("/opt/homebrew/opt/node/bin:"), "{path}");

    // The agent of the form before (SERVICE_SCRIPT on current), as `service install` wrote it: the same file but for
    // what launchd starts.
    let before = plist(&managed_argv(node, &layout));
    assert_eq!(copy_plist_of(&before, &layout).as_deref(), Some(copy.as_str()));
    // The copy's already, a systemd unit, one changed by hand, another layout's: left as they are.
    assert_eq!(copy_plist_of(&copy, &layout), None);
    let unit = systemd_unit(&ServiceInput {
        argv: &managed_argv(node, &layout),
        cwd: "/Users/u",
        path: &path,
        home: "/Users/u",
    });
    assert_eq!(copy_plist_of(&unit, &layout), None);
    let by_hand = before.replace("<integer>5</integer>", "<integer>10</integer>");
    assert_ne!(by_hand, before);
    assert_eq!(copy_plist_of(&by_hand, &layout), None);
    assert_eq!(copy_plist_of(&before, &layout_in(Path::new("/elsewhere"))), None);
}

#[test]
fn launchd_replaces_the_agent_as_the_typescript_one_does() {
    let steps = launchd_replace_commands("local.gasho.daemon", "/h/a.plist", 501);
    assert_eq!(
        steps[0].argv,
        vec!["launchctl", "bootout", "gui/501/local.gasho.daemon"]
    );
    assert!(steps[0].may_fail && steps[1].may_fail && !steps[2].may_fail);
    assert_eq!(
        steps[1].argv[2],
        r#"i=0; while launchctl print "$1" >/dev/null 2>&1; do i=$((i+1)); [ "$i" -ge 50 ] && exit 0; sleep 0.2; done"#
    );
    assert_eq!(
        steps[2].argv,
        vec![
            "/bin/sh",
            "-c",
            r#"n=0; until launchctl bootstrap "$1" "$2" 2>/dev/null; do n=$((n+1)); sleep 1; if [ "$n" -ge 5 ]; then exec launchctl bootstrap "$1" "$2"; fi; done"#,
            "sh",
            "gui/501",
            "/h/a.plist"
        ]
    );
}

#[test]
fn service_install_writes_the_unit_where_systemd_or_launchd_reads_it_and_restarts_the_daemon_with_it() {
    let unit = |home: &str, xdg: Option<&str>| service_file_on(Path::new(home), "linux", xdg);
    assert_eq!(
        unit("/home/u", None),
        Some(PathBuf::from("/home/u/.config/systemd/user/gasho-daemon.service"))
    );
    assert_eq!(unit("/home/u", Some("")), unit("/home/u", None));
    assert_eq!(
        unit("/home/u", Some("/cfg")),
        Some(PathBuf::from("/cfg/systemd/user/gasho-daemon.service"))
    );
    assert_eq!(
        service_file_on(Path::new("/Users/u"), "macos", Some("/cfg")),
        Some(PathBuf::from("/Users/u/Library/LaunchAgents/local.gasho.daemon.plist"))
    );
    assert_eq!(service_file_on(Path::new("C:/u"), "windows", None), None);
    let argv = |steps: Vec<ServiceStep>| steps.into_iter().map(|s| s.argv.join(" ")).collect::<Vec<_>>();
    assert_eq!(
        argv(activate_commands_on("linux", "/x", 1000)),
        [
            "systemctl --user daemon-reload",
            "systemctl --user enable gasho-daemon",
            "systemctl --user restart gasho-daemon"
        ]
    );
    assert!(activate_commands_on("linux", "/x", 1000).iter().all(|s| !s.may_fail));
    // launchd: bootout, wait until the agent is gone, bootstrap (tried again on failure); run below.
    let plist = "/Users/u/Library/LaunchAgents/local.gasho.daemon.plist";
    assert_eq!(
        activate_commands_on("macos", plist, 501),
        launchd_replace_commands(LAUNCHD_LABEL, plist, 501)
    );
}

// launchd.test.ts: the commands that replace the agent, run against a fake launchctl that behaves as the one in
// 4rtofl/Gasho.Legacy#87: bootout returns while the old agent is still registered, and bootstrap fails with 5
// (Input/output error) until launchd has let it go. This machine's launchd and systemd are not touched.

const FAKE_LAUNCHCTL: &str = r#"#!/bin/sh
dir=$(dirname "$0")
echo "$*" >> "$dir/calls"
left=$(cat "$dir/left" 2>/dev/null || echo 0)
fails=$(cat "$dir/fails" 2>/dev/null || echo 0)
case "$1" in
  bootout) exit 0 ;;
  print)
    if [ "$left" -gt 0 ]; then echo $((left - 1)) > "$dir/left"; exit 0; fi
    echo "Could not find service" >&2; exit 113 ;;
  bootstrap)
    if [ "$left" -gt 0 ] || [ "$fails" -gt 0 ]; then
      [ "$fails" -gt 0 ] && echo $((fails - 1)) > "$dir/fails"
      echo "Bootstrap failed: 5: Input/output error" >&2; exit 5
    fi
    exit 0 ;;
esac
"#;

/// A sleep that only notes how long it was asked to wait.
const FAKE_SLEEP: &str = "#!/bin/sh\necho \"$*\" >> \"$(dirname \"$0\")/slept\"\n";

const PLIST: &str = "/Users/u/Library/LaunchAgents/local.gasho.daemon.plist";
const BOOTSTRAP: &str = "bootstrap gui/501 /Users/u/Library/LaunchAgents/local.gasho.daemon.plist";
const PRINT: &str = "print gui/501/local.gasho.daemon";

struct Replaced {
    calls: Vec<String>,
    slept: Vec<String>,
    error: Option<String>,
}

/// Runs the commands as `gasho-daemon install` does on macOS (installer::activate), with the fakes first on PATH.
/// `left`: how many more `launchctl print` find the old agent; `fails`: how many bootstraps fail anyway.
fn replace_agent(left: u32, fails: u32) -> Replaced {
    let dir = tempfile::tempdir().unwrap();
    for (name, text) in [("launchctl", FAKE_LAUNCHCTL), ("sleep", FAKE_SLEEP)] {
        let file = dir.path().join(name);
        std::fs::write(&file, text).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::write(dir.path().join("left"), left.to_string()).unwrap();
    std::fs::write(dir.path().join("fails"), fails.to_string()).unwrap();
    let path = format!("{}:{}", dir.path().display(), std::env::var("PATH").unwrap_or_default());
    let error = crate::installer::run_steps(
        &activate_commands_on("macos", PLIST, 501),
        Some(std::ffi::OsStr::new(&path)),
    )
    .err();
    let lines = |name: &str| {
        std::fs::read_to_string(dir.path().join(name))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    };
    Replaced {
        calls: lines("calls"),
        slept: lines("slept"),
        error,
    }
}

#[test]
fn bootstrap_waits_until_launchd_has_let_the_old_agent_go_after_bootout() {
    let r = replace_agent(3, 0);
    assert_eq!(r.error, None);
    assert_eq!(
        r.calls,
        [
            "bootout gui/501/local.gasho.daemon",
            PRINT,
            PRINT,
            PRINT,
            PRINT,
            BOOTSTRAP
        ]
    );
    assert_eq!(r.slept, ["0.2", "0.2", "0.2"]);
}

#[test]
fn an_agent_that_was_not_loaded_is_bootstrapped_at_once() {
    let r = replace_agent(0, 0);
    assert_eq!(r.error, None);
    assert_eq!(r.calls, ["bootout gui/501/local.gasho.daemon", PRINT, BOOTSTRAP]);
    assert!(r.slept.is_empty());
}

#[test]
fn a_bootstrap_that_fails_anyway_is_tried_again_a_second_later() {
    let r = replace_agent(0, 2);
    assert_eq!(r.error, None);
    assert_eq!(r.calls[2..], [BOOTSTRAP, BOOTSTRAP, BOOTSTRAP]);
    assert_eq!(r.slept, ["1", "1"]);
}

#[test]
fn bootstrap_gives_up_after_its_tries_with_launchctls_error_of_the_last_one() {
    let r = replace_agent(0, 100);
    assert_eq!(
        r.calls.iter().filter(|c| *c == BOOTSTRAP).count(),
        LAUNCHD_BOOTSTRAP_RETRIES as usize + 1
    );
    // The last try is not quiet: launchctl's error goes to stderr as it is, and the step fails with its status.
    let error = r.error.unwrap();
    assert!(error.contains("exit status: 5"), "{error}");
}

#[test]
fn doctor_tells_what_of_the_state_folder_others_can_read_and_how_to_narrow_it() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::write(dir.path().join("accounts.json"), "{}").unwrap();
    std::fs::set_permissions(dir.path().join("accounts.json"), std::fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(modes_check(dir.path()).level, Level::Ok);
    std::fs::set_permissions(dir.path().join("accounts.json"), std::fs::Permissions::from_mode(0o644)).unwrap();
    let c = modes_check(dir.path());
    assert_eq!(c.level, Level::Warn);
    assert!(c.detail.contains("accounts.json（644）"), "{}", c.detail);
    let hint = c.hint.unwrap();
    assert!(
        hint.contains(&format!("chmod 600 '{}'", dir.path().join("accounts.json").display())),
        "{hint}"
    );
}
