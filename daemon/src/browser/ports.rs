// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The TCP ports that the person's processes listen on, for the app to offer as pages. Read from the system's own lists
// (/proc on Linux, lsof on macOS): no port is connected to, and of a process only its name is told, since its arguments
// may hold secrets.
use std::collections::BTreeMap;

use gasho_protocol::{BrowserPort, Int};

const LIMIT: usize = 100;
const NAME: usize = 100;

/// `not` is the process groups that are left out (the browsers' Chromiums), as gasho-daemon itself is.
pub async fn listening(not: &[i32]) -> Result<Vec<BrowserPort>, String> {
    let me = std::process::id() as i32;
    let ours = |pid: i32| pid == me || gasho_os::process::group_of(pid).is_some_and(|g| not.contains(&g));
    let mut ports: BTreeMap<u16, Option<String>> = BTreeMap::new();
    for (port, process) in found().await? {
        if process.as_ref().is_some_and(|(pid, _)| ours(*pid)) {
            continue;
        }
        let name = process
            .map(|(_, n)| n.chars().take(NAME).collect::<String>())
            .filter(|n| !n.is_empty());
        let known = ports.entry(port).or_default();
        if known.is_none() {
            *known = name;
        }
    }
    Ok(ports
        .into_iter()
        .take(LIMIT)
        .map(|(port, process)| BrowserPort {
            port: Int(port.into()),
            process,
        })
        .collect())
}

/// A port, and the process that listens on it (its ID and name) when it can be told.
pub(super) type Found = (u16, Option<(i32, String)>);

#[cfg(target_os = "linux")]
pub(super) async fn found() -> Result<Vec<Found>, String> {
    // There may be many processes to look through.
    tokio::task::spawn_blocking(from_proc)
        .await
        .unwrap_or_else(|e| Err(e.to_string()))
}

#[cfg(target_os = "linux")]
fn from_proc() -> Result<Vec<Found>, String> {
    let me = gasho_os::machine::uid().to_string();
    let mut sockets: Vec<(u16, String)> = Vec::new();
    for file in ["/proc/net/tcp", "/proc/net/tcp6"] {
        let text = match std::fs::read_to_string(file) {
            Ok(t) => t,
            // Without IPv6 there is no tcp6.
            Err(_) if file.ends_with('6') => continue,
            Err(e) => return Err(format!("待ち受けているポートを読めませんでした：{e}")),
        };
        sockets.extend(text.lines().skip(1).filter_map(|l| listener(l, &me)));
    }
    let mut owners = std::collections::HashMap::new();
    for p in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Some(pid) = p.file_name().to_str().and_then(|n| n.parse::<i32>().ok()) else {
            continue;
        };
        // Those of others cannot be read.
        for fd in std::fs::read_dir(p.path().join("fd")).into_iter().flatten().flatten() {
            if let Ok(to) = std::fs::read_link(fd.path())
                && let Some(inode) = to
                    .to_str()
                    .and_then(|t| t.strip_prefix("socket:["))
                    .and_then(|t| t.strip_suffix(']'))
            {
                owners.entry(inode.to_string()).or_insert(pid);
            }
        }
    }
    Ok(sockets
        .into_iter()
        .map(|(port, inode)| {
            let process = owners.get(&inode).map(|pid| {
                let name = std::fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default();
                (*pid, name.trim().to_string())
            });
            (port, process)
        })
        .collect())
}

/// The browsers of sessions are not for Windows yet (process.rs): nothing asks for what they could open.
#[cfg(windows)]
pub(super) async fn found() -> Result<Vec<Found>, String> {
    Ok(Vec::new())
}

/// The port and the inode of a line of /proc/net/tcp that is a socket of the user `uid` that listens.
#[cfg(target_os = "linux")]
fn listener(line: &str, uid: &str) -> Option<(u16, String)> {
    let f: Vec<&str> = line.split_whitespace().collect();
    // 0A: LISTEN.
    if *f.get(3)? != "0A" || *f.get(7)? != uid {
        return None;
    }
    let port = u16::from_str_radix(f[1].rsplit(':').next()?, 16).ok()?;
    Some((port, f.get(9)?.to_string()))
}

/// Not on a thread of its own: every process is started on the runtime's (runtime() in main.rs).
#[cfg(target_os = "macos")]
pub(super) async fn found() -> Result<Vec<Found>, String> {
    let me = gasho_os::machine::uid().to_string();
    let args = ["-nP", "-a", "-u", &me, "-iTCP", "-sTCP:LISTEN", "+c", "0", "-F", "pcn"];
    let out = match crate::util::run("/usr/sbin/lsof", &args, &crate::util::Run::default()).await {
        Ok(out) => out,
        // It ends with 1 when there are none, too.
        Err(e) if e.code.is_some() && !e.killed => e.stdout,
        Err(e) => return Err(format!("待ち受けているポートを読めませんでした：{}", e.message)),
    };
    Ok(from_lsof(&out))
}

/// `lsof -F pcn`: a process's ID (p) and name (c), then the address (n) of each of its sockets.
#[cfg(any(target_os = "macos", all(test, unix)))]
fn from_lsof(text: &str) -> Vec<Found> {
    let (mut pid, mut name) = (0, String::new());
    let mut out = Vec::new();
    for line in text.lines() {
        let Some(kind) = line.chars().next() else { continue };
        let value = &line[kind.len_utf8()..];
        match kind {
            'p' => (pid, name) = (value.parse().unwrap_or(0), String::new()),
            // It writes a space as \x20.
            'c' => name = value.replace("\\x20", " "),
            'n' => {
                if let Some(port) = value.rsplit(':').next().and_then(|p| p.parse().ok()) {
                    out.push((port, Some((pid, name.clone()))));
                }
            }
            _ => {}
        }
    }
    out
}

#[cfg(all(test, unix))]
mod tests;
