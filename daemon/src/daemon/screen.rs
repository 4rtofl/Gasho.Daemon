// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The screen tools of the sessions (the Beta feature senju, 4rtofl/Gasho.Epic#782): what gasho-daemon does with them.
// `gasho-daemon mcp` passes each call over the control socket (op screen.call), naming its session by the key it was
// started with: a key is made at each start of an agent (screen_key) and bound to the session once its id is known.
// The call is decided (senju.rs: Access::decide), sent to the Gasho server (screen.request) and answered with what
// gasho-senju answers (screen.result). The Gasho server tells the Senjus (senju) and relays the person's operations:
// answers to the questions asked here (permission.answer), screen.grant and screen.revoke. Every call is recorded as
// an operation (a hook event Gasho:screen.<command>), which Gasho shows with the others.
//
// The control socket only calls the tools: nothing there makes a grant or changes a Senju's policy.
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gasho_protocol::{
    CommandResult, DaemonToHub, HookEvent, HubToDaemon, PermissionDecision, ScreenCommand, ScreenLevel,
    ScreenRefusalKind, ScreenResult, ScreenSession, SenjuInfo, SessionInfo,
};
use serde_json::{Value, json};
use tokio::sync::oneshot;

use super::Daemon;
use super::busy::failed;
use crate::launch::{InputFrom, Switches, result};
use crate::log;
use crate::managed::random_uuid;
use crate::senju::tools::{self, ANSWER_WAIT, CALL_OP, DEVICES, MAX_WAIT_SECONDS, RESULT_WAIT, WAIT};
use crate::senju::{self, Access, Answer, Decision, level_of, level_words, refusal};
use crate::session_args::{ScreenEnv, ScreenKeys};
use crate::util::now_ms;

/// The id of the Beta feature.
pub(crate) const SENJU: &str = "senju";

/// The keys of the sessions, kept in the state folder: a restart of gasho-daemon (an update) leaves the sessions'
/// servers with the keys they were started with.
const KEYS_FILE: &str = "screen-keys.json";

/// What gasho-daemon keeps of the screen tools: the Senjus and grants (in memory only), the sessions' keys, the calls
/// waiting for screen.result, and the questions whose calls stopped waiting.
pub(crate) struct ScreenTools {
    access: Mutex<Access>,
    keys: Mutex<HashMap<String, String>>,
    keys_file: PathBuf,
    results: Mutex<HashMap<String, oneshot::Sender<ScreenResult>>>,
    late: Mutex<HashSet<String>>,
}

impl ScreenTools {
    pub(crate) fn new(state_dir: &std::path::Path) -> Self {
        let keys_file = state_dir.join(KEYS_FILE);
        let keys = std::fs::read(&keys_file)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        Self {
            access: Mutex::default(),
            keys: Mutex::new(keys),
            keys_file,
            results: Mutex::default(),
            late: Mutex::default(),
        }
    }

    fn save_keys(&self, keys: &HashMap<String, String>) {
        use std::os::unix::fs::OpenOptionsExt;
        let text = serde_json::to_vec(keys).unwrap_or_default();
        let tmp = self.keys_file.with_extension("json.tmp");
        let written = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)
            .and_then(|mut f| std::io::Write::write_all(&mut f, &text))
            .and_then(|()| std::fs::rename(&tmp, &self.keys_file));
        if let Err(e) = written {
            log!("could not save {} {e}", self.keys_file.display());
        }
    }
}

/// An operation's record, as the Gasho server keeps the hooks.
fn record(session_id: &str, tool: &str, summary: String) -> Option<HookEvent> {
    serde_json::from_value(json!({
        "sessionId": session_id,
        "event": format!("Gasho:screen.{}", tool.strip_prefix("screen_").unwrap_or(tool)),
        "at": now_ms(),
        "toolName": tool,
        "summary": crate::util::clip(&summary, 300),
    }))
    .ok()
}

/// What a command does, for its record.
fn command_summary(c: &ScreenCommand) -> String {
    match c {
        ScreenCommand::Screenshot { .. } => "撮る".into(),
        ScreenCommand::Zoom {
            x, y, width, height, ..
        } => format!("拡大 ({}, {}) {}x{}", x.0, y.0, width.0, height.0),
        ScreenCommand::Click { x, y, count, .. } => match count {
            Some(n) if n.0 > 1 => format!("押す ({}, {}) ×{}", x.0, y.0, n.0),
            _ => format!("押す ({}, {})", x.0, y.0),
        },
        ScreenCommand::TypeText { text, .. } => format!("打つ「{}」", crate::util::clip(text, 80)),
        ScreenCommand::Key { keys, .. } => format!("キー {keys}"),
        ScreenCommand::Scroll { x, y, dx, dy, .. } => format!("スクロール ({}, {}) {}, {}", x.0, y.0, dx.0, dy.0),
        ScreenCommand::Move { x, y, .. } => format!("動かす ({}, {})", x.0, y.0),
        ScreenCommand::Drag { x, y, to_x, to_y, .. } => {
            format!("ドラッグ ({}, {}) → ({}, {})", x.0, y.0, to_x.0, to_y.0)
        }
        ScreenCommand::Unrecognized => "?".into(),
    }
}

fn refusal_words(kind: ScreenRefusalKind) -> &'static str {
    match kind {
        ScreenRefusalKind::Stopped => "止まっている",
        ScreenRefusalKind::Offline => "つながっていない",
        ScreenRefusalKind::Policy => "使わせない設定",
        ScreenRefusalKind::Denied => "断られた",
        ScreenRefusalKind::Held => "ほかのセッションが操作中",
        ScreenRefusalKind::NeedsHuman => "人の操作を待っている",
        ScreenRefusalKind::Unsupported => "できない命令",
        ScreenRefusalKind::NotAllowed => "許可が無い",
        ScreenRefusalKind::Failed | ScreenRefusalKind::Unrecognized => "失敗",
    }
}

impl Daemon {
    /// Whether the sessions started now are given the screen tools: while the Beta feature senju is enabled and the
    /// Gasho server has told of a Senju (it tells of them only while the feature is enabled).
    pub(crate) fn screen_ready(&self) -> bool {
        self.beta_enabled(SENJU) && !self.screen.access.lock().unwrap().devices().is_empty()
    }

    /// The session a key names, from now on.
    pub(crate) fn bind_screen_key(&self, key: &str, session_id: &str) {
        let mut keys = self.screen.keys.lock().unwrap();
        if keys.get(key).map(String::as_str) == Some(session_id) {
            return;
        }
        keys.insert(key.to_string(), session_id.to_string());
        self.screen.save_keys(&keys);
    }

    /// A key for a start of an agent with the screen tools (session_args::ScreenKeys).
    pub(crate) fn make_screen_key(&self, session_id: Option<&str>) -> ScreenEnv {
        let key = random_uuid();
        if let Some(id) = session_id {
            self.bind_screen_key(&key, id);
        }
        ScreenEnv {
            key,
            socket: crate::control::control_socket_of(&self.cfg.state_dir),
        }
    }

    /// The session a key names now: by the id it was bound to, which a session of Claude Code may have had before
    /// /clear.
    fn session_of_key(&self, key: &str) -> Option<String> {
        let id = self.screen.keys.lock().unwrap().get(key).cloned()?;
        if self.codex.has(&id) || self.acp_has(&id) {
            return Some(id);
        }
        self.managed().find(&id).map(|m| m.session_id.clone())
    }

    fn me(&self, session_id: &str) -> ScreenSession {
        ScreenSession {
            machine: self.cfg.machine_id.clone(),
            session_id: session_id.to_string(),
            name: None,
        }
    }

    /// The questions and grants of the screen tools in the sessions sent, and the end of the sessions no longer there.
    pub(crate) fn with_screen(&self, sessions: &mut [SessionInfo]) {
        let ids: HashSet<&str> = sessions.iter().map(|s| s.session_id.as_str()).collect();
        let mut a = self.screen.access.lock().unwrap();
        let ended: Vec<String> = a.sessions().into_iter().filter(|s| !ids.contains(s.as_str())).collect();
        for id in ended {
            a.end_session(&id);
        }
        for s in sessions.iter_mut() {
            s.screen_grants = a.grants_of(&s.session_id);
            let asked = a.questions_of(&s.session_id);
            if !asked.is_empty() {
                s.permission_requests.get_or_insert_with(Vec::new).extend(asked);
            }
        }
    }

    // ---- the messages of the Gasho server ----

    /// The Gasho server's messages of the screen tools; others are given back.
    pub(crate) fn on_screen_message(self: &Arc<Self>, m: HubToDaemon) -> Option<HubToDaemon> {
        use HubToDaemon as H;
        match m {
            H::Senju { devices } => {
                self.on_senju(devices);
                None
            }
            H::ScreenResult { request_id, result } => {
                if let Some(tx) = self.screen.results.lock().unwrap().remove(&request_id) {
                    let _ = tx.send(result);
                }
                None
            }
            H::ScreenGrant {
                request_id,
                session_id,
                device,
                level,
            } => {
                let r = if !self.beta_enabled(SENJU) {
                    failed("画面の道具は、Beta 機能 senju が On のときだけ使えます。")
                } else if level == ScreenLevel::Unrecognized {
                    failed("この段は、この版の gasho-daemon には分かりません。")
                } else {
                    self.screen.access.lock().unwrap().grant(&session_id, &device, level);
                    log!(
                        "{session_id}: may {} the screens of {device} (screen.grant)",
                        level_words(level)
                    );
                    self.emit_sessions();
                    result(true)
                };
                self.hub.send(DaemonToHub::CommandResult { request_id, result: r });
                None
            }
            H::ScreenRevoke {
                request_id,
                session_id,
                device,
            } => {
                let r = if !self.beta_enabled(SENJU) {
                    failed("画面の道具は、Beta 機能 senju が On のときだけ使えます。")
                } else {
                    self.screen.access.lock().unwrap().revoke(&session_id, &device);
                    log!("{session_id}: may no longer use the screens of {device} (screen.revoke)");
                    self.emit_sessions();
                    result(true)
                };
                self.hub.send(DaemonToHub::CommandResult { request_id, result: r });
                None
            }
            H::PermissionAnswer {
                request_id,
                session_id,
                permission_id,
                decision,
                message,
                ..
            } if permission_id.starts_with(senju::QUESTION_PREFIX) => {
                let r = self.answer_screen_question(&session_id, &permission_id, decision, message);
                self.hub.send(DaemonToHub::CommandResult { request_id, result: r });
                None
            }
            other => Some(other),
        }
    }

    fn on_senju(self: &Arc<Self>, devices: Vec<SenjuInfo>) {
        if !self.beta_enabled(SENJU) {
            return;
        }
        let changed = self
            .screen
            .access
            .lock()
            .unwrap()
            .set_devices(devices, &self.cfg.machine_id);
        if !changed.sessions.is_empty() {
            log!(
                "the grants of the screen tools of {} changed with the Senjus",
                changed.sessions.join(", ")
            );
        }
        self.emit_sessions();
    }

    /// The Beta feature senju is no longer enabled: nothing of it is kept.
    pub(crate) fn screen_off(&self) {
        let mut a = self.screen.access.lock().unwrap();
        for s in a.sessions() {
            a.end_session(&s);
        }
        a.set_devices(Vec::new(), &self.cfg.machine_id);
    }

    fn answer_screen_question(
        self: &Arc<Self>,
        session_id: &str,
        id: &str,
        decision: PermissionDecision,
        message: Option<String>,
    ) -> CommandResult {
        let (asked, answered) = {
            let mut a = self.screen.access.lock().unwrap();
            let asked = a
                .question(id)
                .map(|(_, device, level)| (device.to_string(), level, a.device(device).map(|d| d.name.clone())));
            let answered = a.answer(session_id, id, decision, message.clone());
            (asked, answered)
        };
        let waited = match answered {
            Ok(w) => w,
            Err(e) => return failed(&e),
        };
        self.emit_sessions();
        let late = self.screen.late.lock().unwrap().remove(id);
        if let Some((device, level, name)) = asked
            && !waited
            && late
        {
            // The call stopped waiting: the session is told in a line.
            let name = name.unwrap_or(device);
            let what = match decision {
                PermissionDecision::Allow => format!(
                    "1 回だけ許しました。次の 1 回の呼び出しで{}ことができます",
                    level_words(level)
                ),
                PermissionDecision::Always => format!(
                    "このセッションのあいだ許しました。もう一度呼べば{}ことができます",
                    level_words(level)
                ),
                _ => match message.as_deref().map(str::trim).filter(|m| !m.is_empty()) {
                    Some(m) => format!("断りました（「{m}」）"),
                    None => "断りました".into(),
                },
            };
            let line = format!("（Gasho）利用者が、{name}の画面を{}ことを{what}。", level_words(level));
            let d = self.clone();
            let session = session_id.to_string();
            tokio::spawn(async move {
                let id = format!("screen-late-{}", random_uuid());
                let r = d
                    .input_from(
                        &id,
                        &session,
                        &line,
                        Switches::default(),
                        Vec::new(),
                        InputFrom::Control,
                    )
                    .await;
                if !r.ok {
                    log!(
                        "could not tell {session} the answer about the screens: {}",
                        r.error.unwrap_or_default()
                    );
                }
            });
        }
        result(true)
    }

    // ---- a call of a screen tool (the control socket's screen.call) ----

    /// A call of a screen tool from `gasho-daemon mcp`: the answer to tools/call, as `{ok: true, result}`.
    pub(crate) async fn screen_call(self: &Arc<Self>, req: &Value) -> Value {
        let s = |k: &str| req.get(k).and_then(Value::as_str).unwrap_or_default();
        let tool = s("tool").to_string();
        let args = req.get("arguments").cloned().unwrap_or(json!({}));
        let answer = match self.session_of_key(s("key")) {
            None => tools::text_answer(
                "Gasho が、このセッションを見分けられません（gasho-daemon がこのセッションを知らないか、セッションが終わりました）。Gasho からセッションを開き直すと使えます。",
                true,
            ),
            Some(session) => self.screen_tool(&session, &tool, &args).await,
        };
        json!({ "ok": true, "result": answer })
    }

    async fn screen_tool(self: &Arc<Self>, session: &str, tool: &str, args: &Value) -> Value {
        if !self.beta_enabled(SENJU) {
            return tools::text_answer(
                "画面の道具は、Gasho の Beta 機能 senju が On のときだけ使えます。今は使えません。",
                true,
            );
        }
        if tool == DEVICES {
            self.send_record(session, tool, "端末の一覧".into());
            return tools::text_answer(self.devices_text(session), false);
        }
        if tool == WAIT {
            let seconds = args
                .get("seconds")
                .and_then(Value::as_f64)
                .unwrap_or(2.0)
                .clamp(0.0, MAX_WAIT_SECONDS);
            self.send_record(session, tool, format!("待つ {seconds} 秒"));
            tokio::time::sleep(Duration::from_secs_f64(seconds)).await;
            return tools::text_answer(
                format!("{seconds} 秒待ちました。画面は撮っていません（screen_screenshot で撮ります）。"),
                false,
            );
        }
        let (device, command) = match tools::command_of(tool, args) {
            Ok(c) => c,
            Err(e) => return tools::text_answer(e, true),
        };
        let picked = self
            .screen
            .access
            .lock()
            .unwrap()
            .pick(device.as_deref())
            .map(|d| (d.id.clone(), d.name.clone()));
        let (device, name) = match picked {
            Ok(d) => d,
            Err(e) => return tools::text_answer(e, true),
        };
        let r = self.screen_command(session, &device, &command).await;
        let outcome = match &r.refused {
            Some(f) => format!("断られた（{}）", refusal_words(f.kind)),
            None => "済み".into(),
        };
        self.send_record(
            session,
            tool,
            format!("{name}: {} → {outcome}", command_summary(&command)),
        );
        tools::answer_of(&command, &name, &r)
    }

    /// Decides the command, asks the person when it must, and sends it: its result, or why it was refused.
    async fn screen_command(self: &Arc<Self>, session: &str, device: &str, command: &ScreenCommand) -> ScreenResult {
        let level = level_of(command);
        let me = self.me(session);
        // Once again after "notAllowed": the Gasho server has no record of the person's leave (it forgot it when
        // gasho-daemon connected again), so the person is asked again.
        for attempt in 0..2 {
            let decided = self.screen.access.lock().unwrap().decide(&me, device, level, now_ms());
            let permission_id = match decided {
                Decision::Refused(r) => return refused(r),
                Decision::Go(p) => p,
                Decision::Ask { id, new, answer } => {
                    if new {
                        log!(
                            "{session}: asking whether it may {} the screens of {device}",
                            level_words(level)
                        );
                        self.emit_sessions();
                    }
                    match tokio::time::timeout(ANSWER_WAIT, answer).await {
                        Ok(Ok(Answer::Once(p))) => Some(p),
                        Ok(Ok(Answer::Always)) => None,
                        Ok(Ok(Answer::Denied(m))) => {
                            let reason = match m {
                                Some(m) => format!("利用者が断りました。利用者の言葉：「{m}」。このセッションでは、もう聞きません。画面を使わずに進めるか、利用者に頼みます。"),
                                None => "利用者が断りました。このセッションでは、もう聞きません。画面を使わずに進めるか、利用者に頼みます。".into(),
                            };
                            return refused(refusal(ScreenRefusalKind::Denied, reason));
                        }
                        Ok(Ok(Answer::Gone(r))) => return refused(r),
                        Ok(Err(_)) => return refused(refusal(ScreenRefusalKind::Failed, "確認が取り下げられました。")),
                        Err(_) => {
                            self.screen.late.lock().unwrap().insert(id);
                            let name = self
                                .screen
                                .access
                                .lock()
                                .unwrap()
                                .device(device)
                                .map(|d| d.name.clone())
                                .unwrap_or_else(|| device.to_string());
                            return refused(refusal(ScreenRefusalKind::Failed, senju::waiting_reason(&name, level)));
                        }
                    }
                }
            };
            let r = self.send_screen_request(session, device, command, permission_id).await;
            if attempt == 0
                && r.refused
                    .as_ref()
                    .is_some_and(|f| f.kind == ScreenRefusalKind::NotAllowed)
            {
                log!("{session}: the Gasho server has no leave for the screens of {device}; asking again");
                self.screen.access.lock().unwrap().forget_device(session, device);
                self.emit_sessions();
                continue;
            }
            return r;
        }
        refused(refusal(
            ScreenRefusalKind::NotAllowed,
            "Gasho サーバーが、この呼び出しを許しませんでした。",
        ))
    }

    async fn send_screen_request(
        &self,
        session: &str,
        device: &str,
        command: &ScreenCommand,
        permission_id: Option<String>,
    ) -> ScreenResult {
        if !self.hub.connected() {
            return refused(refusal(
                ScreenRefusalKind::Offline,
                "gasho-daemon が Gasho サーバーにつながっていません。少し待ってから、もう一度呼びます。",
            ));
        }
        let request_id = format!("screen-{}", random_uuid());
        let (tx, rx) = oneshot::channel();
        self.screen.results.lock().unwrap().insert(request_id.clone(), tx);
        self.hub.send(DaemonToHub::ScreenRequest {
            command: command.clone(),
            device: device.to_string(),
            permission_id,
            request_id: request_id.clone(),
            session_id: session.to_string(),
        });
        match tokio::time::timeout(RESULT_WAIT, rx).await {
            Ok(Ok(r)) => r,
            _ => {
                self.screen.results.lock().unwrap().remove(&request_id);
                refused(refusal(
                    ScreenRefusalKind::Failed,
                    "Gasho サーバーから答えが来ませんでした。少し待ってから、もう一度呼びます。",
                ))
            }
        }
    }

    fn send_record(&self, session: &str, tool: &str, summary: String) {
        if let Some(event) = record(session, tool, summary) {
            self.hub.send(DaemonToHub::Hook { event });
        }
    }

    /// screen_devices' answer: the Senjus, their screens, and what this session may do with each.
    fn devices_text(&self, session: &str) -> String {
        let a = self.screen.access.lock().unwrap();
        if a.devices().is_empty() {
            return "Gasho に登録された Senju（画面を見せる端末）はありません。".into();
        }
        let mut lines = Vec::new();
        for d in a.devices() {
            let state = if d.stopped == Some(true) {
                "止められている".to_string()
            } else if let Some(h) = &d.needs_human {
                format!("人の操作を待っている（{h}）")
            } else if !d.connected {
                "つながっていない".into()
            } else {
                "使える".into()
            };
            let policy = match d.policy {
                gasho_protocol::SenjuPolicy::Off => "使わせない",
                gasho_protocol::SenjuPolicy::Ask => "毎回聞く",
                gasho_protocol::SenjuPolicy::View => "見るのは聞かない",
                gasho_protocol::SenjuPolicy::Operate => "聞かずに操作させる",
                gasho_protocol::SenjuPolicy::Unrecognized => "?",
            };
            let granted = match a.granted(session, &d.id) {
                Some(l) => format!("、このセッションは{}ことを許されている", level_words(l)),
                None => String::new(),
            };
            lines.push(format!(
                "- {}（device: {}）：{state}、設定は「{policy}」{granted}",
                d.name, d.id
            ));
            for s in &d.screens {
                lines.push(format!(
                    "  - 画面 {}{}：{}x{} 画素{}",
                    s.id,
                    s.name.as_deref().map(|n| format!("（{n}）")).unwrap_or_default(),
                    s.width.0,
                    s.height.0,
                    if s.primary == Some(true) { "、主の画面" } else { "" }
                ));
            }
        }
        lines.join("\n")
    }
}

/// The keys of the screen tools for the agents' sessions (codex_sessions.rs, antigravity.rs), through the daemon.
pub(crate) struct DaemonKeys(pub(crate) Arc<dyn Fn() -> Option<Arc<Daemon>> + Send + Sync>);

impl ScreenKeys for DaemonKeys {
    fn make(&self, session: Option<&str>) -> Option<ScreenEnv> {
        (self.0)().map(|d| d.make_screen_key(session))
    }

    fn bind(&self, key: &str, session: &str) {
        if let Some(d) = (self.0)() {
            d.bind_screen_key(key, session);
        }
    }
}

impl ScreenKeys for Daemon {
    fn make(&self, session: Option<&str>) -> Option<ScreenEnv> {
        Some(self.make_screen_key(session))
    }

    fn bind(&self, key: &str, session: &str) {
        self.bind_screen_key(key, session);
    }
}

fn refused(r: gasho_protocol::ScreenRefusal) -> ScreenResult {
    ScreenResult {
        refused: Some(r),
        ..Default::default()
    }
}

/// The op of the control socket that calls a screen tool: its fields checked (it comes from another process).
pub(crate) fn parse_call(r: &serde_json::Map<String, Value>) -> Result<Value, String> {
    let key = r.get("key").and_then(Value::as_str).ok_or("key must be a string")?;
    let tool = r.get("tool").and_then(Value::as_str).ok_or("tool must be a string")?;
    if !tools::NAMES.contains(&tool) {
        return Err(format!("unknown screen tool: {tool}"));
    }
    let arguments = match r.get("arguments") {
        None | Some(Value::Null) => json!({}),
        Some(a @ Value::Object(_)) => a.clone(),
        Some(_) => return Err("arguments must be an object".into()),
    };
    Ok(json!({ "op": CALL_OP, "key": key, "tool": tool, "arguments": arguments }))
}

#[cfg(test)]
mod tests;
