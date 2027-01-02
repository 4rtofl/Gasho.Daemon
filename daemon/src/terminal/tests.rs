// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// terminal.test.ts (4rtofl/Gasho.Legacy 91a86d8): real pseudo-terminals and real host processes (gasho-terminal-host,
// where it is built beside this test), with a shell in place of Claude Code. No claude, no zellij, no systemd (a fake
// systemd-run at most).
use std::os::unix::fs::PermissionsExt;
use std::time::Instant;

use super::*;
use crate::managed::{is_alive, own_clean_env, signal};
use crate::util::{kept, shown};

/// gasho-terminal-host as cargo builds it, beside this test's folder (target/<profile>/deps/..).
fn built_host() -> Option<PathBuf> {
    let host = std::env::current_exe()
        .ok()?
        .parent()?
        .parent()?
        .join("gasho-terminal-host");
    if host.exists() {
        Some(host)
    } else {
        eprintln!("skipped: gasho-terminal-host is not built here (cargo build -p gasho-terminal-host)");
        None
    }
}

async fn until<T, F: Future<Output = Option<T>>>(what: &str, mut f: impl FnMut() -> F) -> T {
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end {
        if let Some(v) = f().await {
            return v;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for {what}");
}

fn shell(name: &str, script: &str) -> TerminalStart {
    TerminalStart {
        name: name.into(),
        cwd: std::env::temp_dir().to_string_lossy().into_owned(),
        file: "/bin/sh".into(),
        args: vec!["-c".into(), script.into()],
        env: own_clean_env(),
    }
}

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

/// Ends, when it is dropped, every terminal host whose socket is in its folder or below (4rtofl/Gasho.Epic#925): a test
/// that fails part-way leaves no host running, nor its program. A host is a session of its own (setsid), to outlive the
/// daemon, and nothing ends it once the test's folder is gone. Put right after the folder, so that it runs before the
/// folder is removed.
struct KillHosts(PathBuf);

impl Drop for KillHosts {
    fn drop(&mut self) {
        kill_hosts_in(&self.0);
    }
}

fn kill_hosts_in(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let path = e.path();
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            kill_hosts_in(&path);
        } else if path.extension().is_some_and(|x| x == "sock") {
            kill_host(&path);
        }
    }
}

/// `{"op":"kill"}`, as `kill_terminal` sends it but without a runtime, and a moment for the answer. A socket nobody
/// listens on (its host has ended) is passed over.
fn kill_host(socket: &Path) {
    use std::io::{Read, Write};
    let Ok(mut c) = std::os::unix::net::UnixStream::connect(socket) else {
        return;
    };
    let _ = c.set_write_timeout(Some(Duration::from_secs(2)));
    let _ = c.set_read_timeout(Some(Duration::from_secs(2)));
    if c.write_all(b"{\"op\":\"kill\"}\n").is_ok() {
        let _ = c.read_to_end(&mut Vec::new());
    }
}

/// The parent of a process (by ps: macOS has no /proc).
fn parent_of(pid: i64) -> i64 {
    let out = std::process::Command::new("ps")
        .args(["-o", "ppid=", "-p", &pid.to_string()])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().parse().unwrap()
}

/// Whether a process has ended. A host this test started is its child, which kill(2) finds until it is reaped (a
/// zombie): it is reaped here.
fn ended(pid: i64) -> bool {
    if let Ok(p) = libc::pid_t::try_from(pid) {
        let mut status = 0;
        // SAFETY: waitpid(2) with WNOHANG only reaps the process if it is a child of this one that has ended.
        unsafe { libc::waitpid(p, &mut status, libc::WNOHANG) };
    }
    !is_alive(pid)
}

#[test]
fn a_terminal_runs_its_program_shows_its_screen_with_dim_text_told_apart_and_takes_keys_and_pastes() {
    let Some(host) = built_host() else { return };
    rt().block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let _hosts = KillHosts(dir.path().into());
        let t = Terminals::new(dir.path(), own_clean_env(), host, false);
        // Bracketed paste and the application cursor keys on, a dim word and a wide one, then everything typed comes
        // back through cat -v (the terminal echoes it too) with escape characters shown as ^[.
        let script = "printf '\\033[?2004h\\033[?1h\\033[2mdim\\033[22m ok 日本語\\n'; exec cat -v";
        let pid = t.start_terminal(shell("gasho-sh-0001", script)).await.unwrap();
        assert!(is_alive(pid));
        let first = until("the first line", || async {
            let s = t.screen_of("gasho-sh-0001").await.ok()?;
            s.plain.starts_with("dim ok 日本語").then_some(s)
        })
        .await;
        assert_eq!(first.typed.split('\n').next().unwrap().trim_end(), " ok 日本語");
        assert_eq!(first.plain.split('\n').count(), 50);

        t.keys_to("gasho-sh-0001", &["a", "b", "Enter", "Up", "Enter"])
            .await
            .unwrap();
        t.paste_to("gasho-sh-0001", "hi\x1b").await.unwrap();
        t.keys_to("gasho-sh-0001", &["Enter"]).await.unwrap();
        let lines = until("what was typed", || async {
            let s = t.screen_of("gasho-sh-0001").await.ok()?;
            let l: Vec<String> = s.plain.split('\n').map(|x| x.trim_end().to_string()).collect();
            (l.iter().filter(|x| *x == "^[[200~hi^[[201~").count() == 2).then_some(l)
        })
        .await;
        assert_eq!(lines.iter().filter(|x| *x == "ab").count(), 2);
        assert_eq!(lines.iter().filter(|x| *x == "^[OA").count(), 2);
        let refused = t.keys_to("gasho-sh-0001", &["a", "F13"]).await.unwrap_err();
        assert!(refused.contains("unknown key"), "{refused}");

        t.kill_terminal("gasho-sh-0001").await;
        until("the program to end", || async { (!is_alive(pid)).then_some(()) }).await;
    });
}

#[test]
fn a_test_that_fails_part_way_leaves_neither_the_host_nor_its_program_running() {
    let Some(host) = built_host() else { return };
    let started = std::sync::Mutex::new(None);
    // The test that fails (its panic is printed, and caught).
    let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let dir = tempfile::tempdir().unwrap();
        let _hosts = KillHosts(dir.path().into());
        rt().block_on(async {
            let t = Terminals::new(dir.path(), own_clean_env(), host, false);
            let pid = t.start_terminal(shell("gasho-fail-0010", "exec cat")).await.unwrap();
            *started.lock().unwrap() = Some((pid, parent_of(pid)));
            panic!("a test that fails before it ends its terminal");
        });
    }));
    assert!(failed.is_err());
    let (pid, host_pid) = started.into_inner().unwrap().unwrap();
    assert!(host_pid > 1, "{host_pid}");
    let end = Instant::now() + Duration::from_secs(5);
    while !(ended(pid) && ended(host_pid)) {
        assert!(
            Instant::now() < end,
            "still running after 5 s: the program {pid} ({}), the host {host_pid} ({})",
            is_alive(pid),
            is_alive(host_pid)
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_terminal_outlives_the_daemon_that_started_it_a_new_one_finds_it_and_closing_it_ends_its_program() {
    let Some(host) = built_host() else { return };
    let dir = tempfile::tempdir().unwrap();
    // Not when the first runtime ends: the host outlives it, as it outlives gasho-daemon.
    let _hosts = KillHosts(dir.path().into());
    // One runtime starts the terminal and ends, as gasho-daemon does when it is restarted.
    let pid = rt().block_on(async {
        let t = Terminals::new(dir.path(), own_clean_env(), host.clone(), false);
        let mut o = shell("gasho-left-0002", "echo still here; exec cat");
        o.cwd = "/".into();
        t.start_terminal(o).await.unwrap()
    });
    assert!(is_alive(pid));
    rt().block_on(async {
        let t = Terminals::new(dir.path(), own_clean_env(), host, false);
        let live = t.live().await;
        let hello = live.get("gasho-left-0002").unwrap();
        assert_eq!(hello.pid, pid);
        assert_eq!(hello.cwd, "/");
        assert_eq!(hello.exited, None);
        until("its screen", || async {
            t.screen_of("gasho-left-0002")
                .await
                .ok()
                .filter(|s| s.plain.starts_with("still here"))
        })
        .await;
        t.kill_terminal("gasho-left-0002").await;
        until("the program to end", || async { (!is_alive(pid)).then_some(()) }).await;
        until("the terminal to go", || async {
            t.live().await.is_empty().then_some(())
        })
        .await;
        let left: Vec<String> = std::fs::read_dir(&t.dir)
            .unwrap()
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .filter(|f| !f.ends_with(".log"))
            .collect();
        assert!(left.is_empty(), "{left:?}");
    });
}

#[test]
fn the_last_screen_of_a_program_that_exited_stays_readable_and_nothing_more_is_typed_into_it() {
    let Some(host) = built_host() else { return };
    rt().block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let _hosts = KillHosts(dir.path().into());
        let t = Terminals::new(dir.path(), own_clean_env(), host, false);
        t.start_terminal(shell("gasho-done-0003", "echo did not start"))
            .await
            .unwrap();
        let hello = until("the end", || async {
            t.hello("gasho-done-0003").await.ok().filter(|h| h.exited.is_some())
        })
        .await;
        assert_eq!(hello.exited, Some(json!({ "code": 0 })));
        assert!(
            t.screen_of("gasho-done-0003")
                .await
                .unwrap()
                .plain
                .starts_with("did not start")
        );
        assert!(
            t.keys_to("gasho-done-0003", &["Enter"])
                .await
                .unwrap_err()
                .contains("the program has exited")
        );
        assert!(
            t.paste_to("gasho-done-0003", "x")
                .await
                .unwrap_err()
                .contains("the program has exited")
        );
        t.kill_terminal("gasho-done-0003").await;
    });
}

/// A systemd-run like systemd 254 and later: it writes its arguments to $LOG, then runs its command (after "--") as
/// `--scope` does, with each "$$" made a "$" unless it is given --expand-environment=no. With $OLD set, it is like an
/// older one: it knows no --expand-environment, and expands nothing. With $FAIL set, it fails like one that finds no
/// user manager. With $REFUSE set, it runs the check but refuses to make a terminal's scope.
const FAKE_SYSTEMD_RUN: &str = r#"#!/bin/sh
echo "systemd-run $*" >> "$LOG"
[ -n "$FAIL" ] && exit 1
given=
for a; do
  [ "$a" = --expand-environment=no ] && given=1
  case "$a" in --unit=*) [ -n "$REFUSE" ] && { echo "Failed to start transient scope unit: Unit ${a#--unit=}.scope already exists." >&2; exit 1; };; esac
done
[ -n "$given" ] && [ -n "$OLD" ] && exit 1
while [ $# -gt 0 ] && [ "$1" != "--" ]; do shift; done
shift
if [ -z "$given" ] && [ -z "$OLD" ]; then
  i=0
  for a; do
    [ $i = 0 ] && set --
    i=$((i + 1))
    set -- "$@" "$(printf '%s' "$a" | sed 's/\$\$/$/g')"
  done
fi
exec "$@"
"#;

fn fake_systemd_run(dir: &Path) -> (PathBuf, PathBuf) {
    let bin = dir.join("bin");
    std::fs::create_dir(&bin).unwrap();
    let file = bin.join("systemd-run");
    crate::util::write_program(&file, FAKE_SYSTEMD_RUN);
    (bin, dir.join("systemd-run.log"))
}

fn env_with(bin: &Path, log: &Path, more: &[(&str, &str)]) -> IndexMap<String, String> {
    let mut env = own_clean_env();
    env.insert(
        "PATH".into(),
        format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default()),
    );
    env.insert("LOG".into(), log.to_string_lossy().into_owned());
    for (k, v) in more {
        env.insert(k.to_string(), v.to_string());
    }
    env
}

fn calls(log: &Path) -> Vec<String> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .trim()
        .split('\n')
        .map(String::from)
        .collect()
}

#[test]
fn a_terminal_that_cannot_start_says_why_and_leaves_nothing_behind() {
    let Some(host) = built_host() else { return };
    rt().block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let _hosts = KillHosts(dir.path().into());
        let (bin, log) = fake_systemd_run(dir.path());
        let state = dir.path().join("state");
        let t = Terminals::new(&state, env_with(&bin, &log, &[("REFUSE", "1")]), host, true);
        let started = Instant::now();
        let e = t.start_terminal(shell("gasho-bad-0004", "exec cat")).await.unwrap_err();
        assert!(
            regex::Regex::new(r"did not start \(it exited \(code 1\)\):\nFailed to start transient scope unit")
                .unwrap()
                .is_match(&e),
            "{e}"
        );
        // It gives up as soon as the host is gone, not after the whole wait.
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(std::fs::read_dir(&t.dir).unwrap().count(), 0);
    });
}

// 4rtofl/Gasho.Epic#1366: the clean-up after such a start ended the terminal that ran, once its host answered again.
#[test]
fn a_start_refused_for_the_scope_of_a_terminal_that_runs_leaves_that_terminal_its_socket_its_settings_and_its_log() {
    let Some(host) = built_host() else { return };
    rt().block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let _hosts = KillHosts(dir.path().into());
        let (bin, log) = fake_systemd_run(dir.path());
        let state = dir.path().join("state");
        let t = Terminals::new(&state, env_with(&bin, &log, &[]), host.clone(), true);
        let pid = t.start_terminal(shell("gasho-two-0011", "exec cat")).await.unwrap();
        let files =
            || ["json", "log"].map(|ext| std::fs::read_to_string(t.dir.join(format!("gasho-two-0011.{ext}"))).unwrap());
        let before = files();

        // Its host does not answer meanwhile (stopped, it reads what it was sent once it goes on).
        let host_pid = parent_of(pid);
        signal(host_pid, libc::SIGSTOP);
        tokio::time::sleep(Duration::from_millis(100)).await;
        let again = Terminals::new(&state, env_with(&bin, &log, &[("REFUSE", "1")]), host, true);
        let started = again.start_terminal(shell("gasho-two-0011", "echo another")).await;
        signal(host_pid, libc::SIGCONT);
        assert!(started.is_err(), "{started:?}");
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(t.hello("gasho-two-0011").await.unwrap().pid, pid);
        assert!(is_alive(pid));
        assert_eq!(files(), before);
        t.kill_terminal("gasho-two-0011").await;
    });
}

#[test]
fn a_host_that_does_not_answer_in_time_is_ended_with_the_start_that_gave_it_up() {
    rt().block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let host = dir.path().join("host");
        let pid_file = dir.path().join("pid");
        let script = format!(
            "#!/bin/sh\n[ \"$1\" = --version ] && exit 0\necho $$ > '{}'\nexec sleep 60\n",
            pid_file.display()
        );
        crate::util::write_program(&host, &script);
        let t = Terminals::new(dir.path(), own_clean_env(), host, false);
        let e = t
            .start_terminal(shell("gasho-mute-0012", "exec cat"))
            .await
            .unwrap_err();
        assert_eq!(shown(&e), "the terminal gasho-mute-0012 did not start");
        // 4rtofl/Gasho.Daemon#637: the files of the log say that it was not for an exit.
        assert_eq!(kept(&e), "the terminal gasho-…-0012 did not start (timeout)");
        let pid: i64 = std::fs::read_to_string(&pid_file).unwrap().trim().parse().unwrap();
        assert!(ended(pid), "still running: {pid}");
        assert_eq!(std::fs::read_dir(&t.dir).unwrap().count(), 0);
    });
}

// 4rtofl/Gasho.Daemon#637: the name of a terminal holds the start of its session's, and its host may say anything.
#[test]
fn why_a_terminal_did_not_start_has_its_hosts_exit_code_in_the_files_of_the_log_but_not_its_name_nor_what_the_host_said()
 {
    rt().block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let host = dir.path().join("host");
        crate::util::write_program(
            &host,
            "#!/bin/sh\n[ \"$1\" = --version ] && exit 0\necho 'no room for Proseware' >&2\nexit 3\n",
        );
        let t = Terminals::new(dir.path(), own_clean_env(), host.clone(), false);
        let why = async |t: &Terminals, name: &str| t.start_terminal(shell(name, "exec cat")).await.unwrap_err();
        let e = why(&t, "gasho-deal-0014").await;
        assert_eq!(
            shown(&e),
            "the terminal gasho-deal-0014 did not start (it exited (code 3)):\nno room for Proseware"
        );
        assert_eq!(
            kept(&e),
            "the terminal gasho-…-0014 did not start (it exited (code 3)):\n…"
        );

        let _runs = std::os::unix::net::UnixListener::bind(t.socket_of("gasho-deal-0015")).unwrap();
        let e = why(&t, "gasho-deal-0015").await;
        assert_eq!(shown(&e), "the terminal gasho-deal-0015 runs already");
        assert_eq!(kept(&e), "the terminal gasho-…-0015 runs already");

        let far = Terminals::new(&dir.path().join("x".repeat(100)), own_clean_env(), host, false);
        let e = why(&far, "gasho-deal-0016").await;
        let socket = far.socket_of("gasho-deal-0016").display().to_string();
        assert_eq!(
            shown(&e),
            format!("the path of the terminal's socket is too long: {socket}")
        );
        assert_eq!(kept(&e), shown(&e).replace("deal", "…"));
    });
}

#[test]
fn where_systemd_runs_for_the_user_a_terminal_gets_a_scope_of_its_own_and_its_paths_reach_it_as_they_are() {
    let Some(host) = built_host() else { return };
    rt().block_on(async {
        // systemd 254 and later would make the "$$" in this folder a "$" (and the terminal would find no config).
        let dir = tempfile::Builder::new().prefix("g$$-").tempdir().unwrap();
        let _hosts = KillHosts(dir.path().into());
        let (bin, log) = fake_systemd_run(dir.path());
        let check = |extra: &str| format!("systemd-run --user --scope --quiet --collect {extra}-- echo $$");
        let started = |name: &str, extra: &str| {
            format!(
                "systemd-run --user --scope --quiet --collect {extra}--unit={name} -- {}",
                host.display()
            )
        };
        let t = Terminals::new(dir.path(), env_with(&bin, &log, &[]), host.clone(), true);
        t.start_terminal(shell("gasho-scoped-0005", "exec cat")).await.unwrap();
        t.start_terminal(shell("gasho-scoped-0006", "exec cat")).await.unwrap();
        let c = calls(&log);
        // Checked once: scopes can be made, and run their command as it is given; each terminal is started in its own.
        assert_eq!(c.len(), 3, "{c:?}");
        assert_eq!(c[0], check("--expand-environment=no "));
        for (i, name) in [(1, "gasho-scoped-0005"), (2, "gasho-scoped-0006")] {
            assert!(c[i].starts_with(&started(name, "--expand-environment=no ")), "{}", c[i]);
            assert!(
                c[i].ends_with(&*t.dir.join(format!("{name}.json")).to_string_lossy()),
                "{}",
                c[i]
            );
        }
        let mut names: Vec<String> = t.live().await.into_keys().collect();
        names.sort();
        assert_eq!(names, ["gasho-scoped-0005", "gasho-scoped-0006"]);

        // An older systemd (before 254) knows no --expand-environment, and expands nothing: scopes are made without it.
        std::fs::remove_file(&log).unwrap();
        let old = Terminals::new(dir.path(), env_with(&bin, &log, &[("OLD", "1")]), host.clone(), true);
        old.start_terminal(shell("gasho-scoped-0007", "exec cat"))
            .await
            .unwrap();
        let o = calls(&log);
        assert_eq!(o.len(), 3, "{o:?}");
        assert_eq!(o[0], check("--expand-environment=no "));
        assert_eq!(o[1], check(""));
        assert!(o[2].starts_with(&started("gasho-scoped-0007", "")), "{}", o[2]);

        // Without systemd for the user (macOS, no user manager), a terminal starts without a scope.
        std::fs::remove_file(&log).unwrap();
        let none = Terminals::new(dir.path(), env_with(&bin, &log, &[("FAIL", "1")]), host, true);
        none.start_terminal(shell("gasho-scoped-0008", "exec cat"))
            .await
            .unwrap();
        assert_eq!(calls(&log), [check("--expand-environment=no "), check("")]);
        assert!(none.live().await.contains_key("gasho-scoped-0008"));
        for name in t.live().await.keys() {
            t.kill_terminal(name).await;
        }
    });
}

#[test]
fn a_terminal_that_refuses_a_request_answers_what_is_not_json_or_hangs_up_says_so() {
    rt().block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let t = Terminals::new(dir.path(), IndexMap::new(), PathBuf::from("/nonexistent"), false);
        std::fs::create_dir_all(&t.dir).unwrap();
        let answers = [
            ("refuses", Some("{\"ok\":false,\"error\":\"no such key\"}\n")),
            ("vague", Some("{\"ok\":false}\n")),
            ("garbage", Some("nope\n")),
            ("hangs", None),
        ];
        for (name, answer) in answers {
            let listener = tokio::net::UnixListener::bind(t.socket_of(name)).unwrap();
            tokio::spawn(async move {
                use tokio::io::AsyncReadExt;
                while let Ok((mut c, _)) = listener.accept().await {
                    let mut buf = [0u8; 256];
                    let _ = c.read(&mut buf).await;
                    if let Some(a) = answer {
                        let _ = c.write_all(a.as_bytes()).await;
                    }
                }
            });
        }
        let sock = |n: &str| t.socket_of(n).display().to_string();
        assert_eq!(t.screen_of("refuses").await.unwrap_err(), "no such key");
        assert_eq!(
            t.screen_of("vague").await.unwrap_err(),
            format!("{} refused the request", sock("vague"))
        );
        assert_eq!(
            t.screen_of("garbage").await.unwrap_err(),
            format!("a bad answer from {}", sock("garbage"))
        );
        assert_eq!(
            t.keys_to("hangs", &["Enter"]).await.unwrap_err(),
            format!("{} closed the connection", sock("hangs"))
        );
        // A socket nobody listens on is that of a host that died: it is cleared away.
        drop(std::os::unix::net::UnixListener::bind(t.dir.join("dead.sock")).unwrap());
        std::fs::write(t.dir.join("dead.json"), "{}").unwrap();
        assert!(!t.live().await.contains_key("dead"));
        assert!(!t.dir.join("dead.json").exists());
    });
}

// 4rtofl/Gasho.Epic#715: a session of an API connection has its key in its environment.
#[test]
fn a_terminals_environment_reaches_its_program_through_a_file_only_its_owner_reads_never_through_the_arguments() {
    let Some(host) = built_host() else { return };
    rt().block_on(async {
        const KEY: &str = "sk-gasho-test-key-not-real";
        let dir = tempfile::tempdir().unwrap();
        let _hosts = KillHosts(dir.path().into());
        let (bin, log) = fake_systemd_run(dir.path());
        let state = dir.path().join("state");
        let t = Terminals::new(&state, env_with(&bin, &log, &[]), host, true);
        let mut start = shell(
            "gasho-api-0009",
            r#"[ "${#ANTHROPIC_AUTH_TOKEN}" = 26 ] && echo key-given; exec cat"#,
        );
        start.env.insert("ANTHROPIC_AUTH_TOKEN".into(), KEY.into());
        t.start_terminal(start).await.unwrap();
        until("the program to see its key", || async {
            let s = t.screen_of("gasho-api-0009").await.ok()?;
            s.plain.contains("key-given").then_some(())
        })
        .await;
        // Not in systemd-run's arguments (nor the host's, which follow them), nor in the terminal's log.
        let c = calls(&log);
        assert!(c.iter().all(|c| !c.contains(KEY)), "{c:?}");
        let log_file = t.dir.join("gasho-api-0009.log");
        let logged = std::fs::read_to_string(&log_file).unwrap_or_default();
        assert!(!logged.contains(KEY), "{logged}");
        // In the file the host reads, which only its owner can read, in a folder only its owner can enter.
        let config = t.dir.join("gasho-api-0009.json");
        assert!(std::fs::read_to_string(&config).unwrap().contains(KEY));
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&config), 0o600);
        assert_eq!(mode(&t.dir), 0o700);
        t.kill_terminal("gasho-api-0009").await;
    });
}

#[test]
fn an_answer_too_large_for_one_line_is_not_read_to_its_end() {
    use std::io::{BufRead, Write};
    let dir = tempfile::Builder::new().prefix("gsh").tempdir_in("/tmp").unwrap();
    let socket = dir.path().join("huge.sock");
    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    let (done, held) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        let Ok((mut c, _)) = listener.accept() else { return };
        _ = std::io::BufReader::new(c.try_clone().unwrap()).read_line(&mut String::new());
        // Neither a newline nor the end of the connection comes.
        _ = c.write_all(&vec![b'x'; 65 * 1024 * 1024]);
        _ = held.recv();
    });
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let said = rt.block_on(request(&socket, &json!({ "op": "screen" }), Duration::from_secs(20)));
    drop(done);
    let e = said.unwrap_err();
    assert!(e.message.contains("too large"), "{}", e.message);
    assert!(!e.is_gone());
}
