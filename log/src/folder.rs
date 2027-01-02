// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The folder of a log, which is made when it is not there, also once the log has been written for a while.
//
// Each file says itself who may open it (segment.rs), whatever folder it is in. But where others may write to the folder
// above, one of them may put a folder of theirs, or a link, in the place of one that is gone or was just made, and have the
// log in their hands. On Windows, where such a folder is not rare, what is there then is written to and swept only if it is
// this user's alone, and nobody can put another in its place meanwhile. The folder that was there when the log was opened is
// the choice of the person, who may have let others in.
use std::fs::File;
use std::io;
use std::path::Path;

/// What a log knows of its folder.
#[derive(Default)]
pub(crate) struct Folder {
    /// Whether it was looked for before: the first time is when the log is opened.
    #[cfg(windows)]
    looked: bool,
    /// The one that is written to. It is not kept open for this: one that is removed may keep its name until all have closed
    /// it, and could not be made again.
    #[cfg(windows)]
    known: Option<Stamp>,
}

/// What a folder is known again by: its number, which another may get once it is gone, and when it was made.
#[cfg(windows)]
type Stamp = ((u64, u64), u64);

/// Of the folder, or of the link, at `dir`, whoever has it open. None: it is not told.
#[cfg(windows)]
fn stamp_at(dir: &Path) -> Option<Stamp> {
    use std::os::windows::fs::MetadataExt;
    let made = std::fs::symlink_metadata(dir).ok()?.creation_time();
    Some((gasho_os::fs::id_at(dir).ok()?, made))
}

#[cfg(not(windows))]
impl Folder {
    /// Makes the folder, and those above it that are not there, for the person's user alone, if it is not there. One that
    /// is there stays as it is.
    pub(crate) fn ready(&mut self, dir: &Path) -> io::Result<Option<File>> {
        let mut make = std::fs::DirBuilder::new();
        make.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut make, 0o700);
        make.create(dir).map(|()| None)
    }
}

#[cfg(windows)]
impl Folder {
    /// The same; and then as `hold`.
    pub(crate) fn ready(&mut self, dir: &Path) -> io::Result<Option<File>> {
        let at_start = !std::mem::replace(&mut self.looked, true);
        if !make(dir)? && at_start {
            self.known = stamp_at(dir);
        }
        self.hold(dir).map(Some)
    }

    /// The folder, if it is there. Another than the one that is written to must be this user's alone, and no link, also when
    /// it was just made: else it is an Err. Until what this gives is closed, nobody puts another in its place.
    pub(crate) fn hold(&mut self, dir: &Path) -> io::Result<File> {
        // All that follows is of this one.
        let held = gasho_os::fs::hold_dir(dir)?;
        let stamp = stamp_at(dir);
        if stamp.is_none() || stamp != self.known {
            gasho_os::fs::hold_private_dir(dir)?;
            self.known = stamp;
        }
        Ok(held)
    }
}

/// Makes the folder for this user alone. False: one is there, which another may have put there just now.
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
        Ok(()) => {
            crate::step::step("folder made");
            Ok(true)
        }
        Err(_) if dir.is_dir() => Ok(false),
        Err(e) => Err(e),
    }
}
