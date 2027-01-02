// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The temporary folders of the Claude Codes that Gasho starts (claude-tmp.ts). Claude Code keeps a session's
// scratchpad and the output of its background work in `<CLAUDE_CODE_TMPDIR>/claude-<uid>/<folder>/<session id>/`, and
// leaves them there when the session ends. By default that is in /tmp, which is RAM on a machine where /tmp is a tmpfs.
// Claude Code 2.1.34x and later keep them in `claude-<uid>/s/<12 digits>/` instead, a folder of each process: made when
// it starts (0.2 to 5.7 s before the start `claude agents` tells), new each time it is started again or woken.
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use crate::util::{home_dir, is_inside, resolve};

/// A folder nothing has changed in for this long, of a session that does not run, is removed.
pub const CLAUDE_TMP_MAX_AGE: Duration = Duration::from_secs(72 * 3600);
/// How often the folders left behind are looked for.
pub const CLAUDE_TMP_SWEEP: Duration = Duration::from_secs(3600);

/// Whether a name is a session's id (a UUID in lowercase), as Claude Code names a session's folder.
pub fn is_session_id(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b.iter().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => *c == b'-',
            _ => c.is_ascii_digit() || (b'a'..=b'f').contains(c),
        })
}

/// The folder in `claude-<uid>` that the processes' folders are in.
pub const PROCESS_TMP_DIR: &str = "s";
/// How long before a Claude Code started, and how long after, its folder in `s` may have been made.
pub const MADE_BEFORE_START: Duration = Duration::from_secs(10 * 60);
pub const MADE_AFTER_START: Duration = Duration::from_secs(60);

/// Whether a name is that of a process's folder in `s`: exactly 12 ASCII digits.
pub fn is_process_tmp_name(s: &str) -> bool {
    s.len() == 12 && s.bytes().all(|c| c.is_ascii_digit())
}

/// This process's user id.
pub fn uid() -> u32 {
    gasho_os::machine::uid()
}

/// The folder Claude Code makes in its CLAUDE_CODE_TMPDIR for the user `uid`: Windows gives its users no numbers.
pub fn own_dir(root: &Path, uid: u32) -> PathBuf {
    if cfg!(windows) {
        root.join("claude")
    } else {
        root.join(format!("claude-{uid}"))
    }
}

/// What Claude Code is given as CLAUDE_CODE_TMPDIR: a folder of this daemon's own, in GASHO_CLAUDE_TMPDIR when that is
/// an absolute path, or else in gasho's cache folder. A daemon knows only its own sessions, and would take the folders
/// of another daemon's on the same machine for ones left behind. The daemons are told apart by their state folders.
pub fn claude_tmp_root(state_dir: &Path, chosen: Option<&str>, cache_home: Option<&str>) -> PathBuf {
    let base = match chosen {
        Some(c) if Path::new(c).is_absolute() => PathBuf::from(c),
        _ => match cache_home {
            Some(c) if !c.is_empty() => PathBuf::from(c),
            _ => home_dir().join(".cache"),
        }
        .join("gasho")
        .join("claude-tmp"),
    };
    let digest = ring::digest::digest(&ring::digest::SHA256, resolve(state_dir).to_string_lossy().as_bytes());
    let hex: String = digest.as_ref().iter().map(|b| format!("{b:02x}")).collect();
    base.join(&hex[..12])
}

/// Makes the folder Claude Code puts its own in, and tries making one there, as it will. It ends right after it starts
/// when it cannot, and a folder that is already there can be read-only. Fails when the folder cannot be used.
pub fn prepare_claude_tmp(root: &Path, uid: u32) -> std::io::Result<()> {
    let own = own_dir(root, uid);
    gasho_os::fs::create_private_dir_all(&own)?;
    let try_dir = own.join(format!(".gasho-try-{}", crate::managed::random_hex(4)));
    std::fs::create_dir(&try_dir)?;
    std::fs::remove_dir(&try_dir)
}

/// A real folder: not a symbolic link, and not a file.
fn is_real_dir(dir: &Path) -> bool {
    std::fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir())
}

/// The real folders directly in `dir`, by name.
fn real_dirs_in(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    names.sort();
    names
}

/// The `<folder>` level of Claude Code's layout, as it is on disk, but `s`. Nothing when `claude-<uid>` is not a real
/// folder.
fn project_dirs(root: &Path, uid: u32) -> Vec<PathBuf> {
    let own = own_dir(root, uid);
    if !is_real_dir(&own) {
        return Vec::new();
    }
    real_dirs_in(&own)
        .into_iter()
        .filter(|n| n != PROCESS_TMP_DIR)
        .map(|n| own.join(n))
        .collect()
}

/// The processes' folders in `claude-<uid>/s`, by name, as they are on disk. Nothing when `claude-<uid>` or `s` is not
/// a real folder.
fn process_dirs(root: &Path, uid: u32) -> Vec<String> {
    let own = own_dir(root, uid);
    let s = own.join(PROCESS_TMP_DIR);
    if !is_real_dir(&own) || !is_real_dir(&s) {
        return Vec::new();
    }
    real_dirs_in(&s)
        .into_iter()
        .filter(|n| is_process_tmp_name(n))
        .collect()
}

/// Whether `dir` is a session's folder that may be removed: a real folder whose real path is inside `root`.
fn removable(root: &Path, dir: &Path) -> bool {
    removable_as(root, dir, is_session_id)
}

/// Whether `dir` is a folder named as `named` allows that may be removed: a real folder whose real path is inside
/// `root`.
fn removable_as(root: &Path, dir: &Path, named: fn(&str) -> bool) -> bool {
    if !dir.file_name().and_then(|n| n.to_str()).is_some_and(named) || !is_real_dir(dir) {
        return false;
    }
    match (gasho_os::fs::real_path(root), gasho_os::fs::real_path(dir)) {
        (Ok(real_root), Ok(real_dir)) => real_dir != real_root && is_inside(&real_dir, &real_root),
        _ => false,
    }
}

/// The session whose temporary folder a file is in, by Claude Code's layout (`claude-<uid>/<folder>/<session id>/…`), or
/// the process's folder, as `s/<12 digits>`, in the later one (`claude-<uid>/s/<12 digits>/…`): the names sweep_claude_tmp
/// asks to keep. A fork's conversation still names the files of the one it was forked from.
pub fn session_of_tmp_file(file: &str, uid: u32) -> Option<&str> {
    let parts: Vec<&str> = file.split(std::path::is_separator).collect();
    let own = own_dir(Path::new(""), uid);
    let own = own.to_str()?;
    let at = parts.iter().position(|p| *p == own)?;
    if parts.get(at + 1) == Some(&PROCESS_TMP_DIR) && parts.get(at + 2).is_some_and(|n| is_process_tmp_name(n)) {
        if parts.len() <= at + 3 {
            return None;
        }
        let start: usize = parts[..=at].iter().map(|p| p.len() + 1).sum();
        return Some(&file[start..start + PROCESS_TMP_DIR.len() + 1 + parts[at + 2].len()]);
    }
    let id = *parts.get(at + 2)?;
    (parts.len() > at + 3 && is_session_id(id)).then_some(id)
}

/// The folders Claude Code made for a session under `root`: looked up on disk, never put together from the session's
/// folder.
pub fn session_tmp_dirs(root: &Path, session_id: &str, uid: u32) -> Vec<PathBuf> {
    if !is_session_id(session_id) {
        return Vec::new();
    }
    project_dirs(root, uid)
        .into_iter()
        .map(|p| p.join(session_id))
        .filter(|d| removable(root, d))
        .collect()
}

/// Removes a session's folders under `root`, and returns them. A symbolic link inside is removed, not followed.
pub fn remove_session_tmp(root: &Path, session_id: &str, uid: u32) -> std::io::Result<Vec<PathBuf>> {
    let dirs = session_tmp_dirs(root, session_id, uid);
    for dir in &dirs {
        remove_tree(dir)?;
        // Only when it is empty now.
        if let Some(parent) = dir.parent() {
            let _ = std::fs::remove_dir(parent);
        }
    }
    Ok(dirs)
}

/// `fs.rm(dir, { recursive: true, force: true })`: what is gone already is no failure.
fn remove_tree(dir: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

fn mtime_ms(m: &std::fs::Metadata) -> i64 {
    m.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis() as i64)
}

/// Whether anything in `dir` changed at `since` or later. What cannot be read counts as changed: it is then not
/// removed.
fn changed_since(dir: &Path, since: i64) -> bool {
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        let mut step = || -> std::io::Result<bool> {
            if mtime_ms(&std::fs::symlink_metadata(&folder)?) >= since {
                return Ok(true);
            }
            for entry in std::fs::read_dir(&folder)? {
                let entry = entry?;
                let file = entry.path();
                if entry.file_type()?.is_dir() {
                    folders.push(file);
                } else if mtime_ms(&std::fs::symlink_metadata(&file)?) >= since {
                    return Ok(true);
                }
            }
            Ok(false)
        };
        match step() {
            Ok(true) => return true,
            Ok(false) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(_) => return true,
        }
    }
    false
}

fn ms_of(t: std::time::SystemTime) -> i64 {
    t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

/// Whether a process's folder in `s` may be that of a running Claude Code, by when they started (`startedAt` of
/// `claude agents`; None when a row does not tell): one made from MADE_BEFORE_START before to MADE_AFTER_START after
/// one of them started, however old. A Claude Code whose start is not known may have any of them.
pub fn made_for_running(dir: &Path, started: &[Option<i64>]) -> bool {
    if started.iter().any(Option::is_none) {
        return true;
    }
    let started: Vec<i64> = started.iter().flatten().copied().collect();
    let made = std::fs::symlink_metadata(dir).and_then(|m| m.created()).ok().map(ms_of);
    made_near_a_start(made, &started, |since| changed_since(dir, since))
}

/// made_for_running, for a folder made at `made`. Where that cannot be read (the file system does not record it), a
/// folder that anything in changed after the earliest start less MADE_BEFORE_START is kept (`changed_since`).
fn made_near_a_start(made: Option<i64>, started: &[i64], changed_since: impl FnOnce(i64) -> bool) -> bool {
    let before = MADE_BEFORE_START.as_millis() as i64;
    let after = MADE_AFTER_START.as_millis() as i64;
    match (made, started.iter().min()) {
        (_, None) => false,
        (Some(made), Some(_)) => started.iter().any(|s| (s - before..=s + after).contains(&made)),
        (None, Some(earliest)) => changed_since(earliest - before),
    }
}

/// How many bytes the files in `dir` take, as their sizes say. A symbolic link counts as itself.
fn tree_bytes(dir: &Path) -> u64 {
    let mut bytes = 0;
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.filter_map(|e| e.ok()) {
            match entry.file_type() {
                Ok(t) if t.is_dir() => folders.push(entry.path()),
                Ok(_) => bytes += std::fs::symlink_metadata(entry.path()).map_or(0, |m| m.len()),
                Err(_) => {}
            }
        }
    }
    bytes
}

#[derive(Debug, Default, PartialEq)]
pub struct SweepResult {
    pub removed: Vec<PathBuf>,
    /// What the files in the folders removed took (tree_bytes).
    pub removed_bytes: u64,
    pub failed: Vec<(PathBuf, String)>,
}

/// Removes the sessions' folders under `root` that nothing has changed in for `max_age`, except those `keep` names.
/// Only folders named as a session's id, at the level Claude Code puts them, and the processes' folders in `s`, named
/// with 12 digits, are looked at. `keep` is asked about a process's folder as `s/<12 digits>`.
pub fn sweep_claude_tmp(
    root: &Path,
    keep: impl Fn(&str) -> bool,
    now: i64,
    max_age: Duration,
    uid: u32,
) -> SweepResult {
    let mut result = SweepResult::default();
    let since = now - max_age.as_millis() as i64;
    let mut sweep = |name: &str, dir: PathBuf, named: fn(&str) -> bool| {
        if keep(name) || !removable_as(root, &dir, named) || changed_since(&dir, since) {
            return;
        }
        // Reading a large folder takes a while: the session may have been opened again meanwhile.
        if keep(name) {
            return;
        }
        let bytes = tree_bytes(&dir);
        match remove_tree(&dir) {
            Ok(()) => {
                result.removed.push(dir);
                result.removed_bytes += bytes;
            }
            Err(e) => result.failed.push((dir, e.to_string())),
        }
    };
    for project in project_dirs(root, uid) {
        for name in real_dirs_in(&project) {
            sweep(&name, project.join(&name), is_session_id);
        }
        // Only when it is empty now.
        let _ = std::fs::remove_dir(&project);
    }
    // `s` itself stays: the Claude Codes that start next make their folders in it.
    let s = own_dir(root, uid).join(PROCESS_TMP_DIR);
    for name in process_dirs(root, uid) {
        sweep(&format!("{PROCESS_TMP_DIR}/{name}"), s.join(&name), is_process_tmp_name);
    }
    result
}

#[cfg(all(test, unix))]
mod tests;
