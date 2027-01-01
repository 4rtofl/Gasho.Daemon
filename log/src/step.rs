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
pub(crate) use acts::{at, forget, step};

#[cfg(test)]
mod acts {
    use std::cell::RefCell;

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
}
