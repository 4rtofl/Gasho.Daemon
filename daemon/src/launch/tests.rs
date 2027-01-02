// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// launch.test.ts, typing.test.ts, control.test.ts and worktrees.test.ts (4rtofl/Gasho.Legacy 91a86d8), for what this
// version does: the daemon against a fake terminal and a fake `claude` (a script that prints the agents in a file),
// with real processes standing in for Claude Code where one is signalled.
use std::process::{Child, Command, Stdio};

use super::*;
use crate::config::DaemonConfig;
use crate::orchestration::Isolation;
use crate::orchestration::access::{Access, Subtask};
use crate::screen::read_screen;
use crate::screen::tests::{
    PARAGRAPH, YES_AND_HOME, chrome_screen, mcp_screen, repl_screen, trust_screen_2_1_358, trust_screen_in,
};

mod in_use;
mod plugins;
mod trust;

const SID: &str = "11111111-2222-3333-4444-666666666666";
const HOST: &str = "/x/gasho-terminal-host";

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn own_pid() -> i64 {
    i64::from(std::process::id())
}

/// A folder of the test's own, with a fake `claude` that prints `agents.json`.
struct Fixture {
    _tmp: tempfile::TempDir,
    dir: PathBuf,
    folder: PathBuf,
    agents: PathBuf,
    claude_dir: PathBuf,
    claude: String,
}

fn fixture() -> Fixture {
    let tmp = tempfile::Builder::new().prefix("gasho-launch-").tempdir().unwrap();
    let dir = std::fs::canonicalize(tmp.path()).unwrap();
    let agents = dir.join("agents.json");
    std::fs::write(&agents, "[]").unwrap();
    let claude = dir.join("claude");
    crate::util::write_program(&claude, &format!("#!/bin/sh\ncat '{}'\n", agents.display()));
    let folder = dir.join("cloned");
    std::fs::create_dir(&folder).unwrap();
    let claude_dir = dir.join("claude-dir");
    std::fs::create_dir_all(claude_dir.join("sessions")).unwrap();
    Fixture {
        _tmp: tmp,
        folder,
        agents,
        claude_dir,
        claude: claude.to_string_lossy().into_owned(),
        dir,
    }
}

impl Fixture {
    fn config(&self) -> DaemonConfig {
        DaemonConfig {
            hub_url: "ws://127.0.0.1:1".into(),
            server: None,
            machine_id: "m".into(),
            token: "t".into(),
            direct: false,
            hook_port: 0,
            hook_secret: None,
            claude_dir: self.claude_dir.clone(),
            claude_bin: self.claude.clone(),
            // No Codex here (daemon/codex/tests.rs starts sessions of Codex).
            codex_bin: self.dir.join("no-codex").to_string_lossy().into_owned(),
            agy_bin: "/nonexistent/gasho-test-agy".into(),
            qwen_bin: "/nonexistent/gasho-test-qwen".into(),
            codex_acp_bin: "/nonexistent/gasho-test-codex-acp".into(),
            agy_hooks_file: self.dir.join("agy-hooks.json"),
            agy_home: self.dir.join("agy-home"),
            codex_home: None,
            accounts_dir: None,
            automations_dir: None,
            reactions_dir: self.dir.join("reactions"),
            poll_interval_ms: 60_000,
            state_dir: self.dir.clone(),
            plugin_data_dir: self.dir.join("plugin-data"),
            plugin_cache_dir: self.dir.join("plugin-cache"),
            run_plugins: false,
            gh_bin: "gh".into(),
            attachments_dir: self.dir.join("attachments"),
            claude_tmp_dir: self.dir.join("claude-tmp"),
            hibernate_after_ms: None,
            mock_home: None,
        }
    }

    /// A daemon whose sessions run in `terminals`, connected to a Gasho server that keeps what is sent.
    fn daemon(
        &self,
        terminals: Arc<dyn SessionTerminal>,
    ) -> (Arc<Daemon>, tokio::sync::mpsc::UnboundedReceiver<String>) {
        let mut launched = Launched::new(terminals, self.dir.join("managed.json"), HOST.into(), None);
        launched.enter_wait = Duration::from_millis(400);
        let (hub, sent) = crate::hub_client::connected();
        let d = Daemon::new(self.config(), launched, hub);
        d.state.lock().unwrap().can_launch = true;
        d.start_refreshing();
        (d, sent)
    }

    /// A daemon as `daemon` gives, that knows the program of Gasho's MCP server.
    fn daemon_with_mcp(
        &self,
        terminals: Arc<dyn SessionTerminal>,
    ) -> (Arc<Daemon>, tokio::sync::mpsc::UnboundedReceiver<String>) {
        let mut launched = Launched::new(terminals, self.dir.join("managed.json"), HOST.into(), None);
        launched.enter_wait = Duration::from_millis(400);
        launched.mcp_program = Some("/opt/gasho/current/gasho-daemon".into());
        let (hub, sent) = crate::hub_client::connected();
        let d = Daemon::new(self.config(), launched, hub);
        d.state.lock().unwrap().can_launch = true;
        d.start_refreshing();
        (d, sent)
    }

    fn write_agents(&self, rows: Value) {
        std::fs::write(&self.agents, rows.to_string()).unwrap();
    }

    /// Claude Code's file of the process `pid` (~/.claude/sessions/<pid>.json).
    fn registry(&self, pid: i64, v: Value) {
        std::fs::write(
            self.claude_dir.join("sessions").join(format!("{pid}.json")),
            v.to_string(),
        )
        .unwrap();
    }
}

/// The lists of sessions sent so far, by their ids and whether Gasho started them.
fn sessions_sent(sent: &mut tokio::sync::mpsc::UnboundedReceiver<String>) -> Vec<Vec<Value>> {
    let mut out = Vec::new();
    while let Ok(m) = sent.try_recv() {
        let v: Value = serde_json::from_str(&m).unwrap();
        if v["type"] == "sessions" {
            out.push(v["sessions"].as_array().unwrap().clone());
        }
    }
    out
}

/// A process standing in for Claude Code, reaped once it ends (so that it is gone, not a zombie). With `stays`, it
/// does not end on SIGTERM.
fn child(stays: bool) -> (i64, Arc<Mutex<Child>>) {
    child_running(if stays {
        "trap '' TERM; echo ready; while :; do sleep 1; done"
    } else {
        "echo ready; exec sleep 600"
    })
}

/// The same, running the shell's `script`, which says "ready" once it runs.
fn child_running(script: &str) -> (i64, Arc<Mutex<Child>>) {
    let mut c = Command::new("sh")
        .args(["-c", script])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut out = c.stdout.take().unwrap();
    let mut buf = [0u8; 6];
    std::io::Read::read_exact(&mut out, &mut buf).unwrap();
    let pid = i64::from(c.id());
    let c = Arc::new(Mutex::new(c));
    let reaper = c.clone();
    std::thread::spawn(move || {
        loop {
            if reaper.lock().unwrap().try_wait().ok().flatten().is_some() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    });
    (pid, c)
}

fn kill_child(c: &Arc<Mutex<Child>>) {
    let _ = c.lock().unwrap().kill();
}

async fn until(what: &str, f: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while Instant::now() < end {
        if f() {
            return;
        }
        sleep(Duration::from_millis(20)).await;
    }
    panic!("timed out waiting for {what}");
}

// ---- launching (launch.test.ts) ----

#[derive(Clone, Copy, Debug, PartialEq)]
enum Shown {
    Trust,
    Mcp,
    Chrome,
    Repl,
    Exited,
}

/// Claude Code starting in a folder it does not trust, as far as the daemon sees and drives it.
struct FakeStart {
    mcp: bool,
    chrome: bool,
    warnings: Vec<&'static str>,
    /// The lines of the folder of the git repository the folder is part of, in the trust question's box; none when it
    /// is in none.
    repository: Vec<&'static str>,
    /// The "Yes, …" of the trust question as Claude Code 2.1.358 asks it; none for the question as it was before.
    yes_2_1_358: Option<&'static str>,
    agents: PathBuf,
    folder: String,
    /// The name `claude agents` lists the session under, if any.
    listed_as: Option<&'static str>,
    /// Claude Code's file, written when `claude agents` prints nothing.
    registry: Option<PathBuf>,
    /// The PID the terminal answers with (this process's, else a child's), and what is written once it has started.
    pid: Mutex<i64>,
    shown: Mutex<Shown>,
    cursor: Mutex<usize>,
    chrome_shown: Mutex<bool>,
    keys: Mutex<Vec<String>>,
    started: Mutex<Vec<TerminalStart>>,
    killed: Mutex<Vec<String>>,
    /// Starts right at the prompt (the folder is trusted).
    trusted: bool,
    /// Starts at the trust question, whatever is on the screen before.
    asks: bool,
    /// No effort level on the line above the prompt box: Claude Code shows one only for a while after a change.
    quiet: bool,
    /// Claude Code's file (`registry`) has the session id without a state as soon as it starts.
    id_first: bool,
    /// Claude Code's file never has a state (as older ones wrote it).
    no_status: bool,
    /// The screen stays blank this long after the start, before its first dialog (or prompt box) is drawn.
    blank_for: Option<Duration>,
    blank_until: Mutex<Option<Instant>>,
}

impl FakeStart {
    fn new(f: &Fixture) -> FakeStart {
        FakeStart {
            mcp: false,
            chrome: false,
            warnings: Vec::new(),
            repository: Vec::new(),
            yes_2_1_358: None,
            agents: f.agents.clone(),
            folder: folder_of(f),
            listed_as: None,
            registry: None,
            pid: Mutex::new(own_pid()),
            shown: Mutex::new(Shown::Trust),
            cursor: Mutex::new(0),
            chrome_shown: Mutex::new(false),
            keys: Mutex::new(Vec::new()),
            started: Mutex::new(Vec::new()),
            killed: Mutex::new(Vec::new()),
            trusted: false,
            asks: false,
            quiet: false,
            id_first: false,
            no_status: false,
            blank_for: None,
            blank_until: Mutex::new(None),
        }
    }

    fn to(&self, mut state: Shown) {
        if state == Shown::Repl && self.chrome && !*self.chrome_shown.lock().unwrap() {
            *self.chrome_shown.lock().unwrap() = true;
            state = Shown::Chrome;
        }
        *self.shown.lock().unwrap() = state;
        // Once its prompt is up, `claude agents` lists the session, and Claude Code's file has its id.
        if state != Shown::Repl {
            return;
        }
        let pid = *self.pid.lock().unwrap();
        let mut row = json!({ "pid": pid, "sessionId": SID, "cwd": self.folder, "status": "idle" });
        if self.no_status {
            row.as_object_mut().unwrap().remove("status");
        }
        if let Some(name) = self.listed_as {
            row["name"] = json!(name);
        }
        match &self.registry {
            Some(r) => std::fs::write(r, row.to_string()).unwrap(),
            None => std::fs::write(&self.agents, json!([row]).to_string()).unwrap(),
        }
    }

    fn keys(&self) -> Vec<String> {
        self.keys.lock().unwrap().clone()
    }
}

impl SessionTerminal for FakeStart {
    fn start(&self, o: TerminalStart) -> BoxFuture<'_, Result<i64, String>> {
        self.started.lock().unwrap().push(o);
        *self.blank_until.lock().unwrap() = self.blank_for.map(|b| Instant::now() + b);
        let pid = *self.pid.lock().unwrap();
        if self.id_first
            && let Some(r) = &self.registry
        {
            std::fs::write(
                r,
                json!({ "pid": pid, "sessionId": SID, "cwd": self.folder }).to_string(),
            )
            .unwrap();
        }
        if self.trusted {
            self.to(Shown::Repl);
        }
        if self.asks {
            self.to(Shown::Trust);
        }
        Box::pin(async move { Ok(pid) })
    }

    fn screen<'a>(&'a self, _: &'a str) -> BoxFuture<'a, Result<Screen, String>> {
        let blank = self.blank_until.lock().unwrap().is_some_and(|t| Instant::now() < t);
        let text = match *self.shown.lock().unwrap() {
            _ if blank => String::new(),
            Shown::Trust => {
                let on_yes = *self.cursor.lock().unwrap() == 1;
                match self.yes_2_1_358 {
                    Some(yes) => trust_screen_2_1_358(on_yes, yes),
                    None => trust_screen_in(on_yes, &self.warnings, &self.repository),
                }
            }
            Shown::Mcp => mcp_screen(),
            Shown::Chrome => chrome_screen(),
            Shown::Repl if self.quiet => repl_screen(&[]).replace("◐ medium · /effort", ""),
            Shown::Repl => repl_screen(&[]),
            Shown::Exited => String::new(),
        };
        Box::pin(async move { Ok(read_screen(&text)) })
    }

    fn keys<'a>(&'a self, _: &'a str, keys: &'a [&'a str]) -> BoxFuture<'a, Result<(), String>> {
        for k in keys {
            self.keys.lock().unwrap().push(k.to_string());
            let shown = *self.shown.lock().unwrap();
            match (shown, *k) {
                (Shown::Trust, "Down") => *self.cursor.lock().unwrap() = 1,
                (Shown::Trust, "Up") => *self.cursor.lock().unwrap() = 0,
                (Shown::Trust, "Enter") => {
                    let yes = *self.cursor.lock().unwrap() == 1;
                    self.to(match (yes, self.mcp) {
                        (false, _) => Shown::Exited,
                        (true, true) => Shown::Mcp,
                        (true, false) => Shown::Repl,
                    });
                }
                (Shown::Trust, "Esc") => self.to(Shown::Exited),
                (Shown::Mcp | Shown::Chrome, "Esc" | "Enter") => self.to(Shown::Repl),
                _ => {}
            }
        }
        Box::pin(async { Ok(()) })
    }

    fn paste<'a>(&'a self, _: &'a str, _: &'a str) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    fn kill<'a>(&'a self, name: &'a str) -> BoxFuture<'a, ()> {
        self.killed.lock().unwrap().push(name.to_string());
        *self.shown.lock().unwrap() = Shown::Exited;
        Box::pin(async {})
    }

    fn live(&self) -> BoxFuture<'_, indexmap::IndexMap<String, crate::terminal::HostHello>> {
        Box::pin(async { indexmap::IndexMap::new() })
    }

    fn zellij_sessions(&self) -> BoxFuture<'_, HashSet<String>> {
        Box::pin(async { HashSet::new() })
    }

    fn use_zellij(&self, _: &str) {}
}

fn folder_of(f: &Fixture) -> String {
    f.folder.to_string_lossy().into_owned()
}

/// `--settings` among the arguments Claude Code was started with.
fn settings_of(args: &[String]) -> Value {
    let at = args.iter().position(|a| a == "--settings").unwrap();
    serde_json::from_str(&args[at + 1]).unwrap()
}

#[test]
fn without_trust_the_launch_stops_at_the_question_nothing_is_pressed_and_claude_codes_warnings_come_back() {
    rt().block_on(async {
        let f = fixture();
        let mut fake = FakeStart::new(&f);
        fake.warnings = vec![
            " ⚠ This folder pre-approves 1 tool permission in\n .claude/settings.json:\n   Bash(ls:*)\n These will apply without asking. Only proceed if\n you trust this configuration.",
        ];
        let fake = Arc::new(fake);
        let (d, _) = f.daemon(fake.clone());
        let r = d.launch(&folder_of(&f), Some("clone-test"), false, None, false, None, None, None).await;
        assert!(!r.ok);
        assert_eq!(r.needs_trust, Some(true));
        assert!(r.error.unwrap().contains("まだ Claude Code に信頼されていません"));
        assert_eq!(
            r.trust_warnings.unwrap(),
            ["⚠ This folder pre-approves 1 tool permission in .claude/settings.json: Bash(ls:*) These will apply without asking. Only proceed if you trust this configuration."]
        );
        assert!(fake.keys().is_empty());
        assert_eq!(fake.killed.lock().unwrap().len(), 1);
        assert!(!d.managed().has(SID));
    });
}

#[test]
fn with_trust_a_folder_in_a_git_repository_is_trusted_with_its_repository_and_the_session_starts() {
    rt().block_on(async {
        let f = fixture();
        let mut fake = FakeStart::new(&f);
        fake.repository = vec!["/home/u/.config"];
        let fake = Arc::new(fake);
        let (d, _) = f.daemon(fake.clone());
        let r = d
            .launch(&folder_of(&f), Some("clone-test"), true, None, false, None, None, None)
            .await;
        assert!(r.ok, "{:?}", r.error);
        assert_eq!(fake.keys(), ["Down", "Enter"]);
        assert!(fake.killed.lock().unwrap().is_empty());
    });
}

/// Claude Code 2.1.358 in a git worktree it does not trust, with `yes` as the lower choice of its question.
fn trust_question_of_2_1_358(f: &Fixture, yes: &'static str) -> Arc<FakeStart> {
    let mut fake = FakeStart::new(f);
    fake.yes_2_1_358 = Some(yes);
    Arc::new(fake)
}

#[test]
fn with_trust_the_question_of_claude_code_2_1_358_is_answered_with_one_yes_and_the_session_starts() {
    rt().block_on(async {
        let f = fixture();
        let fake = trust_question_of_2_1_358(&f, "Yes, I trust this repository");
        let (d, _) = f.daemon(fake.clone());
        let r = d
            .launch(&folder_of(&f), Some("信頼する所"), true, None, false, None, None, None)
            .await;
        assert!(r.ok, "{:?}", r.error);
        assert_eq!(r.session_id.as_deref(), Some(SID));
        // On stdout as before, and by its terminal in the files of the log (4rtofl/Gasho.Daemon#637).
        let told = format!(": trusted {} in Claude Code, as asked from Gasho", folder_of(&f));
        assert_eq!(crate::util::shown_with(&told), [format!("\"信頼する所\"{told}")]);
        let kept = crate::util::kept_with(&told);
        assert!(kept.len() == 1 && kept[0].starts_with("\"…\" (gasho-…-"), "{kept:?}");
        assert_eq!(fake.keys(), ["Down", "Enter"]);
        assert!(fake.killed.lock().unwrap().is_empty());
    });
}

#[test]
fn without_trust_the_launch_stops_at_the_question_of_claude_code_2_1_358_and_nothing_is_pressed() {
    rt().block_on(async {
        let f = fixture();
        let fake = trust_question_of_2_1_358(&f, "Yes, I trust this repository");
        let (d, _) = f.daemon(fake.clone());
        let r = d
            .launch(&folder_of(&f), Some("clone-test"), false, None, false, None, None, None)
            .await;
        assert!(!r.ok);
        assert_eq!(r.needs_trust, Some(true));
        assert!(r.error.unwrap().contains("まだ Claude Code に信頼されていません"));
        assert_eq!(
            r.trust_warnings.unwrap(),
            [
                "/home/u/src/Foo",
                "Opened from /home/u/src/Foo-worktrees/79-x",
                "Files here can run code without asking.",
            ]
        );
        assert!(fake.keys().is_empty());
        assert_eq!(fake.killed.lock().unwrap().len(), 1);
        assert!(!d.managed().has(SID));
    });
}

#[test]
fn a_question_that_would_also_trust_the_home_folder_is_not_answered_even_with_trust_and_the_error_says_why() {
    rt().block_on(async {
        // The second as a pane too narrow for the choice wraps it.
        for yes in [YES_AND_HOME, "Yes, I trust this repository\n   and my home folder"] {
            for trust in [true, false] {
                let f = fixture();
                let fake = trust_question_of_2_1_358(&f, yes);
                let (d, _) = f.daemon(fake.clone());
                let r = d
                    .launch(&folder_of(&f), Some("clone-test"), trust, None, false, None, None, None)
                    .await;
                assert!(!r.ok);
                let error = r.error.unwrap();
                if trust {
                    assert_eq!(r.needs_trust, None);
                    assert!(error.contains("ホームのフォルダー"), "{error}");
                } else {
                    assert_eq!(r.needs_trust, Some(true));
                    assert!(error.contains("まだ Claude Code に信頼されていません"), "{error}");
                    assert_eq!(r.trust_warnings.unwrap().len(), 3);
                }
                assert!(fake.keys().is_empty());
                assert_eq!(fake.killed.lock().unwrap().len(), 1);
                assert!(!d.managed().has(SID));
            }
        }
    });
}

#[test]
fn with_trust_the_cursor_is_moved_to_yes_before_the_one_enter_and_the_session_starts() {
    rt().block_on(async {
        let f = fixture();
        let fake = Arc::new(FakeStart::new(&f));
        let (d, _) = f.daemon(fake.clone());
        let r = d
            .launch(&folder_of(&f), Some("clone-test"), true, None, false, None, None, None)
            .await;
        assert!(r.ok, "{:?}", r.error);
        assert_eq!(r.session_id.as_deref(), Some(SID));
        assert_eq!(r.warning, None);
        assert_eq!(fake.keys(), ["Down", "Enter"]);
        assert!(fake.killed.lock().unwrap().is_empty());
        assert_eq!(d.managed().get(SID).unwrap().cwd, folder_of(&f));
        // Claude Code runs with Remote Control in the folder, in a terminal named after the session, and its status
        // line is the relay that reports the context window and the plan's limits.
        let started = fake.started.lock().unwrap().clone();
        assert_eq!(started.len(), 1);
        let s = &started[0];
        assert_eq!(s.args[..2], ["--remote-control=clone-test", "--settings"]);
        let mut hooks = guard_hooks(&[HOST.into(), "worktree-guard-hook".into()]);
        hooks.extend(crate::session_args::question_hooks(
            &[HOST.into(), "question-hook".into()],
            &f.dir.join("hooks-0.sock"),
        ));
        hooks.extend(crate::session_args::prompt_hooks(
            &[HOST.into(), "prompt-hook".into()],
            &f.dir.join("hooks-0.sock"),
        ));
        assert_eq!(
            settings_of(&s.args),
            json!({
                "hooks": hooks,
                "fastModePerSessionOptIn": true,
                "statusLine": { "type": "command", "command": format!("'{HOST}' 'statusline-relay'") },
            })
        );
        assert_eq!(s.file, f.claude);
        assert_eq!(
            s.env.get("GASHO_HOOK_SOCKET").map(PathBuf::from),
            Some(f.dir.join("hooks-0.sock"))
        );
        assert_eq!(s.env.get("GASHO_STATUSLINE_COMMAND"), None);
        // Its temporary files go to the daemon's own folder.
        assert_eq!(
            s.env.get("CLAUDE_CODE_TMPDIR").map(PathBuf::from),
            Some(f.dir.join("claude-tmp"))
        );
        assert_eq!(s.env.get("TERM").map(String::as_str), Some("xterm-256color"));
        // The account "home": Claude Code's own folder, not named (it would move .claude.json).
        assert_eq!(s.env.get("CLAUDE_CONFIG_DIR"), None);
        // The rule about worktrees, without the plugin when it is not beside gasho-daemon.
        assert_eq!(s.args[s.args.len() - 2], "--append-system-prompt");
        assert!(!s.args.iter().any(|a| a == "--plugin-dir"));
        assert_eq!(s.cwd, folder_of(&f));
        assert!(
            regex::Regex::new("^gasho-clone-test-[0-9a-f]{4}$")
                .unwrap()
                .is_match(&s.name),
            "{}",
            s.name
        );
        assert_eq!(d.managed().get(SID).unwrap().terminal, s.name);
        // Saved as the TypeScript gasho-daemon saves it.
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(f.dir.join("managed.json")).unwrap()).unwrap();
        assert_eq!(saved[0]["sessionId"], SID);
        assert_eq!(saved[0]["terminal"], json!(s.name));
        assert_eq!(saved[0]["pid"], json!(own_pid()));
        assert!(saved[0].get("autoName").is_none());
    });
}

#[test]
fn with_claude_agents_printing_nothing_the_session_starts_with_the_id_in_claude_codes_file() {
    rt().block_on(async {
        let f = fixture();
        crate::util::write_program(Path::new(&f.claude), "#!/bin/sh\n");
        let mut fake = FakeStart::new(&f);
        fake.registry = Some(f.claude_dir.join("sessions").join(format!("{}.json", own_pid())));
        let fake = Arc::new(fake);
        let (d, _) = f.daemon(fake.clone());
        let r = d
            .launch(&folder_of(&f), Some("clone-test"), true, None, false, None, None, None)
            .await;
        assert_eq!(r.session_id.as_deref(), Some(SID), "{:?}", r.error);
        assert!(fake.killed.lock().unwrap().is_empty());
        assert_eq!(d.managed().get(SID).unwrap().cwd, folder_of(&f));
    });
}

#[test]
fn a_claude_code_whose_file_has_its_id_and_state_at_once_is_launched_within_200_ms() {
    rt().block_on(async {
        let f = fixture();
        crate::util::write_program(Path::new(&f.claude), "#!/bin/sh\n");
        let mut fake = FakeStart::new(&f);
        fake.trusted = true;
        fake.registry = Some(f.claude_dir.join("sessions").join(format!("{}.json", own_pid())));
        let fake = Arc::new(fake);
        let (d, _) = f.daemon(fake.clone());
        let at = Instant::now();
        let r = d
            .launch(&folder_of(&f), Some("clone-test"), false, None, false, None, None, None)
            .await;
        let took = at.elapsed();
        assert_eq!(r.session_id.as_deref(), Some(SID), "{:?}", r.error);
        assert!(took <= Duration::from_millis(200), "{took:?}");
        assert!(fake.keys().is_empty());
    });
}

/// Claude Code's file has the session id, but not yet its state, before the question whether to trust the folder is
/// drawn.
fn id_before_the_trust_question(f: &Fixture) -> Arc<FakeStart> {
    let mut fake = FakeStart::new(f);
    fake.registry = Some(f.claude_dir.join("sessions").join(format!("{}.json", own_pid())));
    fake.id_first = true;
    fake.blank_for = Some(Duration::from_millis(300));
    Arc::new(fake)
}

#[test]
fn while_claude_codes_file_has_the_id_without_a_state_the_launch_goes_on_and_answers_the_trust_question_with_one_yes() {
    rt().block_on(async {
        let f = fixture();
        crate::util::write_program(Path::new(&f.claude), "#!/bin/sh\n");
        let fake = id_before_the_trust_question(&f);
        let (d, _) = f.daemon(fake.clone());
        let r = d
            .launch(&folder_of(&f), Some("clone-test"), true, None, false, None, None, None)
            .await;
        assert_eq!(r.session_id.as_deref(), Some(SID), "{:?}", r.error);
        assert_eq!(fake.keys(), ["Down", "Enter"]);
        assert!(fake.killed.lock().unwrap().is_empty());
    });
}

#[test]
fn while_claude_codes_file_has_the_id_without_a_state_a_launch_without_trust_still_stops_at_the_trust_question() {
    rt().block_on(async {
        let f = fixture();
        crate::util::write_program(Path::new(&f.claude), "#!/bin/sh\n");
        let fake = id_before_the_trust_question(&f);
        let (d, _) = f.daemon(fake.clone());
        let r = d
            .launch(&folder_of(&f), Some("clone-test"), false, None, false, None, None, None)
            .await;
        assert!(!r.ok);
        assert_eq!(r.needs_trust, Some(true));
        assert!(r.error.unwrap().contains("まだ Claude Code に信頼されていません"));
        assert!(fake.keys().is_empty());
        assert_eq!(fake.killed.lock().unwrap().len(), 1);
        assert!(!d.managed().has(SID));
    });
}

#[test]
fn a_claude_code_whose_file_never_has_a_state_is_still_launched_with_the_id_in_it() {
    rt().block_on(async {
        let f = fixture();
        crate::util::write_program(Path::new(&f.claude), "#!/bin/sh\n");
        let mut fake = FakeStart::new(&f);
        fake.trusted = true;
        fake.no_status = true;
        fake.registry = Some(f.claude_dir.join("sessions").join(format!("{}.json", own_pid())));
        let fake = Arc::new(fake);
        let (d, _) = f.daemon(fake.clone());
        let r = d
            .launch(&folder_of(&f), Some("clone-test"), false, None, false, None, None, None)
            .await;
        assert_eq!(r.session_id.as_deref(), Some(SID), "{:?}", r.error);
        assert!(fake.killed.lock().unwrap().is_empty());
    });
}

#[test]
fn while_claude_codes_file_has_no_id_claude_agents_is_started_after_a_second_and_then_once_in_half_a_second_at_most() {
    rt().block_on(async {
        let f = fixture();
        let calls = f.dir.join("calls");
        crate::util::write_program(
            Path::new(&f.claude),
            &format!(
                "#!/bin/sh\ndate +%s%N >> '{}'\ncat '{}'\n",
                calls.display(),
                f.agents.display()
            ),
        );
        let mut fake = FakeStart::new(&f);
        fake.trusted = true;
        // Claude Code's file is never written: only the list has the session, from 2.6 s on.
        fake.registry = Some(f.claude_dir.join("sessions").join("none.json"));
        let fake = Arc::new(fake);
        let (d, _) = f.daemon(fake.clone());
        let row = json!([{ "pid": own_pid(), "sessionId": SID, "cwd": folder_of(&f), "status": "idle" }]);
        let agents = f.agents.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(2600));
            std::fs::write(agents, row.to_string()).unwrap();
        });
        let ns = || {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        };
        fake.to(Shown::Repl);
        let begun = ns();
        let started = d
            .claude_listed("t", own_pid(), &folder_of(&f), "clone-test", &ClaudeStart::default())
            .await;
        assert_eq!(started.ok().map(|s| s.session_id).as_deref(), Some(SID));
        let at: Vec<u128> = std::fs::read_to_string(&calls)
            .unwrap()
            .lines()
            .map(|l| l.trim().parse().unwrap())
            .collect();
        assert!(at.len() >= 2, "{at:?}");
        assert!(
            at[0] >= begun + 1_000_000_000,
            "first after {} ms",
            at[0].saturating_sub(begun) / 1_000_000
        );
        for w in at.windows(2) {
            assert!(
                w[1] - w[0] >= 400_000_000,
                "again after {} ms",
                (w[1] - w[0]) / 1_000_000
            );
        }
    });
}

#[test]
fn a_claude_code_that_ends_before_it_has_a_session_id_fails_the_launch_and_its_terminal_is_closed() {
    rt().block_on(async {
        let f = fixture();
        crate::util::write_program(Path::new(&f.claude), "#!/bin/sh\n");
        let mut fake = FakeStart::new(&f);
        fake.registry = Some(f.claude_dir.join("sessions").join("none.json"));
        let (pid, c) = child(false);
        *fake.pid.lock().unwrap() = pid;
        let fake = Arc::new(fake);
        let (d, _) = f.daemon(fake.clone());
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(1500));
            let _ = c.lock().unwrap().kill();
        });
        let r = d
            .launch(&folder_of(&f), Some("clone-test"), true, None, false, None, None, None)
            .await;
        assert!(!r.ok);
        assert!(r.error.unwrap().contains("時間内にセッションを確認できませんでした"));
        assert_eq!(fake.killed.lock().unwrap().len(), 1);
        assert!(!d.managed().has(SID));
    });
}

#[test]
fn the_status_line_the_user_set_up_for_the_folder_keeps_running_through_the_relay() {
    rt().block_on(async {
        let f = fixture();
        std::fs::create_dir(f.folder.join(".claude")).unwrap();
        std::fs::write(
            f.folder.join(".claude").join("settings.json"),
            r#"{"statusLine":{"type":"command","command":"./line.sh","padding":0}}"#,
        )
        .unwrap();
        let fake = Arc::new(FakeStart::new(&f));
        let (d, _) = f.daemon(fake.clone());
        assert!(
            d.launch(&folder_of(&f), Some("clone-test"), true, None, false, None, None, None)
                .await
                .ok
        );
        let s = fake.started.lock().unwrap()[0].clone();
        assert_eq!(settings_of(&s.args)["statusLine"]["padding"], json!(0));
        assert_eq!(
            s.env.get("GASHO_STATUSLINE_COMMAND").map(String::as_str),
            Some("./line.sh")
        );
    });
}

#[test]
fn the_question_about_the_folders_mcp_servers_that_follows_is_answered_with_esc_and_the_launch_says_so() {
    rt().block_on(async {
        let f = fixture();
        let mut fake = FakeStart::new(&f);
        fake.mcp = true;
        let fake = Arc::new(fake);
        let (d, _) = f.daemon(fake.clone());
        let r = d
            .launch(&folder_of(&f), None, true, None, false, None, None, None)
            .await;
        assert_eq!(r.session_id.as_deref(), Some(SID));
        assert!(
            r.warning
                .unwrap()
                .contains("MCP サーバーは、使わない設定にして起動しました")
        );
        assert_eq!(fake.keys(), ["Down", "Enter", "Esc"]);
        // Without a name: "<folder>-gasho" until the first message names it.
        let m = d.managed().get(SID).unwrap().clone();
        assert_eq!(m.name, "cloned-gasho");
        assert!(m.auto_name);
    });
}

#[test]
fn with_chrome_claude_code_starts_with_chrome_its_explanation_is_closed_with_enter_and_the_session_keeps_it() {
    rt().block_on(async {
        let f = fixture();
        let mut fake = FakeStart::new(&f);
        fake.chrome = true;
        let fake = Arc::new(fake);
        let (d, _) = f.daemon(fake.clone());
        let r = d
            .launch(
                &folder_of(&f),
                Some("browse"),
                true,
                Some(AgentKind::Claude),
                true,
                None,
                None,
                None,
            )
            .await;
        assert_eq!(r.session_id.as_deref(), Some(SID));
        assert_eq!(fake.keys(), ["Down", "Enter", "Enter"]);
        assert_eq!(
            fake.started.lock().unwrap()[0].args[..2],
            ["--remote-control=browse", "--chrome"]
        );
        assert!(d.managed().get(SID).unwrap().chrome);
        assert_eq!(d.control_sessions()[0]["chrome"], json!(true));
    });
}

#[test]
fn without_chrome_claude_code_starts_as_before_and_an_explanation_of_claude_in_chrome_is_not_answered() {
    rt().block_on(async {
        let f = fixture();
        let fake = Arc::new(FakeStart::new(&f));
        let (d, _) = f.daemon(fake.clone());
        assert!(
            d.launch(&folder_of(&f), Some("plain"), true, None, false, None, None, None)
                .await
                .ok
        );
        let args = fake.started.lock().unwrap()[0].args.clone();
        assert!(!args.iter().any(|a| a == "--chrome" || a == "--effort"));
        assert!(!d.managed().get(SID).unwrap().chrome);
        assert!(d.control_sessions()[0].get("chrome").is_none());
        assert_eq!(fake.keys(), ["Down", "Enter"]);
    });
}

#[test]
fn a_chat_of_claude_code_starts_with_web_tools_only_and_is_marked_saved_and_its_folder_remembered() {
    rt().block_on(async {
        let f = fixture();
        let fake = Arc::new(FakeStart::new(&f));
        let (d, _) = f.daemon(fake.clone());
        let r = d
            .launch_with_profile(
                &folder_of(&f),
                Some("天気"),
                Trust::Yes,
                Some(AgentKind::Claude),
                false,
                None,
                None,
                None,
                Some(SessionProfile::Chat),
                None,
                StartOptions::default(),
                None,
            )
            .await;
        assert_eq!(r.session_id.as_deref(), Some(SID), "{r:?}");
        let args = fake.started.lock().unwrap()[0].args.clone();
        assert_eq!(args[0], "--remote-control=天気");
        for a in crate::chat::claude_chat_args(None, true) {
            assert!(args.contains(&a), "{a} in {args:?}");
        }
        // No plugin with the skill to start sessions, no rule about worktrees.
        assert!(
            !args
                .iter()
                .any(|a| a == "--plugin-dir" || a == "--append-system-prompt")
        );
        assert!(d.managed().get(SID).unwrap().is_chat());
        assert_eq!(d.control_sessions()[0]["profile"], "chat");
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(f.dir.join("managed.json")).unwrap()).unwrap();
        assert_eq!(saved[0]["profile"], "chat");
        let folders: Value =
            serde_json::from_str(&std::fs::read_to_string(f.dir.join("chat-folders.json")).unwrap()).unwrap();
        assert_eq!(folders, json!([folder_of(&f)]));
    });
}

// 4rtofl/Gasho.Epic#1002
#[test]
fn a_chat_of_claude_code_has_read_held_to_its_attachments_and_other_sessions_do_not() {
    rt().block_on(async {
        // 4rtofl/Gasho.Daemon#343: with no Beta feature to enable.
        for profile in [Some(SessionProfile::Chat), None] {
            let f = fixture();
            let fake = Arc::new(FakeStart::new(&f));
            let (d, _) = f.daemon(fake.clone());
            let chat = profile.is_some();
            let r = d
                .launch_with_profile(
                    &folder_of(&f),
                    Some("添付"),
                    Trust::Yes,
                    Some(AgentKind::Claude),
                    false,
                    None,
                    None,
                    None,
                    profile,
                    None,
                    StartOptions::default(),
                    None,
                )
                .await;
            assert_eq!(r.session_id.as_deref(), Some(SID), "{r:?}");
            let args = fake.started.lock().unwrap()[0].args.clone();
            let settings = settings_of(&args);
            let reads = chat;
            assert_eq!(d.managed().get(SID).unwrap().reads_attachments, reads);
            assert_eq!(args.iter().any(|a| a == "--tools=WebSearch,WebFetch,Read"), reads);
            // Nothing allows Read but the hook.
            assert!(
                !args
                    .iter()
                    .any(|a| a.starts_with("--allowedTools") && a.contains("Read"))
            );
            let before_tools = if reads {
                crate::session_args::chat_read_hooks(
                    &[HOST.into(), "chat-read-hook".into()],
                    &f.dir.join("attachments"),
                )
            } else {
                guard_hooks(&[HOST.into(), "worktree-guard-hook".into()])
            };
            assert_eq!(settings["hooks"]["PreToolUse"], before_tools["PreToolUse"]);
            // The person's own setting to run no hook does not take the chat's away.
            assert_eq!(settings.get("disableAllHooks"), reads.then_some(&json!(false)));
            assert!(settings["hooks"]["PermissionRequest"].is_array());
        }
    });
}

#[test]
fn an_ordinary_session_starts_as_before() {
    rt().block_on(async {
        let f = fixture();
        let fake = Arc::new(FakeStart::new(&f));
        let (d, _) = f.daemon(fake.clone());
        assert!(
            d.launch(&folder_of(&f), Some("plain"), true, None, false, None, None, None)
                .await
                .ok
        );
        let args = fake.started.lock().unwrap()[0].args.clone();
        assert!(
            !args
                .iter()
                .any(|a| a.starts_with("--tools") || a.starts_with("--allowedTools") || a == "--strict-mcp-config")
        );
        assert!(args.iter().any(|a| a == "--append-system-prompt"));
        assert!(!d.managed().get(SID).unwrap().is_chat());
        assert!(d.control_sessions()[0].get("profile").is_none());
        assert!(!f.dir.join("chat-folders.json").exists());
    });
}

#[test]
fn a_session_started_in_a_folder_a_chat_was_started_in_before_a_restart_is_a_chat_too() {
    rt().block_on(async {
        let f = fixture();
        std::fs::write(f.dir.join("chat-folders.json"), json!([folder_of(&f)]).to_string()).unwrap();
        let fake = Arc::new(FakeStart::new(&f));
        let (d, _) = f.daemon(fake.clone());
        assert!(
            d.launch(&folder_of(&f), Some("plain"), true, None, false, None, None, None)
                .await
                .ok
        );
        let args = fake.started.lock().unwrap()[0].args.clone();
        assert!(args.contains(&"--strict-mcp-config".to_string()), "{args:?}");
        assert!(d.managed().get(SID).unwrap().is_chat());
    });
}

#[test]
fn a_chat_is_never_started_with_claude_in_chrome_or_with_a_profile_this_version_does_not_know() {
    rt().block_on(async {
        let f = fixture();
        let fake = Arc::new(FakeStart::new(&f));
        let (d, _) = f.daemon(fake.clone());
        let launch = |agent, chrome, profile| {
            let d = d.clone();
            let folder = folder_of(&f);
            async move {
                d.launch_with_profile(
                    &folder,
                    None,
                    Trust::Yes,
                    agent,
                    chrome,
                    None,
                    None,
                    None,
                    Some(profile),
                    None,
                    StartOptions::default(),
                    None,
                )
                .await
            }
        };
        let r = launch(None, true, SessionProfile::Chat).await;
        assert!(r.error.unwrap().contains("Claude in Chrome"));
        let r = launch(None, false, SessionProfile::Unrecognized).await;
        assert!(r.error.unwrap().contains("gasho-daemon を更新してください"));
        assert!(fake.started.lock().unwrap().is_empty());
        assert!(!f.dir.join("chat-folders.json").exists());
    });
}

#[test]
fn with_a_model_and_an_effort_level_claude_code_starts_with_model_before_effort() {
    rt().block_on(async {
        let f = fixture();
        let fake = Arc::new(FakeStart::new(&f));
        let (d, _) = f.daemon(fake.clone());
        let r = d
            .launch(
                &folder_of(&f),
                Some("deep"),
                true,
                None,
                false,
                Some("high"),
                None,
                None,
            )
            .await;
        assert!(r.ok);
        assert_eq!(
            fake.started.lock().unwrap()[0].args[..3],
            ["--remote-control=deep", "--effort", "high"]
        );
        d.managed().remove(SID);
        *fake.shown.lock().unwrap() = Shown::Trust;
        let r = d
            .launch(
                &folder_of(&f),
                Some("tuned"),
                true,
                None,
                false,
                Some("high"),
                Some("opus"),
                None,
            )
            .await;
        assert!(r.ok);
        assert_eq!(
            fake.started.lock().unwrap()[1].args[..5],
            ["--remote-control=tuned", "--model", "opus", "--effort", "high"]
        );
    });
}

#[test]
fn a_session_started_with_an_effort_level_has_it_before_the_first_reply_until_the_transcript_records_another() {
    rt().block_on(async {
        let f = fixture();
        let fake = Arc::new(FakeStart {
            quiet: true,
            ..FakeStart::new(&f)
        });
        let (d, mut sent) = f.daemon(fake.clone());
        let effort = || d.state.lock().unwrap().tracked.get(SID).and_then(|i| i.effort);
        let r = d
            .launch(
                &folder_of(&f),
                Some("deep"),
                true,
                None,
                false,
                Some("high"),
                None,
                None,
            )
            .await;
        assert!(r.ok);
        // Neither the transcript (not written before the first message) nor the screen says it: the launch's does.
        assert_eq!(effort(), Some(EffortLevel::High));
        let told = sessions_sent(&mut sent);
        assert_eq!(told.last().unwrap()[0]["effort"], "high");
        // Kept for after /clear, as one the transcript records is.
        assert_eq!(d.managed().get(SID).unwrap().effort(), Some("high"));
        d.refresh_wait().await;
        assert_eq!(effort(), Some(EffortLevel::High));
        // The first reply was made with another one (a change before it): the transcript's goes first.
        // Where Claude Code writes it: in the folder it makes of the session's folder.
        let project = f
            .claude_dir
            .join("projects")
            .join(crate::history::project_dir_name(&folder_of(&f)));
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(
            project.join(format!("{SID}.jsonl")),
            format!(
                "{}\n",
                json!({"type": "assistant", "uuid": "a1", "effort": "medium", "message": {"model": "claude-opus-5-5", "content": [{"type": "text", "text": "はい"}]}})
            ),
        )
        .unwrap();
        // Written after it was first seen: streamed from its start.
        d.refresh_wait().await;
        d.poll_tails().await;
        assert_eq!(effort(), Some(EffortLevel::Medium));
    });
}

#[test]
fn a_session_started_without_an_effort_level_has_none_until_the_transcript_or_the_screen_says_one() {
    rt().block_on(async {
        let f = fixture();
        let fake = Arc::new(FakeStart {
            quiet: true,
            ..FakeStart::new(&f)
        });
        let (d, _) = f.daemon(fake.clone());
        let r = d
            .launch(&folder_of(&f), Some("plain"), true, None, false, None, None, None)
            .await;
        assert!(r.ok);
        d.refresh_wait().await;
        let info = d.state.lock().unwrap().tracked.get(SID).cloned().unwrap();
        assert_eq!(info.effort, None);
        assert_eq!(d.managed().get(SID).unwrap().effort(), None);
    });
}

#[test]
fn codex_is_never_started_with_claude_in_chrome_nor_where_it_is_not_installed() {
    rt().block_on(async {
        let f = fixture();
        let fake = Arc::new(FakeStart::new(&f));
        let (d, _) = f.daemon(fake.clone());
        let r = d
            .launch(
                &folder_of(&f),
                Some("x"),
                true,
                Some(AgentKind::Codex),
                true,
                None,
                None,
                None,
            )
            .await;
        assert!(r.error.unwrap().contains("Claude Code のセッションでだけ"));
        let r = d
            .launch(
                &folder_of(&f),
                Some("x"),
                true,
                Some(AgentKind::Codex),
                false,
                None,
                None,
                None,
            )
            .await;
        assert_eq!(
            r.error.as_deref(),
            Some("この working server には Codex が入っていません。")
        );
        assert!(fake.started.lock().unwrap().is_empty());
        let r = d
            .launch("/nonexistent/folder", Some("x"), true, None, false, None, None, None)
            .await;
        assert!(r.error.unwrap().contains("フォルダーがありません"));
    });
}

#[test]
fn a_launch_from_another_session_remembers_it_as_the_parent_by_the_id_it_has_now() {
    rt().block_on(async {
        let f = fixture();
        let fake = Arc::new(FakeStart::new(&f));
        let (d, _) = f.daemon(fake.clone());
        let parent_cwd = f.dir.to_string_lossy().into_owned();
        let mut parent = ManagedSession::new("parent-now", "t-p", own_pid(), &parent_cwd, "parent");
        parent.previous_ids = Some(vec!["parent-before".into()]);
        d.managed().add(parent);
        let r = d
            .launch(
                &folder_of(&f),
                Some("child"),
                true,
                None,
                false,
                None,
                None,
                Some("parent-before"),
            )
            .await;
        assert!(r.ok);
        let expected = SessionParent {
            session_id: "parent-now".into(),
            cwd: parent_cwd.clone(),
        };
        assert_eq!(d.managed().get(SID).unwrap().launched_by.as_ref(), Some(&expected));
        // The parent goes on under a new id (/clear): the child names it by that one.
        d.managed().rekey("parent-now", "parent-later");
        let listed = d.control_sessions();
        let child = listed.iter().find(|s| s["sessionId"] == SID).unwrap();
        assert_eq!(child["launchedBy"], "parent-later");
        let sent = d.launched_view(vec![SessionInfo {
            session_id: SID.into(),
            ..serde_json::from_value(
                json!({ "sessionId": SID, "cwd": "/x", "status": "idle", "rcMode": "none", "prLinks": [] }),
            )
            .unwrap()
        }]);
        assert_eq!(sent[0].launched_by.as_ref().unwrap().session_id, "parent-later");
        // Once Gasho no longer keeps the parent, it stays as it was remembered.
        d.managed().remove("parent-later");
        let listed = d.control_sessions();
        assert_eq!(
            listed.iter().find(|s| s["sessionId"] == SID).unwrap()["launchedBy"],
            "parent-now"
        );
        // A session gasho-daemon does not know of is no parent.
        assert_eq!(d.parent_at("stranger"), None);
    });
}

#[test]
fn a_session_a_reaction_starts_is_marked_and_saved_and_one_it_starts_is_not() {
    rt().block_on(async {
        let f = fixture();
        let fake = Arc::new(FakeStart::new(&f));
        let (d, _) = f.daemon(fake.clone());
        // As an automation's run asks for it (daemon/automations.rs).
        let r = d
            .on_control(json!({ "op": "session.launch", "cwd": folder_of(&f), "name": "朝のまとめ", "trust": true, "reactionId": "a1" }))
            .await;
        assert_eq!(r["ok"], json!(true), "{r}");
        assert_eq!(d.managed().get(SID).unwrap().reaction_id.as_deref(), Some("a1"));
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(f.dir.join("managed.json")).unwrap()).unwrap();
        assert_eq!(saved[0]["reactionId"], "a1");
        assert_eq!(d.control_sessions()[0]["reactionId"], "a1");
        let info = || -> SessionInfo {
            serde_json::from_value(
                json!({ "sessionId": SID, "cwd": "/x", "status": "idle", "rcMode": "none", "prLinks": [] }),
            )
            .unwrap()
        };
        assert_eq!(d.launched_view(vec![info()])[0].reaction_id.as_deref(), Some("a1"));
        // A session it starts with `gasho-daemon session launch` is a person's, as one started from a screen is.
        d.managed().remove(SID);
        let mut parent = ManagedSession::new("parent", "t-p", own_pid(), &f.dir.to_string_lossy(), "朝のまとめ");
        parent.reaction_id = Some("a1".into());
        d.managed().add(parent);
        *fake.shown.lock().unwrap() = Shown::Trust;
        let r = d
            .on_control(json!({ "op": "session.launch", "cwd": folder_of(&f), "name": "child", "trust": true, "launchedBy": "parent" }))
            .await;
        assert_eq!(r["ok"], json!(true), "{r}");
        let child = d.managed().get(SID).cloned().unwrap();
        assert_eq!(child.launched_by.map(|p| p.session_id).as_deref(), Some("parent"));
        assert_eq!(child.reaction_id, None);
        assert_eq!(d.launched_view(vec![info()])[0].reaction_id, None);
        assert!(
            d.control_sessions()
                .iter()
                .find(|s| s["sessionId"] == SID)
                .unwrap()
                .get("reactionId")
                .is_none()
        );
    });
}

#[test]
fn a_launch_from_the_control_socket_starts_with_the_gasho_servers_default_model_and_effort_level() {
    rt().block_on(async {
        let f = fixture();
        let fake = Arc::new(FakeStart::new(&f));
        let (d, _) = f.daemon(fake.clone());
        let launch_at = |asked: Value| {
            let (d, fake, f) = (&d, &fake, &f);
            async move {
                d.managed().remove(SID);
                *fake.shown.lock().unwrap() = Shown::Trust;
                let mut req = json!({ "op": "session.launch", "cwd": folder_of(f), "name": "defaults", "trust": true });
                for (k, v) in asked.as_object().unwrap() {
                    req[k] = v.clone();
                }
                let r = d.on_control(req).await;
                assert_eq!(r["ok"], json!(true), "{r}");
                fake.started.lock().unwrap().last().unwrap().args.clone()
            }
        };
        let launch = || launch_at(json!({}));
        // The Gasho server has told nothing (an older one never does): the arguments are those of before.
        let plain = launch().await;
        assert!(!plain.iter().any(|a| a == "--model" || a == "--effort"));
        assert_eq!(
            launch_at(json!({ "model": "claude-sonnet-5-5" })).await[1..3],
            ["--model", "claude-sonnet-5-5"]
        );
        d.on_launch_message(HubToDaemon::LaunchDefaults {
            effort: Some(EffortLevel::High),
            model: Some(SessionModel("opus".into())),
        });
        let args = launch().await;
        assert_eq!(args[1..5], ["--model", "opus", "--effort", "high"]);
        // session launch --effort goes before the default effort level, and --model before the default model.
        assert_eq!(
            launch_at(json!({ "effort": "low" })).await[1..5],
            ["--model", "opus", "--effort", "low"]
        );
        assert_eq!(
            launch_at(json!({ "model": "claude-sonnet-5-5" })).await[1..5],
            ["--model", "claude-sonnet-5-5", "--effort", "high"]
        );
        // Set back to Claude Code's own defaults.
        d.on_launch_message(HubToDaemon::LaunchDefaults {
            effort: None,
            model: None,
        });
        assert_eq!(launch().await[..2], plain[..2]);
        // Forgotten at the next welcome, after which a Gasho server that has them says them again.
        d.on_launch_message(HubToDaemon::LaunchDefaults {
            effort: Some(EffortLevel::High),
            model: Some(SessionModel("opus".into())),
        });
        d.launch_on_ready();
        assert!(!launch().await.iter().any(|a| a == "--model"));
        // 4rtofl/Gasho.Epic#1159: another of Claude Code's models (its value in the account's list) as the default, and
        // asked for.
        d.on_launch_message(HubToDaemon::LaunchDefaults {
            effort: None,
            model: Some(SessionModel("claude-mythos-5-2".into())),
        });
        assert_eq!(launch().await[1..3], ["--model", "claude-mythos-5-2"]);
        assert_eq!(
            launch_at(json!({ "model": "claude-opus-4-8" })).await[1..3],
            ["--model", "claude-opus-4-8"]
        );
        // A value `--model` cannot take, and "default" (Claude Code's own), start without it.
        for no in ["-x", "a b", "", "default"] {
            d.on_launch_message(HubToDaemon::LaunchDefaults {
                effort: None,
                model: Some(SessionModel(no.into())),
            });
            assert!(!launch().await.iter().any(|a| a == "--model"), "{no:?}");
        }
    });
}

// 4rtofl/Gasho.Epic#1159
#[test]
fn a_session_launched_from_a_screen_starts_with_the_model_asked_for_an_alias_or_another_of_claude_codes() {
    assert_eq!(
        launch_model(Some(SessionModel("claude-mythos-5-2".into()))).as_deref(),
        Some("claude-mythos-5-2")
    );
    assert_eq!(launch_model(Some(SessionModel("opus".into()))).as_deref(), Some("opus"));
    assert_eq!(launch_model(Some(SessionModel("default".into()))), None);
    assert_eq!(launch_model(Some(SessionModel("--settings".into()))), None);
    assert_eq!(launch_model(None), None);
}

#[test]
fn ending_sessions_opened_outside_gasho_signals_the_process_claude_agents_lists_for_each_and_kills_none_that_stays() {
    rt().block_on(async {
        let f = fixture();
        let fake = Arc::new(FakeStart::new(&f));
        let (ends, ends_c) = child(false);
        let (stays, stays_c) = child(true);
        let mut launched = Launched::new(fake, f.dir.join("managed.json"), HOST.into(), None);
        launched.end_wait = Duration::from_millis(500);
        let (hub, _sent) = crate::hub_client::connected();
        let d = Daemon::new(f.config(), launched, hub);
        d.start_refreshing();
        f.write_agents(json!([{ "pid": ends, "sessionId": "out-1" }, { "pid": stays, "sessionId": "out-2" }]));
        // "gone": `claude agents` no longer lists it, so it has ended already.
        let r = d.end(&["out-1".into(), "out-2".into(), "gone".into()]).await;
        assert!(r.ok);
        let mut ended = r.ended.unwrap();
        ended.sort();
        assert_eq!(ended, ["gone", "out-1"]);
        assert!(r.warning.unwrap().contains("終了しませんでした"));
        assert!(!is_alive(ends));
        assert!(is_alive(stays));
        // One that Gasho started is not ended here.
        d.managed().add(ManagedSession::new("mine", "t", stays, "/x", "mine"));
        assert!(
            d.end(&["mine".into()])
                .await
                .error
                .unwrap()
                .contains("セッションを削除してください")
        );
        kill_child(&ends_c);
        kill_child(&stays_c);
    });
}

#[test]
fn after_a_restart_no_sessions_are_sent_before_the_first_refresh_has_ended_also_one_that_failed() {
    rt().block_on(async {
        let f = fixture();
        let (d, mut sent) = f.daemon(Arc::new(FakeStart::new(&f)));
        d.emit_sessions();
        assert!(sessions_sent(&mut sent).is_empty());
        std::fs::write(&f.agents, "not json").unwrap();
        d.refresh_wait().await;
        assert_eq!(sessions_sent(&mut sent), [Vec::<Value>::new()]);
        f.write_agents(json!([{ "pid": own_pid(), "sessionId": "s1", "cwd": folder_of(&f), "status": "idle" }]));
        d.refresh_wait().await;
        let lists = sessions_sent(&mut sent);
        assert_eq!(lists.len(), 1);
        assert_eq!(lists[0][0]["sessionId"], "s1");
    });
}

#[test]
fn in_the_plugins_data_folder_a_session_gasho_started_is_listed_and_heard_and_a_plugins_own_claude_code_never_is() {
    rt().block_on(async {
        let f = fixture();
        let (d, mut sent) = f.daemon(Arc::new(FakeStart::new(&f)));
        let folder = f.dir.join("plugin-data").join("kanban").join("plugins");
        std::fs::create_dir_all(&folder).unwrap();
        let cwd = folder.to_string_lossy().into_owned();
        // "gasho": started by Gasho there (the kanban's panel); "own": a Claude Code the plugin's daemon part runs itself.
        d.managed().add(ManagedSession::new("gasho", "t", own_pid(), &cwd, "gasho"));
        let row = |id: &str| json!({ "pid": own_pid(), "sessionId": id, "cwd": cwd, "status": "idle" });
        f.write_agents(json!([row("gasho"), row("own")]));
        let hook = |id: &str| {
            json!({ "hook_event_name": "PreToolUse", "session_id": id, "cwd": cwd, "tool_name": "Bash", "tool_input": { "command": "ls" } })
        };
        let listed = |sent: &mut tokio::sync::mpsc::UnboundedReceiver<String>| {
            sessions_sent(sent)
                .pop()
                .map(|l| l.iter().map(|s| s["sessionId"].as_str().unwrap().to_owned()).collect::<Vec<_>>())
        };

        // Also before the Gasho server tells any Beta feature (Stable).
        d.refresh_wait().await;
        assert_eq!(listed(&mut sent), Some(vec!["gasho".to_owned()]));
        assert!(d.hold_hook(&hook("gasho")).is_some());
        assert!(d.hold_hook(&hook("own")).is_none());
    });
}

#[test]
fn a_session_claude_agents_leaves_out_is_kept_with_its_permission_requests_while_its_claude_code_runs_it_for_three_refreshes_and_ten_seconds()
 {
    use tokio::sync::oneshot::error::TryRecvError;
    rt().block_on(async {
        let f = fixture();
        let (d, _) = f.daemon(Arc::new(FakeStart::new(&f)));
        // No clean-up of its own after the first refresh: this test runs one.
        d.l().sessions_read.store(true, Ordering::SeqCst);
        let (runs, runs_c) = child(false);
        let (ends, ends_c) = child(false);
        let [kept, ended, reused] = [1, 2, 3].map(tmp_id);
        f.registry(runs, json!({ "sessionId": kept }));
        f.registry(ends, json!({ "sessionId": ended }));
        // This test's process stands for a PID that another Claude Code has taken since: its file names another session.
        f.registry(own_pid(), json!({ "sessionId": tmp_id(4) }));
        let row = |pid: i64, id: &str| json!({ "pid": pid, "sessionId": id, "cwd": folder_of(&f), "status": "idle" });
        let listed = json!([row(runs, &kept), row(ends, &ended), row(own_pid(), &reused)]);
        f.write_agents(listed.clone());
        d.refresh_wait().await;
        let ask = |id: &str| {
            let hook = json!({
                "hook_event_name": "PermissionRequest",
                "session_id": id,
                "tool_name": "Bash",
                "tool_input": { "command": "ls" },
            });
            d.hold_hook(&hook).unwrap().reply
        };
        let (mut asked, mut asked_ended) = (ask(&kept), ask(&ended));
        let tracked = || d.state.lock().unwrap().tracked.keys().cloned().collect::<Vec<_>>();
        let [tmp, tmp_reused] = [&kept, &reused].map(|id| old_tmp_folder(&f, id));
        let back_date = || {
            d.state.lock().unwrap().unlisted.get_mut(&kept).unwrap().1 -= Duration::from_secs(11);
        };

        kill_child(&ends_c);
        until("the child to end", || !is_alive(ends)).await;
        f.write_agents(json!([]));
        d.refresh_wait().await;
        assert_eq!(tracked(), [kept.as_str()]);
        assert_eq!(asked.try_recv(), Err(TryRecvError::Empty));
        assert_eq!(asked_ended.try_recv(), Ok(None));
        d.sweep_claude_tmp().await;
        assert!(tmp.exists());
        assert!(!tmp_reused.exists());

        // Output in another form fails, and changes nothing.
        f.write_agents(json!({ "agents": [] }));
        d.refresh_wait().await;
        assert_eq!(tracked(), [kept.as_str()]);

        // Left out three times in a row, it stays until ten seconds have passed since the first.
        f.write_agents(json!([]));
        d.refresh_wait().await;
        d.refresh_wait().await;
        assert_eq!(tracked(), [kept.as_str()]);
        // Listed again, it starts over: ten seconds on, the second time it is left out is not yet the third.
        f.write_agents(listed);
        d.refresh_wait().await;
        f.write_agents(json!([]));
        d.refresh_wait().await;
        back_date();
        d.refresh_wait().await;
        assert_eq!(tracked(), [kept.as_str()]);
        assert_eq!(asked.try_recv(), Err(TryRecvError::Empty));
        d.refresh_wait().await;
        assert!(tracked().is_empty());
        assert_eq!(asked.try_recv(), Ok(None));
        kill_child(&runs_c);
    });
}

#[test]
fn a_claude_code_that_gasho_is_starting_or_removing_is_neither_sent_nor_ended_as_one_opened_outside_gasho() {
    rt().block_on(async {
        let f = fixture();
        let fake = Arc::new(FakeStart::new(&f));
        let (mine, mine_c) = child(false);
        *fake.pid.lock().unwrap() = mine;
        let (d, mut sent) = f.daemon(fake.clone());
        // Listed before its prompt is up (Claude Code lists it at once): not sent, and not ended from outside.
        f.write_agents(json!([{ "pid": mine, "sessionId": SID, "cwd": folder_of(&f), "status": "idle" }]));
        let d2 = d.clone();
        let folder = folder_of(&f);
        let launching = tokio::spawn(async move {
            d2.launch(&folder, Some("mine"), true, None, false, None, None, None)
                .await
        });
        until("the launch to begin", || d.l().own_pids.lock().unwrap().contains(&mine)).await;
        d.refresh_wait().await;
        assert!(sessions_sent(&mut sent).iter().flatten().all(|s| s["sessionId"] != SID));
        let r = d.end(&[SID.into()]).await;
        assert!(!r.ok);
        assert!(is_alive(mine));
        assert!(launching.await.unwrap().ok);
        let last = sessions_sent(&mut sent).pop().unwrap();
        assert_eq!(
            last.iter().find(|s| s["sessionId"] == SID).unwrap()["managed"],
            json!(true)
        );
        // Taken off Gasho's sessions at once, it runs on until SIGTERM ends it. The refresh after it is still given a
        // listing that has it, as one read just before it ended is.
        assert!(d.remove(SID).await.ok);
        assert!(!is_alive(mine));
        d.refresh_wait().await;
        let unmanaged: Vec<Value> = sessions_sent(&mut sent)
            .into_iter()
            .flatten()
            .filter(|s| s.get("managed").is_none() && s["sessionId"] == SID)
            .collect();
        assert!(unmanaged.is_empty(), "{unmanaged:?}");
        assert!(fake.killed.lock().unwrap().len() == 1);
        kill_child(&mine_c);
    });
}

// 4rtofl/Gasho.Daemon#637
#[test]
fn a_session_that_ended_by_itself_is_told_on_stdout_by_its_name_as_before_and_in_the_files_of_the_log_by_its_id() {
    rt().block_on(async {
        let f = fixture();
        let (d, _) = f.daemon(Arc::new(FakeStart::new(&f)));
        let (claude, claude_c) = child(false);
        const ENDED: &str = "eeeeeeee-0000-4000-8000-000000000001";
        d.managed().add(ManagedSession::new(
            ENDED,
            "t-ended",
            claude,
            &folder_of(&f),
            "終わるセッション",
        ));
        kill_child(&claude_c);
        until("its Claude Code to end", || !is_alive(claude)).await;
        f.write_agents(json!([]));
        d.refresh_wait().await;
        assert!(!d.managed().has(ENDED));
        crate::util::assert_logged(
            "session 終わるセッション ended; closed its terminal t-ended",
            &format!("session … ({ENDED}) ended; closed its terminal …"),
        );
    });
}

#[test]
fn after_clear_a_session_started_from_gasho_goes_on_under_its_new_id_with_its_waiting_inputs_attachments_and_pin() {
    rt().block_on(async {
        let f = fixture();
        let fake = Arc::new(FakeStart::new(&f));
        let (claude, claude_c) = child(false);
        let (d, mut sent) = f.daemon(fake.clone());
        const OLD: &str = "aaaaaaaa-0000-4000-8000-000000000001";
        const NEW: &str = "aaaaaaaa-0000-4000-8000-000000000002";
        const OTHER: &str = "aaaaaaaa-0000-4000-8000-000000000003";
        // Busy: nothing is typed meanwhile.
        f.registry(claude, json!({ "pid": claude, "sessionId": OLD, "status": "busy" }));
        let agents = |id: &str, started_at: i64| {
            f.write_agents(json!([{ "pid": claude, "sessionId": id, "cwd": folder_of(&f), "status": "busy", "startedAt": started_at }]))
        };
        let launched_at = now_ms();
        let mut m = ManagedSession::new(OLD, "t-old", claude, &folder_of(&f), "-wip");
        m.launched_at = Int(launched_at);
        d.managed().add(m);
        d.managed().enqueue(OLD, QueuedInput {
            text: "次の指示".into(),
            ..QueuedInput::default()
        });
        for id in [OLD, NEW, OTHER] {
            std::fs::create_dir_all(f.dir.join("attachments").join(id)).unwrap();
        }
        d.l().pins.set(OLD, true);
        // A Claude Code that got the same PID after the session was recorded is another one.
        agents(NEW, launched_at + 1000);
        d.refresh_wait().await;
        assert!(d.managed().has(OLD));
        // /clear: the same Claude Code, listed under a new id.
        agents(NEW, launched_at - 1000);
        d.refresh_wait().await;
        assert!(!d.managed().has(OLD));
        assert!(d.l().pins.has(NEW) && !d.l().pins.has(OLD));
        assert_eq!(d.managed().waiting(NEW)[0].text, "次の指示");
        let last = sessions_sent(&mut sent).pop().unwrap();
        let s = last.iter().find(|s| s["sessionId"] == NEW).unwrap();
        assert_eq!(s["managed"], json!(true));
        assert_eq!(s["name"], "-wip");
        assert_eq!(s["previousSessionIds"], json!([OLD]));
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(f.dir.join("managed.json")).unwrap()).unwrap();
        assert!(saved[0]["inputs"][0]["savedAt"].is_i64());
        assert_eq!(
            saved,
            json!([{ "sessionId": NEW, "pid": claude, "cwd": folder_of(&f), "name": "-wip", "launchedAt": launched_at, "promptHook": true, "previousIds": [OLD], "inputs": [{ "text": "次の指示", "savedAt": saved[0]["inputs"][0]["savedAt"] }], "terminal": "t-old" }])
        );
        // gasho-daemon session send|remove <the id from before> finds it.
        let listed = d.control_sessions();
        assert_eq!(listed[0]["sessionId"], NEW);
        assert_eq!(listed[0]["previousSessionIds"], json!([OLD]));
        // An input to the id from before waits under the new one.
        let r = d.input("r3", OLD, "前の ID で", Switches::default(), Vec::new()).await;
        assert_eq!(r.queued, Some(true));
        assert_eq!(d.managed().pending(NEW), 2);
        // The files attached before /clear stay while the session runs, and go with it, as its pin does.
        d.prune_attachments();
        let mut left: Vec<String> = std::fs::read_dir(f.dir.join("attachments"))
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(left, [OLD, NEW]);
        assert!(d.remove(NEW).await.ok);
        assert_eq!(std::fs::read_dir(f.dir.join("attachments")).unwrap().count(), 0);
        assert_eq!(std::fs::read_to_string(f.dir.join("pinned-sessions.json")).unwrap(), "[]\n");
        assert!(!is_alive(claude));
        kill_child(&claude_c);
    });
}

#[test]
fn a_new_session_is_answered_with_only_after_a_list_of_sessions_that_has_it_is_sent_also_while_a_refresh_runs() {
    rt().block_on(async {
        let f = fixture();
        // `claude agents` takes a while, as on a busy machine.
        crate::util::write_program(
            Path::new(&f.claude),
            &format!("#!/bin/sh\nsleep 0.6\ncat '{}'\n", f.agents.display()),
        );
        let mut fake = FakeStart::new(&f);
        fake.trusted = true;
        let fake = Arc::new(fake);
        let (d, mut sent) = f.daemon(fake.clone());
        // A refresh reads `claude agents` before the session starts.
        d.schedule_refresh(Duration::ZERO);
        sleep(Duration::from_millis(100)).await;
        let r = d
            .launch(&folder_of(&f), Some("x"), false, None, false, None, None, None)
            .await;
        assert_eq!(r.session_id.as_deref(), Some(SID));
        let last = sessions_sent(&mut sent).pop().unwrap();
        assert!(
            last.iter()
                .any(|s| s["sessionId"] == SID && s["managed"] == json!(true))
        );
    });
}

#[test]
fn temporary_folders_are_given_removed_with_the_session_once_it_has_ended_and_kept_while_needed() {
    rt().block_on(async {
        let f = fixture();
        let fake = Arc::new(FakeStart::new(&f));
        let (d, _) = f.daemon(fake.clone());
        // One that cannot be used: Claude Code starts with its default one.
        std::fs::write(f.dir.join("claude-tmp"), "a file").unwrap();
        assert!(
            d.launch(&folder_of(&f), Some("x"), true, None, false, None, None, None)
                .await
                .ok
        );
        assert!(!fake.started.lock().unwrap()[0].env.contains_key("CLAUDE_CODE_TMPDIR"));
        std::fs::remove_file(f.dir.join("claude-tmp")).unwrap();
        // The first refresh started the first clean-up; one at a time.
        until("the first clean-up", || {
            !d.l().sweeping_claude_tmp.load(Ordering::SeqCst)
        })
        .await;

        let root = f
            .dir
            .join("claude-tmp")
            .join(format!("claude-{}", uid()))
            .join("-home-rg-repo");
        let folder = |id: &str| {
            let dir = root.join(id);
            std::fs::create_dir_all(dir.join("scratchpad")).unwrap();
            let long = std::time::SystemTime::now() - Duration::from_secs(30 * 24 * 3600);
            for p in [dir.join("scratchpad"), dir.clone()] {
                std::fs::File::open(&p).unwrap().set_modified(long).unwrap();
            }
            dir
        };
        const GONE: &str = "aaaaaaaa-0000-4000-8000-0000000000a1";
        const EARLIER: &str = "aaaaaaaa-0000-4000-8000-0000000000a2";
        const OPENING: &str = "aaaaaaaa-0000-4000-8000-0000000000a3";
        const RUNNING: &str = "aaaaaaaa-0000-4000-8000-0000000000a4";
        let (gone, earlier, opening, running, own) = (
            folder(GONE),
            folder(EARLIER),
            folder(OPENING),
            folder(RUNNING),
            folder(SID),
        );
        let mut m = d.managed().get(SID).unwrap().clone();
        m.previous_ids = Some(vec![EARLIER.into()]);
        d.managed().add(m);
        d.l()
            .claude_tmp_opening
            .lock()
            .unwrap()
            .insert(OPENING.into(), Instant::now() + Duration::from_secs(30));
        f.write_agents(json!([{ "pid": own_pid(), "sessionId": RUNNING }]));
        // Nothing is removed without the list of what runs.
        crate::util::write_program(Path::new(&f.claude), "#!/bin/sh\nexit 1\n");
        d.sweep_claude_tmp().await;
        assert!(gone.exists());
        crate::util::write_program(
            Path::new(&f.claude),
            &format!("#!/bin/sh\ncat '{}'\n", f.agents.display()),
        );
        d.sweep_claude_tmp().await;
        assert!(!gone.exists());
        assert!(earlier.exists() && opening.exists() && running.exists() && own.exists());
        // Removing the session removes its folder once its Claude Code has ended (this test's process does not:
        // its folder is left for the clean-up).
        let other = d.clone();
        other.remove_claude_tmp(SID, own_pid()).await;
        assert!(own.exists());
        let (pid, c) = child(false);
        kill_child(&c);
        until("the child to end", || !is_alive(pid)).await;
        d.managed().remove(SID);
        d.remove_claude_tmp(SID, pid).await;
        assert!(!own.exists());
    });
}

/// The ids of a list of sessions sent, with whether Gasho started each and the ids each had before /clear.
fn ids_of(list: &[Value]) -> Vec<(String, Value, Value)> {
    list.iter()
        .map(|s| {
            let get = |k: &str| s.get(k).cloned().unwrap_or(Value::Null);
            (
                s["sessionId"].as_str().unwrap().to_string(),
                get("managed"),
                get("previousSessionIds"),
            )
        })
        .collect()
}

// launch.test.ts:598
#[test]
fn while_clear_gives_a_session_started_from_gasho_its_new_id_every_list_of_sessions_sent_has_it() {
    rt().block_on(async {
        let f = fixture();
        let (claude, claude_c) = child(false);
        let (d, mut sent) = f.daemon(Arc::new(FakeStart::new(&f)));
        const OLD: &str = "aaaaaaaa-0000-4000-8000-000000000011";
        const NEW: &str = "aaaaaaaa-0000-4000-8000-000000000012";
        let launched_at = now_ms();
        let agents = |id: &str| {
            f.write_agents(json!([{ "pid": claude, "sessionId": id, "cwd": folder_of(&f), "status": "idle", "startedAt": launched_at - 1000 }]))
        };
        let mut m = ManagedSession::new(OLD, "t-old", claude, &folder_of(&f), "-wip");
        m.launched_at = Int(launched_at);
        d.managed().add(m);
        agents(OLD);
        d.refresh_wait().await;
        // The sessions are sent for something else (a hook, a permission request) while the new id is saved.
        let saving = d.l().save_lock.lock().await;
        agents(NEW);
        let d2 = d.clone();
        let refresh = tokio::spawn(async move { d2.refresh_wait().await });
        until("the new id", || d.managed().has(NEW)).await;
        d.emit_sessions();
        drop(saving);
        refresh.await.unwrap();
        let lists: Vec<Vec<(String, Value, Value)>> = sessions_sent(&mut sent).iter().map(|l| ids_of(l)).collect();
        assert_eq!(
            lists,
            [
                vec![(OLD.to_string(), json!(true), Value::Null)],
                vec![(NEW.to_string(), json!(true), json!([OLD]))]
            ]
        );
        kill_child(&claude_c);
    });
}

// launch.test.ts:733
#[test]
fn the_conversation_from_before_clear_opened_again_while_a_refresh_runs_is_no_longer_sent_among_the_sessions_earlier_ids()
 {
    rt().block_on(async {
        let f = fixture();
        // The conversation opened again is the one the fake terminal's Claude Code says it has (in its file).
        const OLD: &str = SID;
        const NEW: &str = "aaaaaaaa-0000-4000-8000-000000000022";
        let mut fake = FakeStart::new(&f);
        fake.trusted = true;
        fake.registry = Some(f.claude_dir.join("sessions").join(format!("{}.json", own_pid())));
        let (claude, claude_c) = child(false);
        let (d, mut sent) = f.daemon(Arc::new(fake));
        let launched_at = now_ms();
        f.write_agents(json!([{ "pid": claude, "sessionId": NEW, "cwd": folder_of(&f), "status": "idle", "startedAt": launched_at - 1000 }]));
        let mut m = ManagedSession::new(OLD, "t-old", claude, &folder_of(&f), "-wip");
        m.launched_at = Int(launched_at);
        d.managed().add(m);
        d.refresh_wait().await;
        assert_eq!(
            ids_of(&sessions_sent(&mut sent).pop().unwrap()),
            [(NEW.to_string(), json!(true), json!([OLD]))]
        );

        let project = f.claude_dir.join("projects").join("p");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(
            project.join(format!("{OLD}.jsonl")),
            format!(
                "{}\n",
                json!({ "type": "user", "cwd": folder_of(&f), "message": { "role": "user", "content": "前の会話" } })
            ),
        )
        .unwrap();
        // `claude agents` takes a while, as on a busy machine: a refresh reads it before the conversation is opened.
        crate::util::write_program(
            Path::new(&f.claude),
            &format!("#!/bin/sh\nsleep 0.6\ncat '{}'\n", f.agents.display()),
        );
        d.schedule_refresh(Duration::ZERO);
        sleep(Duration::from_millis(100)).await;
        let r = d.resume(OLD, None).await;
        assert!(r.ok, "{r:?}");
        let last = sessions_sent(&mut sent).pop().unwrap();
        assert_eq!(ids_of(&last), [(NEW.to_string(), json!(true), Value::Null)]);
        kill_child(&claude_c);
    });
}

/// A session's temporary folder as Claude Code leaves it, last changed long ago.
fn old_tmp_folder(f: &Fixture, id: &str) -> PathBuf {
    let dir = f
        .dir
        .join("claude-tmp")
        .join(format!("claude-{}", uid()))
        .join("-home-rg-repo")
        .join(id);
    std::fs::create_dir_all(dir.join("scratchpad")).unwrap();
    let long = std::time::SystemTime::now() - Duration::from_secs(30 * 24 * 3600);
    for p in [dir.join("scratchpad"), dir.clone()] {
        std::fs::File::open(&p).unwrap().set_modified(long).unwrap();
    }
    dir
}

fn tmp_id(n: u32) -> String {
    format!("11111111-2222-3333-4444-{n:012}")
}

// launch.test.ts:889
#[test]
fn the_clean_up_keeps_the_folders_of_the_ids_a_running_session_had_before_clear_until_that_session_is_gone() {
    rt().block_on(async {
        let f = fixture();
        let (d, _) = f.daemon(Arc::new(FakeStart::new(&f)));
        let [first, cleared, _, another] = [1, 2, 3, 4].map(|n| old_tmp_folder(&f, &tmp_id(n)));
        d.managed()
            .add(ManagedSession::new(&tmp_id(1), "t", own_pid(), &folder_of(&f), "s"));
        // No clean-up of its own after the first refresh: this test runs them.
        d.l().sessions_read.store(true, Ordering::SeqCst);

        // Started as 1, then /clear made it 2 and 3. Another Claude Code's id is not this session's.
        let row =
            |pid: i64, n: u32| json!({ "pid": pid, "sessionId": tmp_id(n), "cwd": folder_of(&f), "status": "idle" });
        f.write_agents(json!([row(own_pid(), 2), row(0x7fff_fff0, 4)]));
        d.refresh_wait().await;
        f.write_agents(json!([row(own_pid(), 3)]));
        d.refresh_wait().await;
        assert_eq!(
            d.managed().get(&tmp_id(3)).unwrap().previous_ids,
            Some(vec![tmp_id(1), tmp_id(2)])
        );

        d.sweep_claude_tmp().await;
        assert!(first.exists());
        assert!(cleared.exists());
        assert!(!another.exists());

        d.managed().remove(&tmp_id(3));
        d.sweep_claude_tmp().await;
        assert!(!first.exists());
        assert!(!cleared.exists());
    });
}

// launch.test.ts:948
#[test]
fn a_session_that_opens_an_earlier_id_of_a_running_one_again_does_not_take_that_ids_folder_with_it_when_removed() {
    rt().block_on(async {
        let f = fixture();
        let (d, _) = f.daemon(Arc::new(FakeStart::new(&f)));
        d.l().sessions_read.store(true, Ordering::SeqCst);
        let ended = 0x7fff_fff0;
        let dir = old_tmp_folder(&f, &tmp_id(1));
        let mut a = ManagedSession::new(&tmp_id(2), "a", ended, &folder_of(&f), "a");
        a.previous_ids = Some(vec![tmp_id(1)]);
        d.managed().add(a);
        d.managed()
            .add(ManagedSession::new(&tmp_id(1), "b", ended - 1, &folder_of(&f), "b"));
        assert_eq!(d.managed().get(&tmp_id(2)).unwrap().previous_ids, None);

        d.managed().remove(&tmp_id(1));
        d.save_managed().await;
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(f.dir.join("managed.json")).unwrap()).unwrap();
        assert_eq!(saved[0]["releasedIds"], json!([tmp_id(1)]));
        d.remove_claude_tmp(&tmp_id(1), ended).await;
        d.sweep_claude_tmp().await;
        assert!(dir.exists());

        d.managed().remove(&tmp_id(2));
        d.sweep_claude_tmp().await;
        assert!(!dir.exists());
    });
}

/// A process's folder (`s/<name>`, Claude Code 2.1.34x) made now, with what is in it last changed long ago.
fn old_process_folder(f: &Fixture, name: &str) -> PathBuf {
    let dir = f
        .dir
        .join("claude-tmp")
        .join(format!("claude-{}", uid()))
        .join("s")
        .join(name);
    std::fs::create_dir_all(dir.join("scratchpad")).unwrap();
    std::fs::write(dir.join("scratchpad").join("a.png"), "png").unwrap();
    let long = std::time::SystemTime::now() - Duration::from_secs(30 * 24 * 3600);
    for p in [
        dir.join("scratchpad").join("a.png"),
        dir.join("scratchpad"),
        dir.clone(),
    ] {
        std::fs::File::open(&p).unwrap().set_modified(long).unwrap();
    }
    dir
}

#[test]
fn the_clean_up_keeps_the_processes_folders_that_the_conversations_it_follows_name_however_old() {
    rt().block_on(async {
        let f = fixture();
        let (d, _) = f.daemon(Arc::new(FakeStart::new(&f)));
        d.l().sessions_read.store(true, Ordering::SeqCst);
        d.refresh_wait().await;
        let [first, woken, shown, read, gone] =
            ["100000000001", "100000000002", "100000000003", "100000000004", "100000000005"]
                .map(|n| old_process_folder(&f, n));
        let pad = |dir: &Path| dir.join("scratchpad").to_string_lossy().into_owned();
        let env = |dir: &Path| {
            json!({ "type": "attachment", "attachment": { "type": "environment", "snapshot": { "workingDirectory": "/w", "scratchpadDirectory": pad(dir) } } })
                .to_string()
        };
        let projects = f.claude_dir.join("projects").join("-w");
        std::fs::create_dir_all(&projects).unwrap();
        // A hibernated session's, not being read: started, then woken in another process.
        let asleep = tmp_id(1);
        std::fs::write(
            projects.join(format!("{asleep}.jsonl")),
            format!("{}\n{}\n", env(&first), env(&woken)),
        )
        .unwrap();
        // One being read, that shows a file from another process's folder.
        let open = tmp_id(2);
        let send = json!({ "type": "assistant", "uuid": "a1", "timestamp": "2026-12-16T09:00:00.000Z", "message": { "model": "claude-opus-5-5", "content": [{ "type": "tool_use", "id": "f1", "name": "SendUserFile", "input": { "files": [shown.join("scratchpad").join("a.png").to_string_lossy()] } }] } });
        std::fs::write(projects.join(format!("{open}.jsonl")), format!("{}\n{send}\n", env(&read))).unwrap();
        for id in [&asleep, &open] {
            let info = crate::daemon::new_session_for_tests(id, &folder_of(&f));
            d.state.lock().unwrap().tracked.insert(id.clone(), info);
        }
        d.follow(&open, crate::transcript::ClaudeState::default()).await;

        d.sweep_claude_tmp().await;
        for dir in [&first, &woken, &shown, &read] {
            assert!(dir.join("scratchpad").join("a.png").exists(), "{}", dir.display());
        }
        assert!(!gone.exists());

        // Once they are no longer followed, they go.
        d.state.lock().unwrap().tracked.clear();
        d.sweep_claude_tmp().await;
        for dir in [&first, &woken, &shown, &read] {
            assert!(!dir.exists(), "{}", dir.display());
        }
    });
}

#[test]
fn the_clean_up_keeps_the_folder_of_a_process_that_runs_however_old() {
    rt().block_on(async {
        let f = fixture();
        let (d, _) = f.daemon(Arc::new(FakeStart::new(&f)));
        d.l().sessions_read.store(true, Ordering::SeqCst);
        let running = old_process_folder(&f, "200000000001");
        let row = |started: Option<i64>| match started {
            Some(at) => json!([{ "pid": own_pid(), "sessionId": tmp_id(7), "status": "idle", "startedAt": at }]),
            None => json!([{ "pid": own_pid(), "sessionId": tmp_id(7), "status": "idle" }]),
        };
        let days = |n: i64| n * 24 * 3600 * 1000;
        // One whose start `claude agents` does not tell may have made any of them.
        f.write_agents(row(None));
        d.sweep_claude_tmp().await;
        assert!(running.exists());
        // When it was made as the file system has it: macOS takes it back with the time it was last changed.
        let made_of = |dir: &Path| {
            let made = std::fs::symlink_metadata(dir).and_then(|m| m.created()).ok()?;
            Some(made.duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64)
        };
        if let Some(made) = made_of(&running) {
            // Made 2 s before the one listed started, however long ago.
            f.write_agents(row(Some(made + 2000)));
            d.sweep_claude_tmp().await;
            assert!(running.join("scratchpad").join("a.png").exists());
            // Made long after the one listed started.
            f.write_agents(row(Some(made - days(5))));
            d.sweep_claude_tmp().await;
            assert!(!running.exists());
            // Made long before the one listed started.
            let before = old_process_folder(&f, "200000000003");
            let made = made_of(&before).unwrap();
            f.write_agents(row(Some(made + days(5))));
            d.sweep_claude_tmp().await;
            assert!(!before.exists());
        } else {
            eprintln!("this file system does not record when a folder was made: what changed is looked at");
            let gone = old_process_folder(&f, "200000000002");
            let note = running.join("scratchpad").join("a.png");
            let at = std::time::SystemTime::now() - Duration::from_secs(4 * 24 * 3600);
            std::fs::File::open(&note).unwrap().set_modified(at).unwrap();
            f.write_agents(row(Some(now_ms() - days(5))));
            d.sweep_claude_tmp().await;
            assert!(note.exists());
            assert!(!gone.exists());
            f.write_agents(json!([]));
            d.sweep_claude_tmp().await;
            assert!(!running.exists());
        }
    });
}

// ---- typing (typing.test.ts) ----

#[derive(Clone)]
enum TypedKey {
    Key(String),
    Paste(String),
}

/// Claude Code 2.1.322's prompt box, as far as the daemon sees and drives it.
#[derive(Default)]
struct ClaudeState {
    box_text: String,
    /// The box is in shell mode: a paste into the empty box that starts with "!" puts it there, without the "!" (Claude
    /// Code 2.1.339), and it stays there, empty or not, until Enter runs what it holds or Backspace leaves it empty.
    shell: bool,
    /// Any paste into the empty box puts it in shell mode, whatever it starts with.
    shell_on_paste: bool,
    /// What Enter ran in the shell, from the box in shell mode.
    ran: Vec<String>,
    conversation: Vec<String>,
    /// How long Claude Code takes to act on an Enter in the prompt box.
    enter_delay: Duration,
    /// The next Enter in the prompt box is lost.
    lose_enter: bool,
    submitted: Vec<String>,
    queue: std::collections::VecDeque<TypedKey>,
    busy_until: Option<Instant>,
    pending: Option<String>,
    /// The Enter key fails after it reached the pane.
    enter_fails: bool,
    /// Screens read from now on fail, after this many more.
    screen_fails_after: Option<usize>,
    /// Lines drawn right above the prompt box, such as a notice.
    above: Vec<String>,
    /// Claude Code's question "Resume this conversation?", drawn in place of the prompt box.
    question: Option<Question>,
    /// The question opens as the next Enter in the prompt box is pressed, the text staying in the box behind it.
    question_on_enter: Option<Question>,
    /// The keys pressed while the question was open.
    question_keys: Vec<String>,
    /// Claude Code's file, written as the question opens and closes.
    registry: Option<PathBuf>,
    /// What Enter on a command opens, by the command.
    opens: Vec<(String, Opens)>,
    /// What is open in place of the prompt box, and the Esc that still close it.
    open: Option<(Opens, String, usize)>,
    /// Claude Code's file of the session, written as a panel opens and closes.
    file: Option<PathBuf>,
    /// Claude Code can be started: it writes `file` with its id, idle, at once.
    starts: bool,
    /// The keys pressed, in order.
    pressed: Vec<String>,
    /// How many times the screen was read.
    reads: usize,
    /// The next Enter in the prompt box is lost, and the box is drawn from then on without the rule above it, as Claude
    /// Code draws a box taller than the screen: a box that the daemon cannot read.
    unreadable_on_enter: bool,
    /// The prompt box is drawn without the rule above it.
    unreadable: bool,
}

/// The lines of the prompt box that `text` folds into in a 50-column terminal, after the "❯ " or the indent: 48 columns,
/// a character outside ASCII taking two (Claude Code 2.1.353 breaks lines at spaces where it can; this does not).
fn box_rows(text: &str) -> Vec<String> {
    let mut rows = Vec::new();
    for line in text.split('\n') {
        let mut row = String::new();
        let mut width = 0;
        for c in line.chars() {
            let w = if c.is_ascii() { 1 } else { 2 };
            if width + w > 48 {
                rows.push(std::mem::take(&mut row));
                width = 0;
            }
            row.push(c);
            width += w;
        }
        rows.push(row);
    }
    rows
}

/// At most this many lines of the prompt box are shown (Claude Code 2.1.353 in a 50-line terminal); the rule above the
/// box says how many more are hidden above them.
const BOX_ROWS: usize = 20;

/// The question about resuming the conversation: `esc` as its key help says ("dismiss" when asked of a running
/// session, whose choices have no numbers then; "resume" when asked as it is resumed), the cursor on "Resume" or not.
#[derive(Clone, Copy)]
struct Question {
    esc: &'static str,
    on_resume: bool,
}

/// What a command opens in the fake Claude Code.
#[derive(Clone, Debug, PartialEq)]
enum Opens {
    /// A panel of Claude Code's own, which this many Esc close.
    Panel(usize),
    /// A permission request, which is the person's to answer.
    Permission,
    /// Nothing: Claude works on the command.
    Work,
    /// Claude Code's question "Resume this conversation?", which it opens on its own.
    Resume,
}

impl ClaudeState {
    fn pump(&mut self) {
        loop {
            if self.busy_until.is_some_and(|t| Instant::now() < t) {
                return;
            }
            if let Some(text) = self.pending.take() {
                self.box_text.clear();
                self.conversation.push(format!("❯ {text}"));
                self.submitted.push(text);
                continue;
            }
            let Some(k) = self.queue.pop_front() else { return };
            match k {
                TypedKey::Paste(t) if self.shell_on_paste && self.box_text.is_empty() => {
                    self.shell = true;
                    self.box_text = t;
                }
                // Behind the question, Claude Code 2.1.337 puts what is typed into the prompt box.
                TypedKey::Paste(t) => match t.strip_prefix('!') {
                    Some(rest) if self.box_text.is_empty() && !self.shell && self.question.is_none() => {
                        self.shell = true;
                        self.box_text.push_str(rest);
                    }
                    _ => self.box_text.push_str(&t),
                },
                TypedKey::Key(k) if self.question.is_some() => self.question_key(&k),
                TypedKey::Key(k) => self.key(&k),
            }
        }
    }

    fn write_file(&self, status: &str, waiting_for: Option<&str>) {
        if let Some(file) = &self.file {
            let v = json!({ "pid": own_pid(), "sessionId": SID, "status": status, "waitingFor": waiting_for });
            std::fs::write(file, v.to_string()).unwrap();
        }
    }

    /// Opens a panel or a permission request in place of the prompt box, as Enter on `command` does.
    fn open(&mut self, opens: Opens, command: &str) {
        let escs = match opens {
            Opens::Panel(escs) => escs,
            _ => 1,
        };
        let waiting_for = if opens == Opens::Permission {
            "permission prompt"
        } else {
            "dialog open"
        };
        self.write_file("waiting", Some(waiting_for));
        self.open = Some((opens, command.into(), escs));
    }

    fn key(&mut self, key: &str) {
        self.pressed.push(key.to_string());
        if let Some((_, _, escs)) = self.open.as_mut() {
            if key == "Esc" {
                *escs -= 1;
                if *escs == 0 {
                    self.open = None;
                    self.conversation.push("  ⎿  Closed".into());
                    self.write_file("idle", None);
                }
            }
            return;
        }
        let command = self.box_text.split_whitespace().next().unwrap_or("").to_string();
        if key == "Enter"
            && let Some((_, opens)) = self.opens.iter().find(|(c, _)| *c == command).cloned()
        {
            if opens == Opens::Work {
                self.write_file("busy", None);
            } else {
                self.conversation.push(format!("❯ {}", self.box_text));
                self.submitted.push(std::mem::take(&mut self.box_text));
                self.open(opens, &command);
                return;
            }
        }
        match key {
            // Back to the start of the line on the screen: of a line too long for the box, its last part only.
            "Ctrl u" => {
                let start = self.box_text.rfind('\n').map_or(0, |i| i + 1);
                let rows = box_rows(&self.box_text[start..]);
                let keep: usize = rows[..rows.len() - 1].iter().map(|r| r.len()).sum();
                self.box_text.truncate(start + keep);
            }
            "Backspace" => {
                if self.box_text.pop().is_none() {
                    self.shell = false;
                }
            }
            "Enter" => {
                if self.box_text.is_empty() {
                    return;
                }
                if std::mem::take(&mut self.shell) {
                    self.conversation.push(format!("! {}", self.box_text));
                    self.ran.push(std::mem::take(&mut self.box_text));
                    return;
                }
                if std::mem::take(&mut self.lose_enter) {
                    return;
                }
                if std::mem::take(&mut self.unreadable_on_enter) {
                    self.unreadable = true;
                    return;
                }
                if let Some(q) = self.question_on_enter.take() {
                    self.open_question(q);
                    return;
                }
                self.busy_until = Some(Instant::now() + self.enter_delay);
                self.pending = Some(self.box_text.clone());
            }
            "Esc" => self
                .above
                .retain(|l| !l.contains("Teach auto mode") && !l.contains("Esc to cancel")),
            "0" if self.above.iter().any(|l| l.contains("Dismiss")) => self.above.clear(),
            k if k.chars().count() == 1 => self.box_text.push_str(k),
            _ => {}
        }
    }

    fn open_question(&mut self, q: Question) {
        self.question = Some(q);
        self.write_status("waiting");
    }

    fn write_status(&self, status: &str) {
        if let Some(file) = &self.registry {
            let v = json!({ "pid": own_pid(), "sessionId": SID, "status": status, "waitingFor": "dialog open" });
            std::fs::write(file, v.to_string()).unwrap();
        }
    }

    /// A key to the question: Esc closes the forms it knows, Enter takes the choice under the cursor.
    fn question_key(&mut self, key: &str) {
        self.question_keys.push(key.to_string());
        let Some(q) = self.question.as_mut() else { return };
        match key {
            "Up" => q.on_resume = true,
            "Down" => q.on_resume = false,
            "Esc" if q.esc == "dismiss" || q.esc == "resume" => {}
            "Enter" if !q.on_resume => {
                self.conversation.clear();
                self.conversation.push("（新しい会話）".into());
            }
            "Enter" => {}
            _ => return,
        }
        if matches!(key, "Esc" | "Enter") {
            self.question = None;
            self.write_status("idle");
        }
    }

    /// The screen, as a dump of the terminal gives it. An empty box shows a suggestion, drawn dim.
    fn ansi(&mut self) -> String {
        self.pump();
        if let Some(q) = self.question {
            return crate::screen::tests::resume_screen(q.on_resume, q.esc != "dismiss", q.esc);
        }
        let mut lines = vec![
            " ▐▛███▛█   Claude Code v2.1.322".to_string(),
            "❯ 前の指示".into(),
            "● はい".into(),
        ];
        lines.extend(self.conversation.iter().cloned());
        match &self.open {
            Some((Opens::Panel(_), command, _)) => {
                lines.push("▔".repeat(50));
                lines.push(format!("  The panel of {command}"));
                lines.push("  ❯ First".into());
                lines.push("  ↑/↓ to navigate · Esc to close".into());
                lines.push(String::new());
                return lines.join("\n");
            }
            Some((Opens::Resume, _, _)) => {
                lines.push("▔".repeat(50));
                lines.push("  Resume this conversation?".into());
                lines.push("  This conversation has been inactive for 8h 32m and is 585.7k tokens long.".into());
                lines.push("  ❯ Resume".into());
                lines.push("    Start a new conversation".into());
                lines.push("  Enter to confirm · Esc to dismiss".into());
                lines.push(String::new());
                return lines.join("\n");
            }
            Some((_, command, _)) => {
                lines.push("─".repeat(50));
                lines.push(format!(" Bash command {command}"));
                lines.push(" Do you want to proceed?".into());
                lines.push(" ❯ 1. Yes".into());
                lines.push("   2. No".into());
                lines.push(String::new());
                lines.push(" Esc to cancel · Tab to amend".into());
                return lines.join("\n");
            }
            None => {}
        }
        lines.extend(self.above.iter().cloned());
        let mark = if self.shell { "!" } else { "❯" };
        let mut rows: Vec<String> = if self.box_text.is_empty() && self.shell {
            vec!["! ".into()]
        } else if self.box_text.is_empty() {
            vec!["❯ \x1b[2m前の指示をもう一度\x1b[22m".into()]
        } else {
            box_rows(&self.box_text)
                .iter()
                .enumerate()
                .map(|(i, l)| {
                    if i == 0 {
                        format!("{mark} {l}")
                    } else {
                        format!("  {l}")
                    }
                })
                .collect()
        };
        // A box of more lines than it shows: Claude Code 2.1.353 hides the first ones, and says so in the rule.
        let hidden = rows.len().saturating_sub(BOX_ROWS);
        rows.drain(..hidden);
        if !self.unreadable {
            lines.push(if hidden > 0 {
                let rule = format!("─── ↑ {hidden} more ");
                format!("{rule}{}", "─".repeat(50 - rule.chars().count()))
            } else {
                "─".repeat(50)
            });
        }
        lines.extend(rows);
        lines.push("─".repeat(50));
        lines.push("  ⏵⏵ auto mode on (shift+tab to cycle)".into());
        lines.push(String::new());
        lines.join("\n")
    }
}

struct FakeClaude(Mutex<ClaudeState>);

impl FakeClaude {
    fn new() -> Arc<FakeClaude> {
        Arc::new(FakeClaude(Mutex::new(ClaudeState::default())))
    }

    fn s(&self) -> std::sync::MutexGuard<'_, ClaudeState> {
        self.0.lock().unwrap()
    }

    fn submitted(&self) -> Vec<String> {
        let mut s = self.s();
        s.pump();
        s.submitted.clone()
    }

    fn ran(&self) -> Vec<String> {
        let mut s = self.s();
        s.pump();
        s.ran.clone()
    }
}

impl SessionTerminal for FakeClaude {
    fn start(&self, _: TerminalStart) -> BoxFuture<'_, Result<i64, String>> {
        let s = self.s();
        let started = if s.starts {
            s.write_file("idle", None);
            Ok(own_pid())
        } else {
            Err("no".to_string())
        };
        Box::pin(async move { started })
    }

    fn screen<'a>(&'a self, _: &'a str) -> BoxFuture<'a, Result<Screen, String>> {
        let mut s = self.s();
        s.reads += 1;
        let failed = match s.screen_fails_after.as_mut() {
            Some(0) => true,
            Some(n) => {
                *n -= 1;
                false
            }
            None => false,
        };
        let r = if failed {
            Err("dump-screen failed".to_string())
        } else {
            Ok(read_screen(&s.ansi()))
        };
        Box::pin(async move { r })
    }

    fn keys<'a>(&'a self, _: &'a str, keys: &'a [&'a str]) -> BoxFuture<'a, Result<(), String>> {
        let mut s = self.s();
        for k in keys {
            s.queue.push_back(TypedKey::Key(k.to_string()));
        }
        s.pump();
        let fail = s.enter_fails && keys.contains(&"Enter");
        Box::pin(async move {
            if fail {
                Err("send-keys timed out".into())
            } else {
                Ok(())
            }
        })
    }

    fn paste<'a>(&'a self, _: &'a str, text: &'a str) -> BoxFuture<'a, Result<(), String>> {
        let mut s = self.s();
        s.queue.push_back(TypedKey::Paste(text.to_string()));
        s.pump();
        Box::pin(async { Ok(()) })
    }

    fn kill<'a>(&'a self, _: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }

    fn live(&self) -> BoxFuture<'_, indexmap::IndexMap<String, crate::terminal::HostHello>> {
        Box::pin(async { indexmap::IndexMap::new() })
    }

    fn zellij_sessions(&self) -> BoxFuture<'_, HashSet<String>> {
        Box::pin(async { HashSet::new() })
    }

    fn use_zellij(&self, _: &str) {}
}

/// A daemon whose terminal is the fake Claude Code and whose session is idle (its Claude Code is this process).
fn typing(f: &Fixture, c: Arc<FakeClaude>) -> Arc<Daemon> {
    let (d, _) = f.daemon(c);
    f.registry(
        own_pid(),
        json!({ "pid": own_pid(), "sessionId": SID, "status": "idle" }),
    );
    d.managed()
        .add(ManagedSession::new(SID, "z", own_pid(), &folder_of(f), "fake"));
    d
}

fn status(f: &Fixture, s: &str) {
    f.registry(own_pid(), json!({ "pid": own_pid(), "sessionId": SID, "status": s }));
}

#[test]
fn the_dim_suggestion_in_an_empty_box_is_not_typed_text_the_input_goes_in_once_and_is_sent() {
    rt().block_on(async {
        let f = fixture();
        let c = FakeClaude::new();
        let d = typing(&f, c.clone());
        assert_eq!(
            d.type_input("z", "テストを直して", false, false, None).await,
            Ok(TypeResult::Sent)
        );
        assert_eq!(c.submitted(), ["テストを直して"]);
    });
}

#[test]
fn an_input_into_a_box_that_can_take_it_reads_the_screen_three_times_without_waiting_before_the_first() {
    rt().block_on(async {
        let f = fixture();
        let c = FakeClaude::new();
        let d = typing(&f, c.clone());
        let start = Instant::now();
        assert_eq!(
            d.type_input("z", "すぐ送って", false, false, None).await,
            Ok(TypeResult::Sent)
        );
        // At once, then 50 ms after the paste and after the Enter; waiting 150 ms before each read took 450 ms.
        assert!(start.elapsed() < Duration::from_millis(300), "{:?}", start.elapsed());
        assert_eq!(c.s().reads, 3);
        assert_eq!(c.submitted(), ["すぐ送って"]);
    });
}

#[test]
fn a_long_paragraph_whose_prompt_box_collapses_once_pasted_is_entered_and_sent() {
    rt().block_on(async {
        let f = fixture();
        let c = FakeClaude::new();
        let d = typing(&f, c.clone());
        assert_eq!(
            d.type_input("z", PARAGRAPH, false, false, None).await,
            Ok(TypeResult::Sent)
        );
        assert_eq!(c.submitted(), [PARAGRAPH]);
    });
}

#[test]
fn a_collapsed_prompt_box_left_holding_text_is_emptied_of_its_hidden_lines_too_before_the_input_goes_in() {
    rt().block_on(async {
        let f = fixture();
        let c = FakeClaude::new();
        // A stopped prompt that Claude Code put back: 26 lines, of which the box shows 20.
        c.s().box_text = (1..=26)
            .map(|i| format!("止めた指示の {i} 行目"))
            .collect::<Vec<_>>()
            .join("\n");
        let d = typing(&f, c.clone());
        assert!(c.s().ansi().contains("─── ↑ 6 more ─"));
        assert_eq!(
            d.type_input("z", "続けて", false, false, None).await,
            Ok(TypeResult::Sent)
        );
        assert_eq!(c.submitted(), ["続けて"]);
    });
}

#[test]
fn after_enter_a_screen_whose_prompt_box_cannot_be_read_is_not_taken_for_a_sent_input() {
    rt().block_on(async {
        let f = fixture();
        let c = FakeClaude::new();
        c.s().unreadable_on_enter = true;
        let d = typing(&f, c.clone());
        assert_eq!(
            d.type_input("z", "読めない入力欄", false, false, None).await,
            Ok(TypeResult::Unsure)
        );
        assert!(c.submitted().is_empty());
        assert_eq!(c.s().box_text, "読めない入力欄");
    });
}

#[test]
fn an_enter_taken_late_is_never_pressed_again_the_next_look_finds_the_box_empty_and_types_nothing() {
    rt().block_on(async {
        let f = fixture();
        let c = FakeClaude::new();
        c.s().enter_delay = Duration::from_millis(900);
        let d = typing(&f, c.clone());
        assert_eq!(
            d.type_input("z", "長い作業をお願いします", false, false, None).await,
            Ok(TypeResult::Unsure)
        );
        sleep(Duration::from_millis(700)).await;
        assert_eq!(
            d.type_input("z", "長い作業をお願いします", true, false, None).await,
            Ok(TypeResult::Sent)
        );
        assert_eq!(c.submitted(), ["長い作業をお願いします"]);
    });
}

#[test]
fn a_lost_enter_is_pressed_once_more_when_the_next_look_finds_the_text_still_in_the_box() {
    rt().block_on(async {
        let f = fixture();
        let c = FakeClaude::new();
        c.s().lose_enter = true;
        let d = typing(&f, c.clone());
        assert_eq!(
            d.type_input("z", "消えた Enter", false, false, None).await,
            Ok(TypeResult::Unsure)
        );
        assert_eq!(
            d.type_input("z", "消えた Enter", true, false, None).await,
            Ok(TypeResult::Sent)
        );
        assert_eq!(c.submitted(), ["消えた Enter"]);
    });
}

#[test]
fn a_box_someone_types_in_is_left_alone_by_gasho_daemons_own_inputs_and_emptied_for_the_others() {
    rt().block_on(async {
        let f = fixture();
        let c = FakeClaude::new();
        c.s().box_text = "途中まで".into();
        let d = typing(&f, c.clone());
        assert_eq!(
            d.type_input("z", "/rename x", false, true, None).await,
            Ok(TypeResult::NotTyped)
        );
        assert_eq!(c.s().box_text, "途中まで");
        assert_eq!(
            d.type_input("z", "続けて", false, false, None).await,
            Ok(TypeResult::Sent)
        );
        assert_eq!(c.submitted(), ["続けて"]);
    });
}

#[test]
fn a_notice_above_the_prompt_box_is_closed_first() {
    rt().block_on(async {
        let f = fixture();
        let c = FakeClaude::new();
        c.s().above = vec![
            "● How is Claude doing this session? (optional)".into(),
            "  1: Bad    2: Fine   3: Good   0: Dismiss".into(),
        ];
        let d = typing(&f, c.clone());
        assert_eq!(
            d.type_input("z", "はい", false, false, None).await,
            Ok(TypeResult::Sent)
        );
        assert_eq!(c.submitted(), ["はい"]);
    });
}

/// The fake Claude Code asks `q` about resuming, and the session waits on it (4rtofl/Gasho.Epic#66).
fn asking(f: &Fixture, c: &FakeClaude, q: Question) {
    let mut s = c.s();
    s.registry = Some(f.claude_dir.join("sessions").join(format!("{}.json", own_pid())));
    s.open_question(q);
}

#[test]
fn asked_about_resuming_a_session_that_sat_idle_gasho_chooses_resume_with_enter_and_types_the_waiting_input() {
    rt().block_on(async {
        let f = fixture();
        let c = FakeClaude::new();
        let d = typing(&f, c.clone());
        // The cursor is on "Start a new conversation": it is moved to "Resume" before Enter, and Esc is not pressed.
        asking(
            &f,
            &c,
            Question {
                esc: "dismiss",
                on_resume: false,
            },
        );
        let r = d.input("r", SID, "続けて", Switches::default(), Vec::new()).await;
        assert_eq!(c.s().question_keys, ["Up", "Enter"]);
        assert!(!c.s().conversation.iter().any(|l| l.contains("新しい会話")));
        assert_eq!(c.submitted(), ["続けて"]);
        assert_eq!(d.managed().pending(SID), 0);
        assert_eq!(
            r.warning.as_deref(),
            Some("次の返答は会話をすべて読み直すので、時間とトークンが多くかかります。")
        );
    });
}

#[test]
fn asked_about_resuming_as_it_was_resumed_the_question_is_answered_with_esc_and_the_input_follows() {
    rt().block_on(async {
        let f = fixture();
        let c = FakeClaude::new();
        let d = typing(&f, c.clone());
        asking(
            &f,
            &c,
            Question {
                esc: "resume",
                on_resume: true,
            },
        );
        d.input("r", SID, "続けて", Switches::default(), Vec::new()).await;
        assert_eq!(c.s().question_keys, ["Esc"]);
        assert_eq!(c.submitted(), ["続けて"]);
    });
}

#[test]
fn a_question_about_resuming_that_gasho_cannot_answer_gets_no_key_and_the_input_waits_with_why() {
    rt().block_on(async {
        let f = fixture();
        let c = FakeClaude::new();
        let d = typing(&f, c.clone());
        asking(
            &f,
            &c,
            Question {
                esc: "go back",
                on_resume: true,
            },
        );
        let r = d.input("r", SID, "続けて", Switches::default(), Vec::new()).await;
        assert!(c.s().question_keys.is_empty());
        assert!(c.submitted().is_empty());
        assert_eq!(r.queued, Some(true));
        assert_eq!(
            r.warning.as_deref(),
            Some("会話の再開の確認には Gasho から答えられません。ターミナルで Resume を選んでください。")
        );
        // Answered in the terminal: the input follows.
        c.s().question_key("Enter");
        d.l().settle_until.lock().unwrap().clear();
        d.flush_input(SID).await.unwrap();
        assert_eq!(c.submitted(), ["続けて"]);
    });
}

#[test]
fn a_waiting_input_held_back_by_a_question_gasho_cannot_answer_shows_the_session_waiting_on_it_until_it_is_answered() {
    rt().block_on(async {
        let f = fixture();
        let c = FakeClaude::new();
        let d = typing(&f, c.clone());
        asking(
            &f,
            &c,
            Question {
                esc: "go back",
                on_resume: true,
            },
        );
        // Queued earlier, and tried by a refresh: no warning reaches Gasho from there.
        d.managed().enqueue(
            SID,
            QueuedInput {
                text: "続けて".into(),
                ..QueuedInput::default()
            },
        );
        d.flush_input(SID).await.unwrap();
        let view = || {
            d.launched_view(vec![crate::daemon::new_session_for_tests(SID, &folder_of(&f))])
                .remove(0)
        };
        let shown = view();
        assert_eq!(shown.status, SessionStatus::Waiting);
        let waiting_for = shown.waiting_for.unwrap();
        assert!(waiting_for.contains("gasho-daemon attach z"));
        assert!(!waiting_for.contains("端末"));
        assert!(c.submitted().is_empty());
        // Answered in the terminal: the next look sends the input at once (not after the wait between tries), and the
        // session is no longer shown waiting on the question.
        c.s().question_key("Enter");
        d.flush_input(SID).await.unwrap();
        assert_eq!(c.submitted(), ["続けて"]);
        let shown = view();
        assert_ne!(shown.status, SessionStatus::Waiting);
        assert_eq!(shown.waiting_for, None);
    });
}

#[test]
fn asked_about_resuming_while_claude_codes_file_still_says_idle_gasho_answers_and_types_the_input() {
    rt().block_on(async {
        let f = fixture();
        let c = FakeClaude::new();
        let d = typing(&f, c.clone());
        asking(
            &f,
            &c,
            Question {
                esc: "dismiss",
                on_resume: true,
            },
        );
        status(&f, "idle");
        let r = d.input("r", SID, "続けて", Switches::default(), Vec::new()).await;
        assert_eq!(c.s().question_keys, ["Enter"]);
        assert_eq!(c.submitted(), ["続けて"]);
        assert_eq!(
            r.warning.as_deref(),
            Some("次の返答は会話をすべて読み直すので、時間とトークンが多くかかります。")
        );
    });
}

#[test]
fn while_the_session_waits_for_a_permission_request_a_question_about_resuming_on_the_screen_gets_no_key() {
    rt().block_on(async {
        let f = fixture();
        let c = FakeClaude::new();
        let d = typing(&f, c.clone());
        asking(
            &f,
            &c,
            Question {
                esc: "resume",
                on_resume: true,
            },
        );
        f.registry(
            own_pid(),
            json!({ "pid": own_pid(), "sessionId": SID, "status": "waiting", "waitingFor": "permission prompt" }),
        );
        let r = d.input("r", SID, "続けて", Switches::default(), Vec::new()).await;
        assert!(c.s().question_keys.is_empty());
        assert!(c.submitted().is_empty());
        assert_eq!(r.queued, Some(true));
    });
}

#[test]
fn a_question_about_resuming_that_opens_as_enter_is_pressed_is_not_taken_for_sent_the_text_follows_once_it_is_answered()
{
    rt().block_on(async {
        let f = fixture();
        let c = FakeClaude::new();
        let d = typing(&f, c.clone());
        {
            let mut s = c.s();
            s.registry = Some(f.claude_dir.join("sessions").join(format!("{}.json", own_pid())));
            s.question_on_enter = Some(Question {
                esc: "dismiss",
                on_resume: true,
            });
        }
        let r = d.input("r", SID, "続けて", Switches::default(), Vec::new()).await;
        assert!(r.warning.unwrap().contains("まだ残っていれば送ります"));
        assert!(c.submitted().is_empty());
        assert_eq!(d.managed().pending(SID), 1);
        d.l().settle_until.lock().unwrap().clear();
        d.flush_input(SID).await.unwrap();
        assert_eq!(c.s().question_keys, ["Enter"]);
        assert_eq!(c.submitted(), ["続けて"]);
        assert_eq!(d.managed().pending(SID), 0);
    });
}

#[test]
fn after_a_stop_a_text_whose_late_enter_was_taken_is_not_sent_again_when_claude_code_puts_it_back_in_the_box() {
    rt().block_on(async {
        let f = fixture();
        let c = FakeClaude::new();
        c.s().enter_delay = Duration::from_millis(900);
        let d = typing(&f, c.clone());
        let r = d
            .input("r", SID, "テストを流して", Switches::default(), Vec::new())
            .await;
        assert!(r.warning.unwrap().contains("まだ残っていれば送ります"));
        sleep(Duration::from_millis(700)).await;
        // Claude Code took the Enter late and works on it.
        assert_eq!(c.submitted(), ["テストを流して"]);
        // The session is seen busy.
        status(&f, "busy");
        d.l().settle_until.lock().unwrap().clear();
        d.flush_input(SID).await.unwrap();
        status(&f, "idle");
        // Stopped before the reply: Claude Code puts the text back into the box.
        c.s().box_text = "テストを流して".into();
        d.l().settle_until.lock().unwrap().clear();
        d.flush_input(SID).await.unwrap();
        sleep(Duration::from_millis(300)).await;
        assert_eq!(c.submitted(), ["テストを流して"]);
        assert_eq!(d.managed().pending(SID), 0);
    });
}

#[test]
fn a_text_whose_enter_may_have_been_pressed_is_never_pasted_again_even_when_a_later_try_finds_no_prompt_box() {
    rt().block_on(async {
        let f = fixture();
        let c = FakeClaude::new();
        {
            let mut s = c.s();
            // The Enter key fails after it reached the pane, and Claude Code takes it late.
            s.enter_delay = Duration::from_millis(900);
            s.enter_fails = true;
        }
        let d = typing(&f, c.clone());
        let r = d
            .input("r", SID, "一度だけ送って", Switches::default(), Vec::new())
            .await;
        assert_eq!(r.queued, Some(true));
        c.s().enter_fails = false;
        assert!(d.managed().peek_mut(SID).unwrap().entered);
        // The next try finds no prompt box (the screen cannot be read): the text stays marked as entered.
        sleep(Duration::from_millis(700)).await;
        c.s().screen_fails_after = Some(1);
        d.l().settle_until.lock().unwrap().clear();
        let _ = d.flush_input(SID).await;
        c.s().screen_fails_after = None;
        assert!(d.managed().peek_mut(SID).unwrap().entered);
        d.l().settle_until.lock().unwrap().clear();
        d.flush_input(SID).await.unwrap();
        sleep(Duration::from_millis(300)).await;
        assert_eq!(c.submitted(), ["一度だけ送って"]);
        assert_eq!(d.managed().pending(SID), 0);
    });
}

#[test]
fn while_claude_works_nothing_is_typed_and_an_input_reports_only_its_own_outcome() {
    rt().block_on(async {
        let f = fixture();
        let c = FakeClaude::new();
        let d = typing(&f, c.clone());
        status(&f, "busy");
        let r = d.input("first", SID, "あとで", Switches::default(), Vec::new()).await;
        assert_eq!(r.queued, Some(true));
        assert_eq!(r.warning, None);
        assert!(c.submitted().is_empty());
        status(&f, "idle");
        // The earlier input goes first; this one waits, and says nothing of the earlier one's.
        let r = d
            .input(
                "mine",
                SID,
                "後の指示",
                Switches {
                    model: Some(SessionModel("opus".into())),
                    ..Switches::default()
                },
                Vec::new(),
            )
            .await;
        assert_eq!(r.queued, Some(true));
        assert_eq!(r.unapplied, None);
        assert_eq!(r.warning, None);
        assert_eq!(c.submitted(), ["あとで"]);
    });
}

#[test]
fn inputs_are_checked_before_anything_is_typed_and_files_are_mentioned_after_the_text() {
    rt().block_on(async {
        let f = fixture();
        let c = FakeClaude::new();
        let d = typing(&f, c.clone());
        let input = |text: &'static str, files: Vec<InputFile>| {
            let d = d.clone();
            async move { d.input("r", SID, text, Switches::default(), files).await }
        };
        assert!(input("   ", vec![]).await.error.unwrap().contains("入力が空です"));
        assert!(
            input("/model opus", vec![])
                .await
                .error
                .unwrap()
                .contains("入力欄のモデルの選択")
        );
        assert!(input("!", vec![]).await.error.unwrap().contains("実行するコマンド"));
        let long: &'static str = Box::leak("x".repeat(MAX_INPUT + 1).into_boxed_str());
        assert_eq!(MAX_INPUT, 20_000);
        assert_eq!(
            input(long, vec![]).await.error.as_deref(),
            Some("入力が長すぎます。20,000 文字までにしてください。")
        );
        assert!(
            d.input("r", "other", "x", Switches::default(), Vec::new())
                .await
                .error
                .unwrap()
                .contains("Gasho が起動したセッションだけ")
        );
        assert!(c.submitted().is_empty());
        let file = InputFile {
            name: "../画面 1.png".into(),
            data: base64::engine::general_purpose::STANDARD.encode("png"),
        };
        let r = input("見て", vec![file.clone()]).await;
        assert!(r.ok, "{:?}", r.error);
        let sent = c.submitted();
        let (text, mention) = sent[0].split_once("\n\n").unwrap();
        assert_eq!(text, "見て");
        // A space after the last @path, or Enter would take Claude Code's offer to complete it (#96).
        let path = mention.strip_prefix('@').unwrap().strip_suffix(' ').unwrap();
        assert!(path.starts_with(&*f.dir.join("attachments").join(SID).to_string_lossy()));
        assert!(path.ends_with("-1-画面_1.png"), "{path}");
        assert_eq!(std::fs::read_to_string(path).unwrap(), "png");
        // Files alone are mentioned alone, with the space; a text without files is typed as it is.
        let file = InputFile {
            name: "b.png".into(),
            ..file
        };
        let r = input("", vec![file]).await;
        assert!(r.ok, "{:?} {:?}", r.error, r.warning);
        assert!(input("  ただの文  ", vec![]).await.ok);
        let sent = c.submitted();
        assert!(
            sent[1].starts_with('@') && sent[1].ends_with("-1-b.png "),
            "{}",
            sent[1]
        );
        assert!(!sent[1].contains('\n'), "{}", sent[1]);
        assert_eq!(sent[2], "ただの文");
    });
}

#[test]
fn in_a_chat_a_text_starting_with_an_exclamation_mark_goes_to_the_model_as_a_message_and_runs_nothing() {
    rt().block_on(async {
        let f = fixture();
        let c = FakeClaude::new();
        let d = typing(&f, c.clone());
        d.managed().get_mut(SID).unwrap().profile = Some("chat".into());
        let input = |text: &'static str| {
            let d = d.clone();
            async move { d.input("r", SID, text, Switches::default(), Vec::new()).await }
        };
        for text in ["!touch x", "  !ls -a\n!rm y", "!"] {
            let r = input(text).await;
            assert!(r.ok, "{text:?} {:?}", r.error);
        }
        assert_eq!(c.ran(), Vec::<String>::new());
        assert_eq!(c.submitted(), [" !touch x", " !ls -a\n!rm y", " !"]);
        assert!(!c.s().shell);
        let file = InputFile {
            name: "a.png".into(),
            data: base64::engine::general_purpose::STANDARD.encode("png"),
        };
        // A chat started without Read takes no files, and nothing of them is kept.
        let r = d.input("r", SID, "見て", Switches::default(), vec![file.clone()]).await;
        assert_eq!(r.error.as_deref(), Some(crate::chat::CANNOT_READ_FILES));
        assert!(!f.dir.join("attachments").exists());
        assert_eq!(c.submitted().len(), 3);
        // With files, too: mentioned after the message, as for any other.
        d.managed().get_mut(SID).unwrap().reads_attachments = true;
        let r = d.input("r", SID, "!見て", Switches::default(), vec![file]).await;
        assert!(r.ok, "{:?}", r.error);
        let sent = c.submitted();
        assert!(
            sent[3].starts_with(" !見て\n\n@") && sent[3].ends_with("-1-a.png "),
            "{}",
            sent[3]
        );
        assert_eq!(c.ran(), Vec::<String>::new());
    });
}

#[test]
fn in_an_ordinary_session_a_text_starting_with_an_exclamation_mark_still_runs_in_the_shell() {
    rt().block_on(async {
        let f = fixture();
        let c = FakeClaude::new();
        let d = typing(&f, c.clone());
        let r = d
            .input("r", SID, "  !git status", Switches::default(), Vec::new())
            .await;
        assert!(r.ok, "{:?}", r.error);
        assert_eq!(c.ran(), ["git status"]);
        assert_eq!(c.submitted(), Vec::<String>::new());
        let r = d.input("r", SID, "!", Switches::default(), Vec::new()).await;
        assert!(r.error.unwrap().contains("実行するコマンド"));
    });
}

// ---- the texts of the automations (4rtofl/Gasho.Epic#1424) ----

/// An automation's text, sent to the session as its run sends it (daemon/automations.rs).
async fn automation_input(d: &Arc<Daemon>, text: &str) -> CommandResult {
    d.input_from("a", SID, text, Switches::default(), Vec::new(), InputFrom::Automation)
        .await
}

#[test]
fn an_automation_whose_text_starts_with_an_exclamation_mark_starts_a_session_that_gets_it_as_a_message() {
    rt().block_on(async {
        let f = fixture();
        let c = FakeClaude::new();
        {
            let mut s = c.s();
            s.file = Some(f.claude_dir.join("sessions").join(format!("{}.json", own_pid())));
            s.starts = true;
        }
        let (d, _sent) = f.daemon(c.clone());
        let added = d
            .on_automation_control(
                "automation.add",
                &json!({ "automation": {
                    "name": "朝のまとめ",
                    "trigger": { "type": "schedule", "at": "09:00" },
                    "folder": { "type": "path", "path": folder_of(&f) },
                    "prompt": "!git status を見て",
                } }),
            )
            .await;
        assert_eq!(added["ok"], json!(true), "{added}");
        // Run from a screen: its session starts, and the text is typed into it.
        d.on_hub_message(gasho_protocol::HubToDaemon::AutomationRun {
            request_id: "r".into(),
            id: added["automation"]["id"].as_str().unwrap().into(),
        });
        until("the automation's text to be sent", || {
            !c.submitted().is_empty() || !c.ran().is_empty()
        })
        .await;
        assert_eq!(c.ran(), Vec::<String>::new());
        assert_eq!(c.submitted(), [" !git status を見て"]);
    });
}

#[test]
fn an_automations_text_goes_to_an_ordinary_session_as_a_message_and_its_skill_as_it_is() {
    rt().block_on(async {
        let f = fixture();
        let c = FakeClaude::new();
        let d = typing(&f, c.clone());
        for text in ["!touch x", "  !ls -a\n!rm y", "!", "/epic-review 12", "PR #12 を見て"] {
            let r = automation_input(&d, text).await;
            assert!(r.ok, "{text:?} {:?}", r.error);
        }
        assert_eq!(c.ran(), Vec::<String>::new());
        assert_eq!(
            c.submitted(),
            [" !touch x", " !ls -a\n!rm y", " !", "/epic-review 12", "PR #12 を見て"]
        );
    });
}

#[test]
fn an_automations_text_is_typed_only_into_a_box_that_takes_messages() {
    rt().block_on(async {
        let f = fixture();
        let c = FakeClaude::new();
        let d = typing(&f, c.clone());
        // Left in shell mode, empty: the box is brought back to messages first.
        c.s().shell = true;
        let r = automation_input(&d, "PR #12 を見て").await;
        assert_eq!((r.ok, r.queued), (true, Some(false)), "{:?}", r.warning);
        assert_eq!(c.submitted(), ["PR #12 を見て"]);
        // In shell mode once the text is in: no Enter is pressed, the box is emptied, and the text waits.
        c.s().shell_on_paste = true;
        let r = automation_input(&d, "PR #13 を見て").await;
        assert_eq!((r.ok, r.queued), (true, Some(true)));
        {
            let s = c.s();
            assert_eq!((s.box_text.as_str(), s.shell), ("", false));
        }
        // The next try looks at the box in the same way, and sends the text once the box takes it as a message.
        d.l().settle_until.lock().unwrap().clear();
        d.flush_input(SID).await.unwrap();
        until("the text to wait again", || d.managed().pending(SID) == 1).await;
        assert_eq!(c.submitted(), ["PR #12 を見て"]);
        c.s().shell_on_paste = false;
        d.l().settle_until.lock().unwrap().clear();
        d.flush_input(SID).await.unwrap();
        until("the text to be sent", || c.submitted().len() == 2).await;
        assert_eq!(c.submitted(), ["PR #12 を見て", "PR #13 を見て"]);
        assert_eq!(c.ran(), Vec::<String>::new());
    });
}

#[test]
fn a_command_for_the_shell_from_a_screen_still_runs_also_when_it_was_scheduled_there() {
    rt().block_on(async {
        let f = fixture();
        let c = FakeClaude::new();
        let d = typing(&f, c.clone());
        let r = d.input("r", SID, "!git status", Switches::default(), Vec::new()).await;
        assert!(r.ok, "{:?}", r.error);
        d.start_scheduled();
        d.on_hub_message(gasho_protocol::HubToDaemon::ScheduleCreate {
            request_id: "r".into(),
            session_id: SID.into(),
            text: "!git diff".into(),
            send_at: (now_ms() + 200).into(),
        });
        until("the scheduled command to run", || c.ran().len() == 2).await;
        assert_eq!(c.ran(), ["git status", "git diff"]);
        assert_eq!(c.submitted(), Vec::<String>::new());
    });
}

// 4rtofl/Gasho.Daemon#622: a model that works in one session reaches the control socket, and ran commands in the folder
// of another one by it.
#[test]
fn what_gasho_daemon_session_sends_to_claude_code_is_a_message_also_one_that_starts_with_an_exclamation_mark() {
    use crate::control::{SessionCliIo, boxed, session_command};
    rt().block_on(async {
        let f = fixture();
        let c = FakeClaude::new();
        let d = typing(&f, c.clone());
        d.start_scheduled();
        let folder = folder_of(&f);
        // The session that starts is the one there is: what is then asked of the daemon is what the command asks.
        let started = json!({ "ok": true, "sessionId": SID });
        let list = json!({ "ok": true, "sessions": [{ "sessionId": SID, "name": "fake", "cwd": folder }] });
        let io = SessionCliIo {
            request: Box::new(|req| {
                let (d, started, list) = (d.clone(), started.clone(), list.clone());
                boxed(async move {
                    Ok(match req["op"].as_str().unwrap() {
                        "session.launch" | "session.fork" => started,
                        "session.list" => list,
                        _ => d.on_control(req).await,
                    })
                })
            }),
            read_file: Box::new(|_| Err("no file".into())),
            read_stdin: Box::new(|_| Err("no input".into())),
            out: Box::new(|_| {}),
            note: Box::new(|_| {}),
            sleep: Box::new(|_| boxed(async {})),
            caller_session_id: None,
            rename_wait: Duration::ZERO,
            poll: Duration::ZERO,
        };
        let run = async |args: &[&str]| {
            let before = c.submitted().len() + c.ran().len();
            let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
            session_command(&args, &io).await.unwrap();
            until("the text to be sent", || c.submitted().len() + c.ran().len() > before).await;
        };
        run(&["send", SID, "--text", "!touch a"]).await;
        run(&["launch", "--cwd", &folder, "--prompt", "!touch b"]).await;
        run(&["fork", SID, "--prompt", "!touch c"]).await;
        let at = crate::util::iso_time(now_ms() + 500);
        run(&["send", SID, "--text", "!touch d", "--at", &at]).await;
        assert_eq!(c.ran(), Vec::<String>::new());
        assert_eq!(c.submitted(), [" !touch a", " !touch b", " !touch c", " !touch d"]);
        // A command of Claude Code's goes as it is.
        run(&["send", SID, "--text", "/epic-review 12"]).await;
        assert_eq!(c.submitted().last().unwrap(), "/epic-review 12");
    });
}

// 4rtofl/Gasho.Daemon#622: the reply of the turn before, or what was said on the way, was told as the answer.
#[test]
fn a_subtask_on_claude_code_that_ended_goes_on_with_what_session_send_sends_and_is_told_by_that_turn() {
    rt().block_on(async {
        // Claude Code's file tells of the new turn as it takes the Enter, or only later.
        for at_once in [true, false] {
            let f = fixture();
            let opens = [("指摘を直して", Opens::Work)];
            let (c, d) = with_panels(&f, if at_once { &opens } else { &[] });
            {
                let mut mg = d.managed();
                let mut giver = ManagedSession::new("giver", "g", 1, &folder_of(&f), "作業");
                giver.orchestration = true;
                mg.add(giver);
                let m = mg.get_mut(SID).unwrap();
                m.launched_by = Some(SessionParent {
                    session_id: "giver".into(),
                    cwd: folder_of(&f),
                });
                m.subtask = Some(Subtask {
                    access: Access::Ask,
                    isolation: Isolation::Read,
                    foreign: false,
                    elsewhere: false,
                    base: None,
                    commander: false,
                });
            }
            d.bind_screen_key("k", "giver");
            // As it was read last, when the first turn had ended: it is not read again here.
            let mut info = crate::daemon::new_session_for_tests(SID, &folder_of(&f));
            info.status = SessionStatus::Idle;
            d.state.lock().unwrap().tracked.insert(SID.into(), info);
            let project = f
                .claude_dir
                .join("projects")
                .join(crate::history::project_dir_name(&folder_of(&f)));
            std::fs::create_dir_all(&project).unwrap();
            let transcript = Mutex::new(String::new());
            let says = |role: &str, text: &str, at: i64| {
                let content = json!([{ "type": "text", "text": text }]);
                let line = json!({ "type": role, "timestamp": crate::util::iso_time(at), "message": { "role": role, "content": content } });
                let mut all = transcript.lock().unwrap();
                *all += &format!("{line}\n");
                std::fs::write(project.join(format!("{SID}.jsonl")), &*all).unwrap();
            };
            let told = async || {
                let call = json!({ "op": "orchestration.call", "key": "k", "tool": "orchestration_collect", "arguments": { "waitSeconds": 0 } });
                let r = d.on_control(call).await;
                let answer: Value = serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
                let t = &answer["subtasks"][0];
                assert_eq!(t["session"], SID, "{answer}");
                (t["status"].clone(), t["reply"].clone())
            };
            let working = (json!("working"), Value::Null);
            let wrote = |status: &str, at: i64| {
                f.registry(own_pid(), json!({ "pid": own_pid(), "sessionId": SID, "status": status, "statusUpdatedAt": at }));
            };
            wrote("idle", now_ms() - 60_000);
            says("user", "実装して", now_ms() - 120_000);
            says("assistant", "実装しました。", now_ms() - 60_000);
            assert_eq!(told().await, (json!("done"), json!("実装しました。")));

            let send = json!({ "op": "session.input", "sessionId": SID, "text": "指摘を直して" });
            let r = d.on_control(send).await;
            assert_eq!(r["ok"], json!(true), "{r}");
            assert_eq!(c.submitted(), ["指摘を直して"]);
            assert_eq!(told().await, working, "just after it was sent ({at_once})");

            wrote("busy", now_ms());
            says("user", "指摘を直して", now_ms());
            says("assistant", "直しはじめます。", now_ms());
            assert_eq!(told().await, working, "on the way ({at_once})");

            says("assistant", "直しました。", now_ms());
            wrote("idle", now_ms());
            assert_eq!(told().await, (json!("done"), json!("直しました。")));
        }
    });
}

/// typing(), with a fake Claude Code in which the commands of `opens` open what they say, and which writes its file.
fn with_panels(f: &Fixture, opens: &[(&str, Opens)]) -> (Arc<FakeClaude>, Arc<Daemon>) {
    let c = FakeClaude::new();
    {
        let mut s = c.s();
        s.file = Some(f.claude_dir.join("sessions").join(format!("{}.json", own_pid())));
        s.opens = opens.iter().map(|(c, o)| (c.to_string(), o.clone())).collect();
    }
    let d = typing(f, c.clone());
    (c, d)
}

fn escs(c: &FakeClaude) -> usize {
    c.s().pressed.iter().filter(|k| *k == "Esc").count()
}

#[test]
fn a_panel_that_a_command_typed_from_gasho_opens_is_closed_with_esc_and_the_next_input_is_typed() {
    rt().block_on(async {
        let f = fixture();
        let (c, d) = with_panels(&f, &[("/tasks", Opens::Panel(1)), ("/powerup", Opens::Panel(2))]);
        let input = |text: &'static str| {
            let d = d.clone();
            async move { d.input(text, SID, text, Switches::default(), Vec::new()).await }
        };
        // A command refused is not typed, and the input after it goes in.
        assert!(input("/resume").await.error.unwrap().contains("過去の会話"));
        assert_eq!(input("hello").await.queued, Some(false));
        let r = input("/tasks").await;
        assert!(r.warning.unwrap().contains("閉じました"));
        assert_eq!(c.s().open, None);
        assert_eq!(input("続けて").await.queued, Some(false));
        // A panel that takes two Esc, as /config's.
        let r = input("/powerup").await;
        assert!(r.warning.unwrap().contains("閉じました"));
        assert_eq!(input("もう一度").await.queued, Some(false));
        assert_eq!(c.submitted(), ["hello", "/tasks", "続けて", "/powerup", "もう一度"]);
        assert_eq!(escs(&c), 3);
        assert_eq!(d.managed().pending(SID), 0);
    });
}

#[test]
fn a_command_that_opens_no_panel_makes_claude_work_or_asks_for_a_permission_is_left_alone() {
    rt().block_on(async {
        let f = fixture();
        let (c, d) = with_panels(&f, &[("/review", Opens::Work), ("/deploy", Opens::Permission)]);
        let input = |text: &'static str| {
            let d = d.clone();
            async move { d.input(text, SID, text, Switches::default(), Vec::new()).await }
        };
        for text in ["/clear", "/review"] {
            let r = input(text).await;
            assert_eq!((r.queued, r.warning), (Some(false), None), "{text}");
            status(&f, "idle");
        }
        let r = input("/deploy").await;
        assert_eq!(r.warning, None);
        // The permission request is the person's: it stays open, and the next input waits.
        assert_eq!(input("hello").await.queued, Some(true));
        assert!(c.s().open.is_some());
        assert_eq!(escs(&c), 0);
        assert_eq!(c.submitted(), ["/clear", "/review", "/deploy"]);
    });
}

#[test]
fn a_panel_that_opens_late_is_closed_before_the_next_input_and_one_opened_in_the_terminal_after_that_is_not() {
    rt().block_on(async {
        let f = fixture();
        let (c, d) = with_panels(&f, &[]);
        let input = |text: &'static str| {
            let d = d.clone();
            async move { d.input(text, SID, text, Switches::default(), Vec::new()).await }
        };
        assert_eq!(input("/slow").await.warning, None);
        // Its panel shows only after the command was answered.
        c.s().open(Opens::Panel(1), "/slow");
        assert_eq!(input("hello").await.queued, Some(false));
        assert_eq!(escs(&c), 1);
        // Someone opens one in the terminal: it is theirs, and the next input waits.
        c.s().open(Opens::Panel(1), "/config");
        assert_eq!(input("あとで").await.queued, Some(true));
        assert_eq!(escs(&c), 1);
        assert_eq!(c.submitted(), ["/slow", "hello"]);
    });
}

#[test]
fn a_dialog_that_opens_after_claude_worked_on_a_command_is_not_closed() {
    rt().block_on(async {
        let f = fixture();
        let (c, d) = with_panels(&f, &[("/review", Opens::Work)]);
        let input = |text: &'static str| {
            let d = d.clone();
            async move { d.input(text, SID, text, Switches::default(), Vec::new()).await }
        };
        // Claude works on the command, and an MCP server's question opens as it does: Esc would decline it.
        assert_eq!(input("/review").await.warning, None);
        c.s().open(Opens::Panel(1), "an MCP server's question");
        assert_eq!(input("hello").await.queued, Some(true));
        assert_eq!(escs(&c), 0);
        // The same when Claude is seen working only through its hooks, after the command was answered.
        c.s().key("Esc");
        assert_eq!(c.s().open, None);
        status(&f, "idle");
        d.flush_input(SID).await.unwrap();
        assert_eq!(input("/skill").await.warning, None);
        d.hook_seen(&json!({ "hook_event_name": "PreToolUse", "session_id": SID, "tool_use_id": "t1" }));
        c.s().open(Opens::Panel(1), "an MCP server's question");
        assert_eq!(input("あとで").await.queued, Some(true));
        assert_eq!(escs(&c), 1);
        assert_eq!(c.submitted(), ["/review", "hello", "/skill"]);
    });
}

#[test]
fn the_question_about_resuming_the_conversation_is_not_closed_as_a_commands_panel() {
    rt().block_on(async {
        let f = fixture();
        let (c, d) = with_panels(&f, &[]);
        let input = |text: &'static str| {
            let d = d.clone();
            async move { d.input(text, SID, text, Switches::default(), Vec::new()).await }
        };
        assert_eq!(input("/slow").await.warning, None);
        c.s().open(Opens::Resume, "");
        assert_eq!(input("hello").await.queued, Some(true));
        assert_eq!(escs(&c), 0);
        assert_eq!(c.submitted(), ["/slow"]);
    });
}

#[test]
fn a_rename_is_typed_as_rename_and_one_still_waiting_is_replaced() {
    rt().block_on(async {
        let f = fixture();
        let c = FakeClaude::new();
        let d = typing(&f, c.clone());
        status(&f, "busy");
        assert_eq!(d.rename(SID, "a", "r1").await.queued, Some(true));
        assert_eq!(d.rename(SID, "  新しい名前  ", "r2").await.queued, Some(true));
        assert_eq!(d.managed().get(SID).unwrap().name, "新しい名前");
        assert_eq!(
            d.managed()
                .waiting(SID)
                .iter()
                .map(|i| i.text.as_str())
                .collect::<Vec<_>>(),
            ["/rename 新しい名前"]
        );
        assert!(d.rename(SID, "一行目\n二行目", "r3").await.error.is_some());
        status(&f, "idle");
        d.flush_input(SID).await.unwrap();
        assert_eq!(c.submitted(), ["/rename 新しい名前"]);
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(f.dir.join("managed.json")).unwrap()).unwrap();
        assert_eq!(saved[0]["name"], "新しい名前");
    });
}

#[test]
fn a_rename_that_waits_while_clear_gives_the_session_a_new_id_waits_under_the_new_id() {
    // launch.test.ts:635.
    const NEW: &str = "11111111-2222-3333-4444-666666666667";
    rt().block_on(async {
        let f = fixture();
        let c = FakeClaude::new();
        let d = typing(&f, c.clone());
        status(&f, "busy");
        // /clear while the new name is saved.
        let held = d.l().save_lock.lock().await;
        let renaming = tokio::spawn({
            let d = d.clone();
            async move { d.rename(SID, "y", "r1").await }
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(d.managed().rekey(SID, NEW));
        drop(held);
        assert_eq!(renaming.await.unwrap().queued, Some(true));
        assert_eq!(
            d.managed()
                .waiting(NEW)
                .iter()
                .map(|i| i.text.as_str())
                .collect::<Vec<_>>(),
            ["/rename y"]
        );
        assert_eq!(d.managed().pending(SID), 0);
    });
}

// ---- the control socket (control.test.ts) ----

#[test]
fn through_the_socket_a_launch_is_the_daemons_and_the_rename_and_the_prompt_wait_on_its_input_queue_in_that_order() {
    use crate::control::{REQUEST_WAIT, SessionCliIo, boxed, control_request, session_command};
    rt().block_on(async {
        let f = fixture();
        let mut fake = FakeStart::new(&f);
        fake.trusted = true;
        fake.listed_as = Some("wt-3c");
        let fake = Arc::new(fake);
        let (d, _) = f.daemon(fake.clone());
        // Busy: the inputs stay on the queue, where the daemon types them from once the session is idle.
        f.registry(own_pid(), json!({ "pid": own_pid(), "status": "busy" }));
        // Claude Code lists a new session under a name of its own, whatever --remote-control was given.
        let listed_as = |name: &str| {
            f.write_agents(json!([{ "pid": own_pid(), "sessionId": SID, "cwd": folder_of(&f), "name": name, "status": "busy" }]))
        };
        // Once the session has started, it is listed under its folder's name; once renamed, under its own.
        let d2 = d.clone();
        let agents = f.agents.clone();
        let folder = folder_of(&f);
        let follow = Arc::new(AtomicBool::new(true));
        let following = follow.clone();
        tokio::spawn(async move {
            while following.load(Ordering::SeqCst) {
                sleep(Duration::from_millis(50)).await;
                let renamed = d2.managed().waiting(SID).iter().any(|i| i.text.starts_with("/rename"));
                let name = if renamed { "impl-79" } else { "wt-3c" };
                if d2.managed().has(SID) && following.load(Ordering::SeqCst) {
                    let row = json!([{ "pid": own_pid(), "sessionId": SID, "cwd": folder, "name": name, "status": "busy" }]);
                    std::fs::write(&agents, row.to_string()).unwrap();
                }
            }
        });
        d.start_control().await;
        let file = control_socket_of(&f.dir);
        let out = Arc::new(Mutex::new(Vec::<String>::new()));
        let printed = out.clone();
        let io = SessionCliIo {
            request: Box::new(move |req| {
                let file = file.clone();
                boxed(async move { control_request(&file, &req, REQUEST_WAIT).await })
            }),
            read_file: Box::new(|_| Ok(String::new())),
            read_stdin: Box::new(|_| Ok(String::new())),
            out: Box::new(move |s| printed.lock().unwrap().push(s.to_string())),
            note: Box::new(|_| {}),
            sleep: Box::new(|d| boxed(tokio::time::sleep(d))),
            caller_session_id: None,
            rename_wait: Duration::from_secs(10),
            poll: Duration::from_millis(50),
        };
        let args: Vec<String> = ["launch", "--cwd", &folder_of(&f), "--name", "impl-79", "--prompt", "Issue #79 を実装して"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        session_command(&args, &io).await.unwrap();
        assert_eq!(fake.started.lock().unwrap()[0].args[0], "--remote-control=impl-79");
        let r: Value = serde_json::from_str(&out.lock().unwrap()[0]).unwrap();
        assert_eq!(r["sessionId"], SID);
        assert_eq!(r["name"], "impl-79");
        assert_eq!(r["cwd"], json!(folder_of(&f)));
        assert!(regex::Regex::new("^gasho-impl-79-[0-9a-f]{4}$").unwrap().is_match(r["terminal"].as_str().unwrap()));
        assert_eq!(
            d.managed().waiting(SID).iter().map(|i| i.text.as_str()).collect::<Vec<_>>(),
            ["/rename impl-79", "Issue #79 を実装して"]
        );
        // The list shows the name Claude Code lists, with Gasho's when it differs.
        follow.store(false, Ordering::SeqCst);
        sleep(Duration::from_millis(100)).await;
        listed_as("wt-3c");
        d.refresh_wait().await;
        let listed = d.control_sessions();
        assert_eq!(
            listed,
            [json!({ "sessionId": SID, "name": "wt-3c", "gashoName": "impl-79", "cwd": folder_of(&f), "agent": "claude", "terminal": r["terminal"], "account": "home", "status": "busy", "pendingInputs": 2 })]
        );
        // Only sessions Gasho started take input, as from the Gasho server.
        let refused = control_request(
            &control_socket_of(&f.dir),
            &json!({ "op": "session.input", "sessionId": "other", "text": "x" }),
            REQUEST_WAIT,
        )
        .await
        .unwrap();
        assert_eq!(refused["ok"], json!(false));
        assert!(refused["error"].as_str().unwrap().contains("Gasho が起動したセッションだけ"));
    });
}

// ---- removing a worktree (worktrees.test.ts) ----

#[test]
fn the_daemon_ends_the_sessions_in_the_worktree_those_outside_gasho_first_then_removes_it_and_its_branch() {
    let t = crate::worktrees::tests::setup();
    rt().block_on(async {
        let f = fixture();
        let fake = Arc::new(FakeStart::new(&f));
        let (d, _) = f.daemon(fake.clone());
        let done = t.done.to_string_lossy().into_owned();
        let wip = t.wip.to_string_lossy().into_owned();
        let (mine, mine_c) = child(false);
        let (orca, orca_c) = child(false);
        let (elsewhere, elsewhere_c) = child(false);
        f.write_agents(json!([
            { "pid": mine, "sessionId": "mine", "cwd": done, "name": "done-impl", "status": "idle" },
            { "pid": orca, "sessionId": "orca", "cwd": done, "name": "orca-review", "status": "idle" },
            { "pid": elsewhere, "sessionId": "elsewhere", "cwd": wip, "status": "idle" },
        ]));
        for (id, pid, cwd) in [("mine", mine, &done), ("elsewhere", elsewhere, &wip)] {
            f.registry(pid, json!({ "pid": pid, "sessionId": id, "status": "busy" }));
            d.managed()
                .add(ManagedSession::new(id, &format!("t-{id}"), pid, cwd, id));
        }
        d.refresh_wait().await;
        // Changes are refused before anything ends.
        std::fs::write(t.done.join("new.txt"), "x").unwrap();
        let refused = d.remove_worktree(&done, None, false, &[]).await;
        assert_eq!(refused.changes.map(|c| c.uncommitted.0), Some(1));
        assert!(is_alive(orca) && is_alive(mine));
        std::fs::remove_file(t.done.join("new.txt")).unwrap();
        assert!(
            d.remove_worktree(&done, Some("main"), false, &[])
                .await
                .error
                .unwrap()
                .contains("checkout しているブランチではありません")
        );
        // Through the control socket: as from the screen, with the names of the sessions that ended.
        let r = d.on_control(json!({ "op": "worktree.remove", "path": done })).await;
        assert_eq!(r["ok"], json!(true), "{r}");
        assert_eq!(r["ended"], json!(["orca", "mine"]));
        assert_eq!(
            r["endedSessions"],
            json!([{ "sessionId": "orca", "name": "orca-review" }, { "sessionId": "mine", "name": "done-impl" }])
        );
        assert_eq!(r["branch"], "feat/done");
        assert!(!t.done.exists());
        assert!(!is_alive(orca) && !is_alive(mine) && is_alive(elsewhere));
        assert!(d.managed().has("elsewhere") && !d.managed().has("mine"));
        // The branch stays, as from the screen; with `branch`, it goes too.
        assert_eq!(t.branches(), ["feat/done", "feat/wip", "main"]);
        f.write_agents(json!([{ "pid": elsewhere, "sessionId": "elsewhere", "cwd": wip, "status": "idle" }]));
        let r = d.remove_worktree(&wip, Some("feat/wip"), false, &[]).await;
        assert_eq!(r.ended, Some(vec!["elsewhere".to_string()]));
        assert_eq!(t.branches(), ["feat/done", "main"]);
        for c in [mine_c, orca_c, elsewhere_c] {
            kill_child(&c);
        }
    });
}

// 4rtofl/Gasho.Epic#1082: a screen asks worktree.check about the worktrees it remembers and no repository has, so it is
// told of a removal after the repositories without the worktree.
#[test]
fn a_worktree_removed_from_a_screen_or_with_the_command_is_told_after_the_repositories_without_it() {
    use crate::control::{WorktreeCliIo, boxed, control_request, worktree_command};
    /// Of a message sent: the folders of the first repository's worktrees (repos), worktree.removed as it is, or whether
    /// a command was done.
    fn told(m: &str) -> Option<Value> {
        let v: Value = serde_json::from_str(m).unwrap();
        match v["type"].as_str()? {
            "repos" => {
                let worktrees = v["repos"][0]["worktrees"].as_array().unwrap();
                Some(worktrees.iter().map(|w| w["path"].clone()).collect())
            }
            "worktree.removed" => Some(v),
            "command.result" => Some(v["result"]["ok"].clone()),
            _ => None,
        }
    }
    let t = crate::worktrees::tests::setup();
    rt().block_on(async {
        let f = fixture();
        let (d, mut sent) = f.daemon(Arc::new(FakeStart::new(&f)));
        let path = |p: &Path| p.to_string_lossy().into_owned();
        let (repo, done, wip) = (path(&t.repo), path(&t.done), path(&t.wip));
        d.registered.lock().await.register(&t.repo).await.unwrap();
        d.refresh_repos().await;
        let told_since = |sent: &mut tokio::sync::mpsc::UnboundedReceiver<String>| {
            let mut all = Vec::new();
            while let Ok(m) = sent.try_recv() {
                all.extend(told(&m));
            }
            all
        };
        assert_eq!(told_since(&mut sent), [json!([repo, done, wip])]);

        // From a screen. One that is not removed is not told.
        let mut from_a_screen = async |path: &str| {
            let m = json!({ "type": "worktree.remove", "requestId": "r", "path": path });
            d.on_hub_message(serde_json::from_value(m).unwrap());
            let mut all = Vec::new();
            while !all.last().is_some_and(Value::is_boolean) {
                all.extend(told(&sent.recv().await.unwrap()));
            }
            all
        };
        std::fs::write(t.done.join("new.txt"), "x").unwrap();
        assert_eq!(from_a_screen(&done).await, [json!(false)]);
        std::fs::remove_file(t.done.join("new.txt")).unwrap();
        let removed = json!({ "type": "worktree.removed" });
        assert_eq!(
            from_a_screen(&done).await,
            [json!([repo, wip]), removed.clone(), json!(true)]
        );
        assert!(!t.done.exists());

        // With `gasho-daemon worktree remove`, over the control socket.
        d.start_control().await;
        let socket = control_socket_of(&f.dir);
        let io = WorktreeCliIo {
            request: Box::new(move |req, wait| {
                let socket = socket.clone();
                boxed(async move { control_request(&socket, &req, wait).await })
            }),
            out: Box::new(|_| {}),
            resolve: Box::new(|p| p.to_string()),
        };
        // Its commit is pushed nowhere, so it takes --force.
        t.commit(&t.wip, "wip work");
        let args = ["remove".to_string(), wip.clone()];
        worktree_command(&args, &io).await.unwrap_err();
        let forced = [&args[..], &["--force".to_string()]].concat();
        worktree_command(&forced, &io).await.unwrap();
        assert!(!t.wip.exists());
        assert_eq!(told_since(&mut sent), [json!([repo]), removed]);
    });
}

// ---- what #3 reads, for the sessions Gasho starts ----

#[test]
fn the_screen_of_a_session_started_from_gasho_gives_its_model_and_effort_until_the_transcript_has_them_and_its_skills_include_the_plugins()
 {
    rt().block_on(async {
        let f = fixture();
        let plugin = f.dir.join("claude-plugin");
        let skill = plugin.join("skills").join("launch-gasho-session");
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(
            skill.join("SKILL.md"),
            "---\nname: launch-gasho-session\ndescription: Starts a session in a worktree.\n---\n",
        )
        .unwrap();
        let fake = Arc::new(FakeStart::new(&f));
        let mut launched = Launched::new(
            fake.clone(),
            f.dir.join("managed.json"),
            HOST.into(),
            Some(plugin.clone()),
        );
        launched.enter_wait = Duration::from_millis(400);
        let (hub, mut sent) = crate::hub_client::connected();
        let d = Daemon::new(f.config(), launched, hub);
        d.state.lock().unwrap().can_launch = true;
        d.start_refreshing();
        let r = d
            .launch(&folder_of(&f), Some("shown"), true, None, false, None, None, None)
            .await;
        assert!(r.ok);
        assert_eq!(
            fake.started.lock().unwrap()[0]
                .args
                .iter()
                .filter(|a| *a == "--plugin-dir")
                .count(),
            1
        );
        // The banner says "Opus 5.5 · Claude Ultra" and the line above the prompt box "◐ medium · /effort".
        d.refresh_wait().await;
        let info = d.state.lock().unwrap().tracked.get(SID).cloned().unwrap();
        assert_eq!(info.model.as_deref(), Some("Opus 5.5"));
        assert_eq!(info.effort, Some(EffortLevel::Medium));
        assert_eq!(info.ultracode, Some(false));
        let _ = sessions_sent(&mut sent);
        d.on_hub_message(HubToDaemon::SessionSkills {
            request_id: "r".into(),
            session_id: SID.into(),
        });
        let mut skills = None;
        for _ in 0..100 {
            sleep(Duration::from_millis(20)).await;
            while let Ok(m) = sent.try_recv() {
                let v: Value = serde_json::from_str(&m).unwrap();
                if v["type"] == "command.result" && v["requestId"] == "r" {
                    skills = Some(v["result"]["skills"].clone());
                }
            }
            if skills.is_some() {
                break;
            }
        }
        let skills = skills.unwrap();
        assert!(
            skills
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s["name"].as_str().unwrap().ends_with("launch-gasho-session")),
            "{skills}"
        );
    });
}

#[test]
fn the_forks_kept_in_managed_json_are_remembered_for_the_tokens_also_one_that_has_ended() {
    rt().block_on(async {
        let f = fixture();
        std::fs::write(
            f.dir.join("managed.json"),
            json!([
                { "sessionId": "fork-now", "previousIds": ["fork-first"], "pid": 999_999_999, "cwd": "/x", "name": "x", "launchedAt": 1, "forkOf": "s0", "forkedAt": 1_795_000_000_000_i64, "terminal": "t" },
                { "sessionId": "plain", "pid": 999_999_999, "cwd": "/x", "name": "y", "launchedAt": 1, "terminal": "u" },
            ])
            .to_string(),
        )
        .unwrap();
        let (d, _) = f.daemon(Arc::new(FakeStart::new(&f)));
        d.load_managed().await;
        // Its Claude Code has ended: it is no longer kept, and its fork stays known under the id it was forked under.
        assert!(!d.managed().has("fork-now"));
        d.count_removed("fork-now").await;
        let forks: Value = serde_json::from_str(&std::fs::read_to_string(f.dir.join("token-forks.json")).unwrap()).unwrap();
        assert_eq!(forks, json!({ "fork-first": 1_795_000_000_000_i64 }));
        // A session kept is counted, with when it was forked.
        let mut m = ManagedSession::new("counted", "t", own_pid(), "/x", "z");
        m.rest.insert("forkedAt".into(), json!(5));
        d.managed().add(m);
        assert_eq!(d.counted_sessions(), [("counted".to_string(), Some(5))]);
    });
}

#[test]
fn a_plugin_is_told_a_session_gasho_started_is_managed_with_the_name_it_was_given() {
    rt().block_on(async {
        let f = fixture();
        let fake = Arc::new(FakeStart::new(&f));
        let launched = Launched::new(fake, f.dir.join("managed.json"), HOST.into(), None);
        let (hub, _sent) = crate::hub_client::connected();
        let d = Daemon::new(f.config(), launched, hub);
        let folder = folder_of(&f);
        for (id, name) in [("mine", "claude-name"), ("outside", "outside-name")] {
            let mut info = crate::daemon::new_session_for_tests(id, &folder);
            info.name = Some(name.into());
            info.git_branch = Some("main".into());
            d.state.lock().unwrap().tracked.insert(id.into(), info);
        }
        d.managed()
            .add(ManagedSession::new("mine", "t", own_pid(), &folder, "given"));
        let mine = d.plugin_session("mine").await.unwrap();
        assert!(mine.managed);
        assert_eq!(mine.name.as_deref(), Some("given"));
        assert_eq!(mine.git_branch.as_deref(), Some("main"));
        let outside = d.plugin_session("outside").await.unwrap();
        assert!(!outside.managed);
        assert_eq!(outside.name.as_deref(), Some("outside-name"));
        // Before the first refresh too: a plugin's call and the notification of a Stop hook do not wait for it.
        let at = std::time::Instant::now();
        assert!(d.plugin_session("unknown").await.is_none());
        assert!(at.elapsed() < crate::daemon::FIRST_REFRESH_WAIT);
    });
}

// managed.test.ts:149 (the saving; managed/tests.rs has the reading)
#[test]
fn saves_close_together_are_written_one_at_a_time_and_the_last_state_is_kept() {
    rt().block_on(async {
        let f = fixture();
        let file = f.dir.join("state").join("managed.json");
        let launched = Launched::new(Arc::new(FakeStart::new(&f)), file.clone(), HOST.into(), None);
        let (hub, _sent) = crate::hub_client::connected();
        let d = Daemon::new(f.config(), launched, hub);
        // A rename and a refresh that save at the same time.
        d.managed().add(ManagedSession::new("s1", "z1", 1, "/x", "x"));
        let first = {
            let d = d.clone();
            tokio::spawn(async move { d.try_save_managed().await })
        };
        d.managed().set_name("s1", "renamed");
        d.managed().add(ManagedSession::new("s2", "z2", 2, "/y", "y"));
        let (a, b) = tokio::join!(first, d.try_save_managed());
        a.unwrap().unwrap();
        b.unwrap();
        let saved: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(
            saved.iter().map(|m| m["name"].as_str().unwrap()).collect::<Vec<_>>(),
            ["renamed", "y"]
        );
        let left: Vec<String> = std::fs::read_dir(file.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(left, ["managed.json"]);
    });
}

#[test]
fn a_session_starts_with_the_default_account_its_claude_config_dir_linking_to_the_rest_of_home() {
    rt().block_on(async {
        let f = fixture();
        let id = "0f8fad5b-d9cb-469f-a165-70867728950e";
        let account = f.dir.join("accounts/claude").join(id);
        std::fs::create_dir_all(&account).unwrap();
        std::fs::write(account.join(".credentials.json"), "{}").unwrap();
        std::fs::write(
            f.dir.join("accounts.json"),
            json!({ "claude": { "default": id, "accounts": [id] } }).to_string(),
        )
        .unwrap();
        let fake = Arc::new(FakeStart::new(&f));
        let (d, _) = f.daemon(fake.clone());
        let r = d
            .launch(
                &folder_of(&f),
                Some("account-test"),
                true,
                None,
                false,
                None,
                None,
                None,
            )
            .await;
        assert!(r.ok, "{:?}", r.error);
        let started = fake.started.lock().unwrap().clone();
        assert_eq!(
            started[0].env.get("CLAUDE_CONFIG_DIR").map(PathBuf::from),
            Some(account.clone())
        );
        // Its conversations go where gasho-daemon reads them.
        assert_eq!(
            std::fs::read_link(account.join("sessions")).unwrap(),
            f.claude_dir.join("sessions")
        );
        // The capabilities tell the accounts, the default among them.
        let accounts = d.accounts.machine(true, false, false).claude.unwrap().accounts;
        let ids: Vec<(&str, bool)> = accounts.iter().map(|a| (a.id.as_str(), a.default)).collect();
        assert_eq!(ids, [("home", false), (id, true)]);
    });
}

// 4rtofl/Gasho.Epic#312
#[test]
fn the_sessions_list_the_inputs_waiting_one_can_be_cancelled_and_the_first_is_typed_next() {
    rt().block_on(async {
        let f = fixture();
        let c = FakeClaude::new();
        let d = typing(&f, c.clone());
        let listed = |d: &Arc<Daemon>| {
            d.launched_view(vec![crate::daemon::new_session_for_tests(SID, "/w")])
                .remove(0)
                .queued_inputs
        };
        // Claude asks for a permission: what is sent waits.
        status(&f, "waiting");
        let file = InputFile {
            name: "画面.png".into(),
            data: base64::engine::general_purpose::STANDARD.encode("png"),
        };
        for (id, text, files) in [
            ("a", "続けて", vec![]),
            ("b", "!git status", vec![]),
            ("c", "見て", vec![file]),
        ] {
            let r = d.input(id, SID, text, Switches::default(), files).await;
            assert_eq!(r.queued, Some(true), "{:?}", r.error);
        }
        assert!(c.submitted().is_empty());

        let shown = |d: &Arc<Daemon>| {
            listed(d)
                .unwrap()
                .into_iter()
                .map(|w| (w.id, w.text, w.files.unwrap_or_default(), w.next))
                .collect::<Vec<_>>()
        };
        let plain = |id: &str, text: &str, files: &[&str]| {
            (
                id.to_string(),
                text.to_string(),
                files.iter().map(|f| f.to_string()).collect(),
                false,
            )
        };
        // A shell command waits for the work to end; the files are named apart from the text.
        assert_eq!(
            shown(&d),
            [
                plain("a", "続けて", &[]),
                ("b".into(), "!git status".into(), vec![], true),
                plain("c", "見て", &["画面.png"]),
            ]
        );
        assert!(d.cancel_input(SID, "b").await.ok);
        assert_eq!(
            shown(&d),
            [plain("a", "続けて", &[]), plain("c", "見て", &["画面.png"])]
        );
        assert!(d.cancel_input(SID, "b").await.error.unwrap().contains("取り消せません"));

        // The permission is refused: Claude stops, and the first one sent is its next instruction.
        status(&f, "idle");
        d.flush_input(SID).await.unwrap();
        assert_eq!(c.submitted(), ["続けて"]);
        assert_eq!(shown(&d), [plain("c", "見て", &["画面.png"])]);
    });
}

const ACCOUNT: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";

/// A saved account of Claude Code besides "home", as accounts.rs keeps one: listed in accounts.json, with a folder of its
/// own. Gives its folder.
fn saved_account(f: &Fixture) -> PathBuf {
    let dir = f.dir.join("accounts/claude").join(ACCOUNT);
    std::fs::create_dir_all(&dir).unwrap();
    let saved = json!({ "claude": { "default": "home", "accounts": [ACCOUNT] } });
    std::fs::write(f.dir.join("accounts.json"), saved.to_string()).unwrap();
    dir
}

#[test]
fn a_session_starts_with_the_account_asked_for_keeps_it_and_says_it() {
    rt().block_on(async {
        let f = fixture();
        let dir = saved_account(&f);
        let fake = Arc::new(FakeStart::new(&f));
        let (d, mut sent) = f.daemon(fake.clone());
        let folder = folder_of(&f);
        let launch = |agent: Option<AgentKind>, account: Option<&'static str>| {
            d.launch_with_profile(
                &folder,
                Some("acc"),
                Trust::Yes,
                agent,
                false,
                None,
                None,
                None,
                None,
                account,
                StartOptions::default(),
                None,
            )
        };
        let picks = |sent: &mut tokio::sync::mpsc::UnboundedReceiver<String>| {
            d.emit_capabilities();
            let mut last = Value::Null;
            while let Ok(m) = sent.try_recv() {
                let v: Value = serde_json::from_str(&m).unwrap();
                if v["type"] == "capabilities" {
                    last = v;
                }
            }
            last["canPickAccount"].clone()
        };

        // Also before the Gasho server tells any Beta feature (Stable).
        assert_eq!(picks(&mut sent), json!(true));
        assert!(
            launch(None, Some("nope"))
                .await
                .error
                .unwrap()
                .contains("保存されていません")
        );
        assert!(launch(Some(AgentKind::Codex), Some(ACCOUNT)).await.error.is_some());
        let r = launch(None, Some(ACCOUNT)).await;
        assert_eq!(r.session_id.as_deref(), Some(SID), "{r:?}");
        let env = fake.started.lock().unwrap()[0].env.clone();
        assert_eq!(
            env.get("CLAUDE_CONFIG_DIR").map(String::as_str),
            Some(&*dir.to_string_lossy())
        );
        assert_eq!(d.managed().get(SID).unwrap().account.as_deref(), Some(ACCOUNT));
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(f.dir.join("managed.json")).unwrap()).unwrap();
        assert_eq!(saved[0]["account"], ACCOUNT);
        let info = d.launched_view(vec![crate::daemon::new_session_for_tests(SID, &folder)]);
        assert_eq!(info[0].account.as_deref(), Some(ACCOUNT));
        assert_eq!(d.control_sessions()[0]["account"], ACCOUNT);
        // What runs for it runs with its account: its turns' titles, `claude agents`, its skills' claude.ai account.
        assert_eq!(d.claude_account_of(SID).as_deref(), Some(ACCOUNT));
        assert_eq!(
            d.claude_list_env(d.claude_account_of(SID).as_deref()),
            [("CLAUDE_CONFIG_DIR".to_string(), dir.to_string_lossy().into_owned())]
        );
        assert_eq!(d.accounts.claude_json(ACCOUNT), dir.join(".claude.json"));

        // An account in use is logged out only once that is confirmed: the sessions are named.
        d.on_hub_message(HubToDaemon::AccountLogout {
            request_id: "out".into(),
            agent: AgentKind::Claude,
            account: ACCOUNT.into(),
            force: None,
        });
        let answer = loop {
            let v: Value = serde_json::from_str(&sent.recv().await.unwrap()).unwrap();
            if v["type"] == "command.result" && v["requestId"] == "out" {
                break v["result"].clone();
            }
        };
        assert_eq!(answer["ok"], false);
        assert_eq!(answer["inUse"], json!([SID]));
        assert!(dir.is_dir());
    });
}

#[test]
fn without_an_account_asked_for_a_session_starts_with_the_default_as_before_and_records_it() {
    rt().block_on(async {
        let f = fixture();
        saved_account(&f);
        let fake = Arc::new(FakeStart::new(&f));
        let (d, _) = f.daemon(fake.clone());
        assert!(
            d.launch(&folder_of(&f), Some("plain"), true, None, false, None, None, None)
                .await
                .ok
        );
        assert!(!fake.started.lock().unwrap()[0].env.contains_key("CLAUDE_CONFIG_DIR"));
        assert_eq!(d.managed().get(SID).unwrap().account.as_deref(), Some("home"));
    });
}

// Read when a session starts: Claude Code is given Gasho's MCP server with every tool (the figures' and set_steps),
// allowed, and the paragraphs on the figures of a reply and on the steps; without the program of the server (not
// known), it starts as before. Never CLAUDE_CODE_ENABLE_TODO_TOOLS: the steps are not written twice.
#[test]
fn claude_code_gets_gashos_mcp_server_with_every_tool_and_their_paragraphs() {
    rt().block_on(async {
        let mcp_config =
            r#"--mcp-config={"mcpServers":{"gasho":{"command":"/opt/gasho/current/gasho-daemon","args":["mcp","--tools","visuals,steps"]}}}"#;
        let tools = "--allowedTools=mcp__gasho__visual_guide,mcp__gasho__visual_check,mcp__gasho__set_steps";
        let prompt_of = |args: &[String]| {
            let at = args.iter().position(|a| a == "--append-system-prompt").unwrap();
            args[at + 1].clone()
        };
        let mut prompts = Vec::new();
        for with in [false, true] {
            let f = fixture();
            let fake = Arc::new(FakeStart::new(&f));
            let (d, _) = if with {
                f.daemon_with_mcp(fake.clone())
            } else {
                f.daemon(fake.clone())
            };
            assert!(
                d.launch(&folder_of(&f), Some("plain"), true, None, false, None, None, None)
                    .await
                    .ok
            );
            let s = fake.started.lock().unwrap()[0].clone();
            assert_eq!(s.args.iter().any(|a| a == mcp_config), with, "{:?}", s.args);
            assert_eq!(s.args.iter().any(|a| a == tools), with, "{:?}", s.args);
            assert!(!s.args.iter().any(|a| a == "--strict-mcp-config"));
            assert!(!s.env.contains_key("CLAUDE_CODE_ENABLE_TODO_TOOLS"), "{:?}", s.env);
            prompts.push(prompt_of(&s.args));
        }
        assert!(!prompts[0].contains("gasho-ui") && !prompts[0].contains("set_steps"));
        assert_eq!(
            prompts[1],
            format!("{}{}{}", prompts[0], crate::visuals::RULE_TEXT, crate::steps::RULE_TEXT)
        );

        // A chat: Gasho's server alone, with its tools and the paragraphs.
        let f = fixture();
        let fake = Arc::new(FakeStart::new(&f));
        let (d, _) = f.daemon_with_mcp(fake.clone());
        let r = d
            .launch_with_profile(
                &folder_of(&f),
                Some("天気"),
                Trust::Yes,
                Some(AgentKind::Claude),
                false,
                None,
                None,
                None,
                Some(SessionProfile::Chat),
                None,
                StartOptions::default(),
                None,
            )
            .await;
        assert_eq!(r.session_id.as_deref(), Some(SID), "{r:?}");
        let args = fake.started.lock().unwrap()[0].args.clone();
        let mcp = crate::session_args::GashoMcp {
            program: "/opt/gasho/current/gasho-daemon".into(),
            tools: crate::session_args::Tools::ALL,
            screen: None,
        };
        for a in crate::chat::claude_chat_args(Some(&mcp), true) {
            assert!(args.contains(&a), "{a} in {args:?}");
        }
        assert_eq!(
            prompt_of(&args),
            format!("{}{}", crate::visuals::RULE_TEXT, crate::steps::RULE_TEXT)
        );
        assert!(!args.iter().any(|a| a == "--plugin-dir"));
    });
}

// 4rtofl/Gasho.Daemon#343: the tables of a reply (data-table, and the rule's paragraph on it) are given to a session
// only when its start asks for them: session.launch's `tables` from a screen that shows them (Gasho Canary, Gasho.Web),
// or `gasho-daemon session launch` from a session that has them. They are kept with the session.
#[test]
fn a_session_is_given_the_tables_of_a_reply_only_when_its_launch_asks_and_the_sessions_it_starts_have_them_too() {
    rt().block_on(async {
        let mcp_config = |words: &str| {
            format!(
                r#"--mcp-config={{"mcpServers":{{"gasho":{{"command":"/opt/gasho/current/gasho-daemon","args":["mcp","--tools","{words}"]}}}}}}"#
            )
        };
        let prompt_of = |args: &[String]| {
            let at = args.iter().position(|a| a == "--append-system-prompt").unwrap();
            args[at + 1].clone()
        };
        let saved = |f: &Fixture| -> Value {
            serde_json::from_str(&std::fs::read_to_string(f.dir.join("managed.json")).unwrap()).unwrap()
        };
        for (asked, tables) in [(Some(true), true), (None, false), (Some(false), false)] {
            let f = fixture();
            let fake = Arc::new(FakeStart::new(&f));
            let (d, mut sent) = f.daemon_with_mcp(fake.clone());
            let mut launch = json!({ "type": "session.launch", "requestId": "r", "cwd": folder_of(&f), "name": "表", "trust": true });
            if let Some(t) = asked {
                launch["tables"] = json!(t);
            }
            d.on_hub_message(serde_json::from_value(launch).unwrap());
            let r = loop {
                let v: Value = serde_json::from_str(&sent.recv().await.unwrap()).unwrap();
                if v["type"] == "command.result" && v["requestId"] == "r" {
                    break v["result"].clone();
                }
            };
            assert_eq!(r["ok"], true, "{r}");
            let args = fake.started.lock().unwrap()[0].args.clone();
            let words = if tables { "visuals,steps,table" } else { "visuals,steps" };
            assert!(args.contains(&mcp_config(words)), "{asked:?}: {args:?}");
            assert_eq!(
                prompt_of(&args).contains(crate::visuals::TABLE_RULE_TEXT),
                tables,
                "{asked:?}"
            );
            assert_eq!(d.managed().get(SID).unwrap().tables, tables, "{asked:?}");
            assert_eq!(saved(&f)[0].get("tables") == Some(&json!(true)), tables, "{asked:?}");
        }

        // Launched from a session that has them (`gasho-daemon session launch` in it): the new one has them too.
        let f = fixture();
        let fake = Arc::new(FakeStart::new(&f));
        let (d, _) = f.daemon_with_mcp(fake.clone());
        let mut parent = ManagedSession::new("parent", "t-p", own_pid(), &folder_of(&f), "親");
        parent.tables = true;
        d.managed().add(parent);
        let r = d
            .on_control(json!({ "op": "session.launch", "cwd": folder_of(&f), "trust": true, "launchedBy": "parent" }))
            .await;
        assert_eq!(r["ok"], true, "{r}");
        let args = fake.started.lock().unwrap()[0].args.clone();
        assert!(args.contains(&mcp_config("visuals,steps,table")), "{args:?}");
        assert!(d.managed().get(SID).unwrap().tables);
    });
}

// 4rtofl/Gasho.Daemon#410: the interactive cards of a reply are given likewise (session.launch's `g2rusl`), with the
// tables or without.
#[test]
fn a_session_is_given_the_cards_of_a_reply_only_when_its_launch_asks_and_the_sessions_it_starts_have_them_too() {
    rt().block_on(async {
        let mcp_config = |words: &str| {
            format!(
                r#"--mcp-config={{"mcpServers":{{"gasho":{{"command":"/opt/gasho/current/gasho-daemon","args":["mcp","--tools","{words}"]}}}}}}"#
            )
        };
        let rule_in = |args: &[String]| {
            let at = args.iter().position(|a| a == "--append-system-prompt").unwrap();
            args[at + 1].contains(crate::g2::RULE_TEXT)
        };
        for (asked, words) in [
            (json!({ "g2rusl": true }), "visuals,steps,g2rusl"),
            (json!({ "g2rusl": true, "tables": true }), "visuals,steps,table,g2rusl"),
            (json!({}), "visuals,steps"),
        ] {
            let f = fixture();
            let fake = Arc::new(FakeStart::new(&f));
            let (d, mut sent) = f.daemon_with_mcp(fake.clone());
            let mut launch = json!({ "type": "session.launch", "requestId": "r", "cwd": folder_of(&f), "name": "札", "trust": true });
            launch.as_object_mut().unwrap().extend(asked.as_object().unwrap().clone());
            d.on_hub_message(serde_json::from_value(launch).unwrap());
            let r = loop {
                let v: Value = serde_json::from_str(&sent.recv().await.unwrap()).unwrap();
                if v["type"] == "command.result" && v["requestId"] == "r" {
                    break v["result"].clone();
                }
            };
            assert_eq!(r["ok"], true, "{r}");
            let args = fake.started.lock().unwrap()[0].args.clone();
            let given = asked["g2rusl"] == true;
            assert!(args.contains(&mcp_config(words)), "{asked}: {args:?}");
            assert_eq!(rule_in(&args), given, "{asked}");
            assert_eq!(d.managed().get(SID).unwrap().g2rusl, given, "{asked}");
        }

        let f = fixture();
        let fake = Arc::new(FakeStart::new(&f));
        let (d, _) = f.daemon_with_mcp(fake.clone());
        let mut parent = ManagedSession::new("parent", "t-p", own_pid(), &folder_of(&f), "親");
        parent.g2rusl = true;
        d.managed().add(parent);
        let r = d
            .on_control(json!({ "op": "session.launch", "cwd": folder_of(&f), "trust": true, "launchedBy": "parent" }))
            .await;
        assert_eq!(r["ok"], true, "{r}");
        let args = fake.started.lock().unwrap()[0].args.clone();
        assert!(args.contains(&mcp_config("visuals,steps,g2rusl")), "{args:?}");
        assert!(d.managed().get(SID).unwrap().g2rusl);
    });
}

// 4rtofl/Gasho.Daemon#410: 「回答を簡略化」. What is told goes with the hook of each message (UserPromptSubmit), never in
// what is typed.
#[test]
fn while_replies_are_to_be_simple_the_hook_of_a_message_tells_claude_so_and_what_is_typed_is_the_message() {
    rt().block_on(async {
        let f = fixture();
        let c = FakeClaude::new();
        let d = typing(&f, c.clone());
        let told = || d.told_with_prompt(&json!({ "hook_event_name": "UserPromptSubmit", "session_id": SID }));
        let shown = || {
            d.launched_view(vec![crate::daemon::new_session_for_tests(SID, &folder_of(&f))])
                .remove(0)
                .simplify
        };
        let simply = |on: bool| Switches {
            simplify: Some(on),
            ..Switches::default()
        };
        assert_eq!((told(), shown()), (None, None));
        let r = d.input("r1", SID, "一つめ", simply(true), Vec::new()).await;
        assert!(r.ok && r.warning.is_none(), "{:?}", r.warning);
        assert_eq!(
            told().unwrap()["hookSpecificOutput"],
            json!({ "hookEventName": "UserPromptSubmit", "additionalContext": crate::g2::simplify::TOLD })
        );
        assert_eq!(shown(), Some(true));
        assert_eq!(d.told_with_prompt(&json!({ "session_id": "another" })), None);
        // On until it is turned off.
        d.input("r2", SID, "二つめ", Switches::default(), Vec::new()).await;
        assert!(told().is_some());
        d.input("r3", SID, "三つめ", simply(false), Vec::new()).await;
        assert_eq!((told(), shown()), (None, None));
        assert_eq!(c.submitted(), ["一つめ", "二つめ", "三つめ"]);
        // A Claude Code an older gasho-daemon started has no such hook: the screen is told.
        d.managed().get_mut(SID).unwrap().prompt_hook = false;
        let r = d.input("r4", SID, "四つめ", simply(true), Vec::new()).await;
        assert!(r.ok && r.warning.unwrap().contains("回答を簡略化"));
    });
}

// ---- the Gassho mode (4rtofl/Gasho.Daemon#651) ----

#[test]
fn in_the_gassho_mode_the_hook_of_a_message_tells_claude_its_rule_and_out_of_it_nothing() {
    rt().block_on(async {
        let f = fixture();
        let c = FakeClaude::new();
        let d = typing(&f, c.clone());
        let told = || {
            d.told_with_prompt(&json!({ "hook_event_name": "UserPromptSubmit", "session_id": SID }))
                .map(|t| {
                    t["hookSpecificOutput"]["additionalContext"]
                        .as_str()
                        .unwrap()
                        .to_string()
                })
        };
        let mode = |on: bool| Switches {
            gassho_mode: Some(on),
            ..Switches::default()
        };
        let saved = |f: &Fixture| -> Value {
            serde_json::from_str(&std::fs::read_to_string(f.dir.join("managed.json")).unwrap()).unwrap()
        };
        // Never asked for.
        d.input("r0", SID, "はじめ", Switches::default(), Vec::new()).await;
        assert_eq!(told(), None);
        let r = d.input("r1", SID, "一つめ", mode(true), Vec::new()).await;
        assert!(r.ok && r.warning.is_none(), "{:?}", r.warning);
        assert_eq!(told().as_deref(), Some(crate::gassho_mode::ON_RULE));
        assert_eq!(saved(&f)[0]["gasshoMode"], true);
        // With 「回答を簡略化」, both.
        let both = Switches {
            simplify: Some(true),
            ..Switches::default()
        };
        d.input("r2", SID, "二つめ", both, Vec::new()).await;
        let (simple, rule) = (crate::g2::simplify::TOLD, crate::gassho_mode::ON_RULE);
        assert_eq!(told(), Some(format!("{simple}\n\n{rule}")));
        d.input("r3", SID, "三つめ", mode(false), Vec::new()).await;
        assert_eq!(told().as_deref(), Some(simple));
        assert!(saved(&f)[0].get("gasshoMode").is_none());
        // Nothing of it is typed.
        assert_eq!(c.submitted(), ["はじめ", "一つめ", "二つめ", "三つめ"]);
    });
}

// One an older gasho-daemon started has no hook to tell it with: said as the mode is turned on, not with each message.
#[test]
fn a_session_without_the_hook_is_said_once_not_to_hear_of_the_gassho_mode() {
    rt().block_on(async {
        let f = fixture();
        let d = typing(&f, FakeClaude::new());
        d.managed().get_mut(SID).unwrap().prompt_hook = false;
        let on = || Switches {
            gassho_mode: Some(true),
            ..Switches::default()
        };
        let r = d.input("r1", SID, "一つめ", on(), Vec::new()).await;
        assert!(r.ok && r.warning.unwrap().contains("合掌モード"));
        let r = d.input("r2", SID, "二つめ", on(), Vec::new()).await;
        assert!(r.ok && r.warning.is_none(), "{:?}", r.warning);
    });
}

#[test]
fn a_session_is_in_the_gassho_mode_when_its_launch_asks_and_neither_its_child_nor_an_automations_is() {
    rt().block_on(async {
        for (more, on) in [
            (json!({ "gasshoMode": true }), true),
            (json!({ "gasshoMode": false }), false),
            (json!({}), false),
        ] {
            let f = fixture();
            let fake = Arc::new(FakeStart::new(&f));
            let (d, mut sent) = f.daemon_with_mcp(fake.clone());
            let r = launched_from_the_screen(&d, &mut sent, &folder_of(&f), more.clone()).await;
            assert_eq!(r["ok"], true, "{r}");
            assert_eq!(d.managed().get(SID).unwrap().gassho_mode, on, "{more}");
            let told = d.told_with_prompt(&json!({ "hook_event_name": "UserPromptSubmit", "session_id": SID }));
            assert_eq!(told.is_some(), on, "{more}");
        }
        for by in [json!({ "launchedBy": "parent" }), json!({ "reactionId": "a1" })] {
            let f = fixture();
            let fake = Arc::new(FakeStart::new(&f));
            let (d, _) = f.daemon_with_mcp(fake.clone());
            let mut parent = ManagedSession::new("parent", "t-p", own_pid(), &folder_of(&f), "親");
            parent.gassho_mode = true;
            d.managed().add(parent);
            let mut launch = json!({ "op": "session.launch", "cwd": folder_of(&f), "trust": true });
            launch.as_object_mut().unwrap().extend(by.as_object().unwrap().clone());
            let r = d.on_control(launch).await;
            assert_eq!(r["ok"], true, "{r}");
            assert!(!d.managed().get(SID).unwrap().gassho_mode, "{by}");
        }
    });
}

/// session.launch from the Gasho server, with the fields of `more`: its answer.
async fn launched_from_the_screen(
    d: &Arc<Daemon>,
    sent: &mut tokio::sync::mpsc::UnboundedReceiver<String>,
    folder: &str,
    more: Value,
) -> Value {
    let mut launch =
        json!({ "type": "session.launch", "requestId": "r", "cwd": folder, "name": "司令塔", "trust": true });
    launch
        .as_object_mut()
        .unwrap()
        .extend(more.as_object().unwrap().clone());
    d.on_hub_message(serde_json::from_value(launch).unwrap());
    loop {
        let v: Value = serde_json::from_str(&sent.recv().await.unwrap()).unwrap();
        if v["type"] == "command.result" && v["requestId"] == "r" {
            return v["result"].clone();
        }
    }
}

// 4rtofl/Gasho.Daemon#500: the orchestration tools and the paragraph on them are given only when session.launch asks for
// them; without it the session is started with the same arguments as before. Its server's key names it to gasho-daemon.
#[test]
fn a_session_of_claude_code_has_the_orchestration_tools_only_when_its_launch_asks_and_its_key_names_it() {
    rt().block_on(async {
        for on in [false, true] {
            let f = fixture();
            let fake = Arc::new(FakeStart::new(&f));
            let (d, mut sent) = f.daemon_with_mcp(fake.clone());
            let more = if on { json!({ "orchestration": true }) } else { json!({}) };
            let r = launched_from_the_screen(&d, &mut sent, &folder_of(&f), more).await;
            assert_eq!(r["ok"], true, "{r}");
            let args = fake.started.lock().unwrap()[0].args.clone();
            let saved: Value =
                serde_json::from_str(&std::fs::read_to_string(f.dir.join("managed.json")).unwrap()).unwrap();
            let config = args.iter().find_map(|a| a.strip_prefix("--mcp-config=")).unwrap();
            let config: Value = serde_json::from_str(config).unwrap();
            let server = &config["mcpServers"]["gasho"];
            let prompt = &args[args.iter().position(|a| a == "--append-system-prompt").unwrap() + 1];
            if !on {
                assert_eq!(
                    server,
                    &json!({ "command": "/opt/gasho/current/gasho-daemon", "args": ["mcp", "--tools", "visuals,steps"] })
                );
                assert!(!args.iter().any(|a| a.contains("orchestration")), "{args:?}");
                assert!(saved[0].get("orchestration").is_none());
                continue;
            }
            assert_eq!(server["args"], json!(["mcp", "--tools", "visuals,steps,orchestration"]));
            assert!(prompt.ends_with(crate::orchestration::RULE_TEXT));
            let allowed = args.iter().find_map(|a| a.strip_prefix("--allowedTools=")).unwrap();
            for t in crate::orchestration::NAMES {
                assert!(allowed.split(',').any(|a| a == format!("mcp__gasho__{t}")), "{allowed}");
            }
            assert_eq!(saved[0]["orchestration"], true);
            let call = |key: Value| json!({ "op": "orchestration.call", "key": key, "tool": "orchestration_roster", "arguments": {} });
            let r = d.on_control(call(server["env"]["GASHO_SCREEN_KEY"].clone())).await;
            assert_eq!(r["result"]["isError"], false, "{r}");
            assert_eq!(d.on_control(call(json!("another"))).await["result"]["isError"], true);

            // One it starts with `gasho-daemon session launch` has them not, also when the request says so.
            let f = fixture();
            let fake = Arc::new(FakeStart::new(&f));
            let (d, _) = f.daemon_with_mcp(fake.clone());
            let mut parent = ManagedSession::new("parent", "t-p", own_pid(), &folder_of(&f), "親");
            parent.orchestration = true;
            d.managed().add(parent);
            let child = json!({ "op": "session.launch", "cwd": folder_of(&f), "trust": true, "launchedBy": "parent", "orchestration": true });
            let r = d.on_control(child).await;
            assert_eq!(r["ok"], true, "{r}");
            let args = fake.started.lock().unwrap()[0].args.clone();
            assert!(!args.iter().any(|a| a.contains("orchestration")), "{args:?}");
        }
    });
}

#[test]
fn a_chat_and_a_session_of_qwen_code_are_not_started_with_the_orchestration_tools() {
    rt().block_on(async {
        for (more, why) in [
            (json!({ "profile": "chat" }), "チャットのセッションでは"),
            (json!({ "agent": "qwen" }), "Qwen Code のセッションでは"),
        ] {
            let f = fixture();
            let fake = Arc::new(FakeStart::new(&f));
            let (d, mut sent) = f.daemon_with_mcp(fake.clone());
            let mut more = more;
            more["orchestration"] = json!(true);
            let r = launched_from_the_screen(&d, &mut sent, &folder_of(&f), more).await;
            assert_eq!(r["ok"], false, "{r}");
            assert!(r["error"].as_str().unwrap().contains(why), "{r}");
            assert!(fake.started.lock().unwrap().is_empty());
        }
    });
}

// 4rtofl/Gasho.Daemon#507: without `--effort`, Claude Code would take the level the person saved for their own sessions.
#[test]
fn a_subtask_on_claude_code_without_an_effort_level_starts_at_its_models_own() {
    rt().block_on(async {
        let f = fixture();
        let fake = Arc::new(FakeStart {
            trusted: true,
            ..FakeStart::new(&f)
        });
        // The screen of the session that gives the work: at its prompt.
        *fake.shown.lock().unwrap() = Shown::Repl;
        let (d, _sent) = f.daemon_with_mcp(fake.clone());
        let reply = json!({ "type": "control_response", "response": {
            "subtype": "success", "request_id": crate::model_catalog::REQUEST_ID, "response": { "models": [
                { "value": "opus", "resolvedModel": "claude-opus-5-6", "displayName": "Opus 5.6", "supportsEffort": true,
                  "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"] },
            ] },
        } });
        let catalog = crate::model_catalog::catalog_of(&reply.to_string());
        assert!(catalog.is_some());
        d.accounts.set_catalog_for_tests(crate::accounts::HOME, catalog);
        d.state.lock().unwrap().claude = Some(crate::machine::ClaudeInfo {
            status: gasho_protocol::AgentStatus::Available,
            subscription_type: None,
            version: None,
        });
        let mut giver = ManagedSession::new("giver", "t-g", own_pid(), &folder_of(&f), "作業");
        giver.orchestration = true;
        d.managed().add(giver);
        d.bind_screen_key("k", "giver");

        let tasks = json!([{ "prompt": "調べる", "isolation": "read", "agent": "claude", "model": "opus" }]);
        let call = json!({ "op": "orchestration.call", "key": "k", "tool": "orchestration_delegate", "arguments": { "tasks": tasks } });
        let r = d.on_control(call).await;
        let args = fake.started.lock().unwrap().first().map(|s| s.args.clone());
        let args = args.unwrap_or_else(|| panic!("{r}"));
        let at = args.iter().position(|a| a == "--effort").unwrap_or_else(|| panic!("{args:?}"));
        assert_eq!(args[at + 1], "medium");
        // 4rtofl/Gasho.Daemon#550: it is neither given the tools nor told to give work on.
        assert!(!args.iter().any(|a| a.contains("orchestration")), "{args:?}");
        // 4rtofl/Gasho.Daemon#511: stopped at a usage limit, it does not go on by itself beside the one that took over.
        assert_eq!(settings_of(&args)["autoContinueAtUsageLimit"], false);
    });
}

// 4rtofl/Gasho.Daemon#551: the person trusted the folder of the session that gives the work, and not this one.
#[test]
fn a_subtask_of_claude_code_does_not_start_in_another_folder_that_the_person_has_not_trusted() {
    rt().block_on(async {
        for isolation in ["read", "worktree"] {
            let f = fixture();
            let fake = Arc::new(FakeStart {
                asks: true,
                ..FakeStart::new(&f)
            });
            // The screen of the session that gives the work: at its prompt, in auto mode.
            *fake.shown.lock().unwrap() = Shown::Repl;
            let (d, _sent) = f.daemon_with_mcp(fake.clone());
            let catalog = crate::model_catalog::tests::catalog_2_1_353();
            d.accounts.set_catalog_for_tests(crate::accounts::HOME, Some(catalog));
            d.state.lock().unwrap().claude = Some(crate::machine::ClaudeInfo {
                status: gasho_protocol::AgentStatus::Available,
                subscription_type: None,
                version: None,
            });
            let mut giver = ManagedSession::new("giver", "t-g", own_pid(), &folder_of(&f), "作業");
            giver.orchestration = true;
            d.managed().add(giver);
            d.bind_screen_key("k", "giver");

            let other = crate::worktrees::tests::setup();
            let before = (other.branches(), other.run(&other.repo, &["worktree", "list"]));
            let tasks = json!([{ "prompt": "進める", "isolation": isolation, "folder": other.repo, "agent": "claude",
                                 "model": "claude-haiku-4-5-20251001" }]);
            let call = json!({ "op": "orchestration.call", "key": "k", "tool": "orchestration_delegate", "arguments": { "tasks": tasks } });
            let r = d.on_control(call).await;
            let told: Value = serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
            let t = &told["tasks"][0];
            assert_eq!(t["status"], "failed", "{t}");
            let why = t["error"].as_str().unwrap();
            assert!(why.contains("まだ Claude Code に信頼されていません") && why.contains("利用者"), "{why}");

            let started = fake.started.lock().unwrap()[0].clone();
            assert!(started.cwd.starts_with(&*other.dir.to_string_lossy()), "{}", started.cwd);
            // Nor would it go by the settings of that folder.
            assert!(started.args.iter().any(|a| a == "--restricted"), "{:?}", started.args);
            assert!(fake.keys().is_empty());
            assert_eq!(fake.killed.lock().unwrap().len(), 1);
            // The worktree made for it is gone, with its branch.
            let after = (other.branches(), other.run(&other.repo, &["worktree", "list"]));
            assert_eq!(after, before);
        }
    });
}

// 4rtofl/Gasho.Daemon#507
#[test]
fn a_subtask_of_a_role_whose_first_model_here_is_an_api_connection_runs_with_its_account() {
    rt().block_on(async {
        const URL: &str = "https://api.example.com/anthropic";
        let f = fixture();
        let fake = Arc::new(FakeStart {
            trusted: true,
            ..FakeStart::new(&f)
        });
        // The screen of the session that gives the work: at its prompt.
        *fake.shown.lock().unwrap() = Shown::Repl;
        let (d, _sent) = f.daemon_with_mcp(fake.clone());
        // Logged out of its own account: an API connection needs none.
        d.state.lock().unwrap().claude = Some(crate::machine::ClaudeInfo {
            status: gasho_protocol::AgentStatus::LoginRequired,
            subscription_type: None,
            version: None,
        });
        let conn = crate::accounts::ApiConn::checked("Local", URL, "qwen", None).unwrap();
        let account = d.accounts.add_api(conn, "sk-gasho-test-key-not-real").await.unwrap();
        let mut giver = ManagedSession::new("giver", "t-g", own_pid(), &folder_of(&f), "作業");
        giver.orchestration = true;
        d.managed().add(giver);
        d.bind_screen_key("k", "giver");
        let settings = json!({ "roles": [{ "name": "翻訳", "candidates": [
            { "agent": "claude", "model": "opus" },
            { "agent": "claude", "account": account, "model": "qwen" },
        ] }] });
        let m = json!({ "type": "orchestration.settings", "settings": settings });
        d.on_hub_message(serde_json::from_value(m).unwrap());

        let tasks = json!([{ "prompt": "訳す", "isolation": "read", "role": "翻訳", "effort": "high" }]);
        let call = json!({ "op": "orchestration.call", "key": "k", "tool": "orchestration_delegate", "arguments": { "tasks": tasks } });
        let r = d.on_control(call).await;
        let told: Value = serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        let t = &told["tasks"][0];
        assert_eq!(
            (&t["status"], &t["session"], &t["model"], &t["account"]),
            (&json!("started"), &json!(SID), &json!("qwen"), &json!(account)),
            "{told}"
        );
        let started = fake.started.lock().unwrap()[0].clone();
        assert_eq!(started.env.get("ANTHROPIC_BASE_URL").map(String::as_str), Some(URL));
        assert_eq!(d.claude_account_of(SID).as_deref(), Some(account.as_str()));
    });
}

// 4rtofl/Gasho.Epic#715
#[test]
fn an_api_connection_added_from_the_control_socket_starts_sessions_with_its_api_and_stays_while_used() {
    rt().block_on(async {
        const KEY: &str = "sk-gasho-test-key-not-real";
        const URL: &str = "https://api.example.com/anthropic";
        let f = fixture();
        let fake = Arc::new(FakeStart::new(&f));
        let (d, mut sent) = f.daemon(fake.clone());
        let folder = folder_of(&f);
        let control = |req: Value| {
            let d = d.clone();
            async move { d.on_control(crate::control::parse_request(&req).unwrap()).await }
        };
        let launch = |account: Option<String>| {
            let d = d.clone();
            let folder = folder.clone();
            async move {
                d.launch_with_profile(
                    &folder,
                    Some("api"),
                    Trust::Yes,
                    None,
                    false,
                    None,
                    None,
                    None,
                    None,
                    account.as_deref(),
                    StartOptions::default(),
                    None,
                )
                .await
            }
        };
        let reply = async |sent: &mut tokio::sync::mpsc::UnboundedReceiver<String>, id: &str| loop {
            let v: Value = serde_json::from_str(&sent.recv().await.unwrap()).unwrap();
            if v["type"] == "command.result" && v["requestId"] == id {
                break v["result"].clone();
            }
        };
        let add =
            |url: &str| json!({ "op": "account.add-api", "name": "Local", "url": url, "model": "qwen", "key": KEY });

        // Added, also before the Gasho server tells any Beta feature (Stable): listed, never with its URL nor its key.
        let refused = control(add("http://api.example.com")).await;
        assert_eq!(refused["ok"], false, "{refused}");
        let added = control(add(URL)).await;
        assert_eq!(added["ok"], true, "{added}");
        assert_eq!(added["active"], true);
        let id = added["id"].as_str().unwrap().to_string();
        let listed = control(json!({ "op": "account.list" })).await;
        let api = listed["accounts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["id"] == id.as_str())
            .unwrap();
        assert_eq!(api["api"], json!({ "name": "Local", "model": "qwen" }));
        assert_eq!(api["active"], true);
        for answer in [&refused, &added, &listed] {
            let text = answer.to_string();
            assert!(!text.contains(KEY) && !text.contains("api.example.com"), "{text}");
        }

        // Started with it: its API in its environment, neither the URL nor the key in its arguments.
        let r = launch(Some(id.clone())).await;
        assert_eq!(r.session_id.as_deref(), Some(SID), "{r:?}");
        let started = fake.started.lock().unwrap()[0].clone();
        assert_eq!(started.env.get("ANTHROPIC_BASE_URL").map(String::as_str), Some(URL));
        assert_eq!(started.env.get("ANTHROPIC_AUTH_TOKEN").map(String::as_str), Some(KEY));
        assert_eq!(started.env.get("ANTHROPIC_MODEL").map(String::as_str), Some("qwen"));
        assert!(started.env.get("ANTHROPIC_API_KEY").is_none());
        assert!(
            !started
                .args
                .iter()
                .any(|a| a.contains(KEY) || a.contains("api.example.com")),
            "{:?}",
            started.args
        );
        assert!(d.runs_on_api(SID));
        assert_eq!(d.claude_account_of(SID).as_deref(), Some(id.as_str()));

        // In use, it is neither removed nor logged out (forced or not), and never made the default.
        let r = control(json!({ "op": "account.remove", "id": id })).await;
        assert_eq!(r["ok"], false);
        assert_eq!(r["inUse"], json!([{ "sessionId": SID, "name": "api" }]));
        assert!(r["error"].as_str().unwrap().contains("session remove"), "{r}");
        for force in [None, Some(true)] {
            d.on_hub_message(HubToDaemon::AccountLogout {
                request_id: "out".into(),
                agent: AgentKind::Claude,
                account: id.clone(),
                force,
            });
            let r = reply(&mut sent, "out").await;
            assert_eq!(r["ok"], false, "{r}");
            assert!(r["error"].as_str().unwrap().contains("account remove"), "{r}");
        }
        d.on_hub_message(HubToDaemon::AccountDefaultSet {
            request_id: "default".into(),
            agent: AgentKind::Claude,
            account: id.clone(),
        });
        assert_eq!(reply(&mut sent, "default").await["ok"], false);
        assert_eq!(d.accounts.default_id(crate::accounts::Agent::Claude), "home");
        // Its API has no plan to read the usage of.
        d.on_hub_message(HubToDaemon::UsageGet {
            agent: None,
            account: Some(id.clone()),
        });
        let usage = loop {
            let v: Value = serde_json::from_str(&sent.recv().await.unwrap()).unwrap();
            if v["type"] == "usage" {
                break v;
            }
        };
        assert!(usage["error"].as_str().unwrap().contains("API 接続"), "{usage}");
        assert!(d.accounts.is_api(&id));

        // A session started without an account gets nothing of it.
        d.managed().remove(SID);
        let r = launch(None).await;
        assert!(r.ok, "{r:?}");
        let plain = fake.started.lock().unwrap()[1].clone();
        assert!(
            !plain.env.keys().any(|k| k.starts_with("ANTHROPIC_")),
            "{:?}",
            plain.env
        );

        // Once no session runs with it, it goes with its key.
        assert!(d.sessions_with_account(&id).is_empty());
        let r = control(json!({ "op": "account.remove", "id": id })).await;
        assert_eq!(r["ok"], true, "{r}");
        assert!(!d.accounts.has(crate::accounts::Agent::Claude, &id));
        assert!(!f.dir.join("accounts/api-keys").join(&id).exists());
    });
}

// ---- session.list without `claude agents --json` (4rtofl/Gasho.Epic#917) ----

/// A fixture whose fake `claude` notes each of its runs in `runs`, and while `gate` is there, waits before it prints.
fn counting_fixture() -> (Fixture, PathBuf, PathBuf) {
    let f = fixture();
    let runs = f.dir.join("runs");
    let gate = f.dir.join("gate");
    crate::util::write_program(
        Path::new(&f.claude),
        &format!(
            "#!/bin/sh\necho \"$1\" >> '{}'\nwhile [ -e '{}' ]; do sleep 0.02; done\ncat '{}'\n",
            runs.display(),
            gate.display(),
            f.agents.display()
        ),
    );
    (f, runs, gate)
}

/// How many times `claude agents` has run.
fn agents_runs(runs: &Path) -> usize {
    std::fs::read_to_string(runs)
        .unwrap_or_default()
        .lines()
        .filter(|l| *l == "agents")
        .count()
}

#[test]
fn session_list_reads_the_names_and_states_from_the_sessions_files_without_claude_agents_while_nothing_has_changed() {
    rt().block_on(async {
        let (f, runs, _) = counting_fixture();
        let (d, _) = f.daemon(Arc::new(FakeStart::new(&f)));
        // No clean-up after the first refresh: it runs `claude agents` too.
        d.l().sessions_read.store(true, Ordering::SeqCst);
        let (pid, c) = child(false);
        let id = tmp_id(1);
        d.managed().add(ManagedSession::new(&id, "t", pid, &folder_of(&f), "impl-79"));
        let row = json!({ "pid": pid, "sessionId": id, "cwd": folder_of(&f), "name": "wt-ab", "startedAt": 1000, "status": "idle" });
        f.write_agents(json!([row]));
        f.registry(pid, json!({ "sessionId": id, "name": "wt-ab", "startedAt": 1000, "status": "idle" }));
        d.state.lock().unwrap().watching = true;
        d.refresh_wait().await;
        let before = agents_runs(&runs);
        let list = || async { d.on_control(json!({ "op": "session.list" })).await["sessions"][0].clone() };

        for _ in 0..10 {
            let s = list().await;
            assert_eq!((&s["name"], &s["gashoName"], &s["status"]), (&json!("wt-ab"), &json!("impl-79"), &json!("idle")));
        }
        assert_eq!(agents_runs(&runs), before);

        // /rename: Claude Code writes the name in its file, which the list gives at once, with the state written there.
        f.registry(pid, json!({ "sessionId": id, "name": "impl-79", "startedAt": 1000, "status": "busy" }));
        let s = list().await;
        assert_eq!((&s["name"], s.get("gashoName"), &s["status"]), (&json!("impl-79"), None, &json!("busy")));
        assert_eq!(agents_runs(&runs), before);

        // Another process with the PID, which started at another time: its file is not the session's.
        f.registry(pid, json!({ "sessionId": id, "name": "other", "startedAt": 2000, "status": "busy" }));
        assert_eq!(list().await["name"], "wt-ab");
        assert_eq!(agents_runs(&runs), before);
        // One that names another session: the list is read again once, and the name is the one it lists.
        f.registry(pid, json!({ "sessionId": tmp_id(9), "name": "other", "startedAt": 2000, "status": "busy" }));
        assert_eq!(list().await["name"], "wt-ab");
        assert_eq!(agents_runs(&runs), before + 1);
        assert_eq!(list().await["name"], "wt-ab");
        assert_eq!(agents_runs(&runs), before + 1);
        kill_child(&c);
    });
}

#[test]
fn session_list_reads_the_sessions_again_after_a_launch_a_session_end_and_a_clear_and_with_fresh() {
    rt().block_on(async {
        let (f, runs, _) = counting_fixture();
        let (d, _) = f.daemon(Arc::new(FakeStart::new(&f)));
        // No clean-up after the first refresh: it runs `claude agents` too.
        d.l().sessions_read.store(true, Ordering::SeqCst);
        let (pid, c) = child(false);
        let (pid2, c2) = child(false);
        let [id, id2, cleared] = [1, 2, 3].map(tmp_id);
        let row = |pid: i64, id: &str| json!({ "pid": pid, "sessionId": id, "cwd": folder_of(&f), "name": id, "startedAt": 1000, "status": "idle" });
        let file = |pid: i64, id: &str| f.registry(pid, json!({ "sessionId": id, "name": id, "startedAt": 1000, "status": "idle" }));
        d.managed().add(ManagedSession::new(&id, "t", pid, &folder_of(&f), "a"));
        f.write_agents(json!([row(pid, &id)]));
        file(pid, &id);
        d.state.lock().unwrap().watching = true;
        d.refresh_wait().await;
        let list = || async { d.on_control(json!({ "op": "session.list" })).await };
        let mut runs_now = agents_runs(&runs);
        let mut read_again = |times: usize| {
            let n = agents_runs(&runs);
            assert_eq!(n, runs_now + times);
            runs_now = n;
        };
        list().await;
        read_again(0);

        // Just started: its Claude Code runs, and no refresh has tracked it yet.
        d.managed().add(ManagedSession::new(&id2, "t2", pid2, &folder_of(&f), "b"));
        file(pid2, &id2);
        f.write_agents(json!([row(pid, &id), row(pid2, &id2)]));
        let l = list().await;
        read_again(1);
        assert!(d.state.lock().unwrap().tracked.contains_key(&id2));
        assert_eq!(l["sessions"][1]["name"], json!(id2));
        list().await;
        read_again(0);

        // A refresh asked for (as on SessionEnd) is waited for. The list has it run at once; the one asked for still comes
        // after its delay, which is long here, for it not to be counted below on a slow machine.
        d.schedule_refresh(Duration::from_secs(60));
        list().await;
        read_again(1);
        assert!(!d.state.lock().unwrap().refresh_pending);

        // /clear: the file names the conversation the session goes on with, which no refresh has followed yet.
        file(pid, &cleared);
        f.write_agents(json!([row(pid, &cleared), row(pid2, &id2)]));
        list().await;
        read_again(1);
        list().await;
        read_again(0);

        // `fresh` waits for a refresh, as every list did before.
        d.on_control(json!({ "op": "session.list", "fresh": true })).await;
        read_again(1);
        kill_child(&c);
        kill_child(&c2);
    });
}

#[test]
fn session_list_while_a_refresh_runs_waits_for_its_end_and_not_for_another() {
    rt().block_on(async {
        let (f, runs, gate) = counting_fixture();
        let (d, _) = f.daemon(Arc::new(FakeStart::new(&f)));
        // No clean-up after the first refresh: it runs `claude agents` too.
        d.l().sessions_read.store(true, Ordering::SeqCst);
        d.state.lock().unwrap().watching = true;
        d.refresh_wait().await;
        let before = agents_runs(&runs);
        std::fs::write(&gate, "").unwrap();
        d.schedule_refresh(Duration::ZERO);
        until("the refresh to run", || agents_runs(&runs) == before + 1).await;
        assert!(d.state.lock().unwrap().refresh_running);
        let (l, ()) = tokio::join!(d.on_control(json!({ "op": "session.list" })), async {
            sleep(Duration::from_millis(200)).await;
            std::fs::remove_file(&gate).unwrap();
        });
        assert_eq!(l["ok"], true);
        assert!(!d.state.lock().unwrap().refresh_running);
        assert_eq!(agents_runs(&runs), before + 1);
    });
}

// ---- messages sent at a time (daemon/scheduled.rs, 4rtofl/Gasho.Epic#849) ----

#[test]
fn a_scheduled_message_is_typed_into_its_session_at_its_time_as_session_send_types_one_and_nothing_before() {
    rt().block_on(async {
        let f = fixture();
        let (c, d) = with_panels(&f, &[]);
        d.start_scheduled();
        let r = d.schedule_create(SID, "続けて", crate::util::now_ms() + 300, InputFrom::Scheduled);
        assert!(r.ok, "{:?}", r.error);
        // Kept, it types nothing and starts nothing: no agent is asked anything until its time.
        sleep(Duration::from_millis(100)).await;
        assert_eq!(c.submitted(), Vec::<String>::new());
        assert_eq!(d.scheduled_messages().len(), 1);
        // At its time it goes the way of `gasho-daemon session send` (which waits while the session works), and
        // leaves the list.
        until("the message to be typed", || c.submitted() == ["続けて"]).await;
        assert!(d.scheduled_messages().is_empty());
        assert_eq!(d.managed().pending(SID), 0);
    });
}

#[test]
fn a_scheduled_message_whose_time_was_changed_is_typed_then_and_a_cancelled_one_never() {
    rt().block_on(async {
        let f = fixture();
        let (c, d) = with_panels(&f, &[]);
        d.start_scheduled();
        let now = crate::util::now_ms();
        let moved = d
            .schedule_create(SID, "あとで", now + 200, InputFrom::Scheduled)
            .scheduled_id
            .unwrap();
        let cancelled = d
            .schedule_create(SID, "取り消し", now + 200, InputFrom::Scheduled)
            .scheduled_id
            .unwrap();
        assert!(d.schedule_edit(&moved, now + 600).ok);
        assert!(d.schedule_cancel(&cancelled).ok);
        sleep(Duration::from_millis(400)).await;
        assert_eq!(c.submitted(), Vec::<String>::new());
        until("the message moved to be typed", || c.submitted() == ["あとで"]).await;
        assert!(d.scheduled_messages().is_empty());
    });
}

/// What was sent since the last time: the last capabilities and the last list of sessions, if any.
fn told(sent: &mut tokio::sync::mpsc::UnboundedReceiver<String>) -> (Option<Value>, Option<Value>) {
    let (mut caps, mut sessions) = (None, None);
    while let Ok(m) = sent.try_recv() {
        let v: Value = serde_json::from_str(&m).unwrap();
        match v["type"].as_str() {
            Some("capabilities") => caps = Some(v),
            Some("sessions") => sessions = Some(v["sessions"].clone()),
            _ => {}
        }
    }
    (caps, sessions)
}

// 4rtofl/Gasho.Epic#1069, 4rtofl/Gasho.Epic#1442
#[test]
fn the_capabilities_and_the_sessions_are_sent_again_when_an_account_is_judged_in_or_out_of_the_cvp() {
    use crate::model_catalog::tests::{MODELS_2_1_353, reply};
    rt().block_on(async {
        let f = fixture();
        // A Claude Code logged in to "home" while the file `plan` is there, on the plan it holds, that offers the models
        // in the file `models`.
        let (plan, models) = (f.dir.join("plan"), f.dir.join("models"));
        std::fs::write(
            &f.claude,
            format!(
                r#"#!/bin/sh
case "$1 $2" in
"--version ") echo '2.1.355 (Claude Code)';;
"auth status") if [ -f '{plan}' ]; then
  printf '{{"loggedIn":true,"email":"home@example.com","subscriptionType":"%s"}}\n' "$(cat '{plan}')"
  else echo '{{"loggedIn":false}}'; exit 1; fi;;
"auth logout") rm '{plan}';;
"-p --input-format") IFS= read -r line; cat '{models}';;
*) cat '{agents}';;
esac
"#,
                plan = plan.display(),
                models = models.display(),
                agents = f.agents.display()
            ),
        )
        .unwrap();
        std::fs::write(&plan, "max").unwrap();
        std::fs::write(
            &models,
            format!(
                "{}\n",
                reply(r#"[{"value": "opus", "resolvedModel": "claude-opus-5-5", "displayName": "Opus 5.5"}]"#)
            ),
        )
        .unwrap();
        std::fs::write(
            f.dir.join("accounts.json"),
            r#"{"claude":{"default":"home","cvp":["home"]}}"#,
        )
        .unwrap();
        let (d, mut sent) = f.daemon(Arc::new(FakeStart::new(&f)));
        let mut m = ManagedSession::new(SID, "t-cvp", own_pid(), &folder_of(&f), "cvp");
        m.account = Some("home".into());
        d.managed().add(m);
        let outside = "0f8fad5b-d9cb-469f-a165-70867728950e";
        let row = |id: &str| json!({ "pid": own_pid(), "sessionId": id, "cwd": folder_of(&f), "status": "idle" });
        f.write_agents(json!([row(SID), row(outside)]));
        let of = |sessions: &Value, id: &str| {
            let list = sessions.as_array().unwrap();
            list.iter().find(|s| s["sessionId"] == id).unwrap()["cvp"].clone()
        };
        // Without a tier (4rtofl/Gasho.Epic#1080 brings it, with the status read from a refusal).
        let on = json!({ "enabled": true, "source": "account" });

        // Started, before any model is read: as it was last judged. A session started outside Gasho has no account known.
        d.refresh_wait().await;
        let (_, sessions) = told(&mut sent);
        let sessions = sessions.expect("the sessions");
        assert_eq!(of(&sessions, SID), on);
        assert_eq!(of(&sessions, outside), Value::Null);

        // Offered no Mythos: out.
        d.refresh_claude().await;
        let (caps, sessions) = told(&mut sent);
        let caps = caps.expect("the capabilities");
        assert_eq!(caps["accounts"]["claude"]["accounts"][0]["cvp"], false, "{caps}");
        assert!(caps.get("canSetAccountCvp").is_none(), "{caps}");
        assert_eq!(of(&sessions.expect("the sessions"), SID), Value::Null);

        // Offered Mythos (read again at once, as the plan changed): in.
        std::fs::write(&models, format!("{}\n", reply(MODELS_2_1_353))).unwrap();
        std::fs::write(&plan, "team").unwrap();
        d.refresh_claude().await;
        let (caps, sessions) = told(&mut sent);
        let caps = caps.expect("the capabilities");
        assert_eq!(caps["accounts"]["claude"]["accounts"][0]["cvp"], true, "{caps}");
        assert!(caps.get("canSetAccountCvp").is_none(), "{caps}");
        assert_eq!(of(&sessions.expect("the sessions"), SID), on);

        // Logged out from Gasho: out at once.
        d.on_hub_message(HubToDaemon::AccountLogout {
            request_id: "out".into(),
            agent: AgentKind::Claude,
            account: "home".into(),
            force: Some(true),
        });
        until("the logout", || !d.accounts.cvp("home")).await;
        let end = Instant::now() + Duration::from_secs(10);
        while !told(&mut sent).1.is_some_and(|s| of(&s, SID) == Value::Null) {
            assert!(Instant::now() < end, "the sessions were not sent again");
            sleep(Duration::from_millis(20)).await;
        }
    });
}

// 4rtofl/Gasho.Daemon#430, 10: the browser tools are given to a session only when its start asks for them
// (session.launch's `browser`, from an app that shows the browser), and kept with it. The sessions it starts have none.
#[test]
fn a_session_is_given_the_browser_tools_only_when_its_launch_asks() {
    rt().block_on(async {
        for (asked, chat, given) in [(Some(true), false, true), (None, false, false), (Some(false), false, false), (Some(true), true, false)] {
            let f = fixture();
            let fake = Arc::new(FakeStart::new(&f));
            let (d, mut sent) = f.daemon_with_mcp(fake.clone());
            let mut launch = json!({ "type": "session.launch", "requestId": "r", "cwd": folder_of(&f), "name": "画面", "trust": true });
            if let Some(b) = asked {
                launch["browser"] = json!(b);
            }
            if chat {
                launch["profile"] = json!("chat");
            }
            d.on_hub_message(serde_json::from_value(launch).unwrap());
            let r = loop {
                let v: Value = serde_json::from_str(&sent.recv().await.unwrap()).unwrap();
                if v["type"] == "command.result" && v["requestId"] == "r" {
                    break v["result"].clone();
                }
            };
            assert_eq!(r["ok"], true, "{r}");
            let args = fake.started.lock().unwrap()[0].args.join("\n");
            assert_eq!(args.contains(r#""visuals,steps,browser""#), given, "{asked:?} {chat}: {args}");
            assert_eq!(args.contains("mcp__gasho__browser_open"), given, "{asked:?} {chat}: {args}");
            assert_eq!(d.has_browser(SID), given, "{asked:?} {chat}");
            let saved: Value =
                serde_json::from_str(&std::fs::read_to_string(f.dir.join("managed.json")).unwrap()).unwrap();
            assert_eq!(saved[0].get("browser") == Some(&json!(true)), given, "{asked:?} {chat}");
        }

        let f = fixture();
        let fake = Arc::new(FakeStart::new(&f));
        let (d, _) = f.daemon_with_mcp(fake.clone());
        let mut parent = ManagedSession::new("parent", "t-p", own_pid(), &folder_of(&f), "親");
        parent.browser = true;
        d.managed().add(parent);
        let r = d
            .on_control(json!({ "op": "session.launch", "cwd": folder_of(&f), "trust": true, "launchedBy": "parent" }))
            .await;
        assert_eq!(r["ok"], true, "{r}");
        assert!(!d.has_browser(SID));
    });
}

// 4rtofl/Gasho.Daemon#521, 16: html_show is given to a session only when its start asks for it (session.launch's `html`),
// and kept with it. Neither a chat nor the sessions it starts have it.
#[test]
fn a_session_is_given_the_tool_for_html_only_when_its_launch_asks() {
    rt().block_on(async {
        for (asked, chat, given) in [
            (Some(true), false, true),
            (None, false, false),
            (Some(false), false, false),
            (Some(true), true, false),
        ] {
            let f = fixture();
            let fake = Arc::new(FakeStart::new(&f));
            let (d, mut sent) = f.daemon_with_mcp(fake.clone());
            let mut launch = json!({ "type": "session.launch", "requestId": "r", "cwd": folder_of(&f), "name": "HTML",
                "trust": true });
            if let Some(b) = asked {
                launch["html"] = json!(b);
            }
            if chat {
                launch["profile"] = json!("chat");
            }
            d.on_hub_message(serde_json::from_value(launch).unwrap());
            let r = loop {
                let v: Value = serde_json::from_str(&sent.recv().await.unwrap()).unwrap();
                if v["type"] == "command.result" && v["requestId"] == "r" {
                    break v["result"].clone();
                }
            };
            assert_eq!(r["ok"], true, "{r}");
            let args = fake.started.lock().unwrap()[0].args.join("\n");
            assert_eq!(
                args.contains(r#""visuals,steps,html""#),
                given,
                "{asked:?} {chat}: {args}"
            );
            assert_eq!(
                args.contains("mcp__gasho__html_show"),
                given,
                "{asked:?} {chat}: {args}"
            );
            assert_eq!(d.has_html(SID), given, "{asked:?} {chat}");
            let saved: Value =
                serde_json::from_str(&std::fs::read_to_string(f.dir.join("managed.json")).unwrap()).unwrap();
            assert_eq!(saved[0].get("html") == Some(&json!(true)), given, "{asked:?} {chat}");
        }

        let f = fixture();
        let fake = Arc::new(FakeStart::new(&f));
        let (d, _) = f.daemon_with_mcp(fake.clone());
        let mut parent = ManagedSession::new("parent", "t-p", own_pid(), &folder_of(&f), "親");
        parent.html = true;
        d.managed().add(parent);
        let r = d
            .on_control(json!({ "op": "session.launch", "cwd": folder_of(&f), "trust": true, "launchedBy": "parent" }))
            .await;
        assert_eq!(r["ok"], true, "{r}");
        assert!(!d.has_html(SID));
    });
}

// ---- where the sessions of an account besides "home" keep their memory (accounts/memory.rs, 4rtofl/Gasho.Epic#1744) ----

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(["-c", "protocol.file.allow=always"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// A repository with one commit at `name` in the test's folder.
fn repository(f: &Fixture, name: &str) -> PathBuf {
    let repo = f.dir.join(name);
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "a"]);
    repo
}

/// A repository with a submodule in libs/Sub.x: the submodule's folder.
fn submodule(f: &Fixture) -> PathBuf {
    let source = repository(f, "source");
    let repo = repository(f, "Foo.Bar");
    let from = source.to_string_lossy().into_owned();
    git(&repo, &["submodule", "--quiet", "add", &from, "libs/Sub.x"]);
    repo.join("libs/Sub.x")
}

/// The memory folder of "home" that Claude Code names after `of`.
fn memory_of(f: &Fixture, of: &Path) -> String {
    let name: String = of
        .to_str()
        .unwrap()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let dir = f.claude_dir.join("projects").join(name).join("memory");
    dir.to_string_lossy().into_owned()
}

/// The autoMemoryDirectory a session of `account` is started with in `folder`, if any.
async fn memory_given(f: &Fixture, folder: &Path, account: &str) -> Option<String> {
    memory_given_with(f, folder, account, StartOptions::default()).await
}

async fn memory_given_with(f: &Fixture, folder: &Path, account: &str, options: StartOptions) -> Option<String> {
    saved_account(f);
    let folder = folder.to_string_lossy().into_owned();
    let mut fake = FakeStart::new(f);
    fake.folder = folder.clone();
    let fake = Arc::new(fake);
    let (d, _) = f.daemon(fake.clone());
    let r = d
        .launch_with_profile(
            &folder,
            Some("memory"),
            Trust::Yes,
            None,
            false,
            None,
            None,
            None,
            None,
            Some(account),
            options,
            None,
        )
        .await;
    assert!(r.ok, "{:?}", r.error);
    let args = fake.started.lock().unwrap()[0].args.clone();
    let given = settings_of(&args).get("autoMemoryDirectory").cloned();
    given.map(|v| v.as_str().unwrap().to_string())
}

#[test]
fn a_session_of_another_account_in_a_repository_keeps_its_memory_in_homes_folder_named_after_the_repository() {
    rt().block_on(async {
        let f = fixture();
        let repo = repository(&f, "Foo.Bar");
        let given = memory_given(&f, &repo, ACCOUNT).await.unwrap();
        assert_eq!(given, memory_of(&f, &repo));
        assert!(given.ends_with("-Foo-Bar/memory"), "{given}");
        // Not through the account's own folder, whose projects/ is a link.
        assert!(!given.contains(ACCOUNT), "{given}");

        // A folder in it, and a link to it, are the same project.
        let f = fixture();
        let repo = repository(&f, "Foo.Bar");
        std::fs::create_dir_all(repo.join("a/b")).unwrap();
        assert_eq!(
            memory_given(&f, &repo.join("a/b"), ACCOUNT).await,
            Some(memory_of(&f, &repo))
        );
        let f = fixture();
        let repo = repository(&f, "Foo.Bar");
        std::os::unix::fs::symlink(&repo, f.dir.join("link")).unwrap();
        assert_eq!(
            memory_given(&f, &f.dir.join("link"), ACCOUNT).await,
            Some(memory_of(&f, &repo))
        );
    });
}

#[test]
fn a_session_of_home_is_not_told_where_its_memory_is() {
    rt().block_on(async {
        let f = fixture();
        let repo = repository(&f, "Foo.Bar");
        assert_eq!(memory_given(&f, &repo, "home").await, None);
    });
}

// 4rtofl/Gasho.Daemon#500: told the folder, Claude Code writes there without asking, which the session that gave it could
// not have done.
#[test]
fn a_subtask_that_another_agents_session_gave_is_told_the_memory_only_when_that_session_could_write_there() {
    use crate::orchestration::Isolation;
    use crate::orchestration::access::{Access, Subtask};
    rt().block_on(async {
        for (access, foreign, told) in [
            (Access::Ask, true, false),
            (Access::Edit, true, false),
            (Access::Auto, true, true),
            // Claude Code's own session is told the folder too.
            (Access::Edit, false, true),
        ] {
            let f = fixture();
            let repo = repository(&f, "Foo.Bar");
            let options = StartOptions {
                subtask: Some(Subtask {
                    access,
                    isolation: Isolation::Worktree,
                    foreign,
                    elsewhere: false,
                    base: None,
                    commander: false,
                }),
                ..StartOptions::default()
            };
            let given = memory_given_with(&f, &repo, ACCOUNT, options).await;
            assert_eq!(given, told.then(|| memory_of(&f, &repo)), "{access:?} {foreign}");
        }
    });
}

#[test]
fn in_a_worktree_the_memory_is_named_after_the_repository_it_was_made_from() {
    rt().block_on(async {
        let f = fixture();
        let repo = repository(&f, "Foo.Bar");
        git(&repo, &["worktree", "add", "-q", "../trees/w1"]);
        assert_eq!(
            memory_given(&f, &f.dir.join("trees/w1"), ACCOUNT).await,
            Some(memory_of(&f, &repo))
        );
        // One of a bare repository: after the bare repository's folder.
        let f = fixture();
        repository(&f, "source");
        git(&f.dir, &["clone", "-q", "--bare", "source", "bare.git"]);
        git(&f.dir.join("bare.git"), &["worktree", "add", "-q", "../w1"]);
        assert_eq!(
            memory_given(&f, &f.dir.join("w1"), ACCOUNT).await,
            Some(memory_of(&f, &f.dir.join("bare.git")))
        );
    });
}

#[test]
fn in_a_submodule_the_memory_is_named_after_its_folder_and_in_a_worktree_of_one_after_its_git_folder() {
    rt().block_on(async {
        let f = fixture();
        let sub = submodule(&f);
        assert_eq!(memory_given(&f, &sub, ACCOUNT).await, Some(memory_of(&f, &sub)));

        let f = fixture();
        let sub = submodule(&f);
        let tree = f.dir.join("trees/s1");
        git(&sub, &["worktree", "add", "-q", &tree.to_string_lossy()]);
        assert_eq!(
            memory_given(&f, &tree, ACCOUNT).await,
            Some(memory_of(&f, &f.dir.join("Foo.Bar/.git/modules/libs/Sub.x")))
        );
    });
}

#[test]
fn in_a_folder_outside_git_the_memory_is_named_after_the_folder() {
    rt().block_on(async {
        let f = fixture();
        let plain = f.dir.join("日本語 plain/é_x");
        std::fs::create_dir_all(&plain).unwrap();
        assert_eq!(memory_given(&f, &plain, ACCOUNT).await, Some(memory_of(&f, &plain)));
    });
}

#[test]
fn a_memory_folder_the_person_set_is_left_as_it_is() {
    rt().block_on(async {
        let set = r#"{"autoMemoryDirectory":"~/notes"}"#;
        let f = fixture();
        let repo = repository(&f, "repo");
        std::fs::write(f.claude_dir.join("settings.json"), set).unwrap();
        assert_eq!(memory_given(&f, &repo, ACCOUNT).await, None);

        for file in ["settings.json", "settings.local.json"] {
            let f = fixture();
            let repo = repository(&f, "repo");
            std::fs::create_dir(repo.join(".claude")).unwrap();
            std::fs::write(repo.join(".claude").join(file), set).unwrap();
            assert_eq!(memory_given(&f, &repo, ACCOUNT).await, None, "{file}");
        }

        // Settings that say nothing of it change nothing.
        let f = fixture();
        let repo = repository(&f, "repo");
        std::fs::write(f.claude_dir.join("settings.json"), r#"{"model":"opus"}"#).unwrap();
        assert_eq!(memory_given(&f, &repo, ACCOUNT).await, Some(memory_of(&f, &repo)));
    });
}

#[test]
fn where_claude_codes_name_for_the_folder_is_not_sure_no_memory_folder_is_given() {
    rt().block_on(async {
        // A name of 200 characters is whole; a longer one is cut, with a hash after it.
        for (length, whole) in [(200, true), (201, false)] {
            let f = fixture();
            let mut long = f.dir.clone();
            while length - long.as_os_str().len() > 101 {
                long.push("x".repeat(99));
            }
            long.push("y".repeat(length - long.as_os_str().len() - 1));
            assert_eq!(long.as_os_str().len(), length);
            std::fs::create_dir_all(&long).unwrap();
            let want = whole.then(|| memory_of(&f, &long));
            assert_eq!(memory_given(&f, &long, ACCOUNT).await, want, "{length}");
        }
        // A worktree moved by hand: its repository does not know it there.
        let f = fixture();
        let repo = repository(&f, "repo");
        git(&repo, &["worktree", "add", "-q", "../w1"]);
        std::fs::rename(f.dir.join("w1"), f.dir.join("moved")).unwrap();
        assert_eq!(memory_given(&f, &f.dir.join("moved"), ACCOUNT).await, None);
        // A `.git` that git did not write.
        let f = fixture();
        std::fs::create_dir(f.dir.join("odd")).unwrap();
        std::fs::write(f.dir.join("odd/.git"), "odd\n").unwrap();
        assert_eq!(memory_given(&f, &f.dir.join("odd"), ACCOUNT).await, None);
        // A `.git` that is a link.
        let f = fixture();
        let repo = repository(&f, "repo");
        std::fs::create_dir(f.dir.join("linked")).unwrap();
        std::os::unix::fs::symlink(repo.join(".git"), f.dir.join("linked/.git")).unwrap();
        assert_eq!(memory_given(&f, &f.dir.join("linked"), ACCOUNT).await, None);
    });
}

// 4rtofl/Gasho.Daemon#637: what `claude agents` says as it fails may be anything; its exit code tells what to look at.
#[test]
fn a_list_of_sessions_that_could_not_be_read_has_its_exit_code_in_the_files_of_the_log_and_not_what_claude_said() {
    rt().block_on(async {
        let f = fixture();
        let (d, _) = f.daemon(Arc::new(FakeStart::new(&f)));
        crate::util::write_program(
            Path::new(&f.claude),
            "#!/bin/sh\necho 'no seat for Parnell' >&2\nexit 5\n",
        );
        let said = format!("Command failed: {} agents --json\nno seat for Parnell\n", f.claude);
        d.sweep_claude_tmp().await;
        d.refresh_wait().await;
        for line in [
            "could not clean up the temporary folders of Claude Code",
            "refresh failed",
        ] {
            crate::util::assert_logged(&format!("{line} {said}"), &format!("{line} … (exit code 5)"));
        }
        assert_eq!(crate::util::kept_with("Parnell"), Vec::<String>::new());
        // The person is told all of it.
        assert_eq!(d.end(&[SID.into()]).await.error, Some(said));
    });
}
