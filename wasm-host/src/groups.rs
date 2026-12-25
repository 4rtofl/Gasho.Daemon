// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Which of the host's calls a part's import comes from. Each call into a part (methods.call, a render, …) is a task
// group of wasmtime's (TaskGroupHook): the host marks the groups of the calls that may change things (a method of kind
// "write", or, since plugin API 2.2, what the person did in a view), and an import (github.write) asks whether the group
// running now is one of them. The guest cannot change the group it runs in, so a read method cannot write by calling from
// a task of its own.
//
// A group lives as long as the tasks it started, past the answer of its call and past the time the call had: so the
// permission ends by itself, with the MayWrite of the call or at its deadline, whichever comes first.
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use wasmtime::Result;
use wasmtime::component::{TaskGroupHook, TaskGroupId};

/// What a call that may change things came of.
#[derive(Clone, Debug, PartialEq)]
pub struct Write {
    /// What the person did in a view or a contribution; else a method of kind "write".
    pub screen: bool,
    /// The message that asked for it.
    pub request: String,
}

#[derive(Default)]
struct State {
    current: Option<TaskGroupId>,
    writes: HashMap<TaskGroupId, Allowed>,
    serial: u64,
}

/// The permission of a group's call.
struct Allowed {
    serial: u64,
    until: Instant,
    write: Arc<Write>,
}

/// The groups of a store (Groups::hook), and those that may write.
#[derive(Clone, Default)]
pub struct Groups {
    state: Arc<Mutex<State>>,
}

impl Groups {
    pub fn new() -> Self {
        Self::default()
    }

    /// The hook to give the store (Store::task_group_hook).
    pub fn hook(&self) -> impl TaskGroupHook {
        Hook {
            state: self.state.clone(),
        }
    }

    /// The call of `group`, which came of `write`, may write until `until`, while the MayWrite is kept: drop it once the
    /// call has answered.
    pub fn allow_write(&self, group: TaskGroupId, until: Instant, write: Write) -> MayWrite {
        let mut s = self.state.lock().unwrap();
        s.serial += 1;
        let serial = s.serial;
        let write = Arc::new(write);
        s.writes.insert(group, Allowed { serial, until, write });
        MayWrite {
            state: self.state.clone(),
            group,
            serial,
        }
    }

    /// What the code running now came of, when it is of a call that may write: asked when an import is called, before it
    /// waits. What was begun then goes on when the permission ends.
    pub fn may_write(&self) -> Option<Arc<Write>> {
        let s = self.state.lock().unwrap();
        let allowed = s.writes.get(&s.current?)?;
        (Instant::now() < allowed.until).then(|| allowed.write.clone())
    }
}

/// The permission of a call to write (Groups::allow_write): it ends when this is dropped.
#[must_use]
pub struct MayWrite {
    state: Arc<Mutex<State>>,
    group: TaskGroupId,
    serial: u64,
}

impl Drop for MayWrite {
    fn drop(&mut self) {
        let mut s = self.state.lock().unwrap();
        // The group may have ended, and its id be of another call by now: that one keeps its permission.
        if s.writes.get(&self.group).is_some_and(|w| w.serial == self.serial) {
            s.writes.remove(&self.group);
        }
    }
}

struct Hook {
    state: Arc<Mutex<State>>,
}

impl TaskGroupHook for Hook {
    fn handle_start(&mut self, id: TaskGroupId) -> Result<()> {
        // A group's id may be used again: it starts as one that may not write.
        self.state.lock().unwrap().writes.remove(&id);
        Ok(())
    }

    fn handle_enter(&mut self, id: TaskGroupId) -> Result<()> {
        self.state.lock().unwrap().current = Some(id);
        Ok(())
    }

    fn handle_exit(&mut self, id: TaskGroupId) -> Result<()> {
        let mut s = self.state.lock().unwrap();
        if s.current == Some(id) {
            s.current = None;
        }
        Ok(())
    }

    fn handle_finish(&mut self, id: TaskGroupId) -> Result<()> {
        let mut s = self.state.lock().unwrap();
        s.writes.remove(&id);
        if s.current == Some(id) {
            s.current = None;
        }
        Ok(())
    }
}
