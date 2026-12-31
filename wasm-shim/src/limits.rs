// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The mechanism of the limits of a store (wasm-host/src/watch.rs): memory and tables counted together, and how long the
// guest's code runs without a wait. The values are the host's (Settings); how they are told to the person is the host's.
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use wasmtime::{CallHook, OutOfMemory, ResourceLimiter, Result, Store, UpdateDeadline, bail};

#[derive(Clone, Copy)]
pub struct Settings {
    pub memory_bytes: usize,
    pub table_elements: usize,
    pub memories: usize,
    pub tables: usize,
    pub instances: usize,
    pub hostcall_fuel: usize,
    /// The least a run of the guest's code may take.
    pub floor: Duration,
    /// A stay in the host at least this long is a wait, and the run is counted again from there.
    pub pause: Duration,
}

#[derive(Default)]
struct Total {
    used: usize,
    growing: usize,
}

impl Total {
    fn grow(&mut self, current: usize, desired: usize, most: usize) -> bool {
        self.growing = 0;
        let more = desired.saturating_sub(current);
        match self.used.checked_add(more).filter(|used| *used <= most) {
            Some(used) => {
                self.used = used;
                self.growing = more;
                true
            }
            None => false,
        }
    }

    fn failed(&mut self) {
        self.used -= std::mem::take(&mut self.growing);
    }
}

pub struct Limits {
    settings: Settings,
    pub exceeded: Arc<AtomicBool>,
    memories: Total,
    tables: Total,
}

impl Limits {
    pub fn new(settings: Settings) -> Self {
        Self {
            settings,
            exceeded: Arc::default(),
            memories: Total::default(),
            tables: Total::default(),
        }
    }
}

impl ResourceLimiter for Limits {
    fn memory_growing(&mut self, current: usize, desired: usize, maximum: Option<usize>) -> Result<bool> {
        if maximum.is_some_and(|m| desired > m) {
            return Ok(false);
        }
        if !self.memories.grow(current, desired, self.settings.memory_bytes) {
            self.exceeded.store(true, Ordering::Relaxed);
            bail!("memory limit exceeded");
        }
        Ok(true)
    }

    fn memory_grow_failed(&mut self, _error: wasmtime::Error) -> Result<()> {
        self.memories.failed();
        Ok(())
    }

    fn table_growing(&mut self, current: usize, desired: usize, maximum: Option<usize>) -> Result<bool> {
        Ok(maximum.is_none_or(|m| desired <= m) && self.tables.grow(current, desired, self.settings.table_elements))
    }

    fn table_grow_failed(&mut self, error: wasmtime::Error) -> Result<()> {
        if error.is::<OutOfMemory>() {
            self.tables.failed();
        }
        Ok(())
    }

    fn instances(&self) -> usize {
        self.settings.instances
    }

    fn tables(&self) -> usize {
        self.settings.tables
    }

    fn memories(&self) -> usize {
        self.settings.memories
    }
}

#[derive(Default)]
struct WatchState {
    running_since: Option<Instant>,
    entries: usize,
    in_host: Vec<Instant>,
    /// The calls under way: (call, how long it may take).
    calls: Vec<(u64, Duration)>,
    cut: bool,
}

#[derive(Clone, Default)]
pub struct Watch {
    state: Arc<Mutex<WatchState>>,
}

impl Watch {
    pub fn begin(&self, call: u64, limit: Duration) {
        self.lock().calls.push((call, limit));
    }

    pub fn end(&self, call: u64) {
        self.lock().calls.retain(|(id, _)| *id != call);
    }

    pub fn cut(&self) -> bool {
        self.lock().cut
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, WatchState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn install<T: Send + 'static>(
        &self,
        store: &mut Store<T>,
        settings: Settings,
        limits: fn(&mut T) -> &mut Limits,
    ) {
        store.limiter(move |t| limits(t) as &mut dyn ResourceLimiter);
        store.set_hostcall_fuel(settings.hostcall_fuel);
        let hook = self.clone();
        let pause = settings.pause;
        store.call_hook(move |_, h| {
            let mut s = hook.lock();
            let now = Instant::now();
            match h {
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
                        && now.duration_since(at) >= pause
                        && s.entries > 0
                    {
                        s.running_since = Some(now);
                    }
                }
            }
            Ok(())
        });
        let watch = self.clone();
        let floor = settings.floor;
        store.set_epoch_deadline(1);
        store.epoch_deadline_callback(move |_| {
            let mut s = watch.lock();
            let budget = s.calls.iter().map(|(_, d)| *d).max().unwrap_or(floor).max(floor);
            if let Some(since) = s.running_since
                && since.elapsed() > budget
            {
                s.cut = true;
                return Ok(UpdateDeadline::Interrupt);
            }
            Ok(UpdateDeadline::Yield(1))
        });
    }
}
