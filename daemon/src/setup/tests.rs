// setup.test.ts and node-path.test.ts: the service's files, the PATH it gets, the checks of `doctor`, and the Node.js
// the service names.
use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;

use super::*;
use crate::install::{binary_in, layout_in, managed_argv};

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
