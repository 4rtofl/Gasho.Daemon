// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The turns of a host's components to be compiled: one at a time, the smallest of those that wait next. Compiled all at
// once, as when gasho-daemon starts with many plugins, none runs before the last is done, and their memory adds up
// (4rtofl/Gasho.Daemon#475). One alone uses every CPU too (wasmtime's parallel-compilation).
use std::sync::{Arc, Mutex};

use tokio::sync::oneshot;
use wasmtime::{Engine, Result};

use crate::cache::{ComponentCache, Loaded};

#[derive(Default)]
struct State {
    /// Someone has the turn.
    taken: bool,
    serial: u64,
    waiting: Vec<Waiting>,
}

struct Waiting {
    size: usize,
    serial: u64,
    turn: oneshot::Sender<Turn>,
}

#[derive(Default)]
pub struct Turns {
    state: Mutex<State>,
}

/// A turn. It is over when this is dropped: also by one that no longer waited when it was given to it.
pub struct Turn {
    turns: Arc<Turns>,
}

impl Turns {
    pub fn new() -> Arc<Self> {
        Arc::default()
    }

    /// Waits for a turn for something of `size`.
    pub async fn turn(self: &Arc<Self>, size: usize) -> Turn {
        let given = {
            let mut s = self.state.lock().unwrap();
            if !s.taken {
                s.taken = true;
                return Turn { turns: self.clone() };
            }
            s.serial += 1;
            let serial = s.serial;
            let (turn, given) = oneshot::channel();
            s.waiting.push(Waiting { size, serial, turn });
            given
        };
        given.await.expect("only those that no longer wait are let go of")
    }

    /// How many wait.
    pub fn waiting(&self) -> usize {
        let s = self.state.lock().unwrap();
        s.waiting.iter().filter(|w| !w.turn.is_closed()).count()
    }

    /// Runs `work` on a thread of its own, in its turn; None when it is not `wanted` any more by then. The turn lasts
    /// until `work` has ended, also when what is returned is dropped meanwhile.
    pub async fn run<R: Send + 'static>(
        self: &Arc<Self>,
        size: usize,
        wanted: impl Fn() -> bool,
        work: impl FnOnce() -> R + Send + 'static,
    ) -> Result<Option<R>> {
        let turn = self.turn(size).await;
        if !wanted() {
            return Ok(None);
        }
        let done = tokio::task::spawn_blocking(move || {
            let _turn = turn;
            work()
        });
        Ok(Some(done.await?))
    }

    /// `ComponentCache::load`: at once when the component was compiled before, else in its turn; None when it is not
    /// `wanted` any more by then.
    pub async fn load(
        self: &Arc<Self>,
        cache: ComponentCache,
        engine: &Engine,
        sha256: String,
        bytes: Vec<u8>,
        wanted: impl Fn() -> bool,
    ) -> Result<Option<Loaded>> {
        let engine = engine.clone();
        let cache = Arc::new(cache);
        let compiled = {
            let (cache, engine, sha256) = (cache.clone(), engine.clone(), sha256.clone());
            tokio::task::spawn_blocking(move || cache.load_compiled(&engine, &sha256)).await?
        };
        if let Some(component) = compiled {
            return Ok(Some(Loaded {
                component,
                compiled: false,
            }));
        }
        let size = bytes.len();
        let work = move || cache.load(&engine, &sha256, &bytes);
        self.run(size, wanted, work).await?.transpose()
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        let next = {
            let mut s = self.turns.state.lock().unwrap();
            s.waiting.retain(|w| !w.turn.is_closed());
            let next = (0..s.waiting.len()).min_by_key(|i| (s.waiting[*i].size, s.waiting[*i].serial));
            s.taken = next.is_some();
            next.map(|i| s.waiting.swap_remove(i))
        };
        if let Some(w) = next {
            // When it has just stopped waiting, the turn is dropped here, and goes to the next.
            let _ = w.turn.send(Turn {
                turns: self.turns.clone(),
            });
        }
    }
}

#[cfg(test)]
mod tests;
