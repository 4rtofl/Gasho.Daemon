// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The folder of a log, which is made when it is not there, also once the log has been written for a while.
//
// Each file says itself who may open it (segment.rs), whatever folder it is in. But where others may write to the folder
// above, one of them may put a folder of theirs, or a link, in the place of one that is gone, and have the log in their
// hands. On Windows, where such a folder is not rare, what is there then is written to only if it is this user's alone. The
// folder that was there when the log was opened is the choice of the person, who may have let others in.
use std::fs::File;
use std::io;
use std::path::Path;

/// What a log knows of its folder.
#[derive(Default)]
pub(crate) struct Folder {
    /// Whether it was looked for before: the first time is when the log is opened.
    #[cfg(windows)]
    looked: bool,
    /// Which one is written to.
    #[cfg(windows)]
    id: Option<(u64, u64)>,
}

impl Folder {
    /// Makes the folder, and those above it that are not there, for the person's user alone, if it is not there. One that
    /// is there stays as it is.
    #[cfg(not(windows))]
    pub(crate) fn ready(&mut self, dir: &Path, _: impl Fn() -> bool) -> io::Result<Option<File>> {
        let mut make = std::fs::DirBuilder::new();
        make.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut make, 0o700);
        make.create(dir).map(|()| None)
    }

    /// The same; and one that is there, and is another than before, must be this user's alone: else it is an Err. Until what
    /// this gives is closed, nobody puts another in the place of that. `is_same` says whether the file that was written last
    /// is still in it, which tells so too where folders have no numbers that last.
    #[cfg(windows)]
    pub(crate) fn ready(&mut self, dir: &Path, is_same: impl Fn() -> bool) -> io::Result<Option<File>> {
        use gasho_os::fs::{hold_private_dir, id_of, id_of_dir};
        let at_start = !std::mem::replace(&mut self.looked, true);
        let made = make(dir)?;
        let id = id_of_dir(dir).ok();
        if made || at_start || id.is_some() && id == self.id || is_same() {
            self.id = id;
            return Ok(None);
        }
        let held = hold_private_dir(dir)?;
        self.id = id_of(&held).ok();
        Ok(Some(held))
    }
}

/// Whether it is this that made the folder, and not another meanwhile.
#[cfg(windows)]
fn make(dir: &Path) -> io::Result<bool> {
    use gasho_os::fs::{create_private_dir, create_private_dir_all};
    if dir.is_dir() {
        return Ok(false);
    }
    if let Some(above) = dir.parent() {
        create_private_dir_all(above)?;
    }
    match create_private_dir(dir) {
        Ok(()) => Ok(true),
        Err(_) if dir.is_dir() => Ok(false),
        Err(e) => Err(e),
    }
}
