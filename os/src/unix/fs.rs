// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use std::ffi::CString;
use std::fs::{DirBuilder, File, Metadata, Permissions};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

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

/// As `make_private_dir`: here, the folder's mode is its own, and what is in it keeps its modes.
pub fn make_private_dir_alone(dir: &Path) -> io::Result<()> {
    make_private_dir(dir)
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

/// Whether this user may see what is in the folder `path`. The folder is not opened: for one that macOS guards (Documents
/// and the like), that would ask the person.
pub fn can_list(path: &Path) -> bool {
    access(path, libc::R_OK | libc::X_OK)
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
pub fn real_path(path: impl AsRef<Path>) -> io::Result<PathBuf> {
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

/// Makes `link`, which leads to what is at `target`, a file or a folder; one relative starts at the folder of `link`.
pub fn link(target: &Path, link: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

/// Makes `dir` with the permissions of `m`, another folder's; fails when it is there already.
pub fn create_dir_as(dir: &Path, m: &Metadata) -> io::Result<()> {
    DirBuilder::new().mode(mode_of(m)).create(dir)
}

/// Lets everybody read the file `path`, and run it if `run` (0755, else 0644): one unpacked from an archive.
pub fn make_program_if(path: &Path, run: bool) -> io::Result<()> {
    std::fs::set_permissions(path, Permissions::from_mode(if run { 0o755 } else { 0o644 }))
}

/// `path` as people write it: as it is here.
pub fn plain(path: &Path) -> PathBuf {
    path.to_path_buf()
}

/// What tells a file from one made at its path later: its inode, which may be used again, and when it was made.
pub fn mark_of(path: &Path) -> Option<String> {
    let m = std::fs::metadata(path).ok()?;
    Some(format!("{}-{}.{:09}", m.ino(), m.mtime(), m.mtime_nsec()))
}

/// Opens a file to read, and to change its times.
pub fn open_to_date(path: &Path) -> io::Result<File> {
    File::open(path)
}

/// Gives a file that was just written its time, and waits until it is on the disk.
pub fn settle(path: &Path, modified: Option<std::time::SystemTime>) -> io::Result<()> {
    let f = File::open(path)?;
    if let Some(at) = modified {
        let _ = f.set_modified(at);
    }
    f.sync_all()
}

/// A folder for what needs a short path (a socket).
pub fn short_temp() -> PathBuf {
    "/tmp".into()
}

/// As `real_path`, without holding up what else the thread does.
#[cfg(feature = "tokio")]
pub async fn real_path_async(path: impl AsRef<Path>) -> io::Result<PathBuf> {
    tokio::fs::canonicalize(path).await
}

/// A path as a program of Unix writes it (git), as paths are written here.
pub fn native(path: &str) -> String {
    path.to_string()
}

/// A path that a file of git's has.
pub fn path_of_bytes(bytes: &[u8]) -> Option<PathBuf> {
    Some(std::ffi::OsStr::from_bytes(bytes).into())
}

/// The folder above all.
pub fn root() -> &'static str {
    "/"
}

/// Whether no file here can have the name `name`, or it is a path.
pub fn bad_name(name: &str) -> bool {
    name.contains('/')
}

/// Another text once the file `m` is of is written anew (its size, when it was written and changed) or replaced (its
/// inode).
pub fn stamp_of(m: &Metadata) -> String {
    format!(
        "{:x}-{:x}-{:x}-{}.{:09}-{}.{:09}",
        m.dev(),
        m.ino(),
        m.size(),
        m.mtime(),
        m.mtime_nsec(),
        m.ctime(),
        m.ctime_nsec()
    )
}

/// The regular file `path` of `dir`, each part opened in the one before it, none of them a symbolic link: what somebody
/// puts there meanwhile cannot lead outside.
pub fn open_inside(dir: &Path, path: &Path) -> io::Result<File> {
    use std::os::fd::{AsRawFd, FromRawFd};
    let mut at = File::open(dir)?;
    let mut parts = path.components().peekable();
    while let Some(part) = parts.next() {
        let Component::Normal(name) = part else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        let name = CString::new(name.as_bytes())?;
        // Not blocking: a FIFO waits for a writer when it is opened.
        let mut flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;
        if parts.peek().is_some() {
            flags |= libc::O_DIRECTORY;
        }
        // SAFETY: openat(2) with an open folder and a NUL-terminated name; it returns a descriptor of ours, or -1.
        let fd = unsafe { libc::openat(at.as_raw_fd(), name.as_ptr(), flags) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: fd was just opened, and nothing else owns it.
        at = unsafe { File::from_raw_fd(fd) };
    }
    if !at.metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(at)
}

/// The path of a folder that is never there, for a setting that takes one.
pub fn no_folder() -> String {
    "/dev/null".into()
}
