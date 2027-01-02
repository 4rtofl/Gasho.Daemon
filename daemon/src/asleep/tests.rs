// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// hibernate.test.ts and the fork and resume parts of launch.test.ts (4rtofl/Gasho.Legacy 91a86d8): the daemon against a
// fake terminal, a fake `claude agents` (a script that prints the agents in a file) and processes standing in for
// Claude Code, which are signalled.
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use gasho_protocol::{ModelOption, SessionHandoff, SessionModel, SessionParent, SwitchField};
use serde_json::{Value, json};

use super::*;
use crate::config::DaemonConfig;
use crate::launch::{Launched, Switches};
use crate::machine::{ClaudeInfo, Models};
use crate::orchestration::Isolation;
use crate::orchestration::access::{Access, Subtask};
use crate::orchestration::tests::{went, went_without};
use crate::orchestration::{RULE_TEXT, Switched};
use crate::screen::{Screen, plain_screen};
use crate::terminal::{BoxFuture as TBoxFuture, SessionTerminal, TerminalStart};

const SID: &str = "11111111-2222-3333-4444-777777777777";
const HOUR: i64 = 3_600_000;
/// How long a Claude Code being ended is given to end (see Launched::end_wait).
const END_WAIT: Duration = Duration::from_millis(500);
const ACCOUNT: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

/// A process standing in for Claude Code, reaped once it ends (so that it is gone, not a zombie).
fn claude_process() -> (i64, Arc<Mutex<Child>>) {
    let mut c = Command::new("sh")
        .args(["-c", "echo ready; exec sleep 600"])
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

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Esc {
    #[default]
    Taken,
    Ignored,
    Fails,
}

/// The terminal of the session: its prompt box, what was entered into it, and whether ultracode and fast mode are on.
#[derive(Default)]
struct Term {
    typed: String,
    entered: Vec<String>,
    ultracode: bool,
    /// Fast mode is on: `↯` under the box, out of auto mode; /fast is recorded in `transcript`, if any.
    fast: bool,
    transcript: Option<std::path::PathBuf>,
    viewers: i64,
    footer: String,
    /// The footer once a Claude Code was started; the same when none.
    footer_started: Option<String>,
    /// Esc does not reach the Claude Code, or changes nothing.
    esc: Esc,
    /// The next Enter is taken, but not known to be until this is told.
    hold_enter: Option<Arc<tokio::sync::Notify>>,
    killed: Vec<String>,
    started: Vec<TerminalStart>,
    fail_start: bool,
    /// The next start fails, and those after it do not.
    fail_once: bool,
    procs: Vec<Arc<Mutex<Child>>>,
    /// The terminals the terminal host answers for, and their Claude Code's PID (`live`). A terminal slow to answer is
    /// missing.
    live: IndexMap<String, i64>,
    /// What the screen shows in place of the prompt box drawn from the rest.
    screen: Option<String>,
    /// The Claude Codes started ask whether to trust the folder, and are listed once that is answered with "Yes": whether
    /// the cursor is there.
    asks_trust: Option<bool>,
    /// How `claude agents` lists the one that asks, once it is answered.
    listed_then: Option<Value>,
    /// A file read as a terminal starts, and what it held then.
    read_at_start: Option<PathBuf>,
    read: Vec<String>,
}

struct FakeTerm {
    t: Mutex<Term>,
    agents: PathBuf,
    folder: String,
    /// The id the Claude Codes it starts are listed under.
    listed_as: Mutex<String>,
}

fn row(pid: i64, id: &str, folder: &str) -> Value {
    json!({ "pid": pid, "sessionId": id, "cwd": folder, "status": "idle", "startedAt": now_ms() - 5 * HOUR })
}

impl FakeTerm {
    fn t(&self) -> std::sync::MutexGuard<'_, Term> {
        self.t.lock().unwrap()
    }

    fn agents(&self, rows: Value) {
        std::fs::write(&self.agents, rows.to_string()).unwrap();
    }

    fn entered(&self) -> Vec<String> {
        self.t().entered.clone()
    }
}

impl Drop for FakeTerm {
    fn drop(&mut self) {
        for p in &self.t().procs {
            let _ = p.lock().unwrap().kill();
        }
    }
}

impl SessionTerminal for FakeTerm {
    fn start(&self, o: TerminalStart) -> TBoxFuture<'_, Result<i64, String>> {
        let fail = {
            let mut t = self.t();
            std::mem::take(&mut t.fail_once) || t.fail_start
        };
        let r = if fail {
            Err("no terminal".to_string())
        } else {
            let (pid, c) = claude_process();
            let mut t = self.t();
            if let Some(file) = t.read_at_start.clone() {
                t.read.push(std::fs::read_to_string(file).unwrap_or_default());
            }
            t.started.push(o);
            t.procs.push(c);
            let id = self.listed_as.lock().unwrap().clone();
            let listed = json!([row(pid, &id, &self.folder)]);
            if t.asks_trust.is_some() {
                t.listed_then = Some(listed);
                self.agents(json!([]));
            } else {
                self.agents(listed);
            }
            Ok(pid)
        };
        Box::pin(async move { r })
    }

    fn screen<'a>(&'a self, _: &'a str) -> TBoxFuture<'a, Result<Screen, String>> {
        let t = self.t();
        if let Some(text) = t.screen.clone() {
            return Box::pin(async move { Ok(plain_screen(&text)) });
        }
        if let Some(on_yes) = t.asks_trust.filter(|_| t.listed_then.is_some()) {
            let text = crate::screen::tests::trust_screen(on_yes, &[]);
            return Box::pin(async move { Ok(plain_screen(&text)) });
        }
        let rule = "─".repeat(50);
        let top = format!("{}{}", "─".repeat(30), if t.ultracode { " ultracode ─" } else { "" });
        let text = [
            top,
            format!("❯ {}", t.typed.replace('\n', "\n  ")),
            rule,
            if t.fast {
                "  ↯ ? for shortcuts".into()
            } else {
                let started = t.footer_started.clone().filter(|_| !t.started.is_empty());
                started.unwrap_or_else(|| t.footer.clone())
            },
            String::new(),
        ]
        .join("\n");
        Box::pin(async move { Ok(plain_screen(&text)) })
    }

    fn keys<'a>(&'a self, _: &'a str, keys: &'a [&'a str]) -> TBoxFuture<'a, Result<(), String>> {
        let mut t = self.t();
        let mut hold = None;
        for k in keys {
            match *k {
                "Up" | "Down" if t.asks_trust.is_some() => t.asks_trust = Some(true),
                "Enter" if t.asks_trust == Some(true) => {
                    t.asks_trust = None;
                    if let Some(listed) = t.listed_then.take() {
                        self.agents(listed);
                    }
                }
                "Esc" if t.esc == Esc::Fails => return Box::pin(async { Err("no terminal".to_string()) }),
                "Esc" if t.esc == Esc::Taken && t.footer == AT_LIMIT => t.footer = "  ? for shortcuts".into(),
                "Ctrl u" | "Backspace" => t.typed.clear(),
                "Enter" => {
                    let typed = std::mem::take(&mut t.typed);
                    if typed == "/effort ultracode on" {
                        t.ultracode = true;
                    }
                    if typed == "/fast on" {
                        t.fast = true;
                        if let Some(file) = &t.transcript {
                            use std::io::Write;
                            let mut out = std::fs::OpenOptions::new().append(true).open(file).unwrap();
                            for content in [
                                "<command-name>/fast</command-name>\n            <command-message>fast</command-message>\n            <command-args>on</command-args>",
                                "<local-command-stdout>Fast mode ON</local-command-stdout>",
                            ] {
                                let r = json!({ "type": "user", "sessionId": SID, "message": { "role": "user", "content": content } });
                                writeln!(out, "{r}").unwrap();
                            }
                        }
                    }
                    t.entered.push(typed);
                    hold = t.hold_enter.take();
                }
                _ => {}
            }
        }
        Box::pin(async move {
            if let Some(told) = hold {
                told.notified().await;
            }
            Ok(())
        })
    }

    fn paste<'a>(&'a self, _: &'a str, text: &'a str) -> TBoxFuture<'a, Result<(), String>> {
        self.t().typed = text.to_string();
        Box::pin(async { Ok(()) })
    }

    fn kill<'a>(&'a self, name: &'a str) -> TBoxFuture<'a, ()> {
        self.t().killed.push(name.to_string());
        Box::pin(async {})
    }

    fn live(&self) -> TBoxFuture<'_, IndexMap<String, HostHello>> {
        let live = self
            .t()
            .live
            .iter()
            .map(|(name, pid)| {
                let h = HostHello {
                    name: name.clone(),
                    pid: *pid,
                    cwd: self.folder.clone(),
                    started_at: 0.0,
                    exited: None,
                    viewers: Some(0),
                };
                (name.clone(), h)
            })
            .collect();
        Box::pin(async move { live })
    }

    fn hello<'a>(&'a self, name: &'a str) -> TBoxFuture<'a, Option<HostHello>> {
        let h = HostHello {
            name: name.into(),
            pid: 0,
            cwd: String::new(),
            started_at: 0.0,
            exited: None,
            viewers: Some(self.t().viewers),
        };
        Box::pin(async move { Some(h) })
    }

    fn zellij_sessions(&self) -> TBoxFuture<'_, HashSet<String>> {
        Box::pin(async { HashSet::new() })
    }

    fn use_zellij(&self, _: &str) {}
}

/// A daemon with one session started from Gasho, left alone for hours (setup in hibernate.test.ts).
struct Setup {
    _tmp: tempfile::TempDir,
    dir: PathBuf,
    folder: String,
    claude_dir: PathBuf,
    claude: String,
    term: Arc<FakeTerm>,
    first: (i64, Arc<Mutex<Child>>),
    d: Arc<Daemon>,
    sent: tokio::sync::mpsc::UnboundedReceiver<String>,
    last: Vec<Value>,
}

/// A daemon on the files of `dir`, with what it sends (also a restart of gasho-daemon).
fn make(
    dir: &Path,
    claude_dir: &Path,
    claude: &str,
    term: &Arc<FakeTerm>,
    end_wait: Duration,
    mcp_program: Option<PathBuf>,
) -> (Arc<Daemon>, tokio::sync::mpsc::UnboundedReceiver<String>) {
    make_hibernating(dir, claude_dir, claude, term, end_wait, mcp_program, Some(HOUR))
}

/// `make`, with how long the sessions are left alone before they hibernate (none: they never do by themselves).
fn make_hibernating(
    dir: &Path,
    claude_dir: &Path,
    claude: &str,
    term: &Arc<FakeTerm>,
    end_wait: Duration,
    mcp_program: Option<PathBuf>,
    hibernate_after_ms: Option<i64>,
) -> (Arc<Daemon>, tokio::sync::mpsc::UnboundedReceiver<String>) {
    let cfg = DaemonConfig {
        hub_url: "ws://127.0.0.1:1".into(),
        server: None,
        machine_id: "m".into(),
        token: "t".into(),
        direct: false,
        hook_port: 0,
        hook_secret: None,
        claude_dir: claude_dir.to_path_buf(),
        claude_bin: claude.into(),
        codex_bin: "codex".into(),
        agy_bin: "/nonexistent/gasho-test-agy".into(),
        qwen_bin: "/nonexistent/gasho-test-qwen".into(),
        codex_acp_bin: "/nonexistent/gasho-test-codex-acp".into(),
        agy_hooks_file: dir.join("agy-hooks.json"),
        agy_home: dir.join("agy-home"),
        codex_home: None,
        accounts_dir: None,
        automations_dir: None,
        reactions_dir: dir.join("reactions"),
        poll_interval_ms: 60_000,
        state_dir: dir.to_path_buf(),
        plugin_data_dir: dir.join("plugin-data"),
        plugin_cache_dir: dir.join("plugin-cache"),
        run_plugins: false,
        gh_bin: "gh".into(),
        attachments_dir: dir.join("attachments"),
        claude_tmp_dir: dir.join("claude-tmp"),
        hibernate_after_ms,
        // The .claude.json of "home" is in `claude_dir`: not the one of who runs the tests.
        mock_home: Some(dir.join("mocks")),
    };
    let mut launched = Launched::new(term.clone(), dir.join("managed.json"), "/x/host".into(), None);
    launched.enter_wait = Duration::from_millis(400);
    launched.end_wait = end_wait;
    launched.mcp_program = mcp_program;
    let (hub, sent) = crate::hub_client::connected();
    let d = Daemon::new(cfg, launched, hub);
    {
        let mut s = d.state.lock().unwrap();
        s.can_launch = true;
        // Known and fresh: no session's /model picker is opened to read them.
        s.models = Some(Models {
            at: Int(now_ms()),
            options: vec![ModelOption {
                id: SessionModel("haiku".into()),
                name: "Haiku 5.5".into(),
            }],
        });
    }
    d.start_refreshing();
    (d, sent)
}

impl Setup {
    /// A daemon on the same files (a restart of gasho-daemon), with what it sends.
    fn make(&self) -> (Arc<Daemon>, tokio::sync::mpsc::UnboundedReceiver<String>) {
        self.make_waiting(END_WAIT)
    }

    /// A restart that gives a Claude Code being ended `end_wait` to end.
    fn make_waiting(&self, end_wait: Duration) -> (Arc<Daemon>, tokio::sync::mpsc::UnboundedReceiver<String>) {
        make(&self.dir, &self.claude_dir, &self.claude, &self.term, end_wait, None)
    }

    /// The session as the last list of sessions sent shows it.
    fn shown(&mut self) -> Option<Value> {
        while let Ok(m) = self.sent.try_recv() {
            let v: Value = serde_json::from_str(&m).unwrap();
            if v["type"] == "sessions" {
                self.last = v["sessions"].as_array().unwrap().clone();
            }
        }
        self.last.iter().find(|s| s["sessionId"] == SID).cloned()
    }
}

async fn setup() -> Setup {
    let tmp = tempfile::Builder::new().prefix("gasho-hibernate-").tempdir().unwrap();
    let dir = std::fs::canonicalize(tmp.path()).unwrap();
    let agents = dir.join("agents.json");
    let claude = dir.join("claude");
    crate::util::write_program(&claude, &format!("#!/bin/sh\ncat '{}'\n", agents.display()));
    let folder = dir.join("work");
    std::fs::create_dir(&folder).unwrap();
    let folder = folder.to_string_lossy().into_owned();
    let claude_dir = dir.join("claude-dir");
    std::fs::create_dir_all(claude_dir.join("projects").join("p")).unwrap();
    std::fs::create_dir_all(claude_dir.join("sessions")).unwrap();
    let old = crate::util::iso_time(now_ms() - 5 * HOUR);
    std::fs::write(
        claude_dir.join("projects").join("p").join(format!("{SID}.jsonl")),
        format!(
            "{}\n",
            json!({ "type": "assistant", "uuid": "a1", "timestamp": old, "cwd": folder, "effort": "low", "message": { "role": "assistant", "model": "claude-haiku-5-5", "content": [{ "type": "text", "text": "はい" }] } })
        ),
    )
    .unwrap();
    let term = Arc::new(FakeTerm {
        t: Mutex::new(Term {
            footer: "  ⏵⏵ auto mode on (shift+tab to cycle)".into(),
            ..Term::default()
        }),
        agents,
        folder: folder.clone(),
        listed_as: Mutex::new(SID.into()),
    });
    let first = claude_process();
    term.t().procs.push(first.1.clone());
    term.agents(json!([row(first.0, SID, &folder)]));
    let claude = claude.to_string_lossy().into_owned();
    // An account of Claude Code saved besides "home" (the default), for the sessions that pick theirs.
    std::fs::create_dir_all(dir.join("accounts/claude").join(ACCOUNT)).unwrap();
    let saved = json!({ "claude": { "default": "home", "accounts": [ACCOUNT] } });
    std::fs::write(dir.join("accounts.json"), saved.to_string()).unwrap();
    let (d, sent) = make(&dir, &claude_dir, &claude, &term, END_WAIT, None);
    let s = Setup {
        _tmp: tmp,
        dir,
        folder,
        claude_dir,
        claude,
        term,
        first,
        d,
        sent,
        last: Vec::new(),
    };
    let mut m = ManagedSession::new(SID, "t1", s.first.0, &s.folder, "眠るセッション");
    m.launched_at = Int(now_ms() - 5 * HOUR);
    s.d.managed().add(m);
    s.d.refresh_wait().await;
    settings(&s, json!({ "roles": roles() }));
    s
}

/// The candidates of the roles whose work goes on in another model here, whichever Gasho has for them.
fn roles() -> Value {
    let role = |name: &str, models: [&str; 2]| {
        let candidates = models.map(|m| json!({ "agent": "claude", "model": m }));
        json!({ "name": name, "candidates": candidates })
    };
    json!([role("設計", ["fable", "opus"]), role("実装", ["opus", "sonnet"])])
}

fn settings(s: &Setup, settings: Value) {
    let m = json!({ "type": "orchestration.settings", "settings": settings });
    s.d.on_hub_message(serde_json::from_value(m).unwrap());
}

async fn until(what: &str, f: impl Fn() -> bool) {
    let end = std::time::Instant::now() + Duration::from_secs(20);
    while std::time::Instant::now() < end {
        if f() {
            return;
        }
        sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for {what}");
}

fn input(d: &Arc<Daemon>, id: &str, text: &str) -> impl Future<Output = CommandResult> {
    let d = d.clone();
    let (id, text) = (id.to_string(), text.to_string());
    async move { d.input("r1", &id, &text, Switches::default(), Vec::new()).await }
}

async fn waking(d: &Arc<Daemon>) {
    let w = d.asleep().waking.lock().unwrap().get(SID).cloned();
    if let Some(w) = w {
        w.await;
    }
}

fn signalled(c: &Arc<Mutex<Child>>) -> bool {
    use std::os::unix::process::ExitStatusExt;
    c.lock().unwrap().try_wait().ok().flatten().and_then(|s| s.signal()) == Some(libc::SIGTERM)
}

#[test]
fn a_session_left_alone_ends_with_its_terminal_stays_listed_as_it_was_and_can_still_be_read() {
    rt().block_on(async {
        let mut s = setup().await;
        s.d.hibernate_idle().await;
        until("Claude Code ended", || signalled(&s.first.1)).await;
        assert_eq!(s.term.t().killed, ["t1"]);
        s.term.agents(json!([]));
        s.d.refresh_wait().await;
        assert!(s.d.managed().has(SID));
        let shown = s.shown().unwrap();
        assert_eq!(shown["hibernation"], "hibernated");
        assert_eq!(shown["status"], "idle");
        assert_eq!(shown["name"], "眠るセッション");
        assert_eq!(shown["model"], "Haiku 5.5");
        assert_eq!(shown.get("pid"), None);
        assert!(s.d.conversation_state(SID).await.unwrap().has_transcript);
        // What it goes on with is saved with it.
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(s.dir.join("managed.json")).unwrap()).unwrap();
        let h = &saved[0]["hibernated"];
        assert_eq!(
            (&h["model"], &h["effort"], &h["permissionMode"]),
            (&json!("Haiku 5.5"), &json!("low"), &json!("auto"))
        );
        // Not offered as a past conversation too.
        assert_eq!(s.d.history(&s.folder, false).await.history, Some(Vec::new()));
    });
}

#[test]
fn text_in_the_prompt_box_an_open_terminal_or_a_waiting_input_keep_a_session_running() {
    rt().block_on(async {
        let s = setup().await;
        s.term.t().typed = "書きかけ".into();
        s.d.hibernate_idle().await;
        s.term.t().typed.clear();
        s.term.t().viewers = 1;
        s.d.hibernate_idle().await;
        s.term.t().viewers = 0;
        s.term.t().footer = "  ⏵⏵ bypass permissions on (shift+tab to cycle)".into();
        s.d.hibernate_idle().await;
        s.term.t().footer = "  ⏵⏵ auto mode on (shift+tab to cycle)".into();
        s.d.managed().enqueue(
            SID,
            QueuedInput {
                text: "待っている".into(),
                ..QueuedInput::default()
            },
        );
        s.d.hibernate_idle().await;
        assert!(!signalled(&s.first.1));
        assert!(s.d.managed().get(SID).unwrap().hibernated.is_none());
    });
}

#[test]
fn an_input_brings_the_session_back_as_it_was_and_is_typed_once_it_runs() {
    rt().block_on(async {
        let mut s = setup().await;
        s.d.state.lock().unwrap().tracked.get_mut(SID).unwrap().ultracode = Some(true);
        s.d.hibernate_idle().await;
        s.term.agents(json!([]));
        s.d.refresh_wait().await;
        let r = input(&s.d, SID, "続きをお願いします").await;
        assert!(r.ok);
        assert_eq!(r.queued, Some(true));
        let shown = s.shown().unwrap();
        assert_eq!(shown["hibernation"], "resuming");
        assert_eq!(shown["pendingInputs"], 1);
        waking(&s.d).await;
        let term = s.term.clone();
        until("the input was typed", || {
            term.entered().iter().any(|e| e == "続きをお願いします")
        })
        .await;
        let args = s.term.t().started[0].args.clone();
        assert_eq!(
            args[..7],
            [
                "--remote-control=眠るセッション",
                "--resume",
                SID,
                "--model",
                "claude-haiku-5-5",
                "--effort",
                "low"
            ]
        );
        assert!(args.windows(2).any(|w| w == ["--permission-mode", "auto"]));
        // Ultracode first: the input goes out with the session as it was.
        assert_eq!(s.term.entered(), ["/effort ultracode on", "続きをお願いします"]);
        let (hibernated, terminal) = {
            let mg = s.d.managed();
            let m = mg.get(SID).unwrap();
            (m.hibernated.clone(), m.terminal.clone())
        };
        assert_eq!(hibernated, None);
        assert_eq!(terminal, s.term.t().started[0].name);
        s.d.refresh_wait().await;
        assert_eq!(s.shown().unwrap().get("hibernation"), None);
    });
}

#[test]
fn a_session_that_slept_with_fast_mode_on_comes_back_with_it_on_before_the_input() {
    rt().block_on(async {
        let mut s = setup().await;
        // On a model with fast mode.
        let file = s.claude_dir.join("projects").join("p").join(format!("{SID}.jsonl"));
        {
            use std::io::Write;
            let old = crate::util::iso_time(now_ms() - 5 * HOUR);
            let r = json!({ "type": "assistant", "uuid": "a2", "timestamp": old, "cwd": s.folder, "effort": "low", "message": { "role": "assistant", "model": "claude-opus-5-5", "content": [{ "type": "text", "text": "はい" }] } });
            let mut out = std::fs::OpenOptions::new().append(true).open(&file).unwrap();
            writeln!(out, "{r}").unwrap();
        }
        s.d.poll_tails().await;
        s.term.t().transcript = Some(file);
        s.d.state.lock().unwrap().tracked.get_mut(SID).unwrap().fast = Some(true);
        s.d.hibernate_idle().await;
        let h = s.d.managed().get(SID).unwrap().hibernated.clone().unwrap();
        assert_eq!(h.fast, Some(true));
        assert_eq!(s.shown().unwrap()["fast"], true);
        s.term.agents(json!([]));
        s.d.refresh_wait().await;
        let r = input(&s.d, SID, "続きをお願いします").await;
        assert!(r.ok);
        waking(&s.d).await;
        let term = s.term.clone();
        until("the input was typed", || {
            term.entered().iter().any(|e| e == "続きをお願いします")
        })
        .await;
        let args = s.term.t().started[0].args.clone();
        assert!(args.windows(2).any(|w| w == ["--model", "claude-opus-5-5"]), "{args:?}");
        // Fast mode first (Gasho's sessions start with it off): the input goes out with the session as it was.
        assert_eq!(s.term.entered(), ["/fast on", "続きをお願いします"]);
        assert_eq!(s.d.state.lock().unwrap().tracked.get(SID).unwrap().fast, Some(true));
    });
}

#[test]
fn a_session_that_cannot_come_back_says_why_keeps_the_input_and_comes_back_when_asked_again() {
    rt().block_on(async {
        let mut s = setup().await;
        s.d.hibernate_idle().await;
        s.term.agents(json!([]));
        s.term.t().fail_start = true;
        assert!(input(&s.d, SID, "失いたくない発言").await.ok);
        waking(&s.d).await;
        let shown = s.shown().unwrap();
        assert_eq!(shown["hibernation"], "hibernated");
        assert!(shown["resumeError"].as_str().unwrap().contains("起動できませんでした"));
        assert_eq!(shown["pendingInputs"], 1);

        // Kept over a restart of gasho-daemon too.
        let (again, _) = s.make();
        again.load_managed().await;
        assert_eq!(again.managed().waiting(SID)[0].text, "失いたくない発言");
        assert!(
            again
                .managed()
                .get(SID)
                .unwrap()
                .hibernated
                .as_ref()
                .unwrap()
                .resume_error
                .as_deref()
                .unwrap()
                .contains("起動できませんでした")
        );

        s.term.t().fail_start = false;
        assert!(s.d.wake_asked(SID).ok);
        waking(&s.d).await;
        let term = s.term.clone();
        until("the input was typed", || {
            term.entered().iter().any(|e| e == "失いたくない発言")
        })
        .await;
        assert!(s.d.managed().get(SID).unwrap().hibernated.is_none());
    });
}

fn git_in(folder: &str, args: &[&str]) {
    let out = Command::new("git")
        .args(["-c", "user.name=Ama", "-c", "user.email=a@example.com"])
        .args(args)
        .current_dir(folder)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Makes the session's folder a worktree marked as a fork's, whose HEAD the person has said yes to.
fn confirmed_fork(folder: &str) {
    git_in(folder, &["init", "-q", "-b", "main"]);
    git_in(folder, &["commit", "-q", "--allow-empty", "-m", "first"]);
    git_in(folder, &["update-ref", "refs/worktree/gasho/fork", "HEAD"]);
    git_in(folder, &["update-ref", "refs/worktree/gasho/confirmed", "HEAD"]);
}

fn moved(folder: &str) {
    git_in(folder, &["commit", "-q", "--allow-empty", "-m", "more from the fork"]);
}

// 4rtofl/Gasho.Daemon#686, 5
#[test]
fn a_hibernated_session_of_a_fork_worktree_comes_back_at_the_head_the_person_said_yes_to() {
    rt().block_on(async {
        let s = setup().await;
        confirmed_fork(&s.folder);
        s.d.hibernate_idle().await;
        s.term.agents(json!([]));
        assert!(input(&s.d, SID, "続き").await.ok);
        waking(&s.d).await;
        assert_eq!(s.term.t().started.len(), 1);
        assert!(s.d.managed().get(SID).unwrap().hibernated.is_none());
    });
}

// 4rtofl/Gasho.Daemon#686, 5
#[test]
fn a_hibernated_session_of_a_fork_worktree_stays_asleep_once_the_head_moves() {
    rt().block_on(async {
        let mut s = setup().await;
        confirmed_fork(&s.folder);
        s.d.hibernate_idle().await;
        moved(&s.folder);
        // Trusted when it was started: that is not a yes to what the folder has now.
        s.d.managed().get_mut(SID).unwrap().trusted = true;
        s.term.agents(json!([]));
        assert!(input(&s.d, SID, "失いたくない発言").await.ok);
        waking(&s.d).await;
        assert!(s.term.t().started.is_empty());
        let shown = s.shown().unwrap();
        assert_eq!(shown["hibernation"], "hibernated");
        assert!(shown["resumeError"].as_str().unwrap().contains("fork の PR"), "{shown}");
        assert_eq!(shown["pendingInputs"], 1);
    });
}

// 4rtofl/Gasho.Daemon#686, 5: the other ways a conversation starts again.
#[test]
fn neither_a_fork_nor_reopening_starts_claude_code_in_a_fork_worktree_whose_head_moved() {
    rt().block_on(async {
        const CLOSED: &str = "99999999-2222-3333-4444-777777777777";
        let s = setup().await;
        confirmed_fork(&s.folder);
        moved(&s.folder);
        let line = json!({ "type": "user", "uuid": "u1", "timestamp": crate::util::iso_time(now_ms()), "cwd": s.folder, "message": { "role": "user", "content": "前の会話" } });
        let closed = s.claude_dir.join("projects").join("p").join(format!("{CLOSED}.jsonl"));
        std::fs::write(closed, format!("{line}\n")).unwrap();
        for r in [s.d.fork(SID, None, None, None).await, s.d.resume(CLOSED, None).await] {
            assert!(!r.ok);
            assert!(r.error.as_deref().unwrap().contains("fork の PR"), "{:?}", r.error);
        }
        assert!(s.term.t().started.is_empty());
    });
}

#[test]
fn a_restart_of_gasho_daemon_keeps_a_hibernated_session_and_its_conversation_can_still_be_read() {
    rt().block_on(async {
        let mut s = setup().await;
        s.d.hibernate_idle().await;
        s.term.agents(json!([]));
        let (again, sent) = s.make();
        again.load_managed().await;
        again.refresh_wait().await;
        s.sent = sent;
        let shown = s.shown().unwrap();
        assert_eq!(shown["hibernation"], "hibernated");
        assert_eq!(shown["name"], "眠るセッション");
        assert_eq!(shown["model"], "Haiku 5.5");
        assert_eq!(shown["effort"], "low");
        assert!(again.conversation_state(SID).await.unwrap().has_transcript);
    });
}

/// Whether Claude Code was started as a chat: with the tools WebSearch and WebFetch (and Read, held to its attachments)
/// only and no MCP server, and
/// without the plugin and the rule about worktrees.
fn started_as_chat(args: &[String]) -> bool {
    as_chat(args, true)
}

/// `started_as_chat`, with Read for the files attached to it or not.
fn as_chat(args: &[String], reads: bool) -> bool {
    let chat = crate::chat::claude_chat_args(None, reads);
    chat.iter().all(|a| args.contains(a))
        && !args
            .iter()
            .any(|a| a == "--plugin-dir" || a == "--append-system-prompt")
}

#[test]
fn a_chat_comes_back_from_hibernation_and_from_a_restart_still_a_chat_with_web_tools_only() {
    rt().block_on(async {
        let mut s = setup().await;
        s.d.managed().get_mut(SID).unwrap().profile = Some("chat".into());
        s.d.hibernate_idle().await;
        s.term.agents(json!([]));
        s.d.refresh_wait().await;
        assert_eq!(s.shown().unwrap()["profile"], "chat");
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(s.dir.join("managed.json")).unwrap()).unwrap();
        assert_eq!(saved[0]["profile"], "chat");
        // A restart of gasho-daemon keeps it a chat.
        let (again, sent) = s.make();
        again.load_managed().await;
        again.refresh_wait().await;
        s.sent = sent;
        assert_eq!(s.shown().unwrap()["profile"], "chat");
        assert_eq!(again.control_sessions()[0]["profile"], "chat");
        let r = input(&again, SID, "続きを調べて").await;
        assert!(r.ok, "{r:?}");
        waking(&again).await;
        let term = s.term.clone();
        until("the input was typed", || {
            term.entered().iter().any(|e| e == "続きを調べて")
        })
        .await;
        let args = s.term.t().started[0].args.clone();
        assert_eq!(args[..3], ["--remote-control=眠るセッション", "--resume", SID]);
        assert!(started_as_chat(&args), "{args:?}");
        again.refresh_wait().await;
        assert_eq!(s.shown().unwrap()["profile"], "chat");
    });
}

// 4rtofl/Gasho.Epic#1002: a chat started before files could be attached to it can have them once it has slept.
#[test]
fn a_hibernated_chat_takes_files_where_it_comes_back_with_read_and_so_does_a_fork() {
    rt().block_on(async {
        let s = setup().await;
        s.d.managed().get_mut(SID).unwrap().profile = Some("chat".into());
        s.d.hibernate_idle().await;
        s.term.agents(json!([]));
        s.d.refresh_wait().await;
        let files = || {
            vec![gasho_protocol::InputFile {
                name: "a.pdf".into(),
                data: "YQ==".into(),
            }]
        };
        assert!(s.d.managed().get(SID).unwrap().hibernated.is_some());
        // With no Beta feature to enable (4rtofl/Gasho.Daemon#343).
        let r = s.d.input("r2", SID, "読んで", Switches::default(), files()).await;
        assert!(r.ok, "{r:?}");
        waking(&s.d).await;
        let term = s.term.clone();
        until("the input was typed", || {
            term.entered()
                .iter()
                .any(|e| e.starts_with("読んで") && e.trim_end().ends_with("-1-a.pdf"))
        })
        .await;
        assert!(as_chat(&s.term.t().started[0].args, true));
        assert!(s.d.managed().get(SID).unwrap().reads_attachments);

        *s.term.listed_as.lock().unwrap() = FORK.into();
        let r = s.d.fork(SID, None, None, None).await;
        assert!(r.ok, "{r:?}");
        assert!(as_chat(&s.term.t().started[1].args, true));
        assert!(s.d.managed().get(FORK).unwrap().reads_attachments);
    });
}

#[test]
fn an_ordinary_session_comes_back_as_it_was_started_not_as_a_chat() {
    rt().block_on(async {
        let mut s = setup().await;
        s.d.hibernate_idle().await;
        s.term.agents(json!([]));
        s.d.refresh_wait().await;
        assert_eq!(s.shown().unwrap().get("profile"), None);
        assert!(s.d.control_sessions()[0].get("profile").is_none());
        assert!(input(&s.d, SID, "続き").await.ok);
        waking(&s.d).await;
        let term = s.term.clone();
        until("the input was typed", || term.entered().iter().any(|e| e == "続き")).await;
        let args = s.term.t().started[0].args.clone();
        assert!(
            !args
                .iter()
                .any(|a| a.starts_with("--tools") || a == "--strict-mcp-config")
        );
        assert!(args.iter().any(|a| a == "--append-system-prompt"));
    });
}

#[test]
fn renaming_a_hibernated_session_does_not_wake_it_claude_code_is_told_once_it_is_back() {
    rt().block_on(async {
        let s = setup().await;
        s.d.hibernate_idle().await;
        s.term.agents(json!([]));
        assert!(s.d.rename(SID, "新しい名前", "r1").await.ok);
        assert!(s.term.t().started.is_empty());
        assert_eq!(s.d.managed().get(SID).unwrap().name, "新しい名前");
        s.d.wake(SID).await;
        let term = s.term.clone();
        until("/rename was typed", || {
            term.entered().iter().any(|e| e == "/rename 新しい名前")
        })
        .await;
        assert_eq!(s.term.t().started[0].args[0], "--remote-control=新しい名前");
    });
}

#[test]
fn a_hibernated_session_opened_outside_gasho_is_no_longer_gashos() {
    rt().block_on(async {
        let mut s = setup().await;
        s.d.hibernate_idle().await;
        // The Claude Code that was ended, still in a list read before it ended, changes nothing.
        s.term.agents(json!([row(s.first.0, SID, &s.folder)]));
        s.d.refresh_wait().await;
        assert!(s.d.managed().has(SID));
        let (outside, c) = claude_process();
        s.term.t().procs.push(c);
        s.term.agents(json!([row(outside, SID, &s.folder)]));
        s.d.refresh_wait().await;
        assert!(!s.d.managed().has(SID));
        let shown = s.shown().unwrap();
        assert_eq!(shown.get("managed"), None);
        assert_eq!(shown.get("hibernation"), None);
        assert_eq!(shown["pid"], outside);
    });
}

#[test]
fn inputs_waiting_for_a_session_opened_outside_gasho_are_kept_and_it_comes_back_only_once_that_has_ended() {
    rt().block_on(async {
        let mut s = setup().await;
        s.d.hibernate_idle().await;
        s.term.agents(json!([]));
        s.term.t().fail_start = true;
        input(&s.d, SID, "預けた発言").await;
        waking(&s.d).await;
        s.term.t().fail_start = false;

        let (outside, c) = claude_process();
        s.term.agents(json!([row(outside, SID, &s.folder)]));
        s.d.refresh_wait().await;
        assert!(s.d.managed().has(SID));
        assert_eq!(s.d.managed().pending(SID), 1);
        let shown = s.shown().unwrap();
        assert_eq!(shown["hibernation"], "hibernated");
        assert!(shown["resumeError"].as_str().unwrap().contains("Gasho の外"));

        // Asked to come back meanwhile: no second Claude Code on the conversation.
        s.d.wake(SID).await;
        assert!(s.term.t().started.is_empty());
        assert!(
            s.d.managed()
                .get(SID)
                .unwrap()
                .hibernated
                .as_ref()
                .unwrap()
                .resume_error
                .as_deref()
                .unwrap()
                .contains("Gasho の外")
        );

        let _ = c.lock().unwrap().kill();
        until("the outside Claude Code ended", || !is_alive(outside)).await;
        s.term.agents(json!([]));
        s.d.wake(SID).await;
        let term = s.term.clone();
        until("the input was typed", || {
            term.entered().iter().any(|e| e == "預けた発言")
        })
        .await;
        assert_eq!(s.term.t().started.len(), 1);
    });
}

#[test]
fn removing_a_hibernated_session_signals_nothing_and_forgets_it() {
    rt().block_on(async {
        let mut s = setup().await;
        s.d.hibernate_idle().await;
        s.term.agents(json!([]));
        s.term.t().killed.clear();
        assert!(s.d.remove(SID).await.ok);
        assert!(s.term.t().killed.is_empty());
        assert!(!s.d.managed().has(SID));
        assert!(!s.d.state.lock().unwrap().tracked.contains_key(SID));
        assert_eq!(s.shown(), None);
    });
}

#[test]
fn the_effort_level_and_the_work_claude_scheduled_are_kept_for_after_clear() {
    rt().block_on(async {
        let s = setup().await;
        // The transcript's effort level, read while the session runs.
        assert_eq!(s.d.managed().get(SID).unwrap().effort(), Some("low"));
        // Scheduled from before this Claude Code started: that work ended with the process then.
        s.d.remember(SID, None, Some(now_ms() - 6 * HOUR)).await;
        assert_eq!(s.d.managed().get(SID).unwrap().scheduled_at(), None);
        let at = now_ms() - 60_000;
        s.d.remember(SID, Some(EffortLevel::High), Some(at)).await;
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(s.dir.join("managed.json")).unwrap()).unwrap();
        assert_eq!(
            (&saved[0]["effort"], &saved[0]["scheduledAt"]),
            (&json!("high"), &json!(at))
        );
        // Work scheduled in its process keeps it running.
        s.d.hibernate_idle().await;
        assert!(s.d.managed().get(SID).unwrap().hibernated.is_none());
    });
}

// ---- forks and conversations opened again (launch.test.ts) ----

/// The rows of one account made one (4rtofl/Gasho.Epic#2156).
mod merge;

const FORK: &str = "33333333-2222-3333-4444-777777777777";

// 4rtofl/Gasho.Daemon#637: stdout has the sentences it had before the files of the log were kept, and the files an id
// in place of a name.
#[test]
fn a_fork_is_told_on_stdout_as_before_and_in_the_files_of_the_log_by_its_id() {
    rt().block_on(async {
        let s = setup().await;
        *s.term.listed_as.lock().unwrap() = FORK.into();
        let r = s.d.fork(SID, Some("確かめるコピー"), None, None).await;
        assert!(r.ok, "{r:?}");
        crate::util::assert_logged(
            &format!("forked 眠るセッション ({SID}) as \"確かめるコピー\" ({FORK})"),
            &format!("forked … ({SID}) as \"…\" ({FORK})"),
        );

        s.term.t().fail_start = true;
        assert!(!s.d.fork(SID, Some("始まらないコピー"), None, None).await.ok);
        let shown = "could not start a terminal for \"始まらないコピー\" no terminal";
        assert_eq!(crate::util::shown_with("始まらないコピー\" no"), [shown]);
        // Its terminal, whose name has no name of a session in it but for what is put aside.
        let kept = crate::util::kept_with("could not start a terminal for \"…\" (gasho-…-");
        assert!(kept.iter().any(|l| l.ends_with(") no terminal")), "{kept:?}");
    });
}

#[test]
fn a_fork_starts_a_copy_of_the_conversation_names_it_with_rename_and_keeps_where_it_came_from() {
    rt().block_on(async {
        let s = setup().await;
        s.d.managed().get_mut(SID).unwrap().browser = true;
        *s.term.listed_as.lock().unwrap() = FORK.into();
        let r = s.d.fork(SID, None, None, None).await;
        assert!(r.ok, "{r:?}");
        assert_eq!(r.session_id.as_deref(), Some(FORK));
        // 4rtofl/Gasho.Daemon#430: what its start asked for goes with it.
        assert!(s.d.has_browser(FORK));
        let args = s.term.t().started[0].args.clone();
        assert_eq!(
            args[..4],
            [
                "--remote-control=眠るセッション のフォーク",
                "--resume",
                SID,
                "--fork-session"
            ]
        );
        assert!(!args.contains(&"--chrome".to_string()));
        assert_eq!(s.term.entered(), ["/rename 眠るセッション のフォーク"]);
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(s.dir.join("managed.json")).unwrap()).unwrap();
        let copy = saved
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["sessionId"] == FORK)
            .unwrap();
        assert_eq!(copy["forkOf"], SID);
        assert!(copy["forkedAt"].as_i64().is_some());
        let forks: Value =
            serde_json::from_str(&std::fs::read_to_string(s.dir.join("token-forks.json")).unwrap()).unwrap();
        assert_eq!(forks[FORK], copy["forkedAt"]);
        // Asked for from a session, it gets Claude in Chrome; a name can be given.
        *s.term.listed_as.lock().unwrap() = "44444444-2222-3333-4444-777777777777".into();
        let r = s.d.fork(SID, Some("確かめる"), Some(true), None).await;
        assert!(r.ok, "{r:?}");
        assert!(s.term.t().started[1].args.contains(&"--chrome".to_string()));
        assert!(s.term.t().started[1].args[0] == "--remote-control=確かめる");
    });
}

// 4rtofl/Gasho.Daemon#500
// 4rtofl/Gasho.Daemon#651
#[test]
fn a_session_in_the_gassho_mode_is_in_it_still_when_it_comes_back_and_so_is_its_fork() {
    rt().block_on(async {
        for on in [true, false] {
            let s = setup().await;
            s.d.managed().get_mut(SID).unwrap().gassho_mode = on;
            *s.term.listed_as.lock().unwrap() = FORK.into();
            assert!(s.d.fork(SID, None, None, None).await.ok);
            assert_eq!(s.d.managed().get(FORK).unwrap().gassho_mode, on);
            let of = |id: &str| s.saved().into_iter().find(|m| m.session_id == id).unwrap().gassho_mode;
            assert_eq!((of(SID), of(FORK)), (on, on));
        }
        let s = setup().await;
        s.d.managed().get_mut(SID).unwrap().gassho_mode = true;
        typed(&s, "続き", Switches::default()).await;
        assert_eq!(told(&s.d).as_deref(), Some(crate::gassho_mode::ON_RULE));
    });
}

#[test]
fn a_session_with_the_orchestration_tools_has_them_again_when_it_comes_back_and_in_its_fork() {
    rt().block_on(async {
        let s = setup().await;
        s.d.managed().get_mut(SID).unwrap().orchestration = true;
        s.d.hibernate_idle().await;
        s.term.agents(json!([]));
        let mcp = Some(PathBuf::from("/opt/gasho/current/gasho-daemon"));
        let (d, _sent) = make(&s.dir, &s.claude_dir, &s.claude, &s.term, END_WAIT, mcp);
        d.load_managed().await;
        d.refresh_wait().await;
        // Whether the start `i` had them, and was given a key that names `id`.
        let has = async |i: usize, id: &str| {
            let args = s.term.t().started[i].args.clone();
            let config = args
                .iter()
                .find_map(|a| a.strip_prefix("--mcp-config="))
                .unwrap()
                .to_string();
            assert!(config.contains(r#""visuals,steps,orchestration""#), "{config}");
            assert!(args.iter().any(|a| a.ends_with(crate::orchestration::RULE_TEXT)));
            let config: Value = serde_json::from_str(&config).unwrap();
            let key = config["mcpServers"]["gasho"]["env"]["GASHO_SCREEN_KEY"].clone();
            let call =
                json!({ "op": "orchestration.call", "key": key, "tool": "orchestration_roster", "arguments": {} });
            assert_eq!(d.on_control(call).await["result"]["isError"], false);
            assert!(d.managed().get(id).unwrap().orchestration);
        };

        assert!(input(&d, SID, "続き").await.ok);
        waking(&d).await;
        let term = s.term.clone();
        until("the input was typed", || term.entered().iter().any(|e| e == "続き")).await;
        has(0, SID).await;

        *s.term.listed_as.lock().unwrap() = FORK.into();
        let r = d.fork(SID, None, None, None).await;
        assert!(r.ok, "{r:?}");
        has(1, FORK).await;
    });
}

// 4rtofl/Gasho.Daemon#500
#[test]
fn a_subtask_of_claude_code_starts_in_the_mode_of_the_session_that_gives_it_and_is_sent_its_instructions() {
    rt().block_on(async {
        let s = setup().await;
        s.d.state.lock().unwrap().claude = Some(ClaudeInfo {
            status: gasho_protocol::AgentStatus::Available,
            subscription_type: Some("max".into()),
            version: Some("2.1.358".into()),
        });
        s.d.accounts.set_catalog_for_tests(
            crate::accounts::HOME,
            Some(crate::model_catalog::tests::catalog_2_1_353()),
        );
        s.d.managed().get_mut(SID).unwrap().orchestration = true;
        s.d.bind_screen_key("k", SID);
        s.term.t().footer = "  ⏵⏵ accept edits on (shift+tab to cycle)".into();
        *s.term.listed_as.lock().unwrap() = FORK.into();
        let call = json!({ "op": "orchestration.call", "key": "k", "tool": "orchestration_delegate", "arguments": { "tasks": [
            { "prompt": "入口を調べる", "isolation": "read", "name": "調査", "agent": "claude", "model": "claude-haiku-4-5-20251001", "effort": "high" },
        ] } });
        let r = s.d.on_control(call).await;
        let told: Value = serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        // Haiku 4.5 has no effort levels: none is set.
        assert_eq!(
            told["tasks"][0],
            json!({ "name": "調査", "status": "started", "session": FORK, "agent": "claude", "model": "claude-haiku-4-5-20251001", "isolation": "read" })
        );
        let start = s.term.t().started[0].clone();
        assert_eq!(start.cwd, s.folder);
        let after = |flag: &str| {
            let at = start.args.iter().position(|a| a == flag)?;
            start.args.get(at + 1).cloned()
        };
        assert_eq!(after("--permission-mode").as_deref(), Some("acceptEdits"));
        assert_eq!(after("--model").as_deref(), Some("claude-haiku-4-5-20251001"));
        assert!(start.args.iter().any(|a| a == "--disallowedTools=Edit,Write,NotebookEdit"));
        // It is Claude Code's session that gives it: the settings of both are the same.
        assert!(!start.args.iter().any(|a| a == "--restricted" || a == "--effort" || a.contains("orchestration")), "{:?}", start.args);
        let entered = s.term.entered();
        assert!(entered.len() == 1 && entered[0].ends_with("入口を調べる"), "{entered:?}");
        let m = s.d.managed().get(FORK).unwrap().clone();
        assert_eq!(m.launched_by.unwrap().session_id, SID);
        assert_eq!(m.subtask.unwrap().isolation, Isolation::Read);
    });
}

// A commit is asked for only where the person is not asked about it: the subtasks would all stop at their ends.
#[test]
fn a_subtask_of_claude_code_is_told_to_commit_only_while_it_is_in_auto_mode() {
    const AUTO: &str = "  ⏵⏵ auto mode on (shift+tab to cycle)";
    const EDITS: &str = "  ⏵⏵ accept edits on (shift+tab to cycle)";
    const MANUAL: &str = "  ⏸ manual mode on · ? for shortcuts";
    rt().block_on(async {
        for (giver, own, says) in [
            (AUTO, AUTO, "終わったらコミットしてください"),
            (EDITS, EDITS, "コミットはしないでください"),
            // Claude Code starts in its manual mode with a model that auto mode does not take.
            (AUTO, MANUAL, "コミットはしないでください"),
        ] {
            let s = setup().await;
            let git = |args: &[&str]| {
                let who = ["-c", "user.name=t", "-c", "user.email=t@example.com"];
                let ok = Command::new("git").args(who).args(args).current_dir(&s.folder).status();
                assert!(ok.unwrap().success(), "{args:?}");
            };
            git(&["init", "--quiet", "--initial-branch=main"]);
            git(&["commit", "--quiet", "--allow-empty", "-m", "first"]);
            s.d.state.lock().unwrap().claude = Some(ClaudeInfo {
                status: gasho_protocol::AgentStatus::Available,
                subscription_type: Some("max".into()),
                version: Some("2.1.358".into()),
            });
            s.d.accounts.set_catalog_for_tests(
                crate::accounts::HOME,
                Some(crate::model_catalog::tests::catalog_2_1_353()),
            );
            s.d.managed().get_mut(SID).unwrap().orchestration = true;
            s.d.bind_screen_key("k", SID);
            s.term.t().footer = giver.into();
            s.term.t().footer_started = Some(own.into());
            *s.term.listed_as.lock().unwrap() = FORK.into();
            let call = json!({ "op": "orchestration.call", "key": "k", "tool": "orchestration_delegate", "arguments": { "tasks": [
                { "prompt": "直す", "isolation": "worktree", "agent": "claude", "model": "claude-haiku-4-5-20251001" },
            ] } });
            let r = s.d.on_control(call).await;
            let entered = s.term.entered();
            assert!(entered.len() == 1 && entered[0].contains(says), "{own}: {r} {entered:?}");
        }
    });
}

// 4rtofl/Gasho.Daemon#542: its transcript marks a call that the person refused as one they stopped.
#[test]
fn a_subtask_of_claude_code_is_told_as_refused_only_when_the_person_refused_what_it_asked_for_and_it_said_no_more() {
    const STOPPED: &str = "返答がないまま止まっています。Gasho の画面で、このセッションの様子を確かめてください。";
    rt().block_on(async {
        for (refusal, status, told) in [
            (Some(None), "failed", "断り"),
            // Told why, Claude goes on.
            (Some(Some("作らずに答えて")), "done", "作らずに答えます"),
            (None, "failed", STOPPED),
        ] {
            let s = setup().await;
            let at = now_ms() - HOUR;
            write_transcript(&s, FORK, &[line("user", json!("a を作る"), at)]);
            given_to_claude(&s).await;

            let input = json!({ "command": "touch a" });
            let call = json!([{ "type": "text", "text": "作ります" }, { "type": "tool_use", "id": "t1", "name": "Bash", "input": input }]);
            write_transcript(&s, FORK, &[line("assistant", call, at + 1)]);
            if let Some(message) = refusal {
                let hook = json!({ "hook_event_name": "PermissionRequest", "session_id": FORK, "cwd": s.folder,
                                   "tool_name": "Bash", "tool_input": input });
                let hold = s.d.hold_hook(&hook).unwrap();
                let info = s.d.plugin_sessions().into_iter().find(|i| i.session_id == FORK).unwrap();
                let answer = json!({ "type": "permission.answer", "requestId": "r1", "sessionId": FORK, "decision": "deny",
                                     "permissionId": info.permission_requests.unwrap()[0].id, "message": message });
                s.d.on_hub_message(serde_json::from_value(answer).unwrap());
                assert!(hold.reply.await.unwrap().is_some());
            }
            let failed = json!([{ "type": "tool_result", "tool_use_id": "t1", "content": "denied", "is_error": true }]);
            let end = match status {
                "done" => line("assistant", json!([{ "type": "text", "text": told }]), now_ms()),
                _ => line("user", json!("[Request interrupted by user for tool use]"), at + 3),
            };
            write_transcript(&s, FORK, &[line("user", failed, at + 2), end]);
            s.d.refresh_wait().await;

            let call = json!({ "op": "orchestration.call", "key": "k", "tool": "orchestration_collect", "arguments": { "waitSeconds": 0 } });
            let r = s.d.on_control(call).await;
            let r: Value = serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
            let t = &r["subtasks"][0];
            assert_eq!(t["status"], status, "{refusal:?}: {t}");
            let says = t["error"].as_str().or(t["reply"].as_str()).unwrap();
            assert!(says.contains(told), "{refusal:?}: {t}");
        }
    });
}

// 4rtofl/Gasho.Daemon#622: what was sent to it just now has it told as at work only until the turn of that ends.
#[test]
fn a_subtask_of_claude_code_refused_right_after_it_was_sent_its_work_is_told_as_refused_and_not_as_at_work() {
    rt().block_on(async {
        let s = setup().await;
        write_transcript(&s, FORK, &[line("user", json!("a を作る"), now_ms())]);
        let pid = given_to_claude(&s).await;
        // As Claude Code writes it: with when it came to be in that state.
        let wrote = async |status: &str, at: i64| {
            let state = json!({ "pid": pid, "sessionId": FORK, "cwd": s.folder, "status": status, "statusUpdatedAt": at });
            let file = s.claude_dir.join("sessions").join(format!("{pid}.json"));
            std::fs::write(file, state.to_string()).unwrap();
            s.d.refresh_wait().await;
        };
        let told = async || {
            let call = json!({ "op": "orchestration.call", "key": "k", "tool": "orchestration_collect", "arguments": { "waitSeconds": 0 } });
            let r = s.d.on_control(call).await;
            let r: Value = serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
            r["subtasks"][0].clone()
        };
        wrote("idle", now_ms() - HOUR).await;
        assert_eq!(told().await["status"], "working", "before its turn begins");

        wrote("busy", now_ms()).await;
        let input = json!({ "command": "touch a" });
        let call = json!([{ "type": "text", "text": "作ります" }, { "type": "tool_use", "id": "t1", "name": "Bash", "input": input }]);
        write_transcript(&s, FORK, &[line("assistant", call, now_ms() - 1_000)]);
        let hook = json!({ "hook_event_name": "PermissionRequest", "session_id": FORK, "cwd": s.folder,
                           "tool_name": "Bash", "tool_input": input });
        let hold = s.d.hold_hook(&hook).unwrap();
        assert_eq!(told().await["status"], "waiting");

        let info = s.d.plugin_sessions().into_iter().find(|i| i.session_id == FORK).unwrap();
        let answer = json!({ "type": "permission.answer", "requestId": "r1", "sessionId": FORK, "decision": "deny",
                             "permissionId": info.permission_requests.unwrap()[0].id });
        s.d.on_hub_message(serde_json::from_value(answer).unwrap());
        assert!(hold.reply.await.unwrap().is_some());
        let failed = json!([{ "type": "tool_result", "tool_use_id": "t1", "content": "denied", "is_error": true }]);
        let end = line("user", json!("[Request interrupted by user for tool use]"), now_ms());
        write_transcript(&s, FORK, &[line("user", failed, now_ms()), end]);
        wrote("idle", now_ms()).await;
        let t = told().await;
        assert_eq!(t["status"], "failed", "{t}");
        assert!(t["error"].as_str().unwrap().contains("断り"), "{t}");
    });
}

/// A line of a transcript.
fn line(role: &str, content: Value, at: i64) -> Value {
    json!({ "type": role, "uuid": format!("{role}-{at}"), "timestamp": crate::util::iso_time(at),
            "message": { "role": role, "content": content } })
}

/// Has the session SID give a subtask to a Claude Code, which is the session FORK: its process.
async fn given_to_claude(s: &Setup) -> i64 {
    s.d.state.lock().unwrap().claude = Some(ClaudeInfo {
        status: gasho_protocol::AgentStatus::Available,
        subscription_type: Some("max".into()),
        version: Some("2.1.358".into()),
    });
    let catalog = crate::model_catalog::tests::catalog_2_1_353();
    s.d.accounts.set_catalog_for_tests(crate::accounts::HOME, Some(catalog));
    s.d.managed().get_mut(SID).unwrap().orchestration = true;
    s.d.bind_screen_key("k", SID);
    *s.term.listed_as.lock().unwrap() = FORK.into();
    let call = json!({ "op": "orchestration.call", "key": "k", "tool": "orchestration_delegate", "arguments": { "tasks": [
        { "prompt": "a を作る", "isolation": "read", "agent": "claude", "model": "claude-haiku-4-5-20251001" },
    ] } });
    let r = s.d.on_control(call).await;
    assert_eq!(s.term.t().started.len(), 1, "{r}");
    let pid = pid_of(s.term.t().procs.last().unwrap());
    s.term
        .agents(json!([row(s.first.0, SID, &s.folder), row(pid, FORK, &s.folder)]));
    s.d.refresh_wait().await;
    pid
}

// 4rtofl/Gasho.Daemon#554: a turn that the person stops ends without a hook, and its transcript with their side.
#[test]
fn a_subtask_of_claude_code_is_marked_as_failed_once_it_was_stopped_and_as_done_once_the_next_turn_ended() {
    let marked = |s: &Setup| {
        let info = s.d.plugin_sessions().into_iter().find(|i| i.session_id == FORK);
        serde_json::to_value(info.unwrap()).unwrap()["subtask"].clone()
    };
    let works = json!({ "firstSessionId": FORK });
    rt().block_on(async {
        // Stopped with a part of its answer written, and before any of it was; and ended with an error (#563).
        for (begun, error) in [(true, false), (false, false), (true, true)] {
            let s = setup().await;
            // Long ago: one that is silent is taken to have stopped only after a while.
            let at = now_ms() - HOUR;
            write_transcript(&s, FORK, &[line("user", json!("a を作る"), at)]);
            let pid = given_to_claude(&s).await;
            let turn = async |status: &str| {
                let mut child = row(pid, FORK, &s.folder);
                child["status"] = json!(status);
                s.term.agents(json!([row(s.first.0, SID, &s.folder), child]));
                s.d.refresh_wait().await;
            };
            turn("busy").await;
            assert_eq!(marked(&s), works);
            if begun {
                write_transcript(&s, FORK, &[line("assistant", json!([{ "type": "text", "text": "作ります" }]), at + 1)]);
            }
            let mut end = line("user", json!("[Request interrupted by user]"), at + 2);
            if error {
                end = line("assistant", json!([{ "type": "text", "text": "API Error: 529 Overloaded" }]), at + 2);
                end["isApiErrorMessage"] = json!(true);
            }
            write_transcript(&s, FORK, &[end]);
            turn("idle").await;
            until("the stop is told", || marked(&s)["outcome"] == "failed").await;

            turn("busy").await;
            s.d.on_hook(&json!({ "hook_event_name": "UserPromptSubmit", "session_id": FORK, "cwd": s.folder, "prompt": "続けて" }));
            assert_eq!(marked(&s), works);
            let end = json!([{ "type": "text", "text": "作りました" }]);
            write_transcript(&s, FORK, &[line("user", json!("続けて"), at + 3), line("assistant", end, at + 4)]);
            turn("idle").await;
            until("the end is told", || marked(&s)["outcome"] == "done").await;
        }
    });
}

/// Adds `lines` to the transcript of the session `id`.
fn write_transcript(s: &Setup, id: &str, lines: &[Value]) {
    use std::io::Write;
    let file = s.claude_dir.join("projects").join("p").join(format!("{id}.jsonl"));
    let mut out = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(file)
        .unwrap();
    for l in lines {
        writeln!(out, "{l}").unwrap();
    }
}

/// What a Claude Code notes when it stops at the week's limit of Opus.
fn stopped_at_opus() -> Value {
    let message = json!({ "role": "assistant", "model": "<synthetic>", "content": [{ "type": "text", "text": "You've hit your Opus limit" }] });
    let limit = json!({ "status": "rejected", "resetsAt": now_ms() / 1000 + 3600, "rateLimitType": "seven_day_opus" });
    json!({ "type": "assistant", "uuid": "limit", "timestamp": crate::util::iso_time(now_ms()), "message": message, "isApiErrorMessage": true,
            "error": "rate_limit", "apiError": "usage_limit_reached", "apiErrorParams": { "rate_limit_info": limit } })
}

/// A hook of the session SID, or of the subagent `agent` of it, that names a permission mode.
fn hook_in(s: &Setup, mode: &str, agent: Option<&str>) {
    let mut hook = json!({ "hook_event_name": "UserPromptSubmit", "session_id": SID, "cwd": s.folder, "prompt": "直して",
                           "permission_mode": mode });
    if let Some(agent) = agent {
        hook["agent_id"] = agent.into();
    }
    s.d.on_hook(&hook);
}

/// Under the prompt box of a Claude Code that waits for its usage limit to be reset
/// (code.claude.com/docs/en/interactive-mode), without its mode.
const AT_LIMIT: &str =
    "  Usage limit reached · limit resets 3:45pm\n  Continuing automatically at 3:45pm · esc to cancel";

// 4rtofl/Gasho.Daemon#511: the session that gives the work and its subtask are under the same limit.
#[test]
fn a_subtask_goes_on_in_the_mode_its_giver_noted_last_when_the_screen_of_that_tells_of_a_limit_instead() {
    const NEXT: &str = "44444444-2222-3333-4444-777777777777";
    rt().block_on(async {
        // What it noted is auto mode; its hooks may tell of a narrower one.
        for (told, mode) in [(None, "auto"), (Some("auto"), "auto"), (Some("default"), "manual")] {
            let s = setup().await;
            let git = |args: &[&str]| {
                let who = ["-c", "user.name=t", "-c", "user.email=t@example.com"];
                let ok = Command::new("git").args(who).args(args).current_dir(&s.folder).status();
                assert!(ok.unwrap().success(), "{args:?}");
            };
            git(&["init", "--quiet", "--initial-branch=main"]);
            git(&["commit", "--quiet", "--allow-empty", "-m", "first"]);
            s.d.state.lock().unwrap().claude = Some(ClaudeInfo {
                status: gasho_protocol::AgentStatus::Available,
                subscription_type: Some("max".into()),
                version: Some("2.1.358".into()),
            });
            let catalog = crate::model_catalog::tests::catalog_2_1_353();
            s.d.accounts.set_catalog_for_tests(crate::accounts::HOME, Some(catalog));
            s.d.managed().get_mut(SID).unwrap().orchestration = true;
            s.d.bind_screen_key("k", SID);
            *s.term.listed_as.lock().unwrap() = FORK.into();
            write_transcript(&s, FORK, &[stopped_at_opus()]);
            let call = json!({ "op": "orchestration.call", "key": "k", "tool": "orchestration_delegate", "arguments": { "tasks": [
                { "prompt": "直す", "isolation": "worktree", "role": "実装" },
            ] } });
            let r = s.d.on_control(call).await;
            assert_eq!(s.term.t().started.len(), 1, "{r}");

            write_transcript(&s, SID, &[json!({ "type": "permission-mode", "permissionMode": "auto", "sessionId": SID })]);
            if let Some(mode) = told {
                hook_in(&s, mode, None);
            }
            // A subagent has a mode of its own.
            hook_in(&s, "plan", Some("a1"));
            // The list of sessions has only the subtask now: it leaves out the one that gave it, which runs on.
            s.d.refresh_wait().await;
            s.term.t().footer_started = Some(AT_LIMIT.into());
            *s.term.listed_as.lock().unwrap() = NEXT.into();
            s.d.subtask_stopped(FORK);
            until("the next model", || s.term.t().started.len() == 2).await;
            let args = s.term.t().started[1].args.clone();
            let after = |flag: &str| args.iter().position(|a| a == flag).map(|at| args[at + 1].as_str());
            assert_eq!(after("--permission-mode"), Some(mode), "{told:?}: {args:?}");
            assert_eq!(after("--model"), Some("sonnet"), "{args:?}");
        }
    });
}

// 4rtofl/Gasho.Daemon#551
#[test]
fn a_subtask_in_another_folder_that_stops_at_a_usage_limit_goes_on_there_on_the_next_model_of_its_role() {
    const NEXT: &str = "44444444-2222-3333-4444-777777777777";
    rt().block_on(async {
        for isolation in ["read", "worktree"] {
            let s = setup().await;
            let other = crate::worktrees::tests::setup();
            s.d.state.lock().unwrap().claude = Some(ClaudeInfo {
                status: gasho_protocol::AgentStatus::Available,
                subscription_type: Some("max".into()),
                version: Some("2.1.358".into()),
            });
            let catalog = crate::model_catalog::tests::catalog_2_1_353();
            s.d.accounts.set_catalog_for_tests(crate::accounts::HOME, Some(catalog));
            s.d.managed().get_mut(SID).unwrap().orchestration = true;
            s.d.bind_screen_key("k", SID);
            *s.term.listed_as.lock().unwrap() = FORK.into();
            write_transcript(&s, FORK, &[stopped_at_opus()]);
            let call = json!({ "op": "orchestration.call", "key": "k", "tool": "orchestration_delegate", "arguments": { "tasks": [
                { "prompt": "進める", "isolation": isolation, "role": "実装", "folder": other.repo },
            ] } });
            let r = s.d.on_control(call).await;
            assert_eq!(s.term.t().started.len(), 1, "{r}");
            let folder = s.term.t().started[0].cwd.clone();
            let repo = other.repo.to_string_lossy().into_owned();
            if isolation == "read" {
                assert_eq!(folder, repo);
            } else {
                assert!(folder.starts_with(&format!("{repo}-worktrees/")), "{folder}");
            }
            let worktrees = other.run(&other.repo, &["worktree", "list"]);

            s.d.refresh_wait().await;
            *s.term.listed_as.lock().unwrap() = NEXT.into();
            s.d.subtask_stopped(FORK);
            until("the next model", || s.term.t().started.len() == 2).await;
            let next = s.term.t().started[1].clone();
            assert_eq!(next.cwd, folder);
            let model = next.args.iter().position(|a| a == "--model").map(|at| next.args[at + 1].as_str());
            assert_eq!(model, Some("sonnet"), "{:?}", next.args);
            // The settings of that folder are not the first one's to go by, nor the next one's.
            for args in [&s.term.t().started[0].args, &next.args] {
                assert!(args.iter().any(|a| a == "--restricted"), "{args:?}");
            }
            assert_eq!(other.run(&other.repo, &["worktree", "list"]), worktrees);
        }
    });
}

#[test]
fn a_subtask_of_claude_code_comes_back_in_the_mode_it_is_kept_to_whatever_it_was_last_in() {
    rt().block_on(async {
        let s = setup().await;
        // It is in auto mode when it hibernates.
        s.d.managed().get_mut(SID).unwrap().subtask = Some(Subtask {
            access: Access::Ask,
            isolation: Isolation::Worktree,
            foreign: true,
            elsewhere: false,
            base: None,
            commander: false,
        });
        s.d.hibernate_idle().await;
        s.term.agents(json!([]));
        let (d, _sent) = s.make();
        d.load_managed().await;
        d.refresh_wait().await;
        assert!(input(&d, SID, "続き").await.ok);
        waking(&d).await;
        let args = s.term.t().started[0].args.clone();
        let modes: Vec<&String> = args
            .iter()
            .skip_while(|a| *a != "--permission-mode")
            .skip(1)
            .take(1)
            .collect();
        assert_eq!(modes, ["manual"], "{args:?}");
        assert_eq!(args.iter().filter(|a| *a == "--permission-mode").count(), 1);
        assert!(args.contains(&"--restricted".to_string()), "{args:?}");
        assert!(args.iter().any(|a| a == "--resume"), "{args:?}");
    });
}

fn asked(s: &Setup) -> Option<SessionHandoff> {
    let all = s.d.plugin_sessions();
    all.into_iter().find(|i| i.session_id == SID)?.handoff
}

/// SID has the orchestration tools and stopped at the week's limit of Opus: what the person is asked about it then.
async fn asked_at_opus(s: &Setup) -> SessionHandoff {
    s.d.state.lock().unwrap().claude = Some(ClaudeInfo {
        status: gasho_protocol::AgentStatus::Available,
        subscription_type: Some("max".into()),
        version: Some("2.1.358".into()),
    });
    let catalog = crate::model_catalog::tests::catalog_2_1_353();
    s.d.accounts.set_catalog_for_tests(crate::accounts::HOME, Some(catalog));
    s.d.managed().get_mut(SID).unwrap().orchestration = true;
    let said = json!({ "role": "assistant", "model": "claude-opus-5-5", "content": [{ "type": "text", "text": "直しています" }] });
    let lines = [
        json!({ "type": "user", "uuid": "u1", "cwd": s.folder, "message": { "role": "user", "content": "入口を直してほしい" } }),
        json!({ "type": "assistant", "uuid": "a2", "cwd": s.folder, "message": said }),
        stopped_at_opus(),
    ];
    write_transcript(s, SID, &lines);
    s.d.refresh_wait().await;
    s.d.commander_ended(SID, true);
    until("the question", || asked(s).is_some()).await;
    asked(s).unwrap()
}

// 4rtofl/Gasho.Daemon#512
#[test]
fn the_work_of_a_claude_code_at_its_limit_goes_on_in_a_new_one_in_the_mode_it_was_in() {
    rt().block_on(async {
        let s = setup().await;
        s.term.t().footer = "  ⏵⏵ accept edits on (shift+tab to cycle)".into();
        let h = asked_at_opus(&s).await;
        assert_eq!(h.limit.kind, gasho_protocol::OrchestrationLimitKind::Reached);
        let models: Vec<&str> = h.candidates.iter().map(|c| c.model.as_str()).collect();
        assert_eq!(models, ["fable", "sonnet"]);
        assert!(s.term.t().started.is_empty());

        *s.term.listed_as.lock().unwrap() = FORK.into();
        let r = s.d.answer_handoff(SID, &h.id, Some(h.candidates[0].clone())).await;
        assert!(r.ok, "{r:?}");
        assert_eq!(r.session_id.as_deref(), Some(FORK));
        let start = s.term.t().started[0].clone();
        assert_eq!(start.cwd, s.folder);
        let after = |flag: &str| {
            let at = start.args.iter().position(|a| a == flag)?;
            start.args.get(at + 1).cloned()
        };
        assert_eq!(after("--permission-mode").as_deref(), Some("acceptEdits"));
        assert_eq!(after("--model").as_deref(), Some("fable"));
        // It is the person's as any other: it may go on by itself once a limit of its own is reset.
        let not = ["--restricted", "--disallowedTools", "autoContinueAtUsageLimit"];
        assert!(
            !start.args.iter().any(|a| not.iter().any(|n| a.contains(n))),
            "{:?}",
            start.args
        );
        let entered = s.term.entered();
        assert_eq!(entered.len(), 1, "{entered:?}");
        for part in [
            "Opus の週の利用枠の上限に達しています",
            "\n\n入口を直してほしい\n\n",
            "### 前のセッション\n\n",
        ] {
            assert!(entered[0].contains(part), "{part} is not in {}", entered[0]);
        }

        let m = s.d.managed().get(FORK).unwrap().clone();
        assert!(m.orchestration && m.subtask.is_some_and(|k| k.commander));
        assert_eq!((m.name.as_str(), m.launched_by), ("眠るセッション の引き継ぎ", None));
        // The one before is left as it is.
        assert!(s.d.managed().has(SID) && s.term.t().killed.is_empty());
        assert_eq!(asked(&s), None);
    });
}

// 4rtofl/Gasho.Daemon#543
#[test]
fn what_the_person_pasted_is_handed_on_without_the_tags_claude_code_puts_around_it_and_a_reply_as_it_is() {
    const TAGGED: &str = "<pasted_content id=\"7f3a\">\n1. 調べる\n2. 直す\n</pasted_content id=\"7f3a\">";
    rt().block_on(async {
        let s = setup().await;
        let quoted = format!("記録には {TAGGED} とあります。");
        let said =
            json!({ "role": "assistant", "model": "claude-opus-5-5", "content": [{ "type": "text", "text": quoted }] });
        let first = json!({ "role": "user", "content": format!("入口を直して。\n{TAGGED}") });
        let lines = [
            json!({ "type": "user", "uuid": "u0", "cwd": s.folder, "message": first }),
            json!({ "type": "assistant", "uuid": "a0", "cwd": s.folder, "message": said }),
        ];
        write_transcript(&s, SID, &lines);
        let h = asked_at_opus(&s).await;
        *s.term.listed_as.lock().unwrap() = FORK.into();
        let r = s.d.answer_handoff(SID, &h.id, Some(h.candidates[0].clone())).await;
        assert!(r.ok, "{r:?}");
        let entered = s.term.entered();
        let (goal, last) = entered[0].split_once("## 直近のやりとり").unwrap();
        for part in [goal, last] {
            assert!(part.contains("\n\n入口を直して。\n1. 調べる\n2. 直す\n\n"), "{part}");
        }
        assert!(!goal.contains("pasted_content"), "{goal}");
        assert!(last.contains(&quoted), "{last}");
        assert_eq!(last.matches("<pasted_content").count(), 1, "{last}");
    });
}

#[test]
fn the_work_goes_on_in_the_mode_noted_last_when_the_screen_tells_of_the_limit_instead() {
    rt().block_on(async {
        for (noted, told, mode) in [
            (Some("auto"), None, "auto"),
            (Some("default"), None, "manual"),
            (Some("auto"), Some("default"), "manual"),
            (None, Some("auto"), "auto"),
            (Some("auto"), Some("a new mode"), "plan"),
            (None, None, "plan"),
        ] {
            let s = setup().await;
            s.term.t().footer = AT_LIMIT.into();
            if let Some(m) = noted {
                write_transcript(
                    &s,
                    SID,
                    &[json!({ "type": "permission-mode", "permissionMode": m, "sessionId": SID })],
                );
            }
            if let Some(m) = told {
                hook_in(&s, m, None);
            }
            let h = asked_at_opus(&s).await;
            *s.term.listed_as.lock().unwrap() = FORK.into();
            let r = s.d.answer_handoff(SID, &h.id, Some(h.candidates[0].clone())).await;
            assert!(r.ok, "{r:?}");
            let args = s.term.t().started[0].args.clone();
            let at = args.iter().position(|a| a == "--permission-mode").unwrap();
            assert_eq!(args[at + 1], mode, "{noted:?}, {told:?}");
        }
    });
}

// Both would change the same folder once the limit is reset.
#[test]
fn the_work_of_a_claude_code_that_cannot_be_kept_from_going_on_by_itself_is_not_handed_on() {
    rt().block_on(async {
        for esc in [Esc::Fails, Esc::Ignored] {
            let s = setup().await;
            s.term.t().footer = AT_LIMIT.into();
            let h = asked_at_opus(&s).await;
            *s.term.listed_as.lock().unwrap() = FORK.into();
            s.term.t().esc = esc;
            let r = s.d.answer_handoff(SID, &h.id, Some(h.candidates[0].clone())).await;
            let e = r.error.clone().unwrap_or_default();
            assert!(!r.ok && e.contains("止められなかった"), "{esc:?}: {r:?}");
            assert!(s.term.entered().is_empty(), "{esc:?}");
            assert!(s.d.managed().has(SID) && !s.d.managed().has(FORK));
            // The stand-in's list has only the one started last.
            s.term.agents(json!([row(s.first.0, SID, &s.folder)]));
            s.d.refresh_wait().await;
            assert_eq!(asked(&s), Some(h.clone()));

            // Once it can be, it is: the same question is still there to answer.
            s.term.t().esc = Esc::Taken;
            let r = s.d.answer_handoff(SID, &h.id, Some(h.candidates[0].clone())).await;
            assert!(r.ok, "{esc:?}: {r:?}");
            assert_eq!(s.term.entered().len(), 1);
        }
    });
}

// It can ask for them as soon as it reads that message: told that there are none, it would do their work again.
#[test]
fn the_new_session_has_the_subtasks_by_the_time_it_reads_its_first_message() {
    const ENDED: &str = "44444444-2222-3333-4444-777777777777";
    const STARTING: &str = "55555555-2222-3333-4444-777777777777";
    rt().block_on(async {
        let s = setup().await;
        let mut m = ManagedSession::new(ENDED, "t2", 0, &s.folder, "調査");
        m.launched_by = Some(SessionParent {
            session_id: SID.into(),
            cwd: s.folder.clone(),
        });
        m.subtask = Some(Subtask {
            access: Access::Ask,
            isolation: Isolation::Read,
            foreign: false,
            elsewhere: false,
            base: None,
            commander: false,
        });
        m.hibernated = Some(hibernated_now());
        s.d.managed().add(m);
        let said = json!({ "role": "assistant", "model": "claude-haiku-5-5", "content": [{ "type": "text", "text": "調べました" }] });
        let lines = [
            json!({ "type": "user", "uuid": "u1", "cwd": s.folder, "message": { "role": "user", "content": "調べて" } }),
            json!({ "type": "assistant", "uuid": "a1", "cwd": s.folder, "message": said }),
        ];
        write_transcript(&s, ENDED, &lines);
        s.d.track_hibernated(ENDED).await;
        let h = asked_at_opus(&s).await;

        // Another is still being started: it is being sent its instructions.
        s.d.bind_screen_key("k", SID);
        let hold = |listed_as: &str| {
            *s.term.listed_as.lock().unwrap() = listed_as.into();
            let told = Arc::new(tokio::sync::Notify::new());
            s.term.t().hold_enter = Some(told.clone());
            told
        };
        let started = hold(STARTING);
        let call = json!({ "op": "orchestration.call", "key": "k", "tool": "orchestration_delegate", "arguments": { "tasks": [
            { "prompt": "調べる", "isolation": "read", "name": "起動中", "agent": "claude", "model": "claude-haiku-4-5-20251001" },
        ] } });
        let d = s.d.clone();
        let starting = tokio::spawn(async move { d.on_control(call).await });
        until("the instructions", || s.term.entered().len() == 1).await;
        // The stand-in's list has only the one started last.
        let pid = pid_of(s.term.t().procs.last().unwrap());
        s.term
            .agents(json!([row(s.first.0, SID, &s.folder), row(pid, STARTING, &s.folder)]));
        s.d.refresh_wait().await;

        let taken = hold(FORK);
        let (d, id, to) = (s.d.clone(), h.id.clone(), h.candidates[0].clone());
        let handing = tokio::spawn(async move { d.answer_handoff(SID, &id, Some(to)).await });
        until("the first message", || s.term.entered().len() == 2).await;
        s.d.bind_screen_key("next", FORK);
        let subtasks = async |arguments: Value| {
            let call = json!({ "op": "orchestration.call", "key": "next", "tool": "orchestration_collect", "arguments": arguments });
            let r = s.d.on_control(call).await;
            let r: Value = serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
            let all = r["subtasks"].as_array().unwrap().iter();
            all.map(|t| json!([t["name"], t["status"], t["reply"]])).collect::<Vec<_>>()
        };
        let both = [json!(["調査", "done", "調べました"]), json!(["起動中", "working", null])];
        let now = subtasks(json!({ "waitSeconds": 0 })).await;
        assert!(both.iter().all(|t| now.contains(t)), "{now:?}");
        // Asked for by its id, it is not refused as another's.
        assert_eq!(subtasks(json!({ "sessions": [ENDED] })).await, both[..1]);
        assert!(!handing.is_finished());

        // They are its own from then on, the one that has started since too.
        taken.notify_one();
        let r = handing.await.unwrap();
        assert!(r.ok, "{r:?}");
        let now = subtasks(json!({ "waitSeconds": 0 })).await;
        assert!(both.iter().all(|t| now.contains(t)), "{now:?}");
        started.notify_one();
        starting.await.unwrap();
        for id in [ENDED, STARTING] {
            let by = s.d.managed().get(id).unwrap().launched_by.clone();
            assert_eq!(by.unwrap().session_id, FORK, "{id}");
        }
    });
}

// The settings are the same for every working server, and the API connections are not.
#[test]
fn an_account_that_is_not_on_this_machine_is_not_taken_for_the_usual_one() {
    const HAIKU: &str = "claude-haiku-4-5-20251001";
    rt().block_on(async {
        for (account, models) in [
            (json!("api-elsewhere"), &["fable", "sonnet"][..]),
            (json!("home"), &[HAIKU, "fable", "sonnet"]),
            (Value::Null, &[HAIKU, "fable", "sonnet"]),
        ] {
            let s = setup().await;
            let mut commander = json!({ "agent": "claude", "model": HAIKU });
            if !account.is_null() {
                commander["account"] = account.clone();
            }
            settings(&s, json!({ "commander": commander, "roles": roles() }));
            let h = asked_at_opus(&s).await;
            let offered: Vec<&str> = h.candidates.iter().map(|c| c.model.as_str()).collect();
            assert_eq!(offered, models, "{account}");
        }
    });
}

#[test]
fn when_claude_code_does_not_start_the_work_stays_where_it_was() {
    rt().block_on(async {
        let s = setup().await;
        let h = asked_at_opus(&s).await;
        s.term.t().fail_start = true;
        let r = s.d.answer_handoff(SID, &h.id, Some(h.candidates[0].clone())).await;
        assert!(
            !r.ok && r.error.as_ref().is_some_and(|e| e.contains("起動できませんでした")),
            "{r:?}"
        );
        assert_eq!(asked(&s), Some(h));
        assert!(s.d.managed().has(SID));
        assert!(!s.d.managed().has(FORK));
    });
}

// It is the person's to let go further, as a session they started.
#[test]
fn a_claude_code_that_went_on_with_anothers_work_comes_back_in_the_mode_it_was_left_in() {
    rt().block_on(async {
        let s = setup().await;
        s.d.managed().get_mut(SID).unwrap().subtask = Some(Subtask {
            access: Access::Ask,
            isolation: Isolation::Worktree,
            foreign: true,
            elsewhere: false,
            base: None,
            commander: true,
        });
        s.d.hibernate_idle().await;
        s.term.agents(json!([]));
        let (d, _sent) = s.make();
        d.load_managed().await;
        d.refresh_wait().await;
        assert!(input(&d, SID, "続き").await.ok);
        waking(&d).await;
        let args = s.term.t().started[0].args.clone();
        let at = args.iter().position(|a| a == "--permission-mode").unwrap();
        assert_eq!(args[at + 1], "auto", "{args:?}");
        assert_eq!(args.iter().filter(|a| *a == "--permission-mode").count(), 1);
        // What it is given besides its mode stays.
        assert!(args.contains(&"--restricted".to_string()), "{args:?}");
    });
}

#[test]
fn a_fork_of_a_chat_is_a_chat_and_cannot_have_claude_in_chrome() {
    rt().block_on(async {
        let s = setup().await;
        s.d.managed().get_mut(SID).unwrap().profile = Some("chat".into());
        let r = s.d.fork(SID, None, Some(true), None).await;
        assert!(r.error.unwrap().contains("Claude in Chrome"));
        *s.term.listed_as.lock().unwrap() = FORK.into();
        let r = s.d.fork(SID, None, None, None).await;
        assert!(r.ok, "{r:?}");
        let args = s.term.t().started[0].args.clone();
        assert!(started_as_chat(&args), "{args:?}");
        assert!(s.d.managed().get(FORK).unwrap().is_chat());
    });
}

#[test]
fn a_fork_never_takes_the_session_it_was_forked_from_and_needs_a_conversation_and_gashos_session() {
    rt().block_on(async {
        let s = setup().await;
        assert!(
            s.d.fork("99999999-2222-3333-4444-777777777777", None, None, None)
                .await
                .error
                .unwrap()
                .contains("Gasho が起動したセッションだけ")
        );
        // Listed under the source's id only: the copy is never taken for it, and the launch times out.
        let started = tokio::time::timeout(Duration::from_secs(2), s.d.fork(SID, None, None, None)).await;
        assert!(started.is_err(), "still waiting for the copy's own id");
        let mut m = ManagedSession::new("new", "t2", s.first.0, &s.folder, "まだ話していない");
        m.launched_at = Int(now_ms());
        s.d.managed().add(m);
        assert!(
            s.d.fork("new", None, None, None)
                .await
                .error
                .unwrap()
                .contains("まだ会話がありません")
        );
    });
}

#[test]
fn past_conversations_are_listed_and_opened_again_under_their_title() {
    rt().block_on(async {
        let mut s = setup().await;
        let old = "55555555-2222-3333-4444-777777777777";
        let project = s
            .claude_dir
            .join("projects")
            .join(crate::history::project_dir_name(&s.folder));
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(
            project.join(format!("{old}.jsonl")),
            format!(
                "{}\n{}\n",
                json!({ "type": "user", "cwd": s.folder, "message": { "role": "user", "content": "前の作業" } }),
                json!({ "type": "ai-title", "aiTitle": "前の作業の題" })
            ),
        )
        .unwrap();
        let history = s.d.history(&s.folder, false).await.history.unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].session_id, old);
        assert_eq!(history[0].title.as_deref(), Some("前の作業の題"));
        // Open in a Claude Code now: not opened a second time.
        assert!(s.d.resume(SID, None).await.error.unwrap().contains("別の Claude Code"));
        assert!(
            s.d.resume("66666666-2222-3333-4444-777777777777", None)
                .await
                .error
                .unwrap()
                .contains("見つかりません")
        );
        *s.term.listed_as.lock().unwrap() = old.into();
        let r = s.d.resume(old, None).await;
        assert!(r.ok, "{r:?}");
        assert_eq!(
            s.term.t().started[0].args[..3],
            ["--remote-control=前の作業の題", "--resume", old]
        );
        crate::util::assert_logged(
            &format!("resumed {old} as \"前の作業の題\" ({old})"),
            &format!("resumed {old} as \"…\" ({old})"),
        );
        let (name, auto) = {
            let mg = s.d.managed();
            let m = mg.get(old).unwrap();
            (m.name.clone(), m.auto_name)
        };
        assert_eq!((name.as_str(), auto), ("前の作業の題", false));
        assert_eq!(s.d.history(&s.folder, false).await.history, Some(Vec::new()));
        s.shown();
        let opened = s.last.iter().find(|x| x["sessionId"] == old).unwrap();
        assert_eq!(
            (&opened["managed"], &opened["name"]),
            (&json!(true), &json!("前の作業の題"))
        );
    });
}

#[test]
fn a_past_conversation_in_a_chats_folder_is_opened_again_as_a_chat() {
    rt().block_on(async {
        let mut s = setup().await;
        let old = "55555555-2222-3333-4444-777777777777";
        let project = s
            .claude_dir
            .join("projects")
            .join(crate::history::project_dir_name(&s.folder));
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(
            project.join(format!("{old}.jsonl")),
            format!(
                "{}\n",
                json!({ "type": "user", "cwd": s.folder, "message": { "role": "user", "content": "天気を調べて" } })
            ),
        )
        .unwrap();
        // Its record is gone (its Claude Code ended), but its folder is a chat's.
        s.d.launched.chat_folders.add(&s.folder);
        *s.term.listed_as.lock().unwrap() = old.into();
        let r = s.d.resume(old, None).await;
        assert!(r.ok, "{r:?}");
        let args = s.term.t().started[0].args.clone();
        assert_eq!(args[1..3], ["--resume", old]);
        assert!(started_as_chat(&args), "{args:?}");
        assert!(s.d.managed().get(old).unwrap().is_chat());
        s.d.refresh_wait().await;
        s.shown();
        let opened = s.last.iter().find(|x| x["sessionId"] == old).unwrap();
        assert_eq!(opened["profile"], "chat");
    });
}

// ---- sessions a Reaction started (SessionInfo.reactionId; 4rtofl/Gasho.Daemon#293) ----

const REACTION: &str = "a1b2c3d4";

/// A conversation of the folder in Claude Code's files.
fn conversation(s: &Setup, id: &str, text: &str) {
    let project = s
        .claude_dir
        .join("projects")
        .join(crate::history::project_dir_name(&s.folder));
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(
        project.join(format!("{id}.jsonl")),
        format!(
            "{}\n",
            json!({ "type": "user", "cwd": s.folder, "message": { "role": "user", "content": text } })
        ),
    )
    .unwrap();
}

#[test]
fn a_session_a_reaction_started_stays_its_hibernated_after_a_restart_and_woken() {
    rt().block_on(async {
        let mut s = setup().await;
        s.d.managed().get_mut(SID).unwrap().reaction_id = Some(REACTION.into());
        s.d.hibernate_idle().await;
        s.term.agents(json!([]));
        s.d.refresh_wait().await;
        assert_eq!(s.shown().unwrap()["reactionId"], REACTION);
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(s.dir.join("managed.json")).unwrap()).unwrap();
        assert_eq!(saved[0]["reactionId"], REACTION);
        // A restart of gasho-daemon keeps it.
        let (again, sent) = s.make();
        again.load_managed().await;
        again.refresh_wait().await;
        s.sent = sent;
        assert_eq!(s.shown().unwrap()["reactionId"], REACTION);
        assert_eq!(again.control_sessions()[0]["reactionId"], REACTION);
        // Woken, it is still the Reaction's.
        assert!(input(&again, SID, "続き").await.ok);
        waking(&again).await;
        let term = s.term.clone();
        until("the input was typed", || term.entered().iter().any(|e| e == "続き")).await;
        again.refresh_wait().await;
        assert_eq!(s.shown().unwrap()["reactionId"], REACTION);
        assert_eq!(again.managed().get(SID).unwrap().reaction_id.as_deref(), Some(REACTION));
    });
}

// 4rtofl/Gasho.Daemon#554
#[test]
fn a_subtask_stays_marked_as_one_hibernated_after_a_restart_and_woken_and_a_fork_of_it_is_none() {
    rt().block_on(async {
        let mut s = setup().await;
        s.d.hibernate_idle().await;
        // As orchestration_delegate keeps it: it went on with what another session was given.
        let given = json!({ SID: {
            "task": { "prompt": "調べる", "isolation": "read" }, "name": "調査", "cwd": s.folder, "outcome": "done",
            "on": { "agent": "claude", "model": "claude-haiku-5-5" }, "tried": [], "rerouted": [], "before": ["first"],
        } });
        std::fs::write(s.dir.join("subtasks.json"), given.to_string()).unwrap();
        s.term.agents(json!([]));
        let (again, sent) = s.make();
        again.load_managed().await;
        again.refresh_wait().await;
        s.sent = sent;
        assert!(hibernated(&again, SID).is_some());
        let marked = json!({ "firstSessionId": "first", "outcome": "done" });
        assert_eq!(s.shown().unwrap()["subtask"], marked);
        assert!(input(&again, SID, "続き").await.ok);
        waking(&again).await;
        let term = s.term.clone();
        until("the input was typed", || term.entered().iter().any(|e| e == "続き")).await;
        again.refresh_wait().await;
        assert_eq!(s.shown().unwrap()["subtask"]["firstSessionId"], "first");

        *s.term.listed_as.lock().unwrap() = FORK.into();
        let r = again.fork(SID, None, None, None).await;
        assert!(r.ok, "{r:?}");
        let all = again.plugin_sessions();
        let fork = all.into_iter().find(|i| i.session_id == FORK);
        assert_eq!(serde_json::to_value(fork.unwrap()).unwrap()["subtask"], Value::Null);
    });
}

#[test]
fn a_fork_of_a_session_a_reaction_started_is_not_the_reactions() {
    rt().block_on(async {
        let s = setup().await;
        s.d.managed().get_mut(SID).unwrap().reaction_id = Some(REACTION.into());
        *s.term.listed_as.lock().unwrap() = FORK.into();
        let r = s.d.fork(SID, None, None, None).await;
        assert!(r.ok, "{r:?}");
        assert_eq!(s.d.managed().get(FORK).unwrap().reaction_id, None);
        assert_eq!(s.d.managed().get(SID).unwrap().reaction_id.as_deref(), Some(REACTION));
    });
}

#[test]
fn a_conversation_a_reaction_started_is_opened_again_as_its_after_its_session_was_removed() {
    rt().block_on(async {
        let s = setup().await;
        let old = "55555555-2222-3333-4444-777777777777";
        let other = "66666666-2222-3333-4444-777777777777";
        conversation(&s, old, "朝のまとめ");
        conversation(&s, other, "前の作業");
        // The run that started it, as gasho-daemon keeps it (its record of Gasho's session is gone).
        let mut store = crate::automations::Store::load(&s.dir);
        store.add_run(
            serde_json::from_value(json!({
                "id": "r1", "automationId": REACTION, "name": "朝のまとめ", "at": now_ms() - HOUR,
                "event": { "kind": "schedule", "at": now_ms() - HOUR }, "cwd": s.folder, "sessionId": old,
            }))
            .unwrap(),
        );
        store.save_runs();
        let (again, _sent) = s.make();
        again.load_managed().await;
        *s.term.listed_as.lock().unwrap() = old.into();
        let r = again.resume(old, None).await;
        assert!(r.ok, "{r:?}");
        assert_eq!(again.managed().get(old).unwrap().reaction_id.as_deref(), Some(REACTION));
        // One that no run started is a person's.
        *s.term.listed_as.lock().unwrap() = other.into();
        let r = again.resume(other, None).await;
        assert!(r.ok, "{r:?}");
        assert_eq!(again.managed().get(other).unwrap().reaction_id, None);
    });
}

#[test]
fn the_model_names_read_from_the_picker_are_kept_in_models_json_and_a_shorter_list_is_not_taken() {
    rt().block_on(async {
        let s = setup().await;
        s.d.state.lock().unwrap().models = None;
        let picker = |rows: &[&str]| {
            let mut l = vec!["", "   Select model"];
            l.extend(rows);
            l.push("   Enter to set as default · s to use this session only · Esc to cancel");
            l.join("\n")
        };
        let full = picker(&[
            " ❯ 1. Default (recommended) ✔  Sonnet 5.5 · Best for everyday tasks",
            "   2. Opus 5.5                 Most capable",
            "   3. Haiku 5.5                Fastest",
        ]);
        assert!(s.d.remember_models(&full).await);
        let saved: Value =
            serde_json::from_str(&std::fs::read_to_string(s.dir.join("models.json")).unwrap()).unwrap();
        assert_eq!(
            saved["options"],
            json!([{ "id": "default", "name": "Sonnet 5.5" }, { "id": "opus", "name": "Opus 5.5" }, { "id": "haiku", "name": "Haiku 5.5" }])
        );
        assert!(saved["at"].as_i64().is_some());
        // Part of the picker cut off.
        assert!(!s.d.remember_models(&picker(&["   2. Opus 5.5"])).await);
        assert!(!s.d.remember_models("no picker").await);
    });
}

#[test]
fn when_the_model_names_are_unknown_an_idle_sessions_picker_is_opened_and_closed_again() {
    rt().block_on(async {
        let s = setup().await;
        s.d.state.lock().unwrap().models = None;
        s.d.probe_models_when_stale(&HashSet::new()).await;
        // The fake does not open a picker: it was typed, nothing was read, and the next look waits a day.
        assert_eq!(s.term.entered(), ["/model"]);
        assert!(*s.d.asleep().next_models_probe.lock().unwrap() > now_ms() + HOUR);
        s.d.probe_models_when_stale(&HashSet::new()).await;
        assert_eq!(s.term.entered(), ["/model"]);
    });
}

// 4rtofl/Gasho.Daemon#637
#[test]
fn a_picker_that_could_not_be_read_is_told_by_the_name_of_the_session_on_stdout_and_by_its_id_in_the_files_of_the_log()
{
    rt().block_on(async {
        let tries = [
            (
                "Adatum との合併",
                Esc::Taken,
                "; trying again in a day",
                "; trying again in a day",
            ),
            ("Adatum の買収", Esc::Fails, " no terminal", " …"),
        ];
        for (name, esc, shown, kept) in tries {
            let s = setup().await;
            s.d.state.lock().unwrap().models = None;
            s.d.managed().get_mut(SID).unwrap().name = name.into();
            s.term.t().esc = esc;
            s.d.probe_models_when_stale(&HashSet::new()).await;
            crate::util::assert_logged(
                &format!("could not read the model names in {name}{shown}"),
                &format!("could not read the model names in … ({SID}){kept}"),
            );
        }
        assert_eq!(crate::util::kept_with("Adatum"), Vec::<String>::new());
    });
}

// ---- Claude's question and hibernation (hibernate.test.ts) ----

/// Claude's question (AskUserQuestion), left unanswered hours ago, as Claude Code writes it in the transcript.
fn ask_line(at: &str) -> String {
    json!({
        "type": "assistant", "uuid": "a2", "timestamp": at,
        "message": { "role": "assistant", "model": "claude-haiku-5-5", "content": [{
            "type": "tool_use", "id": "toolu_q", "name": "AskUserQuestion",
            "input": { "questions": [{ "question": "どちらの案で進めますか？", "header": "案", "options": [{ "label": "A 案" }, { "label": "B 案" }], "multiSelect": false }] }
        }] }
    })
    .to_string()
}

impl Setup {
    fn ask(&self) {
        use std::io::Write;
        let file = self.claude_dir.join("projects").join("p").join(format!("{SID}.jsonl"));
        let mut f = std::fs::OpenOptions::new().append(true).open(file).unwrap();
        writeln!(f, "{}", ask_line(&crate::util::iso_time(now_ms() - 4 * HOUR))).unwrap();
    }

    /// Answers Claude's question through the Gasho server's permission.answer, and gives back the result.
    async fn answer(&mut self, d: &Arc<Daemon>, decision: &str) -> Value {
        let m: HubToDaemon = serde_json::from_value(json!({
            "type": "permission.answer", "requestId": "r1", "sessionId": SID, "permissionId": "question:toolu_q",
            "decision": decision, "answers": [{ "picked": [1] }]
        }))
        .unwrap();
        d.on_hub_message(m);
        let end = std::time::Instant::now() + Duration::from_secs(10);
        while std::time::Instant::now() < end {
            while let Ok(m) = self.sent.try_recv() {
                let v: Value = serde_json::from_str(&m).unwrap();
                if v["type"] == "sessions" {
                    self.last = v["sessions"].as_array().unwrap().clone();
                }
                if v["type"] == "command.result" && v["requestId"] == "r1" {
                    return v["result"].clone();
                }
            }
            sleep(Duration::from_millis(20)).await;
        }
        panic!("no answer to permission.answer");
    }
}

#[test]
fn a_session_whose_question_has_no_answer_in_its_transcript_is_not_hibernated_even_when_its_state_and_screen_miss_it() {
    rt().block_on(async {
        let s = setup().await;
        s.ask();
        s.d.poll_tails().await;
        assert!(s.d.conversation_state(SID).await.unwrap().question);
        s.d.hibernate_idle().await;
        assert!(!signalled(&s.first.1));
        assert!(s.d.managed().get(SID).unwrap().hibernated.is_none());
    });
}

#[test]
fn the_question_a_session_was_hibernated_with_is_shown_and_its_answer_brings_the_session_back_and_is_typed() {
    rt().block_on(async {
        let mut s = setup().await;
        s.d.hibernate_idle().await;
        assert!(s.d.managed().get(SID).unwrap().hibernated.is_some());
        s.term.agents(json!([]));
        // Hibernated with the question open, and gasho-daemon restarted since.
        s.ask();
        let (again, sent) = s.make();
        again.load_managed().await;
        again.refresh_wait().await;
        s.sent = sent;
        let card = s.shown().unwrap()["permissionRequests"][0].clone();
        assert_eq!(card["id"], "question:toolu_q");
        assert_eq!(card["answerAsMessage"], true);

        let r = s.answer(&again, "allow").await;
        assert_eq!(r, json!({ "ok": true, "queued": true }));
        // Not answerable twice, and not forgotten over a restart before it is back.
        assert_eq!(s.shown().unwrap().get("permissionRequests"), None);
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(s.dir.join("managed.json")).unwrap()).unwrap();
        assert_eq!(saved[0]["hibernated"]["answeredQuestion"], "toolu_q");
        assert!(
            saved[0]["hibernated"]["inputs"][0]["text"]
                .as_str()
                .unwrap()
                .contains("「どちらの案で進めますか？」→ B 案")
        );

        let w = again.asleep().waking.lock().unwrap().get(SID).cloned();
        w.expect("the answer brings the session back").await;
        let term = s.term.clone();
        until("the answer was typed", || {
            term.entered().iter().any(|e| e.contains("→ B 案"))
        })
        .await;
        assert!(
            s.term
                .entered()
                .last()
                .unwrap()
                .contains("休止したため、再開してから送っています")
        );
        assert!(again.managed().get(SID).unwrap().hibernated.is_none());
    });
}

#[test]
fn declining_the_question_a_session_was_hibernated_with_only_stops_showing_it_and_does_not_wake_the_session() {
    rt().block_on(async {
        let mut s = setup().await;
        s.d.hibernate_idle().await;
        s.term.agents(json!([]));
        s.ask();
        s.d.poll_tails().await;
        s.d.emit_sessions();
        assert_eq!(s.shown().unwrap()["permissionRequests"][0]["id"], "question:toolu_q");
        let d = s.d.clone();
        let r = s.answer(&d, "deny").await;
        assert_eq!(r, json!({ "ok": true }));
        assert_eq!(s.shown().unwrap().get("permissionRequests"), None);
        assert!(!s.d.is_waking(SID));
        assert!(s.term.t().started.is_empty());
        assert_eq!(s.d.managed().pending(SID), 0);
    });
}

impl Setup {
    /// What the transcript.append sent since this was last asked (the sessions sent meanwhile are kept for `shown`).
    fn appended(&mut self) -> String {
        let mut out = String::new();
        while let Ok(m) = self.sent.try_recv() {
            let v: Value = serde_json::from_str(&m).unwrap();
            if v["type"] == "sessions" {
                self.last = v["sessions"].as_array().unwrap().clone();
            }
            if v["type"] == "transcript.append" && v["sessionId"] == SID {
                out.push_str(&v["entries"].to_string());
            }
        }
        out
    }

    /// The page of the session's conversation that transcript.get answers with.
    async fn page(&mut self) -> Value {
        let m: HubToDaemon = serde_json::from_value(json!({
            "type": "transcript.get", "requestId": "page", "sessionId": SID, "limit": 80
        }))
        .unwrap();
        self.d.on_hub_message(m);
        let end = std::time::Instant::now() + Duration::from_secs(10);
        while std::time::Instant::now() < end {
            while let Ok(m) = self.sent.try_recv() {
                let v: Value = serde_json::from_str(&m).unwrap();
                if v["type"] == "transcript.page" && v["requestId"] == "page" {
                    return v;
                }
            }
            sleep(Duration::from_millis(20)).await;
        }
        panic!("no transcript.page");
    }
}

// 4rtofl/Gasho.Epic#913
#[test]
fn a_hibernated_sessions_transcript_is_read_once_after_its_end_and_not_opened_again_until_it_comes_back() {
    rt().block_on(async {
        let mut s = setup().await;
        s.d.hibernate_idle().await;
        assert!(s.d.managed().get(SID).unwrap().hibernated.is_some());
        s.term.agents(json!([]));
        s.d.refresh_wait().await;
        // What its Claude Code wrote last before it ended is sent by the read after the end.
        append(&s.transcript(SID), &said("終わる前の行", now_ms() - 2 * HOUR));
        s.d.poll_tails().await;
        assert!(s.appended().contains("終わる前の行"));
        // From then on, neither the read every second nor another session's hook opens it.
        let opened = s.d.transcript_opened_for_tests(SID).await;
        append(&s.transcript(SID), &said("眠っている間の行", now_ms() - HOUR));
        for _ in 0..3 {
            s.d.poll_tails().await;
        }
        s.d.poll_tails_of(Some(&HashSet::from([
            "11111111-2222-3333-4444-666666666666".to_string()
        ])))
        .await;
        s.d.poll_tails_of(Some(&HashSet::from([SID.to_string()]))).await;
        assert_eq!(s.d.transcript_opened_for_tests(SID).await, opened);
        assert!(!s.appended().contains("眠っている間の行"));
        // Its conversation is read a page at a time as before.
        let page = s.page().await;
        assert_eq!(page["error"], Value::Null);
        assert!(page["entries"].to_string().contains("終わる前の行"));

        // Brought back, it is read on from where it was.
        assert!(input(&s.d, SID, "続きをお願いします").await.ok);
        waking(&s.d).await;
        assert!(s.d.managed().get(SID).unwrap().hibernated.is_none());
        append(&s.transcript(SID), &said("起こしたあとの行", now_ms()));
        s.d.poll_tails().await;
        let sent = s.appended();
        assert!(sent.contains("眠っている間の行"), "{sent}");
        assert!(sent.contains("起こしたあとの行"), "{sent}");
    });
}

// 4rtofl/Gasho.Epic#913
#[test]
fn a_hibernated_session_opened_outside_gasho_and_kept_for_its_inputs_has_its_transcript_read_on() {
    rt().block_on(async {
        let mut s = setup().await;
        s.d.hibernate_idle().await;
        s.term.agents(json!([]));
        s.term.t().fail_start = true;
        input(&s.d, SID, "預けた発言").await;
        waking(&s.d).await;
        s.term.t().fail_start = false;
        s.d.poll_tails().await;
        s.d.poll_tails().await;

        let (outside, c) = claude_process();
        s.term.agents(json!([row(outside, SID, &s.folder)]));
        s.d.refresh_wait().await;
        assert!(
            s.shown().unwrap()["resumeError"]
                .as_str()
                .unwrap()
                .contains("Gasho の外")
        );
        // That Claude Code writes the conversation: what it appends is sent.
        append(&s.transcript(SID), &said("外で書いた行", now_ms()));
        s.d.poll_tails().await;
        assert!(s.appended().contains("外で書いた行"));
        append(&s.transcript(SID), &said("外で書いた次の行", now_ms() + 1));
        s.d.poll_tails().await;
        assert!(s.appended().contains("外で書いた次の行"));
        let _ = c.lock().unwrap().kill();
        until("the outside Claude Code ended", || !is_alive(outside)).await;
    });
}

// ---- restarts, /clear and what keeps a session running (hibernate.test.ts) ----

const NEXT: &str = "33333333-2222-3333-4444-777777777777";

fn hibernated_now() -> Hibernated {
    Hibernated {
        at: Int(now_ms()),
        ..Hibernated::default()
    }
}

fn queued(id: &str, text: &str) -> QueuedInput {
    QueuedInput {
        id: Some(id.into()),
        text: text.into(),
        ..QueuedInput::default()
    }
}

/// A reply of Claude's at `at`, which records no effort level.
fn reply(uuid: &str, at: i64, folder: &str) -> String {
    json!({ "type": "assistant", "uuid": uuid, "timestamp": crate::util::iso_time(at), "cwd": folder, "message": { "role": "assistant", "model": "claude-haiku-5-5", "content": [{ "type": "text", "text": "はい" }] } }).to_string()
}

/// The person said `text` at `at`, as the transcript records it.
fn said(text: &str, at: i64) -> String {
    json!({ "type": "user", "uuid": format!("u{at}"), "timestamp": crate::util::iso_time(at), "message": { "role": "user", "content": text } }).to_string()
}

fn append(file: &Path, line: &str) {
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new().append(true).open(file).unwrap();
    writeln!(f, "{line}").unwrap();
}

fn pid_of(c: &Arc<Mutex<Child>>) -> i64 {
    i64::from(c.lock().unwrap().id())
}

fn hibernated(d: &Daemon, id: &str) -> Option<Hibernated> {
    d.managed().get(id).unwrap().hibernated.clone()
}

impl Setup {
    fn transcript(&self, id: &str) -> PathBuf {
        self.claude_dir.join("projects").join("p").join(format!("{id}.jsonl"))
    }

    /// The Claude Code started last.
    fn last(&self) -> Arc<Mutex<Child>> {
        self.term.t().procs.last().unwrap().clone()
    }

    fn saved(&self) -> Vec<ManagedSession> {
        crate::managed::read_saved(&self.dir.join("managed.json")).unwrap()
    }

    /// Claude scheduled work four hours ago, and /clear is about to give the session the id NEXT
    /// (scheduledThenCleared).
    fn scheduled_then_cleared(&self) -> i64 {
        let at = now_ms() - 4 * HOUR;
        self.d.managed().get_mut(SID).unwrap().launched_at = Int(at - HOUR / 2);
        append(
            &self.transcript(SID),
            &json!({ "type": "assistant", "uuid": "c1", "timestamp": crate::util::iso_time(at), "cwd": self.folder, "message": { "role": "assistant", "content": [{ "type": "tool_use", "id": "c1", "name": "CronCreate", "input": {} }] } }).to_string(),
        );
        std::fs::write(self.transcript(NEXT), format!("{}\n", reply("n1", at, &self.folder))).unwrap();
        at
    }

    /// A session has come back with the inputs kept for it, and gasho-daemon stops before typing them
    /// (backButNotTyped). Returns its transcript.
    async fn back_but_not_typed(&self, texts: &[&str]) -> PathBuf {
        self.d.hibernate_idle().await;
        self.term.agents(json!([]));
        for (i, text) in texts.iter().enumerate() {
            self.d.managed().enqueue(SID, queued(&format!("r{i}"), text));
        }
        self.d.save_managed().await;
        // This gasho-daemon types nothing from here on.
        self.d
            .launched
            .settle_until
            .lock()
            .unwrap()
            .insert(SID.into(), Instant::now() + Duration::from_secs(3600));
        self.d.wake(SID).await;
        assert_eq!(self.d.managed().pending(SID), texts.len());
        let name = self.term.t().started[0].name.clone();
        let pid = pid_of(&self.last());
        self.term.t().live.insert(name, pid);
        self.transcript(SID)
    }

    /// Typing the next kept input begins now: it is marked so (typingAt).
    fn typing_begins(&self) {
        let mut mg = self.d.managed();
        let mut item = mg.next(SID, false).unwrap();
        item.typing_at = Some(Int(now_ms()));
        mg.unshift(SID, item);
    }
}

// hibernate.test.ts:337
#[test]
fn a_session_stopped_from_gasho_and_left_alone_is_hibernated_once_the_stop_has_settled() {
    rt().block_on(async {
        let s = setup().await;
        let mut busy = row(s.first.0, SID, &s.folder);
        busy["status"] = json!("busy");
        s.term.agents(json!([busy]));
        s.d.refresh_wait().await;
        assert!(s.d.interrupt(SID).await.ok);
        assert!(s.d.launched.settle_until.lock().unwrap().contains_key(SID));
        s.term.agents(json!([row(s.first.0, SID, &s.folder)]));
        s.d.refresh_wait().await;

        s.d.hibernate_idle().await;
        assert!(!signalled(&s.first.1));
        assert_eq!(hibernated(&s.d, SID), None);

        let d = s.d.clone();
        until("the stop has settled", || {
            d.launched
                .settle_until
                .lock()
                .unwrap()
                .get(SID)
                .is_none_or(|u| Instant::now() > *u)
        })
        .await;
        s.d.hibernate_idle().await;
        until("Claude Code ended", || signalled(&s.first.1)).await;
        assert!(hibernated(&s.d, SID).is_some());
    });
}

// hibernate.test.ts:388
#[test]
fn the_effort_level_known_before_clear_is_the_one_a_session_comes_back_with() {
    rt().block_on(async {
        const NEW: &str = "22222222-2222-3333-4444-777777777777";
        let s = setup().await;
        assert_eq!(s.d.managed().get(SID).unwrap().effort(), Some("low"));
        s.d.save_managed().await;
        assert_eq!(s.saved()[0].effort(), Some("low"));

        // /clear: the same process goes on under a new id, with a transcript that records no effort level.
        std::fs::write(
            s.transcript(NEW),
            format!("{}\n", reply("b1", now_ms() - 5 * HOUR, &s.folder)),
        )
        .unwrap();
        let launched_at = s.d.managed().get(SID).unwrap().launched_at;
        s.d.managed().get_mut(SID).unwrap().launched_at = Int(now_ms());
        s.term.agents(json!([row(s.first.0, NEW, &s.folder)]));
        s.d.refresh_wait().await;
        s.d.managed()
            .get_mut(NEW)
            .expect("the session goes on under its new id")
            .launched_at = launched_at;
        assert_eq!(s.d.tracked_info(NEW).unwrap().effort, None);

        s.d.hibernate_idle().await;
        let h = hibernated(&s.d, NEW).expect("hibernated");
        assert_eq!(h.effort.as_deref(), Some("low"));
        let args = resume_args(
            NEW,
            &ResumeState {
                model: h.model,
                effort: h.effort,
                permission_mode: h.permission_mode,
            },
        );
        assert!(args.windows(2).any(|w| w == ["--effort", "low"]));
    });
}

#[test]
fn a_session_brought_back_after_clear_shows_the_effort_level_it_was_brought_back_with() {
    rt().block_on(async {
        const NEW: &str = "22222222-2222-3333-4444-777777777777";
        let s = setup().await;
        // /clear: the same process goes on under a new id, with a transcript that records no effort level.
        std::fs::write(
            s.transcript(NEW),
            format!("{}\n", reply("b1", now_ms() - 5 * HOUR, &s.folder)),
        )
        .unwrap();
        let launched_at = s.d.managed().get(SID).unwrap().launched_at;
        s.d.managed().get_mut(SID).unwrap().launched_at = Int(now_ms());
        s.term.agents(json!([row(s.first.0, NEW, &s.folder)]));
        s.d.refresh_wait().await;
        s.d.managed().get_mut(NEW).unwrap().launched_at = launched_at;
        s.d.hibernate_idle().await;
        assert_eq!(hibernated(&s.d, NEW).unwrap().effort.as_deref(), Some("low"));

        *s.term.listed_as.lock().unwrap() = NEW.into();
        s.term.agents(json!([]));
        s.d.refresh_wait().await;
        assert!(input(&s.d, NEW, "続きをお願いします").await.ok);
        let term = s.term.clone();
        until("the input was typed", || {
            term.entered().iter().any(|e| e == "続きをお願いします")
        })
        .await;
        assert!(s.term.t().started[0].args.windows(2).any(|w| w == ["--effort", "low"]));
        // Neither its transcript nor its screen says it: the one it was brought back with does.
        s.d.refresh_wait().await;
        let info = s.d.tracked_info(NEW).unwrap();
        assert_eq!(info.hibernation, None);
        assert_eq!(info.effort, Some(EffortLevel::Low));
    });
}

// hibernate.test.ts:421
#[test]
fn the_effort_level_shown_above_the_prompt_box_stays_once_it_is_gone_while_the_transcript_records_none_before_the_first_message()
 {
    rt().block_on(async {
        let s = setup().await;
        // Known already; the transcript, read anew by a restart, records none.
        s.d.managed().get_mut(SID).unwrap().set_effort("high");
        s.d.save_managed().await;
        std::fs::write(
            s.transcript(SID),
            format!("{}\n", reply("a1", now_ms() - 5 * HOUR, &s.folder)),
        )
        .unwrap();
        s.term.t().live.insert("t1".into(), s.first.0);
        let (again, _) = s.make();
        again.load_managed().await;
        again.refresh_wait().await;
        assert_eq!(again.tracked_info(SID).unwrap().effort, None);

        let rule = "─".repeat(50);
        s.term.t().screen = Some(
            [
                "● high · /effort",
                &rule,
                "❯ ",
                &rule,
                "  ⏵⏵ auto mode on (shift+tab to cycle)",
                "",
            ]
            .join("\n"),
        );
        again.read_managed_screens().await;
        assert_eq!(again.tracked_info(SID).unwrap().effort, Some(EffortLevel::High));
        // A /model picker opened and closed again takes the line away; the transcript is read again.
        s.term.t().screen = None;
        again.read_managed_screens().await;
        append(&s.transcript(SID), &said("続けて", now_ms() - 5 * HOUR));
        again.poll_tails().await;
        assert_eq!(again.tracked_info(SID).unwrap().effort, Some(EffortLevel::High));
    });
}

// hibernate.test.ts:465
#[test]
fn work_scheduled_before_clear_keeps_the_session_running_for_it_stays_in_the_process() {
    rt().block_on(async {
        let s = setup().await;
        let at = s.scheduled_then_cleared();
        s.d.poll_tails().await;
        assert_eq!(s.d.managed().get(SID).unwrap().scheduled_at(), Some(at));
        s.d.save_managed().await;
        assert_eq!(s.saved()[0].scheduled_at(), Some(at));

        s.term.agents(json!([row(s.first.0, NEXT, &s.folder)]));
        s.d.refresh_wait().await;
        assert_eq!(s.d.conversation_state(NEXT).await.unwrap().scheduled_at, None);
        s.d.hibernate_idle().await;
        assert!(!signalled(&s.first.1));
        assert_eq!(hibernated(&s.d, NEXT), None);
    });
}

// hibernate.test.ts:488
#[test]
fn work_scheduled_before_a_clear_that_gasho_daemon_did_not_see_keeps_the_session_running_too() {
    rt().block_on(async {
        let s = setup().await;
        let at = s.scheduled_then_cleared();
        s.d.save_managed().await;
        s.term.t().live.insert("t1".into(), s.first.0);
        s.term.agents(json!([row(s.first.0, NEXT, &s.folder)]));

        let (again, _) = s.make();
        again.load_managed().await;
        again.refresh_wait().await;
        assert_eq!(again.managed().get(NEXT).unwrap().scheduled_at(), Some(at));
        again.hibernate_idle().await;
        assert!(!signalled(&s.first.1));
        assert_eq!(hibernated(&again, NEXT), None);
    });
}

// hibernate.test.ts:509
#[test]
fn what_was_scheduled_is_forgotten_when_the_session_comes_back_for_its_process_has_ended() {
    rt().block_on(async {
        let s = setup().await;
        let at = now_ms() - 4 * HOUR;
        {
            let mut mg = s.d.managed();
            let m = mg.get_mut(SID).unwrap();
            m.set_scheduled_at(Some(at));
            m.hibernated = Some(hibernated_now());
        }
        s.term.agents(json!([]));
        s.d.wake(SID).await;
        assert_eq!(hibernated(&s.d, SID), None);
        assert_eq!(s.d.managed().get(SID).unwrap().scheduled_at(), None);

        // The old transcript still says so, about a process that is gone.
        s.d.remember(SID, None, Some(at)).await;
        assert_eq!(s.d.managed().get(SID).unwrap().scheduled_at(), None);
    });
}

// hibernate.test.ts:572
#[test]
fn a_session_whose_permission_mode_cannot_be_told_or_gone_back_to_keeps_running() {
    rt().block_on(async {
        let s = setup().await;
        for footer in ["  ⏵⏵ bypass permissions on (shift+tab to cycle)", "  ? for shortcuts"] {
            s.term.t().footer = footer.into();
            s.d.hibernate_idle().await;
            assert!(!signalled(&s.first.1));
            assert_eq!(hibernated(&s.d, SID), None);
        }
        // Shown again, it is.
        s.term.t().footer = "  ⏸ manual mode on · ? for shortcuts".into();
        s.d.hibernate_idle().await;
        assert_eq!(
            hibernated(&s.d, SID).unwrap().permission_mode.as_deref(),
            Some("manual")
        );
    });
}

// hibernate.test.ts:732
#[test]
fn an_input_being_typed_at_a_restart_is_compared_from_when_typing_began() {
    rt().block_on(async {
        let s = setup().await;
        let transcript = s.back_but_not_typed(&["続けて", "続けて"]).await;
        s.d.managed().next(SID, false).unwrap();
        s.d.managed().typed(SID);
        append(&transcript, &said("続けて", now_ms()));
        sleep(Duration::from_millis(5)).await;
        s.typing_begins();
        s.d.save_managed().await;

        let (again, _) = s.make();
        again.load_managed().await;
        again.refresh_wait().await;
        let term = s.term.clone();
        until("the input was typed", || term.entered().iter().any(|e| e == "続けて")).await;
    });
}

// hibernate.test.ts:753
#[test]
fn an_input_being_typed_at_a_restart_is_compared_whole() {
    rt().block_on(async {
        let s = setup().await;
        let transcript = s.back_but_not_typed(&["はい"]).await;
        s.typing_begins();
        s.d.save_managed().await;
        sleep(Duration::from_millis(5)).await;
        append(&transcript, &said("はい、この方針で進めてください", now_ms()));

        let (again, _) = s.make();
        again.load_managed().await;
        again.refresh_wait().await;
        let term = s.term.clone();
        until("the input was typed", || term.entered().iter().any(|e| e == "はい")).await;
    });
}

// hibernate.test.ts:801
#[test]
fn a_terminal_slow_to_answer_at_a_restart_does_not_start_a_second_claude_code() {
    rt().block_on(async {
        let s = setup().await;
        s.back_but_not_typed(&["預けた発言"]).await;
        s.term.t().live.clear();

        let (again, _) = s.make();
        again.load_managed().await;
        assert_eq!(hibernated(&again, SID), None);
        assert_eq!(again.managed().pending(SID), 1);
        again.wake_interrupted();
        again.refresh_wait().await;
        let term = s.term.clone();
        until("the input was typed", || {
            term.entered().iter().any(|e| e == "預けた発言")
        })
        .await;
        assert_eq!(s.term.t().started.len(), 1);
        assert!(!signalled(&s.last()));
        assert!(is_alive(pid_of(&s.last())));
    });
}

// hibernate.test.ts:822
#[test]
fn a_pid_that_another_process_has_taken_at_a_restart_counts_as_ended() {
    rt().block_on(async {
        let s = setup().await;
        s.back_but_not_typed(&["預けた発言"]).await;
        s.term.t().live.clear();
        s.term.agents(json!([]));

        let (again, _) = s.make();
        again.load_managed().await;
        assert!(hibernated(&again, SID).is_some());
        assert_eq!(again.managed().pending(SID), 1);
    });
}

// hibernate.test.ts:999
#[test]
fn the_terminal_a_session_comes_back_in_is_saved_before_it_starts() {
    rt().block_on(async {
        let s = setup().await;
        s.d.hibernate_idle().await;
        s.term.agents(json!([]));
        s.term.t().read_at_start = Some(s.dir.join("managed.json"));
        s.d.wake(SID).await;
        let read = s.term.t().read[0].clone();
        let saved: Value = serde_json::from_str(&read).unwrap();
        let name = s.term.t().started[0].name.clone();
        assert_eq!(saved[0]["hibernated"]["resumingIn"], json!(name));
        assert_eq!(hibernated(&s.d, SID), None);
    });
}

// hibernate.test.ts:1018
#[test]
fn a_restart_while_a_session_is_being_ended_one_that_goes_on_running_is_not_hibernated_and_nothing_starts_a_second() {
    rt().block_on(async {
        let s = setup().await;
        s.d.managed().get_mut(SID).unwrap().hibernated = Some(hibernated_now());
        s.d.managed().enqueue(SID, queued("r1", "止まらなかった発言"));
        s.d.save_managed().await;
        s.term.t().live.insert("t1".into(), s.first.0);

        let (again, _) = s.make();
        again.load_managed().await;
        again.wake_interrupted();
        assert_eq!(hibernated(&again, SID), None);
        again.refresh_wait().await;
        let term = s.term.clone();
        until("the input was typed", || {
            term.entered().iter().any(|e| e == "止まらなかった発言")
        })
        .await;
        assert!(s.term.t().started.is_empty());
        assert!(!signalled(&s.first.1));
    });
}

// hibernate.test.ts:1040
#[test]
fn a_restart_while_a_session_is_being_ended_with_its_terminal_slow_to_answer_it_goes_on_and_nothing_starts_a_second() {
    rt().block_on(async {
        let mut s = setup().await;
        s.d.managed().get_mut(SID).unwrap().hibernated = Some(hibernated_now());
        s.d.managed().enqueue(SID, queued("r1", "遅い端末への発言"));
        s.d.save_managed().await;
        s.term.t().live.clear();

        let (again, sent) = s.make();
        s.sent = sent;
        again.load_managed().await;
        again.wake_interrupted();
        assert_eq!(hibernated(&again, SID), None);
        again.refresh_wait().await;
        let term = s.term.clone();
        until("the input was typed", || {
            term.entered().iter().any(|e| e == "遅い端末への発言")
        })
        .await;
        assert!(s.term.t().started.is_empty());
        assert!(!signalled(&s.first.1));
        assert_eq!(s.shown().unwrap().get("hibernation"), None);
    });
}

// hibernate.test.ts:1063
#[test]
fn a_restart_while_a_session_is_being_ended_with_its_terminal_slow_to_answer_one_that_ends_in_time_stays_hibernated() {
    rt().block_on(async {
        let s = setup().await;
        s.d.managed().get_mut(SID).unwrap().hibernated = Some(hibernated_now());
        s.d.save_managed().await;
        s.term.t().live.clear();

        let (again, _) = s.make_waiting(Duration::from_secs(5));
        // It ends once it has been found still running and is given the time an end takes, not before.
        let ends = async {
            again.asleep().ending_waited.notified().await;
            assert!(is_alive(s.first.0));
            crate::managed::signal(s.first.0, libc::SIGTERM);
        };
        tokio::join!(again.load_managed(), ends);
        assert!(hibernated(&again, SID).is_some());
        assert_eq!(s.term.t().killed, ["t1"]);
        assert!(s.term.t().started.is_empty());
    });
}

// hibernate.test.ts:1082
#[test]
fn a_claude_code_not_listed_at_the_restart_is_still_found_before_a_second_is_started() {
    rt().block_on(async {
        let s = setup().await;
        s.d.managed().get_mut(SID).unwrap().hibernated = Some(hibernated_now());
        s.d.save_managed().await;
        s.term.agents(json!([]));

        let (again, _) = s.make();
        again.load_managed().await;
        assert!(hibernated(&again, SID).is_some());

        s.term.agents(json!([row(s.first.0, SID, &s.folder)]));
        assert!(input(&again, SID, "あとから届いた発言").await.ok);
        waking(&again).await;
        let term = s.term.clone();
        until("the input was typed", || {
            term.entered().iter().any(|e| e == "あとから届いた発言")
        })
        .await;
        assert_eq!(hibernated(&again, SID), None);
        assert!(s.term.t().started.is_empty());
        assert!(!signalled(&s.first.1));
    });
}

// hibernate.test.ts:1145
// hibernate.test.ts:1126
#[test]
fn a_restart_keeps_the_tokens_counted_per_day_and_when_each_fork_was_made() {
    rt().block_on(async {
        let s = setup().await;
        let today = crate::token_days::token_day_of(now_ms());
        std::fs::write(
            s.dir.join("token-days.json"),
            json!({ "removed-session": { today.clone(): 1234 } }).to_string(),
        )
        .unwrap();
        std::fs::write(
            s.dir.join("token-forks.json"),
            json!({ "removed-fork": now_ms() - HOUR }).to_string(),
        )
        .unwrap();
        let forked_at = now_ms() - 2 * HOUR;
        s.d.managed()
            .get_mut(SID)
            .unwrap()
            .rest
            .insert("forkedAt".into(), json!(forked_at));
        s.d.save_managed().await;

        let (again, _) = s.make();
        again.load_managed().await;
        let mut days = again.token_days_for_tests();
        let all: Vec<(String, i64)> = days.all(now_ms()).into_iter().map(|d| (d.0.0, d.0.1.0)).collect();
        assert_eq!(all, [(today, 1234)]);
        assert!(days.forked_at("removed-fork").is_some());
        assert_eq!(days.forked_at(SID), Some(forked_at));
    });
}

#[test]
fn a_restart_while_a_session_is_being_ended_one_that_has_ended_stays_hibernated_and_its_terminal_is_closed() {
    rt().block_on(async {
        let s = setup().await;
        s.d.managed().get_mut(SID).unwrap().hibernated = Some(hibernated_now());
        s.d.save_managed().await;
        s.term.t().live.insert("t1".into(), s.first.0);
        crate::managed::signal(s.first.0, libc::SIGTERM);
        until("Claude Code ended", || !is_alive(s.first.0)).await;
        s.term.agents(json!([]));

        let (again, _) = s.make();
        again.load_managed().await;
        assert_eq!(s.term.t().killed, ["t1"]);
        assert!(hibernated(&again, SID).is_some());
        assert!(s.term.t().started.is_empty());
    });
}

// hibernate.test.ts:1165
#[test]
fn a_restart_while_a_session_is_coming_back_takes_its_terminal_over_and_keeps_what_waits_for_it() {
    rt().block_on(async {
        let s = setup().await;
        let _ = s.first.1.lock().unwrap().kill();
        until("Claude Code ended", || !is_alive(s.first.0)).await;
        let (resumed, c) = claude_process();
        s.term.t().procs.push(c);
        s.term.agents(json!([row(resumed, SID, &s.folder)]));
        s.term.t().live.insert("t2".into(), resumed);
        s.d.managed().get_mut(SID).unwrap().hibernated = Some(Hibernated {
            resuming_in: Some("t2".into()),
            ..hibernated_now()
        });
        s.d.managed().enqueue(SID, queued("r1", "再開を待つ発言"));
        s.d.save_managed().await;

        let (again, _) = s.make();
        again.load_managed().await;
        // Listed before it is gone on with: it is Gasho's own, not a conversation opened outside.
        again.refresh_wait().await;
        assert!(again.managed().has(SID));
        assert_eq!(again.managed().pending(SID), 1);

        again.wake_interrupted();
        waking(&again).await;
        let term = s.term.clone();
        until("the input was typed", || {
            term.entered().iter().any(|e| e == "再開を待つ発言")
        })
        .await;
        assert!(s.term.t().started.is_empty());
        assert!(s.term.t().killed.is_empty());
        let (terminal, pid) = {
            let mg = again.managed();
            let m = mg.get(SID).unwrap();
            (m.terminal.clone(), m.pid.0)
        };
        assert_eq!((terminal.as_str(), pid), ("t2", resumed));
        assert_eq!(hibernated(&again, SID), None);
    });
}

// hibernate.test.ts:1222
#[test]
fn a_session_that_something_is_typing_into_is_not_hibernated() {
    rt().block_on(async {
        let s = setup().await;
        s.d.launched.flushing.lock().unwrap().insert("t1".into());
        s.d.hibernate_idle().await;
        assert!(!signalled(&s.first.1));
        assert_eq!(hibernated(&s.d, SID), None);
    });
}

// hibernate.test.ts:1256
#[test]
fn a_session_whose_hibernation_cannot_be_saved_goes_on_running_and_takes_what_is_sent_to_it() {
    rt().block_on(async {
        let mut s = setup().await;
        // The save waits until it is let go, and fails then: managed.json cannot be replaced.
        let held = s.d.launched.save_lock.lock().await;
        let file = s.dir.join("managed.json");
        let _ = std::fs::remove_file(&file);
        std::fs::create_dir(&file).unwrap();
        let d = s.d.clone();
        let going = tokio::spawn(async move { d.hibernate_idle().await });
        let d = s.d.clone();
        until("it began to hibernate", || {
            d.asleep().hibernating.lock().unwrap().contains_key(SID)
        })
        .await;

        // Sent while the save is under way: it must not start a second Claude Code.
        let sender = s.d.clone();
        let sending = tokio::spawn(async move {
            sender
                .input("r1", SID, "保存できなかったときの発言", Switches::default(), Vec::new())
                .await
        });
        until("the input waits", || d.managed().pending(SID) == 1).await;
        drop(held);
        assert!(sending.await.unwrap().ok);
        going.await.unwrap();
        waking(&s.d).await;
        std::fs::remove_dir(&file).unwrap();

        assert!(!signalled(&s.first.1));
        assert_eq!(hibernated(&s.d, SID), None);
        assert!(s.term.t().started.is_empty());
        s.d.refresh_wait().await;
        assert_eq!(s.shown().unwrap().get("hibernation"), None);
        let term = s.term.clone();
        until("the input was typed", || {
            term.entered().iter().any(|e| e == "保存できなかったときの発言")
        })
        .await;
    });
}

// hibernate.test.ts:530
#[test]
fn an_update_waits_for_the_inputs_about_to_be_typed_not_for_those_a_hibernated_session_keeps() {
    rt().block_on(async {
        let s = setup().await;
        s.d.managed().enqueue(SID, queued("r1", "預けた発言"));
        assert_eq!(s.d.inputs_to_type(), 1);
        // Hibernated, the session keeps it (saved with it): not lost with a restart.
        s.d.managed().get_mut(SID).unwrap().hibernated = Some(hibernated_now());
        assert_eq!(s.d.inputs_to_type(), 0);
        // Coming back, it is about to be typed.
        let back: BoxFuture<'static, CommandResult> = Box::pin(std::future::pending());
        s.d.asleep().waking.lock().unwrap().insert(SID.into(), back.shared());
        assert_eq!(s.d.inputs_to_type(), 1);
        s.d.asleep().waking.lock().unwrap().remove(SID);
        // Those waiting for Codex's threads count too.
        s.d.codex.wait_for_tests("thread-1", &s.folder, "一つ目");
        s.d.codex.wait_for_tests("thread-1", &s.folder, "二つ目");
        assert_eq!(s.d.inputs_to_type(), 2);
    });
}

/// The CLAUDE_CONFIG_DIR the `n`th Claude Code started was given, if any.
fn config_dir(s: &Setup, n: usize) -> Option<String> {
    s.term.t().started[n].env.get("CLAUDE_CONFIG_DIR").cloned()
}

#[test]
fn a_hibernated_session_wakes_with_the_account_it_was_started_with_though_the_default_changed() {
    rt().block_on(async {
        let s = setup().await;
        s.d.managed().get_mut(SID).unwrap().account = Some("home".into());
        s.d.hibernate_idle().await;
        s.term.agents(json!([]));
        s.d.refresh_wait().await;
        s.d.accounts
            .set_default(crate::accounts::Agent::Claude, ACCOUNT)
            .await
            .unwrap();
        assert!(s.d.wake_asked(SID).ok);
        waking(&s.d).await;
        assert!(s.d.managed().get(SID).unwrap().hibernated.is_none());
        assert_eq!(config_dir(&s, 0), None);
        assert_eq!(s.d.managed().get(SID).unwrap().account.as_deref(), Some("home"));
    });
}

#[test]
fn a_session_whose_account_was_logged_out_says_so_when_it_would_wake_and_wakes_with_another_picked() {
    rt().block_on(async {
        let mut s = setup().await;
        s.d.managed().get_mut(SID).unwrap().account = Some("99999999-aaaa-4bbb-8ccc-dddddddddddd".into());
        s.d.hibernate_idle().await;
        s.term.agents(json!([]));
        s.d.refresh_wait().await;
        assert!(s.d.wake_asked(SID).ok);
        waking(&s.d).await;
        let shown = s.shown().unwrap();
        assert!(shown["resumeError"].as_str().unwrap().contains("ログアウト"), "{shown}");
        assert!(s.term.t().started.is_empty());

        assert!(s.d.resume(SID, Some("nope")).await.error.is_some());
        assert!(s.d.resume(SID, Some(ACCOUNT)).await.ok);
        waking(&s.d).await;
        assert!(s.d.managed().get(SID).unwrap().hibernated.is_none());
        let dir = s.dir.join("accounts/claude").join(ACCOUNT);
        assert_eq!(config_dir(&s, 0).as_deref(), Some(&*dir.to_string_lossy()));
        assert_eq!(s.d.managed().get(SID).unwrap().account.as_deref(), Some(ACCOUNT));
    });
}

#[test]
fn a_fork_runs_with_its_sources_account_unless_another_is_picked() {
    rt().block_on(async {
        let s = setup().await;
        s.d.managed().get_mut(SID).unwrap().account = Some(ACCOUNT.into());
        *s.term.listed_as.lock().unwrap() = FORK.into();
        let r = s.d.fork(SID, None, None, None).await;
        assert!(r.ok, "{r:?}");
        let dir = s.dir.join("accounts/claude").join(ACCOUNT);
        assert_eq!(config_dir(&s, 0).as_deref(), Some(&*dir.to_string_lossy()));
        assert_eq!(s.d.managed().get(FORK).unwrap().account.as_deref(), Some(ACCOUNT));

        let other = "44444444-2222-3333-4444-777777777777";
        *s.term.listed_as.lock().unwrap() = other.into();
        let r = s.d.fork(SID, Some("ほかで"), None, Some("home")).await;
        assert!(r.ok, "{r:?}");
        assert_eq!(config_dir(&s, 1), None);
        assert_eq!(s.d.managed().get(other).unwrap().account.as_deref(), Some("home"));
    });
}

/// An API connection saved on the daemon (with a key made up for the tests): its id.
async fn api_account(d: &Arc<Daemon>) -> String {
    let conn = crate::accounts::ApiConn::checked("Local", "https://api.example.com", "qwen", None).unwrap();
    d.accounts.add_api(conn, "sk-gasho-test-not-real").await.unwrap()
}

/// The URL the `n`th Claude Code started was given, if any.
fn base_url(s: &Setup, n: usize) -> Option<String> {
    s.term.t().started[n].env.get("ANTHROPIC_BASE_URL").cloned()
}

#[test]
fn a_hibernated_session_of_an_api_connection_wakes_and_forks_with_it() {
    rt().block_on(async {
        let s = setup().await;
        let api = api_account(&s.d).await;
        s.d.managed().get_mut(SID).unwrap().account = Some(api.clone());
        s.d.hibernate_idle().await;
        s.term.agents(json!([]));
        s.d.refresh_wait().await;

        // What runs for it keeps to its API.
        assert_eq!(s.d.claude_account_of(SID).as_deref(), Some(api.as_str()));
        assert!(s.d.runs_on_api(SID));

        assert!(s.d.wake_asked(SID).ok);
        waking(&s.d).await;
        assert!(s.d.managed().get(SID).unwrap().hibernated.is_none());
        assert_eq!(base_url(&s, 0).as_deref(), Some("https://api.example.com"));
        assert_eq!(s.d.managed().get(SID).unwrap().account.as_deref(), Some(api.as_str()));

        // A fork runs with it too.
        *s.term.listed_as.lock().unwrap() = FORK.into();
        let r = s.d.fork(SID, None, None, None).await;
        assert!(r.ok, "{r:?}");
        assert_eq!(base_url(&s, 1).as_deref(), Some("https://api.example.com"));
        assert_eq!(s.d.managed().get(FORK).unwrap().account.as_deref(), Some(api.as_str()));
    });
}

#[test]
fn a_conversation_of_an_api_connection_is_opened_again_with_it_after_its_session_was_removed() {
    rt().block_on(async {
        let s = setup().await;
        let api = api_account(&s.d).await;
        let old = "55555555-2222-3333-4444-777777777777";
        let project = s
            .claude_dir
            .join("projects")
            .join(crate::history::project_dir_name(&s.folder));
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(
            project.join(format!("{old}.jsonl")),
            format!(
                "{}\n",
                json!({ "type": "user", "cwd": s.folder, "message": { "role": "user", "content": "前の作業" } })
            ),
        )
        .unwrap();
        *s.term.listed_as.lock().unwrap() = old.into();
        let r = s.d.resume(old, Some(&api)).await;
        assert!(r.ok, "{r:?}");
        s.term.agents(json!([]));
        assert!(s.d.remove(old).await.ok);
        s.d.refresh_wait().await;
        assert!(s.d.managed().get(old).is_none());

        // Opened again without an account asked for: with it, never with the default in its place.
        let r = s.d.resume(old, None).await;
        assert!(r.ok, "{r:?}");
        assert_eq!(base_url(&s, 1).as_deref(), Some("https://api.example.com"));

        // Once it ran with another account, that is its last; and one no longer saved is none.
        s.d.accounts.note_conversations(vec![(old.into(), Some("home".into()))]);
        assert_eq!(s.d.accounts.api_of_conversation(old), None);
        s.d.accounts.note_conversations(vec![(old.into(), Some(api.clone()))]);
        assert_eq!(s.d.accounts.api_of_conversation(old), Some(api.clone()));
        s.d.accounts.remove_api(&api).await.unwrap();
        assert_eq!(s.d.accounts.api_of_conversation(old), None);
    });
}

// ---- going on with another account (session.switchAccount, 4rtofl/Gasho.Daemon#301) ----

/// The fake `claude` answering `auth status` too: logged in, unless the account's folder
/// holds a file `logged-out`.
fn switching(s: &Setup) {
    let agents = s.dir.join("agents.json");
    crate::util::write_program(
        Path::new(&s.claude),
        &format!(
            "#!/bin/sh\nif [ \"$1\" = auth ]; then\n  if [ -e \"$CLAUDE_CONFIG_DIR/logged-out\" ]; then echo '{{\"loggedIn\":false}}'; exit 1; fi\n  echo '{{\"loggedIn\":true}}'; exit 0\nfi\ncat '{}'\n",
            agents.display()
        ),
    );
}

fn account_of(s: &Setup) -> Option<String> {
    s.d.managed().get(SID).unwrap().account.clone()
}

/// The folder of the account ACCOUNT, as the CLAUDE_CONFIG_DIR of its Claude Codes.
fn account_dir(s: &Setup) -> String {
    s.dir
        .join("accounts/claude")
        .join(ACCOUNT)
        .to_string_lossy()
        .into_owned()
}

/// What the last capabilities sent say, if any were sent since.
fn capabilities(s: &mut Setup) -> Option<Value> {
    let mut last = None;
    while let Ok(m) = s.sent.try_recv() {
        let v: Value = serde_json::from_str(&m).unwrap();
        if v["type"] == "capabilities" {
            last = Some(v);
        }
    }
    last
}

#[test]
fn an_idle_session_goes_on_with_another_account_as_the_same_conversation_and_keeps_it_once_hibernated_and_forked() {
    rt().block_on(async {
        let s = setup().await;
        switching(&s);
        let r = s.d.switch_account(SID, ACCOUNT).await;
        assert!(r.ok, "{r:?}");
        assert_eq!(r.session_id.as_deref(), Some(SID));
        // Its Claude Code ended, and the same conversation came back with the account, as the same session.
        assert!(signalled(&s.first.1));
        assert_eq!(s.term.t().started[0].args[1..3], ["--resume", SID]);
        assert!(
            s.term.t().started[0]
                .args
                .windows(2)
                .any(|w| w == ["--permission-mode", "auto"])
        );
        assert_eq!(config_dir(&s, 0), Some(account_dir(&s)));
        assert!(s.d.managed().get(SID).unwrap().hibernated.is_none());
        assert_eq!(account_of(&s).as_deref(), Some(ACCOUNT));
        assert_eq!(s.saved()[0].account.as_deref(), Some(ACCOUNT));

        // Hibernated and woken again, it goes on with it; so does a fork.
        s.d.hibernate(SID, "auto").await;
        assert!(s.d.wake_asked(SID).ok);
        waking(&s.d).await;
        assert!(s.d.managed().get(SID).unwrap().hibernated.is_none());
        assert_eq!(config_dir(&s, 1), Some(account_dir(&s)));
        *s.term.listed_as.lock().unwrap() = FORK.into();
        let r = s.d.fork(SID, None, None, None).await;
        assert!(r.ok, "{r:?}");
        assert_eq!(config_dir(&s, 2), Some(account_dir(&s)));
        assert_eq!(s.d.managed().get(FORK).unwrap().account.as_deref(), Some(ACCOUNT));
    });
}

// The staging stage's sessions are the mock's (4rtofl/Gasho.Epic#995): what it draws under the box lets them switch.
#[test]
fn a_mock_claude_codes_session_is_switched_and_comes_back_in_the_mode_it_started_in() {
    for (flag, mode) in [
        (None, "manual"),
        (Some("auto"), "auto"),
        (Some("acceptEdits"), "acceptEdits"),
        (Some("plan"), "plan"),
    ] {
        rt().block_on(async {
            let s = setup().await;
            switching(&s);
            s.term.t().footer = crate::mock_agents::claude::footer_for_tests(flag);
            let r = s.d.switch_account(SID, ACCOUNT).await;
            assert!(r.ok, "{flag:?}: {r:?}");
            assert!(
                s.term.t().started[0]
                    .args
                    .windows(2)
                    .any(|w| w == ["--permission-mode", mode]),
                "{flag:?}"
            );
            assert_eq!(account_of(&s).as_deref(), Some(ACCOUNT));
        });
    }
}

#[test]
fn a_hibernated_session_takes_the_account_without_waking_and_wakes_with_it() {
    rt().block_on(async {
        let s = setup().await;
        switching(&s);
        s.d.hibernate_idle().await;
        s.term.agents(json!([]));
        s.d.refresh_wait().await;
        let r = s.d.switch_account(SID, ACCOUNT).await;
        assert!(r.ok, "{r:?}");
        assert!(s.term.t().started.is_empty());
        assert!(s.d.managed().get(SID).unwrap().hibernated.is_some());
        assert_eq!(account_of(&s).as_deref(), Some(ACCOUNT));
        // Opened again (session.resume of the hibernated session), it wakes with it.
        assert!(s.d.resume(SID, None).await.ok);
        waking(&s.d).await;
        assert_eq!(config_dir(&s, 0), Some(account_dir(&s)));
    });
}

#[test]
fn a_switch_is_refused_while_a_turn_runs_or_an_input_waits_and_the_session_runs_on_as_it_was() {
    rt().block_on(async {
        let s = setup().await;
        switching(&s);
        s.d.state.lock().unwrap().tracked.get_mut(SID).unwrap().status = SessionStatus::Busy;
        let r = s.d.switch_account(SID, ACCOUNT).await;
        assert_eq!(r.error.as_deref(), Some(crate::hibernate::SWITCH_IN_TURN));
        s.d.state.lock().unwrap().tracked.get_mut(SID).unwrap().status = SessionStatus::Idle;
        s.d.managed().enqueue(
            SID,
            QueuedInput {
                text: "待っている".into(),
                ..QueuedInput::default()
            },
        );
        let r = s.d.switch_account(SID, ACCOUNT).await;
        assert_eq!(r.error.as_deref(), Some(crate::hibernate::SWITCH_INPUT_WAITS));
        assert!(!signalled(&s.first.1));
        assert!(s.term.t().started.is_empty());
        assert!(s.d.managed().get(SID).unwrap().hibernated.is_none());
        assert_eq!(account_of(&s), None);
    });
}

#[test]
fn an_account_not_saved_or_not_logged_in_is_refused_and_the_session_runs_on_with_its_own() {
    rt().block_on(async {
        let s = setup().await;
        switching(&s);
        let r = s.d.switch_account(SID, "99999999-aaaa-4bbb-8ccc-dddddddddddd").await;
        assert!(!r.ok && r.error.is_some(), "{r:?}");
        std::fs::write(s.dir.join("accounts/claude").join(ACCOUNT).join("logged-out"), "").unwrap();
        let r = s.d.switch_account(SID, ACCOUNT).await;
        assert_eq!(r.error.as_deref(), Some(switch::NOT_LOGGED_IN));
        // Nor to the account it runs with.
        let r = s.d.switch_account(SID, "home").await;
        assert_eq!(r.error.as_deref(), Some(switch::SAME_ACCOUNT));
        assert!(!signalled(&s.first.1));
        assert!(s.term.t().started.is_empty());
        assert_eq!(account_of(&s), None);
    });
}

#[test]
fn a_session_may_go_to_an_api_connection_but_never_leaves_one() {
    rt().block_on(async {
        let s = setup().await;
        switching(&s);
        let api = api_account(&s.d).await;
        let r = s.d.switch_account(SID, &api).await;
        assert!(r.ok, "{r:?}");
        assert_eq!(base_url(&s, 0).as_deref(), Some("https://api.example.com"));
        assert_eq!(account_of(&s).as_deref(), Some(api.as_str()));
        for other in ["home", ACCOUNT] {
            let r = s.d.switch_account(SID, other).await;
            assert_eq!(r.error.as_deref(), Some(switch::API_STAYS), "{other}");
        }
        assert_eq!(s.term.t().started.len(), 1);
        assert_eq!(account_of(&s).as_deref(), Some(api.as_str()));
    });
}

#[test]
fn a_session_that_cannot_come_back_with_the_account_comes_back_with_its_own_and_says_why() {
    rt().block_on(async {
        let s = setup().await;
        switching(&s);
        s.term.t().fail_once = true;
        let r = s.d.switch_account(SID, ACCOUNT).await;
        let said = r.error.unwrap_or_default();
        assert!(said.starts_with(switch::NOT_SWITCHED), "{said}");
        assert!(said.contains("端末を用意できませんでした"), "{said}");
        // Back with "home", which it ran with.
        assert_eq!(config_dir(&s, 0), None);
        assert!(s.d.managed().get(SID).unwrap().hibernated.is_none());
        assert_eq!(account_of(&s), None);
        assert_eq!(s.saved()[0].account, None);
    });
}

#[test]
fn a_switch_is_told_always_and_answered_only_for_gashos_sessions() {
    rt().block_on(async {
        let mut s = setup().await;
        // With no Beta feature to enable (4rtofl/Gasho.Daemon#343).
        switching(&s);
        s.d.emit_capabilities();
        assert_eq!(capabilities(&mut s).unwrap()["canSwitchAccount"], true);
        let r =
            s.d.switch_account("55555555-2222-3333-4444-777777777777", ACCOUNT)
                .await;
        assert_eq!(r.error.as_deref(), Some(switch::NOT_GASHOS));
        assert!(!signalled(&s.first.1));
    });
}

// ---- an account logged out while a session has it (4rtofl/Gasho.Epic#2155) ----

/// An account no longer saved, which a session may still have.
const GONE: &str = "99999999-aaaa-4bbb-8ccc-dddddddddddd";

/// The account ACCOUNT is logged out, as account.logout with `force` does while a session has it.
async fn logged_out(s: &Setup) {
    s.d.accounts
        .logout(crate::accounts::Agent::Claude, ACCOUNT)
        .await
        .unwrap();
    assert!(!s.d.accounts.has(crate::accounts::Agent::Claude, ACCOUNT));
    assert_eq!(s.d.accounts.default_id(crate::accounts::Agent::Claude), "home");
}

#[test]
fn a_hibernated_session_whose_account_was_logged_out_goes_to_the_default_account_and_goes_on_with_it() {
    rt().block_on(async {
        let mut s = setup().await;
        switching(&s);
        s.d.managed().get_mut(SID).unwrap().account = Some(ACCOUNT.into());
        s.d.hibernate_idle().await;
        s.term.agents(json!([]));
        s.d.refresh_wait().await;
        logged_out(&s).await;
        // An input would wake it, and it says why it does not.
        assert!(input(&s.d, SID, "続きをお願いします").await.ok);
        waking(&s.d).await;
        let shown = s.shown().unwrap();
        assert!(shown["resumeError"].as_str().unwrap().contains("ログアウト"), "{shown}");
        // It still tells the account that is gone: the screen lets the default one be picked by that.
        assert_eq!(shown["account"], ACCOUNT);

        let r = s.d.switch_account(SID, "home").await;
        assert!(r.ok, "{r:?}");
        assert_eq!(r.session_id.as_deref(), Some(SID));
        assert!(s.term.t().started.is_empty());
        assert_eq!(account_of(&s).as_deref(), Some("home"));
        assert_eq!(s.saved()[0].account.as_deref(), Some("home"));
        assert_eq!(s.shown().unwrap()["account"], "home");

        // Resumed, the same conversation goes on with it as the same session, and takes the input.
        assert!(s.d.resume(SID, None).await.ok);
        waking(&s.d).await;
        assert!(s.d.managed().get(SID).unwrap().hibernated.is_none());
        assert_eq!(s.term.t().started[0].args[1..3], ["--resume", SID]);
        assert_eq!(config_dir(&s, 0), None);
        let term = s.term.clone();
        until("the input was typed", || {
            term.entered().iter().any(|e| e == "続きをお願いします")
        })
        .await;
    });
}

#[test]
fn a_hibernated_session_whose_account_is_gone_goes_on_with_one_that_is_not_the_default() {
    rt().block_on(async {
        let s = setup().await;
        switching(&s);
        s.d.managed().get_mut(SID).unwrap().account = Some(GONE.into());
        s.d.hibernate_idle().await;
        s.term.agents(json!([]));
        s.d.refresh_wait().await;
        let r = s.d.switch_account(SID, ACCOUNT).await;
        assert!(r.ok, "{r:?}");
        assert_eq!(account_of(&s).as_deref(), Some(ACCOUNT));
        assert!(s.d.resume(SID, None).await.ok);
        waking(&s.d).await;
        assert!(s.d.managed().get(SID).unwrap().hibernated.is_none());
        assert_eq!(s.term.t().started[0].args[1..3], ["--resume", SID]);
        assert_eq!(config_dir(&s, 0), Some(account_dir(&s)));
    });
}

#[test]
fn a_running_session_whose_account_was_logged_out_goes_on_with_the_default_account() {
    rt().block_on(async {
        let mut s = setup().await;
        switching(&s);
        s.d.managed().get_mut(SID).unwrap().account = Some(ACCOUNT.into());
        logged_out(&s).await;
        s.d.refresh_wait().await;
        assert_eq!(s.shown().unwrap()["account"], ACCOUNT);
        let r = s.d.switch_account(SID, "home").await;
        assert!(r.ok, "{r:?}");
        assert_eq!(r.session_id.as_deref(), Some(SID));
        assert!(signalled(&s.first.1));
        assert!(s.d.managed().get(SID).unwrap().hibernated.is_none());
        assert_eq!(s.term.t().started[0].args[1..3], ["--resume", SID]);
        assert_eq!(config_dir(&s, 0), None);
        assert_eq!(account_of(&s).as_deref(), Some("home"));
        assert_eq!(s.saved()[0].account.as_deref(), Some("home"));
    });
}

#[test]
fn a_running_session_whose_account_is_gone_stays_hibernated_and_says_why_when_the_one_picked_cannot_start() {
    rt().block_on(async {
        let mut s = setup().await;
        switching(&s);
        s.d.managed().get_mut(SID).unwrap().account = Some(ACCOUNT.into());
        logged_out(&s).await;
        s.term.t().fail_once = true;
        let r = s.d.switch_account(SID, "home").await;
        assert!(!r.ok, "{r:?}");
        let said = r.error.unwrap_or_default();
        assert!(said.contains("端末を用意できませんでした"), "{said}");
        assert!(said.contains("元のアカウントはログアウトされている"), "{said}");
        assert!(s.term.t().started.is_empty());
        assert!(s.d.managed().get(SID).unwrap().hibernated.is_some());
        assert_eq!(account_of(&s).as_deref(), Some(ACCOUNT));
        // The session shows why the one picked did not start.
        let shown = s.shown().unwrap();
        assert_eq!(shown["hibernation"], "hibernated");
        assert!(
            shown["resumeError"]
                .as_str()
                .unwrap()
                .contains("端末を用意できませんでした"),
            "{shown}"
        );

        // It can be picked again.
        let r = s.d.switch_account(SID, "home").await;
        assert!(r.ok, "{r:?}");
        assert!(s.d.resume(SID, None).await.ok);
        waking(&s.d).await;
        assert!(s.d.managed().get(SID).unwrap().hibernated.is_none());
        assert_eq!(config_dir(&s, 0), None);
    });
}

#[test]
fn a_switch_to_the_account_a_session_runs_with_is_refused_running_or_hibernated() {
    // The session's own account, the default, and the one asked for. Without its own, it runs with the default.
    for (own, default, asked) in [
        (Some(ACCOUNT), "home", ACCOUNT),
        (Some("home"), "home", "home"),
        (None, "home", "home"),
        (None, ACCOUNT, ACCOUNT),
    ] {
        rt().block_on(async {
            let s = setup().await;
            switching(&s);
            s.d.managed().get_mut(SID).unwrap().account = own.map(String::from);
            if default != "home" {
                s.d.accounts
                    .set_default(crate::accounts::Agent::Claude, default)
                    .await
                    .unwrap();
            }
            let r = s.d.switch_account(SID, asked).await;
            assert_eq!(r.error.as_deref(), Some(switch::SAME_ACCOUNT), "{own:?} {default}");
            assert!(!signalled(&s.first.1));
            s.d.hibernate(SID, "auto").await;
            let r = s.d.switch_account(SID, asked).await;
            assert_eq!(r.error.as_deref(), Some(switch::SAME_ACCOUNT), "{own:?} {default}");
            assert_eq!(account_of(&s).as_deref(), own);
        });
    }
}

#[test]
fn a_session_of_an_api_connection_never_leaves_it_though_the_connection_was_removed() {
    rt().block_on(async {
        let s = setup().await;
        switching(&s);
        let api = api_account(&s.d).await;
        let r = s.d.switch_account(SID, &api).await;
        assert!(r.ok, "{r:?}");
        s.d.accounts.remove_api(&api).await.unwrap();
        for other in ["home", ACCOUNT] {
            let r = s.d.switch_account(SID, other).await;
            assert_eq!(r.error.as_deref(), Some(switch::API_STAYS), "running, {other}");
        }
        // Saving the sessions does not forget it; nor does a restart.
        s.d.hibernate(SID, "auto").await;
        s.term.agents(json!([]));
        for other in ["home", ACCOUNT] {
            let r = s.d.switch_account(SID, other).await;
            assert_eq!(r.error.as_deref(), Some(switch::API_STAYS), "hibernated, {other}");
        }
        let (d, _sent) = s.make();
        d.load_managed().await;
        d.save_managed().await;
        for other in ["home", ACCOUNT] {
            let r = d.switch_account(SID, other).await;
            assert_eq!(r.error.as_deref(), Some(switch::API_STAYS), "restarted, {other}");
        }
        assert_eq!(s.term.t().started.len(), 1);
        assert_eq!(d.managed().get(SID).unwrap().account.as_deref(), Some(api.as_str()));
    });
}

/// The autoMemoryDirectory the `n`th Claude Code started was given, if any.
fn memory_dir(s: &Setup, n: usize) -> Option<String> {
    let args = s.term.t().started[n].args.clone();
    let at = args.iter().position(|a| a == "--settings").unwrap();
    let settings: Value = serde_json::from_str(&args[at + 1]).unwrap();
    settings["autoMemoryDirectory"].as_str().map(String::from)
}

// 4rtofl/Gasho.Epic#1744
#[test]
fn a_session_of_another_account_is_told_the_same_memory_folder_when_it_wakes_and_when_it_is_forked() {
    rt().block_on(async {
        let s = setup().await;
        let name: String = s
            .folder
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        let want = s.claude_dir.join("projects").join(name).join("memory");
        let want = Some(want.to_string_lossy().into_owned());
        s.d.managed().get_mut(SID).unwrap().account = Some(ACCOUNT.into());
        s.d.hibernate_idle().await;
        s.term.agents(json!([]));
        s.d.refresh_wait().await;
        assert!(s.d.wake_asked(SID).ok);
        waking(&s.d).await;
        assert!(s.term.t().started[0].args.iter().any(|a| a == "--resume"));
        assert_eq!(memory_dir(&s, 0), want);

        *s.term.listed_as.lock().unwrap() = FORK.into();
        let r = s.d.fork(SID, None, None, None).await;
        assert!(r.ok, "{r:?}");
        assert_eq!(memory_dir(&s, 1), want);
        // One of "home" is told none.
        *s.term.listed_as.lock().unwrap() = "44444444-2222-3333-4444-777777777777".into();
        let r = s.d.fork(SID, Some("ほかで"), None, Some("home")).await;
        assert!(r.ok, "{r:?}");
        assert_eq!(memory_dir(&s, 2), None);
    });
}

// ---- a worktree a session is starting in (worktrees.remove-unused, 4rtofl/Gasho.Daemon#475) ----

const STARTING: &str = "起動している途中";

async fn in_use(s: &Setup) -> Option<String> {
    s.d.worktree_in_use(Path::new(&s.folder), Duration::ZERO).await
}

/// Whether the folder was told to have a session starting in it before `running` said no: told so once, it is told so
/// all the while.
async fn told_as_starting(s: &Setup, running: impl Fn() -> bool) -> bool {
    let mut told = false;
    while running() {
        let why = in_use(s).await;
        if !running() {
            break;
        }
        let starting = why.as_ref().is_some_and(|w| w.contains(STARTING));
        assert!(starting || !told, "{why:?}");
        told |= starting;
        sleep(Duration::from_millis(1)).await;
    }
    told
}

#[test]
fn the_folder_of_a_fork_is_told_to_have_a_session_starting_until_it_is_listed_or_given_up() {
    rt().block_on(async {
        let s = setup().await;
        assert_eq!(in_use(&s).await, None);
        // Listed under the source's id only: the copy waits for its own.
        let d = s.d.clone();
        let forking = tokio::spawn(async move { d.fork(SID, None, None, None).await });
        until("the copy to start", || s.term.t().started.len() == 1).await;
        let why = in_use(&s).await.unwrap();
        assert!(why.contains(STARTING), "{why}");
        forking.abort();
        assert!(forking.await.is_err());
        assert!(in_use(&s).await.is_none_or(|w| !w.contains(STARTING)));
        s.term.t().fail_start = true;
        assert!(!s.d.fork(SID, None, None, None).await.ok);
        assert!(in_use(&s).await.is_none_or(|w| !w.contains(STARTING)));
    });
}

#[test]
fn the_folder_of_a_conversation_opened_again_is_told_to_have_a_session_starting() {
    rt().block_on(async {
        let s = setup().await;
        let old = "55555555-2222-3333-4444-777777777777";
        conversation(&s, old, "前の作業");
        *s.term.listed_as.lock().unwrap() = old.into();
        let d = s.d.clone();
        let opening = tokio::spawn(async move { d.resume(old, None).await });
        assert!(told_as_starting(&s, || !opening.is_finished()).await);
        let r = opening.await.unwrap();
        assert!(r.ok, "{r:?}");
        assert!(in_use(&s).await.is_none_or(|w| !w.contains(STARTING)));
    });
}

#[test]
fn the_folder_of_a_session_is_told_to_have_one_starting_while_it_goes_to_another_account_or_wakes() {
    rt().block_on(async {
        let s = setup().await;
        switching(&s);
        let d = s.d.clone();
        let going = tokio::spawn(async move { d.switch_account(SID, ACCOUNT).await });
        assert!(told_as_starting(&s, || !going.is_finished()).await);
        let r = going.await.unwrap();
        assert!(r.ok, "{r:?}");
        assert_eq!(in_use(&s).await, None);

        s.d.hibernate(SID, "auto").await;
        s.term.agents(json!([]));
        s.d.refresh_wait().await;
        // Hibernated, it does not use its folder.
        assert_eq!(in_use(&s).await, None);
        assert!(s.d.wake_asked(SID).ok);
        assert!(told_as_starting(&s, || s.d.is_waking(SID)).await);
        assert!(s.d.managed().get(SID).unwrap().hibernated.is_none());
        assert_eq!(in_use(&s).await, None);
    });
}

// ---- the orchestration tools switched with an input (4rtofl/Gasho.Daemon#585) ----

/// The session of `s` runs on under a daemon that knows the program of Gasho's MCP server.
async fn with_mcp(s: &mut Setup) {
    let m = s.d.managed().get(SID).cloned().unwrap();
    s.d.managed().remove(SID);
    let mcp = Some(PathBuf::from("/opt/gasho/current/gasho-daemon"));
    (s.d, s.sent) = make(&s.dir, &s.claude_dir, &s.claude, &s.term, END_WAIT, mcp);
    s.d.managed().add(m);
    s.d.refresh_wait().await;
}

fn orchestration(on: bool) -> Switches {
    Switches {
        orchestration: Some(on),
        ..Switches::default()
    }
}

/// Sends `text` with `switches`, and waits until it is typed.
async fn typed(s: &Setup, text: &str, switches: Switches) -> CommandResult {
    let r = s.d.input("r1", SID, text, switches, Vec::new()).await;
    until("the input was typed", || s.term.entered().iter().any(|e| e == text)).await;
    until("nothing is typed", || s.d.launched.flushing.lock().unwrap().is_empty()).await;
    r
}

/// What Claude is told with a message now.
fn told(d: &Arc<Daemon>) -> Option<String> {
    let told = d.told_with_prompt(&json!({ "hook_event_name": "UserPromptSubmit", "session_id": SID }))?;
    Some(told["hookSpecificOutput"]["additionalContext"].as_str()?.to_string())
}

/// Whether the `n`th Claude Code started has the orchestration tools.
fn has_tools(s: &Setup, n: usize) -> bool {
    let t = s.term.t();
    let config = t.started[n].args.iter().find_map(|a| a.strip_prefix("--mcp-config="));
    config.unwrap().contains(r#""visuals,steps,orchestration""#)
}

#[test]
fn a_session_started_without_the_orchestration_tools_comes_back_with_them_before_the_message_that_asks() {
    rt().block_on(async {
        let mut s = setup().await;
        with_mcp(&mut s).await;
        let both = Switches {
            simplify: Some(true),
            ..orchestration(true)
        };
        went(&typed(&s, "任せて", both).await);
        // The same conversation, in the mode it was in.
        assert!(signalled(&s.first.1));
        let args = s.term.t().started[0].args.clone();
        assert_eq!(args[1..3], ["--resume", SID]);
        assert!(args.windows(2).any(|w| w == ["--permission-mode", "auto"]));
        assert!(has_tools(&s, 0));
        assert_eq!(s.term.entered(), ["任せて"]);
        assert!(s.d.managed().get(SID).unwrap().hibernated.is_none());
        assert_eq!(s.shown().unwrap()["orchestration"], true);
        // A conversation gone on with keeps the instructions of its start: the rule goes with the message, once.
        let first = told(&s.d).unwrap();
        assert!(first.contains(RULE_TEXT) && first.contains(crate::g2::simplify::TOLD));
        assert_eq!(told(&s.d).as_deref(), Some(crate::g2::simplify::TOLD));

        went(&typed(&s, "続けて", orchestration(true)).await);
        assert_eq!(s.term.t().started.len(), 1);
        assert_eq!(told(&s.d).as_deref(), Some(crate::g2::simplify::TOLD));
        let saved = s.saved().remove(0);
        assert!(saved.orchestration && saved.switched == Switched::default());
    });
}

// Claude Code has no conversation to go on with before the first message.
#[test]
fn a_session_nothing_was_said_in_is_started_again_under_its_id_with_the_orchestration_tools_and_the_rule() {
    rt().block_on(async {
        let mut s = setup().await;
        std::fs::remove_file(s.claude_dir.join("projects/p").join(format!("{SID}.jsonl"))).unwrap();
        with_mcp(&mut s).await;
        went(&typed(&s, "任せて", orchestration(true)).await);
        let args = s.term.t().started[0].args.clone();
        assert_eq!(args[1..3], ["--session-id", SID]);
        assert!(has_tools(&s, 0) && args.iter().any(|a| a.ends_with(RULE_TEXT)));
        assert_eq!(told(&s.d), None);
    });
}

#[test]
fn a_hibernated_session_wakes_with_the_orchestration_tools_an_input_asks_for() {
    rt().block_on(async {
        let mut s = setup().await;
        with_mcp(&mut s).await;
        s.d.hibernate_idle().await;
        s.term.agents(json!([]));
        s.d.refresh_wait().await;
        let r = typed(&s, "任せて", orchestration(true)).await;
        assert!(r.ok && r.queued == Some(true) && r.unapplied.is_none(), "{r:?}");
        assert_eq!(s.term.t().started.len(), 1);
        assert!(has_tools(&s, 0));
        assert!(told(&s.d).unwrap().contains(RULE_TEXT));
    });
}

// 4rtofl/Gasho.Daemon#430, 10
#[test]
fn a_session_given_the_orchestration_tools_since_keeps_its_browser_tools() {
    rt().block_on(async {
        let mut s = setup().await;
        with_mcp(&mut s).await;
        s.d.managed().get_mut(SID).unwrap().browser = true;
        went(&typed(&s, "任せて", orchestration(true)).await);
        let args = s.term.t().started[0].args.join("\n");
        assert!(args.contains(r#""visuals,steps,browser,orchestration""#), "{args}");
        assert!(s.d.has_browser(SID));
    });
}

// Claude Code takes a while to end, and an input to a session that sleeps wakes it.
#[test]
fn an_input_sent_while_the_session_ends_to_be_given_the_orchestration_tools_does_not_bring_it_back_without_them() {
    rt().block_on(async {
        for (switches, on) in [(Switches::default(), true), (orchestration(false), false)] {
            let mut s = setup().await;
            with_mcp(&mut s).await;
            let d = s.d.clone();
            let first =
                tokio::spawn(async move { d.input("r1", SID, "任せて", orchestration(true), Vec::new()).await });
            until("it is being ended", || {
                s.d.managed().get(SID).unwrap().hibernated.is_some()
            })
            .await;
            let r = s.d.input("r2", SID, "続けて", switches, Vec::new()).await;
            assert!(r.ok && r.queued == Some(true) && r.unapplied.is_none(), "{r:?}");
            went(&first.await.unwrap());
            assert_eq!(s.term.entered()[0], "任せて");
            assert_eq!(s.term.t().started.len(), 1);
            assert!(has_tools(&s, 0));
            assert_eq!(s.d.orchestration(SID), Some(on));
        }
    });
}

#[test]
fn orchestration_switched_off_stays_so_when_the_session_wakes_after_a_restart_and_on_again_is_told_once() {
    rt().block_on(async {
        let mut s = setup().await;
        s.d.managed().get_mut(SID).unwrap().orchestration = true;
        with_mcp(&mut s).await;
        assert_eq!(s.d.orchestration(SID), Some(true));
        went(&typed(&s, "やめて", orchestration(false)).await);
        assert_eq!(s.d.orchestration(SID), Some(false));
        assert_eq!(s.shown().unwrap().get("orchestration"), None);
        // Only its calls are refused: nothing is started again, nor told.
        assert!(s.term.t().started.is_empty() && !signalled(&s.first.1));
        assert_eq!(told(&s.d), None);

        s.d.hibernate(SID, "auto").await;
        s.term.agents(json!([]));
        let mcp = Some(PathBuf::from("/opt/gasho/current/gasho-daemon"));
        (s.d, s.sent) = make(&s.dir, &s.claude_dir, &s.claude, &s.term, END_WAIT, mcp);
        s.d.load_managed().await;
        s.d.refresh_wait().await;
        assert_eq!(s.d.orchestration(SID), Some(false));
        typed(&s, "続き", Switches::default()).await;
        assert!(has_tools(&s, 0));
        assert_eq!((s.d.orchestration(SID), told(&s.d)), (Some(false), None));

        went(&typed(&s, "また任せて", orchestration(true)).await);
        assert_eq!((s.d.orchestration(SID), s.term.t().started.len()), (Some(true), 1));
        let again = told(&s.d).unwrap();
        assert!(!again.contains(RULE_TEXT), "{again}");
        assert_eq!(told(&s.d), None);
    });
}

#[test]
fn a_session_that_cannot_come_back_with_the_orchestration_tools_goes_on_without_them_and_the_text_goes() {
    rt().block_on(async {
        let mut s = setup().await;
        with_mcp(&mut s).await;
        // Its work in the background would end with its Claude Code: it is left as it is.
        s.d.state.lock().unwrap().tracked.get_mut(SID).unwrap().background =
            Some(vec![gasho_protocol::BackgroundTask {
                command: None,
                id: "b1".into(),
                kind: gasho_protocol::BackgroundTaskKind::Shell,
                started_at: None,
                title: "npm run dev".into(),
            }]);
        let r = typed(&s, "一つめ", orchestration(true)).await;
        went_without(&r, SwitchField::Orchestration, "バックグラウンド");
        assert!(s.term.t().started.is_empty() && !signalled(&s.first.1));
        s.d.state.lock().unwrap().tracked.get_mut(SID).unwrap().background = None;

        s.term.t().fail_once = true;
        let r = typed(&s, "二つめ", orchestration(true)).await;
        went_without(&r, SwitchField::Orchestration, "端末を用意できませんでした");
        assert_eq!(s.term.t().started.len(), 1);
        assert!(!has_tools(&s, 0));
        assert_eq!((s.d.orchestration(SID), told(&s.d)), (None, None));

        // Not even without them: the text waits, and the session says why.
        s.term.t().fail_start = true;
        let r = s.d.input("r3", SID, "三つめ", orchestration(true), Vec::new()).await;
        went_without(&r, SwitchField::Orchestration, "端末を用意できませんでした");
        assert_eq!(r.queued, Some(true));
        let shown = s.shown().unwrap();
        assert_eq!(shown["hibernation"], "hibernated");
        assert!(
            shown["resumeError"]
                .as_str()
                .unwrap()
                .contains("端末を用意できませんでした")
        );
        s.term.t().fail_start = false;
        assert!(s.d.wake_asked(SID).ok);
        until("the input was typed", || s.term.entered().iter().any(|e| e == "三つめ")).await;
        assert!(!has_tools(&s, 1));
    });
}
