// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// wasmtime's engine for the parts: the component model with its async (WASI 0.3), and epochs, which a thread of its own
// advances every TICK so that a part that runs without end can be stopped (watch.rs).
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use wasmtime::{Config, Engine, Result};

/// How often the epoch advances: how often a running part yields to the host, and how late its limit is seen.
pub const TICK: Duration = Duration::from_millis(10);

/// The engine every part of a host runs on, one for the host: compiled code is the engine's.
pub struct HostEngine {
    engine: Engine,
    stop: Arc<AtomicBool>,
}

/// The configuration of the engine. The version of wasmtime and this configuration name the compiled code of a
/// component (cache.rs): a component compiled with another configuration is compiled again.
pub fn config() -> Config {
    let mut c = Config::new();
    c.wasm_component_model(true)
        .wasm_component_model_async(true)
        .concurrency_support(true)
        .epoch_interruption(true);
    c
}

impl HostEngine {
    pub fn new() -> Result<Self> {
        let engine = Engine::new(&config())?;
        let stop = Arc::new(AtomicBool::new(false));
        {
            let engine = engine.clone();
            let stop = stop.clone();
            std::thread::Builder::new()
                .name("gasho-wasm-epoch".into())
                .spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        std::thread::sleep(TICK);
                        engine.increment_epoch();
                    }
                })?;
        }
        Ok(Self { engine, stop })
    }

    pub fn engine(&self) -> &Engine {
        &self.engine
    }
}

impl Drop for HostEngine {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}
