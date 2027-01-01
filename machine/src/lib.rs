// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Which machine a program of Gasho runs on, as it tells the Gasho server (`MachineHost`): a mark that is the same for
//! the gasho-daemon, the gasho-senju and the gasho-hub of a machine, so that a screen shows them as one machine, and
//! the kind of its OS (4rtofl/Gasho.Epic#2165).
//!
//! The mark is random, kept in one file that all of them read, and made by the first that finds none. It is made of
//! nothing of the machine: nothing can be read from it, nor guessed and compared. gasho-hub does the same in Go
//! (Gasho.Hub's go/internal/machinehost): what changes here changes there.
use std::ffi::OsString;
use std::fs;
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};

use gasho_protocol::{MachineHost, MachineOs};

/// How many times `mark` looks again after another program was there first, or after it replaced what is no mark.
const TRIES: usize = 5;
const MAX_NAME: usize = 60;

/// This machine, with the mark in `mark_file()`.
pub fn host() -> MachineHost {
    host_of(mark_file().as_deref())
}

/// This machine, with the mark in `file`. Without one when it can be neither read nor made.
pub fn host_of(file: Option<&Path>) -> MachineHost {
    MachineHost {
        mark: file.and_then(|f| mark(f).ok()),
        os: match std::env::consts::OS {
            "macos" => Some(MachineOs::Macos),
            "linux" => Some(MachineOs::Linux),
            "windows" => Some(MachineOs::Windows),
            _ => None,
        },
        os_name: os_name(),
    }
}

/// Where the mark is: ~/.local/share/gasho/machine-mark, on Windows %LOCALAPPDATA%\gasho\machine-mark.
pub fn mark_file() -> Option<PathBuf> {
    mark_file_in(|k| std::env::var_os(k))
}

/// `mark_file` with the environment variables of `var`. XDG_DATA_HOME is not followed: a program of the desktop and a
/// service may have different ones, and would have different marks.
pub fn mark_file_in(var: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let home = var(if cfg!(windows) { "LOCALAPPDATA" } else { "HOME" }).filter(|h| !h.is_empty())?;
    let mut dir = PathBuf::from(home);
    if !cfg!(windows) {
        dir.extend([".local", "share"]);
    }
    Some(dir.join("gasho").join("machine-mark"))
}

/// The mark in `file`, made when there is none, and made again when what is there is no mark.
pub fn mark(file: &Path) -> io::Result<String> {
    for _ in 0..TRIES {
        let broken = match fs::read(file) {
            Ok(text) => match mark_in(&text) {
                Some(mark) => return Ok(mark),
                None => true,
            },
            Err(e) if e.kind() == ErrorKind::NotFound => false,
            Err(e) => return Err(e),
        };
        // Read again after it is put there: another program may have been first.
        put(file, broken)?;
    }
    Err(io::Error::other("the mark of the machine keeps changing"))
}

/// The mark `text` holds: 32 lowercase hexadecimal digits, and a line break at most.
fn mark_in(text: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(text).ok()?.trim_end_matches(['\r', '\n']);
    (text.len() == 32 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))).then(|| text.to_string())
}

/// Puts a new mark at `file`, whole at once: only when there is none, or in place of one that is `broken`.
fn put(file: &Path, broken: bool) -> io::Result<()> {
    let dir = file.parent().ok_or(ErrorKind::InvalidInput)?;
    let mut make = fs::DirBuilder::new();
    make.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut make, 0o700);
    make.create(dir)?;
    let mark = new_mark()?;
    let tmp = dir.join(format!(".machine-mark.{}.{}.tmp", std::process::id(), &mark[..8]));
    let mut open = fs::OpenOptions::new();
    open.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
    let put = open
        .open(&tmp)
        .and_then(|mut f| {
            f.write_all(format!("{mark}\n").as_bytes())?;
            f.sync_all()
        })
        .and_then(|()| {
            if broken {
                fs::rename(&tmp, file)
            } else {
                fs::hard_link(&tmp, file)
            }
        });
    let _ = fs::remove_file(&tmp);
    match put {
        // Another program was first: its mark is the machine's.
        Err(e) if e.kind() == ErrorKind::AlreadyExists => Ok(()),
        put => put,
    }
}

fn new_mark() -> io::Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// What the OS is called, where its kind says too little: the distribution of a Linux.
fn os_name() -> Option<String> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let text = fs::read_to_string("/etc/os-release").or_else(|_| fs::read_to_string("/usr/lib/os-release"));
    os_name_in(&text.ok()?)
}

/// NAME of an os-release(5).
pub fn os_name_in(os_release: &str) -> Option<String> {
    let value = os_release.lines().find_map(|l| l.strip_prefix("NAME="))?.trim();
    let bare = ['"', '\'']
        .iter()
        .find_map(|q| value.strip_prefix(*q)?.strip_suffix(*q))
        .unwrap_or(value);
    let name: String = bare.chars().filter(|c| !c.is_control()).take(MAX_NAME).collect();
    (!name.is_empty()).then_some(name)
}
