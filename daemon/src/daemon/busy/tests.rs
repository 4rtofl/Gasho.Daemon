// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// typing.test.ts, question.test.ts, permission-dialog.test.ts and background.test.ts (4rtofl/Gasho.Legacy 91a86d8), for
// what #15 moves: the daemon against fake Claude Code terminals (no claude), whose session is this process (its state
// is what the test writes in Claude Code's file of it).
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gasho_protocol::{
    BackgroundTask, BackgroundTaskKind, EffortLevel, Int, PermissionDecision, QuestionAnswer, SessionModel,
    SessionStatus, SwitchField,
};
use serde_json::{Value, json};
use tokio::sync::oneshot;
use tokio::time::Instant;

use super::super::Daemon;
use crate::config::DaemonConfig;
use crate::dialogs::permission_dialog_text;
use crate::dialogs::tests::{FIRST, SECOND, dialog};
use crate::hooks::Hold;
use crate::launch::{InputOutcome, Launched, Switches};
use crate::managed::{ManagedSession, QueuedInput, read_saved};
use crate::orchestration::Isolation;
use crate::orchestration::access::{Access, Subtask};
use crate::orchestration::tests::{went, went_without};
use crate::screen::{Screen, read_screen};
use crate::terminal::{BoxFuture, HostHello, SessionTerminal, TerminalStart};
use crate::tool_hold::{DIALOG_DRAWN, DIALOG_MAY_OPEN};
use crate::transcript::{ClaudeState, OpenCall, Question};

const SID: &str = "11111111-2222-3333-4444-555555555555";

fn rule() -> String {
    "─".repeat(50)
}

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

async fn sleep(ms: u64) {
    tokio::time::sleep(Duration::from_millis(ms)).await;
}

/// A fake Claude Code, as far as the daemon sees and drives it.
trait Fake: Send + 'static {
    fn ansi(&mut self) -> String;
    fn key(&mut self, key: &str);
    fn paste(&mut self, _text: &str) {}
    /// The paste reaches the pane, but the call fails.
    fn paste_fails(&mut self) -> bool {
        false
    }
    /// These keys do not reach the pane, and the call fails.
    fn keys_fail(&mut self, _keys: &[&str]) -> bool {
        false
    }
}

struct Term<F>(Mutex<F>);

impl<F: Fake> SessionTerminal for Term<F> {
    fn start(&self, _: TerminalStart) -> BoxFuture<'_, Result<i64, String>> {
        Box::pin(async { Err("no".to_string()) })
    }

    fn screen<'a>(&'a self, _: &'a str) -> BoxFuture<'a, Result<Screen, String>> {
        let s = read_screen(&self.0.lock().unwrap().ansi());
        Box::pin(async move { Ok(s) })
    }

    fn keys<'a>(&'a self, _: &'a str, keys: &'a [&'a str]) -> BoxFuture<'a, Result<(), String>> {
        let mut f = self.0.lock().unwrap();
        if f.keys_fail(keys) {
            return Box::pin(async { Err("the pane did not answer".to_string()) });
        }
        for k in keys {
            f.key(k);
        }
        Box::pin(async { Ok(()) })
    }

    fn paste<'a>(&'a self, _: &'a str, text: &'a str) -> BoxFuture<'a, Result<(), String>> {
        let mut f = self.0.lock().unwrap();
        f.paste(text);
        let failed = f.paste_fails();
        Box::pin(async move {
            if failed {
                // As the error of a command that is given the text.
                Err(format!("Command failed: paste {text}"))
            } else {
                Ok(())
            }
        })
    }

    fn kill<'a>(&'a self, _: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }

    fn live(&self) -> BoxFuture<'_, indexmap::IndexMap<String, HostHello>> {
        Box::pin(async { indexmap::IndexMap::new() })
    }

    fn zellij_sessions(&self) -> BoxFuture<'_, HashSet<String>> {
        Box::pin(async { HashSet::new() })
    }

    fn use_zellij(&self, _: &str) {}
}

/// The test's folder, and Claude Code's folder in it.
struct Fixture {
    _tmp: tempfile::TempDir,
    dir: PathBuf,
    claude_dir: PathBuf,
}

fn own_pid() -> i64 {
    i64::from(std::process::id())
}

impl Fixture {
    fn new() -> Fixture {
        let tmp = tempfile::Builder::new().prefix("gasho-busy-").tempdir().unwrap();
        let dir = std::fs::canonicalize(tmp.path()).unwrap();
        let claude_dir = dir.join("claude");
        std::fs::create_dir_all(claude_dir.join("sessions")).unwrap();
        // A `claude` that keeps how often it ran and lists nothing.
        let claude = dir.join("claude-bin");
        crate::util::write_program(
            &claude,
            &format!(
                "#!/bin/sh\necho \"$*\" >> '{}'\nexit 1\n",
                dir.join("claude-runs").display()
            ),
        );
        Fixture {
            _tmp: tmp,
            dir,
            claude_dir,
        }
    }

    /// How often `claude agents --json` ran.
    fn agents_runs(&self) -> usize {
        std::fs::read_to_string(self.dir.join("claude-runs"))
            .unwrap_or_default()
            .lines()
            .filter(|l| *l == "agents --json")
            .count()
    }

    /// Claude Code's file of the session.
    fn registry(&self, v: Value) {
        std::fs::write(
            self.claude_dir.join("sessions").join(format!("{}.json", own_pid())),
            v.to_string(),
        )
        .unwrap();
    }

    /// Claude Code's state of the session, as its file has it.
    fn status(&self, s: &str) {
        std::fs::write(
            self.claude_dir.join("sessions").join(format!("{}.json", own_pid())),
            json!({ "pid": own_pid(), "sessionId": SID, "status": s }).to_string(),
        )
        .unwrap();
    }

    /// A daemon whose session (started from Gasho, tracked as `status`) runs in the fake terminal.
    fn daemon(&self, fake: Arc<dyn SessionTerminal>, status: &str) -> Arc<Daemon> {
        let cfg = DaemonConfig {
            hub_url: "ws://127.0.0.1:1".into(),
            server: None,
            machine_id: "m".into(),
            token: "t".into(),
            direct: false,
            hook_port: 0,
            hook_secret: None,
            claude_dir: self.claude_dir.clone(),
            claude_bin: self.dir.join("claude-bin").to_string_lossy().into_owned(),
            codex_bin: "codex".into(),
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
        };
        let mut launched = Launched::new(
            fake,
            self.dir.join("managed.json"),
            "/x/gasho-terminal-host".into(),
            None,
        );
        launched.enter_wait = Duration::from_millis(400);
        let (hub, _sent) = crate::hub_client::connected();
        std::mem::forget(_sent);
        let d = Daemon::new(cfg, launched, hub);
        self.status(status);
        d.managed().add(ManagedSession::new(
            SID,
            "z",
            own_pid(),
            &self.dir.to_string_lossy(),
            "fake",
        ));
        let mut info = super::super::new_session_for_tests(SID, &self.dir.to_string_lossy());
        info.status = serde_json::from_value(json!(status)).unwrap();
        d.state.lock().unwrap().tracked.insert(SID.into(), info);
        d.state.lock().unwrap().refreshed = true;
        d
    }
}

fn hook(name: &str, more: Value) -> Value {
    let mut v = json!({ "hook_event_name": name, "session_id": SID });
    for (k, x) in more.as_object().unwrap() {
        v[k] = x.clone();
    }
    v
}

// ---- typing (typing.test.ts) ----

const MODELS: [&str; 5] = [
    "Default (recommended)  Sonnet 5.5 · Efficient",
    "Opus 5.5",
    "Fable 5.2",
    "Sonnet 5.5",
    "Haiku 5.5",
];
const EFFORTS: [&str; 5] = ["Low", "Medium", "High", "xHigh", "Max"];

fn model_label(i: usize) -> &'static str {
    MODELS[i].split("  ").next().unwrap()
}

/// The other models of an account of the Cyber Verification Program, as "More models" lists them in 2.1.353.
const OTHERS: [&str; 10] = [
    "Fable 5.1",
    "Haiku 4.5",
    "Sonnet 5",
    "Opus 5",
    "Fable 5",
    "Opus 4.8",
    "Opus 4.7",
    "Opus 4.6",
    "Mythos 5.2",
    "Mythos 5.1",
];

/// The picker's row of "More models": the other models are on the rows after it.
const MORE: usize = 5;

enum Key {
    Key(String),
    Paste(String),
}

/// Claude Code 2.1.322's prompt box and /model picker, as far as the daemon sees and drives them.
struct Typing {
    picker: bool,
    box_text: String,
    conversation: Vec<String>,
    /// Lines drawn right above the prompt box, such as a notice.
    above: Vec<String>,
    cursor: usize,
    model: usize,
    effort: usize,
    picker_effort: usize,
    /// How long Claude Code takes to act on an Enter in the prompt box.
    enter_delay: Duration,
    /// The next Enter in the prompt box is lost.
    lose_enter: bool,
    /// A model (picker row) that has no xHigh: ←/→ skip it.
    no_xhigh: Option<usize>,
    /// The picker is drawn as Claude Code 2.1.345 draws it in a 50-column pane: wrapped descriptions, and the key help
    /// in lowercase ("s to use this session only · enter to save · esc to cancel").
    picker_2_1_345: bool,
    /// The other models "More models" opens (Enter on it), on the rows after it; none: the cursor never goes past the
    /// five, as before.
    others: Vec<String>,
    /// "More models" is open.
    open: bool,
    submitted: Vec<String>,
    events: Vec<String>,
    /// A tool call that starts as a text is pasted (its PreToolUse waits on the hold), and whether it was still
    /// waiting when Enter was pressed.
    on_paste: Option<Box<dyn FnMut() -> oneshot::Receiver<Option<Value>> + Send>>,
    started: Option<oneshot::Receiver<Option<Value>>>,
    waited_at_enter: Option<bool>,
    /// A file read as a text is pasted (the daemon's managed.json), and what it held then.
    read_at_paste: Option<PathBuf>,
    read_then: Vec<Value>,
    /// The next paste reaches the box, but the call fails.
    paste_error: bool,
    queue: VecDeque<Key>,
    busy_until: Option<Instant>,
    pending: Option<String>,
    /// Fast mode is on: `↯` under the box, and auto mode is left.
    fast: bool,
    /// The permission mode under the box, and those Shift+Tab goes round, in order (2.1.358's).
    mode: &'static str,
    modes: Vec<&'static str>,
    /// The terminal's host is one from before Shift+Tab: it refuses the key.
    old_host: bool,
    /// What `/fast on` prints instead of switching it ("Fast mode unavailable: …").
    fast_refusal: Option<String>,
    /// The transcript Claude Code records /fast and its output in, when the daemon follows it.
    transcript: Option<PathBuf>,
    /// The user's settings, where `/fast` saves fastMode as Claude Code does.
    settings: Option<PathBuf>,
}

impl Typing {
    /// The label of a row of the picker: one of the five, "More models", or one of the others.
    fn label(&self, row: usize) -> String {
        match row {
            r if r < MORE => model_label(r).to_string(),
            MORE => "More models".into(),
            r => self.others[r - MORE - 1].clone(),
        }
    }

    /// The last row the cursor can go to.
    fn last_row(&self) -> usize {
        match (self.others.is_empty(), self.open) {
            (true, _) => MODELS.len() - 1,
            (false, false) => MORE,
            (false, true) => MORE + self.others.len(),
        }
    }

    fn new() -> Typing {
        Typing {
            picker: false,
            box_text: String::new(),
            conversation: vec!["❯ 前の指示".into(), "● はい".into()],
            above: Vec::new(),
            cursor: 0,
            model: 3,
            effort: 1,
            picker_effort: 1,
            enter_delay: Duration::ZERO,
            lose_enter: false,
            no_xhigh: None,
            picker_2_1_345: false,
            others: Vec::new(),
            open: false,
            submitted: Vec::new(),
            events: Vec::new(),
            on_paste: None,
            started: None,
            waited_at_enter: None,
            read_at_paste: None,
            read_then: Vec::new(),
            paste_error: false,
            queue: VecDeque::new(),
            busy_until: None,
            pending: None,
            fast: false,
            mode: "auto",
            modes: vec!["auto", "manual", "acceptEdits", "plan"],
            old_host: false,
            fast_refusal: None,
            transcript: None,
            settings: None,
        }
    }

    /// `/fast on|off`, as Claude Code 2.1.347 answers it.
    fn fast_command(&mut self, on: bool) {
        let printed = match self.fast_refusal.clone().filter(|_| on) {
            Some(why) => why,
            None => {
                self.fast = on;
                if let Some(file) = &self.settings {
                    let mut v: Value = std::fs::read_to_string(file)
                        .ok()
                        .and_then(|t| serde_json::from_str(&t).ok())
                        .unwrap_or(json!({}));
                    if on {
                        v["fastMode"] = json!(true);
                    } else if let Some(o) = v.as_object_mut() {
                        o.remove("fastMode");
                    }
                    std::fs::write(file, v.to_string()).unwrap();
                }
                format!("Fast mode {}", if on { "ON" } else { "OFF" })
            }
        };
        self.conversation.push(format!("  ⎿  {printed}"));
        if let Some(file) = &self.transcript {
            write(
                file,
                &[
                    json!({ "type": "user", "message": { "role": "user", "content": format!("<command-name>/fast</command-name>\n            <command-message>fast</command-message>\n            <command-args>{}</command-args>", if on { "on" } else { "off" }) } }),
                    json!({ "type": "user", "message": { "role": "user", "content": format!("<local-command-stdout>{printed}</local-command-stdout>") } }),
                ],
            );
        }
    }

    fn pump(&mut self) {
        loop {
            if self.busy_until.is_some_and(|t| Instant::now() < t) {
                return;
            }
            if let Some(text) = self.pending.take() {
                self.box_text.clear();
                if text == "/model" {
                    self.picker = true;
                    self.cursor = self.model;
                    // On one of the other models, the picker opens with them shown.
                    self.open = self.model > MORE;
                    self.picker_effort = self.effort;
                    continue;
                }
                self.conversation.push(format!("❯ {text}"));
                if let Some(on) = text.strip_prefix("/effort ultracode ") {
                    self.conversation
                        .push(format!("  ⎿  Ultracode {on} (this session only)"));
                } else if let Some(on) = text.strip_prefix("/fast ") {
                    self.fast_command(on == "on");
                } else if text == "/plan" {
                    self.mode = "plan";
                    self.conversation.push("  ⎿  Enabled plan mode".into());
                } else {
                    self.submitted.push(text);
                }
                continue;
            }
            let Some(k) = self.queue.pop_front() else { return };
            match k {
                Key::Paste(t) => {
                    if self.picker {
                        self.events.push("paste in the picker".into());
                    } else {
                        self.box_text.push_str(&t);
                    }
                    if let Some(f) = self.on_paste.as_mut() {
                        self.started = Some(f());
                    }
                }
                Key::Key(k) if self.picker => self.picker_key(&k),
                Key::Key(k) => self.prompt_key(&k),
            }
        }
    }

    fn prompt_key(&mut self, key: &str) {
        match key {
            "Ctrl u" => {
                let keep = self.box_text.rfind('\n').map_or(0, |i| i + 1);
                self.box_text.truncate(keep);
            }
            "Backspace" => {
                self.box_text.pop();
            }
            "Enter" => {
                if self.box_text.is_empty() {
                    return;
                }
                if let Some(rx) = self.started.as_mut() {
                    self.waited_at_enter = Some(rx.try_recv().is_err());
                }
                if std::mem::take(&mut self.lose_enter) {
                    return;
                }
                self.busy_until = Some(Instant::now() + self.enter_delay);
                self.pending = Some(self.box_text.clone());
            }
            "Esc" => {
                if self.above.iter().any(|l| l.contains("Esc to cancel")) {
                    self.above.clear();
                } else {
                    self.events.push("Esc at the prompt".into());
                }
            }
            "Shift Tab" => {
                let at = self.modes.iter().position(|m| *m == self.mode).unwrap();
                self.mode = self.modes[(at + 1) % self.modes.len()];
            }
            "0" if self.above.iter().any(|l| l.contains("Dismiss")) => self.above.clear(),
            k if k.chars().count() == 1 => self.box_text.push_str(k),
            _ => {}
        }
    }

    fn picker_key(&mut self, key: &str) {
        match key {
            // On "More models", Enter opens (or closes) the other models; on a model, it saves the default.
            "Enter" if self.cursor == MORE && !self.others.is_empty() => self.open = !self.open,
            "Enter" => {
                self.events
                    .push("ENTER IN THE PICKER (saves the default for every session)".into());
                self.picker = false;
            }
            "s" if self.cursor == MORE => self.events.push("s on More models".into()),
            "s" => {
                self.model = self.cursor;
                self.effort = self.picker_effort;
                self.picker = false;
                self.conversation.push("❯ /model".into());
                self.conversation.push(format!(
                    "  ⎿  Set model to {} for this session only with {} effort",
                    self.label(self.model),
                    EFFORTS[self.effort].to_lowercase()
                ));
            }
            "Esc" => {
                self.picker = false;
                self.conversation.push("❯ /model".into());
                self.conversation.push("  ⎿  Kept model as X".into());
            }
            "Up" => self.cursor = self.cursor.saturating_sub(1),
            "Down" => self.cursor = (self.cursor + 1).min(self.last_row()),
            "Right" | "Left" => {
                let step: i64 = if key == "Right" { 1 } else { -1 };
                let mut e = self.picker_effort as i64 + step;
                if Some(self.cursor) == self.no_xhigh && e == 3 {
                    e += step;
                }
                self.picker_effort = e.clamp(0, 4) as usize;
            }
            k => self.events.push(format!("key {k} in the picker")),
        }
    }
}

impl Typing {
    /// The /model picker under its rule, as Claude Code 2.1.345 draws it in a 50-column pane
    /// (4rtofl/Gasho.Daemon#195).
    fn picker_2_1_345_lines(&self) -> Vec<String> {
        const DETAILS: [&[&str]; 5] = [
            &["Sonnet 5.5"],
            &["For complex work", "and everyday", "tasks"],
            &["For your toughest", "challenges"],
            &["Most efficient", "for simpler tasks"],
            &["Fastest for quick", "answers"],
        ];
        let mut lines = vec![
            "  Select model".to_string(),
            "  Your pick is the default for new sessions. For".into(),
            "  other models, use --model.".into(),
            String::new(),
        ];
        for (i, details) in DETAILS.iter().enumerate() {
            let label = if i == 0 {
                "Default (recommend…"
            } else {
                model_label(i)
            };
            let row = format!(
                "  {} {}.  {label}{}",
                if i == self.cursor { "❯" } else { " " },
                i + 1,
                if i == self.model { " ✔" } else { "" }
            );
            lines.push(format!("{row:<29}{}", details[0]));
            lines.extend(details[1..].iter().map(|d| format!("{:29}{d}", "")));
        }
        lines.extend([
            "    ▸   More models".to_string(),
            String::new(),
            "  Best for everyday, complex tasks".into(),
            String::new(),
            format!("  ◐ {} effort ←/→ to adjust", EFFORTS[self.picker_effort]),
            String::new(),
            "  s to use this session only · enter to save ·".into(),
            "  esc to cancel".into(),
        ]);
        lines
    }
}

impl Fake for Typing {
    fn key(&mut self, key: &str) {
        self.queue.push_back(Key::Key(key.into()));
        self.pump();
    }

    fn paste(&mut self, text: &str) {
        if let Some(file) = &self.read_at_paste {
            self.read_then
                .push(serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap());
        }
        self.queue.push_back(Key::Paste(text.into()));
        self.pump();
    }

    fn paste_fails(&mut self) -> bool {
        std::mem::take(&mut self.paste_error)
    }

    fn keys_fail(&mut self, keys: &[&str]) -> bool {
        self.old_host && keys.contains(&"Shift Tab")
    }

    /// The screen, as a dump of the terminal gives it. An empty box shows a suggestion, drawn dim.
    fn ansi(&mut self) -> String {
        self.pump();
        let mut lines = vec![" ▐▛███▛█   Claude Code v2.1.322".to_string()];
        lines.extend(self.conversation.iter().cloned());
        lines.extend(self.above.iter().cloned());
        if !self.picker {
            lines.push(rule());
            if self.box_text.is_empty() {
                lines.push("❯ \x1b[2m前の指示をもう一度\x1b[22m".into());
            } else {
                for (i, l) in self.box_text.split('\n').enumerate() {
                    lines.push(if i == 0 { format!("❯ {l}") } else { format!("  {l}") });
                }
            }
            lines.push(rule());
            lines.push(if self.fast {
                "  ↯ ? for shortcuts".into()
            } else {
                match self.mode {
                    "manual" => "  ⏸ manual mode on · ? for shortcuts",
                    "acceptEdits" => "  ⏵⏵ accept edits on (shift+tab to cycle)",
                    "plan" => "  ⏸ plan mode on (shift+tab to cycle)",
                    "bypassPermissions" => "  ⏵⏵ bypass permissions on (shift+tab to cycle)",
                    _ => "  ⏵⏵ auto mode on (shift+tab to cycle)",
                }
                .into()
            });
            lines.push(String::new());
            return lines.join("\n");
        }
        lines.push("▔".repeat(50));
        if self.picker_2_1_345 {
            lines.extend(self.picker_2_1_345_lines());
            return lines.join("\n");
        }
        lines.push("   Select model".into());
        for (i, m) in MODELS.iter().enumerate() {
            let mut parts = m.split("  ");
            let label = parts.next().unwrap();
            let detail = parts.next().map(|d| format!("  {d}")).unwrap_or_default();
            lines.push(format!(
                "   {} {}.  {label}{}{detail}",
                if i == self.cursor { "❯" } else { " " },
                i + 1,
                if i == self.model { " ✔" } else { "" }
            ));
        }
        lines.push(format!(
            "   {} {}   More models",
            if self.cursor == MORE { "❯" } else { " " },
            if self.open { "▾" } else { "▸" }
        ));
        if self.open {
            for (i, label) in self.others.iter().enumerate() {
                let row = MORE + 1 + i;
                lines.push(format!(
                    "   {} {row}.  {label}{}",
                    if row == self.cursor { "❯" } else { " " },
                    if row == self.model { " ✔" } else { "" }
                ));
            }
        }
        lines.push(format!("   ◐ {} effort ←/→ to adjust", EFFORTS[self.picker_effort]));
        lines.push("   Enter to set as default · s to use this".into());
        lines.push("   session only · Esc to cancel".into());
        lines.join("\n")
    }
}

/// A daemon typing into the fake, whose session uses the fake's model, Medium effort and no ultracode.
fn typing(f: &Fixture, c: Arc<Term<Typing>>, status: &str) -> Arc<Daemon> {
    let model = {
        let t = c.0.lock().unwrap();
        t.label(t.model)
    };
    let d = f.daemon(c, status);
    let mut s = d.state.lock().unwrap();
    let info = s.tracked.get_mut(SID).unwrap();
    info.model = Some(model);
    info.effort = Some(EffortLevel::Medium);
    info.ultracode = Some(false);
    drop(s);
    d
}

fn fake(t: Typing) -> Arc<Term<Typing>> {
    Arc::new(Term(Mutex::new(t)))
}

fn submitted(c: &Term<Typing>) -> Vec<String> {
    let mut s = c.0.lock().unwrap();
    s.pump();
    s.submitted.clone()
}

async fn send(d: &Arc<Daemon>, text: &str, switches: Switches) -> gasho_protocol::CommandResult {
    d.input(text, SID, text, switches, Vec::new()).await
}

#[test]
fn when_model_is_taken_late_nothing_is_typed_behind_it_the_next_try_closes_the_late_picker_and_switches() {
    rt().block_on(async {
        let f = Fixture::new();
        let mut t = Typing::new();
        t.enter_delay = Duration::from_millis(900);
        let c = fake(t);
        let d = typing(&f, c.clone(), "idle");
        let r = d
            .input(
                "r",
                SID,
                "はいと言って",
                Switches {
                    model: Some(SessionModel("haiku".into())),
                    ..Switches::default()
                },
                Vec::new(),
            )
            .await;
        assert!(r.ok);
        assert_eq!(r.queued, Some(true));
        assert!(r.warning.unwrap().contains("やり直します"));
        sleep(700).await;
        // The late Enter opened it; nothing was typed into it.
        c.0.lock().unwrap().ansi();
        assert!(c.0.lock().unwrap().picker);
        c.0.lock().unwrap().enter_delay = Duration::ZERO;
        d.l().settle_until.lock().unwrap().clear();
        let out = d.flush_input(SID).await.unwrap().unwrap();
        assert_eq!(out.id.as_deref(), Some("r"));
        assert!(out.warnings.is_empty(), "{:?}", out.warnings);
        assert!(out.unapplied.is_empty());
        assert_eq!(model_label(c.0.lock().unwrap().model), "Haiku 5.5");
        assert_eq!(submitted(&c), ["はいと言って"]);
        assert!(c.0.lock().unwrap().events.is_empty());
        assert_eq!(d.managed().pending(SID), 0);
    });
}

#[test]
fn the_model_and_effort_are_switched_in_the_picker_of_2_1_345_with_its_lowercase_key_help() {
    rt().block_on(async {
        let f = Fixture::new();
        let mut t = Typing::new();
        t.picker_2_1_345 = true;
        let c = fake(t);
        let d = typing(&f, c.clone(), "idle");
        let mut out = InputOutcome::default();
        assert!(
            d.switch_model(
                "z",
                SID,
                Some(SessionModel("haiku".into())),
                Some(EffortLevel::Low),
                &mut out
            )
            .await
            .is_ok()
        );
        assert!(out.warnings.is_empty(), "{:?}", out.warnings);
        assert!(out.unapplied.is_empty());
        let s = c.0.lock().unwrap();
        assert_eq!(model_label(s.model), "Haiku 5.5");
        assert_eq!(EFFORTS[s.effort], "Low");
        assert!(!s.picker);
        assert!(s.events.is_empty(), "{:?}", s.events);
    });
}

#[test]
fn an_effort_level_the_model_lacks_is_put_back_and_only_the_model_is_switched() {
    rt().block_on(async {
        let f = Fixture::new();
        let mut t = Typing::new();
        t.no_xhigh = Some(4);
        let c = fake(t);
        let d = typing(&f, c.clone(), "idle");
        let mut out = InputOutcome::default();
        assert!(
            d.switch_model(
                "z",
                SID,
                Some(SessionModel("haiku".into())),
                Some(EffortLevel::Xhigh),
                &mut out
            )
            .await
            .is_ok()
        );
        let s = c.0.lock().unwrap();
        assert_eq!(model_label(s.model), "Haiku 5.5");
        assert_eq!(EFFORTS[s.effort], "Medium");
        assert_eq!(out.unapplied, [SwitchField::Effort]);
        assert!(
            out.warnings[0].contains("xHigh にできませんでした（このモデルでは選べません）。モデルだけ切り替えます。")
        );
        assert!(s.events.is_empty());
    });
}

#[test]
fn effort_alone_is_switched_on_the_model_in_use_and_a_question_quoted_in_the_conversation_changes_nothing() {
    rt().block_on(async {
        let f = Fixture::new();
        let mut t = Typing::new();
        t.conversation.extend([
            "● 確認はこう出ます:".to_string(),
            "   ❯ 1. Yes, switch to Haiku 5.5".into(),
            "     2. No, go back".into(),
        ]);
        let c = fake(t);
        let d = typing(&f, c.clone(), "idle");
        let mut out = InputOutcome::default();
        assert!(
            d.switch_model("z", SID, None, Some(EffortLevel::High), &mut out)
                .await
                .is_ok()
        );
        let s = c.0.lock().unwrap();
        assert_eq!(model_label(s.model), "Sonnet 5.5");
        assert_eq!(EFFORTS[s.effort], "High");
        assert!(out.warnings.is_empty() && out.unapplied.is_empty());
        assert!(s.events.is_empty());
    });
}

#[test]
fn ultracode_is_turned_on_with_the_input_for_this_session_only() {
    rt().block_on(async {
        let f = Fixture::new();
        let c = fake(Typing::new());
        let d = typing(&f, c.clone(), "idle");
        let mut out = InputOutcome::default();
        // The fake draws no "ultracode" in the rule: the switch cannot be seen, and it is said so.
        assert!(d.set_ultracode("z", true, &mut out).await.is_ok());
        assert_eq!(out.unapplied, [SwitchField::Ultracode]);
        assert!(out.warnings[0].contains("Ultracode をオンにできませんでした"));
        let s = c.0.lock().unwrap();
        assert!(s.conversation.iter().any(|l| l == "❯ /effort ultracode on"));
        assert!(s.submitted.is_empty());
    });
}

fn fast_of(d: &Arc<Daemon>) -> Option<bool> {
    d.state.lock().unwrap().tracked.get(SID).unwrap().fast
}

#[test]
fn fast_mode_is_turned_on_and_off_for_this_session_only_and_the_default_claude_code_saved_is_put_back() {
    rt().block_on(async {
        let f = Fixture::new();
        let settings = f.claude_dir.join("settings.json");
        std::fs::write(&settings, r#"{"theme": "dark", "hooks": {}}"#).unwrap();
        let mut t = Typing::new();
        t.model = 1;
        t.settings = Some(settings.clone());
        let c = fake(t);
        let d = typing(&f, c.clone(), "idle");
        let mut out = InputOutcome::default();
        // Not followed yet: the `↯` by the prompt tells.
        assert!(d.set_fast("z", SID, true, None, &mut out).await.is_ok());
        assert!(out.unapplied.is_empty(), "{:?}", out.warnings);
        // In auto mode, turning fast mode on leaves it, which is said.
        assert_eq!(out.warnings, [super::AUTO_LEFT]);
        assert_eq!(fast_of(&d), Some(true));
        assert!(c.0.lock().unwrap().conversation.iter().any(|l| l == "❯ /fast on"));
        assert!(submitted(&c).is_empty());
        // Claude Code saved fastMode for every session: it is put back as it was, and the rest kept.
        let kept = || serde_json::from_str::<Value>(&std::fs::read_to_string(&settings).unwrap()).unwrap();
        for _ in 0..50 {
            if kept() == json!({"theme": "dark", "hooks": {}}) {
                break;
            }
            sleep(100).await;
        }
        assert_eq!(kept(), json!({"theme": "dark", "hooks": {}}));
        let mut out = InputOutcome::default();
        assert!(d.set_fast("z", SID, false, None, &mut out).await.is_ok());
        assert!(
            out.warnings.is_empty() && out.unapplied.is_empty(),
            "{:?}",
            out.warnings
        );
        assert_eq!(fast_of(&d), Some(false));
        assert!(c.0.lock().unwrap().conversation.iter().any(|l| l == "❯ /fast off"));
    });
}

#[test]
fn fast_mode_refused_by_claude_code_is_left_with_its_reason_as_the_transcript_records_it() {
    rt().block_on(async {
        let f = Fixture::new();
        let why = "Fast mode unavailable: Fast mode requires usage credits · /usage-credits to turn them on";
        let mut t = Typing::new();
        t.model = 1;
        t.fast_refusal = Some(why.into());
        let c = fake(t);
        let d = typing(&f, c.clone(), "idle");
        let file = started_without_name(&f, &d).await;
        c.0.lock().unwrap().transcript = Some(file);
        let mut out = InputOutcome::default();
        assert!(d.set_fast("z", SID, true, None, &mut out).await.is_ok());
        assert_eq!(out.unapplied, [SwitchField::Fast]);
        assert_eq!(
            out.warnings,
            [format!("Fast をオンにできませんでした。Claude Code：{why}")]
        );
        assert_ne!(fast_of(&d), Some(true));
        // Allowed now: the transcript's "Fast mode ON" tells.
        c.0.lock().unwrap().fast_refusal = None;
        let mut out = InputOutcome::default();
        assert!(d.set_fast("z", SID, true, None, &mut out).await.is_ok());
        assert!(out.unapplied.is_empty(), "{:?}", out.warnings);
        assert_eq!(fast_of(&d), Some(true));
    });
}

#[test]
fn fast_mode_follows_the_latest_of_the_transcript_and_the_status_line() {
    rt().block_on(async {
        let f = Fixture::new();
        let c = fake(Typing::new());
        let d = typing(&f, c.clone(), "idle");
        let file = started_without_name(&f, &d).await;
        write(
            &file,
            &[
                json!({ "type": "user", "message": { "role": "user", "content": "<command-name>/fast</command-name>\n            <command-args>on</command-args>" } }),
                json!({ "type": "user", "message": { "role": "user", "content": "<local-command-stdout>Fast mode ON</local-command-stdout>" } }),
            ],
        );
        d.poll_tails().await;
        assert_eq!(fast_of(&d), Some(true));
        // Turned off from elsewhere (Remote Control): the status line says so, and a later read of the transcript does
        // not put back what its /fast said before.
        d.apply_status_line(&json!({ "session_id": SID, "fast_mode": false }));
        assert_eq!(fast_of(&d), Some(false));
        write(&file, &[first_message()]);
        d.poll_tails().await;
        assert_eq!(fast_of(&d), Some(false));
        d.apply_status_line(&json!({ "session_id": SID, "fast_mode": true }));
        assert_eq!(fast_of(&d), Some(true));
    });
}

#[test]
fn fast_mode_is_not_turned_on_with_a_model_that_has_none_and_is_after_a_switch_to_one_that_has() {
    rt().block_on(async {
        let f = Fixture::new();
        // The fake's session uses Sonnet 5.5.
        let c = fake(Typing::new());
        let d = typing(&f, c.clone(), "idle");
        let mut out = InputOutcome::default();
        assert!(d.set_fast("z", SID, true, None, &mut out).await.is_ok());
        assert_eq!(out.unapplied, [SwitchField::Fast]);
        assert!(
            out.warnings[0].starts_with("Sonnet 5.5 には Fast が無い"),
            "{:?}",
            out.warnings
        );
        assert!(!c.0.lock().unwrap().conversation.iter().any(|l| l.contains("/fast")));
        // Switched to Haiku with it: not typed either.
        let mut out = InputOutcome::default();
        assert!(
            d.set_fast("z", SID, true, Some(SessionModel("haiku".into())), &mut out)
                .await
                .is_ok()
        );
        assert_eq!(out.unapplied, [SwitchField::Fast]);
        // Switched to Opus with it: typed.
        let mut out = InputOutcome::default();
        assert!(
            d.set_fast("z", SID, true, Some(SessionModel("opus".into())), &mut out)
                .await
                .is_ok()
        );
        assert!(!out.unapplied.contains(&SwitchField::Fast), "{:?}", out.warnings);
        assert_eq!(fast_of(&d), Some(true));
        // Off is typed whatever the model.
        let mut out = InputOutcome::default();
        assert!(d.set_fast("z", SID, false, None, &mut out).await.is_ok());
        assert_eq!(fast_of(&d), Some(false));
    });
}

/// A fake whose picker has the other models of an account of the Cyber Verification Program, and a daemon whose
/// account offers them (as its initialize reply said).
fn with_others(f: &Fixture, t: Typing) -> (Arc<Daemon>, Arc<Term<Typing>>) {
    let c = fake(Typing {
        others: OTHERS.iter().map(|o| o.to_string()).collect(),
        ..t
    });
    let d = typing(f, c.clone(), "idle");
    d.accounts.set_catalog_for_tests(
        crate::accounts::HOME,
        Some(crate::model_catalog::tests::catalog_2_1_353()),
    );
    (d, c)
}

fn model(v: &str) -> SessionModel {
    SessionModel(v.into())
}

// 4rtofl/Gasho.Epic#1159
#[test]
fn another_of_claude_codes_models_is_switched_to_by_opening_more_models_and_choosing_its_name_for_this_session_only() {
    rt().block_on(async {
        let f = Fixture::new();
        let (d, c) = with_others(&f, Typing::new());
        let mut out = InputOutcome::default();
        assert!(
            d.switch_model(
                "z",
                SID,
                Some(model("claude-mythos-5-2")),
                Some(EffortLevel::High),
                &mut out
            )
            .await
            .is_ok()
        );
        assert!(out.warnings.is_empty(), "{:?}", out.warnings);
        assert!(out.unapplied.is_empty());
        {
            let s = c.0.lock().unwrap();
            assert_eq!(s.label(s.model), "Mythos 5.2");
            assert_eq!(EFFORTS[s.effort], "High");
            assert!(!s.picker);
            // Enter was pressed only on "More models", never on a model (which would save the default).
            assert!(s.events.is_empty(), "{:?}", s.events);
            assert!(
                s.conversation
                    .iter()
                    .any(|l| l.contains("Set model to Mythos 5.2 for this session only"))
            );
        }
        // The session now on Mythos 5.2 (the picker opens with the others shown): back to Opus 5.5, then to a model of
        // a family Gasho does not know.
        d.state.lock().unwrap().tracked.get_mut(SID).unwrap().model = Some("Mythos 5.2".into());
        let mut out = InputOutcome::default();
        assert!(
            d.switch_model("z", SID, Some(model("opus")), None, &mut out)
                .await
                .is_ok()
        );
        assert!(out.warnings.is_empty(), "{:?}", out.warnings);
        {
            let s = c.0.lock().unwrap();
            assert_eq!(s.label(s.model), "Opus 5.5");
            assert!(s.events.is_empty(), "{:?}", s.events);
        }
        c.0.lock().unwrap().others.push("Zephyr 9.1".into());
        let mut catalog = crate::model_catalog::tests::catalog_2_1_353();
        catalog.push(gasho_protocol::CatalogModel {
            description: None,
            display_name: "Zephyr 9.1".into(),
            effort_levels: None,
            fast: None,
            overflow: Some(true),
            resolved_model: Some("claude-zephyr-9-1".into()),
            value: "claude-zephyr-9-1".into(),
        });
        d.accounts.set_catalog_for_tests(crate::accounts::HOME, Some(catalog));
        let mut out = InputOutcome::default();
        assert!(
            d.switch_model("z", SID, Some(model("claude-zephyr-9-1")), None, &mut out)
                .await
                .is_ok()
        );
        assert!(out.warnings.is_empty(), "{:?}", out.warnings);
        let s = c.0.lock().unwrap();
        assert_eq!(s.label(s.model), "Zephyr 9.1");
        assert!(s.events.is_empty(), "{:?}", s.events);
    });
}

// 4rtofl/Gasho.Epic#1159
#[test]
fn a_model_the_accounts_list_does_not_have_or_without_the_list_is_not_switched_to_and_nothing_is_saved() {
    rt().block_on(async {
        let f = Fixture::new();
        // The list could not be read: only the five can be found.
        let c = fake(Typing {
            others: OTHERS.iter().map(|o| o.to_string()).collect(),
            ..Typing::new()
        });
        let d = typing(&f, c.clone(), "idle");
        let mut out = InputOutcome::default();
        assert!(
            d.switch_model("z", SID, Some(model("claude-mythos-5-2")), None, &mut out)
                .await
                .is_ok()
        );
        assert_eq!(out.unapplied, [SwitchField::Model]);
        assert!(
            out.warnings[0].starts_with("claude-mythos-5-2 はこのセッションでは選べません。"),
            "{:?}",
            out.warnings
        );
        {
            let s = c.0.lock().unwrap();
            assert_eq!(s.label(s.model), "Sonnet 5.5");
            assert!(!s.picker);
            assert!(s.events.is_empty(), "{:?}", s.events);
        }
        // The five go on as before without it.
        let mut out = InputOutcome::default();
        assert!(
            d.switch_model("z", SID, Some(model("haiku")), None, &mut out)
                .await
                .is_ok()
        );
        assert!(out.warnings.is_empty(), "{:?}", out.warnings);
        {
            let s = c.0.lock().unwrap();
            assert_eq!(s.label(s.model), "Haiku 5.5");
        }
        // With the list, one it does not have (Mythos for an account without the program): named by its value.
        d.accounts.set_catalog_for_tests(
            crate::accounts::HOME,
            Some(crate::model_catalog::tests::catalog_2_1_353()),
        );
        let mut out = InputOutcome::default();
        assert!(
            d.switch_model("z", SID, Some(model("claude-mythos-9")), None, &mut out)
                .await
                .is_ok()
        );
        assert_eq!(out.unapplied, [SwitchField::Model]);
        assert!(out.warnings[0].starts_with("claude-mythos-9 はこのセッションでは選べません。"));
        let s = c.0.lock().unwrap();
        assert_eq!(s.label(s.model), "Haiku 5.5");
        assert!(s.events.is_empty(), "{:?}", s.events);
    });
}

// 4rtofl/Gasho.Epic#1159
#[test]
fn fast_mode_follows_the_accounts_list_for_another_of_claude_codes_models() {
    rt().block_on(async {
        let f = Fixture::new();
        let (d, _c) = with_others(&f, Typing::new());
        // Mythos 5.1 has no fast mode in the list: not typed.
        let mut out = InputOutcome::default();
        assert!(
            d.set_fast("z", SID, true, Some(model("claude-mythos-5-1")), &mut out)
                .await
                .is_ok()
        );
        assert_eq!(out.unapplied, [SwitchField::Fast]);
        assert!(
            out.warnings[0].starts_with("Mythos 5.1 には Fast が無い"),
            "{:?}",
            out.warnings
        );
        // Mythos 5.2 has: typed.
        let mut out = InputOutcome::default();
        assert!(
            d.set_fast("z", SID, true, Some(model("claude-mythos-5-2")), &mut out)
                .await
                .is_ok()
        );
        assert!(!out.unapplied.contains(&SwitchField::Fast), "{:?}", out.warnings);
        assert_eq!(fast_of(&d), Some(true));
    });
}

#[test]
fn an_input_with_fast_switches_the_model_first_then_fast_mode_and_then_types_the_text() {
    rt().block_on(async {
        let f = Fixture::new();
        let c = fake(Typing::new());
        let d = typing(&f, c.clone(), "idle");
        let r = send(
            &d,
            "急いで直して",
            Switches {
                model: Some(SessionModel("opus".into())),
                fast: Some(true),
                ..Switches::default()
            },
        )
        .await;
        assert_eq!(r.unapplied, None, "{:?}", r.warning);
        assert_eq!(submitted(&c), ["急いで直して"]);
        let s = c.0.lock().unwrap();
        let at = |l: &str| s.conversation.iter().position(|x| x == l).unwrap();
        assert!(at("❯ /model") < at("❯ /fast on"));
        assert!(s.fast);
        drop(s);
        assert_eq!(fast_of(&d), Some(true));
        // Asked again with fast mode on: nothing to type before the text.
        assert_eq!(
            d.switches_needed(
                SID,
                &QueuedInput {
                    fast: Some(true),
                    ..QueuedInput::default()
                }
            )
            .fast,
            None
        );
    });
}

#[test]
fn while_claude_works_a_text_with_or_without_files_is_typed_at_once_a_switch_or_a_command_and_the_texts_behind_it_wait()
{
    rt().block_on(async {
        let f = Fixture::new();
        let c = fake(Typing::new());
        let d = typing(&f, c.clone(), "busy");
        d.busy
            .tool_hold
            .lock()
            .unwrap()
            .observe(&hook("UserPromptSubmit", json!({})), d.busy_now());
        // The name from the first message waits for the session to be idle; the text goes before it.
        d.managed().enqueue(
            SID,
            QueuedInput {
                text: "/rename 名前".into(),
                auto: true,
                ..QueuedInput::default()
            },
        );
        assert_eq!(
            send(&d, "ついでに README も直して", Switches::default()).await.queued,
            Some(false)
        );
        assert_eq!(d.managed().waiting(SID).len(), 1);
        assert!(d.managed().waiting(SID)[0].auto);
        // A text with files, too (#96): Claude gets it as typed, @path and all, and opens the files itself.
        let file = gasho_protocol::InputFile {
            name: "a.png".into(),
            data: "eA==".into(),
        };
        let r = d
            .input(
                "with-file",
                SID,
                "この画像を見て",
                Switches::default(),
                vec![file.clone()],
            )
            .await;
        assert_eq!(r.queued, Some(false));
        assert_eq!(r.warning, None);
        let typed = submitted(&c);
        assert_eq!(typed.len(), 2);
        let (text, mention) = typed[1].split_once("\n\n").unwrap();
        assert_eq!(text, "この画像を見て");
        assert!(mention.starts_with('@') && mention.ends_with("-1-a.png "), "{mention}");
        assert_eq!(d.managed().waiting(SID).len(), 1);
        d.managed().next(SID, false);
        for (text, files, model) in [
            ("/compact", false, false),
            ("!git status", false, false),
            ("/compact", true, false),
            ("Opus で続けて", false, true),
            ("Opus でこの画像を見て", true, true),
        ] {
            let switches = Switches {
                model: model.then_some(SessionModel("opus".into())),
                ..Switches::default()
            };
            let file = gasho_protocol::InputFile {
                name: format!("{}.png", text.len()),
                ..file.clone()
            };
            let files = if files { vec![file] } else { Vec::new() };
            let r = d.input(text, SID, text, switches, files).await;
            assert_eq!(r.queued, Some(true), "{text} {:?}", r.error);
            assert_eq!(
                send(&d, "後ろの指示", Switches::default()).await.queued,
                Some(true),
                "behind {text}"
            );
            assert_eq!(submitted(&c), typed, "{text}");
            d.managed().next(SID, false);
            d.managed().next(SID, false);
        }
        // Esc, which would close the offer to set up auto mode, would stop Claude: the text waits.
        c.0.lock().unwrap().above = vec![
            rule(),
            " Teach auto mode about your environment?".into(),
            " 1. Yes".into(),
            " 2. Not now".into(),
            " Enter to confirm · Esc to cancel".into(),
        ];
        assert_eq!(send(&d, "もう一つ", Switches::default()).await.queued, Some(true));
        assert!(c.0.lock().unwrap().events.is_empty());
        f.status("idle");
        c.0.lock().unwrap().above.clear();
        d.flush_input(SID).await.unwrap();
        assert_eq!(submitted(&c)[2..], ["もう一つ"]);
    });
}

#[test]
fn a_text_whose_enter_pressed_while_claude_works_came_back_unsure_is_not_taken_as_sent_by_the_session_being_busy() {
    rt().block_on(async {
        let f = Fixture::new();
        let mut t = Typing::new();
        t.lose_enter = true;
        let c = fake(t);
        let d = typing(&f, c.clone(), "busy");
        d.busy
            .tool_hold
            .lock()
            .unwrap()
            .observe(&hook("UserPromptSubmit", json!({})), d.busy_now());
        let r = send(&d, "途中で伝えたいこと", Switches::default()).await;
        assert!(r.warning.unwrap().contains("まだ残っていれば送ります"));
        d.l().settle_until.lock().unwrap().clear();
        d.flush_input(SID).await.unwrap();
        sleep(100).await;
        assert_eq!(submitted(&c), ["途中で伝えたいこと"]);
        assert_eq!(d.managed().pending(SID), 0);
    });
}

#[test]
fn while_claude_works_a_text_waits_while_a_permission_dialog_may_open_and_claudes_next_tool_call_waits_until_it_is_in()
{
    rt().block_on(async {
        let f = Fixture::new();
        let c = fake(Typing::new());
        let d = typing(&f, c.clone(), "busy");
        let observe = |d: &Arc<Daemon>, v: Value| d.busy.tool_hold.lock().unwrap().observe(&v, d.busy_now());
        // Its clock moves only when told to.
        *d.busy.clock.lock().unwrap() = Some(Instant::now());
        let forward = |d: &Arc<Daemon>, by: Duration| {
            let mut c = d.busy.clock.lock().unwrap();
            *c = c.map(|t| t + by);
        };
        // Its hooks have not been seen to reach gasho-daemon (none came since it started): it waits until the work has
        // ended.
        assert_eq!(send(&d, "一つ目", Switches::default()).await.queued, Some(true));
        observe(&d, hook("UserPromptSubmit", json!({})));
        // A tool call has gone on to its permission check: it may open a dialog.
        let mut t1 = d
            .busy
            .tool_hold
            .lock()
            .unwrap()
            .pre_tool_use(&hook("PreToolUse", json!({ "tool_use_id": "t1" })), d.busy_now());
        assert!(t1.try_recv().is_ok());
        d.flush_input(SID).await.unwrap();
        assert!(submitted(&c).is_empty());
        observe(&d, hook("PostToolUse", json!({ "tool_use_id": "t1" })));
        // A tool call that starts while the text is typed goes on once Claude Code has taken the Enter.
        let dd = d.clone();
        c.0.lock().unwrap().on_paste = Some(Box::new(move || {
            let now = dd.busy_now();
            dd.busy
                .tool_hold
                .lock()
                .unwrap()
                .pre_tool_use(&hook("PreToolUse", json!({ "tool_use_id": "t2" })), now)
        }));
        d.flush_input(SID).await.unwrap();
        assert_eq!(submitted(&c), ["一つ目"]);
        {
            let mut s = c.0.lock().unwrap();
            assert_eq!(s.waited_at_enter, Some(true));
            assert!(s.started.as_mut().unwrap().try_recv().is_ok());
            s.on_paste = None;
            s.started = None;
        }
        // That one has not ended, but can no longer open a dialog after a while.
        assert_eq!(send(&d, "二つ目", Switches::default()).await.queued, Some(true));
        forward(&d, DIALOG_MAY_OPEN - Duration::from_millis(1));
        d.flush_input(SID).await.unwrap();
        assert_eq!(submitted(&c), ["一つ目"]);
        forward(&d, Duration::from_millis(1));
        d.flush_input(SID).await.unwrap();
        assert_eq!(submitted(&c), ["一つ目", "二つ目"]);
        // A dialog that has just opened may not be drawn yet; once it is, it is on the screen, and nothing is typed.
        observe(&d, hook("PermissionRequest", json!({})));
        assert_eq!(send(&d, "三つ目", Switches::default()).await.queued, Some(true));
        forward(&d, DIALOG_DRAWN);
        d.flush_input(SID).await.unwrap();
        assert_eq!(submitted(&c), ["一つ目", "二つ目", "三つ目"]);
    });
}

#[test]
fn an_input_reports_only_its_own_outcome_not_that_of_an_earlier_queued_input() {
    rt().block_on(async {
        let f = Fixture::new();
        let c = fake(Typing::new());
        let d = typing(&f, c.clone(), "idle");
        d.managed().enqueue(
            SID,
            QueuedInput {
                id: Some("earlier".into()),
                text: "先の指示".into(),
                model: Some("fable".into()),
                ..QueuedInput::default()
            },
        );
        let r = send(&d, "後の指示", Switches::default()).await;
        assert_eq!(r.warning, None);
        assert_eq!(r.unapplied, None);
        assert_eq!(r.queued, Some(true));
        // The earlier one was switched to Fable first.
        assert_eq!(model_label(c.0.lock().unwrap().model), "Fable 5.2");
        assert_eq!(submitted(&c), ["先の指示"]);
    });
}

// ---- the name from the first message ----

fn first_message() -> Value {
    json!({
        "type": "user",
        "uuid": "u1",
        "timestamp": "2026-11-13T00:00:00.000Z",
        "message": { "role": "user", "content": "セッションの最初のメッセージから、セッション名を自動で変更されるようにしたい。" },
    })
}

fn title() -> Value {
    json!({ "type": "ai-title", "aiTitle": "セッション名の自動設定" })
}

/// Makes the fake session one started without a name, whose transcript the daemon follows; returns its file.
async fn started_without_name(f: &Fixture, d: &Arc<Daemon>) -> PathBuf {
    {
        let mut mg = d.managed();
        let m = mg.get_mut(SID).unwrap();
        m.name = "repo-gasho".into();
        m.auto_name = true;
    }
    let dir = f.claude_dir.join("projects").join("p");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join(format!("{SID}.jsonl"));
    std::fs::write(&file, "").unwrap();
    d.follow(SID, ClaudeState::default()).await;
    file
}

fn write(file: &PathBuf, records: &[Value]) {
    use std::io::Write;
    let mut out = std::fs::OpenOptions::new().append(true).open(file).unwrap();
    for r in records {
        let mut r = r.clone();
        r["sessionId"] = json!(SID);
        writeln!(out, "{r}").unwrap();
    }
}

/// Waits for a flush the daemon started on its own.
async fn settled(d: &Arc<Daemon>) {
    sleep(30).await;
    while d.l().flushing.lock().unwrap().contains("z") {
        sleep(20).await;
    }
}

fn name_of(d: &Arc<Daemon>) -> String {
    d.managed().get(SID).unwrap().name.clone()
}

#[test]
fn a_session_started_without_a_name_is_named_after_its_first_message_in_gasho_at_once_in_claude_code_once_idle() {
    rt().block_on(async {
        let f = Fixture::new();
        let c = fake(Typing::new());
        let d = typing(&f, c.clone(), "busy");
        let file = started_without_name(&f, &d).await;
        write(&file, &[first_message()]);
        d.poll_tails().await;
        assert_eq!(name_of(&d), "repo-gasho");
        write(&file, &[title()]);
        d.poll_tails().await;
        settled(&d).await;
        assert_eq!(name_of(&d), "セッション名の自動設定");
        // A name made from a conversation is on stdout as before, and not in the files of the log
        // (4rtofl/Gasho.Daemon#637), which have the session's id.
        let of_name = |l: &str| l.starts_with(SID) && l.contains(" is named ");
        let shown = crate::util::LOGGED.lock().unwrap().clone();
        assert!(shown.iter().any(|l| of_name(l) && l.contains("セッション名の自動設定")));
        let kept = crate::util::KEPT.lock().unwrap().clone();
        assert!(kept.iter().any(|(_, _, l)| of_name(l)));
        assert!(!kept.iter().any(|(_, _, l)| l.contains("セッション名の自動設定")));
        let label = d.session_label(SID);
        assert_eq!(crate::util::shown(&label), format!("セッション名の自動設定 ({SID})"));
        // Busy with the first message: the /rename waits, and is no input of anyone's waiting.
        assert!(submitted(&c).is_empty());
        let sessions = d.launched_view(d.state.lock().unwrap().tracked.values().cloned().collect());
        assert_eq!(sessions[0].name.as_deref(), Some("セッション名の自動設定"));
        assert_eq!(sessions[0].pending_inputs, None);
        f.status("idle");
        d.flush_input(SID).await.unwrap();
        assert_eq!(submitted(&c), ["/rename セッション名の自動設定"]);
        // Not sent again before Claude Code records the name, nor after.
        d.poll_tails().await;
        settled(&d).await;
        assert_eq!(d.managed().pending(SID), 0);
        write(
            &file,
            &[json!({ "type": "custom-title", "customTitle": "セッション名の自動設定" })],
        );
        d.poll_tails().await;
        assert!(!d.managed().get(SID).unwrap().auto_name);
        write(&file, &[json!({ "type": "ai-title", "aiTitle": "別のタイトル" })]);
        d.poll_tails().await;
        settled(&d).await;
        assert_eq!(name_of(&d), "セッション名の自動設定");
        assert_eq!(submitted(&c), ["/rename セッション名の自動設定"]);
    });
}

#[test]
fn a_read_of_the_transcript_while_the_rename_is_typed_does_not_ask_for_it_once_more() {
    rt().block_on(async {
        let f = Fixture::new();
        let mut t = Typing::new();
        // Claude Code takes the Enter a while after it is pressed: the /rename is still being typed meanwhile.
        t.enter_delay = Duration::from_millis(300);
        let c = fake(t);
        let d = typing(&f, c.clone(), "busy");
        let file = started_without_name(&f, &d).await;
        write(&file, &[first_message(), title()]);
        d.poll_tails().await;
        settled(&d).await;
        f.status("idle");
        d.l().settle_until.lock().unwrap().clear();
        // The /rename is on no queue while it is typed; the transcript is read meanwhile, with no name recorded yet.
        let (typed, ()) = tokio::join!(d.flush_input(SID), async {
            sleep(400).await;
            d.poll_tails().await;
        });
        typed.unwrap();
        settled(&d).await;
        assert_eq!(submitted(&c), ["/rename セッション名の自動設定"]);
        assert_eq!(d.managed().pending(SID), 0);
    });
}

#[test]
fn the_name_from_the_first_message_never_empties_a_box_someone_is_typing_in_and_gives_way_to_a_name_given_in_the_terminal()
 {
    rt().block_on(async {
        let f = Fixture::new();
        let mut t = Typing::new();
        t.box_text = "端末で打っている途中".into();
        let c = fake(t);
        let d = typing(&f, c.clone(), "idle");
        let file = started_without_name(&f, &d).await;
        write(&file, &[first_message(), title()]);
        d.poll_tails().await;
        settled(&d).await;
        d.l().settle_until.lock().unwrap().clear();
        d.flush_input(SID).await.unwrap();
        assert_eq!(c.0.lock().unwrap().box_text, "端末で打っている途中");
        assert!(submitted(&c).is_empty());
        assert!(d.managed().waiting(SID)[0].auto);
        write(
            &file,
            &[json!({ "type": "custom-title", "customTitle": "端末で付けた名前" })],
        );
        d.poll_tails().await;
        assert_eq!(name_of(&d), "端末で付けた名前");
        assert_eq!(d.managed().pending(SID), 0);
        assert!(!d.managed().get(SID).unwrap().auto_name);
    });
}

#[test]
fn a_session_renamed_from_gasho_before_its_first_message_keeps_that_name() {
    rt().block_on(async {
        let f = Fixture::new();
        let c = fake(Typing::new());
        let d = typing(&f, c.clone(), "idle");
        let file = started_without_name(&f, &d).await;
        assert!(d.rename(SID, "自分で付けた名前", "r1").await.ok);
        write(&file, &[first_message(), title()]);
        d.poll_tails().await;
        settled(&d).await;
        assert_eq!(name_of(&d), "自分で付けた名前");
        assert_eq!(submitted(&c), ["/rename 自分で付けた名前"]);
        assert_eq!(d.managed().pending(SID), 0);
    });
}

#[test]
fn after_a_restart_of_gasho_daemon_a_rename_lost_with_the_queue_is_sent_again_a_name_claude_code_recorded_ends_it() {
    rt().block_on(async {
        let f = Fixture::new();
        let c = fake(Typing::new());
        let d = typing(&f, c.clone(), "idle");
        let file = started_without_name(&f, &d).await;
        // Named in Gasho before the restart, but the /rename waiting was lost with it.
        d.managed().get_mut(SID).unwrap().name = "セッション名の自動設定".into();
        write(&file, &[first_message(), title()]);
        d.poll_tails().await;
        settled(&d).await;
        assert_eq!(submitted(&c), ["/rename セッション名の自動設定"]);
        // Restarted again once Claude Code had recorded it: the transcript is read anew, and nothing is sent.
        write(
            &file,
            &[json!({ "type": "custom-title", "customTitle": "セッション名の自動設定" })],
        );
        let info = d.state.lock().unwrap().tracked.shift_remove(SID).unwrap();
        d.forget_conversations().await;
        d.state.lock().unwrap().tracked.insert(SID.into(), info);
        d.follow(SID, ClaudeState::default()).await;
        d.busy.title_sent.lock().unwrap().clear();
        d.managed().get_mut(SID).unwrap().auto_name = true;
        d.poll_tails().await;
        settled(&d).await;
        assert!(!d.managed().get(SID).unwrap().auto_name);
        assert_eq!(d.managed().pending(SID), 0);
        assert_eq!(submitted(&c), ["/rename セッション名の自動設定"]);
    });
}

/// A message typed while Claude works, as Claude Code 2.1.337 records it: queued, then taken mid-turn, as typed (the
/// @path stays, without the space after it, and the file is not read in).
fn queued_command(uuid: &str, prompt: &str) -> [Value; 3] {
    [
        json!({ "type": "queue-operation", "operation": "enqueue", "timestamp": "2026-12-07T04:59:25.638Z", "content": prompt }),
        json!({ "type": "queue-operation", "operation": "remove", "timestamp": "2026-12-07T04:59:50.841Z", "content": prompt, "reason": "absorbed_mid_turn" }),
        json!({
            "type": "attachment",
            "uuid": uuid,
            "timestamp": "2026-12-07T04:59:25.606Z",
            "attachment": { "type": "queued_command", "prompt": prompt, "commandMode": "prompt", "origin": { "kind": "human" }, "humanTurn": true },
        }),
    ]
}

#[test]
fn a_text_with_files_whose_enter_pressed_while_claude_works_was_taken_late_is_found_in_the_transcript() {
    rt().block_on(async {
        let f = Fixture::new();
        let c = fake(Typing::new());
        let d = typing(&f, c.clone(), "busy");
        let file = started_without_name(&f, &d).await;
        d.managed().get_mut(SID).unwrap().auto_name = false;
        let mut typed_again = Vec::new();
        for (uuid, typed, recorded) in [
            (
                "q1",
                "この画像を見て\n\n@/home/u/.local/share/gasho/attachments/s/20261207T045925-1-a.png ",
                true,
            ),
            (
                "q2",
                "@/home/u/.local/share/gasho/attachments/s/20261207T045926-1-b.png ",
                true,
            ),
            (
                "q3",
                "まだ届いていない文\n\n@/home/u/.local/share/gasho/attachments/s/20261207T045927-1-c.png ",
                false,
            ),
        ] {
            d.busy
                .tool_hold
                .lock()
                .unwrap()
                .observe(&hook("UserPromptSubmit", json!({})), d.busy_now());
            let since = crate::util::now_ms();
            d.managed().enqueue(
                SID,
                QueuedInput {
                    text: typed.into(),
                    while_busy: true,
                    entered: true,
                    entered_at: Some(Int(since)),
                    entered_while_busy: true,
                    ..QueuedInput::default()
                },
            );
            // The box still shows the text: had the transcript not told that it was taken, Enter would be pressed.
            c.0.lock().unwrap().box_text = typed.into();
            if recorded {
                write(&file, &queued_command(uuid, typed.trim_end()));
            } else {
                typed_again.push(typed.to_string());
            }
            d.l().settle_until.lock().unwrap().clear();
            d.flush_input(SID).await.unwrap();
            sleep(100).await;
            assert_eq!(d.managed().pending(SID), 0, "{typed}");
            assert_eq!(submitted(&c), typed_again, "{typed}");
            c.0.lock().unwrap().box_text.clear();
        }
    });
}

#[test]
fn an_enter_taken_late_is_found_in_the_transcript_and_an_input_kept_over_a_restart_is_not_typed_twice() {
    rt().block_on(async {
        let f = Fixture::new();
        let c = fake(Typing::new());
        let d = typing(&f, c.clone(), "idle");
        let file = started_without_name(&f, &d).await;
        // An Enter came back unsure; Claude Code recorded the message since.
        let since = crate::util::now_ms();
        d.managed().enqueue(
            SID,
            QueuedInput {
                id: Some("late".into()),
                text: "遅れて届いた指示".into(),
                entered: true,
                entered_at: Some(Int(since)),
                ..QueuedInput::default()
            },
        );
        write(
            &file,
            &[json!({ "type": "user", "uuid": "u2", "timestamp": "2026-12-01T00:00:00.000Z", "message": { "role": "user", "content": "遅れて届いた指示" } })],
        );
        d.flush_input(SID).await.unwrap();
        assert_eq!(d.managed().pending(SID), 0);
        assert!(submitted(&c).is_empty());
        // Kept over a restart with typing begun: the transcript has it as a whole message since then.
        d.managed().enqueue(
            SID,
            QueuedInput {
                text: "!git status".into(),
                kept_at: Some(Int(1)),
                typing_at: Some(Int(since - 1000)),
                recheck: true,
                ..QueuedInput::default()
            },
        );
        write(
            &file,
            &[json!({ "type": "user", "uuid": "u3", "timestamp": "2099-01-01T00:00:01.000Z", "message": { "role": "user", "content": "<bash-input>git status</bash-input>" } })],
        );
        d.flush_input(SID).await.unwrap();
        assert_eq!(d.managed().pending(SID), 0);
        assert!(submitted(&c).is_empty());
        // One that is not in the transcript is typed from the start.
        d.managed().enqueue(
            SID,
            QueuedInput {
                text: "まだ届いていない指示".into(),
                kept_at: Some(Int(1)),
                typing_at: Some(Int(since)),
                recheck: true,
                ..QueuedInput::default()
            },
        );
        d.flush_input(SID).await.unwrap();
        assert_eq!(submitted(&c), ["まだ届いていない指示"]);
    });
}

#[test]
fn an_input_kept_for_a_session_that_has_come_back_is_marked_in_the_file_before_its_first_key_is_typed() {
    // hibernate.test.ts:709.
    rt().block_on(async {
        let f = Fixture::new();
        let c = fake(Typing::new());
        let d = typing(&f, c.clone(), "idle");
        d.managed().get_mut(SID).unwrap().woken_from = Some(crate::managed::Hibernated::default());
        d.managed().enqueue(
            SID,
            QueuedInput {
                text: "預けた発言".into(),
                ..QueuedInput::default()
            },
        );
        assert!(d.managed().keep_waiting(SID));
        d.save_managed().await;
        let file = f.dir.join("managed.json");
        let before: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(before[0]["wokenFrom"]["inputs"][0].get("typingAt"), None);
        c.0.lock().unwrap().read_at_paste = Some(file);
        d.flush_input(SID).await.unwrap();
        let then = c.0.lock().unwrap().read_then.clone();
        assert!(then[0][0]["wokenFrom"]["inputs"][0]["typingAt"].is_i64());
        assert_eq!(submitted(&c), ["預けた発言"]);
    });
}

#[test]
fn an_input_that_waits_is_saved_at_once_and_one_begun_before_a_restart_is_not_typed_twice() {
    rt().block_on(async {
        let f = Fixture::new();
        let c = fake(Typing::new());
        let d = typing(&f, c.clone(), "busy");
        let file = f.dir.join("managed.json");
        let read = || -> Value { serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap() };
        // A command waits for Claude's turn to end, saved at once.
        assert_eq!(send(&d, "!git status", Switches::default()).await.queued, Some(true));
        let saved = read()[0]["inputs"].clone();
        assert!(saved[0]["savedAt"].is_i64());
        assert_eq!(
            saved,
            json!([{ "id": "!git status", "text": "!git status", "savedAt": saved[0]["savedAt"] }])
        );
        // Typed once the turn has ended: marked in the file before its first key, and gone from it once typed.
        f.status("idle");
        c.0.lock().unwrap().read_at_paste = Some(file.clone());
        d.flush_input(SID).await.unwrap();
        assert_eq!(submitted(&c), ["!git status"]);
        assert_eq!(read()[0].get("inputs"), None);
        let then = c.0.lock().unwrap().read_then[0].clone();
        assert!(then[0]["inputs"][0]["typingAt"].is_i64());
        // gasho-daemon stopped as it typed it: started again, it reads the file as it was then, and finds the message
        // in the transcript.
        std::fs::write(&file, then.to_string()).unwrap();
        let restarted = read_saved(&file).unwrap().remove(0);
        d.managed().remove(SID);
        d.managed().add_loaded(restarted);
        assert!(d.managed().waiting(SID)[0].recheck);
        let dir = f.claude_dir.join("projects").join("p");
        std::fs::create_dir_all(&dir).unwrap();
        let transcript = dir.join(format!("{SID}.jsonl"));
        std::fs::write(&transcript, "").unwrap();
        write(
            &transcript,
            &[json!({ "type": "user", "uuid": "u1", "timestamp": "2099-01-01T00:00:00.000Z", "message": { "role": "user", "content": "<bash-input>git status</bash-input>" } })],
        );
        d.flush_input(SID).await.unwrap();
        assert_eq!(d.managed().pending(SID), 0);
        assert_eq!(submitted(&c), ["!git status"]);
        assert_eq!(read()[0].get("inputs"), None);
    });
}

#[test]
fn a_slash_command_begun_before_a_restart_is_found_in_the_transcript_and_not_typed_twice() {
    rt().block_on(async {
        let f = Fixture::new();
        let c = fake(Typing::new());
        let d = typing(&f, c.clone(), "busy");
        let file = f.dir.join("managed.json");
        assert_eq!(send(&d, "/compact", Switches::default()).await.queued, Some(true));
        f.status("idle");
        c.0.lock().unwrap().read_at_paste = Some(file.clone());
        d.flush_input(SID).await.unwrap();
        let then = c.0.lock().unwrap().read_then[0].clone();
        std::fs::write(&file, then.to_string()).unwrap();
        let restarted = read_saved(&file).unwrap().remove(0);
        d.managed().remove(SID);
        d.managed().add_loaded(restarted);
        assert!(d.managed().waiting(SID)[0].recheck);
        // Claude Code records a slash command as the command, not as a message.
        let dir = f.claude_dir.join("projects").join("p");
        std::fs::create_dir_all(&dir).unwrap();
        let transcript = dir.join(format!("{SID}.jsonl"));
        std::fs::write(&transcript, "").unwrap();
        write(
            &transcript,
            &[json!({ "type": "user", "uuid": "u1", "timestamp": "2099-01-01T00:00:00.000Z", "message": { "role": "user", "content": "<command-message>compact</command-message>\n<command-name>/compact</command-name>\n<command-args></command-args>" } })],
        );
        d.flush_input(SID).await.unwrap();
        assert_eq!(d.managed().pending(SID), 0);
        assert_eq!(submitted(&c), ["/compact"]);
    });
}

/// The session's transcript, empty, where gasho-daemon finds it after a restart.
fn empty_transcript(f: &Fixture) -> PathBuf {
    let dir = f.claude_dir.join("projects").join("p");
    std::fs::create_dir_all(&dir).unwrap();
    let transcript = dir.join(format!("{SID}.jsonl"));
    std::fs::write(&transcript, "").unwrap();
    transcript
}

/// gasho-daemon restarted with the file as it was then: the session is read from it again.
fn restart_with(d: &Arc<Daemon>, file: &PathBuf, then: &Value) {
    std::fs::write(file, then.to_string()).unwrap();
    let restarted = read_saved(file).unwrap().remove(0);
    d.managed().remove(SID);
    d.managed().add_loaded(restarted);
}

#[test]
fn a_text_typed_while_claude_works_and_begun_before_a_restart_is_looked_for_once_the_work_has_ended() {
    rt().block_on(async {
        let f = Fixture::new();
        let c = fake(Typing::new());
        let d = typing(&f, c.clone(), "busy");
        let file = f.dir.join("managed.json");
        d.busy
            .tool_hold
            .lock()
            .unwrap()
            .observe(&hook("UserPromptSubmit", json!({})), d.busy_now());
        c.0.lock().unwrap().read_at_paste = Some(file.clone());
        send(&d, "作業中に伝えたいこと", Switches::default()).await;
        assert_eq!(submitted(&c), ["作業中に伝えたいこと"]);
        // gasho-daemon stopped after its Enter, before it noted the text as typed. Claude Code holds the text in its
        // own queue until Claude takes it: the transcript does not have it yet.
        let then = c.0.lock().unwrap().read_then[0].clone();
        assert!(then[0]["inputs"][0]["typingAt"].is_i64());
        restart_with(&d, &file, &then);
        assert!(d.managed().waiting(SID)[0].recheck);
        let transcript = empty_transcript(&f);
        // While Claude works, it is not looked for, nor typed again (it would be sent twice).
        d.busy
            .tool_hold
            .lock()
            .unwrap()
            .observe(&hook("UserPromptSubmit", json!({})), d.busy_now());
        d.l().settle_until.lock().unwrap().clear();
        d.flush_input(SID).await.unwrap();
        assert_eq!(d.managed().pending(SID), 1);
        assert_eq!(submitted(&c), ["作業中に伝えたいこと"]);
        // Claude took it as it worked; the work has ended since.
        write(
            &transcript,
            &[json!({
                "type": "attachment",
                "uuid": "a1",
                "timestamp": "2099-01-01T00:00:00.000Z",
                "attachment": { "type": "queued_command", "prompt": "作業中に伝えたいこと", "commandMode": "prompt", "origin": { "kind": "human" }, "humanTurn": true },
            })],
        );
        f.status("idle");
        d.flush_input(SID).await.unwrap();
        assert_eq!(d.managed().pending(SID), 0);
        assert_eq!(submitted(&c), ["作業中に伝えたいこと"]);
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(saved[0].get("inputs"), None);
    });
}

#[test]
fn an_input_whose_typing_failed_is_looked_for_in_the_transcript_before_it_is_typed_again() {
    rt().block_on(async {
        let f = Fixture::new();
        let c = fake(Typing::new());
        let d = typing(&f, c.clone(), "idle");
        let file = f.dir.join("managed.json");
        let transcript = empty_transcript(&f);
        // The terminal failed as the text was typed: whether it went in is not known.
        c.0.lock().unwrap().paste_error = true;
        let r = send(&d, "届いたかわからない指示", Switches::default()).await;
        assert!(r.warning.unwrap().contains("あとで送ります"));
        let shown = crate::util::shown_with("Command failed: paste 届いたかわからない指示");
        assert!(!shown.is_empty());
        assert_eq!(
            crate::util::kept_with("届いたかわからない指示"),
            Vec::<String>::new(),
            "{shown:?}"
        );
        let back = d.managed().waiting(SID)[0].clone();
        assert!(back.recheck && back.typing_at.is_some());
        // As saved before its first key: a restart now would look for it as well.
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert!(saved[0]["inputs"][0]["typingAt"].is_i64());
        // Claude Code has it: it is not typed again.
        write(
            &transcript,
            &[json!({ "type": "user", "uuid": "u1", "timestamp": "2099-01-01T00:00:00.000Z", "message": { "role": "user", "content": "届いたかわからない指示" } })],
        );
        d.l().settle_until.lock().unwrap().clear();
        d.flush_input(SID).await.unwrap();
        assert_eq!(d.managed().pending(SID), 0);
        assert!(submitted(&c).is_empty());
        // One that Claude Code does not have is typed from the start, once.
        c.0.lock().unwrap().paste_error = true;
        send(&d, "届かなかった指示", Switches::default()).await;
        assert!(d.managed().waiting(SID)[0].recheck);
        d.l().settle_until.lock().unwrap().clear();
        d.flush_input(SID).await.unwrap();
        assert_eq!(submitted(&c), ["届かなかった指示"]);
        assert_eq!(d.managed().pending(SID), 0);
        // gasho-daemon's own input needs no look: it would send it again if it is still needed.
        c.0.lock().unwrap().paste_error = true;
        d.managed().enqueue(
            SID,
            QueuedInput {
                text: "/rename x".into(),
                auto: true,
                ..QueuedInput::default()
            },
        );
        d.flush_input(SID).await.ok();
        assert!(!d.managed().waiting(SID)[0].recheck);
    });
}

#[test]
fn inputs_left_a_day_ago_are_not_typed_after_a_restart_and_the_next_input_tells_so() {
    rt().block_on(async {
        let f = Fixture::new();
        let c = fake(Typing::new());
        let d = typing(&f, c.clone(), "idle");
        let file = f.dir.join("managed.json");
        d.save_managed().await;
        // gasho-daemon went back to a version that kept the inputs without reading them, and up again a day later.
        let mut then: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        let old = crate::util::now_ms() - crate::managed::INPUT_EXPIRY_MS - 1000;
        then[0]["inputs"] = json!([{ "id": "r0", "text": "!git push --force", "savedAt": old }]);
        restart_with(&d, &file, &then);
        assert_eq!(d.managed().pending(SID), 0);
        let r = send(&d, "今の指示", Switches::default()).await;
        let warning = r.warning.unwrap();
        assert!(warning.contains("24 時間を過ぎた入力 1 件"), "{warning}");
        assert!(warning.contains("!git push --force"), "{warning}");
        assert_eq!(submitted(&c), ["今の指示"]);
        // Told once.
        assert_eq!(send(&d, "次の指示", Switches::default()).await.warning, None);
        // A /rename tells it too, when it comes first.
        then[0]["inputs"] = json!([
            { "text": "古い指示", "savedAt": old },
            { "text": "もう一つの古い指示", "savedAt": old }
        ]);
        restart_with(&d, &file, &then);
        let r = d.rename(SID, "新しい名前", "r1").await;
        let warning = r.warning.unwrap();
        assert!(warning.contains("入力 2 件（「古い指示」など）"), "{warning}");
    });
}

// ---- Claude's question without a hook (question.test.ts) ----

const QUESTION: &str = "daemon の版をどちらに使いますか？";

fn question_input() -> serde_json::Map<String, Value> {
    json!({
        "questions": [{ "question": QUESTION, "header": "版の番号", "options": [{ "label": "PR #9 を 0.11.0 で出す (Recommended)" }, { "label": "PR #8 を先に待つ" }], "multiSelect": false }],
    })
    .as_object()
    .unwrap()
    .clone()
}

/// Claude Code 2.1.325 with Claude's question open (its dialog has the keys).
struct Asking {
    question: bool,
    box_text: String,
    keys: Vec<String>,
    submitted: Vec<String>,
    no_question_on_screen: bool,
    /// Claude Code 2.1.339's dialog, without "Chat about this".
    v339: bool,
    /// Claude Code 2.1.353's dialog, under the row of the questions' tabs and above the rule with the session's name.
    v353: bool,
}

impl Fake for Asking {
    fn key(&mut self, key: &str) {
        self.keys.push(key.into());
        if self.question {
            if key == "Esc" {
                self.question = false;
            }
            return;
        }
        if key == "Enter" && !self.box_text.is_empty() {
            self.submitted.push(std::mem::take(&mut self.box_text));
        } else if key == "Ctrl u" {
            let keep = self.box_text.rfind('\n').map_or(0, |i| i + 1);
            self.box_text.truncate(keep);
        }
    }

    fn paste(&mut self, text: &str) {
        if !self.question {
            self.box_text.push_str(text);
        }
    }

    fn ansi(&mut self) -> String {
        let mut lines = vec![
            " ▐▛███▛█   Claude Code v2.1.325".to_string(),
            "❯ 版の番号を決めて".into(),
            "● どちらの版にしますか？".into(),
        ];
        if self.question && self.v353 {
            // As Claude Code 2.1.353 draws it (4rtofl/Gasho.Epic#1183).
            lines.extend([
                rule(),
                "  Ask  No.51 区分の版   No.53 掃除対象".into(),
                "   No.10/39 集約   No.62 日程   Submit".into(),
                String::new(),
                format!("  │ {QUESTION}"),
                "  ❯ 1. PR #9 を 0.11.0 で出す (Recommended)".into(),
                "       今の版で出す".into(),
                "    2. PR #8 を先に待つ".into(),
                "       先の PR を待つ".into(),
                "    3. Type something else".into(),
                String::new(),
                "  enter to select · esc to cancel".into(),
                "──────────── ダストセンサー要求仕様書（EPA AQI） ─".into(),
            ]);
            return lines.join("\n");
        }
        if self.question && self.v339 {
            // As Claude Code 2.1.339 draws it: no "Chat about this" (4rtofl/Gasho.Daemon#148).
            lines.extend([
                rule(),
                "  Ask · 版の番号".into(),
                format!("  {QUESTION}"),
                "  ❯ 1. PR #9 を 0.11.0 で出す (Recommended)".into(),
                "    2. PR #8 を先に待つ".into(),
                "    3. Type something else".into(),
                "  Enter to select · Esc to cancel".into(),
                rule(),
            ]);
            return lines.join("\n");
        }
        if self.question && self.no_question_on_screen {
            // A permission dialog.
            lines.extend([
                rule(),
                " Bash command".into(),
                String::new(),
                "   npm test".into(),
                String::new(),
                " Do you want to proceed?".into(),
                " ❯ 1. Yes".into(),
                "   2. No, and tell Claude what to do differently".into(),
                String::new(),
                " Esc to cancel · Tab to amend".into(),
                String::new(),
            ]);
            return lines.join("\n");
        }
        if self.question {
            lines.extend([
                rule(),
                " ☐ 版の番号".into(),
                String::new(),
                format!("│ {QUESTION}"),
                String::new(),
                "❯ 1. PR #9 を 0.11.0 で出す (Recommended)".into(),
                "  2. PR #8 を先に待つ".into(),
                "  3. Type something.".into(),
                rule(),
                "  4. Chat about this".into(),
                String::new(),
                "Enter to select · ↑/↓ to navigate · Esc to cancel".into(),
                String::new(),
            ]);
            return lines.join("\n");
        }
        lines.push("● User declined to answer questions".into());
        lines.push(rule());
        if self.box_text.is_empty() {
            lines.push("❯ \x1b[2m前の指示をもう一度\x1b[22m".into());
        } else {
            for (i, l) in self.box_text.split('\n').enumerate() {
                lines.push(if i == 0 { format!("❯ {l}") } else { format!("  {l}") });
            }
        }
        lines.push(rule());
        lines.push("  ⏵⏵ auto mode on (shift+tab to cycle)".into());
        lines.push(String::new());
        lines.join("\n")
    }
}

fn asking(f: &Fixture) -> (Arc<Daemon>, Arc<Term<Asking>>) {
    let c = Arc::new(Term(Mutex::new(Asking {
        question: true,
        box_text: String::new(),
        keys: Vec::new(),
        submitted: Vec::new(),
        no_question_on_screen: false,
        v339: false,
        v353: false,
    })));
    let d = f.daemon(c.clone(), "waiting");
    d.busy.asked.lock().unwrap().entry(SID.into()).or_default().question = Some(Question {
        tool_use_id: "toolu_1".into(),
        input: question_input(),
        at: Some(5),
    });
    (d, c)
}

fn picked(p: &[i64]) -> Option<Vec<QuestionAnswer>> {
    Some(vec![QuestionAnswer {
        picked: p.iter().map(|k| Int(*k)).collect(),
        text: None,
    }])
}

async fn answer(
    d: &Arc<Daemon>,
    permission_id: &str,
    decision: PermissionDecision,
    answers: Option<Vec<QuestionAnswer>>,
    message: Option<&str>,
) -> gasho_protocol::CommandResult {
    d.answer_permission(
        "r1",
        SID,
        permission_id,
        decision,
        answers,
        None,
        message.map(String::from),
    )
    .await
}

fn info(d: &Arc<Daemon>) -> gasho_protocol::SessionInfo {
    d.state.lock().unwrap().tracked.get(SID).unwrap().clone()
}

fn requests(d: &Arc<Daemon>) -> Option<Vec<gasho_protocol::PermissionRequestInfo>> {
    let mut list = vec![info(d)];
    d.with_permission_requests(&mut list);
    list.remove(0).permission_requests
}

#[test]
fn a_question_without_a_hook_is_shown_while_the_session_waits_only_for_a_session_started_from_gasho() {
    rt().block_on(async {
        let f = Fixture::new();
        let (d, _c) = asking(&f);
        let r = requests(&d).unwrap().remove(0);
        assert_eq!(r.id, "question:toolu_1");
        assert_eq!(r.answer_as_message, Some(true));
        assert_eq!(r.questions.unwrap()[0].header.as_deref(), Some("版の番号"));
        d.state.lock().unwrap().tracked.get_mut(SID).unwrap().status = SessionStatus::Idle;
        assert_eq!(requests(&d), None);
        d.state.lock().unwrap().tracked.get_mut(SID).unwrap().status = SessionStatus::Waiting;
        d.managed().remove(SID);
        assert_eq!(requests(&d), None);
    });
}

#[test]
fn answering_closes_the_dialog_with_esc_then_sends_the_answers_as_one_message_once_the_session_is_idle() {
    rt().block_on(async {
        let f = Fixture::new();
        let (d, c) = asking(&f);
        let r = answer(&d, "question:toolu_1", PermissionDecision::Allow, picked(&[0]), None).await;
        assert!(r.ok);
        assert_eq!(r.queued, Some(true));
        assert_eq!(c.0.lock().unwrap().keys, ["Esc"]);
        assert!(!c.0.lock().unwrap().question);
        f.status("idle");
        // It waits for Claude Code to settle after the Esc, as after a stop.
        assert!(d.flush_input(SID).await.unwrap().is_none());
        assert!(c.0.lock().unwrap().submitted.is_empty());
        d.l().settle_until.lock().unwrap().remove(SID);
        d.flush_input(SID).await.unwrap();
        assert_eq!(
            c.0.lock().unwrap().submitted,
            [format!(
                "さきほどの質問への答えです（Gasho から答えたため、質問の画面は閉じました）。\n- 「{QUESTION}」→ PR #9 を 0.11.0 で出す (Recommended)"
            )]
        );
    });
}

#[test]
fn declining_only_closes_the_dialog_a_wrong_answer_another_question_or_a_screen_without_it_presses_nothing() {
    rt().block_on(async {
        let f = Fixture::new();
        let (d, c) = asking(&f);
        let err = |r: gasho_protocol::CommandResult| r.error.unwrap_or_default();
        assert!(
            err(answer(
                &d,
                "question:toolu_1",
                PermissionDecision::Allow,
                Some(Vec::new()),
                None
            )
            .await)
            .contains("すべての質問に答えて")
        );
        assert!(
            err(answer(&d, "question:toolu_0", PermissionDecision::Allow, picked(&[0]), None).await)
                .contains("すでに答えられて")
        );
        // The status says waiting, but the dialog on the screen is not the question.
        c.0.lock().unwrap().no_question_on_screen = true;
        assert!(
            err(answer(&d, "question:toolu_1", PermissionDecision::Allow, picked(&[1]), None).await)
                .contains("この質問は Gasho から答えられません。ターミナルか公式アプリで")
        );
        assert!(c.0.lock().unwrap().keys.is_empty());
        c.0.lock().unwrap().no_question_on_screen = false;
        // 2.1.339 draws the question without "Chat about this".
        c.0.lock().unwrap().v339 = true;
        let r = answer(&d, "question:toolu_1", PermissionDecision::Deny, None, None).await;
        assert!(r.ok);
        assert_eq!(r.queued, None);
        assert_eq!(c.0.lock().unwrap().keys, ["Esc"]);
        assert_eq!(d.managed().pending(SID), 0);
    });
}

/// Claude Code ended the question's hook at its timeout and asks the question in its own dialog in the terminal; the
/// transcript does not have it yet (2.1.339). Gasho still answers it there: Esc closes the dialog, and the answers go
/// as the next message (4rtofl/Gasho.Daemon#148).
#[test]
fn a_question_whose_hook_expired_is_answered_on_its_dialog_in_the_terminal() {
    rt().block_on(async {
        let f = Fixture::new();
        let err = |r: gasho_protocol::CommandResult| r.error.unwrap_or_default();
        let (d, c) = asking(&f);
        d.busy.asked.lock().unwrap().get_mut(SID).unwrap().question = None;
        c.0.lock().unwrap().v339 = true;
        let payload = hook(
            "PermissionRequest",
            json!({ "tool_name": "AskUserQuestion", "tool_input": question_input() }),
        );
        let Hold { reply, dropped } = d.hold_hook(&payload).unwrap();
        let id = requests(&d).unwrap().remove(0).id;
        drop(reply);
        (dropped.unwrap())();
        let r = requests(&d).unwrap().remove(0);
        assert_eq!(r.id, id);
        assert_eq!(r.answer_as_message, Some(true));
        assert_eq!(r.questions.as_ref().map(Vec::len), Some(1));

        // Its dialog is not on the screen: it is the terminal's only from then on.
        c.0.lock().unwrap().no_question_on_screen = true;
        c.0.lock().unwrap().v339 = false;
        let r = answer(&d, &id, PermissionDecision::Allow, picked(&[1]), None).await;
        assert!(err(r).contains("ターミナルで答えてください"));
        assert!(c.0.lock().unwrap().keys.is_empty());
        let r = requests(&d).unwrap().remove(0);
        assert_eq!(r.answer_as_message, None);
        assert_eq!(r.unanswerable, Some(gasho_protocol::QuestionUnanswerable::Expired));
        assert!(
            err(answer(&d, &id, PermissionDecision::Deny, None, None).await)
                .contains("Gasho から答えられなくなりました")
        );

        // Again, with the dialog on the screen.
        d.busy.permissions.lock().unwrap().settle_session(SID);
        c.0.lock().unwrap().no_question_on_screen = false;
        c.0.lock().unwrap().v339 = true;
        let Hold { reply, dropped } = d.hold_hook(&payload).unwrap();
        let id = requests(&d).unwrap().remove(0).id;
        drop(reply);
        (dropped.unwrap())();
        let r = answer(&d, &id, PermissionDecision::Allow, picked(&[1]), None).await;
        assert!(r.ok);
        assert_eq!(r.queued, Some(true));
        assert_eq!(c.0.lock().unwrap().keys, ["Esc"]);
        assert_eq!(d.managed().pending(SID), 1);
        assert!(d.busy.permissions.lock().unwrap().of(SID).is_none());
    });
}

/// The same with Claude Code 2.1.353's dialog: its heading is the row of the questions' tabs, with no "·" after "Ask",
/// and the rule under it has the session's name (4rtofl/Gasho.Epic#1183).
#[test]
fn a_question_whose_hook_expired_is_answered_on_the_dialog_of_2_1_353_in_the_terminal() {
    rt().block_on(async {
        let f = Fixture::new();
        let (d, c) = asking(&f);
        d.busy.asked.lock().unwrap().get_mut(SID).unwrap().question = None;
        c.0.lock().unwrap().v353 = true;
        let payload = hook(
            "PermissionRequest",
            json!({ "tool_name": "AskUserQuestion", "tool_input": question_input() }),
        );
        let Hold { reply, dropped } = d.hold_hook(&payload).unwrap();
        let id = requests(&d).unwrap().remove(0).id;
        drop(reply);
        (dropped.unwrap())();
        let r = requests(&d).unwrap().remove(0);
        assert_eq!(r.answer_as_message, Some(true));
        assert_eq!(r.unanswerable, None);
        let r = answer(&d, &id, PermissionDecision::Allow, picked(&[1]), None).await;
        assert!(r.ok, "{:?}", r.error);
        assert_eq!(r.queued, Some(true));
        assert_eq!(c.0.lock().unwrap().keys, ["Esc"]);
        assert_eq!(d.managed().pending(SID), 1);
        assert!(d.busy.permissions.lock().unwrap().of(SID).is_none());
        assert!(requests(&d).is_none_or(|r| r.iter().all(|r| r.unanswerable.is_none())));
    });
}

/// Claude's question on the screen that no hook brought (gasho-daemon was away when it was asked) and the transcript
/// does not have yet: shown as one to answer in the terminal, and an answer to it from Gasho is refused.
#[test]
fn a_question_on_the_screen_that_no_hook_brought_is_shown_as_undelivered() {
    rt().block_on(async {
        let f = Fixture::new();
        let (d, c) = asking(&f);
        let err = |r: gasho_protocol::CommandResult| r.error.unwrap_or_default();
        d.busy.asked.lock().unwrap().get_mut(SID).unwrap().question = None;
        assert_eq!(requests(&d), None);
        let screen = c.0.lock().unwrap().ansi();
        d.note_dialog(SID, None, crate::screen::question_dialog(&screen));
        let r = requests(&d).unwrap().remove(0);
        assert_eq!(r.unanswerable, Some(gasho_protocol::QuestionUnanswerable::Undelivered));
        assert_eq!(r.summary.as_deref(), Some(QUESTION));
        assert_eq!(r.answer_as_message, None);
        assert!(
            err(answer(&d, &r.id, PermissionDecision::Allow, picked(&[1]), None).await)
                .contains("Gasho から答えられなくなりました")
        );
        assert!(c.0.lock().unwrap().keys.is_empty());
        // The session stops waiting: it was answered in the terminal.
        d.state.lock().unwrap().tracked.get_mut(SID).unwrap().status = SessionStatus::Busy;
        assert_eq!(requests(&d), None);
        // The terminal's name goes with the session, for `gasho-daemon attach`.
        assert_eq!(info(&d).terminal, None);
        let sent = d.launched_view(vec![info(&d)]);
        assert_eq!(
            sent[0].terminal.as_deref(),
            Some(d.managed().get(SID).unwrap().terminal.as_str())
        );
    });
}

#[test]
fn a_question_a_session_was_hibernated_with_is_answered_as_a_message_kept_for_when_it_is_back() {
    rt().block_on(async {
        let f = Fixture::new();
        let (d, c) = asking(&f);
        d.managed().get_mut(SID).unwrap().hibernated = Some(crate::managed::Hibernated::default());
        assert!(requests(&d).is_some());
        let r = answer(&d, "question:toolu_1", PermissionDecision::Allow, picked(&[1]), None).await;
        assert_eq!(r.queued, Some(true));
        assert!(c.0.lock().unwrap().keys.is_empty());
        assert_eq!(
            d.managed()
                .get(SID)
                .unwrap()
                .hibernated
                .as_ref()
                .unwrap()
                .answered_question
                .as_deref(),
            Some("toolu_1")
        );
        assert!(d.managed().waiting(SID)[0].text.contains("再開してから送っています"));
        assert_eq!(requests(&d), None);
        // Saved with the session, as TS writes it.
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(f.dir.join("managed.json")).unwrap()).unwrap();
        assert_eq!(saved[0]["hibernated"]["answeredQuestion"], "toolu_1");
        assert_eq!(saved[0]["hibernated"]["inputs"][0]["id"], "r1");
    });
}

#[test]
fn a_question_held_through_the_hook_is_shown_from_it_and_answered_with_the_answers_in_the_tools_input() {
    rt().block_on(async {
        let f = Fixture::new();
        let (d, c) = asking(&f);
        d.busy.asked.lock().unwrap().clear();
        assert_eq!(requests(&d), None);
        let payload = hook(
            "PermissionRequest",
            json!({ "tool_name": "AskUserQuestion", "tool_input": question_input() }),
        );
        // Twice: the person's own HTTP hook brings the same question as the session's.
        let a = d.hold_hook(&payload).unwrap();
        let b = d.hold_hook(&payload).unwrap();
        let cards = requests(&d).unwrap();
        assert_eq!(cards.len(), 1);
        assert_eq!(
            cards[0].questions.as_ref().unwrap()[0].header.as_deref(),
            Some("版の番号")
        );
        let r = answer(&d, &cards[0].id, PermissionDecision::Allow, picked(&[1]), None).await;
        assert!(r.ok, "{:?}", r.error);
        for hold in [a, b] {
            let body = hold.reply.await.unwrap().unwrap();
            assert_eq!(
                body["hookSpecificOutput"]["decision"]["updatedInput"]["answers"],
                json!({ QUESTION: "PR #8 を先に待つ" })
            );
        }
        assert_eq!(requests(&d), None);
        assert!(c.0.lock().unwrap().keys.is_empty());
        // A plugin's own Claude Code (one Gasho did not start) is no session of Gasho's: nothing is held for it.
        let mut from_plugin = payload.clone();
        from_plugin["cwd"] = json!(f.dir.join("plugin-data").join("x").to_string_lossy());
        from_plugin["session_id"] = json!("plugins-own");
        assert!(d.hold_hook(&from_plugin).is_none());
    });
}

/// `gasho-daemon session answer` on the control socket, with these fields.
async fn session_answer(d: &Arc<Daemon>, more: Value) -> Value {
    let mut req = json!({ "op": "session.answer", "sessionId": SID });
    for (k, v) in more.as_object().unwrap() {
        req[k] = v.clone();
    }
    d.on_control(crate::control::parse_request(&req).unwrap()).await
}

#[test]
fn session_answer_reads_claudes_question_and_answers_each_by_an_options_name_or_in_words() {
    rt().block_on(async {
        let f = Fixture::new();
        let (d, _c) = asking(&f);
        d.busy.asked.lock().unwrap().clear();
        let questions = json!([
            { "question": "どの案？", "header": "案", "options": [{ "label": "A 案", "description": "速い" }, { "label": "B 案" }] },
            { "question": "いつ出す？", "header": "時期", "options": [{ "label": "今日" }, { "label": "明日" }] },
        ]);
        let hold = d
            .hold_hook(&hook(
                "PermissionRequest",
                json!({ "tool_name": "AskUserQuestion", "tool_input": { "questions": questions } }),
            ))
            .unwrap();
        let read = session_answer(&d, json!({})).await;
        assert_eq!((&read["ok"], &read["questions"]), (&json!(true), &questions), "{read}");
        let id = read["id"].as_str().unwrap().to_string();

        // Not all of them answered, or another question asked meanwhile: nothing is answered.
        for wrong in [
            json!({ "answers": ["A 案"] }),
            json!({ "answers": ["A 案", ""] }),
            json!({ "id": "another", "answers": ["A 案", "今日"] }),
        ] {
            let r = session_answer(&d, wrong.clone()).await;
            assert_eq!(r["ok"], false, "{wrong}");
        }
        assert_eq!(requests(&d).unwrap()[0].id, id);

        let r = session_answer(&d, json!({ "id": id, "answers": ["B 案", "来週の月曜"] })).await;
        assert_eq!((&r["ok"], &r["id"]), (&json!(true), &json!(id)), "{r}");
        let body = hold.reply.await.unwrap().unwrap();
        let decision = &body["hookSpecificOutput"]["decision"];
        assert_eq!(decision["behavior"], "allow");
        assert_eq!(
            decision["updatedInput"]["answers"],
            json!({ "どの案？": "B 案", "いつ出す？": "来週の月曜" })
        );
        // Answered: it asks nothing now.
        let r = session_answer(&d, json!({ "answers": ["A 案", "今日"] })).await;
        assert_eq!(r["ok"], false, "{r}");
    });
}

#[test]
fn session_answer_answers_a_question_that_only_the_transcript_has_as_the_next_message() {
    rt().block_on(async {
        let f = Fixture::new();
        let (d, c) = asking(&f);
        let read = session_answer(&d, json!({})).await;
        assert_eq!(read["id"], "question:toolu_1", "{read}");
        let r = session_answer(&d, json!({ "answers": ["PR #8 を先に待つ"] })).await;
        assert_eq!(r["ok"], true, "{r}");
        assert_eq!(c.0.lock().unwrap().keys[0], "Esc");
    });
}

#[test]
fn session_answer_answers_neither_a_permission_nor_a_plan() {
    rt().block_on(async {
        let f = Fixture::new();
        let (d, c) = dialog_setup(&f, 0);
        for more in [json!({}), json!({ "answers": ["Yes"] })] {
            let r = session_answer(&d, more).await;
            assert_eq!(r["ok"], false, "{r}");
        }
        assert!(c.0.lock().unwrap().keys.is_empty());
        let mut holds = Vec::new();
        for (tool, input) in [
            ("Bash", json!({ "command": "rm -rf x" })),
            ("ExitPlanMode", json!({ "plan": "# 計画" })),
        ] {
            let mut hold = d
                .hold_hook(&hook(
                    "PermissionRequest",
                    json!({ "tool_name": tool, "tool_input": input }),
                ))
                .unwrap();
            let r = session_answer(&d, json!({ "answers": ["Yes"] })).await;
            assert_eq!(r["ok"], false, "{tool}: {r}");
            assert!(hold.reply.try_recv().is_err(), "{tool}");
            holds.push(hold);
        }
        assert_eq!(requests(&d).unwrap().len(), 2);
        // One Gasho did not start.
        d.managed().remove(SID);
        assert_eq!(session_answer(&d, json!({})).await["ok"], false);
    });
}

/// What `gasho-daemon session list --json` says the session waits for.
fn listed_asks(d: &Arc<Daemon>) -> Value {
    d.control_sessions()[0].get("asks").cloned().unwrap_or_default()
}

// 4rtofl/Gasho.Epic#2066
#[test]
fn session_list_has_claudes_question_while_the_session_waits_on_it() {
    rt().block_on(async {
        let f = Fixture::new();
        let (d, _c) = asking(&f);
        let options = json!([{ "label": "PR #9 を 0.11.0 で出す (Recommended)" }, { "label": "PR #8 を先に待つ" }]);
        let question = json!({ "question": QUESTION, "header": "版の番号", "options": options });
        let asks = json!([{ "kind": "question", "summary": QUESTION, "questions": [question] }]);
        assert_eq!(listed_asks(&d), asks);

        // Held through the hook.
        d.busy.asked.lock().unwrap().clear();
        let _hold = d
            .hold_hook(&hook(
                "PermissionRequest",
                json!({ "tool_name": "AskUserQuestion", "tool_input": question_input() }),
            ))
            .unwrap();
        assert_eq!(listed_asks(&d), asks);

        // On the screen only: its options are not known.
        d.busy.permissions.lock().unwrap().settle_session(SID);
        d.busy
            .asked
            .lock()
            .unwrap()
            .entry(SID.into())
            .or_default()
            .question_shown = Some((Some("どの案？".into()), 5));
        assert_eq!(listed_asks(&d), json!([{ "kind": "question", "summary": "どの案？" }]));
    });
}

#[test]
fn session_list_has_a_permission_and_a_plan_apart_from_a_question_with_what_each_is_for() {
    rt().block_on(async {
        let f = Fixture::new();
        let (d, _c) = asking(&f);
        d.busy.asked.lock().unwrap().clear();
        let mut holds = Vec::new();
        for (tool, input) in [
            ("Bash", json!({ "command": "rm -rf x" })),
            ("ExitPlanMode", json!({ "plan": "# 版を上げる\n\n1. 直す" })),
        ] {
            let payload = hook("PermissionRequest", json!({ "tool_name": tool, "tool_input": input }));
            holds.push(d.hold_hook(&payload).unwrap());
        }
        assert_eq!(
            listed_asks(&d),
            json!([
                { "kind": "permission", "summary": "rm -rf x", "toolName": "Bash" },
                { "kind": "plan", "summary": "版を上げる", "toolName": "ExitPlanMode" },
            ])
        );
    });
}

#[test]
fn session_list_has_nothing_asked_once_the_sessions_file_says_that_it_works_again() {
    rt().block_on(async {
        let f = Fixture::new();
        let (d, _c) = asking(&f);
        {
            let mut s = d.state.lock().unwrap();
            s.watching = true;
            s.tracked.get_mut(SID).unwrap().pid = Some(Int(own_pid()));
        }
        assert!(d.listed_now(false).await[0].get("asks").is_some());
        // No refresh has found it yet.
        f.status("busy");
        let listed = d.listed_now(false).await;
        assert_eq!((&listed[0]["status"], listed[0].get("asks")), (&json!("busy"), None));
        assert_eq!(info(&d).status, SessionStatus::Waiting);
    });
}

// ---- a permission dialog without a hook (permission-dialog.test.ts) ----

/// Claude Code 2.1.326's permission dialog for a command, while Claude has made two at once.
struct Dialog {
    cursor: usize,
    command: &'static str,
    open: bool,
    keys: Vec<String>,
    answered: Option<&'static str>,
    /// The command its dialog asks about once a key is pressed.
    after_key: Option<&'static str>,
    not_a_dialog: bool,
    /// No key reaches it.
    stuck: bool,
}

impl Fake for Dialog {
    fn key(&mut self, key: &str) {
        self.keys.push(key.into());
        if !self.open {
            return;
        }
        match key {
            "Up" => self.cursor = self.cursor.saturating_sub(1),
            "Down" => self.cursor = (self.cursor + 1).min(3),
            "Enter" | "Esc" => {
                self.answered = Some(if key == "Esc" {
                    "no"
                } else {
                    ["yes", "always", "auto", "no"][self.cursor]
                });
                self.open = false;
            }
            _ => {}
        }
        if let Some(c) = self.after_key {
            self.command = c;
        }
    }

    fn keys_fail(&mut self, _keys: &[&str]) -> bool {
        self.stuck
    }

    fn ansi(&mut self) -> String {
        if self.open {
            let d = dialog(self.cursor, self.command);
            return if self.not_a_dialog {
                d.replace("1. Yes", "1. Opus")
            } else {
                d
            };
        }
        [
            " ▐▛███▛█   Claude Code v2.1.326".to_string(),
            rule(),
            "❯ ".into(),
            rule(),
            "  ⏵⏵ auto mode on".into(),
            String::new(),
        ]
        .join("\n")
    }
}

fn open_call(id: &str, command: &str) -> OpenCall {
    OpenCall {
        tool_use_id: id.into(),
        name: "Bash".into(),
        input: json!({ "command": command }).as_object().unwrap().clone(),
        at: Some(5),
        cwd: Some("/w".into()),
    }
}

fn dialog_setup(f: &Fixture, cursor: usize) -> (Arc<Daemon>, Arc<Term<Dialog>>) {
    let c = Arc::new(Term(Mutex::new(Dialog {
        cursor,
        command: FIRST,
        open: true,
        keys: Vec::new(),
        answered: None,
        after_key: None,
        not_a_dialog: false,
        stuck: false,
    })));
    let d = f.daemon(c.clone(), "waiting");
    d.state.lock().unwrap().tracked.get_mut(SID).unwrap().waiting_for = Some("permission prompt".into());
    d.busy.asked.lock().unwrap().entry(SID.into()).or_default().open_calls =
        Some(vec![open_call("toolu_3", FIRST), open_call("toolu_4", SECOND)]);
    (d, c)
}

#[test]
fn the_open_call_is_shown_while_the_session_waits_on_a_permission_prompt_only_for_a_session_started_from_gasho() {
    rt().block_on(async {
        let f = Fixture::new();
        let (d, _c) = dialog_setup(&f, 0);
        let r = requests(&d).unwrap().remove(0);
        assert_eq!(r.id, "dialog:toolu_3");
        assert_eq!(r.tool_name, "Bash");
        assert_eq!(r.always, None);
        // Once the screen has been read, the call its dialog is about.
        d.note_dialog(SID, permission_dialog_text(&dialog(0, SECOND)), None);
        assert_eq!(requests(&d).unwrap()[0].id, "dialog:toolu_4");
        d.state.lock().unwrap().tracked.get_mut(SID).unwrap().waiting_for = Some("input needed".into());
        assert_eq!(requests(&d), None);
        d.state.lock().unwrap().tracked.get_mut(SID).unwrap().waiting_for = Some("permission prompt".into());
        d.managed().remove(SID);
        assert_eq!(requests(&d), None);
    });
}

#[test]
fn a_decision_this_version_does_not_know_allows_as_typescript_does() {
    rt().block_on(async {
        let f = Fixture::new();
        let (d, c) = dialog_setup(&f, 1);
        let r = answer(&d, "dialog:toolu_3", PermissionDecision::Unrecognized, None, None).await;
        assert!(r.ok, "{:?}", r.error);
        assert_eq!(c.0.lock().unwrap().keys, ["Up", "Enter"]);
        assert_eq!(c.0.lock().unwrap().answered, Some("yes"));
    });
}

#[test]
fn allowing_puts_the_cursor_on_yes_and_presses_enter() {
    rt().block_on(async {
        let f = Fixture::new();
        let (d, c) = dialog_setup(&f, 2);
        d.managed().get_mut(SID).unwrap().name = "許可を待つセッション".into();
        let r = answer(&d, "dialog:toolu_3", PermissionDecision::Allow, None, None).await;
        assert!(r.ok, "{:?}", r.error);
        crate::util::assert_logged(
            "許可を待つセッション: answered Claude Code's permission dialog (allow) by its keys",
            &format!("… ({SID}): answered Claude Code's permission dialog (allow) by its keys"),
        );
        assert_eq!(r.queued, None);
        assert_eq!(c.0.lock().unwrap().keys, ["Up", "Up", "Enter"]);
        assert_eq!(c.0.lock().unwrap().answered, Some("yes"));
    });
}

#[test]
fn denying_presses_esc_and_sends_a_message_given_as_the_next_message_other_answers_press_nothing() {
    rt().block_on(async {
        let f = Fixture::new();
        let (d, c) = dialog_setup(&f, 0);
        let err = |r: gasho_protocol::CommandResult| r.error.unwrap_or_default();
        assert!(
            err(answer(&d, "dialog:toolu_3", PermissionDecision::Always, None, None).await)
                .contains("今後も許可することはできません")
        );
        assert!(
            err(answer(&d, "dialog:toolu_0", PermissionDecision::Allow, None, None).await).contains("すでに答えられて")
        );
        c.0.lock().unwrap().not_a_dialog = true;
        assert!(
            err(answer(&d, "dialog:toolu_3", PermissionDecision::Allow, None, None).await)
                .contains("この確認は Gasho から答えられません。ターミナルか公式アプリで")
        );
        c.0.lock().unwrap().not_a_dialog = false;
        assert!(c.0.lock().unwrap().keys.is_empty());
        let r = answer(
            &d,
            "dialog:toolu_3",
            PermissionDecision::Deny,
            None,
            Some("先にテストを書いて"),
        )
        .await;
        assert!(r.ok);
        assert_eq!(r.queued, Some(true));
        assert_eq!(c.0.lock().unwrap().keys, ["Esc"]);
        assert_eq!(c.0.lock().unwrap().answered, Some("no"));
        assert_eq!(d.managed().pending(SID), 1);
    });
}

#[test]
fn nothing_is_pressed_while_the_dialog_is_about_another_call_than_the_cards() {
    rt().block_on(async {
        let f = Fixture::new();
        let (d, c) = dialog_setup(&f, 2);
        // The card shows the second call (the screen was read while its dialog was open); the terminal asks about the
        // first.
        d.note_dialog(SID, permission_dialog_text(&dialog(0, SECOND)), None);
        for decision in [PermissionDecision::Allow, PermissionDecision::Deny] {
            let r = answer(&d, "dialog:toolu_4", decision, None, None).await;
            assert!(r.error.unwrap().contains("この確認は Gasho から答えられません。"));
        }
        assert!(c.0.lock().unwrap().keys.is_empty());
        // While the cursor moves, the first is answered in the terminal and the second's dialog opens: Enter is not
        // pressed.
        d.note_dialog(SID, None, None);
        c.0.lock().unwrap().after_key = Some(SECOND);
        let r = answer(&d, "dialog:toolu_3", PermissionDecision::Allow, None, None).await;
        assert!(r.error.unwrap().contains("この確認は Gasho から答えられません。"));
        assert_eq!(c.0.lock().unwrap().keys, ["Up", "Up"]);
        assert_eq!(c.0.lock().unwrap().answered, None);
    });
}

#[test]
fn a_plan_approved_for_auto_mode_while_fast_mode_is_on_goes_on_asking_before_each_edit_and_says_why() {
    rt().block_on(async {
        let f = Fixture::new();
        let (d, _c) = dialog_setup(&f, 0);
        let plan = hook(
            "PermissionRequest",
            json!({ "tool_name": "ExitPlanMode", "tool_input": { "plan": "# Plan\n\n1. 直す" } }),
        );
        let approve = |d: &Arc<Daemon>, id: String| {
            let d = d.clone();
            async move {
                d.answer_permission(
                    "r1",
                    SID,
                    &id,
                    PermissionDecision::Allow,
                    None,
                    Some(gasho_protocol::PlanMode::Auto),
                    None,
                )
                .await
            }
        };
        let mode_of = |reply: Option<Value>| {
            reply.unwrap()["hookSpecificOutput"]["decision"]["updatedPermissions"][0]["mode"].clone()
        };
        let hold = d.hold_hook(&plan).unwrap();
        let r = approve(&d, requests(&d).unwrap()[0].id.clone()).await;
        assert_eq!((r.ok, r.warning), (true, None));
        assert_eq!(mode_of(hold.reply.await.unwrap()), "auto");
        d.state.lock().unwrap().tracked.get_mut(SID).unwrap().fast = Some(true);
        let hold = d.hold_hook(&plan).unwrap();
        let r = approve(&d, requests(&d).unwrap()[0].id.clone()).await;
        assert!(r.ok);
        assert_eq!(r.warning.as_deref(), Some(super::super::answering::PLAN_NOT_AUTO));
        assert_eq!(mode_of(hold.reply.await.unwrap()), "default");
    });
}

#[test]
fn a_permission_request_held_through_the_hook_is_answered_with_claude_codes_decision_and_let_go_when_answered_elsewhere()
 {
    rt().block_on(async {
        let f = Fixture::new();
        let (d, _c) = dialog_setup(&f, 0);
        let payload = hook(
            "PermissionRequest",
            json!({ "tool_name": "Bash", "tool_input": { "command": FIRST } }),
        );
        let hold = d.hold_hook(&payload).unwrap();
        // The request held is shown instead of the one from the transcript.
        let cards = requests(&d).unwrap();
        assert_eq!(cards.len(), 1);
        assert!(!cards[0].id.starts_with("dialog:"));
        let r = answer(&d, &cards[0].id, PermissionDecision::Allow, None, None).await;
        assert!(r.ok);
        assert_eq!(
            hold.reply.await.unwrap(),
            Some(json!({ "hookSpecificOutput": { "hookEventName": "PermissionRequest", "decision": { "behavior": "allow" } } }))
        );
        // Answered in the terminal: the call's PostToolUse lets go of it with no decision.
        let hold = d.hold_hook(&payload).unwrap();
        d.hook_seen(&hook(
            "PostToolUse",
            json!({ "tool_name": "Bash", "tool_input": { "command": FIRST } }),
        ));
        assert_eq!(hold.reply.await.unwrap(), None);
        // Claude Code gave up on it (the connection closed): it is dropped.
        let Hold { reply, dropped } = d.hold_hook(&payload).unwrap();
        assert!(d.busy.permissions.lock().unwrap().of(SID).is_some());
        drop(reply);
        (dropped.unwrap())();
        assert!(d.busy.permissions.lock().unwrap().of(SID).is_none());
        // The session's state: a request seen waiting and then not is let go of.
        let hold = d.hold_hook(&payload).unwrap();
        d.saw_status(SID, SessionStatus::Waiting);
        assert!(d.saw_status(SID, SessionStatus::Busy));
        assert_eq!(hold.reply.await.unwrap(), None);
    });
}

// ---- a permission dialog answered by its keys, whose hook comes as well (4rtofl/Gasho.Epic#2271) ----

/// A hook about a command, with the input Claude Code gives it: more than its dialog shows.
fn of_command(event: &str, command: &str) -> Value {
    hook(
        event,
        json!({ "tool_name": "Bash", "tool_input": { "command": command, "description": "Create a file" } }),
    )
}

/// The session's state as its file has it from now on, read as after a hook of its.
async fn state_read(f: &Fixture, d: &Arc<Daemon>, state: Value) {
    d.state.lock().unwrap().tracked.get_mut(SID).unwrap().pid = Some(Int(own_pid()));
    let mut file = json!({ "pid": own_pid(), "sessionId": SID });
    file.as_object_mut().unwrap().extend(state.as_object().unwrap().clone());
    f.registry(file);
    d.read_statuses(None).await;
}

/// The commands on the session's cards.
fn commands_asked(d: &Arc<Daemon>) -> Vec<String> {
    let cards = requests(d).unwrap_or_default();
    cards.into_iter().filter_map(|r| r.summary).collect()
}

/// The card comes from the transcript; the hook of its dialog comes just before the card is answered, and the dialog
/// closes before the session was read as waiting.
async fn answered_just_after_its_hook_came(decision: PermissionDecision, key: &str, then: &str) {
    let f = Fixture::new();
    let (d, c) = dialog_setup(&f, 0);
    let card = requests(&d).unwrap().remove(0).id;
    assert_eq!(card, "dialog:toolu_3");
    let mut hold = d.hold_hook(&of_command("PermissionRequest", FIRST)).unwrap();
    let r = answer(&d, &card, decision, None, None).await;
    assert!(r.ok, "{:?}", r.error);
    assert_eq!(c.0.lock().unwrap().keys, [key]);
    state_read(&f, &d, json!({ "status": then })).await;
    assert_eq!(requests(&d), None);
    // The keys answered: the hook decides nothing.
    assert_eq!(hold.reply.try_recv(), Ok(None));
}

#[test]
fn a_dialog_denied_by_its_keys_just_after_its_hook_came_leaves_no_card() {
    rt().block_on(answered_just_after_its_hook_came(
        PermissionDecision::Deny,
        "Esc",
        "idle",
    ));
}

#[test]
fn a_dialog_allowed_by_its_keys_just_after_its_hook_came_leaves_no_card() {
    rt().block_on(answered_just_after_its_hook_came(
        PermissionDecision::Allow,
        "Enter",
        "busy",
    ));
}

#[test]
fn a_hook_that_comes_just_after_its_dialog_was_answered_by_its_keys_leaves_no_card() {
    rt().block_on(async {
        for (decision, then) in [(PermissionDecision::Deny, "idle"), (PermissionDecision::Allow, "busy")] {
            let f = Fixture::new();
            let (d, _c) = dialog_setup(&f, 0);
            let r = answer(&d, "dialog:toolu_3", decision, None, None).await;
            assert!(r.ok, "{:?}", r.error);
            let mut late = d.hold_hook(&of_command("PermissionRequest", FIRST)).unwrap();
            state_read(&f, &d, json!({ "status": then })).await;
            assert_eq!(requests(&d), None, "{decision:?}");
            assert_eq!(late.reply.try_recv(), Ok(None), "{decision:?}");
        }
    });
}

#[test]
fn the_requests_that_come_after_a_dialog_was_answered_by_its_keys_stay_also_for_the_same_command_again() {
    rt().block_on(async {
        // The hook of the dialog answered came before the key, or never does.
        for came in [true, false] {
            let f = Fixture::new();
            let (d, _c) = dialog_setup(&f, 0);
            let _hold = came.then(|| d.hold_hook(&of_command("PermissionRequest", FIRST)).unwrap());
            // Claude asks for two at once: the other waits behind the dialog.
            let mut behind = d.hold_hook(&of_command("PermissionRequest", SECOND)).unwrap();
            let r = answer(&d, "dialog:toolu_3", PermissionDecision::Allow, None, None).await;
            assert!(r.ok, "{:?}", r.error);
            d.hook_seen(&of_command("PostToolUse", FIRST));
            // Claude goes on, and asks for the same command once more, and for another.
            let third = "touch third-ccc.txt";
            let mut after = Vec::new();
            for command in [FIRST, third] {
                d.hook_seen(&of_command("PreToolUse", command));
                after.push(d.hold_hook(&of_command("PermissionRequest", command)).unwrap());
            }
            let waiting = json!({ "status": "waiting", "waitingFor": "permission prompt" });
            state_read(&f, &d, waiting).await;
            assert_eq!(commands_asked(&d), [SECOND, FIRST, third], "came: {came}");
            // Each is answered through its hook.
            for hold in [&mut behind].into_iter().chain(&mut after) {
                assert!(hold.reply.try_recv().is_err(), "it still waits");
                let card = requests(&d).unwrap().remove(0).id;
                let r = answer(&d, &card, PermissionDecision::Allow, None, None).await;
                assert!(r.ok, "{:?}", r.error);
                let reply = hold.reply.try_recv().unwrap().unwrap();
                assert_eq!(reply["hookSpecificOutput"]["decision"]["behavior"], "allow");
            }
        }
    });
}

#[test]
fn of_the_same_request_made_twice_at_once_the_keys_of_its_dialog_answer_one() {
    rt().block_on(async {
        let f = Fixture::new();
        let (d, _c) = dialog_setup(&f, 0);
        let [mut first, mut second] = [(); 2].map(|()| d.hold_hook(&of_command("PermissionRequest", FIRST)).unwrap());
        let r = answer(&d, "dialog:toolu_3", PermissionDecision::Allow, None, None).await;
        assert!(r.ok, "{:?}", r.error);
        assert_eq!(first.reply.try_recv(), Ok(None));
        assert!(second.reply.try_recv().is_err(), "it still waits");
        assert_eq!(commands_asked(&d), [FIRST]);
    });
}

#[test]
fn a_dialog_whose_keys_could_not_be_pressed_keeps_its_card_whenever_its_hook_comes() {
    rt().block_on(async {
        for before in [true, false] {
            let f = Fixture::new();
            let (d, c) = dialog_setup(&f, 0);
            c.0.lock().unwrap().stuck = true;
            let hook = of_command("PermissionRequest", FIRST);
            let early = before.then(|| d.hold_hook(&hook).unwrap());
            let r = answer(&d, "dialog:toolu_3", PermissionDecision::Deny, None, None).await;
            assert!(r.error.unwrap().contains("答えを送れませんでした"));
            let mut hold = early.unwrap_or_else(|| d.hold_hook(&hook).unwrap());
            assert!(hold.reply.try_recv().is_err(), "it still waits");
            assert!(!requests(&d).unwrap()[0].id.starts_with("dialog:"));
        }
    });
}

async fn until(what: &str, f: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !f() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        sleep(20).await;
    }
}

// 4rtofl/Gasho.Epic#36
#[test]
fn hooks_have_the_states_and_the_screens_read_again_and_claude_agents_only_when_a_session_starts_or_ends() {
    rt().block_on(async {
        let f = Fixture::new();
        let (d, c) = dialog_setup(&f, 0);
        c.0.lock().unwrap().command = SECOND;
        d.state.lock().unwrap().tracked.get_mut(SID).unwrap().pid = Some(Int(own_pid()));
        // The calls dialog_setup has open, as the transcript that the states read again follow has them.
        let dir = f.claude_dir.join("projects").join("p");
        std::fs::create_dir_all(&dir).unwrap();
        let calls = [("toolu_3", FIRST), ("toolu_4", SECOND)].map(|(id, command)| {
            let call = json!({ "type": "tool_use", "id": id, "name": "Bash", "input": { "command": command } });
            format!("{}\n", json!({ "type": "assistant", "message": { "content": [call] } }))
        });
        std::fs::write(dir.join(format!("{SID}.jsonl")), calls.concat()).unwrap();
        d.start_refreshing();
        let status = || info(&d).status;
        // A working session sends hooks for every tool call.
        f.registry(json!({ "pid": own_pid(), "sessionId": SID, "status": "busy" }));
        for i in 0..20 {
            let call = json!({ "tool_name": "Bash", "tool_use_id": format!("toolu_{i}") });
            d.on_hook(&hook("PreToolUse", call.clone()));
            d.on_hook(&hook("PostToolUse", call));
            sleep(20).await;
        }
        until("the state in the file", || status() == SessionStatus::Busy).await;
        // The permission dialog it opens is read from the screen.
        f.registry(
            json!({ "pid": own_pid(), "sessionId": SID, "status": "waiting", "waitingFor": "permission prompt" }),
        );
        d.on_hook(&hook(
            "Notification",
            json!({ "message": "Claude needs your permission to use Bash" }),
        ));
        until("the dialog on the screen", || {
            requests(&d).is_some_and(|r| r[0].id == "dialog:toolu_4")
        })
        .await;
        assert_eq!(f.agents_runs(), 0);

        d.on_hook(&hook("SessionEnd", json!({ "reason": "other" })));
        until("the list after SessionEnd", || f.agents_runs() == 1).await;
        // /clear: the session's file names another conversation. The list is read once for it.
        f.registry(json!({ "pid": own_pid(), "sessionId": "after-clear", "status": "idle" }));
        d.on_hook(&hook("UserPromptSubmit", json!({})));
        until("the list after /clear", || f.agents_runs() == 2).await;
        for _ in 0..5 {
            d.on_hook(&hook("PreToolUse", json!({ "tool_name": "Bash" })));
            sleep(150).await;
        }
        assert_eq!(f.agents_runs(), 2);
    });
}

// ---- the screens read by a refresh ----

/// Terminals by name, each with its own screen. A stopped one (its host stopped with SIGSTOP) never answers.
#[derive(Default)]
struct Screens {
    shown: Mutex<HashMap<String, String>>,
    stopped: Mutex<HashSet<String>>,
    /// How often each terminal was asked for its screen.
    asked: Mutex<HashMap<String, usize>>,
}

impl Screens {
    fn show(&self, terminal: &str, screen: &str) {
        self.shown.lock().unwrap().insert(terminal.into(), screen.into());
    }

    fn asked(&self, terminal: &str) -> usize {
        self.asked.lock().unwrap().get(terminal).copied().unwrap_or(0)
    }
}

impl SessionTerminal for Screens {
    fn start(&self, _: TerminalStart) -> BoxFuture<'_, Result<i64, String>> {
        Box::pin(async { Err("no".to_string()) })
    }

    fn screen<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<Screen, String>> {
        *self.asked.lock().unwrap().entry(name.into()).or_default() += 1;
        if self.stopped.lock().unwrap().contains(name) {
            return Box::pin(std::future::pending());
        }
        let s = read_screen(&self.shown.lock().unwrap()[name]);
        Box::pin(async move { Ok(s) })
    }

    fn keys<'a>(&'a self, _: &'a str, _: &'a [&'a str]) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    fn paste<'a>(&'a self, _: &'a str, _: &'a str) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    fn kill<'a>(&'a self, _: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }

    fn live(&self) -> BoxFuture<'_, indexmap::IndexMap<String, HostHello>> {
        Box::pin(async { indexmap::IndexMap::new() })
    }

    fn zellij_sessions(&self) -> BoxFuture<'_, HashSet<String>> {
        Box::pin(async { HashSet::new() })
    }

    fn use_zellij(&self, _: &str) {}
}

fn dialog_of(d: &Arc<Daemon>, id: &str) -> Option<crate::dialogs::DialogText> {
    d.busy.asked.lock().unwrap().get(id).and_then(|a| a.dialog.clone())
}

#[test]
fn a_terminal_that_does_not_answer_keeps_the_dialog_it_showed_last_and_holds_up_no_other_sessions_screen() {
    rt().block_on(async {
        let f = Fixture::new();
        let folder = f.dir.to_string_lossy().into_owned();
        let other = "11111111-2222-3333-4444-666666666666";
        let idle = format!("{}\n❯ \n{}\n", rule(), rule());
        let screens = Arc::new(Screens::default());
        screens.show("z", &dialog(0, FIRST));
        screens.show("y", &idle);
        let d = f.daemon(screens.clone(), "waiting");
        d.managed()
            .add(ManagedSession::new(other, "y", own_pid(), &folder, "other"));
        d.state
            .lock()
            .unwrap()
            .tracked
            .insert(other.into(), super::super::new_session_for_tests(other, &folder));
        d.read_managed_screens().await;
        let shown = dialog_of(&d, SID);
        assert!(shown.is_some());
        assert_eq!(dialog_of(&d, other), None);

        // The first session's terminal stops; meanwhile its dialog closes, and the other session opens one.
        screens.stopped.lock().unwrap().insert("z".into());
        screens.show("z", &idle);
        screens.show("y", &dialog(0, SECOND));
        tokio::time::timeout(Duration::from_secs(5), d.read_managed_screens())
            .await
            .expect("the screens are read without waiting for the stopped terminal");
        assert_eq!(dialog_of(&d, SID), shown);
        assert!(dialog_of(&d, other).is_some());

        // Once it answers again, its screen is read.
        screens.stopped.lock().unwrap().clear();
        d.read_managed_screens().await;
        assert_eq!(dialog_of(&d, SID), None);
    });
}

/// The card of a session's permission request, as the sessions sent show it.
fn card_of(d: &Arc<Daemon>, id: &str) -> Option<String> {
    let mut list = vec![d.state.lock().unwrap().tracked[id].clone()];
    d.with_permission_requests(&mut list);
    list.remove(0).permission_requests.map(|r| r[0].id.clone())
}

// 4rtofl/Gasho.Epic#913
#[test]
fn a_hook_has_only_its_sessions_screen_read_again_and_another_sessions_dialog_shows_at_the_next_read_of_all() {
    rt().block_on(async {
        let f = Fixture::new();
        let folder = f.dir.to_string_lossy().into_owned();
        let other = "11111111-2222-3333-4444-666666666666";
        let idle = format!("{}\n❯ \n{}\n", rule(), rule());
        let screens = Arc::new(Screens::default());
        screens.show("z", &idle);
        screens.show("y", &idle);
        let d = f.daemon(screens.clone(), "busy");
        d.state.lock().unwrap().tracked.get_mut(SID).unwrap().pid = Some(Int(own_pid()));
        f.registry(json!({ "pid": own_pid(), "sessionId": SID, "status": "busy" }));
        // B waits on a permission prompt; no hook of its comes.
        d.managed()
            .add(ManagedSession::new(other, "y", own_pid(), &folder, "other"));
        let mut b = super::super::new_session_for_tests(other, &folder);
        b.status = SessionStatus::Waiting;
        b.waiting_for = Some("permission prompt".into());
        d.state.lock().unwrap().tracked.insert(other.into(), b);
        for id in [SID, other] {
            d.busy.asked.lock().unwrap().entry(id.into()).or_default().open_calls =
                Some(vec![open_call("toolu_3", FIRST), open_call("toolu_4", SECOND)]);
        }
        // The calls open, as the transcript that A's state read again follows has them.
        let dir = f.claude_dir.join("projects").join("p");
        std::fs::create_dir_all(&dir).unwrap();
        let calls = [("toolu_3", FIRST), ("toolu_4", SECOND)].map(|(id, command)| {
            let call = json!({ "type": "tool_use", "id": id, "name": "Bash", "input": { "command": command } });
            format!("{}\n", json!({ "type": "assistant", "message": { "content": [call] } }))
        });
        std::fs::write(dir.join(format!("{SID}.jsonl")), calls.concat()).unwrap();
        d.start_refreshing();
        // A works: a hook for every tool call, several a second.
        let work = |d: Arc<Daemon>| async move {
            for i in 0..8 {
                let call = json!({ "tool_name": "Bash", "tool_use_id": format!("toolu_{i}") });
                d.on_hook(&hook("PreToolUse", call.clone()));
                d.on_hook(&hook("PostToolUse", call));
                sleep(150).await;
            }
        };
        work(d.clone()).await;
        until("A's screen read after its hooks", || screens.asked("z") >= 4).await;
        // B's dialog shows on its screen only: its screen is not read for A's hooks.
        screens.show("y", &dialog(0, SECOND));
        work(d.clone()).await;
        sleep(300).await;
        assert_eq!(screens.asked("y"), 0);
        assert_ne!(card_of(&d, other).as_deref(), Some("dialog:toolu_4"));
        // The read of all of them (every 3 s) shows it.
        d.read_states_soon(None);
        until("B's dialog", || card_of(&d, other).as_deref() == Some("dialog:toolu_4")).await;
        assert_eq!(screens.asked("y"), 1);

        // A's permission dialog is read from its screen after its hook, as before (4rtofl/Gasho.Epic#36).
        f.registry(
            json!({ "pid": own_pid(), "sessionId": SID, "status": "waiting", "waitingFor": "permission prompt" }),
        );
        screens.show("z", &dialog(0, SECOND));
        d.on_hook(&hook(
            "Notification",
            json!({ "message": "Claude needs your permission to use Bash" }),
        ));
        until("A's dialog", || card_of(&d, SID).as_deref() == Some("dialog:toolu_4")).await;
        sleep(300).await;
        assert_eq!(screens.asked("y"), 1);
        assert_eq!(f.agents_runs(), 0);
    });
}

// 4rtofl/Gasho.Epic#913
#[test]
fn a_read_of_one_sessions_state_keeps_what_another_sessions_file_said_of_clear_and_the_list_is_not_read_again() {
    rt().block_on(async {
        let f = Fixture::new();
        let folder = f.dir.to_string_lossy().into_owned();
        let screens = Arc::new(Screens::default());
        screens.show("z", &format!("{}\n❯ \n{}\n", rule(), rule()));
        let d = f.daemon(screens, "busy");
        d.state.lock().unwrap().tracked.get_mut(SID).unwrap().pid = Some(Int(own_pid()));
        f.registry(json!({ "pid": own_pid(), "sessionId": SID, "status": "busy" }));
        // B, started outside Gasho, went on with another conversation (/clear): its file names that one.
        let (other, other_pid) = ("11111111-2222-3333-4444-666666666666", 4_000_000);
        let mut b = super::super::new_session_for_tests(other, &folder);
        b.pid = Some(Int(other_pid));
        d.state.lock().unwrap().tracked.insert(other.into(), b);
        std::fs::write(
            f.claude_dir.join("sessions").join(format!("{other_pid}.json")),
            json!({ "pid": other_pid, "sessionId": "after-clear", "status": "idle" }).to_string(),
        )
        .unwrap();
        d.start_refreshing();
        d.read_states_soon(None);
        until("the list after B's /clear", || f.agents_runs() == 1).await;
        // A's hooks have A's state read only; the next read of all of them still knows B's.
        for i in 0..5 {
            let call = json!({ "tool_name": "Bash", "tool_use_id": format!("toolu_{i}") });
            d.on_hook(&hook("PostToolUse", call));
            sleep(150).await;
        }
        d.read_states_soon(None);
        sleep(300).await;
        d.on_hook(&hook("PostToolUse", json!({ "tool_name": "Bash" })));
        sleep(300).await;
        d.read_states_soon(None);
        sleep(300).await;
        assert_eq!(f.agents_runs(), 1);
    });
}

// ---- stopping work in the background (background.test.ts) ----

#[derive(Clone)]
struct FakeTask {
    id: &'static str,
    kind: BackgroundTaskKind,
    label: &'static str,
    running: bool,
}

fn shell(id: &'static str, label: &'static str) -> FakeTask {
    FakeTask {
        id,
        kind: BackgroundTaskKind::Shell,
        label,
        running: true,
    }
}

fn agent(id: &'static str, label: &'static str) -> FakeTask {
    FakeTask {
        id,
        kind: BackgroundTaskKind::Agent,
        label,
        running: true,
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Prompt,
    List,
    Details,
}

#[derive(Clone, Copy, PartialEq)]
enum Focus {
    Box,
    Item,
    Agents,
}

/// Claude Code's prompt box, its footer and its list of background tasks, as far as the daemon drives them: as
/// 2.1.325 draws the list, or as 2.1.331 does.
struct Background {
    v331: bool,
    tasks: Vec<FakeTask>,
    /// Claude's turn runs (the footer then says "esc to interrupt").
    turn: bool,
    box_text: String,
    mode: Mode,
    focus: Focus,
    cursor: usize,
    /// Once x has stopped a task in the list, the next x goes to that task (and does nothing) until the cursor moves.
    stale: bool,
    details_of: usize,
    /// The next call that presses this key fails, and the key does not reach the pane.
    lost_key: Option<&'static str>,
    /// What would have done harm: keys that reached the prompt box when they were not meant for it.
    harm: Vec<String>,
    submitted: Vec<String>,
    stopped: Vec<&'static str>,
}

impl Background {
    fn new(tasks: Vec<FakeTask>) -> Background {
        Background {
            v331: false,
            tasks,
            turn: false,
            box_text: String::new(),
            mode: Mode::Prompt,
            focus: Focus::Box,
            cursor: 0,
            stale: false,
            details_of: 0,
            lost_key: None,
            harm: Vec::new(),
            submitted: Vec::new(),
            stopped: Vec::new(),
        }
    }

    fn active(&self) -> Vec<FakeTask> {
        self.tasks.iter().filter(|t| t.running).cloned().collect()
    }

    /// The tasks that run in the list's order: the shells, then the agents.
    fn order(&self) -> Vec<FakeTask> {
        let a = self.active();
        let mut o: Vec<FakeTask> = a
            .iter()
            .filter(|t| t.kind == BackgroundTaskKind::Shell)
            .cloned()
            .collect();
        o.extend(a.iter().filter(|t| t.kind == BackgroundTaskKind::Agent).cloned());
        o
    }

    fn stop(&mut self, id: &'static str, close: bool) {
        if let Some(t) = self.tasks.iter_mut().find(|t| t.id == id) {
            t.running = false;
        }
        self.stopped.push(id);
        if close {
            self.mode = Mode::Prompt;
        }
        self.cursor = self.cursor.min(self.order().len());
    }

    fn open_tasks(&mut self) {
        self.focus = Focus::Box;
        self.stale = false;
        self.mode = if self.active().len() == 1 {
            Mode::Details
        } else {
            Mode::List
        };
        self.cursor = 0;
        self.details_of = 0;
    }

    fn prompt_key(&mut self, k: &str) {
        let shells = self
            .active()
            .iter()
            .filter(|t| t.kind == BackgroundTaskKind::Shell)
            .count();
        let agents = self
            .active()
            .iter()
            .filter(|t| t.kind == BackgroundTaskKind::Agent)
            .count();
        match k {
            "Enter" => {
                if self.focus == Focus::Item {
                    return self.open_tasks();
                }
                if self.focus == Focus::Agents {
                    return self.harm.push("Enter on the row of subagents".into());
                }
                if self.box_text == "/tasks" {
                    self.box_text.clear();
                    if self.turn {
                        return self.harm.push("/tasks while the turn runs".into());
                    }
                    return self.open_tasks();
                }
                if self.box_text.is_empty() {
                    self.harm.push("Enter on the prompt box".into());
                } else {
                    self.submitted.push(std::mem::take(&mut self.box_text));
                }
            }
            "Down" => {
                if !self.box_text.is_empty() {
                    return;
                }
                if shells > 0 {
                    self.focus = Focus::Item;
                } else if agents > 0 {
                    self.focus = Focus::Agents;
                }
            }
            "Up" => {
                if self.focus != Focus::Box {
                    self.focus = Focus::Box;
                } else {
                    self.harm.push("↑ on the prompt box".into());
                }
            }
            "Esc" => self.harm.push("Esc on the prompt box".into()),
            "Ctrl u" | "Backspace" => self.box_text.clear(),
            k => self.harm.push(format!("{k} typed into the prompt box")),
        }
    }

    fn head(&self) -> Vec<String> {
        vec![
            "● launched".into(),
            if self.turn {
                "✻ Working… (5s · ↓ 1.2k tokens)".into()
            } else if self.active().iter().any(|t| t.kind == BackgroundTaskKind::Agent) {
                "✻ Waiting for 1 background agent to finish".into()
            } else {
                "✻ Baked for 2s · done 4:11 PM".into()
            },
        ]
    }

    fn list(&self) -> Vec<String> {
        let order = self.order();
        let shells: Vec<&FakeTask> = order.iter().filter(|t| t.kind == BackgroundTaskKind::Shell).collect();
        let agents: Vec<&FakeTask> = order.iter().filter(|t| t.kind == BackgroundTaskKind::Agent).collect();
        let plural = |n: usize| if n > 1 { "s" } else { "" };
        let mut groups = Vec::new();
        if !shells.is_empty() {
            groups.push(("Shells", shells.clone()));
        }
        if !agents.is_empty() {
            groups.push((
                if self.v331 { "Background agents" } else { "Local agents" },
                agents.clone(),
            ));
        }
        let at = |t: &FakeTask| order.iter().position(|x| x.id == t.id).unwrap();
        let mark = |t: &FakeTask| if at(t) == self.cursor { "❯" } else { " " };
        if !self.v331 {
            let mut summary = Vec::new();
            if !shells.is_empty() {
                summary.push(format!("{} active shell{}", shells.len(), plural(shells.len())));
            }
            if !agents.is_empty() {
                summary.push(format!("{} active agent{}", agents.len(), plural(agents.len())));
            }
            let summary = if order.is_empty() {
                "No tasks currently running".to_string()
            } else {
                summary.join(" · ")
            };
            let mut lines = vec!["  Background".to_string(), format!("  {summary}")];
            for (name, list) in &groups {
                if groups.len() > 1 {
                    lines.push(format!("    {name} ({})", list.len()));
                }
                for t in list {
                    lines.push(format!("  {} ● {:<16}   running", mark(t), t.label));
                }
            }
            lines.push(format!(
                "  {}   Earlier in this session (0)",
                if self.cursor == order.len() { "❯" } else { " " }
            ));
            lines.push("  ↑/↓ to select · Enter to view · x to stop ·".into());
            lines.push("  Esc to close".into());
            let mut out = vec![rule()];
            out.extend(lines);
            return out;
        }
        let ended: Vec<&FakeTask> = self.tasks.iter().filter(|t| !t.running).collect();
        let mut summary = Vec::new();
        if !shells.is_empty() {
            summary.push(format!("{} shell{}", shells.len(), plural(shells.len())));
        }
        if !agents.is_empty() {
            summary.push(format!("{} background agent{}", agents.len(), plural(agents.len())));
        }
        let summary = summary.join(" · ");
        let mut lines = vec![
            "▔".repeat(50),
            "  Background".to_string(),
            if summary.is_empty() {
                String::new()
            } else {
                format!("  {summary}")
            },
            String::new(),
        ];
        if summary.is_empty() && ended.is_empty() {
            lines.extend(["  No tasks currently running".to_string(), String::new()]);
        }
        for (name, list) in &groups {
            if groups.len() > 1 || !ended.is_empty() {
                lines.push(format!("    {name}"));
            }
            for t in list {
                lines.push(format!("  {} ● {}   running", mark(t), t.label));
            }
            lines.push(String::new());
        }
        if !ended.is_empty() {
            lines.push("    Completed".into());
            for t in &ended {
                let state = if t.kind == BackgroundTaskKind::Agent {
                    "done"
                } else {
                    "killed"
                };
                lines.push(format!("    ✔ {}   {state}", t.label));
            }
            lines.push(String::new());
        }
        let away = self.cursor == order.len();
        lines.push(format!(
            "  {}   Earlier in this session (0)",
            if away { "❯" } else { " " }
        ));
        lines.push(String::new());
        lines.push(if away {
            if order.is_empty() {
                "  Esc to close".into()
            } else {
                "  ↑/↓ to navigate · Esc to close".into()
            }
        } else {
            "  x to stop · Enter to view · Esc to close".into()
        });
        lines
    }

    fn prompt(&self) -> Vec<String> {
        let shells = self
            .active()
            .iter()
            .filter(|t| t.kind == BackgroundTaskKind::Shell)
            .count();
        let agents: Vec<FakeTask> = self
            .active()
            .into_iter()
            .filter(|t| t.kind == BackgroundTaskKind::Agent)
            .collect();
        let item = if shells > 0 {
            format!("{shells} shell{}", if shells > 1 { "s" } else { "" })
        } else {
            String::new()
        };
        let mut footer = vec!["  ⏵⏵ auto mode on".to_string()];
        if !item.is_empty() {
            footer.push(if self.focus == Focus::Item {
                format!("\x1b[7m{item}\x1b[27m")
            } else {
                item
            });
        }
        footer.push(
            if self.turn {
                "esc to interrupt"
            } else if self.focus == Focus::Item {
                "Enter to view tasks"
            } else {
                "↓ to manage"
            }
            .into(),
        );
        let mut lines = vec![
            rule(),
            if self.box_text.is_empty() {
                "❯ \x1b[2mstop the polling loop\x1b[22m".to_string()
            } else {
                format!("❯ {}", self.box_text)
            },
            rule(),
            footer.join(" · "),
        ];
        if !agents.is_empty() {
            lines.push(
                if self.focus == Focus::Agents {
                    "❯ ● main"
                } else {
                    "  ● main"
                }
                .into(),
            );
            for a in &agents {
                lines.push(format!("  ◯ general-purpose  {}… 7s", &a.label[..6]));
            }
        }
        lines
    }
}

impl Fake for Background {
    fn key(&mut self, k: &str) {
        match self.mode {
            Mode::Prompt => self.prompt_key(k),
            Mode::Details => {
                let t = self.active().get(self.details_of).cloned();
                match k {
                    "Left" => {
                        self.mode = Mode::List;
                        self.cursor = self.details_of;
                    }
                    "x" => {
                        if let Some(t) = t {
                            self.stop(t.id, true);
                        }
                    }
                    "Esc" | "Enter" | " " => self.mode = Mode::Prompt,
                    _ => {}
                }
            }
            Mode::List => {
                let order = self.order();
                let rows = order.len() + 1;
                if k == "Up" || k == "Down" {
                    self.stale = false;
                }
                match k {
                    "Up" => self.cursor = self.cursor.saturating_sub(1),
                    "Down" => self.cursor = (self.cursor + 1).min(rows - 1),
                    "Esc" => self.mode = Mode::Prompt,
                    "x" => {
                        if let Some(t) = order.get(self.cursor)
                            && !self.stale
                        {
                            self.stop(t.id, false);
                            self.stale = true;
                        }
                    }
                    "Enter" if self.cursor < order.len() => {
                        self.mode = Mode::Details;
                        self.details_of = self.cursor;
                    }
                    _ => {}
                }
            }
        }
    }

    fn paste(&mut self, text: &str) {
        if self.mode != Mode::Prompt {
            return self.harm.push(format!("paste into the list: {text}"));
        }
        self.box_text.push_str(text);
    }

    fn keys_fail(&mut self, keys: &[&str]) -> bool {
        let lost = self.lost_key.is_some_and(|k| keys.contains(&k));
        if lost {
            self.lost_key = None;
        }
        lost
    }

    fn ansi(&mut self) -> String {
        let mut lines = self.head();
        match self.mode {
            Mode::Details => {
                let label = self.active().get(self.details_of).map_or("", |t| t.label);
                lines.extend([
                    rule(),
                    "  Shell details".into(),
                    "  Status:   running".into(),
                    format!("  Command:  {label}"),
                    "  ← to go back · Esc/Enter/Space to close · x to".into(),
                    "  stop".into(),
                ]);
            }
            Mode::List => lines.extend(self.list()),
            Mode::Prompt => lines.extend(self.prompt()),
        }
        lines.join("\n")
    }
}

fn background(f: &Fixture, b: Background, status: &str) -> (Arc<Daemon>, Arc<Term<Background>>) {
    let tasks: Vec<BackgroundTask> = b
        .tasks
        .iter()
        .map(|t| BackgroundTask {
            id: t.id.into(),
            kind: t.kind,
            title: if t.kind == BackgroundTaskKind::Agent {
                t.label.into()
            } else {
                format!("run {}", t.id)
            },
            command: (t.kind == BackgroundTaskKind::Shell).then(|| t.label.into()),
            started_at: Some(Int(2)),
        })
        .collect();
    let c = Arc::new(Term(Mutex::new(b)));
    let d = f.daemon(c.clone(), status);
    d.state.lock().unwrap().tracked.get_mut(SID).unwrap().background = Some(tasks);
    (d, c)
}

fn ok(r: &gasho_protocol::CommandResult) -> bool {
    r.ok && r.error.is_none() && r.warning.is_none()
}

#[test]
fn stopping_one_shell_tasks_once_claudes_turn_has_ended_the_cursor_on_its_row_x_then_esc_closes_the_list() {
    rt().block_on(async {
        let f = Fixture::new();
        let b = Background::new(vec![
            shell("b1", "npm run dev"),
            shell("b2", "until gh run list --workflow release.yml; do sleep 60; done"),
        ]);
        let (d, c) = background(&f, b, "idle");
        let r = d.stop_tasks(SID, Some("b2"), None).await;
        assert!(ok(&r), "{r:?}");
        let s = c.0.lock().unwrap();
        assert_eq!(s.stopped, ["b2"]);
        assert!(s.mode == Mode::Prompt);
        assert!(s.harm.is_empty(), "{:?}", s.harm);
        assert!(s.submitted.is_empty());
    });
}

#[test]
fn stopping_all_of_it_a_shell_and_a_subagent() {
    rt().block_on(async {
        let f = Fixture::new();
        let b = Background::new(vec![shell("b1", "sleep 900"), agent("a1", "copyright reader")]);
        let (d, c) = background(&f, b, "busy");
        let r = d.stop_tasks(SID, None, None).await;
        assert!(ok(&r), "{r:?}");
        let s = c.0.lock().unwrap();
        let mut stopped = s.stopped.clone();
        stopped.sort();
        assert_eq!(stopped, ["a1", "b1"]);
        assert!(s.mode == Mode::Prompt);
        assert!(s.harm.is_empty(), "{:?}", s.harm);
    });
}

#[test]
fn one_task_alone_opens_in_its_own_view_x_there_stops_it_and_closes_it() {
    rt().block_on(async {
        let f = Fixture::new();
        let (d, c) = background(&f, Background::new(vec![shell("b1", "sleep 900")]), "idle");
        assert!(ok(&d.stop_tasks(SID, Some("b1"), None).await));
        let s = c.0.lock().unwrap();
        assert_eq!(s.stopped, ["b1"]);
        assert!(s.mode == Mode::Prompt);
        assert!(s.harm.is_empty(), "{:?}", s.harm);
    });
}

#[test]
fn while_claudes_turn_runs_down_and_enter_only_once_the_item_for_the_tasks_has_the_keys() {
    rt().block_on(async {
        let f = Fixture::new();
        let mut b = Background::new(vec![shell("b1", "sleep 900"), shell("b2", "npm run dev")]);
        b.turn = true;
        let (d, c) = background(&f, b, "busy");
        assert!(ok(&d.stop_tasks(SID, Some("b1"), None).await));
        let s = c.0.lock().unwrap();
        assert_eq!(s.stopped, ["b1"]);
        assert!(s.harm.is_empty(), "{:?}", s.harm);
    });
}

#[test]
fn while_claudes_turn_runs_with_only_subagents_down_goes_to_their_row_up_gives_the_keys_back_and_nothing_is_pressed() {
    rt().block_on(async {
        let f = Fixture::new();
        let mut b = Background::new(vec![agent("a1", "copyright reader")]);
        b.turn = true;
        let (d, c) = background(&f, b, "busy");
        let r = d.stop_tasks(SID, Some("a1"), None).await;
        assert!(!r.ok);
        assert!(r.error.unwrap().contains("作業中"));
        let s = c.0.lock().unwrap();
        assert!(s.focus == Focus::Box);
        assert!(s.stopped.is_empty());
        assert!(s.harm.is_empty(), "{:?}", s.harm);
    });
}

#[test]
fn text_in_the_prompt_box_is_left_alone_nothing_is_stopped() {
    rt().block_on(async {
        let f = Fixture::new();
        let mut b = Background::new(vec![shell("b1", "sleep 900")]);
        b.box_text = "書きかけ".into();
        let (d, c) = background(&f, b, "idle");
        assert!(!d.stop_tasks(SID, Some("b1"), None).await.ok);
        let s = c.0.lock().unwrap();
        assert_eq!(s.box_text, "書きかけ");
        assert!(s.stopped.is_empty());
        assert!(s.harm.is_empty(), "{:?}", s.harm);
    });
}

#[test]
fn a_task_the_list_does_not_show_is_not_stopped_in_its_place() {
    rt().block_on(async {
        let f = Fixture::new();
        let b = Background::new(vec![shell("b1", "npm run dev"), shell("b2", "sleep 900")]);
        let (d, c) = background(&f, b, "idle");
        d.state
            .lock()
            .unwrap()
            .tracked
            .get_mut(SID)
            .unwrap()
            .background
            .as_mut()
            .unwrap()
            .push(BackgroundTask {
                id: "b3".into(),
                kind: BackgroundTaskKind::Shell,
                title: "gone".into(),
                command: Some("pnpm exec wrangler tail".into()),
                started_at: Some(Int(2)),
            });
        assert!(!d.stop_tasks(SID, Some("b3"), None).await.ok);
        let s = c.0.lock().unwrap();
        assert!(s.stopped.is_empty());
        assert!(s.mode == Mode::Prompt);
        assert!(s.harm.is_empty(), "{:?}", s.harm);
    });
}

#[test]
fn stopping_claude_one_esc_and_a_second_stop_right_after_sends_none() {
    rt().block_on(async {
        let f = Fixture::new();
        let mut b = Background::new(Vec::new());
        b.turn = true;
        let (d, c) = background(&f, b, "busy");
        assert!(ok(&d.interrupt(SID).await));
        assert!(ok(&d.interrupt(SID).await));
        sleep(50).await;
        assert!(ok(&d.interrupt(SID).await));
        // The one Esc reached the prompt box, as it is meant to (the fake counts any Esc there).
        assert_eq!(c.0.lock().unwrap().harm, ["Esc on the prompt box"]);
    });
}

// 4rtofl/Gasho.Epic#1749: the reasons are in the source as they are said, one to a line.
#[test]
fn every_reason_an_answer_is_refused_for_is_two_sentences_at_most_and_does_not_call_the_terminal_a_device() {
    let source = include_str!("../answering.rs");
    for line in source.lines().filter(|l| !l.trim_start().starts_with("//")) {
        assert!(!line.contains("端末"), "{line}");
        assert!(line.matches('。').count() <= 2, "{line}");
    }
}

// 4rtofl/Gasho.Daemon#445: a stop that failed is not one just made.
#[test]
fn a_stop_refused_for_text_in_the_prompt_box_stops_the_subagents_when_asked_for_again_at_once() {
    rt().block_on(async {
        let f = Fixture::new();
        let mut b = Background::new(vec![agent("a1", "copyright reader")]);
        b.box_text = "書きかけ".into();
        let (d, c) = background(&f, b, "busy");
        let r = d.interrupt(SID).await;
        assert!(!r.ok);
        assert!(r.error.unwrap().contains("書きかけ"));
        {
            let mut s = c.0.lock().unwrap();
            assert!(s.stopped.is_empty());
            s.box_text.clear();
        }
        let r = d.interrupt(SID).await;
        assert!(ok(&r), "{r:?}");
        let s = c.0.lock().unwrap();
        assert_eq!(s.stopped, ["a1"]);
        assert!(s.harm.is_empty(), "{:?}", s.harm);
    });
}

#[test]
fn a_stop_that_failed_in_the_list_of_background_tasks_closes_it_and_stops_them_when_asked_for_again_at_once() {
    rt().block_on(async {
        let f = Fixture::new();
        let mut b = Background::new(vec![agent("a1", "copyright reader")]);
        b.lost_key = Some("x");
        let (d, c) = background(&f, b, "busy");
        assert!(!d.interrupt(SID).await.ok);
        {
            let s = c.0.lock().unwrap();
            assert!(s.stopped.is_empty());
            // Left open, the next stop would only close it.
            assert!(s.mode == Mode::Prompt);
        }
        let r = d.interrupt(SID).await;
        assert!(ok(&r), "{r:?}");
        let s = c.0.lock().unwrap();
        assert_eq!(s.stopped, ["a1"]);
        assert!(s.mode == Mode::Prompt);
        assert!(s.harm.is_empty(), "{:?}", s.harm);
    });
}

#[test]
fn an_esc_that_could_not_be_pressed_is_pressed_when_asked_for_again_at_once_and_then_no_second_one() {
    rt().block_on(async {
        let f = Fixture::new();
        let mut b = Background::new(Vec::new());
        b.turn = true;
        b.lost_key = Some("Esc");
        let (d, c) = background(&f, b, "busy");
        d.managed().get_mut(SID).unwrap().name = "止める前のセッション".into();
        assert!(!d.interrupt(SID).await.ok);
        crate::util::assert_logged(
            "止める前のセッション: could not press Esc the pane did not answer",
            &format!("… ({SID}): could not press Esc …"),
        );
        assert!(c.0.lock().unwrap().harm.is_empty());
        assert!(ok(&d.interrupt(SID).await));
        assert!(ok(&d.interrupt(SID).await));
        // The one Esc reached the prompt box, as it is meant to (the fake counts any Esc there).
        assert_eq!(c.0.lock().unwrap().harm, ["Esc on the prompt box"]);
    });
}

#[test]
fn stopping_claude_while_it_only_waits_for_its_subagents_stops_them_not_the_shells_and_presses_no_esc_on_the_box() {
    rt().block_on(async {
        for v331 in [false, true] {
            let f = Fixture::new();
            let mut b = Background::new(vec![shell("b1", "npm run dev"), agent("a1", "copyright reader")]);
            b.v331 = v331;
            let (d, c) = background(&f, b, "busy");
            assert!(ok(&d.interrupt(SID).await));
            let s = c.0.lock().unwrap();
            assert_eq!(s.stopped, ["a1"]);
            assert!(s.tasks[0].running);
            assert!(s.mode == Mode::Prompt);
            assert!(s.harm.is_empty(), "{:?}", s.harm);
        }
    });
}

#[test]
fn stopping_claude_when_its_turn_has_ended_and_only_shells_run_no_esc_and_the_shells_are_pointed_to() {
    rt().block_on(async {
        let f = Fixture::new();
        let (d, c) = background(&f, Background::new(vec![shell("b1", "npm run dev")]), "idle");
        let r = d.interrupt(SID).await;
        assert!(!r.ok);
        assert!(r.error.unwrap().contains("バックグラウンド"));
        let s = c.0.lock().unwrap();
        assert!(s.harm.is_empty());
        assert!(s.stopped.is_empty());
    });
}

#[test]
fn claude_code_2_1_331_stopping_one_of_two_shells_and_one_alone_from_its_own_view() {
    rt().block_on(async {
        let f = Fixture::new();
        let mut b = Background::new(vec![shell("b1", "npm run dev"), shell("b2", "sleep 900")]);
        b.v331 = true;
        let (d, c) = background(&f, b, "idle");
        assert!(ok(&d.stop_tasks(SID, Some("b2"), None).await));
        {
            let s = c.0.lock().unwrap();
            assert_eq!(s.stopped, ["b2"]);
            assert!(s.mode == Mode::Prompt);
            assert!(s.harm.is_empty(), "{:?}", s.harm);
        }

        let f = Fixture::new();
        let mut b = Background::new(vec![shell("b1", "sleep 900")]);
        b.v331 = true;
        let (d, c) = background(&f, b, "idle");
        {
            // As by hand: the view of the only task, then ← back to the list.
            let mut s = c.0.lock().unwrap();
            s.mode = Mode::Details;
            s.key("Left");
            assert!(s.mode == Mode::List);
        }
        assert!(ok(&d.stop_tasks(SID, Some("b1"), None).await));
        let s = c.0.lock().unwrap();
        assert_eq!(s.stopped, ["b1"]);
        assert!(s.mode == Mode::Prompt);
        assert!(s.harm.is_empty(), "{:?}", s.harm);
    });
}

#[test]
fn a_message_waiting_while_the_list_of_background_tasks_is_left_open_closes_it_first_even_while_the_session_is_busy() {
    rt().block_on(async {
        for status in ["idle", "busy"] {
            let f = Fixture::new();
            let mut b = Background::new(vec![FakeTask {
                running: false,
                ..agent("a1", "slow helper")
            }]);
            b.v331 = true;
            b.mode = Mode::List;
            let (d, c) = background(&f, b, status);
            let r = d.input("r", SID, "次へ進んで", Switches::default(), Vec::new()).await;
            assert!(r.ok);
            let _ = d.flush_input(SID).await;
            {
                let s = c.0.lock().unwrap();
                assert!(s.mode == Mode::Prompt, "{status}");
                assert!(s.harm.is_empty(), "{status} {:?}", s.harm);
            }
            // Claude Code goes on with the notice it held back, and the message is typed once the session is idle.
            f.status("idle");
            d.l().settle_until.lock().unwrap().remove(SID);
            d.flush_input(SID).await.unwrap();
            assert_eq!(c.0.lock().unwrap().submitted, ["次へ進んで"], "{status}");
        }
    });
}

// ---- Plan, a goal and the orchestration tools with an input (4rtofl/Gasho.Daemon#585) ----

fn plan(on: bool) -> Switches {
    Switches {
        plan: Some(on),
        ..Switches::default()
    }
}

fn plan_of(d: &Arc<Daemon>) -> Option<bool> {
    d.state.lock().unwrap().tracked.get(SID).unwrap().plan
}

fn before_plan(d: &Arc<Daemon>) -> Option<String> {
    d.managed().get(SID).unwrap().before_plan.clone()
}

#[test]
fn an_input_puts_claude_code_in_plan_mode_before_its_text_and_back_in_the_mode_it_was_in() {
    rt().block_on(async {
        for mode in ["acceptEdits", "manual", "auto"] {
            let f = Fixture::new();
            let mut t = Typing::new();
            t.mode = mode;
            let c = fake(t);
            let d = typing(&f, c.clone(), "idle");
            went(&send(&d, "計画して", plan(true)).await);
            assert_eq!((c.0.lock().unwrap().mode, plan_of(&d)), ("plan", Some(true)));
            {
                let s = c.0.lock().unwrap();
                let at = |l: &str| s.conversation.iter().position(|x| x == l).unwrap();
                assert!(at("❯ /plan") < at("❯ 計画して"));
            }
            // Kept for a restart of gasho-daemon meanwhile.
            let saved = read_saved(&f.dir.join("managed.json")).unwrap();
            assert_eq!(saved[0].before_plan.as_deref(), Some(mode));
            // It stays until it is switched back.
            went(&send(&d, "続けて", Switches::default()).await);
            assert_eq!(c.0.lock().unwrap().mode, "plan");
            went(&send(&d, "進めて", plan(false)).await);
            assert_eq!((c.0.lock().unwrap().mode, plan_of(&d)), (mode, None));
            assert_eq!(submitted(&c), ["計画して", "続けて", "進めて"]);
            assert_eq!(before_plan(&d), None);
        }
    });
}

#[test]
fn plan_mode_that_cannot_be_left_for_the_mode_before_it_stays_and_the_text_goes() {
    rt().block_on(async {
        let f = Fixture::new();
        let mut t = Typing::new();
        // Shift+Tab does not come by the mode before it, but by ones that ask the person about less.
        t.modes = vec!["plan", "bypassPermissions", "acceptEdits"];
        t.mode = "plan";
        let c = fake(t);
        let d = typing(&f, c.clone(), "idle");
        d.managed().get_mut(SID).unwrap().before_plan = Some("manual".into());
        let r = send(&d, "進めて", plan(false)).await;
        went_without(&r, SwitchField::Plan, "前のモード");
        assert_eq!((c.0.lock().unwrap().mode, plan_of(&d)), ("plan", Some(true)));

        // A terminal started before gasho-daemon had Shift+Tab to press.
        c.0.lock().unwrap().old_host = true;
        let r = send(&d, "もう一度", plan(false)).await;
        went_without(&r, SwitchField::Plan, "端末");
        assert_eq!((c.0.lock().unwrap().mode, plan_of(&d)), ("plan", Some(true)));
        assert_eq!(submitted(&c), ["進めて", "もう一度"]);
        assert_eq!(d.managed().pending(SID), 0);
    });
}

#[test]
fn plan_mode_that_claude_code_leaves_or_takes_by_itself_shows_by_its_hooks_and_its_screen() {
    rt().block_on(async {
        let f = Fixture::new();
        let c = fake(Typing::new());
        let d = typing(&f, c.clone(), "idle");
        let in_mode = |mode: &str| {
            d.on_hook(&hook(
                "PreToolUse",
                json!({ "tool_name": "Read", "permission_mode": mode }),
            ))
        };
        in_mode("acceptEdits");
        assert_eq!((plan_of(&d), before_plan(&d)), (None, None));
        in_mode("plan");
        assert_eq!(
            (plan_of(&d), before_plan(&d).as_deref()),
            (Some(true), Some("acceptEdits"))
        );
        // A subagent's mode is not the session's.
        d.on_hook(&hook(
            "PreToolUse",
            json!({ "tool_name": "Read", "permission_mode": "default", "agent_id": "a1" }),
        ));
        assert_eq!(plan_of(&d), Some(true));
        in_mode("default");
        assert_eq!((plan_of(&d), before_plan(&d)), (None, None));

        for (mode, shown) in [("plan", Some(true)), ("auto", None)] {
            c.0.lock().unwrap().mode = mode;
            d.read_managed_screens().await;
            assert_eq!(plan_of(&d), shown);
        }
    });
}

#[test]
fn a_text_sent_as_a_goal_is_typed_as_claude_codes_goal_command_and_a_command_is_no_goal() {
    rt().block_on(async {
        let f = Fixture::new();
        let c = fake(Typing::new());
        let d = typing(&f, c.clone(), "idle");
        let goal = || Switches {
            goal: true,
            ..Switches::default()
        };
        went(&send(&d, "試験が通るまで直す", goal()).await);
        went(&send(&d, "ありがとう", Switches::default()).await);
        let r = send(&d, "/review", goal()).await;
        went_without(&r, SwitchField::Goal, "コマンド");
        assert_eq!(submitted(&c), ["/goal 試験が通るまで直す", "ありがとう", "/review"]);
    });
}

#[test]
fn a_chat_a_subtask_and_a_reactions_conversation_are_not_given_the_orchestration_tools_and_the_text_goes() {
    let subtask = |commander: bool| Subtask {
        access: Access::Edit,
        isolation: Isolation::Read,
        foreign: false,
        elsewhere: false,
        base: None,
        commander,
    };
    rt().block_on(async {
        let f = Fixture::new();
        let c = fake(Typing::new());
        let d = typing(&f, c.clone(), "idle");
        let m = d.managed().get(SID).unwrap().clone();
        let chat = ManagedSession {
            profile: Some("chat".into()),
            ..m.clone()
        };
        let given = ManagedSession {
            subtask: Some(subtask(false)),
            ..m.clone()
        };
        let reaction = ManagedSession {
            cwd: f.dir.join("reactions").join("abc123").to_string_lossy().into_owned(),
            ..m.clone()
        };
        for (session, why) in [(chat, "チャット"), (given, "任された"), (reaction, "Reaction")] {
            *d.managed().get_mut(SID).unwrap() = session;
            let on = Switches {
                orchestration: Some(true),
                ..Switches::default()
            };
            let r = send(&d, why, on).await;
            went_without(&r, SwitchField::Orchestration, why);
            assert!(!d.managed().get(SID).unwrap().orchestration);
        }
        assert_eq!(submitted(&c), ["チャット", "任された", "Reaction"]);
        // One that went on with the work of another gives subtasks itself.
        *d.managed().get_mut(SID).unwrap() = ManagedSession {
            subtask: Some(subtask(true)),
            ..m
        };
        assert_eq!(d.orchestration_refused(SID), None);
    });
}
