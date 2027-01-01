// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use std::ffi::CString;
use std::fs::{DirBuilder, File, Metadata, Permissions};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// Makes `dir`, and the folders above it that are not there, for this user alone (0700). One that is there stays as
/// it is.
pub fn create_private_dir_all(dir: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(dir)
}

/// Makes `dir` for this user alone; fails when it is there already.
pub fn create_private_dir(dir: &Path) -> io::Result<()> {
    DirBuilder::new().mode(0o700).create(dir)
}

/// For a file that the opening makes.
pub trait OpenPrivate {
    /// For this user alone (0600).
    fn private(&mut self) -> &mut Self;
}

impl OpenPrivate for std::fs::OpenOptions {
    fn private(&mut self) -> &mut Self {
        self.mode(0o600)
    }
}

#[cfg(feature = "tokio")]
impl OpenPrivate for tokio::fs::OpenOptions {
    fn private(&mut self) -> &mut Self {
        self.mode(0o600)
    }
}

/// How a file is opened that anybody may have put there.
pub trait OpenCarefully {
    /// Does not wait for the other end of a named pipe (FIFO).
    fn without_waiting(&mut self) -> &mut Self;
    /// Neither waits nor follows a link at its end.
    fn without_following(&mut self) -> &mut Self;
}

impl OpenCarefully for std::fs::OpenOptions {
    fn without_waiting(&mut self) -> &mut Self {
        self.custom_flags(libc::O_NONBLOCK)
    }
    fn without_following(&mut self) -> &mut Self {
        self.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
    }
}

#[cfg(feature = "tokio")]
impl OpenCarefully for tokio::fs::OpenOptions {
    fn without_waiting(&mut self) -> &mut Self {
        self.custom_flags(libc::O_NONBLOCK)
    }
    fn without_following(&mut self) -> &mut Self {
        self.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
    }
}

/// Lets only this user open the file `path` (0600).
pub fn make_private(path: &Path) -> io::Result<()> {
    std::fs::set_permissions(path, Permissions::from_mode(0o600))
}

/// Lets only this user enter the folder `dir` (0700).
pub fn make_private_dir(dir: &Path) -> io::Result<()> {
    std::fs::set_permissions(dir, Permissions::from_mode(0o700))
}

/// Whether only this user may open `path`: nobody else has any right on it.
pub fn is_private(path: &Path) -> io::Result<bool> {
    Ok(std::fs::metadata(path)?.mode() & 0o077 == 0)
}

/// Whether `path` is this user's own.
pub fn is_own(path: &Path) -> io::Result<bool> {
    // SAFETY: geteuid only answers.
    Ok(std::fs::symlink_metadata(path)?.uid() == unsafe { libc::geteuid() })
}

/// Lets everybody run the file `path` (0755).
pub fn make_program(path: &Path) -> io::Result<()> {
    std::fs::set_permissions(path, Permissions::from_mode(0o755))
}

/// Whether `path` is a file that somebody may run.
pub fn is_program(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// The name of the program `name` as a file.
pub fn program_file(name: &str) -> String {
    name.to_string()
}

fn access(path: &Path, how: libc::c_int) -> bool {
    let Ok(c) = CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: access(2) reads the path only.
    unsafe { libc::access(c.as_ptr(), how) == 0 }
}

/// Whether this user may run (or enter) `path`.
pub fn can_run(path: &Path) -> bool {
    access(path, libc::X_OK)
}

/// Whether this user may write to `path`.
pub fn can_write(path: &Path) -> bool {
    access(path, libc::W_OK)
}

/// Makes `link`, which leads to the folder `target`.
pub fn link_dir(target: &Path, link: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

/// Makes `link`, which leads to the file `target`.
pub fn link_file(target: &Path, link: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

/// Makes `link` lead to the folder `target`, in place of where it leads now: at no time is there none. `aside` is a
/// name beside it that nothing has.
pub fn replace_link_dir(target: &Path, link: &Path, aside: &Path) -> io::Result<()> {
    let _ = std::fs::remove_file(aside);
    std::os::unix::fs::symlink(target, aside)?;
    std::fs::rename(aside, link).inspect_err(|_| {
        let _ = std::fs::remove_file(aside);
    })
}

/// Removes a link, and nothing of where it leads.
pub fn remove_link(link: &Path) -> io::Result<()> {
    std::fs::remove_file(link)
}

/// Where a path leads, without its links.
pub fn real_path(path: &Path) -> io::Result<PathBuf> {
    std::fs::canonicalize(path)
}

/// What tells a file from every other one, whatever its path.
pub fn id_of(file: &File) -> io::Result<(u64, u64)> {
    file.metadata().map(|m| (m.dev(), m.ino()))
}

/// As `id_of`, of what is at `path` (a link itself, not where it leads).
pub fn id_at(path: &Path) -> io::Result<(u64, u64)> {
    std::fs::symlink_metadata(path).map(|m| (m.dev(), m.ino()))
}

/// The permissions of a file, as chmod takes them.
pub fn mode_of(m: &Metadata) -> u32 {
    m.permissions().mode() & 0o7777
}
