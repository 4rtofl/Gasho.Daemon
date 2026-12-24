// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The texts a component gives gh as files (`--body-file`, `-F body=@file`: one argument holds 128 KiB at most). gh
//! would open any path as gasho-daemon, past what the component may read: only a file in its data-dir is taken, opened
//! here without following a symbolic link, and gh is given a copy the component cannot change.

use std::fs::File;
use std::io::{Read as _, Write as _};
use std::os::fd::{AsRawFd as _, FromRawFd as _};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::gh_args;

/// GitHub takes 65,536 characters in a body.
const MAX_TEXT: u64 = 1 << 20;
static COPIES: AtomicU64 = AtomicU64::new(0);

/// The copies made for a run of gh: removed when this is dropped.
#[derive(Default)]
pub struct Copies(Vec<PathBuf>);

impl Drop for Copies {
    fn drop(&mut self) {
        for f in &self.0 {
            let _ = std::fs::remove_file(f);
        }
    }
}

/// `args` with a copy in the place of each of `files`, which must be in `data_dir`; or a sentence for the person. The
/// copies are there until what is returned is dropped.
pub fn copied(data_dir: &Path, args: &[String], files: &[gh_args::File]) -> Result<(Vec<String>, Copies), String> {
    let (mut args, mut copies) = (args.to_vec(), Copies::default());
    for f in files {
        let (before, path) = args[f.index].split_at(f.start);
        let text = read(data_dir, Path::new(path))
            .map_err(|why| format!("このプラグインは、gh に「{path}」を渡せません。{why}"))?;
        let copy = write(&text).map_err(|e| format!("gh に渡すファイルを作れませんでした：{e}"))?;
        let given = format!("{before}{}", copy.display());
        copies.0.push(copy);
        args[f.index] = given;
    }
    Ok((args, copies))
}

const NOT_IN_DATA_DIR: &str = "gh に渡せるのは、プラグインの data-dir の中の、普通のファイルだけです。";

fn read(data_dir: &Path, path: &Path) -> Result<Vec<u8>, String> {
    let inside = path.strip_prefix(data_dir).map_err(|_| NOT_IN_DATA_DIR.to_string())?;
    let file = open_inside(data_dir, inside).map_err(|e| format!("{NOT_IN_DATA_DIR}（{e}）"))?;
    let mut text = Vec::new();
    file.take(MAX_TEXT + 1)
        .read_to_end(&mut text)
        .map_err(|e| format!("読めませんでした：{e}"))?;
    if text.len() as u64 > MAX_TEXT {
        return Err("1 MiB を超えています。".into());
    }
    Ok(text)
}

/// The regular file `path` of `dir`, each part opened in the one before it, none of them a symbolic link: what the
/// component puts there meanwhile cannot lead outside.
fn open_inside(dir: &Path, path: &Path) -> std::io::Result<File> {
    use std::os::unix::ffi::OsStrExt as _;
    let mut at = File::open(dir)?;
    let mut parts = path.components().peekable();
    while let Some(part) = parts.next() {
        let Component::Normal(name) = part else {
            return Err(std::io::Error::from(std::io::ErrorKind::InvalidInput));
        };
        let name = std::ffi::CString::new(name.as_bytes())?;
        // Not blocking: a FIFO waits for a writer when it is opened.
        let mut flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;
        if parts.peek().is_some() {
            flags |= libc::O_DIRECTORY;
        }
        // SAFETY: openat(2) with an open folder and a NUL-terminated name; it returns a descriptor of ours, or -1.
        let fd = unsafe { libc::openat(at.as_raw_fd(), name.as_ptr(), flags) };
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: fd was just opened, and nothing else owns it.
        at = unsafe { File::from_raw_fd(fd) };
    }
    if !at.metadata()?.is_file() {
        return Err(std::io::Error::from(std::io::ErrorKind::InvalidInput));
    }
    Ok(at)
}

/// A new file that only this user may read, with `text`.
fn write(text: &[u8]) -> std::io::Result<PathBuf> {
    let path = crate::util::tmp_dir().join(format!(
        "gasho-gh-{}-{}-{}",
        std::process::id(),
        crate::util::now_ms(),
        COPIES.fetch_add(1, Ordering::Relaxed)
    ));
    // create_new: what is there already, a symbolic link too, is not written to.
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    if let Err(e) = file.write_all(text) {
        let _ = std::fs::remove_file(&path);
        return Err(e);
    }
    Ok(path)
}

#[cfg(test)]
mod tests;
