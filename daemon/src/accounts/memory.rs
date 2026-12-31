// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Where Claude Code's sessions of an account besides "home" keep their memory (4rtofl/Gasho.Epic#1744). Claude Code
// tells such a session a path through its CLAUDE_CONFIG_DIR, whose projects/ is a link into ~/.claude, and asks the
// person each time it writes there, in auto mode too. Given the folder itself (the setting autoMemoryDirectory) it does
// not ask.
//
// The folder must be the one Claude Code picks with "home", or what the person had it remember is not seen: its name is
// made here as Claude Code 2.1.358 makes it (docs/accounts.md tells the rules and how they were checked), and where
// that is not sure, none is given and Claude Code goes on asking.
use std::ffi::OsStr;
use std::io::ErrorKind;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use indexmap::IndexMap;
use serde_json::Value;

/// The setting of Claude Code that names the folder.
pub const MEMORY_SETTING: &str = "autoMemoryDirectory";
/// The longest name Claude Code gives a project's folder: it cuts a longer one, and puts a hash after it.
const LONGEST_NAME: usize = 200;
/// What moves or names the memory's folder in Claude Code's environment.
const MOVED_BY: [&str; 3] = [
    "CLAUDE_CODE_PROJECT_DIR_NAME",
    "CLAUDE_CODE_REMOTE_MEMORY_DIR",
    "CLAUDE_COWORK_MEMORY_PATH_OVERRIDE",
];

/// The memory folder, in the folder `claude_home` of "home", of a session started in `cwd` with `env`. None when
/// Claude Code's own name for it is not sure, or when the person set a memory folder (`--settings`, which it is given
/// in, would win over theirs).
pub fn memory_dir(claude_home: &Path, cwd: &Path, env: &IndexMap<String, String>) -> Option<String> {
    if MOVED_BY
        .iter()
        .any(|name| env.get(*name).is_some_and(|v| !v.is_empty()))
    {
        return None;
    }
    let cwd = std::fs::canonicalize(cwd).ok()?;
    let project = project_of(&cwd)?;
    let folders = cwd.ancestors().take_while(|d| d.starts_with(&project.top));
    let mut settings = vec![claude_home.join("settings.json")];
    for folder in folders.chain([project.named_after.as_path()]) {
        for name in ["settings.json", "settings.local.json"] {
            settings.push(folder.join(".claude").join(name));
        }
    }
    if settings.iter().any(|file| may_set_memory(file)) {
        return None;
    }
    // Without a link on the way: that is what Claude Code asks about.
    let projects = std::fs::canonicalize(claude_home.join("projects")).ok()?;
    let dir = projects.join(name_of(&project.named_after)?).join("memory");
    dir.to_str().map(String::from)
}

/// What Claude Code takes a folder to be part of.
struct Project {
    /// The top of the working tree the folder is in, else the folder itself.
    top: PathBuf,
    /// The path the memory's folder is named after.
    named_after: PathBuf,
}

/// The project of the real path `cwd`. None when what git keeps there does not say it plainly.
fn project_of(cwd: &Path) -> Option<Project> {
    for dir in cwd.ancestors() {
        let dot = dir.join(".git");
        let kind = match std::fs::symlink_metadata(&dot) {
            Ok(m) => m.file_type(),
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(_) => return None,
        };
        let named_after = if kind.is_dir() {
            dir.to_path_buf()
        } else if kind.is_file() {
            named_by_git_file(dir, &dot)?
        } else {
            return None;
        };
        return Some(Project {
            top: dir.to_path_buf(),
            named_after,
        });
    }
    Some(Project {
        top: cwd.to_path_buf(),
        named_after: cwd.to_path_buf(),
    })
}

/// The folder of the repository that `cwd` (without links) is a worktree of; none for any other folder.
pub(super) fn repository_of_worktree(cwd: &Path) -> Option<PathBuf> {
    let p = project_of(cwd)?;
    (p.top == cwd && p.named_after != p.top).then_some(p.named_after)
}

/// What the memory is named after in `dir`, whose `.git` is the file `dot`: `dir` itself in a submodule; in a worktree
/// the main one, or the git folder when that is not a `.git` (a bare repository's, a submodule's in .git/modules).
fn named_by_git_file(dir: &Path, dot: &Path) -> Option<PathBuf> {
    let text = std::fs::read(dot).ok()?;
    let to = text.split(|b| *b == b'\n').next()?.strip_prefix(b"gitdir:")?;
    let git_dir = std::fs::canonicalize(path_in(dir, to)?).ok()?;
    let common = match std::fs::read(git_dir.join("commondir")) {
        Ok(c) => std::fs::canonicalize(path_in(&git_dir, &c)?).ok()?,
        Err(e) if e.kind() == ErrorKind::NotFound => return Some(dir.to_path_buf()),
        Err(_) => return None,
    };
    // Claude Code takes a worktree for its repository's only when the repository knows it at this place.
    let back = std::fs::read(git_dir.join("gitdir")).ok()?;
    let back = std::fs::canonicalize(path_in(&git_dir, &back)?).ok()?;
    if git_dir.parent() != Some(common.join("worktrees").as_path()) || back != dot {
        return None;
    }
    if common.file_name().is_some_and(|n| n == ".git") {
        common.parent().map(Path::to_path_buf)
    } else {
        Some(common)
    }
}

/// A path written in a file of git's, relative to `base`.
fn path_in(base: &Path, text: &[u8]) -> Option<PathBuf> {
    let text = text.trim_ascii();
    (!text.is_empty()).then(|| base.join(OsStr::from_bytes(text)))
}

/// Claude Code's name for the folder of the project at `path`: a "-" for each UTF-16 unit that is not an ASCII letter
/// or digit. None for one it would cut.
fn name_of(path: &Path) -> Option<String> {
    let name: String = path
        .to_str()?
        .encode_utf16()
        .map(|u| match u8::try_from(u) {
            Ok(b) if b.is_ascii_alphanumeric() => char::from(b),
            _ => '-',
        })
        .collect();
    (name.len() <= LONGEST_NAME).then_some(name)
}

/// Whether the settings in `file` set the memory's folder, or cannot be read to tell.
fn may_set_memory(file: &Path) -> bool {
    match std::fs::read(file) {
        Ok(text) => serde_json::from_slice::<Value>(&text).map_or(true, |v| v.get(MEMORY_SETTING).is_some()),
        Err(e) => e.kind() != ErrorKind::NotFound,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_has_a_dash_for_each_utf_16_unit_but_ascii_letters_and_digits() {
        // As Claude Code 2.1.358 named these.
        assert_eq!(name_of(Path::new("/u/Foo.Bar_1")).unwrap(), "-u-Foo-Bar-1");
        assert_eq!(name_of(Path::new("/絵😀e")).unwrap(), "----e");
        assert_eq!(name_of(Path::new("/e\u{301}z")).unwrap(), "-e-z");
    }

    #[test]
    fn an_environment_that_moves_or_names_the_memory_is_given_no_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("claude");
        std::fs::create_dir_all(home.join("projects")).unwrap();
        let mut env = IndexMap::new();
        assert!(memory_dir(&home, tmp.path(), &env).is_some());
        for name in MOVED_BY {
            env.insert(name.to_string(), String::new());
            assert!(memory_dir(&home, tmp.path(), &env).is_some(), "{name}");
            env.insert(name.to_string(), "x".into());
            assert_eq!(memory_dir(&home, tmp.path(), &env), None, "{name}");
            env.clear();
        }
    }

    #[test]
    fn settings_that_cannot_be_read_may_set_the_memorys_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("settings.json");
        assert!(!may_set_memory(&file));
        std::fs::write(&file, "{ not json").unwrap();
        assert!(may_set_memory(&file));
        std::fs::write(&file, "{}").unwrap();
        assert!(!may_set_memory(&file));
    }
}
