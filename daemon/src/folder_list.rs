// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The folders inside any folder, for the Gasho screen to find the one a session starts in (folder.list). They are only
// looked at: git is not run in them, as the config of a repository can name commands for it to run.
use std::io::{Error, ErrorKind};
use std::path::Path;
use std::time::Duration;

use futures_util::future::join_all;
use gasho_protocol::{FolderEntry, FolderListing};
use tokio::sync::Semaphore;

use crate::files::{MAX_ENTRIES, by_kind_then_name};
use crate::repos::git_dirs;
use crate::util::{home_dir, resolve};

/// How long a folder may take to be read, and then those in it to be looked at: a screen waits 15 seconds for both.
pub const READ_TIMEOUT: Duration = Duration::from_secs(5);
/// How many reads go on at once. One that gets no answer (a network drive that is away) keeps its thread for as long:
/// the rest of the daemon goes on with the other threads of the runtime, which has 512.
const READS: usize = 64;

/// What `read` gives, run on a thread of its own; None when that takes longer than `timeout`.
async fn in_time<T: Send + 'static>(timeout: Duration, read: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    static FREE: Semaphore = Semaphore::const_new(READS);
    let read = async {
        let permit = FREE.acquire().await.ok()?;
        let reading = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            read()
        });
        reading.await.ok()
    };
    tokio::time::timeout(timeout, read).await.ok().flatten()
}

/// The names of the folders and the links directly inside `dir`, each with whether it is a folder itself. A name that is
/// not Unicode is left out: it could not be asked for.
fn folders_and_links(dir: &Path) -> Result<Vec<(String, bool)>, Error> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if let (Ok(kind), Ok(name)) = (entry.file_type(), entry.file_name().into_string())
            && (kind.is_dir() || kind.is_symlink())
        {
            found.push((name, kind.is_dir()));
        }
    }
    Ok(found)
}

/// The branch that `head`, a HEAD of git's, names. None when it names a commit, and in a repository that keeps its
/// branches in a reftable, whose HEAD always names ".invalid".
fn branch_of(head: &[u8]) -> Option<String> {
    let branch = std::str::from_utf8(head).ok()?.strip_prefix("ref: refs/heads/")?;
    Some(branch.trim_end()).filter(|b| *b != ".invalid").map(String::from)
}

fn named(name: String) -> FolderEntry {
    FolderEntry {
        branch: None,
        denied: None,
        git: None,
        name,
    }
}

/// What is told of `path`, by its `name`; None when it is no folder (any more), nor a link that leads to one.
fn look(path: &Path, name: String) -> Option<FolderEntry> {
    if !std::fs::metadata(path).is_ok_and(|m| m.is_dir()) {
        return None;
    }
    let head = git_dirs(path).and_then(|(git_dir, _)| std::fs::read(git_dir.join("HEAD")).ok());
    Some(FolderEntry {
        branch: head.as_deref().and_then(branch_of),
        denied: (!gasho_os::fs::can_list(path)).then_some(true),
        git: head.is_some().then_some(true),
        ..named(name)
    })
}

/// Why `dir` could not be read, for the person.
fn why(e: &Error, dir: &Path) -> String {
    let dir = dir.display();
    match e.kind() {
        ErrorKind::NotFound => format!("フォルダーがありません：{dir}"),
        ErrorKind::NotADirectory => format!("フォルダーではありません：{dir}"),
        ErrorKind::PermissionDenied => format!("このフォルダーを読む権限がありません：{dir}"),
        _ => format!("フォルダーを読めませんでした：{dir}（{e}）"),
    }
}

/// The folders directly inside the folder `path`, or inside the home folder without one (see FolderListing); or why it
/// cannot be read, for the person.
pub async fn list_folders(path: Option<&str>, timeout: Duration) -> Result<FolderListing, String> {
    let home = resolve(&home_dir());
    let dir = match path.map(Path::new) {
        None => home.clone(),
        Some(p) if p.is_absolute() => resolve(p),
        Some(_) => return Err("フォルダーを絶対パスで指定してください。".into()),
    };
    let reading = {
        let dir = dir.clone();
        move || folders_and_links(&dir)
    };
    let mut found = in_time(timeout, reading)
        .await
        .ok_or_else(|| format!("フォルダーが応答しないため、読めませんでした：{}", dir.display()))?
        .map_err(|e| why(&e, &dir))?;
    // A huge folder is cut before anything in it is looked at, the links first: most of so many lead to files.
    found.sort_by(|a, b| by_kind_then_name((&a.0, a.1), (&b.0, b.1)));
    let truncated = found.len() > MAX_ENTRIES;
    found.truncate(MAX_ENTRIES);
    let looked = join_all(found.into_iter().map(|(name, is_dir)| {
        let path = dir.join(&name);
        let looking = {
            let name = name.clone();
            move || look(&path, name)
        };
        async move {
            in_time(timeout, looking)
                .await
                .unwrap_or_else(|| is_dir.then(|| named(name)))
        }
    }));
    let mut entries: Vec<FolderEntry> = looked.await.into_iter().flatten().collect();
    entries.sort_by(|a, b| by_kind_then_name((&a.name, true), (&b.name, true)));
    Ok(FolderListing {
        entries,
        home: home.to_string_lossy().into_owned(),
        path: dir.to_string_lossy().into_owned(),
        truncated: truncated.then_some(true),
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_head_names_a_branch_or_none() {
        assert_eq!(
            branch_of(b"ref: refs/heads/feat/669-x\n").as_deref(),
            Some("feat/669-x")
        );
        for none in [
            "ref: refs/heads/.invalid\n",
            "ref: refs/remotes/origin/main\n",
            "0123456789abcdef0123456789abcdef01234567\n",
            "",
        ] {
            assert_eq!(branch_of(none.as_bytes()), None, "{none:?}");
        }
    }

    // A folder on a network drive that is away: here, one whose HEAD is a FIFO that nobody writes to.
    #[tokio::test]
    async fn a_folder_that_does_not_answer_holds_up_neither_the_others_nor_the_answer() {
        let dir = tempfile::tempdir().unwrap();
        for (name, head) in [("a", "ref: refs/heads/main\n"), ("away", ""), ("z", "")] {
            std::fs::create_dir_all(dir.path().join(name).join(".git")).unwrap();
            if !head.is_empty() {
                std::fs::write(dir.path().join(name).join(".git/HEAD"), head).unwrap();
            }
        }
        let fifo = dir.path().join("away/.git/HEAD");
        let c = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
        // SAFETY: mkfifo(3) reads the path only.
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        let listing = list_folders(dir.path().to_str(), Duration::from_secs(1)).await;
        // Lets its thread go, which the runtime waits for. Opened to read too, it is not waited for itself.
        std::fs::OpenOptions::new().read(true).write(true).open(&fifo).unwrap();
        let git = FolderEntry {
            branch: Some("main".into()),
            git: Some(true),
            ..named("a".into())
        };
        assert_eq!(listing.unwrap().entries, [git, named("away".into()), named("z".into())]);
    }
}
