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
pub(crate) use acts::{alone, at, forget, step, tempdir};

#[cfg(test)]
mod acts {
    use std::cell::RefCell;
    use std::path::Path;
    use std::rc::{Rc, Weak};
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

    type NoChild = RwLockReadGuard<'static, ()>;

    thread_local! {
        static NO_CHILD: RefCell<Weak<NoChild>> = const { RefCell::new(Weak::new()) };
    }

    /// A folder for a test that makes no child, and while it is there no other test does.
    pub(crate) struct Dir {
        dir: tempfile::TempDir,
        _no_child: Rc<NoChild>,
    }

    impl Dir {
        pub(crate) fn path(&self) -> &Path {
            self.dir.path()
        }
    }

    pub(crate) fn tempdir() -> Dir {
        // Not a lock for each folder: once another thread waits to be alone, a second one would wait for it, and it for the
        // first.
        let no_child = NO_CHILD.with_borrow_mut(|held| {
            held.upgrade().unwrap_or_else(|| {
                let taken = Rc::new(CHILDREN.read().unwrap_or_else(PoisonError::into_inner));
                *held = Rc::downgrade(&taken);
                taken
            })
        });
        Dir {
            dir: tempfile::tempdir().unwrap(),
            _no_child: no_child,
        }
    }

    mod tests {
        use super::*;
        use std::process::{Command, Stdio};
        use std::time::{Duration, Instant};

        const APART: &str = "GASHO_LOG_TEST_APART";

        /// Runs the test `name` of these, which does `test`, in a process of its own, a minute at most: the other tests
        /// have the lock too, and would wait with this one for ever.
        fn apart(name: &str, test: fn()) {
            if std::env::var_os(APART).is_some() {
                return test();
            }
            let name = format!("{}::{name}", module_path!().split_once("::").unwrap().1);
            let mut child = {
                let _alone = alone();
                Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", &name])
                    .env(APART, "1")
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn()
                    .unwrap()
            };
            let until = Instant::now() + Duration::from_secs(60);
            while child.try_wait().unwrap().is_none() {
                if Instant::now() > until {
                    child.kill().unwrap();
                    child.wait().unwrap();
                    panic!("it did not end");
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            let out = child.wait_with_output().unwrap();
            let said = String::from_utf8_lossy(&out.stdout);
            assert!(out.status.success() && said.contains("1 passed"), "{said}");
        }

        #[test]
        fn a_test_that_makes_a_second_folder_while_another_waits_to_be_alone_ends_and_so_does_the_other() {
            apart(
                "a_test_that_makes_a_second_folder_while_another_waits_to_be_alone_ends_and_so_does_the_other",
                || {
                    let one = tempdir();
                    let other = std::thread::spawn(|| drop(alone()));
                    // It waits once the lock is no longer given to who would only read.
                    while CHILDREN.try_read().is_ok() {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    let two = tempdir();
                    assert_ne!(one.path(), two.path());
                    drop((one, two));
                    other.join().unwrap();
                },
            );
        }

        #[test]
        fn no_test_is_alone_until_the_last_folder_of_another_is_gone() {
            apart("no_test_is_alone_until_the_last_folder_of_another_is_gone", || {
                let (one, two) = (tempdir(), tempdir());
                assert!(CHILDREN.try_write().is_err());
                drop(one);
                assert!(CHILDREN.try_write().is_err());
                drop(two);
                assert!(CHILDREN.try_write().is_ok());
            });
        }
    }
}
