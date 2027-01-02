// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The commands the daemon parts of plugin API 2 run (process.run and process.spawn), each in a process group of its
// own. One that is stopped (by its plugin, by its time, or with its part) gets SIGTERM, and SIGKILL when something of
// its group is still there KILL_AFTER later. gasho-daemon does not end before that (`end_all`): what ignores SIGTERM
// would go on without it (4rtofl/Gasho.Daemon#469). What a command leaves behind when it ends by itself stays.
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gasho_os::process;
use tokio::process::{Child, Command};
use tokio::time::Instant;

use super::STOPPED;
use process::{group_alive, signal_group};

const KILL_AFTER: Duration = Duration::from_secs(5);
/// What a command stopped by `end_all` has after SIGTERM, at least.
const LAST: Duration = Duration::from_secs(1);
/// How often a group that was stopped is looked at.
const POLL: Duration = Duration::from_millis(20);

struct Entry {
    pgid: i32,
    /// SIGTERM was sent: it is followed until nothing of it is left.
    stopping: bool,
}

#[derive(Default)]
struct State {
    /// gasho-daemon ends: nothing more starts.
    closed: bool,
    serial: u64,
    /// The commands that run, and those stopped of which something is left.
    groups: HashMap<u64, Entry>,
}

/// The commands of all the parts.
#[derive(Default)]
pub struct Commands {
    state: Mutex<State>,
}

impl Commands {
    /// Starts `c` in a process group of its own.
    pub fn spawn(self: &Arc<Self>, c: &mut Command) -> std::io::Result<(Child, Group)> {
        // Held while it starts: `end_all` finds it, or it does not start.
        let mut s = self.state.lock().unwrap();
        if s.closed {
            return Err(std::io::Error::other(STOPPED));
        }
        let child = process::spawn_group_async(c)?;
        let pgid = child
            .id()
            .and_then(|p| i32::try_from(p).ok())
            .ok_or_else(|| std::io::Error::other("no pid"))?;
        s.serial += 1;
        let id = s.serial;
        s.groups.insert(id, Entry { pgid, stopping: false });
        let group = Group {
            id,
            pgid,
            all: self.clone(),
        };
        Ok((child, group))
    }

    fn stop(self: &Arc<Self>, id: u64, pgid: i32) {
        {
            let mut s = self.state.lock().unwrap();
            let was = s.groups.insert(id, Entry { pgid, stopping: true });
            if was.is_some_and(|e| e.stopping) {
                return;
            }
            signal_group(pgid, process::SIGTERM);
        }
        let me = self.clone();
        let follow = async move {
            let until = Instant::now() + KILL_AFTER;
            while group_alive(pgid) {
                if Instant::now() >= until {
                    signal_group(pgid, process::SIGKILL);
                    break;
                }
                tokio::time::sleep(POLL).await;
            }
            me.state.lock().unwrap().groups.remove(&id);
        };
        // A part dropped with its runtime (in the tests) has none.
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(follow);
        }
    }

    /// Stops every command, and waits until nothing is left of those stopped, now or before; what is left at `by`
    /// (LAST from now at least) gets SIGKILL. None starts after.
    pub async fn end_all(&self, by: Instant) {
        let by = by.max(Instant::now() + LAST);
        {
            let mut s = self.state.lock().unwrap();
            s.closed = true;
            for e in s.groups.values_mut().filter(|e| !e.stopping) {
                e.stopping = true;
                signal_group(e.pgid, process::SIGTERM);
            }
        }
        loop {
            {
                let mut s = self.state.lock().unwrap();
                s.groups.retain(|_, e| group_alive(e.pgid));
                if s.groups.is_empty() {
                    return;
                }
                if Instant::now() >= by {
                    for (_, e) in s.groups.drain() {
                        signal_group(e.pgid, process::SIGKILL);
                    }
                    return;
                }
            }
            tokio::time::sleep(POLL).await;
        }
    }
}

/// A command that runs. Dropped before it has ended, it is stopped.
pub struct Group {
    id: u64,
    pgid: i32,
    all: Arc<Commands>,
}

impl Group {
    /// SIGTERM to the group, then SIGKILL after KILL_AFTER to what is left of it.
    pub fn stop(&self) {
        self.all.stop(self.id, self.pgid);
    }

    /// The command itself has ended. Unless it was stopped, what is left of its group is let be.
    pub fn ended(&self) {
        let mut s = self.all.state.lock().unwrap();
        if s.groups.get(&self.id).is_some_and(|e| !e.stopping) {
            s.groups.remove(&self.id);
        }
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        let runs = {
            let s = self.all.state.lock().unwrap();
            s.groups.get(&self.id).is_some_and(|e| !e.stopping)
        };
        if runs {
            self.stop();
        }
    }
}
