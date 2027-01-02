// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What `gasho-daemon run` leaves in the files of its log (docs/logs.md, 4rtofl/Gasho.Daemon#637), each as a process of
// its own with a home of its own, and no Gasho server to reach. On Windows, tests/windows.rs has its own.
#![cfg(unix)]

use std::fs::File;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant, UNIX_EPOCH};

use gasho_log::{Level, Line, Query, Reader, line_text};

const SID: &str = "11111111-2222-4333-8444-555555555555";
/// As Claude Code titles a conversation after its first message.
const NAME: &str = "Merger with Contoso";

fn until<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(60);
    while Instant::now() < end {
        if let Some(v) = f() {
            return v;
        }
        thread::sleep(Duration::from_millis(50));
    }
    panic!("timed out waiting for {what}");
}

struct Home(PathBuf);

impl Home {
    fn new(name: &str) -> Home {
        // In /tmp, not TMPDIR: a Unix socket's path is at most 103 bytes on macOS.
        let home = PathBuf::from("/tmp").join(format!("gasho-logs-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join("gasho")).unwrap();
        // Nothing listens on port 9 of this machine.
        std::fs::write(
            home.join("gasho/daemon.json"),
            r#"{"server":"http://127.0.0.1:9","machineId":"m1","token":"tok-of-this-machine","name":"box"}"#,
        )
        .unwrap();
        Home(home)
    }

    fn command(&self, args: &[&str]) -> Command {
        let hooks = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let mut c = Command::new(env!("CARGO_BIN_EXE_gasho-daemon"));
        c.args(args)
            .env_clear()
            .env("HOME", &self.0)
            .env("PATH", "/usr/bin:/bin")
            .env("GASHO_DAEMON_CONFIG", self.0.join("gasho/daemon.json"))
            .env("GASHO_DAEMON_HOME", self.0.join("installed"))
            .env("GASHO_HOOK_PORT", hooks.to_string())
            .env("GASHO_PLUGINS", "none")
            .stdin(Stdio::null());
        for agent in ["CLAUDE", "CODEX", "AGY", "QWEN", "CODEX_ACP", "GH"] {
            c.env(format!("GASHO_{agent}_BIN"), "/nonexistent");
        }
        c
    }

    /// Where the log goes with GASHO_DAEMON_CONFIG: not among the files of the machine's own gasho-daemon.
    fn logs(&self) -> PathBuf {
        self.0.join("gasho/logs/gasho-daemon")
    }

    fn stdout(&self) -> String {
        std::fs::read_to_string(self.0.join("stdout")).unwrap()
    }

    /// `run`, with its stdout on a file, as launchd has it.
    fn run(&self, change: impl FnOnce(&mut Command)) -> Running {
        let mut c = self.command(&["run"]);
        c.stdout(File::create(self.0.join("stdout")).unwrap());
        change(&mut c);
        Running(c.spawn().unwrap())
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Running(Child);

impl Running {
    /// Asks it to stop, as the service's manager does, and waits until it has.
    fn stop(&mut self) {
        // SAFETY: kill(2) of our child; it only sends a signal.
        assert_eq!(unsafe { libc::kill(self.0.id() as i32, libc::SIGTERM) }, 0);
        assert!(until("its end", || self.0.try_wait().unwrap()).success());
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The lines in the folder so far.
fn lines(dir: &Path) -> Vec<Line> {
    let q = Query {
        limit: 10_000,
        ..Default::default()
    };
    let page = Reader::new(dir).page(&q).unwrap();
    assert!(page.next.is_none() && page.skipped == 0, "{page:?}");
    let mut lines = page.lines;
    lines.reverse();
    lines
}

fn line(dir: &Path, what: &str) -> Line {
    until(what, || lines(dir).into_iter().find(|l| l.text.contains(what)))
}

// 完了の条件 1・8・9, and what stdout has when it is a file (macOS's launchd).
#[test]
fn the_start_why_it_cannot_connect_and_the_stop_are_left_and_a_stdout_that_is_a_file_has_the_start_and_failures_only() {
    let home = Home::new("life");
    let mut daemon = home.run(|_| {});
    let started = line(&home.logs(), " started (");
    assert_eq!((started.level, started.from.as_str()), (Level::Info, "start"));
    assert!(started.text.starts_with("gasho-daemon "), "{}", started.text);
    let version = String::from_utf8(home.command(&["version"]).output().unwrap().stdout).unwrap();
    let version = version.split_whitespace().last().unwrap().to_string();
    assert!(
        started.text.contains(&format!(" {version} ")),
        "{} {version}",
        started.text
    );
    assert!(
        started.text.contains(&format!("pid {}", daemon.0.id())),
        "{}",
        started.text
    );
    let why = line(&home.logs(), "hub: cannot connect to ws://127.0.0.1:9/ws/daemon: ");
    assert_eq!((why.level, why.from.as_str()), (Level::Warn, "hub_client"));
    assert!(why.text.to_lowercase().contains("refused"), "{}", why.text);
    // A line that tells of no failure.
    let info = line(&home.logs(), "machine m1, Gasho server ");
    assert_eq!(info.level, Level::Info);

    daemon.stop();
    let all = lines(&home.logs());
    let last = all.last().unwrap();
    assert!(
        last.text.starts_with(&format!("gasho-daemon {version} stopped")),
        "{}",
        last.text
    );
    for l in &all {
        assert!(l.at.len() == 24 && l.at.ends_with('Z'), "{}", l.at);
    }

    let stdout = home.stdout();
    assert!(stdout.contains(&started.text), "{stdout}");
    assert!(stdout.contains(&why.text), "{stdout}");
    assert!(!stdout.contains(&info.text), "{stdout}");
    assert!(stdout.lines().all(|l| l.contains(" [gasho-daemon] ")), "{stdout}");
}

// 完了の条件 6, for what is not hidden by its form: the name a session took from its conversation, which stdout shows.
#[test]
fn a_session_s_name_is_on_stdout_and_not_in_the_files_which_have_its_id() {
    let home = Home::new("name");
    let session = format!(
        r#"[{{"sessionId":"{SID}","terminal":"gasho-t-1","pid":1,"cwd":"{}","name":"{NAME}","launchedAt":1,"hibernated":{{"at":1}}}}]"#,
        home.0.display()
    );
    std::fs::write(home.0.join("gasho/managed.json"), session).unwrap();
    let mut daemon = home.run(|c| {
        c.stdout(Stdio::piped());
    });
    let stdout = daemon.0.stdout.take().unwrap();
    let said = thread::spawn(move || std::io::read_to_string(stdout).unwrap());
    let removed: Output = until("the session's removal", || {
        let out = home.command(&["session", "remove", SID]).output().unwrap();
        out.status.success().then_some(out)
    });
    assert!(removed.status.success());
    let kept = line(&home.logs(), "removed session ");
    assert!(kept.text.contains(SID), "{}", kept.text);
    daemon.stop();

    let said = said.join().unwrap();
    assert!(said.contains(&format!("removed session {NAME} ({SID})")), "{said}");
    for l in lines(&home.logs()) {
        assert!(!l.text.contains(NAME), "{}", l.text);
        assert!(!l.text.contains("tok-of-this-machine"), "{}", l.text);
    }
}

// Why a value does not fit quotes it, which may be anything that is in the file.
#[test]
fn a_stdout_that_is_a_file_has_a_failure_in_the_words_of_the_files_of_the_log_also_with_them_turned_off() {
    let home = Home::new("words");
    let accounts = format!(r#"{{"claude":{{"default":"home","accounts":"{NAME}"}}}}"#);
    std::fs::write(home.0.join("gasho/accounts.json"), &accounts).unwrap();
    let what = "; only the accounts of home are used ";
    let mut daemon = home.run(|_| {});
    let kept = line(&home.logs(), what).text;
    assert!(
        kept.contains(&format!("{what}… (a value that does not fit, at line 1 column ")),
        "{kept}"
    );
    daemon.stop();
    let stdout = home.stdout();
    assert!(stdout.contains(&kept), "{stdout}");
    assert!(!stdout.contains(NAME), "{stdout}");

    std::fs::write(home.0.join("gasho/accounts.json"), &accounts).unwrap();
    let mut daemon = home.run(|c| {
        c.env("GASHO_DAEMON_RUNLOG", "off");
    });
    // Also the lines that tell of no failure.
    let stdout = until("the lines on stdout", || {
        let stdout = home.stdout();
        (stdout.contains(what) && stdout.contains("machine m1, Gasho server ")).then_some(stdout)
    });
    daemon.stop();
    assert!(stdout.contains(&kept), "{stdout}");
    assert!(!home.stdout().contains(NAME), "{}", home.stdout());
}

#[test]
fn the_folder_can_be_given_or_turned_off_and_then_stdout_has_every_line() {
    let home = Home::new("folder");
    let there = home.0.join("elsewhere");
    let mut daemon = home.run(|c| {
        c.env("GASHO_DAEMON_RUNLOG", &there);
    });
    line(&there, "machine m1, Gasho server ");
    daemon.stop();
    assert!(!home.logs().exists());

    let mut daemon = home.run(|c| {
        c.env("GASHO_DAEMON_RUNLOG", "off");
    });
    until("the lines on stdout", || {
        home.stdout().contains("machine m1, Gasho server ").then_some(())
    });
    assert!(home.stdout().contains(" started ("), "{}", home.stdout());
    daemon.stop();
    assert!(!home.logs().exists());
}

// 完了の条件 5: as on a folder of another user.
#[test]
fn a_folder_that_cannot_be_made_stops_nothing() {
    let home = Home::new("no-folder");
    std::fs::write(home.0.join("gasho/logs"), "a file where the folder would be").unwrap();
    let mut daemon = home.run(|c| {
        c.stdout(File::create(home.0.join("stdout")).unwrap());
    });
    until("why the log cannot be written", || {
        home.stdout().contains("cannot be written").then_some(())
    });
    until("the connection's failure", || {
        home.stdout().contains("hub: cannot connect to ").then_some(())
    });
    assert!(daemon.0.try_wait().unwrap().is_none());
    daemon.stop();
}

#[test]
fn why_it_cannot_start_is_left() {
    let home = Home::new("incomplete");
    std::fs::write(home.0.join("gasho/daemon.json"), "{}").unwrap();
    let mut daemon = home.run(|_| {});
    assert!(!until("its end", || daemon.0.try_wait().unwrap()).success());
    let why = line(&home.logs(), "cannot start: ");
    assert_eq!(why.level, Level::Error);
    assert!(why.text.contains("daemon.json is incomplete"), "{}", why.text);
}

/// What `gasho-daemon logs` prints in Japan, and what it says on stderr.
fn logs(home: &Home, args: &[&str]) -> (String, String) {
    let mut c = home.command(&[&["logs"][..], args].concat());
    let o = c.env("TZ", "JST-9").output().unwrap();
    assert!(o.status.success(), "{o:?}");
    let text = |b| String::from_utf8(b).unwrap();
    (text(o.stdout), text(o.stderr))
}

// 完了の条件 6 of 4rtofl/Gasho.Daemon#638.
#[test]
fn the_log_is_printed_while_gasho_daemon_runs_and_once_it_has_stopped() {
    let home = Home::new("command");
    let mut daemon = home.run(|_| {});
    line(&home.logs(), "hub: cannot connect to ");
    assert!(logs(&home, &[]).0.contains(" info start: gasho-daemon "));
    daemon.stop();

    let all = lines(&home.logs());
    let printed = |l: &Line| line_text(l.at_ms().unwrap(), 9 * 3_600_000, l.level, &l.from, &l.text) + "\n";
    let want: String = all.iter().map(printed).collect();
    assert_eq!(logs(&home, &["--limit", "0"]), (want, String::new()));
    let want: String = all.iter().map(|l| l.to_json() + "\n").collect();
    assert_eq!(logs(&home, &["--limit", "0", "--json"]), (want, String::new()));
    let why = logs(&home, &["--level", "warn", "--grep", "CANNOT CONNECT", "--limit", "1"]).0;
    assert!(why.contains(" warn hub_client: hub: cannot connect to "), "{why}");
    let (none, said) = logs(&home, &["--since", "9999-01-01"]);
    assert_eq!(none, "");
    assert!(!said.is_empty());
    assert_eq!(lines(&home.logs()), all, "the command writes none");

    let wrong = home.command(&["logs", "--follow"]).output().unwrap();
    assert_eq!(wrong.status.code(), Some(1));
    let said = String::from_utf8(wrong.stderr).unwrap();
    assert!(said.contains("--follow") && said.contains("--since"), "{said}");
}

#[test]
fn the_command_reads_where_gasho_daemon_writes_and_says_when_nothing_is_there() {
    let home = Home::new("command-folder");
    let (none, said) = logs(&home, &[]);
    assert_eq!(none, "");
    assert!(said.contains(home.logs().to_str().unwrap()), "{said}");
    assert!(!home.logs().exists());

    let there = home.0.join("elsewhere");
    std::fs::create_dir(&there).unwrap();
    let line = r#"{"at":"2027-01-02T03:04:05.678Z","level":"info","from":"x","text":"one"}"#;
    std::fs::write(there.join("20270102-000.jsonl"), format!("{line}\n").repeat(5000)).unwrap();
    let env = home.0.join("gasho/daemon.env");
    std::fs::write(&env, format!("GASHO_DAEMON_RUNLOG={}\n", there.display())).unwrap();
    let (all, said) = logs(&home, &["--limit", "0"]);
    assert_eq!(all, "2027-01-02 12:04:05.678 info x: one\n".repeat(5000));
    assert_eq!(said, "");

    // As `| head`, which reads no more.
    let mut c = home.command(&["logs", "--limit", "0"]);
    let mut c = c.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    drop(c.stdout.take());
    let o = c.wait_with_output().unwrap();
    assert!(o.status.success() && o.stderr.is_empty(), "{o:?}");

    std::fs::write(&env, "GASHO_DAEMON_RUNLOG=off\n").unwrap();
    let (none, said) = logs(&home, &[]);
    assert_eq!(none, "");
    assert!(said.contains("turned off"), "{said}");
}

/// A folder for the command with one file, of `held`.
fn folder_with(home: &Home, name: &str, held: &str) -> PathBuf {
    let dir = home.0.join("elsewhere");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join(name), held).unwrap();
    dir
}

// With what the system knows of the time zones: log/src/logs/tests.rs has more of it.
#[test]
fn the_days_and_times_of_the_command_are_those_of_the_clocks_where_they_change() {
    let home = Home::new("zones");
    let times = [
        "2026-09-06T03:59:59.999Z",
        "2026-09-06T04:00:00.000Z",
        "2027-03-14T07:00:00.000Z",
        "2027-11-07T05:30:00.000Z",
        "2027-11-07T06:29:59.999Z",
        "2027-11-07T06:30:00.000Z",
    ];
    let line = |at: &&str| format!("{{\"at\":\"{at}\",\"level\":\"info\",\"from\":\"x\",\"text\":\"t\"}}\n");
    let dir = folder_with(&home, "20260906-000.jsonl", &times.iter().map(line).collect::<String>());
    // Not read for lines of long after it was written: that is at the end of 2027.
    let file = File::options()
        .write(true)
        .open(dir.join("20260906-000.jsonl"))
        .unwrap();
    file.set_modified(UNIX_EPOCH + Duration::from_secs(1_830_000_000))
        .unwrap();
    let run = |zone: &str, args: &[&str]| {
        let mut c = home.command(&[&["logs", "--json"][..], args].concat());
        c.env("TZ", zone).env("GASHO_DAEMON_RUNLOG", &dir).output().unwrap()
    };
    let (santiago, new_york) = ("America/Santiago", "America/New_York");
    for (zone, args, want) in [
        (santiago, ["--since", "2026-09-06"], &times[1..]),
        (santiago, ["--until", "2026-09-05"], &times[..1]),
        (new_york, ["--since", "2027-11-07 01:30"], &times[3..]),
        (new_york, ["--until", "2027-11-07 01:30"], &times[..5]),
    ] {
        let o = run(zone, &args);
        let want: String = want.iter().map(line).collect();
        assert_eq!(String::from_utf8_lossy(&o.stdout), want, "{zone} {args:?}: {o:?}");
    }
    let o = run(new_york, &["--since", "2027-03-14 02:30"]);
    assert_eq!((o.status.code(), o.stdout.len()), (Some(1), 0), "{o:?}");
}

#[test]
fn the_command_fails_when_no_file_can_be_read() {
    let home = Home::new("unreadable");
    let dir = folder_with(&home, "20270102-000.jsonl.gz", "not compressed");
    let o = home
        .command(&["logs"])
        .env("GASHO_DAEMON_RUNLOG", &dir)
        .output()
        .unwrap();
    assert_eq!((o.status.code(), o.stdout.len()), (Some(1), 0), "{o:?}");
    let said = String::from_utf8(o.stderr).unwrap();
    assert!(said.lines().count() == 1 && said.contains("20270102-000"), "{said}");
}
