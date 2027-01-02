// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The folders a session is starting in: from when a start, a fork, or a conversation to open again is asked for, or a
// hibernated session comes back, until the session is among those listed. Nothing else tells of it then (a session shown
// before it is Gasho's would look like one opened outside), and a worktree with one is used (worktrees.remove-unused).
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};

use crate::util::{is_inside, resolve};

#[derive(Default)]
pub(crate) struct Starting(Mutex<Vec<Weak<PathBuf>>>);

/// A session is starting while this is kept: drop it once the session is listed, or did not start.
#[must_use]
pub(crate) struct StartingHere {
    _folder: Arc<PathBuf>,
}

impl Starting {
    pub(crate) fn begin(&self, cwd: &str) -> StartingHere {
        // As git names a worktree's folder.
        let folder = Arc::new(gasho_os::fs::real_path(cwd).unwrap_or_else(|_| resolve(Path::new(cwd))));
        self.0.lock().unwrap().push(Arc::downgrade(&folder));
        StartingHere { _folder: folder }
    }

    /// Whether any session is starting.
    pub(crate) fn any(&self) -> bool {
        self.0.lock().unwrap().iter().any(|f| f.strong_count() > 0)
    }

    /// Whether a session is starting in `top` or in a folder inside it.
    pub(crate) fn inside(&self, top: &Path) -> bool {
        let mut all = self.0.lock().unwrap();
        all.retain(|f| f.strong_count() > 0);
        all.iter().filter_map(Weak::upgrade).any(|f| is_inside(&f, top))
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_folder_has_a_session_starting_until_the_last_of_them_is_dropped() {
        let tmp = tempfile::tempdir().unwrap();
        let top = std::fs::canonicalize(tmp.path()).unwrap();
        let (w, other) = (top.join("w"), top.join("w-other"));
        std::fs::create_dir_all(w.join("sub")).unwrap();
        std::os::unix::fs::symlink(&w, top.join("link")).unwrap();
        let s = Starting::default();
        assert!(!s.any());
        let a = s.begin(&w.join("sub").to_string_lossy());
        // By the folder a link leads to.
        let b = s.begin(&top.join("link").to_string_lossy());
        assert!(s.inside(&w) && !s.inside(&other));
        drop(a);
        assert!(s.inside(&w) && !s.inside(&w.join("sub")));
        assert!(s.any());
        drop(b);
        assert!(!s.inside(&w) && !s.any());
        // One that is not there does not start, and is told by the name it was given.
        let _c = s.begin(&other.to_string_lossy());
        assert!(s.inside(&other));
    }
}
