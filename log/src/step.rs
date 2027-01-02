// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The places at which a test can act, in the thread that gets there: what another process or another thread does at that
// very moment, or that this one is killed there. So an order that is rare is played the same way each time (races.rs).
// A program has none of it.

/// A place that a test can act at.
#[cfg(not(test))]
pub(crate) fn step(_: &str) {}

#[cfg(test)]
pub(crate) use acts::{Dir, alone, at, forget, step, tempdir};

#[cfg(test)]
mod acts {
    use std::cell::RefCell;
    use std::path::Path;
    use std::sync::{PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

    type Act = Box<dyn FnOnce()>;

    thread_local! {
        static ACTS: RefCell<Vec<(&'static str, Act)>> = const { RefCell::new(Vec::new()) };
    }

    /// Has `act` done when this thread next gets to `place`, there, and only then.
    pub(crate) fn at(place: &'static str, act: impl FnOnce() + 'static) {
        ACTS.with_borrow_mut(|acts| acts.push((place, Box::new(act))));
    }

    pub(crate) fn step(place: &str) {
        let act = ACTS.with_borrow_mut(|acts| {
            let i = acts.iter().position(|(p, _)| *p == place)?;
            Some(acts.remove(i).1)
        });
        if let Some(act) = act {
            act();
        }
    }

    /// Forgets what was not done, and gives how many that are.
    pub(crate) fn forget() -> usize {
        ACTS.with_borrow_mut(std::mem::take).len()
    }

    /// A child has all that this process has open, and so the locks of the other tests' logs, until it runs another program
    /// or ends. A test that makes one is alone until then.
    static CHILDREN: RwLock<()> = RwLock::new(());

    pub(crate) fn alone() -> RwLockWriteGuard<'static, ()> {
        CHILDREN.write().unwrap_or_else(PoisonError::into_inner)
    }

    /// A folder for a test that makes no child, and while it is there no other test does.
    pub(crate) struct Dir {
        dir: tempfile::TempDir,
        _no_child: RwLockReadGuard<'static, ()>,
    }

    impl Dir {
        pub(crate) fn path(&self) -> &Path {
            self.dir.path()
        }
    }

    pub(crate) fn tempdir() -> Dir {
        let no_child = CHILDREN.read().unwrap_or_else(PoisonError::into_inner);
        Dir {
            dir: tempfile::tempdir().unwrap(),
            _no_child: no_child,
        }
    }
}
