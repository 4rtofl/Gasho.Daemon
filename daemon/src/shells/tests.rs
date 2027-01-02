// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Real shells in real hosts (gasho-terminal-host, where it is built beside this test), as a browser's terminals open
// them through the Gasho server: what the daemon sends is recorded.
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use tokio::io::{AsyncBufReadExt, BufReader};

use super::*;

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

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

/// A folder in /tmp: the sockets' paths must stay short (see terminal.rs).
fn temp() -> tempfile::TempDir {
    tempfile::Builder::new().prefix("gsh").tempdir_in("/tmp").unwrap()
}

struct Fixture {
    shells: Arc<Shells>,
    sent: Arc<Mutex<Vec<DaemonToHub>>>,
    pending: Arc<AtomicUsize>,
    dir: PathBuf,
}

/// What the shells run with: a plain sh, and no profile to read (HOME is an empty folder).
fn env(home: &std::path::Path) -> IndexMap<String, String> {
    [
        ("TERM", "xterm-256color"),
        ("LANG", "C.UTF-8"),
        ("PATH", "/usr/bin:/bin"),
        ("SHELL", "/bin/sh"),
        ("HOME", home.to_str().unwrap()),
        ("PS1", "$ "),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect()
}

impl Fixture {
    fn new(host: PathBuf, dir: PathBuf, home: &std::path::Path) -> Fixture {
        Fixture::with(host, dir, env(home), false)
    }

    fn with(host: PathBuf, dir: PathBuf, env: IndexMap<String, String>, scopes: bool) -> Fixture {
        let sent: Arc<Mutex<Vec<DaemonToHub>>> = Arc::default();
        let pending = Arc::new(AtomicUsize::new(0));
        let shells = Shells::new(
            dir.clone(),
            env,
            host,
            scopes,
            {
                let sent = sent.clone();
                Arc::new(move |m| sent.lock().unwrap().push(m))
            },
            {
                let p = pending.clone();
                Arc::new(move || p.load(Ordering::SeqCst))
            },
        );
        Fixture {
            shells,
            sent,
            pending,
            dir,
        }
    }

    fn sent(&self) -> Vec<DaemonToHub> {
        self.sent.lock().unwrap().clone()
    }

    /// What `terminal` got out, from its last `reset` on.
    fn screen_of(&self, terminal: &str) -> String {
        let mut out = String::new();
        for m in self.sent() {
            if let DaemonToHub::TerminalOutput {
                terminal: t,
                data,
                reset,
            } = m
                && t == terminal
            {
                if reset == Some(true) {
                    out.clear();
                }
                out.push_str(&data);
            }
        }
        out
    }

    fn resets_of(&self, terminal: &str) -> usize {
        self.sent()
            .iter()
            .filter(
                |m| matches!(m, DaemonToHub::TerminalOutput { terminal: t, reset: Some(true), .. } if t == terminal),
            )
            .count()
    }

    fn opened(&self, terminal: &str) -> Option<Option<String>> {
        self.sent().into_iter().find_map(|m| match m {
            DaemonToHub::TerminalOpened { terminal: t, error } if t == terminal => Some(error),
            _ => None,
        })
    }

    fn exit_of(&self, terminal: &str) -> Option<(Option<i64>, Option<String>)> {
        self.sent().into_iter().find_map(|m| match m {
            DaemonToHub::TerminalExit {
                terminal: t,
                code,
                error,
            } if t == terminal => Some((code.map(|c| c.0), error)),
            _ => None,
        })
    }

    async fn until(&self, what: &str, f: impl Fn(&Fixture) -> bool) {
        let end = Instant::now() + Duration::from_secs(10);
        while Instant::now() < end {
            if f(self) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        panic!(
            "timed out waiting for {what}; sent: {:?}",
            self.sent()
                .iter()
                .map(|m| serde_json::to_string(m).unwrap())
                .collect::<Vec<_>>()
        );
    }

    fn sockets(&self) -> usize {
        std::fs::read_dir(&self.dir)
            .map(|d| {
                d.filter_map(|e| e.ok())
                    .filter(|e| e.file_name().to_string_lossy().ends_with(".sock"))
                    .count()
            })
            .unwrap_or(0)
    }

    /// Opens `terminal` on the shell of `work`, and tells the shell's PID.
    async fn open_shell(&self, terminal: &str, work: &tempfile::TempDir) -> i64 {
        self.shells.open(terminal.into(), folder(work), 80, 24).await;
        assert_eq!(self.opened(terminal), Some(None));
        self.until("the screen", |f| f.resets_of(terminal) == 1).await;
        let name = shell_name(&folder(work).unwrap());
        self.shells.terminals.hello(&name).await.unwrap().pid
    }

    async fn end_all(&self) {
        for (_, h) in self.shells.terminals.live().await {
            self.shells.terminals.kill_terminal(&h.name).await;
        }
    }
}

/// A test that fails part-way leaves no host running, nor its shell (4rtofl/Gasho.Epic#925): a host is a session of its
/// own (setsid), to outlive the daemon, and nothing ends it once the test's folder is gone. Run before the fields are
/// dropped, and before the folder is (it is made before the fixture), while the sockets are still there.
impl Drop for Fixture {
    fn drop(&mut self) {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return;
        };
        for e in entries.flatten() {
            let path = e.path();
            if path.extension().is_some_and(|x| x == "sock") {
                kill_host(&path);
            }
        }
    }
}

/// `{"op":"kill"}`, as `kill_terminal` sends it but without a runtime, and a moment for the answer. A socket nobody
/// listens on (its host has ended) is passed over.
fn kill_host(socket: &std::path::Path) {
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
    !crate::managed::is_alive(pid)
}

fn folder(dir: &tempfile::TempDir) -> Option<String> {
    Some(dir.path().to_string_lossy().into_owned())
}

#[test]
fn a_terminal_opens_a_login_shell_in_the_folder_with_only_the_terminals_environment_and_takes_keys() {
    let Some(host) = built_host() else { return };
    rt().block_on(async {
        let state = temp();
        let work = temp();
        let f = Fixture::new(host, state.path().join("shells"), work.path());
        f.shells.open("t1".into(), folder(&work), 80, 24).await;
        assert_eq!(f.opened("t1"), Some(None));
        // The first output is the screen as it is.
        f.until("the screen", |f| f.resets_of("t1") == 1).await;

        f.shells.input("t1", "pwd; env | sort; echo done-$((40+2))\r".into());
        f.until("the shell's answer", |f| f.screen_of("t1").contains("done-42"))
            .await;
        let screen = f.screen_of("t1");
        assert!(screen.contains(&work.path().to_string_lossy().into_owned()), "{screen}");
        // Nothing of gasho-daemon's own environment: this test's process has CARGO_* (cargo test sets them), as the
        // daemon's has its settings; the shell gets only what it is given, and what its profile adds.
        assert!(std::env::var("CARGO_PKG_NAME").is_ok());
        assert!(!screen.contains("GASHO_"), "{screen}");
        assert!(!screen.contains("CARGO_"), "{screen}");
        assert!(screen.contains("SHELL=/bin/sh"), "{screen}");

        // Ctrl+C stops what runs.
        // (Within the wait of 10 s, not after the 30 s of sleep. Only the command: what a shell runs after one that
        // Ctrl+C stopped, in a list, differs between shells.)
        f.shells.input("t1", "sleep 30\r".into());
        tokio::time::sleep(Duration::from_millis(300)).await;
        f.shells.input("t1", "\u{3}".into());
        tokio::time::sleep(Duration::from_millis(300)).await;
        f.shells.input("t1", "echo after-$((1+1))\r".into());
        f.until("the shell again", |f| f.screen_of("t1").contains("after-2"))
            .await;

        // `exit` ends it, with its code.
        f.shells.input("t1", "exit 3\r".into());
        f.until("the end", |f| f.exit_of("t1").is_some()).await;
        assert_eq!(f.exit_of("t1"), Some((Some(3), None)));
        f.end_all().await;
    });
}

#[test]
fn two_terminals_of_one_folder_share_its_shell_and_end_ends_both_and_a_daemon_started_again_finds_it() {
    let Some(host) = built_host() else { return };
    rt().block_on(async {
        let state = temp();
        let work = temp();
        let f = Fixture::new(host.clone(), state.path().join("shells"), work.path());
        // One size, and a short prompt: a login shell's profile may set a long one (macOS's has the machine's name),
        // and the shell draws it again when the size changes, over the lines the test looks for.
        f.shells.open("a".into(), folder(&work), 80, 24).await;
        f.shells.open("b".into(), folder(&work), 80, 24).await;
        assert_eq!(f.opened("a"), Some(None));
        assert_eq!(f.opened("b"), Some(None));
        assert_eq!(f.sockets(), 1);
        f.shells.input("a", "PS1='$ '\r".into());
        tokio::time::sleep(Duration::from_millis(300)).await;
        f.shells.input("a", "echo from-$((2*21))\r".into());
        f.until("both see it", |f| {
            f.screen_of("a").contains("from-42") && f.screen_of("b").contains("from-42")
        })
        .await;

        // Closing one leaves the shell to the other.
        f.shells.close("b");
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(f.exit_of("b"), None);

        // Another daemon (started again) on the same folder finds the same shell, with what it showed.
        let g = Fixture::new(host, f.dir.clone(), work.path());
        g.shells.open("c".into(), folder(&work), 80, 24).await;
        g.until("the screen as it was", |g| g.screen_of("c").contains("from-42"))
            .await;
        assert_eq!(g.sockets(), 1);

        // Ending it ends every terminal on it, without a code.
        f.shells.end("a").await;
        f.until("the end of a", |f| f.exit_of("a").is_some()).await;
        g.until("the end of c", |g| g.exit_of("c").is_some()).await;
        assert_eq!(f.exit_of("a"), Some((None, None)));
        assert_eq!(g.exit_of("c"), Some((None, None)));
        f.until("the shell gone", |f| f.sockets() == 0).await;
    });
}

#[test]
fn a_redraw_sends_the_screen_again_and_output_waits_while_the_gasho_server_has_too_much_to_write() {
    let Some(host) = built_host() else { return };
    rt().block_on(async {
        let state = temp();
        let work = temp();
        let f = Fixture::new(host, state.path().join("shells"), work.path());
        f.shells.open("t".into(), folder(&work), 80, 24).await;
        f.until("the screen", |f| f.resets_of("t") == 1).await;
        f.shells.input("t", "echo one-$((0+1))\r".into());
        f.until("one", |f| f.screen_of("t").contains("one-1")).await;

        f.shells.redraw("t");
        f.until("the screen again", |f| f.resets_of("t") == 2).await;
        assert!(f.screen_of("t").contains("one-1"));

        // Too much waits: nothing is sent, until it has gone; then the screen comes again.
        f.pending.store(PENDING_LIMIT + 1, Ordering::SeqCst);
        f.shells.input("t", "echo two-$((1+1))\r".into());
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!f.screen_of("t").contains("two-2"));
        f.pending.store(0, Ordering::SeqCst);
        f.until("the screen once it has gone", |f| f.resets_of("t") == 3).await;
        assert!(f.screen_of("t").contains("two-2"));
        f.end_all().await;
    });
}

#[test]
fn a_terminal_of_no_session_and_one_shell_too_many_are_refused() {
    let Some(host) = built_host() else { return };
    rt().block_on(async {
        let state = temp();
        let home = temp();
        let f = Fixture::new(host, state.path().join("shells"), home.path());
        f.shells.open("none".into(), None, 80, 24).await;
        assert_eq!(f.opened("none"), Some(Some(NO_SESSION.into())));

        let folders: Vec<tempfile::TempDir> = (0..=MAX_SHELLS).map(|_| temp()).collect();
        for (i, d) in folders.iter().enumerate().take(MAX_SHELLS) {
            f.shells.open(format!("t{i}"), folder(d), 80, 24).await;
            assert_eq!(f.opened(&format!("t{i}")), Some(None));
        }
        f.shells.open("over".into(), folder(&folders[MAX_SHELLS]), 80, 24).await;
        assert_eq!(f.opened("over"), Some(Some(too_many())));
        // One that is open already is not one more.
        f.shells.open("again".into(), folder(&folders[0]), 80, 24).await;
        assert_eq!(f.opened("again"), Some(None));
        assert_eq!(f.sockets(), MAX_SHELLS);
        f.end_all().await;
    });
}

// 4rtofl/Gasho.Daemon#637
#[test]
fn why_a_shell_did_not_start_is_told_whole_to_the_screen_and_the_files_of_the_log_have_its_hosts_exit_code_alone() {
    rt().block_on(async {
        let (state, work) = (temp(), temp());
        let host = state.path().join("host");
        crate::util::write_program(
            &host,
            "#!/bin/sh\n[ \"$1\" = --version ] && exit 0\necho 'no room for Lucerne' >&2\nexit 3\n",
        );
        let f = Fixture::new(host, state.path().join("shells"), work.path());
        f.shells.open("t-lucerne".into(), folder(&work), 80, 24).await;
        let name = shell_name(&folder(&work).unwrap());
        let error = format!(
            "シェルを起動できませんでした: the terminal {name} did not start (it exited (code 3)):\nno room for Lucerne"
        );
        assert_eq!(f.opened("t-lucerne"), Some(Some(error.clone())));
        let line = format!(
            "terminal t-lucerne: could not open the shell of {}: ",
            folder(&work).unwrap()
        );
        assert_eq!(crate::util::shown_with(&line), [format!("{line}{error}")]);
        let kept = crate::util::kept_with(&line);
        assert_eq!(kept.len(), 1, "{kept:?}");
        assert!(kept[0].ends_with(" did not start (it exited (code 3)):\n…"), "{kept:?}");
        assert_eq!(crate::util::kept_with("Lucerne"), Vec::<String>::new());
    });
}

/// How long the Gasho server waits for the answer to terminal.open.
const SERVER_WAIT: Duration = Duration::from_secs(15);

// 4rtofl/Gasho.Epic#1366: the host of a shell that runs is stopped, so that connections to it are taken (the system
// does) and not answered, as those to one that is too busy.
async fn a_shell_slow_to_answer_is_kept(f: &Fixture, work: &tempfile::TempDir) {
    let shell = f.open_shell("before", work).await;
    f.shells.input("before", "echo kept-$((40+2))\r".into());
    f.until("what it showed", |f| f.screen_of("before").contains("kept-42"))
        .await;
    f.shells.close("before");

    let host = parent_of(shell);
    crate::managed::signal(host, libc::SIGSTOP);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let asked = Instant::now();
    // The panels of three browsers at once: none waits for the others.
    tokio::join!(
        f.shells.open("slow1".into(), folder(work), 80, 24),
        f.shells.open("slow2".into(), folder(work), 80, 24),
        f.shells.open("slow3".into(), folder(work), 80, 24),
    );
    let took = asked.elapsed();
    // Before anything that may fail: a stopped host could not be ended.
    crate::managed::signal(host, libc::SIGCONT);
    for t in ["slow1", "slow2", "slow3"] {
        assert_eq!(f.opened(t), Some(Some(NO_ANSWER.into())));
    }
    assert!(took < SERVER_WAIT, "{took:?}");
    assert_eq!(f.sockets(), 1);

    // It answers again: the same shell, with what it showed.
    assert_eq!(f.open_shell("after", work).await, shell);
    f.until("the screen as it was", |f| f.screen_of("after").contains("kept-42"))
        .await;
    f.end_all().await;
}

#[test]
fn a_shell_slow_to_answer_is_not_started_again_and_is_found_as_it_was_once_it_answers() {
    let Some(host) = built_host() else { return };
    rt().block_on(async {
        let state = temp();
        let work = temp();
        let f = Fixture::new(host, state.path().join("shells"), work.path());
        a_shell_slow_to_answer_is_kept(&f, &work).await;
    });
}

/// A systemd-run that runs its command (after "--") as `--scope` does, and refuses a second scope of one name. The
/// names it gave are in `units`, beside it.
const FAKE_SYSTEMD_RUN: &str = r#"#!/bin/sh
units="$(dirname "$0")/units"
for a; do
  case "$a" in
    --) break;;
    --unit=*)
      if grep -qx "${a#--unit=}" "$units" 2>/dev/null; then
        echo "Failed to start transient scope unit: Unit ${a#--unit=}.scope already exists." >&2
        exit 1
      fi
      echo "${a#--unit=}" >> "$units";;
  esac
done
while [ "$1" != "--" ]; do shift; done
shift
exec "$@"
"#;

/// Shells in scopes of their own, by FAKE_SYSTEMD_RUN; and its `units`.
fn in_scopes(host: PathBuf, state: &tempfile::TempDir, home: &std::path::Path) -> (Fixture, PathBuf) {
    let bin = state.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    crate::util::write_program(&bin.join("systemd-run"), FAKE_SYSTEMD_RUN);
    let mut env = env(home);
    env.insert("PATH".into(), format!("{}:/usr/bin:/bin", bin.display()));
    let f = Fixture::with(host, state.path().join("shells"), env, true);
    (f, bin.join("units"))
}

/// The scopes the shells of `work` were started in, in order: each named after the shell, and after its start.
fn scopes_of(units: &std::path::Path, work: &tempfile::TempDir) -> Vec<String> {
    let units = std::fs::read_to_string(units).unwrap();
    let shell = format!("{}-", shell_name(&folder(work).unwrap()));
    for u in units.lines() {
        assert!(u.len() > shell.len() && u.starts_with(&shell), "{u}");
    }
    units.lines().map(String::from).collect()
}

#[test]
fn a_shell_in_a_scope_of_its_own_that_is_slow_to_answer_is_kept_too() {
    let Some(host) = built_host() else { return };
    rt().block_on(async {
        let state = temp();
        let work = temp();
        let (f, units) = in_scopes(host, &state, work.path());
        a_shell_slow_to_answer_is_kept(&f, &work).await;
        // It did run in a scope.
        assert_eq!(scopes_of(&units, &work).len(), 1);
    });
}

// 4rtofl/Gasho.Epic#2200: a scope lasts as long as any process in it, and no other can have its name meanwhile (the
// fake systemd-run never gives a name twice). Only on Linux, where the scopes are: macOS has no setsid(1).
#[cfg(target_os = "linux")]
#[test]
fn a_shell_that_left_a_process_running_in_its_scope_is_started_again_and_the_process_runs_on() {
    /// The process left running, which nothing but this test ends, also when it fails.
    struct Left(i64);
    impl Drop for Left {
        fn drop(&mut self) {
            crate::managed::signal(self.0, libc::SIGKILL);
        }
    }

    let Some(host) = built_host() else { return };
    rt().block_on(async {
        let state = temp();
        let work = temp();
        let (f, units) = in_scopes(host, &state, work.path());
        let first = f.open_shell("t1", &work).await;
        // It tells its PID itself: setsid(1) may fork.
        let start = "setsid sh -c 'echo $$ > left; exec sleep 120' >/dev/null 2>&1 &\r";
        f.shells.input("t1", start.into());
        let pid = || {
            let said = std::fs::read_to_string(work.path().join("left")).ok()?;
            said.strip_suffix('\n')?.parse::<i64>().ok()
        };
        f.until("the process to leave", |_| pid().is_some()).await;
        let left = Left(pid().unwrap());
        f.shells.input("t1", "exit\r".into());
        f.until("the end", |f| f.exit_of("t1").is_some()).await;
        assert!(crate::managed::is_alive(left.0));

        assert_ne!(f.open_shell("t2", &work).await, first);
        assert!(crate::managed::is_alive(left.0));
        let scopes = scopes_of(&units, &work);
        assert_eq!(scopes.len(), 2, "{scopes:?}");
        assert_ne!(scopes[0], scopes[1]);
        assert_eq!(f.sockets(), 1);
        f.end_all().await;
    });
}

#[test]
fn a_shell_that_runs_in_a_scope_of_its_own_is_opened_again_as_it_is() {
    let Some(host) = built_host() else { return };
    rt().block_on(async {
        let state = temp();
        let work = temp();
        let (f, units) = in_scopes(host, &state, work.path());
        let shell = f.open_shell("t1", &work).await;
        assert_eq!(f.open_shell("t2", &work).await, shell);
        f.shells.close("t1");
        f.shells.close("t2");
        assert_eq!(f.open_shell("t3", &work).await, shell);
        assert_eq!(scopes_of(&units, &work).len(), 1);
        assert_eq!(f.sockets(), 1);
        f.end_all().await;
    });
}

#[test]
fn a_shell_whose_host_died_and_left_its_socket_is_started_again() {
    let Some(host) = built_host() else { return };
    rt().block_on(async {
        let state = temp();
        let work = temp();
        let f = Fixture::new(host, state.path().join("shells"), work.path());
        let first = f.open_shell("t1", &work).await;
        let host_pid = parent_of(first);
        crate::managed::signal(host_pid, libc::SIGKILL);
        f.until("its host gone", |_| ended(host_pid)).await;
        assert_eq!(f.sockets(), 1);
        assert_ne!(f.open_shell("t2", &work).await, first);
        assert_eq!(f.sockets(), 1);
        f.end_all().await;
    });
}

#[test]
fn a_shell_that_exited_is_started_again() {
    let Some(host) = built_host() else { return };
    rt().block_on(async {
        let state = temp();
        let work = temp();
        let f = Fixture::new(host, state.path().join("shells"), work.path());
        let first = f.open_shell("t1", &work).await;
        f.shells.input("t1", "exit\r".into());
        f.until("the end", |f| f.exit_of("t1").is_some()).await;
        assert_ne!(f.open_shell("t2", &work).await, first);
        assert_eq!(f.sockets(), 1);
        f.end_all().await;
    });
}

/// The two ways the Gasho server's side closes the terminal "closing" (terminal.close, and a new connection).
const CLOSINGS: [fn(&Shells); 2] = [|s| s.close("closing"), |s| s.close_all()];

// 4rtofl/Gasho.Daemon#445: the page is read again, or the connection lost, before the terminal has opened.
#[test]
fn a_terminal_closed_while_it_opens_gets_nothing_and_its_shell_runs_on() {
    let Some(host) = built_host() else { return };
    rt().block_on(async {
        let state = temp();
        let work = temp();
        let f = Fixture::new(host, state.path().join("shells"), work.path());
        let shell = f.open_shell("before", &work).await;
        let host = parent_of(shell);
        for (i, close) in CLOSINGS.into_iter().enumerate() {
            // The shell's host is slow to answer: the terminal is still being opened when it is closed.
            crate::managed::signal(host, libc::SIGSTOP);
            let (shells, cwd) = (f.shells.clone(), folder(&work));
            let opening = tokio::spawn(async move { shells.open("closing".into(), cwd, 100, 30).await });
            tokio::time::sleep(Duration::from_millis(300)).await;
            close(&f.shells);
            crate::managed::signal(host, libc::SIGCONT);
            opening.await.unwrap();
            assert!(!f.shells.conns.lock().unwrap().contains_key("closing"));

            // The same shell runs on, and what it says goes to the terminal that is open only.
            let after = format!("after{i}");
            assert_eq!(f.open_shell(&after, &work).await, shell);
            f.shells.input(&after, format!("echo said-$((40+{i}))\r"));
            f.until("the shell's answer", |f| {
                f.screen_of(&after).contains(&format!("said-4{i}"))
            })
            .await;
            assert_eq!(f.opened("closing"), None);
            assert_eq!(f.screen_of("closing"), "");
        }
        f.end_all().await;
    });
}

/// A stand-in for the host of a shell that runs: it says so, and takes a terminal (`attach`) once the sender it gives
/// for it is used. How many of the terminals it took have gone is in `gone`.
fn host_slow_to_attach(
    socket: &std::path::Path,
    gone: Arc<AtomicUsize>,
) -> mpsc::UnboundedReceiver<tokio::sync::oneshot::Sender<()>> {
    let listener = tokio::net::UnixListener::bind(socket).unwrap();
    let (asked, asks) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok((c, _)) = listener.accept().await {
            let (asked, gone) = (asked.clone(), gone.clone());
            tokio::spawn(async move {
                let (read, mut write) = c.into_split();
                let mut lines = BufReader::new(read).lines();
                let Ok(Some(line)) = lines.next_line().await else {
                    return;
                };
                let m: Value = serde_json::from_str(&line).unwrap();
                if m["op"] == "hello" {
                    let hello = json!({ "ok": true, "name": "shell", "pid": 1, "cwd": "/", "startedAt": 0 });
                    let _ = write.write_all(format!("{hello}\n").as_bytes()).await;
                    return;
                }
                let (answer, answered) = tokio::sync::oneshot::channel();
                let _ = asked.send(answer);
                let _ = answered.await;
                let said = format!("{}\n{}\n", json!({ "ok": true }), json!({ "out": "the screen" }));
                let _ = write.write_all(said.as_bytes()).await;
                while let Ok(Some(_)) = lines.next_line().await {}
                gone.fetch_add(1, Ordering::SeqCst);
            });
        }
    });
    asks
}

#[test]
fn a_terminal_closed_or_opened_again_while_its_shell_takes_it_is_let_go_of() {
    rt().block_on(async {
        let state = temp();
        let work = temp();
        let dir = state.path().join("shells");
        std::fs::create_dir(&dir).unwrap();
        let socket = dir.join(format!("{}.sock", shell_name(&folder(&work).unwrap())));
        let gone = Arc::new(AtomicUsize::new(0));
        let mut asks = host_slow_to_attach(&socket, gone.clone());
        let f = Fixture::new("/nonexistent".into(), dir, work.path());
        let open = |terminal: &str| {
            let (shells, terminal, cwd) = (f.shells.clone(), terminal.to_string(), folder(&work));
            tokio::spawn(async move { shells.open(terminal, cwd, 80, 24).await })
        };

        for (i, close) in CLOSINGS.into_iter().enumerate() {
            let opening = open("closing");
            let answer = asks.recv().await.unwrap();
            close(&f.shells);
            answer.send(()).unwrap();
            opening.await.unwrap();
            assert!(f.shells.conns.lock().unwrap().is_empty());
            f.until("the terminal let go of", |_| gone.load(Ordering::SeqCst) == i + 1)
                .await;
            assert!(f.sent().is_empty(), "{:?}", f.sent().len());
        }

        // The same id again: only the terminal opened last is answered, and gets the screen.
        let first = open("again");
        let first_answer = asks.recv().await.unwrap();
        let second = open("again");
        let second_answer = asks.recv().await.unwrap();
        first_answer.send(()).unwrap();
        first.await.unwrap();
        f.until("the first let go of", |_| gone.load(Ordering::SeqCst) == 3)
            .await;
        assert!(f.sent().is_empty(), "{:?}", f.sent().len());
        second_answer.send(()).unwrap();
        second.await.unwrap();
        f.until("the screen", |f| f.screen_of("again") == "the screen").await;
        assert_eq!(f.opened("again"), Some(None));
        assert_eq!(f.sent().len(), 2);
        assert_eq!(f.shells.conns.lock().unwrap().len(), 1);
        // Nothing for the fixture to end: this host is of this test.
        std::fs::remove_file(&socket).unwrap();
    });
}

#[test]
fn hosts_that_do_not_answer_count_among_the_shells_that_run() {
    rt().block_on(async {
        let state = temp();
        let work = temp();
        let dir = state.path().join("shells");
        std::fs::create_dir(&dir).unwrap();
        // No host to start one more with: it is refused before.
        let f = Fixture::new("/nonexistent".into(), dir.clone(), work.path());
        // They take connections (the system does), and answer none.
        let _slow: Vec<_> = (0..MAX_SHELLS)
            .map(|i| std::os::unix::net::UnixListener::bind(dir.join(format!("gasho-shell-{i}.sock"))).unwrap())
            .collect();
        let asked = Instant::now();
        f.shells.open("over".into(), folder(&work), 80, 24).await;
        assert_eq!(f.opened("over"), Some(Some(too_many())));
        assert!(asked.elapsed() < SERVER_WAIT, "{:?}", asked.elapsed());
        assert_eq!(f.sockets(), MAX_SHELLS);
    });
}

#[test]
fn a_test_that_fails_part_way_leaves_neither_the_hosts_nor_their_shells_running() {
    let Some(host) = built_host() else { return };
    let started = Mutex::new(Vec::new());
    // The test that fails (its panic is printed, and caught).
    let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        rt().block_on(async {
            let state = temp();
            let one = temp();
            let two = temp();
            let f = Fixture::new(host, state.path().join("shells"), one.path());
            f.shells.open("a".into(), folder(&one), 80, 24).await;
            f.shells.open("b".into(), folder(&two), 80, 24).await;
            assert_eq!(f.opened("a"), Some(None));
            assert_eq!(f.opened("b"), Some(None));
            assert_eq!(f.sockets(), 2);
            for h in f.shells.terminals.live().await.values() {
                started.lock().unwrap().push((h.pid, parent_of(h.pid)));
            }
            panic!("a test that fails before it ends its shells");
        });
    }));
    assert!(failed.is_err());
    let started = started.into_inner().unwrap();
    assert_eq!(started.len(), 2, "{started:?}");
    let end = Instant::now() + Duration::from_secs(5);
    for (pid, host_pid) in started {
        assert!(host_pid > 1, "{host_pid}");
        while !(ended(pid) && ended(host_pid)) {
            assert!(
                Instant::now() < end,
                "still running after 5 s: the shell {pid} ({}), the host {host_pid} ({})",
                crate::managed::is_alive(pid),
                crate::managed::is_alive(host_pid)
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

#[test]
fn output_goes_in_parts_of_at_most_64_kb_cut_between_characters_the_first_marked_reset() {
    let sent: Arc<Mutex<Vec<DaemonToHub>>> = Arc::default();
    let s = sent.clone();
    let mut out = Output {
        terminal: "t".into(),
        buf: "あ".repeat(OUTPUT_CHUNK / 3 + 10),
        reset: true,
        send: Arc::new(move |m| s.lock().unwrap().push(m)),
    };
    let whole = out.buf.clone();
    out.flush();
    out.flush();
    let sent = sent.lock().unwrap();
    assert_eq!(sent.len(), 2);
    let mut joined = String::new();
    for (i, m) in sent.iter().enumerate() {
        let DaemonToHub::TerminalOutput { data, reset, .. } = m else {
            panic!()
        };
        assert!(data.len() <= OUTPUT_CHUNK);
        assert_eq!(*reset, (i == 0).then_some(true));
        joined.push_str(data);
    }
    assert_eq!(joined, whole);
}

#[test]
fn the_end_tells_the_code_or_the_signal_as_a_shell_does_and_none_when_it_was_ended() {
    let code = |v: Value| match exit_of(&v) {
        Ended::Exit { code, .. } => code,
        Ended::Closed => panic!(),
    };
    assert_eq!(code(json!({ "code": 3 })), Some(3));
    assert_eq!(code(json!({ "code": 0, "signal": 9 })), Some(137));
    assert_eq!(code(json!({ "code": -1 })), None);
    assert_eq!(shell_name("/a/b").len(), "gasho-shell-".len() + 16);
    assert_ne!(shell_name("/a/b"), shell_name("/a/c"));
    assert_eq!(clamp_size(1, 0), (2, 1));
    assert_eq!(clamp_size(900, 900), (500, 200));
}

/// A host that answers `attach`, sends a screen too large for one line, then output; and the same again when asked to
/// redraw.
fn host_of_a_huge_screen(listener: std::os::unix::net::UnixListener) {
    use std::io::{BufRead, Write};
    std::thread::spawn(move || {
        let Ok((mut c, _)) = listener.accept() else { return };
        let mut asked = std::io::BufReader::new(c.try_clone().unwrap()).lines();
        if asked.next().is_none() {
            return;
        }
        let huge = format!("{{\"out\":\"{}\"}}\n", "x".repeat(65 * 1024 * 1024));
        _ = c.write_all(b"{\"ok\":true}\n");
        _ = c.write_all(huge.as_bytes());
        _ = c.write_all(b"{\"out\":\"after\"}\n");
        for line in asked.map_while(Result::ok) {
            if line.contains("redraw") {
                _ = c.write_all(huge.as_bytes());
                _ = c.write_all(b"{\"out\":\"again\"}\n");
            }
        }
    });
}

#[test]
fn a_screen_too_large_for_one_line_is_told_and_what_follows_is_shown() {
    rt().block_on(async {
        let state = temp();
        let work = temp();
        let f = Fixture::new(PathBuf::from("/nonexistent"), state.path().join("shells"), work.path());
        std::fs::create_dir_all(&f.dir).unwrap();
        let name = "gasho-shell-huge";
        let socket = f.shells.terminals.socket_of(name);
        host_of_a_huge_screen(std::os::unix::net::UnixListener::bind(&socket).unwrap());
        let o = f.shells.begin("t".into());
        assert_eq!(f.shells.attach(&o, name, 80, 24).await, Ok(true));

        f.until("what follows", |f| f.screen_of("t").ends_with("after")).await;
        let screen = f.screen_of("t");
        assert!(screen.len() < 1000, "{} bytes", screen.len());
        assert!(screen.contains("画面が大きすぎて描けません"), "{screen}");
        assert_eq!(f.resets_of("t"), 1);

        // The screen asked for again is too large as well: the output is not held back for it.
        f.shells.redraw("t");
        f.until("what follows the redraw", |f| f.screen_of("t").ends_with("again"))
            .await;
        assert!(f.screen_of("t").contains("画面が大きすぎて描けません"));
        assert_eq!(f.resets_of("t"), 2);
        assert_eq!(f.exit_of("t"), None);
        f.shells.close("t");
        std::fs::remove_file(socket).unwrap();
    });
}

#[test]
fn much_output_is_cut_into_chunks_without_copying_what_is_left() {
    // Each chunk: its text, the memory it holds, and its `reset`.
    let sent: Arc<Mutex<Vec<(String, usize, Option<bool>)>>> = Arc::default();
    let to = sent.clone();
    let text = "a漢🙂\x1b[31m".repeat(3 * 1024 * 1024);
    let mut out = Output {
        terminal: "t".into(),
        buf: text.clone(),
        reset: true,
        send: Arc::new(move |m| {
            if let DaemonToHub::TerminalOutput { data, reset, .. } = m {
                to.lock().unwrap().push((data.clone(), data.capacity(), reset));
            }
        }),
    };
    out.flush();
    let sent = sent.lock().unwrap();
    let mut joined = String::new();
    for (i, (data, held, reset)) in sent.iter().enumerate() {
        assert!(data.len() <= OUTPUT_CHUNK);
        assert!(*held <= OUTPUT_CHUNK, "chunk {i} holds {held} bytes");
        assert_eq!(*reset, (i == 0).then_some(true));
        joined.push_str(data);
    }
    assert!(joined == text);
}
