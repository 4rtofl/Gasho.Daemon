// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The files of the git repositories of this working server, read only (gasho:plugin/files, with the permission
// "files.read"). A path is looked at once its links are followed: it is given when it is in the folder of a repository
// (one whose `.git` is a git folder, or a file that names one: a worktree, a submodule), or in a git folder itself (with
// its worktrees/ and modules/). Whether anything is at a path is told anywhere; nothing else is, outside them.
//
// A repository as wide as the person's home folder (their dotfiles in ~/.git) or wider does not count: every file of
// theirs, such as ~/.ssh, would be in it. The repositories inside it do, and its git folder.
use std::fs::Metadata;
use std::io::{ErrorKind, Read};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use gasho_wasm_host::bindings::import::files::{self, FileInfo, FileKind, FolderEntry};
use gasho_wasm_host::bindings::import::types::PluginError;
use gasho_wasm_host::wasmtime::Result as Trap;
use gasho_wasm_host::wasmtime::component::Accessor;

use super::imports::{FILES_READ, PartData, PartState, ctx_of};

pub const OUTSIDE: &str = "git のリポジトリの外のファイルは、プラグインから読めません。";
const NOT_ABSOLUTE: &str = "ファイルは、/ から始まるパスで指定してください。";
const NOTHING: &str = "ファイルがありません。";
const NOT_A_FILE: &str = "ふつうのファイルではないので、読めません。";
const NOT_A_FOLDER: &str = "フォルダーではありません。";
const TOO_LARGE: &str = "1 MB より大きいファイルは、プラグインから読めません。";
const FAILED: &str = "ファイルを読めませんでした。";
/// The most a file read (read-text) may be, in bytes.
const MAX_TEXT: u64 = 1 << 20;
/// The most entries of a folder.
const MAX_ENTRIES: usize = 10_000;

fn nothing(e: &std::io::Error) -> bool {
    matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory)
}

/// Why a path cannot be read, for the person. Not what the system says of it: it may be outside the repositories.
fn why(e: &std::io::Error) -> String {
    if nothing(e) { NOTHING } else { FAILED }.into()
}

/// Whether `dir` is a git folder: a repository's own, or a worktree's (in worktrees/ of its repository's).
fn is_git_folder(dir: &Path) -> bool {
    dir.join("HEAD").symlink_metadata().is_ok() && (dir.join("objects").is_dir() || dir.join("commondir").is_file())
}

/// Whether `dir` is the folder of a repository, a worktree or a submodule.
fn has_git(dir: &Path) -> bool {
    let git = dir.join(".git");
    let Ok(m) = git.metadata() else { return false };
    if m.is_dir() {
        return is_git_folder(&git);
    }
    let mut head = [0u8; 8];
    m.is_file()
        && open(&git)
            .and_then(|mut f| f.read_exact(&mut head))
            .is_ok_and(|()| &head == b"gitdir: ")
}

/// Opens a file to read it: never waiting for one that is no ordinary file, and not one that became a link since its
/// links were followed.
fn open(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(path)
}

fn absolute(path: &str) -> Result<&Path, String> {
    let p = Path::new(path);
    if p.is_absolute() {
        Ok(p)
    } else {
        Err(NOT_ABSOLUTE.into())
    }
}

fn kind_of(t: std::fs::FileType) -> FileKind {
    if t.is_symlink() {
        FileKind::Link
    } else if t.is_dir() {
        FileKind::Folder
    } else if t.is_file() {
        FileKind::File
    } else {
        FileKind::Other
    }
}

/// Another text once the file is written anew (its size, when it was written and changed) or replaced (its inode).
fn stamp_of(m: &Metadata) -> String {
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

/// The reader of the repositories' files.
pub struct Files {
    /// The person's home folder, its links followed.
    home: PathBuf,
}

impl Files {
    pub fn new(home: &Path) -> Self {
        Files {
            home: home.canonicalize().unwrap_or_else(|_| home.to_path_buf()),
        }
    }

    /// Whether `real` (a path without links) is in a repository. `folder`: it is a folder, which may be a repository's
    /// own.
    fn in_repository(&self, real: &Path, folder: bool) -> bool {
        let from = if folder { Some(real) } else { real.parent() };
        from.into_iter()
            .flat_map(Path::ancestors)
            .any(|dir| !self.home.starts_with(dir) && (has_git(dir) || is_git_folder(dir)))
    }

    /// `path` with its links followed, when it is in a repository.
    fn real(&self, path: &str) -> Result<(PathBuf, Metadata), String> {
        let real = absolute(path)?.canonicalize().map_err(|e| why(&e))?;
        let m = real.symlink_metadata().map_err(|e| why(&e))?;
        if !self.in_repository(&real, m.is_dir()) {
            return Err(OUTSIDE.into());
        }
        Ok((real, m))
    }

    pub fn stat(&self, path: &str) -> Result<Option<FileInfo>, String> {
        let path = absolute(path)?;
        // The links of the folders above it are followed, not the last one's.
        let itself = match (path.parent(), path.file_name()) {
            (Some(parent), Some(name)) => parent.canonicalize().map(|p| p.join(name)),
            _ => path.canonicalize(),
        };
        let found = itself.and_then(|p| p.symlink_metadata().map(|m| (p, m)));
        let (real, m) = match found {
            Ok(f) => f,
            Err(e) if nothing(&e) => return Ok(None),
            Err(e) => return Err(why(&e)),
        };
        if !self.in_repository(&real, m.is_dir()) {
            return Err(OUTSIDE.into());
        }
        let ms = m
            .mtime()
            .saturating_mul(1000)
            .saturating_add(m.mtime_nsec() / 1_000_000);
        Ok(Some(FileInfo {
            kind: kind_of(m.file_type()),
            size: m.len(),
            modified: u64::try_from(ms).unwrap_or(0),
            stamp: stamp_of(&m),
        }))
    }

    pub fn read_folder(&self, path: &str) -> Result<Vec<FolderEntry>, String> {
        let (real, m) = self.real(path)?;
        if !m.is_dir() {
            return Err(NOT_A_FOLDER.into());
        }
        let mut entries = Vec::new();
        for e in real.read_dir().map_err(|e| why(&e))? {
            let e = e.map_err(|e| why(&e))?;
            entries.push(FolderEntry {
                name: e.file_name().to_string_lossy().into_owned(),
                kind: e.file_type().map_or(FileKind::Other, kind_of),
            });
        }
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        entries.truncate(MAX_ENTRIES);
        Ok(entries)
    }

    /// The text of a file; what is no UTF-8 in it is U+FFFD.
    pub fn read_text(&self, path: &str) -> Result<String, String> {
        let (real, m) = self.real(path)?;
        if !m.is_file() {
            return Err(NOT_A_FILE.into());
        }
        let f = open(&real).map_err(|e| why(&e))?;
        let mut bytes = Vec::new();
        // One byte more than allowed tells a file that is larger, or that grew meanwhile.
        f.take(MAX_TEXT + 1).read_to_end(&mut bytes).map_err(|e| why(&e))?;
        if bytes.len() as u64 > MAX_TEXT {
            return Err(TOO_LARGE.into());
        }
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    pub fn real_path(&self, path: &str) -> Result<String, String> {
        let (real, _) = self.real(path)?;
        real.into_os_string().into_string().map_err(|_| FAILED.into())
    }
}

/// Reads with `f` on a thread of its own, when the part has the permission.
fn read<T: Send + 'static, R: Send + 'static>(
    accessor: &Accessor<T, PartData>,
    f: impl FnOnce(&Files) -> Result<R, String> + Send + 'static,
) -> impl Future<Output = Trap<Result<R, PluginError>>> + Send {
    let ctx = ctx_of(accessor);
    async move {
        if let Err(e) = ctx.permitted(FILES_READ) {
            return Ok(Err(e));
        }
        let read = tokio::task::spawn_blocking(move || f(&Files::new(&crate::util::home_dir()))).await;
        Ok(read.unwrap_or_else(|_| Err(FAILED.into())).map_err(PluginError::User))
    }
}

impl files::Host for PartState {}

impl<T: Send + 'static> files::HostWithStore<T> for PartData {
    fn stat(
        accessor: &Accessor<T, Self>,
        path: String,
    ) -> impl Future<Output = Trap<Result<Option<FileInfo>, PluginError>>> + Send {
        read(accessor, move |f| f.stat(&path))
    }

    fn read_folder(
        accessor: &Accessor<T, Self>,
        path: String,
    ) -> impl Future<Output = Trap<Result<Vec<FolderEntry>, PluginError>>> + Send {
        read(accessor, move |f| f.read_folder(&path))
    }

    fn read_text(
        accessor: &Accessor<T, Self>,
        path: String,
    ) -> impl Future<Output = Trap<Result<String, PluginError>>> + Send {
        read(accessor, move |f| f.read_text(&path))
    }

    fn real_path(
        accessor: &Accessor<T, Self>,
        path: String,
    ) -> impl Future<Output = Trap<Result<String, PluginError>>> + Send {
        read(accessor, move |f| f.real_path(&path))
    }
}

#[cfg(test)]
mod tests;
