// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What the direct way keeps in the state folder (4rtofl/Gasho.Epic#2164): direct.json, whether it is enabled and what
// the person set from a screen connected directly (the headings, where the worktrees are put, their names, the
// defaults), which a registration hands over to the Gasho server; and direct-log.json, the notifications and what the
// screens asked, which it does not.
use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use gasho_protocol::{HandoverRequest, SidebarItemsPrefs, WorktreeHeading};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::util::json_error;

const FILE: &str = "direct.json";
const LOG_FILE: &str = "direct-log.json";

/// The headings until someone changes them: the Gasho server's, with its ids.
const HEADINGS: [(&str, &str); 2] = [("in-progress", "進行中"), ("in-review", "レビュー待ち")];

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Record {
    /// The direct way is open while gasho-daemon runs. False again once all was handed over.
    pub enabled: bool,
    /// The machine's id for the screens connected directly: the Gasho server gives it another when it is registered.
    pub machine_id: String,
    /// The settings, under the keys and in the form the Gasho server keeps them (meta of hub.db).
    pub meta: BTreeMap<String, String>,
    /// None while nobody changed them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub headings: Option<Vec<WorktreeHeading>>,
    /// The heading each worktree was put in, by the worktree's folder.
    pub worktree_headings: BTreeMap<String, String>,
    pub worktree_names: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sidebar_items: Option<SidebarItemsPrefs>,
    /// The Gasho server that took all of this.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub handed_to: Option<String>,
}

impl Record {
    pub fn headings(&self) -> Vec<WorktreeHeading> {
        self.headings.clone().unwrap_or_else(|| {
            let heading = |(id, title): (&str, &str)| WorktreeHeading {
                id: id.into(),
                title: title.into(),
            };
            HEADINGS.into_iter().map(heading).collect()
        })
    }

    /// What the Gasho server is given of it.
    pub fn handover(&self) -> HandoverRequest {
        HandoverRequest {
            headings: self.headings(),
            meta: self.meta.clone().into_iter().collect(),
            sidebar_items: self.sidebar_items.clone(),
            worktree_headings: self.worktree_headings.clone().into_iter().collect(),
            worktree_names: self.worktree_names.clone().into_iter().collect(),
        }
    }
}

pub fn file_of(state_dir: &Path) -> PathBuf {
    state_dir.join(FILE)
}

/// The record kept; None when there is none. Err: it cannot be read, and is not to be written over; why, as a line of the
/// log has it (`util::aside`).
pub fn read(state_dir: &Path) -> Result<Option<Record>, String> {
    let file = file_of(state_dir);
    match std::fs::read_to_string(&file) {
        Ok(text) => serde_json::from_str(&text)
            .map(Some)
            .map_err(|e| format!("{}: {}", file.display(), json_error(&e))),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", file.display())),
    }
}

pub fn write(state_dir: &Path, r: &Record) -> Result<(), String> {
    let file = file_of(state_dir);
    let text = serde_json::to_string_pretty(r).map_err(|e| e.to_string())?;
    crate::settings::write_over(&file, &format!("{text}\n")).map_err(|e| format!("{}: {e}", file.display()))
}

/// Whether the direct way is enabled, as kept: not when it cannot be read.
pub fn enabled(state_dir: &Path) -> bool {
    matches!(read(state_dir), Ok(Some(r)) if r.enabled)
}

/// The notifications and the events the screens are shown as they connect, oldest first.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Log {
    pub notifications: Vec<Value>,
    pub events: Vec<Value>,
    /// What the screens asked (the events whose name starts with "Gasho:"), which the many hooks do not push out.
    pub operations: Vec<Value>,
    /// When the inputs were sent.
    pub sent_at: Vec<i64>,
}

const MAX_NOTIFICATIONS: usize = 100;
pub const MAX_EVENTS: usize = 200;
const MAX_OPERATIONS: usize = 200;
const MAX_SENT: usize = 2000;
const SENT_FOR: i64 = 48 * 3600 * 1000;

impl Log {
    /// Forgets the oldest of what is more than it keeps.
    pub fn trim(&mut self, now: i64) {
        fn last<T>(list: &mut Vec<T>, most: usize) {
            list.drain(..list.len().saturating_sub(most));
        }
        last(&mut self.notifications, MAX_NOTIFICATIONS);
        last(&mut self.events, MAX_EVENTS);
        last(&mut self.operations, MAX_OPERATIONS);
        self.sent_at.retain(|at| now - at < SENT_FOR);
        last(&mut self.sent_at, MAX_SENT);
    }
}

/// An empty one where it cannot be read: nothing in it is needed.
pub fn read_log(state_dir: &Path) -> Log {
    std::fs::read_to_string(state_dir.join(LOG_FILE))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

pub fn write_log(state_dir: &Path, log: &Log) -> Result<(), String> {
    let file = state_dir.join(LOG_FILE);
    let text = serde_json::to_string(log).map_err(|e| e.to_string())?;
    crate::settings::write_over(&file, &text).map_err(|e| format!("{}: {e}", file.display()))
}
