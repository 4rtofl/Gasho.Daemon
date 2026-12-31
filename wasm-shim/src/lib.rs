// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! wasmtime behind a C ABI (include/gasho_wasm.h) for the Zig and Blood rewrites of gasho-daemon
//! (4rtofl/Gasho.Epic#2122). Only what has to call wasmtime, wasmtime-wasi or a binding is here (README.md).
mod events;
mod instance;
mod limits;
mod streams;
mod value;
mod wasi;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, CString, c_char, c_int};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Map, Value, json};
use tokio::sync::mpsc;
use wasmtime::component::Component;
use wasmtime::component::types::ComponentItem;
use wasmtime::{Config as EngineConfig, Engine};

use events::Events;
use instance::{Cmd, Config, Shared, lock};
use limits::Settings;
use streams::StreamError;

pub struct Host {
    runtime: tokio::runtime::Runtime,
    engine: Engine,
    events: Arc<Events>,
    /// Shared with the compiles under way, which may outlive the host.
    components: Arc<Mutex<HashMap<u64, Component>>>,
    instances: Mutex<HashMap<u64, (Arc<Shared>, mpsc::UnboundedSender<Cmd>)>>,
    /// The tasks of the instances, also of those forgotten (gsw_close) and not ended yet.
    tasks: Mutex<Vec<tokio::task::JoinHandle<()>>>,
    next: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
}

thread_local! {
    static LAST_ERROR: RefCell<CString> = RefCell::default();
}

type Res<T> = Result<T, String>;

fn fail(message: impl Into<String>) {
    let message = message.into().replace('\0', " ");
    LAST_ERROR.with(|e| *e.borrow_mut() = CString::new(message).unwrap_or_default());
}

/// Runs `f`, keeping panics and errors inside: `other` then, and gsw_last_error says why.
fn guard<T>(other: T, f: impl FnOnce() -> Res<T>) -> T {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => {
            fail(e);
            other
        }
        Err(p) => {
            let why = p
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| p.downcast_ref::<String>().cloned());
            fail(format!("panic: {}", why.unwrap_or_default()));
            other
        }
    }
}

fn status(f: impl FnOnce() -> Res<()>) -> c_int {
    guard(-1, || f().map(|()| 0))
}

/// # Safety
/// `p` points at `len` bytes, or len is 0.
unsafe fn bytes<'a>(p: *const u8, len: usize) -> &'a [u8] {
    if len == 0 {
        &[]
    } else {
        // SAFETY: the caller's.
        unsafe { std::slice::from_raw_parts(p, len) }
    }
}

/// # Safety
/// As `bytes`.
unsafe fn parse(p: *const u8, len: usize) -> Res<Value> {
    // SAFETY: the caller's.
    serde_json::from_slice(unsafe { bytes(p, len) }).map_err(|e| format!("bad JSON: {e}"))
}

/// # Safety
/// A NUL-terminated string.
unsafe fn string(p: *const c_char) -> Res<String> {
    if p.is_null() {
        return Err("null string".into());
    }
    // SAFETY: the caller's.
    Ok(unsafe { CStr::from_ptr(p) }
        .to_str()
        .map_err(|e| e.to_string())?
        .to_string())
}

/// # Safety
/// `h` is from gsw_host_new and not freed.
unsafe fn host<'a>(h: *const Host) -> Res<&'a Host> {
    // SAFETY: the caller's.
    unsafe { h.as_ref() }.ok_or_else(|| "null host".into())
}

/// # Safety
/// `out` and `len` are writable.
unsafe fn give(data: Vec<u8>, out: *mut *mut u8, len: *mut usize) {
    let data = data.into_boxed_slice();
    // SAFETY: the caller's.
    unsafe {
        *len = data.len();
        *out = Box::into_raw(data).cast();
    }
}

impl Host {
    fn instance(&self, inst: u64) -> Res<(Arc<Shared>, mpsc::UnboundedSender<Cmd>)> {
        lock(&self.instances)
            .get(&inst)
            .cloned()
            .ok_or_else(|| format!("no instance {inst}"))
    }

    fn component(&self, id: u64) -> Res<Component> {
        lock(&self.components)
            .get(&id)
            .cloned()
            .ok_or_else(|| format!("no component {id}"))
    }

    fn add_component(&self, c: Component) -> u64 {
        add(&self.components, &self.next, c)
    }
}

fn add(components: &Mutex<HashMap<u64, Component>>, next: &AtomicU64, c: Component) -> u64 {
    let id = next.fetch_add(1, Ordering::Relaxed) + 1;
    lock(components).insert(id, c);
    id
}

fn new_host(config: &Value) -> Res<Box<Host>> {
    // As wasm-host/src/engine.rs: the compiled code is named by it.
    let mut c = EngineConfig::new();
    c.wasm_component_model(true)
        .wasm_component_model_async(true)
        .concurrency_support(true)
        .epoch_interruption(true);
    let engine = Engine::new(&c).map_err(|e| format!("{e:#}"))?;
    let workers = config["workerThreads"].as_u64().unwrap_or(0);
    let mut builder = tokio::runtime::Builder::new_multi_thread();
    if workers > 0 {
        builder.worker_threads(workers as usize);
    }
    let runtime = builder
        .thread_name("gsw-worker")
        .enable_time()
        .build()
        .map_err(|e| e.to_string())?;
    let tick = Duration::from_millis(config["epochTickMs"].as_u64().unwrap_or(10).max(1));
    let stop = Arc::new(AtomicBool::new(false));
    {
        let (engine, stop) = (engine.clone(), stop.clone());
        std::thread::Builder::new()
            .name("gsw-epoch".into())
            .spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    std::thread::sleep(tick);
                    engine.increment_epoch();
                }
            })
            .map_err(|e| e.to_string())?;
    }
    Ok(Box::new(Host {
        runtime,
        engine,
        events: Arc::new(Events::new().map_err(|e| e.to_string())?),
        components: Arc::default(),
        instances: Mutex::default(),
        tasks: Mutex::default(),
        next: Arc::default(),
        stop,
    }))
}

#[unsafe(no_mangle)]
pub extern "C" fn gsw_last_error() -> *const c_char {
    LAST_ERROR.with(|e| e.borrow().as_ptr())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gsw_host_new(config: *const u8, len: usize) -> *mut Host {
    guard(std::ptr::null_mut(), || {
        // SAFETY: the header's contract.
        let config = if len == 0 {
            json!({})
        } else {
            unsafe { parse(config, len)? }
        };
        Ok(Box::into_raw(new_host(&config)?))
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gsw_host_free(h: *mut Host) {
    guard((), || {
        if h.is_null() {
            return Ok(());
        }
        // SAFETY: the header's contract: not used after.
        let h = unsafe { Box::from_raw(h) };
        for (shared, tx) in lock(&h.instances).values() {
            let mut replies = lock(&shared.replies);
            replies.closed = true;
            replies.waiting.clear();
            let _ = tx.send(Cmd::Close);
        }
        // While the epoch advances: a guest that runs gives its thread back only then.
        let tasks: Vec<_> = lock(&h.tasks).drain(..).collect();
        h.runtime.block_on(async {
            let _ = tokio::time::timeout(Duration::from_secs(2), async {
                for t in tasks {
                    let _ = t.await;
                }
            })
            .await;
        });
        let Host { runtime, stop, .. } = *h;
        runtime.shutdown_timeout(Duration::from_secs(2));
        stop.store(true, Ordering::Relaxed);
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gsw_event_fd(h: *const Host) -> c_int {
    // SAFETY: the header's contract.
    guard(-1, || Ok(unsafe { host(h)? }.events.fd()))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gsw_next_event(h: *const Host, out: *mut *mut u8, len: *mut usize) -> c_int {
    guard(-1, || {
        // SAFETY: the header's contract.
        match unsafe { host(h)? }.events.pop() {
            Some(e) => {
                // SAFETY: the header's contract.
                unsafe { give(e, out, len) };
                Ok(1)
            }
            None => Ok(0),
        }
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gsw_free(data: *mut u8, len: usize) {
    if !data.is_null() {
        // SAFETY: the header's contract: from `give`.
        drop(unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(data, len)) });
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gsw_compat_key(h: *const Host, out: *mut c_char) -> c_int {
    status(|| {
        // SAFETY: the header's contract.
        let h = unsafe { host(h)? };
        // As wasm-host/src/cache.rs names the folder of the compiled code.
        let mut hasher = DefaultHasher::new();
        h.engine.precompile_compatibility_hash().hash(&mut hasher);
        let s = format!("{:016x}\0", hasher.finish());
        // SAFETY: the header's contract: 17 bytes.
        unsafe { std::ptr::copy_nonoverlapping(s.as_ptr(), out.cast(), s.len()) };
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gsw_compile(h: *const Host, tag: u64, data: *const u8, len: usize) -> c_int {
    status(|| {
        // SAFETY: the header's contract.
        let h = unsafe { host(h)? };
        // SAFETY: the header's contract.
        let data = unsafe { bytes(data, len) }.to_vec();
        let engine = h.engine.clone();
        let (components, next, events) = (h.components.clone(), h.next.clone(), h.events.clone());
        h.runtime.spawn_blocking(move || {
            let e = match catch_unwind(AssertUnwindSafe(|| Component::new(&engine, &data))) {
                Ok(Ok(c)) => json!({"ev": "compiled", "tag": tag, "component": add(&components, &next, c)}),
                Ok(Err(e)) => json!({"ev": "compiled", "tag": tag, "error": format!("{e:#}")}),
                Err(_) => json!({"ev": "compiled", "tag": tag, "error": "panic while compiling"}),
            };
            events.push(e);
        });
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gsw_component_load_file(h: *const Host, path: *const c_char) -> u64 {
    guard(0, || {
        // SAFETY: the header's contract.
        let (h, path) = unsafe { (host(h)?, string(path)?) };
        // SAFETY: the header's contract: a file gsw_component_serialize made, in a folder of the host's own.
        let c = unsafe { Component::deserialize_file(&h.engine, path) }.map_err(|e| format!("{e:#}"))?;
        Ok(h.add_component(c))
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gsw_component_serialize(
    h: *const Host,
    comp: u64,
    out: *mut *mut u8,
    len: *mut usize,
) -> c_int {
    status(|| {
        // SAFETY: the header's contract.
        let c = unsafe { host(h)? }.component(comp)?;
        let code = c.serialize().map_err(|e| format!("{e:#}"))?;
        // SAFETY: the header's contract.
        unsafe { give(code, out, len) };
        Ok(())
    })
}

/// {"interface": {"func": {"async": bool, "params": [names]}, "resource": "resource"}}
fn item_info(engine: &Engine, item: ComponentItem) -> Option<Value> {
    Some(match item {
        ComponentItem::ComponentFunc(f) => json!({
            "async": f.async_(),
            "params": f.params().map(|(n, _)| n.to_string()).collect::<Vec<_>>(),
        }),
        ComponentItem::Resource(_) => json!("resource"),
        ComponentItem::ComponentInstance(i) => Value::Object(
            i.exports(engine)
                .filter_map(|(n, e)| Some((n.to_string(), item_info(engine, e.ty)?)))
                .collect::<Map<_, _>>(),
        ),
        _ => return None,
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gsw_component_info(h: *const Host, comp: u64, out: *mut *mut u8, len: *mut usize) -> c_int {
    status(|| {
        // SAFETY: the header's contract.
        let h = unsafe { host(h)? };
        let c = h.component(comp)?;
        let ty = c.component_type();
        let side = |items: Vec<(&str, ComponentItem)>| -> Value {
            Value::Object(
                items
                    .into_iter()
                    .filter_map(|(n, i)| Some((n.to_string(), item_info(&h.engine, i)?)))
                    .collect(),
            )
        };
        let info = json!({
            "imports": side(ty.imports(&h.engine).map(|(n, e)| (n, e.ty)).collect()),
            "exports": side(ty.exports(&h.engine).map(|(n, e)| (n, e.ty)).collect()),
        });
        // SAFETY: the header's contract.
        unsafe { give(info.to_string().into_bytes(), out, len) };
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gsw_component_free(h: *const Host, comp: u64) {
    guard((), || {
        // SAFETY: the header's contract.
        lock(&unsafe { host(h)? }.components).remove(&comp);
        Ok(())
    })
}

fn config_of(v: &Value) -> Res<Config> {
    let n = |name: &str| {
        v["limits"][name]
            .as_u64()
            .ok_or_else(|| format!("limits.{name} is missing"))
    };
    let settings = Settings {
        memory_bytes: n("memoryBytes")? as usize,
        table_elements: n("tableElements")? as usize,
        memories: n("memories")? as usize,
        tables: n("tables")? as usize,
        instances: n("instances")? as usize,
        hostcall_fuel: n("hostcallBytes")? as usize,
        floor: Duration::from_millis(n("runMs")?),
        pause: Duration::from_millis(n("pauseMs")?),
    };
    let imports = v["imports"].as_array().map(|a| {
        a.iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect::<HashSet<_>>()
    });
    Ok(Config {
        settings,
        wasi: v["wasi"].clone(),
        imports,
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gsw_instantiate(h: *const Host, comp: u64, config: *const u8, len: usize) -> u64 {
    guard(0, || {
        // SAFETY: the header's contract.
        let (h, config) = unsafe { (host(h)?, parse(config, len)?) };
        let config = config_of(&config)?;
        let component = h.component(comp)?;
        let inst = h.next.fetch_add(1, Ordering::Relaxed) + 1;
        let shared = Arc::new(Shared::new(inst, h.events.clone()));
        let (tx, rx) = mpsc::unbounded_channel();
        lock(&h.instances).insert(inst, (shared.clone(), tx));
        let task = h
            .runtime
            .spawn(instance::run(h.engine.clone(), component, config, shared.clone(), rx));
        let watched = h.runtime.spawn(async move {
            if task.await.is_err() {
                instance::finish(
                    &shared,
                    Some(json!({"message": "panic in the instance's task", "guest": false})),
                );
            }
        });
        let mut tasks = lock(&h.tasks);
        tasks.retain(|t| !t.is_finished());
        tasks.push(watched);
        Ok(inst)
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gsw_call(
    h: *const Host,
    inst: u64,
    call: u64,
    iface: *const c_char,
    func: *const c_char,
    args: *const u8,
    len: usize,
    limit_ms: u64,
) -> c_int {
    status(|| {
        // SAFETY: the header's contract.
        let (h, iface, func, args) = unsafe { (host(h)?, string(iface)?, string(func)?, parse(args, len)?) };
        let Value::Array(args) = args else {
            return Err("the arguments are not an array".into());
        };
        let (shared, tx) = h.instance(inst)?;
        instance::taken(&shared, call);
        let limit = Duration::from_millis(limit_ms);
        tx.send(Cmd::Call {
            call,
            iface,
            func,
            args,
            limit,
        })
        .map_err(|_| "the instance has ended".to_string())
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gsw_drop(h: *const Host, inst: u64, call: u64, handle: u64) -> c_int {
    status(|| {
        // SAFETY: the header's contract.
        let (shared, tx) = unsafe { host(h)? }.instance(inst)?;
        instance::taken(&shared, call);
        tx.send(Cmd::Drop { call, handle })
            .map_err(|_| "the instance has ended".to_string())
    })
}

fn reply(h: &Host, inst: u64, req: u64, value: instance::Reply) -> Res<()> {
    let (shared, _) = h.instance(inst)?;
    let tx = lock(&shared.replies).waiting.remove(&req);
    let tx = tx.ok_or_else(|| format!("no request {req}"))?;
    tx.send(value).map_err(|_| format!("request {req} was given up"))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gsw_reply(h: *const Host, inst: u64, req: u64, value: *const u8, len: usize) -> c_int {
    status(|| {
        // SAFETY: the header's contract.
        let (h, value) = unsafe { (host(h)?, if len == 0 { Value::Null } else { parse(value, len)? }) };
        reply(h, inst, req, Ok(value))
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gsw_reply_trap(h: *const Host, inst: u64, req: u64, message: *const c_char) -> c_int {
    status(|| {
        // SAFETY: the header's contract.
        let (h, message) = unsafe { (host(h)?, string(message)?) };
        reply(h, inst, req, Err(message))
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gsw_stream_new(h: *const Host, inst: u64) -> u64 {
    // SAFETY: the header's contract.
    guard(0, || Ok(unsafe { host(h)? }.instance(inst)?.0.new_stream()))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gsw_stream_write(
    h: *const Host,
    inst: u64,
    stream: u64,
    data: *const u8,
    len: usize,
) -> c_int {
    status(|| {
        // SAFETY: the header's contract.
        let (shared, _) = unsafe { host(h)? }.instance(inst)?;
        // SAFETY: the header's contract.
        let data = unsafe { bytes(data, len) }.to_vec();
        let streams = lock(&shared.streams);
        let tx = streams.get(&stream).and_then(|s| s.0.as_ref());
        tx.ok_or_else(|| format!("no stream {stream}"))?
            .send(data)
            .map_err(|_| "the reader is gone".to_string())
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gsw_stream_close(h: *const Host, inst: u64, stream: u64) -> c_int {
    status(|| {
        // SAFETY: the header's contract.
        let (shared, _) = unsafe { host(h)? }.instance(inst)?;
        if let Some(s) = lock(&shared.streams).get_mut(&stream) {
            s.0 = None;
        }
        Ok(())
    })
}

fn ack(h: &Host, inst: u64, stream: u64, more: bool) -> Res<()> {
    let (shared, _) = h.instance(inst)?;
    let acks = lock(&shared.acks);
    let tx = acks.get(&stream).ok_or_else(|| format!("no stream {stream}"))?;
    tx.send(more).map_err(|_| "the writer is gone".to_string())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gsw_stream_ack(h: *const Host, inst: u64, stream: u64) -> c_int {
    // SAFETY: the header's contract.
    status(|| ack(unsafe { host(h)? }, inst, stream, true))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gsw_stream_drop(h: *const Host, inst: u64, stream: u64) -> c_int {
    // SAFETY: the header's contract.
    status(|| ack(unsafe { host(h)? }, inst, stream, false))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gsw_future_new(h: *const Host, inst: u64) -> u64 {
    // SAFETY: the header's contract.
    guard(0, || Ok(unsafe { host(h)? }.instance(inst)?.0.new_future()))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gsw_future_resolve(
    h: *const Host,
    inst: u64,
    future: u64,
    value: *const u8,
    len: usize,
) -> c_int {
    status(|| {
        // SAFETY: the header's contract.
        let (h, value) = unsafe { (host(h)?, parse(value, len)?) };
        let (shared, _) = h.instance(inst)?;
        let result = match value.get("err").and_then(Value::as_str) {
            None => Ok(()),
            Some("closed") => Err(StreamError::Closed),
            Some(_) => Err(StreamError::Failed),
        };
        let tx = lock(&shared.futures).get_mut(&future).and_then(|f| f.0.take());
        // A part that no longer waits for it is not an error.
        let _ = tx.ok_or_else(|| format!("no future {future}"))?.send(result);
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gsw_close(h: *const Host, inst: u64) -> c_int {
    status(|| {
        // SAFETY: the header's contract.
        let h = unsafe { host(h)? };
        let removed = lock(&h.instances).remove(&inst);
        let (shared, tx) = removed.ok_or_else(|| format!("no instance {inst}"))?;
        {
            let mut replies = lock(&shared.replies);
            replies.closed = true;
            // Wakes what waits in the host: the guest traps.
            replies.waiting.clear();
        }
        let _ = tx.send(Cmd::Close);
        Ok(())
    })
}
