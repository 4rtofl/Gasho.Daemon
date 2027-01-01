// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The settings of this working server that change what gasho-daemon does on its own (4rtofl/Gasho.Epic#1179), turned on
// and off with `gasho-daemon setting on|off <name>` (4rtofl/Gasho.Epic#1016: such a change is asked for, never made by
// gasho-daemon itself). They are kept in the state folder's settings.json, which this file alone reads and writes;
// gasho-daemon reads it again each time a session starts, so a change holds from the next session on, and over
// restarts. A setting not in the file is as Settings::default() has it: codex-acp off, acp-relay on.
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

/// Codex's sessions run over ACP, with codex-acp (codex_acp.rs), when codex-acp is found.
pub const CODEX_ACP: &str = "codex-acp";
/// The sessions over ACP run in a relay of their own, which outlives a restart of gasho-daemon (4rtofl/Gasho.Daemon#350).
pub const ACP_RELAY: &str = "acp-relay";

/// The settings, and what each does, as `setting list` says it.
pub const KNOWN: [(&str, &str); 2] = [
    (
        CODEX_ACP,
        "Codex のセッションを、app-server ではなく codex-acp（ACP）で動かす",
    ),
    (
        ACP_RELAY,
        "ACP のセッション（Antigravity・Qwen Code と、codex-acp で動かす Codex）を、gasho-daemon とは別の中継のプロセスで動かし、gasho-daemon を起動し直してもターンを続ける",
    ),
];

/// The file, in the state folder.
pub const FILE: &str = "settings.json";

/// The settings as they are now.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    pub codex_acp: bool,
    pub acp_relay: bool,
}

/// The settings where nothing was set.
impl Default for Settings {
    fn default() -> Settings {
        Settings {
            codex_acp: false,
            acp_relay: true,
        }
    }
}

impl Settings {
    pub fn get(&self, name: &str) -> Option<bool> {
        match name {
            CODEX_ACP => Some(self.codex_acp),
            ACP_RELAY => Some(self.acp_relay),
            _ => None,
        }
    }
}

fn file_of(state_dir: &Path) -> PathBuf {
    state_dir.join(FILE)
}

/// What the file holds: an object (empty when there is none). Err: it cannot be read, or is not an object.
fn read_object(file: &Path) -> Result<Map<String, Value>, String> {
    match std::fs::read_to_string(file) {
        Ok(text) => match serde_json::from_str::<Value>(&text) {
            Ok(Value::Object(o)) => Ok(o),
            Ok(_) => Err(format!("{}: JSON のオブジェクトではありません", file.display())),
            Err(e) => Err(format!("{}: {e}", file.display())),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Map::new()),
        Err(e) => Err(format!("{}: {e}", file.display())),
    }
}

/// Whether the file holds the setting `name` as on, or, without it, whether it is on where nothing was set.
fn is_on(o: &Map<String, Value>, name: &str) -> bool {
    o.get(name)
        .and_then(Value::as_bool)
        .unwrap_or_else(|| Settings::default().get(name).unwrap_or(false))
}

/// The settings kept in `state_dir`. A file that cannot be read leaves each as where nothing was set (and is logged).
pub fn read(state_dir: &Path) -> Settings {
    let file = file_of(state_dir);
    let o = read_object(&file).unwrap_or_else(|e| {
        crate::log!("could not read {e}; every setting is as where nothing was set");
        Map::new()
    });
    Settings {
        codex_acp: is_on(&o, CODEX_ACP),
        acp_relay: is_on(&o, ACP_RELAY),
    }
}

/// Turns the setting `name` on or off, keeping what else the file has; says whether it changed. The file is written
/// beside itself and renamed over, readable by its user alone, so that an exit while writing leaves the last one.
pub fn set(state_dir: &Path, name: &str, on: bool) -> Result<bool, String> {
    if !KNOWN.iter().any(|(n, _)| *n == name) {
        return Err(unknown(name));
    }
    let file = file_of(state_dir);
    let mut o = read_object(&file)?;
    let before = is_on(&o, name);
    if before == on && o.contains_key(name) {
        return Ok(false);
    }
    o.insert(name.into(), Value::Bool(on));
    let text = format!("{}\n", crate::js::stringify_pretty(&Value::Object(o)));
    write_over(&file, &text).map_err(|e| format!("{}: {e}", file.display()))?;
    Ok(before != on)
}

pub(crate) fn write_over(file: &Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = file.with_extension("json.tmp");
    {
        use std::io::Write;
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        let mut f = o.open(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
    }
    std::fs::rename(&tmp, file)
}

fn unknown(name: &str) -> String {
    let names: Vec<&str> = KNOWN.iter().map(|(n, _)| *n).collect();
    format!("その設定はありません：{name}（{} のどれか）", names.join("・"))
}

pub const USAGE: &str =
    "  setting list                                     list the settings of this working server and whether each is on
  setting on NAME | setting off NAME               turn a setting on or off (codex-acp, acp-relay); kept in the
                                                   state folder, it holds from the next session started";

/// `gasho-daemon setting …`: what to print, or why not.
pub fn command(state_dir: &Path, args: &[String]) -> Result<String, String> {
    let usage = || format!("usage:\n{USAGE}");
    match args.first().map(String::as_str) {
        Some("list") | None => {
            let now = read(state_dir);
            Ok(KNOWN
                .iter()
                .map(|(name, about)| {
                    let on = if now.get(name) == Some(true) { "on" } else { "off" };
                    format!("{name}\t{on}\t{about}")
                })
                .collect::<Vec<_>>()
                .join("\n"))
        }
        Some(word @ ("on" | "off")) => {
            let Some(name) = args.get(1) else {
                return Err(usage());
            };
            let on = word == "on";
            let changed = set(state_dir, name, on)?;
            Ok(match (changed, on) {
                (true, true) => format!("{name} を On にしました。次に始めるセッションから効きます。"),
                (true, false) => format!("{name} を Off にしました。次に始めるセッションから効きます。"),
                (false, true) => format!("{name} は、すでに On です。"),
                (false, false) => format!("{name} は、すでに Off です。"),
            })
        }
        _ => Err(usage()),
    }
}

#[cfg(test)]
mod tests;
