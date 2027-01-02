// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Finds Claude Code sessions on this machine (sessions.ts). `claude agents --json` is the supported interface;
// ~/.claude/sessions/<pid>.json is internal and only read for the Remote Control session id, for the state Claude Code
// recorded there last (the list takes seconds on a busy machine, 20 s and more) and for the conversation it names
// (/clear changes it).
use std::path::Path;
use std::time::Duration;

use gasho_protocol::{Int, RcMode, SessionStatus};
use serde_json::Value;

use crate::managed::is_alive;
use crate::util::{Run, run, str_of, tmp_dir};

/// A row of `claude agents --json`. The numbers the protocol has as integers are rounded, and left out when they are
/// no numbers (4rtofl/Gasho.Hub#1).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AgentRow {
    pub pid: Option<Int>,
    pub cwd: Option<String>,
    pub kind: Option<String>,
    pub started_at: Option<Int>,
    pub session_id: Option<String>,
    pub name: Option<String>,
    pub status: Option<String>,
    pub waiting_for: Option<String>,
    pub state: Option<String>,
}

impl AgentRow {
    pub fn of(v: &Value) -> AgentRow {
        let s = |k: &str| str_of(v.get(k)).map(str::to_string);
        AgentRow {
            pid: v.get("pid").and_then(Int::from_json),
            cwd: s("cwd"),
            kind: s("kind"),
            started_at: v.get("startedAt").and_then(Int::from_json),
            session_id: s("sessionId"),
            name: s("name"),
            status: s("status"),
            waiting_for: s("waitingFor"),
            state: s("state"),
        }
    }
}

/// The rows of `claude agents --json`. Output in another form fails as unreadable output does: taken as no rows, it
/// would end every session (4rtofl/Gasho.Epic#34).
pub fn agents_of(stdout: &str) -> Result<Vec<AgentRow>, String> {
    let data: Value = serde_json::from_str(stdout).map_err(|e| format!("claude agents --json: {e}"))?;
    let rows = data.as_array().ok_or("claude agents --json printed no array")?;
    Ok(rows.iter().map(AgentRow::of).collect())
}

/// The rows of `claude agents --json`, run with gasho-daemon's environment and `env` (an account's, accounts.rs); or why
/// there are none, as a line of the log has it (`util::aside`).
pub async fn list_agents(claude_bin: &str, env: &[(String, String)]) -> Result<Vec<AgentRow>, String> {
    let tmp = tmp_dir();
    // An API connection's: with the sessions' environment only, not gasho-daemon's own login.
    let api = crate::accounts::is_api_env(env);
    let env: Vec<(String, String)> = match api {
        true => crate::managed::own_clean_env()
            .into_iter()
            .chain(env.iter().cloned())
            .collect(),
        false => env.to_vec(),
    };
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let o = Run {
        cwd: Some(&tmp),
        env: &env,
        clear_env: api,
        // It took 21 to 27 s on a Mac with a load average of 170 (2026-11-18); stopped earlier, it printed nothing.
        timeout: Duration::from_secs(60),
        max_buffer: 10 * 1024 * 1024,
        ..Run::default()
    };
    let stdout = run(claude_bin, &["agents", "--json"], &o)
        .await
        .map_err(|e| e.logged())?;
    agents_of(&stdout)
}

pub fn map_status(row: &AgentRow) -> SessionStatus {
    match row.status.as_deref() {
        Some("busy") => return SessionStatus::Busy,
        Some("waiting") => return SessionStatus::Waiting,
        Some("idle") => return SessionStatus::Idle,
        _ => {}
    }
    // Background sessions report `state` instead.
    match row.state.as_deref() {
        Some("working") => SessionStatus::Busy,
        Some("blocked") => SessionStatus::Waiting,
        Some("done" | "failed" | "stopped") => SessionStatus::Idle,
        _ => SessionStatus::Unknown,
    }
}

/// Whether a change in Claude Code's sessions folder may be a session that started or ended: a file made or removed, or
/// changes that may have been missed. A session writes its file again whenever its state changes, which is a
/// modification (on macOS, the writes in the first seconds after a file was made are also marked as its making).
pub fn may_start_or_end(e: &notify::Result<notify::Event>) -> bool {
    use notify::EventKind;
    match e {
        Ok(e) => e.need_rescan() || matches!(e.kind, EventKind::Create(_) | EventKind::Remove(_)),
        Err(_) => true,
    }
}

/// Whether a change in Claude Code's sessions folder may be a session's state written: anything but a file opened or
/// read. On Linux the folder is told of every opening of its files, the daemon's own reads of the states among them:
/// those would have the states read again, and again, every STATUS_READ_DELAY (4rtofl/Gasho.Epic#639).
pub fn may_change_state(e: &notify::Result<notify::Event>) -> bool {
    use notify::EventKind;
    use notify::event::{AccessKind, AccessMode};
    match e {
        Ok(e) => {
            e.need_rescan()
                || !matches!(e.kind, EventKind::Access(a) if !matches!(a, AccessKind::Close(AccessMode::Write)))
        }
        Err(_) => true,
    }
}

/// What ~/.claude/sessions/<pid>.json says.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RegistryInfo {
    pub session_id: Option<String>,
    pub cwd: Option<String>,
    pub bridge_session_id: Option<String>,
    pub entrypoint: Option<String>,
    /// "busy", "waiting", "idle", or "shell" (Claude's turn has ended and only shells and monitors run on).
    pub status: Option<String>,
    pub waiting_for: Option<String>,
    /// When Claude Code wrote that state (ms).
    pub status_at: Option<f64>,
    /// The session's name, as `claude agents --json` lists it (/rename changes it).
    pub name: Option<String>,
    /// When its Claude Code started (ms), as `claude agents --json` lists it: another process given the PID of one
    /// that ended has another.
    pub started_at: Option<Int>,
}

pub fn registry_of(text: &str) -> Option<RegistryInfo> {
    let d: Value = serde_json::from_str(text).ok()?;
    let s = |k: &str| str_of(d.get(k)).map(str::to_string);
    Some(RegistryInfo {
        session_id: s("sessionId"),
        cwd: s("cwd"),
        bridge_session_id: s("bridgeSessionId"),
        entrypoint: s("entrypoint"),
        status: s("status"),
        waiting_for: s("waitingFor"),
        status_at: d.get("statusUpdatedAt").and_then(Value::as_f64).filter(|n| *n != 0.0),
        name: s("name"),
        started_at: d.get("startedAt").and_then(Int::from_json),
    })
}

pub async fn read_registry(claude_dir: &Path, pid: Int) -> Option<RegistryInfo> {
    let text = tokio::fs::read_to_string(claude_dir.join("sessions").join(format!("{pid}.json")))
        .await
        .ok()?;
    registry_of(&text)
}

/// What the files of ~/.claude/sessions say of the processes that run, each by its PID: also of a session that
/// `claude agents` leaves out. A process that was given the PID of one that ended counts as it.
pub async fn read_running(claude_dir: &Path) -> std::io::Result<Vec<(i64, RegistryInfo)>> {
    let mut files = match tokio::fs::read_dir(claude_dir.join("sessions")).await {
        Ok(d) => d,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut running = Vec::new();
    while let Some(f) = files.next_entry().await? {
        let pid: Option<i64> = f
            .file_name()
            .to_str()
            .and_then(|n| n.strip_suffix(".json")?.parse().ok());
        if let Some(pid) = pid.filter(|p| *p > 0 && is_alive(*p))
            && let Some(info) = read_registry(claude_dir, Int(pid)).await
        {
            running.push((pid, info));
        }
    }
    Ok(running)
}

/// Gasho's state of a session: the one Claude Code wrote last in its file, else the list's. "shell" is idle: Claude
/// waits for the person then, while only shells and monitors run on.
pub fn session_status(row: Option<&AgentRow>, registry: Option<&RegistryInfo>) -> SessionStatus {
    match registry.and_then(|r| r.status.as_deref()) {
        Some("busy") => SessionStatus::Busy,
        Some("waiting") => SessionStatus::Waiting,
        Some("idle" | "shell") => SessionStatus::Idle,
        _ => row.map_or(SessionStatus::Unknown, map_status),
    }
}

/// What a session waits for, from where its state came (see session_status).
pub fn waiting_for_of(row: Option<&AgentRow>, registry: Option<&RegistryInfo>) -> Option<String> {
    match registry {
        Some(r) if r.status.as_deref().is_some_and(|s| !s.is_empty()) => r.waiting_for.clone(),
        _ => row.and_then(|r| r.waiting_for.clone()),
    }
}

pub fn rc_mode_of(reg: Option<&RegistryInfo>) -> RcMode {
    match reg {
        Some(r) if r.bridge_session_id.as_deref().is_some_and(|s| !s.is_empty()) => {
            // Children of `claude remote-control` run as SDK processes; interactive sessions run as `cli`.
            if r.entrypoint.as_deref() == Some("sdk-cli") {
                RcMode::Server
            } else {
                RcMode::Interactive
            }
        }
        _ => RcMode::None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_list_leniently() {
        let rows = agents_of(
            r#"[{"pid":12.6,"cwd":"/w","startedAt":"soon","sessionId":"s","status":"busy","extra":1},{"pid":-3},7]"#,
        )
        .unwrap();
        assert_eq!(rows[0].pid, Some(Int(13)));
        assert_eq!(rows[0].started_at, None);
        assert_eq!(rows[0].cwd.as_deref(), Some("/w"));
        assert_eq!(rows[1].pid, Some(Int(-3)));
        assert_eq!(rows[2], AgentRow::default());
        assert!(agents_of(r#"{"agents":[]}"#).is_err());
        assert!(agents_of("").is_err());
    }

    #[test]
    fn states_as_sessions_ts() {
        let row = |status: Option<&str>, state: Option<&str>| AgentRow {
            status: status.map(Into::into),
            state: state.map(Into::into),
            ..AgentRow::default()
        };
        assert_eq!(map_status(&row(Some("waiting"), None)), SessionStatus::Waiting);
        assert_eq!(map_status(&row(Some("other"), Some("failed"))), SessionStatus::Idle);
        assert_eq!(map_status(&row(None, Some("working"))), SessionStatus::Busy);
        assert_eq!(map_status(&row(None, None)), SessionStatus::Unknown);
        let reg = |status: &str| RegistryInfo {
            status: Some(status.into()),
            waiting_for: None,
            ..RegistryInfo::default()
        };
        let busy = row(Some("busy"), None);
        assert_eq!(session_status(Some(&busy), Some(&reg("shell"))), SessionStatus::Idle);
        assert_eq!(session_status(Some(&busy), Some(&reg("odd"))), SessionStatus::Busy);
        assert_eq!(session_status(None, None), SessionStatus::Unknown);
        let waiting = AgentRow {
            waiting_for: Some("input needed".into()),
            ..busy.clone()
        };
        assert_eq!(waiting_for_of(Some(&waiting), Some(&reg("busy"))), None);
        assert_eq!(waiting_for_of(Some(&waiting), None).as_deref(), Some("input needed"));
    }

    #[test]
    fn only_a_file_made_or_removed_or_changes_missed_may_be_a_session_that_started_or_ended() {
        use notify::event::{CreateKind, DataChange, Event, EventKind, Flag, ModifyKind, RemoveKind};
        let event = |kind| Ok(Event::new(kind));
        assert!(!may_start_or_end(&event(EventKind::Modify(ModifyKind::Data(
            DataChange::Content
        )))));
        assert!(may_start_or_end(&event(EventKind::Create(CreateKind::File))));
        assert!(may_start_or_end(&event(EventKind::Remove(RemoveKind::File))));
        assert!(may_start_or_end(&Ok(
            Event::new(EventKind::Other).set_flag(Flag::Rescan)
        )));
        assert!(may_start_or_end(&Err(notify::Error::generic("gone"))));
    }

    #[test]
    fn a_file_only_opened_or_read_is_no_state_written() {
        use notify::event::{
            AccessKind, AccessMode, CreateKind, DataChange, Event, EventKind, Flag, MetadataKind, ModifyKind,
            RemoveKind,
        };
        let event = |kind| Ok(Event::new(kind));
        for kind in [
            AccessKind::Open(AccessMode::Any),
            AccessKind::Open(AccessMode::Read),
            AccessKind::Read,
            AccessKind::Close(AccessMode::Read),
            AccessKind::Any,
        ] {
            assert!(!may_change_state(&event(EventKind::Access(kind))), "{kind:?}");
        }
        for kind in [
            EventKind::Access(AccessKind::Close(AccessMode::Write)),
            EventKind::Modify(ModifyKind::Data(DataChange::Content)),
            EventKind::Modify(ModifyKind::Metadata(MetadataKind::Any)),
            EventKind::Create(CreateKind::File),
            EventKind::Remove(RemoveKind::File),
            EventKind::Any,
        ] {
            assert!(may_change_state(&event(kind)), "{kind:?}");
        }
        assert!(may_change_state(&Ok(
            Event::new(EventKind::Access(AccessKind::Read)).set_flag(Flag::Rescan)
        )));
        assert!(may_change_state(&Err(notify::Error::generic("gone"))));
    }

    #[test]
    fn remote_control() {
        let reg = |bridge: Option<&str>, entry: &str| RegistryInfo {
            bridge_session_id: bridge.map(Into::into),
            entrypoint: Some(entry.into()),
            ..RegistryInfo::default()
        };
        assert_eq!(rc_mode_of(Some(&reg(Some("session_1"), "sdk-cli"))), RcMode::Server);
        assert_eq!(rc_mode_of(Some(&reg(Some("session_1"), "cli"))), RcMode::Interactive);
        assert_eq!(rc_mode_of(Some(&reg(None, "cli"))), RcMode::None);
        assert_eq!(rc_mode_of(None), RcMode::None);
        let r = registry_of(r#"{"sessionId":"s","status":"idle","statusUpdatedAt":5}"#).unwrap();
        assert_eq!((r.status.as_deref(), r.status_at), (Some("idle"), Some(5.0)));
        assert_eq!((r.name, r.started_at), (None, None));
        // The name and the start as `claude agents --json` lists them.
        let r = registry_of(r#"{"sessionId":"s","name":"impl-79","startedAt":1765000000123}"#).unwrap();
        assert_eq!(
            (r.name.as_deref(), r.started_at),
            (Some("impl-79"), Some(Int(1_765_000_000_123)))
        );
    }
}
