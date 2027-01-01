// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The direct way (4rtofl/Gasho.Epic#2164, docs/direct-connection.md): a screen on the same machine, of the same user,
// connects to gasho-daemon without a Gasho server, over a Unix socket in the state folder (listen.rs), and is answered
// as the Gasho server answers it (serve.rs, relay.rs). It is open only where it was enabled (`gasho-daemon direct
// enable`), and only while this machine is not registered: gasho-daemon is connected to one of the two at a time.
//
// Once this machine is registered, what the person set is handed over to the Gasho server (POST /api/handover of
// Gasho.Hub's docs/direct-handover.md) while the direct way stays open. When the Gasho server has taken all of it, the
// direct way closes, and gasho-daemon runs itself anew, to connect to the Gasho server as it always did: what it holds
// of this machine's id is said to too many parts to change it while they run. Until then it is tried again.
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use gasho_protocol::{DirectRegisterRequest, DirectRegisterResponse};
use serde_json::{Value, json};
use tokio::sync::{Notify, mpsc};
use tokio::time::Instant;

use crate::config::{self, Credentials};
use crate::daemon::Daemon;
use crate::hub_client::{Connector, HubEvent, said_by_hub};
use crate::util::shown;
use crate::{log, log_warn};

mod commands;
mod listen;
mod notify;
mod record;
mod relay;
mod serve;

use record::Record;
pub use record::enabled;
use relay::{Out, Relay};

/// The close code that tells the screens that the Gasho server has taken over: the reason is its URL.
const CLOSE_HANDED_OVER: u16 = 4010;
/// The close code of a direct way that closes without one (1001: it goes away).
const CLOSE_AWAY: u16 = 1001;
/// How often it is looked at whether this machine was registered meanwhile (`gasho-daemon register`).
const LOOK_EVERY: Duration = Duration::from_secs(2);
/// How long after a handover that failed the next one is tried: twice as long each time, up to the longest.
const TRY_AGAIN: Duration = Duration::from_secs(5);
const TRY_AGAIN_MOST: Duration = Duration::from_secs(60);
const HAND_OVER_WITHIN: Duration = Duration::from_secs(30);
/// Time for what was answered last, and for the closes, to reach the screens before gasho-daemon runs anew.
const LAST_WORDS: Duration = Duration::from_millis(300);

/// How gasho-daemon starts.
pub enum Start {
    /// Registered: it connects to the Gasho server.
    Registered(Credentials),
    /// Not registered, or what was set on the direct way is not handed over yet. The id of this machine.
    Direct(String),
}

/// How gasho-daemon starts with the registration in `credentials`, beside which is the state folder. Err: there is a
/// registration that cannot be read, which is not taken for none.
pub fn start_of(credentials: &Path) -> Result<Start, String> {
    let state_dir = credentials.parent().unwrap_or(Path::new(""));
    let registered = config::registered(credentials)?;
    let record = record::read(state_dir);
    if let Err(e) = &record {
        log_warn!("direct: {e}");
    }
    let record = record.ok().flatten().unwrap_or_default();
    match registered {
        Some(c) if !record.enabled => {
            listen::sweep(&listen::socket_of(state_dir));
            Ok(Start::Registered(c))
        }
        _ if record.machine_id.is_empty() => Ok(Start::Direct(crate::managed::random_uuid())),
        _ => Ok(Start::Direct(record.machine_id)),
    }
}

pub struct Direct {
    relay: Mutex<Relay>,
    way: Mutex<Option<listen::Listening>>,
    state_dir: PathBuf,
    credentials: PathBuf,
    daemon: Weak<Daemon>,
    /// Opening, closing and handing over go one at a time.
    turn: tokio::sync::Mutex<()>,
    /// Looks at the registration now.
    look: Notify,
    /// Why the direct way is not open, or what was set is not handed over.
    wrong: Mutex<Option<String>>,
    /// All was handed over, or there is nothing to: gasho-daemon is about to run anew.
    over: AtomicBool,
}

impl Direct {
    /// Starts the direct way of a gasho-daemon that is not connected to a Gasho server: `c` is what it would be
    /// connected by, and what the screens ask goes to `events` as the Gasho server's messages do.
    pub async fn start(daemon: &Arc<Daemon>, c: Connector, events: mpsc::UnboundedSender<HubEvent>) -> Arc<Direct> {
        let (hub, mut told) = c.into_parts();
        let state_dir = daemon.cfg.state_dir.clone();
        let (mut record, broken) = match record::read(&state_dir) {
            Ok(r) => (r.unwrap_or_default(), None),
            Err(e) => (Record::default(), Some(shown(&e))),
        };
        // That of this process, where none is kept yet.
        record.machine_id = daemon.cfg.machine_id.clone();
        let enabled = record.enabled;
        let name = crate::hostname();
        let d = Arc::new_cyclic(|me: &Weak<Direct>| Direct {
            relay: Mutex::new(Relay::new(
                me.clone(),
                hub,
                events,
                state_dir.clone(),
                (record, broken),
                &name,
            )),
            way: Mutex::new(None),
            credentials: config::credentials_path(),
            state_dir,
            daemon: Arc::downgrade(daemon),
            turn: tokio::sync::Mutex::new(()),
            look: Notify::new(),
            wrong: Mutex::new(None),
            over: AtomicBool::new(false),
        });
        let to = d.clone();
        tokio::spawn(async move {
            while let Some(text) = told.recv().await {
                if let Ok(m) = serde_json::from_str(&text) {
                    to.relay.lock().unwrap().on_daemon(m);
                }
                to.relay.lock().unwrap().taken(text.len());
            }
        });
        if enabled {
            if let Err(e) = d.open().await {
                log_warn!("direct: not open: {e}");
                *d.wrong.lock().unwrap() = Some(e);
            }
        } else {
            log!("direct: not registered with a Gasho server, and not enabled: no screen can connect");
        }
        tokio::spawn(d.clone().watch());
        d
    }

    fn is_open(&self) -> bool {
        self.way.lock().unwrap().is_some()
    }

    async fn open(self: &Arc<Self>) -> Result<(), String> {
        let me = Arc::downgrade(self);
        let file = listen::socket_of(&self.state_dir);
        let way = listen::listen(&file, listen::own_user(), move |c| {
            if let Some(d) = me.upgrade() {
                serve::take(d, c);
            }
        })
        .await?;
        *self.way.lock().unwrap() = Some(way);
        *self.wrong.lock().unwrap() = None;
        self.relay.lock().unwrap().welcome();
        log!("direct: screens of this user can connect at {}", file.display());
        Ok(())
    }

    fn close(&self, code: u16, reason: &str) {
        if self.way.lock().unwrap().take().is_some() {
            self.relay.lock().unwrap().close(code, reason);
            log!("direct: closed");
        }
    }

    /// Before gasho-daemon ends: the screens are told, and the socket is gone.
    pub fn stop(&self) {
        self.close(CLOSE_AWAY, "gasho-daemon ends");
    }

    // ---- what the connections ask (serve.rs) ----

    /// A screen has connected; None: the direct way closed meanwhile.
    fn join(&self, out: mpsc::UnboundedSender<Out>, waiting: Arc<AtomicUsize>, latest: bool) -> Option<u64> {
        let way = self.way.lock().unwrap();
        way.as_ref()?;
        Some(self.relay.lock().unwrap().join(out, waiting, latest))
    }

    fn on_screen(&self, id: u64, m: Value) {
        self.relay.lock().unwrap().on_screen(id, m);
    }

    fn leave(&self, id: u64) {
        self.relay.lock().unwrap().leave(id);
    }

    fn is_machine(&self, id: &str) -> bool {
        self.relay.lock().unwrap().record.machine_id == id
    }

    async fn part(&self, session: &str, file: &str, offset: u64, length: u64) -> Option<Value> {
        let answer = self.relay.lock().unwrap().part(session, file, offset, length);
        answer.await.ok()
    }

    // ---- enabled and disabled ----

    /// `direct.enable`, `direct.disable` and `direct.status` of the control socket.
    pub async fn control(self: &Arc<Self>, op: &str) -> Value {
        let done = match op {
            "direct.enable" => self.enable().await,
            "direct.disable" => self.disable().await,
            _ => Ok(()),
        };
        match done {
            Ok(()) => self.status(),
            Err(e) => crate::control::failure(&e),
        }
    }

    fn status(&self) -> Value {
        let (enabled, broken) = {
            let r = self.relay.lock().unwrap();
            (r.record.enabled, r.broken.clone())
        };
        let mut s = json!({ "ok": true, "enabled": enabled, "open": self.is_open() });
        if self.is_open() {
            s["socket"] = listen::socket_of(&self.state_dir).to_string_lossy().into();
        }
        if let Some(e) = broken.or_else(|| self.wrong.lock().unwrap().clone()) {
            s["error"] = e.into();
        }
        s
    }

    fn set_enabled(&self, on: bool, handed_to: Option<String>) -> Result<(), String> {
        let mut r = self.relay.lock().unwrap();
        let mut next = r.record.clone();
        next.enabled = on;
        next.handed_to = handed_to;
        r.keep(next)
    }

    async fn enable(self: &Arc<Self>) -> Result<(), String> {
        let _turn = self.turn.lock().await;
        if self.is_open() {
            return Ok(());
        }
        if let Some(c) = config::registered(&self.credentials)? {
            return Err(registered_with(&c.server));
        }
        self.set_enabled(true, None)?;
        self.open().await
    }

    async fn disable(&self) -> Result<(), String> {
        let _turn = self.turn.lock().await;
        let handed_to = self.relay.lock().unwrap().record.handed_to.clone();
        self.set_enabled(false, handed_to)?;
        *self.wrong.lock().unwrap() = None;
        self.close(CLOSE_AWAY, "the direct way was disabled");
        // Registered meanwhile, it is connected to the Gasho server now.
        self.look.notify_one();
        Ok(())
    }

    // ---- registered ----

    /// Registers this machine with a Gasho server, or goes on with a registration made, and hands over what was set: a
    /// screen's POST /api/direct/register.
    async fn register(self: &Arc<Self>, asked: DirectRegisterRequest) -> DirectRegisterResponse {
        let answer = |registered: bool, done: Result<(), String>| DirectRegisterResponse {
            handed_over: done.is_ok(),
            error: done.err(),
            registered,
            machine: None,
            machine_before: None,
        };
        let (found, server) = match (config::registered(&self.credentials), config::origin(&asked.server)) {
            (Ok(found), Ok(server)) => (found, server),
            (Err(e), _) | (_, Err(e)) => return answer(false, Err(e)),
        };
        let c = match found {
            Some(c) if config::origin(&c.server).is_ok_and(|s| s == server) => c,
            Some(c) => return answer(true, Err(registered_with(&c.server))),
            None => match self.pair(server, asked).await {
                Ok(c) => c,
                Err(e) => return answer(false, Err(e)),
            },
        };
        let done = self.hand_over(&c).await;
        if done.is_ok() {
            let d = self.clone();
            let machine = c.machine_id.clone();
            tokio::spawn(async move {
                // Once the answer is on its way.
                tokio::time::sleep(LAST_WORDS).await;
                d.run_anew(&c.server).await;
            });
            return DirectRegisterResponse {
                machine: Some(machine),
                machine_before: Some(self.relay.lock().unwrap().record.machine_id.clone()),
                ..answer(true, done)
            };
        }
        answer(true, done)
    }

    /// Exchanges a registration code, and keeps the registration.
    async fn pair(&self, server: String, asked: DirectRegisterRequest) -> Result<Credentials, String> {
        let _turn = self.turn.lock().await;
        let code = asked.code.ok_or("登録コードを入れてください。")?;
        let name = asked
            .name
            .filter(|n| !n.trim().is_empty())
            .or_else(|| std::env::var("GASHO_MACHINE").ok())
            .unwrap_or_else(crate::hostname);
        let allow_http = asked.allow_http == Some(true);
        let c = tokio::task::spawn_blocking(move || config::register(&server, &code, &name, allow_http))
            .await
            .map_err(|e| e.to_string())??;
        config::save_credentials(&self.credentials, &c).map_err(|e| format!("{}: {e}", self.credentials.display()))?;
        log!("direct: registered with {}", c.server);
        Ok(c)
    }

    /// Hands over what was set to the Gasho server of `c`. Ok: it has taken all of it, and the direct way is no longer
    /// enabled; it is to be closed (run_anew). Err: all is as it was.
    async fn hand_over(&self, c: &Credentials) -> Result<(), String> {
        let _turn = self.turn.lock().await;
        if self.over.load(Ordering::SeqCst) {
            return Ok(());
        }
        // Registered while it runs, or before what was set is handed over: main.rs has not hidden it.
        crate::runlog::hide(&c.token);
        let body = {
            let mut r = self.relay.lock().unwrap();
            r.handing = true;
            serde_json::to_string(&r.record.handover()).map_err(|e| e.to_string())
        };
        let done = match body {
            Ok(body) => {
                let c = c.clone();
                let sent = tokio::task::spawn_blocking(move || give(&c, &body)).await;
                sent.unwrap_or_else(|e| Err(e.to_string()))
            }
            Err(e) => Err(e),
        };
        let done = done.and_then(|()| self.set_enabled(false, Some(c.server.clone())));
        match &done {
            Ok(()) => {
                self.over.store(true, Ordering::SeqCst);
                log!("direct: the Gasho server at {} has taken what was set here", c.server);
            }
            Err(e) => {
                self.relay.lock().unwrap().handing = false;
                log_warn!("direct: not handed over to {}: {e}", c.server);
            }
        }
        // To the screens it is told whole.
        let done = done.map_err(|e| shown(&e));
        *self.wrong.lock().unwrap() = done.as_ref().err().cloned();
        done
    }

    /// Closes the direct way and runs gasho-daemon anew, which connects to the Gasho server `server`.
    async fn run_anew(&self, server: &str) {
        self.over.store(true, Ordering::SeqCst);
        self.close(CLOSE_HANDED_OVER, server);
        tokio::time::sleep(LAST_WORDS).await;
        if let Some(d) = self.daemon.upgrade() {
            d.run_anew().await;
        }
    }

    /// Looks for a registration made meanwhile, and hands over to its Gasho server until that succeeds.
    async fn watch(self: Arc<Self>) {
        let (mut next, mut wait) = (Instant::now(), TRY_AGAIN);
        loop {
            if self.over.load(Ordering::SeqCst) {
                return;
            }
            // One that cannot be read may be being written: it is looked at again.
            if let Ok(Some(c)) = config::registered(&self.credentials) {
                let (enabled, broken) = {
                    let r = self.relay.lock().unwrap();
                    (r.record.enabled, r.broken.is_some())
                };
                // With what was set unread, nothing says that there is none to hand over: the person decides.
                if !enabled && !broken {
                    return self.run_anew(&c.server).await;
                }
                if enabled && Instant::now() >= next {
                    if self.hand_over(&c).await.is_ok() {
                        return self.run_anew(&c.server).await;
                    }
                    next = Instant::now() + wait;
                    wait = (wait * 2).min(TRY_AGAIN_MOST);
                }
            }
            tokio::select! {
                _ = tokio::time::sleep(LOOK_EVERY) => {}
                _ = self.look.notified() => {}
            }
        }
    }
}

fn registered_with(server: &str) -> String {
    format!(
        "このマシンは中継サーバー（{server}）に登録済みです。中継サーバーを通さないつなぎ方は、登録していないマシンで使えます。"
    )
}

/// Gives the Gasho server what was set (POST /api/handover): it takes all of it, or nothing.
fn give(c: &Credentials, body: &str) -> Result<(), String> {
    let agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(HAND_OVER_WITHIN))
        .build()
        .new_agent();
    let mut res = agent
        .post(&format!("{}/api/handover", c.server))
        .header("content-type", "application/json")
        .header("authorization", &format!("Bearer {}.{}", c.machine_id, c.token))
        .send(body)
        .map_err(|e| format!("中継サーバー（{}）につながりませんでした：{e}", c.server))?;
    let status = res.status();
    if status.is_success() {
        return Ok(());
    }
    if status.as_u16() == 404 {
        return Err("この中継サーバーは古いため、設定を引き継げません。中継サーバーを更新してください。".into());
    }
    let text = res.body_mut().read_to_string().unwrap_or_default();
    let said: Value = serde_json::from_str(&text).unwrap_or_default();
    let why = match said["error"].as_str() {
        Some(said) => said_by_hub(said),
        None => status.canonical_reason().unwrap_or_default().to_string(),
    };
    Err(format!(
        "中継サーバーが設定の引き継ぎを受け取りませんでした（{}）：{why}",
        status.as_u16()
    ))
}

// ---- the command ----

pub const USAGE: &str = "  direct enable|disable                            let Gasho's app on this machine connect to gasho-daemon without a
                                                   Gasho server, over a Unix socket of this user's (for a machine that
                                                   is not registered), or no longer
  direct status                                    say whether it is enabled, and why it is not open";

fn status_text(s: &Value) -> String {
    let on = |key: &str| s[key] == true;
    let text = match (on("enabled"), on("open")) {
        (true, true) => format!("enabled: open at {}", s["socket"].as_str().unwrap_or_default()),
        (true, false) => "enabled, not open".into(),
        (false, _) => "disabled".into(),
    };
    match s["error"].as_str() {
        Some(e) => format!("{text}\n{e}"),
        None => text,
    }
}

/// `gasho-daemon direct …`: asked of the gasho-daemon that runs with `state_dir`, or, when none does, written for the
/// next one. Whether what it says is for the next start, and the text to print.
pub async fn command(credentials: &Path, args: &[String]) -> Result<(bool, String), String> {
    let state_dir = credentials.parent().unwrap_or(Path::new(""));
    let on = match args {
        [a] if a == "enable" => Some(true),
        [a] if a == "disable" => Some(false),
        [a] if a == "status" => None,
        _ => return Err(format!("usage:\n{USAGE}")),
    };
    let control = crate::control::control_socket_of(state_dir);
    if tokio::net::UnixStream::connect(&control).await.is_ok() {
        let op = format!("direct.{}", args[0]);
        let s = crate::control::control_request(&control, &json!({ "op": op }), Duration::from_secs(60)).await?;
        return match s["error"].as_str() {
            Some(e) if s["ok"] != true => Err(e.into()),
            _ => Ok((false, status_text(&s))),
        };
    }
    let kept = record::read(state_dir).map_err(|e| shown(&e))?;
    let mut record = kept.unwrap_or_default();
    if let Some(on) = on {
        if on && let Some(c) = config::registered(credentials)? {
            return Err(registered_with(&c.server));
        }
        if record.machine_id.is_empty() {
            record.machine_id = crate::managed::random_uuid();
        }
        record.enabled = on;
        if on {
            record.handed_to = None;
        }
        record::write(state_dir, &record)?;
    }
    let s = json!({ "enabled": record.enabled, "open": false });
    Ok((true, format!("{} (gasho-daemon does not run)", status_text(&s))))
}

/// What a gasho-daemon that is connected to a Gasho server says of `op`.
pub fn control_registered(op: &str, server: Option<&str>) -> Value {
    match op {
        "direct.enable" => crate::control::failure(&registered_with(server.unwrap_or_default())),
        _ => json!({ "ok": true, "enabled": false, "open": false }),
    }
}

// ---- running anew ----

/// The processes this one has started and did not wait for (the relays of the agents, the terminals), handed to itself
/// run anew, which waits for them: to the kernel they are still its children.
const CHILDREN_ENV: &str = "GASHO_CHILDREN";

static CHILDREN: OnceLock<Vec<i32>> = OnceLock::new();

/// Takes the children of the gasho-daemon before out of the environment. At the start of main.
pub fn take_children() {
    let Ok(text) = std::env::var(CHILDREN_ENV) else { return };
    // SAFETY: called at the start of main, before any other thread runs.
    unsafe { std::env::remove_var(CHILDREN_ENV) };
    let _ = CHILDREN.set(text.split(',').filter_map(|p| p.parse().ok()).collect());
}

/// Waits for those children as they end: one that ended and is not waited for looks as if it still ran.
pub async fn wait_for_children() {
    let mut left = CHILDREN.get().cloned().unwrap_or_default();
    while !left.is_empty() {
        // SAFETY: waitpid(2) of a process by its id, without waiting; the status is not asked for.
        left.retain(|pid| unsafe { libc::waitpid(*pid, std::ptr::null_mut(), libc::WNOHANG) } == 0);
        tokio::time::sleep(LOOK_EVERY).await;
    }
}

/// The processes whose parent this one is, as `ps` lists them.
async fn children() -> Vec<String> {
    let listed = tokio::process::Command::new("ps")
        .args(["-A", "-o", "pid=,ppid="])
        .stdin(std::process::Stdio::null())
        .output()
        .await;
    let Ok(listed) = listed else { return Vec::new() };
    let own = std::process::id().to_string();
    String::from_utf8_lossy(&listed.stdout)
        .lines()
        .filter_map(|l| l.trim().split_once(char::is_whitespace))
        .filter(|(_, parent)| parent.trim() == own)
        .map(|(pid, _)| pid.to_string())
        .collect()
}

/// Runs this program anew in the place of this process, with the same arguments. Returns only when it cannot.
pub async fn exec() -> std::io::Error {
    use std::os::unix::process::CommandExt;
    let children = children().await.join(",");
    std::process::Command::new(crate::install::this_program())
        .args(std::env::args_os().skip(1))
        .env(CHILDREN_ENV, children)
        .exec()
}

#[cfg(test)]
mod tests;
