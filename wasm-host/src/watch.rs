// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The limits of a part's store. Memory: a memory grows to MEMORY_LIMIT at most; past it, the part traps, and the host
// learns why (`Limits::exceeded`). Time: a part's code may run without a wait (returning from all its entries, or a
// stay in the host of PAUSE or more) for as long as the longest call it is in may take (at least RENDER_LIMIT); past
// it, the epoch's callback stops it with a trap, so that a render or a method that never ends cannot hold the host
// (`Watch`). Otherwise the callback yields to the host's executor every tick, so that the host goes on with its other
// work while a part computes.
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use wasmtime::{CallHook, ResourceLimiter, Result, Store, UpdateDeadline, bail};

/// The memory a part may have: as the daemon part's Node.js had (--max-old-space-size=512).
pub const MEMORY_LIMIT: usize = 512 << 20;
/// How long a render (and a contribution, and what runs outside calls: init, changed) may run.
pub const RENDER_LIMIT: Duration = Duration::from_secs(5);
/// How long a view's handler may take.
pub const HANDLE_LIMIT: Duration = Duration::from_secs(60);
/// A stay in the host at least this long is a wait, not the part's computing: its code's run is counted again from
/// there. Shorter ones (a libcall, the epoch's own yield, a quick import) are part of the run.
const PAUSE: Duration = Duration::from_secs(1);
/// How many tables, and how large, a part may have.
const MAX_TABLE_ELEMENTS: usize = 1 << 20;

pub const MEMORY_EXCEEDED: &str = "メモリーを 512MB より多く使おうとしたので止めました。";
pub const TIMED_OUT: &str = "時間がかかりすぎたので止めました。";

/// The memory limit of a store.
pub struct Limits {
    exceeded: Arc<AtomicBool>,
}

impl Limits {
    pub fn new() -> Self {
        Self {
            exceeded: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Set once the part tried to have more memory than MEMORY_LIMIT.
    pub fn exceeded(&self) -> Arc<AtomicBool> {
        self.exceeded.clone()
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self::new()
    }
}

impl ResourceLimiter for Limits {
    fn memory_growing(&mut self, _current: usize, desired: usize, _maximum: Option<usize>) -> Result<bool> {
        if desired > MEMORY_LIMIT {
            self.exceeded.store(true, Ordering::Relaxed);
            bail!("{MEMORY_EXCEEDED}");
        }
        Ok(true)
    }

    fn table_growing(&mut self, _current: usize, desired: usize, _maximum: Option<usize>) -> Result<bool> {
        Ok(desired <= MAX_TABLE_ELEMENTS)
    }

    fn instances(&self) -> usize {
        1000
    }

    fn tables(&self) -> usize {
        1000
    }

    fn memories(&self) -> usize {
        100
    }
}

#[derive(Default)]
struct WatchState {
    /// Since when the part's code has run without a wait: from its first entry, or from the end of a wait in the host.
    running_since: Option<Instant>,
    /// The entries into its code under way (calls of its exports, each on a fiber of its own when they run at once).
    entries: usize,
    /// When each stay in the host under way began, the latest last.
    in_host: Vec<Instant>,
    /// The calls under way, by number: how long each may take.
    calls: Vec<(u64, Duration)>,
    next: u64,
    /// The part was stopped for running too long.
    cut: bool,
}

/// Watches how long a part's code runs at a time.
#[derive(Clone, Default)]
pub struct Watch {
    state: Arc<Mutex<WatchState>>,
}

/// A call under way (Watch::begin), until it is dropped.
pub struct CallGuard {
    state: Arc<Mutex<WatchState>>,
    id: u64,
}

impl Drop for CallGuard {
    fn drop(&mut self) {
        let mut s = self.state.lock().unwrap();
        s.calls.retain(|(id, _)| *id != self.id);
    }
}

impl Watch {
    pub fn new() -> Self {
        Self::default()
    }

    /// A call that may take `limit`: while it is under way, the part's code may run that long at a time.
    pub fn begin(&self, limit: Duration) -> CallGuard {
        let mut s = self.state.lock().unwrap();
        s.next += 1;
        let id = s.next;
        s.calls.push((id, limit));
        CallGuard {
            state: self.state.clone(),
            id,
        }
    }

    /// Whether the part was stopped for running too long.
    pub fn cut(&self) -> bool {
        self.state.lock().unwrap().cut
    }

    fn budget(s: &WatchState) -> Duration {
        s.calls
            .iter()
            .map(|(_, d)| *d)
            .max()
            .unwrap_or(RENDER_LIMIT)
            .max(RENDER_LIMIT)
    }

    /// Sets the store up: its memory limit (`limits` of its data) and the watch of its time.
    pub fn install<T: Send + 'static>(&self, store: &mut Store<T>, limits: fn(&mut T) -> &mut Limits) {
        store.limiter(move |t| limits(t) as &mut dyn ResourceLimiter);
        let hook_state = self.state.clone();
        // Every libcall goes through the host hooks too, the epoch's among them (its callback runs between
        // CallingHost and ReturningFromHost): a stay in the host ends the run only when it was a wait (PAUSE). A run
        // ends when no entry into the part's code is under way any more.
        store.call_hook(move |_, hook| {
            let mut s = hook_state.lock().unwrap();
            let now = Instant::now();
            match hook {
                CallHook::CallingWasm => {
                    s.entries += 1;
                    s.running_since.get_or_insert(now);
                }
                CallHook::ReturningFromWasm => {
                    s.entries = s.entries.saturating_sub(1);
                    if s.entries == 0 {
                        s.running_since = None;
                        s.in_host.clear();
                    }
                }
                CallHook::CallingHost => s.in_host.push(now),
                CallHook::ReturningFromHost => {
                    if let Some(at) = s.in_host.pop()
                        && now.duration_since(at) >= PAUSE
                        && s.entries > 0
                    {
                        s.running_since = Some(now);
                    }
                }
            }
            Ok(())
        });
        let state = self.state.clone();
        store.set_epoch_deadline(1);
        store.epoch_deadline_callback(move |_| {
            let mut s = state.lock().unwrap();
            if let Some(since) = s.running_since
                && since.elapsed() > Self::budget(&s)
            {
                s.cut = true;
                return Ok(UpdateDeadline::Interrupt);
            }
            Ok(UpdateDeadline::Yield(1))
        });
    }
}

#[cfg(test)]
mod tests {
    use wasmtime::{Error, OutOfMemory, format_err};

    use super::*;

    const MB_300: usize = 300 << 20;

    // 4rtofl/Gasho.Daemon#456, 5: what was counted for a memory that then did not grow is taken back, once.
    #[test]
    fn a_memory_the_system_does_not_give_is_taken_back() {
        let mut l = Limits::new();
        for _ in 0..3 {
            assert!(l.memory_growing(0, MB_300, None).unwrap());
            l.memory_grow_failed(format_err!("no memory")).unwrap();
        }
        l.memory_grow_failed(format_err!("no memory")).unwrap();
        assert!(l.memory_growing(0, MB_300, None).unwrap());
        assert!(!l.exceeded().load(Ordering::Relaxed));
        assert!(l.memory_growing(0, MB_300, None).is_err());
        assert!(l.exceeded().load(Ordering::Relaxed));
    }

    #[test]
    fn a_memory_is_counted_by_what_it_grows() {
        let mut l = Limits::new();
        assert!(l.memory_growing(0, MB_300, None).unwrap());
        assert!(l.memory_growing(MB_300, MEMORY_LIMIT, None).unwrap());
        assert!(l.memory_growing(0, 1, None).is_err());
    }

    #[test]
    fn the_tables_are_counted_together() {
        let half = MAX_TABLE_ELEMENTS / 2;
        let mut l = Limits::new();
        assert!(l.table_growing(0, half, None).unwrap());
        assert!(!l.table_growing(0, half + 1, None).unwrap());
        assert!(l.table_growing(0, half, None).unwrap());
        // A size past usize is said to have failed without having been asked: nothing is taken back for it.
        l.table_grow_failed(format_err!("overflow calculating new table size"))
            .unwrap();
        assert!(!l.table_growing(0, 1, None).unwrap());
        // The one before was refused: there is nothing to take back.
        l.table_grow_failed(Error::from(OutOfMemory::new(8))).unwrap();
        assert!(!l.table_growing(0, 1, None).unwrap());
    }

    #[test]
    fn a_table_the_system_does_not_give_is_taken_back() {
        let mut l = Limits::new();
        assert!(l.table_growing(0, MAX_TABLE_ELEMENTS, None).unwrap());
        l.table_grow_failed(Error::from(OutOfMemory::new(8))).unwrap();
        assert!(l.table_growing(0, MAX_TABLE_ELEMENTS, None).unwrap());
    }
}
