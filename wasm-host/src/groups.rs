// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Which of the host's calls a part's import comes from. Each call into a part (methods.call, a render, …) is a task
// group of wasmtime's (TaskGroupHook): the host marks the groups of the calls that may change things (a method of kind
// "write"), and an import (github.write) asks whether the group running now is one of them. The guest cannot change
// the group it runs in, so a read method cannot write by calling from a task of its own.
use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use wasmtime::Result;
use wasmtime::component::{TaskGroupHook, TaskGroupId};

#[derive(Default)]
struct State {
    current: Option<TaskGroupId>,
    writes: HashSet<TaskGroupId>,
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

    /// The call of `group` may write, until it ends.
    pub fn allow_write(&self, group: TaskGroupId) {
        self.state.lock().unwrap().writes.insert(group);
    }

    /// Whether the code running now is of a call that may write: asked when an import is called, before it waits.
    pub fn may_write(&self) -> bool {
        let s = self.state.lock().unwrap();
        s.current.is_some_and(|g| s.writes.contains(&g))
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
