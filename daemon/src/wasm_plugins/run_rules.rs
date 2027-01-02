// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What process.run and process.spawn may be given besides the command's name and its arguments: which program a name
//! is, which folder it runs in, and which variables it gets (4rtofl/Gasho.Epic#1338).

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

/// The variables a component may give a command: how it writes its output, nothing that says what it runs or reads. The
/// rest of its environment is gasho-daemon's own.
pub const ENV: &[&str] = &["GIT_OPTIONAL_LOCKS", "LC_ALL", "LANG", "NO_COLOR"];

/// The first name of `env` that is not one of ENV.
pub fn refused_name(env: &[(String, String)]) -> Option<&str> {
    env.iter().map(|(k, _)| k.as_str()).find(|k| !ENV.contains(k))
}

/// The file that runs for `program` (PartHost::program), as an absolute path: a name is looked for on `path` (PATH, of
/// gasho-daemon) in the absolute folders alone, as a relative one would be a folder of where the command runs, which the
/// component may write to. None when there is none.
pub fn find_program(program: &str, path: Option<&OsStr>) -> Option<PathBuf> {
    // GASHO_CLAUDE_BIN and the like may be paths.
    if program.contains(std::path::is_separator) {
        return Some(crate::util::resolve(Path::new(program)));
    }
    if program.is_empty() {
        return None;
    }
    std::env::split_paths(&absolute_path(path)?)
        .find_map(|d| gasho_os::process::find_program(&d.join(program).to_string_lossy(), None))
}

/// `path` (PATH) with its absolute folders alone, for a command too: what it looks for by a name (`#!/usr/bin/env node`)
/// is not in the folder it runs in. None when there is none: an empty PATH would be that folder.
pub fn absolute_path(path: Option<&OsStr>) -> Option<OsString> {
    let folders: Vec<PathBuf> = std::env::split_paths(path?).filter(|d| d.is_absolute()).collect();
    if folders.is_empty() {
        return None;
    }
    std::env::join_paths(folders).ok()
}

/// `cwd` without symbolic links and "..", when it is a folder that is one of `exact`, or one of `roots` or in one: these
/// are read in the same way.
pub fn folder(cwd: &Path, roots: &[PathBuf], exact: &[PathBuf]) -> Option<PathBuf> {
    if !cwd.is_absolute() {
        return None;
    }
    let real = |p: &PathBuf| gasho_os::fs::real_path(p).ok();
    let cwd = gasho_os::fs::real_path(cwd).ok().filter(|c| c.is_dir())?;
    let allowed =
        roots.iter().filter_map(real).any(|r| cwd.starts_with(r)) || exact.iter().filter_map(real).any(|e| cwd == e);
    allowed.then_some(cwd)
}

#[cfg(all(test, unix))]
mod tests;
