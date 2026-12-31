// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// One store and the task that runs it: the component's imports are linked from its own type and passed to the host as
// numbered requests, and the host's calls of its exports run concurrently.
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use serde_json::{Map, Value, json};
use tokio::sync::{mpsc, oneshot};
use wasmtime::component::types::{ComponentFunc, ComponentItem};
use wasmtime::component::{
    Accessor, Component, Linker, ResourceAny, ResourceTable, ResourceType, TaskGroupHook, TaskGroupId, Val,
};
use wasmtime::{AsContextMut, Engine, Result, Store, StoreContextMut, Trap, WasmBacktrace, bail, format_err};
use wasmtime_wasi::{WasiCtx, WasiCtxView, WasiView};

use crate::events::Events;
use crate::limits::{Limits, Settings, Watch};
use crate::streams::{FutureResult, StreamError};
use crate::value::{copied, from_json, to_json};

pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub enum Cmd {
    Call {
        call: u64,
        iface: String,
        func: String,
        args: Vec<Value>,
        limit: Duration,
    },
    Drop {
        call: u64,
        handle: u64,
    },
    Close,
}

pub type Reply = std::result::Result<Value, String>;

type Produced = (
    Option<mpsc::UnboundedSender<Vec<u8>>>,
    Option<mpsc::UnboundedReceiver<Vec<u8>>>,
);
type Future_ = (
    Option<oneshot::Sender<std::result::Result<(), StreamError>>>,
    Option<FutureResult>,
);

#[derive(Default)]
pub struct Replies {
    pub closed: bool,
    pub waiting: HashMap<u64, oneshot::Sender<Reply>>,
}

/// What both the instance's task and the host's threads reach.
pub struct Shared {
    pub inst: u64,
    pub events: Arc<Events>,
    pub replies: Mutex<Replies>,
    pub streams: Mutex<HashMap<u64, Produced>>,
    pub acks: Mutex<HashMap<u64, mpsc::UnboundedSender<bool>>>,
    pub futures: Mutex<HashMap<u64, Future_>>,
    next: AtomicU64,
    /// Calls not answered yet.
    in_flight: Mutex<HashSet<u64>>,
}

impl Shared {
    pub fn new(inst: u64, events: Arc<Events>) -> Self {
        Self {
            inst,
            events,
            replies: Mutex::default(),
            streams: Mutex::default(),
            acks: Mutex::default(),
            futures: Mutex::default(),
            next: AtomicU64::new(0),
            in_flight: Mutex::default(),
        }
    }

    fn number(&self) -> u64 {
        self.next.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// A stream the host is to write.
    pub fn new_stream(&self) -> u64 {
        let id = self.number();
        let (tx, rx) = mpsc::unbounded_channel();
        lock(&self.streams).insert(id, (Some(tx), Some(rx)));
        id
    }

    pub fn new_future(&self) -> u64 {
        let id = self.number();
        let (tx, rx) = oneshot::channel();
        lock(&self.futures).insert(id, (Some(tx), Some(rx)));
        id
    }

    pub fn produced(&self, id: u64) -> Option<mpsc::UnboundedReceiver<Vec<u8>>> {
        lock(&self.streams).get_mut(&id)?.1.take()
    }

    pub fn future(&self, id: u64) -> Option<FutureResult> {
        lock(&self.futures).get_mut(&id)?.1.take()
    }

    /// A stream the guest writes: its id, and where the acks of its chunks come.
    pub fn consumed(&self) -> (u64, mpsc::UnboundedReceiver<bool>) {
        let id = self.number();
        let (tx, rx) = mpsc::unbounded_channel();
        lock(&self.acks).insert(id, tx);
        (id, rx)
    }
}

pub struct Obj {
    pub ty: u32,
    /// The host's number for it; 0: none.
    pub rep: u64,
    /// What its getters answer.
    pub data: Option<Arc<Map<String, Value>>>,
}

#[derive(Default)]
struct GroupState {
    current: Option<TaskGroupId>,
    calls: HashMap<TaskGroupId, u64>,
}

/// Which call of the host's each task group came of (wasm-host/src/groups.rs).
#[derive(Clone, Default)]
struct Groups(Arc<Mutex<GroupState>>);

impl Groups {
    fn current_call(&self) -> Option<u64> {
        let s = lock(&self.0);
        s.calls.get(&s.current?).copied()
    }
}

impl TaskGroupHook for Groups {
    fn handle_start(&mut self, id: TaskGroupId) -> Result<()> {
        lock(&self.0).calls.remove(&id);
        Ok(())
    }
    fn handle_enter(&mut self, id: TaskGroupId) -> Result<()> {
        lock(&self.0).current = Some(id);
        Ok(())
    }
    fn handle_exit(&mut self, id: TaskGroupId) -> Result<()> {
        let mut s = lock(&self.0);
        if s.current == Some(id) {
            s.current = None;
        }
        Ok(())
    }
    fn handle_finish(&mut self, id: TaskGroupId) -> Result<()> {
        let mut s = lock(&self.0);
        s.calls.remove(&id);
        if s.current == Some(id) {
            s.current = None;
        }
        Ok(())
    }
}

/// The store's data.
pub struct State {
    pub inst: u64,
    pub host: Arc<Shared>,
    wasi: WasiCtx,
    table: ResourceTable,
    limits: Limits,
    /// What one call may copy from the guest, in bytes (value::copied).
    copy_limit: usize,
    /// The host resources the guest holds, by the shim's rep.
    pub objects: HashMap<u32, Obj>,
    next_object: u32,
    /// The guest's resources the host holds (gsw_drop).
    pub guest: HashMap<u64, ResourceAny>,
    pub next_guest: u64,
    /// The names of the host resource types ("interface#name"), by number.
    pub types: Vec<String>,
    groups: Groups,
}

impl State {
    pub fn add_object(&mut self, o: Obj) -> u32 {
        loop {
            self.next_object = self.next_object.wrapping_add(1).max(1);
            if !self.objects.contains_key(&self.next_object) {
                self.objects.insert(self.next_object, o);
                return self.next_object;
            }
        }
    }
}

impl WasiView for State {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

/// Without the version: "gasho:plugin/host@2.2.0" is "gasho:plugin/host".
pub fn unversioned(name: &str) -> &str {
    name.split_once('@').map_or(name, |(n, _)| n)
}

/// An import as it is asked.
struct Import {
    iface: String,
    func: String,
}

enum Asked {
    Answered(Value),
    Wait(u64, oneshot::Receiver<Reply>),
}

/// The request for a call of an import: answered at once from a resource's data, or sent to the host.
fn ask(
    mut store: StoreContextMut<'_, State>,
    import: &Import,
    ty: &ComponentFunc,
    params: &[Val],
    is_async: bool,
) -> Result<Asked> {
    if copied(params) > store.data().copy_limit {
        return Err(Trap::HostcallFuelExhausted.into());
    }
    let types: Vec<_> = ty.params().map(|(_, t)| t).collect();
    let mut args = Vec::with_capacity(params.len());
    // A method with no argument but self: a getter, answered from the resource's data when it has it. The handle can be
    // taken only once, so what was taken here is what the request has.
    if params.len() == 1
        && let (Some(method), Val::Resource(r)) = (import.func.strip_prefix("[method]"), &params[0])
        && let Some((_, name)) = method.split_once('.')
    {
        let rep = r.try_into_resource_dynamic(&mut store)?.rep();
        let object = store
            .data()
            .objects
            .get(&rep)
            .ok_or_else(|| format_err!("unknown resource"))?;
        if let Some(v) = object.data.as_ref().and_then(|d| d.get(name)) {
            return Ok(Asked::Answered(v.clone()));
        }
        args.push(json!({"rep": object.rep}));
    } else {
        for (t, v) in types.iter().zip(params) {
            args.push(to_json(&mut store, t, v)?);
        }
    }
    let state = store.data();
    let host = state.host.clone();
    let call = state.groups.current_call();
    let req = host.number();
    let (tx, rx) = oneshot::channel();
    {
        let mut replies = lock(&host.replies);
        if replies.closed {
            bail!("the instance is closed");
        }
        replies.waiting.insert(req, tx);
    }
    host.events.push(json!({
        "ev": "request", "inst": host.inst, "req": req, "call": call, "iface": import.iface, "func": import.func,
        "async": is_async, "args": args,
    }));
    Ok(Asked::Wait(req, rx))
}

fn answer(mut store: StoreContextMut<'_, State>, ty: &ComponentFunc, value: Value, results: &mut [Val]) -> Result<()> {
    if let Some(t) = ty.results().next() {
        let mut borrowed = Vec::new();
        results[0] = from_json(&mut store, &t, &value, &mut borrowed)?;
    }
    Ok(())
}

/// The host's answer when it comes within a moment.
fn soon<T>(rx: &mut oneshot::Receiver<T>) -> Option<T> {
    let until = std::time::Instant::now() + std::time::Duration::from_millis(200);
    loop {
        match rx.try_recv() {
            Ok(v) => return Some(v),
            Err(oneshot::error::TryRecvError::Empty) if std::time::Instant::now() < until => {
                std::thread::sleep(std::time::Duration::from_micros(50));
            }
            Err(_) => return None,
        }
    }
}

/// Tells the host of a request the guest gave up.
struct Cancel {
    host: Arc<Shared>,
    req: u64,
    done: bool,
}

impl Drop for Cancel {
    fn drop(&mut self) {
        if !self.done && lock(&self.host.replies).waiting.remove(&self.req).is_some() {
            self.host
                .events
                .push(json!({"ev": "cancel", "inst": self.host.inst, "req": self.req}));
        }
    }
}

type ConcurrentFuture<'a> = Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>>;

fn linker(
    engine: &Engine,
    component: &Component,
    allow: Option<&HashSet<String>>,
    types: &mut Vec<String>,
) -> Result<Linker<State>> {
    let mut linker: Linker<State> = Linker::new(engine);
    wasmtime_wasi::p3::add_to_linker(&mut linker)?;
    // The resources first seen, to give an alias (`use`) the same type.
    let mut seen: Vec<(ResourceType, u32)> = Vec::new();
    for (iface, item) in component.component_type().imports(engine) {
        let ComponentItem::ComponentInstance(i) = item.ty else {
            continue;
        };
        if iface.starts_with("wasi:") {
            continue;
        }
        let mut into = linker.instance(iface)?;
        let short = unversioned(iface);
        for (name, item) in i.exports(engine) {
            match item.ty {
                ComponentItem::Resource(rt) => {
                    let id = match seen.iter().find(|(t, _)| *t == rt) {
                        Some((_, id)) => *id,
                        None => {
                            let id = types.len() as u32;
                            types.push(format!("{short}#{name}"));
                            seen.push((rt, id));
                            id
                        }
                    };
                    into.resource(name, ResourceType::host_dynamic(id), |mut store, rep| {
                        let state = store.data_mut();
                        if let Some(o) = state.objects.remove(&rep)
                            && o.rep != 0
                        {
                            state.host.events.push(json!({
                                "ev": "drop", "inst": state.inst, "type": state.types[o.ty as usize], "rep": o.rep,
                            }));
                        }
                        Ok(())
                    })?;
                }
                ComponentItem::ComponentFunc(f) => {
                    if allow.is_some_and(|a| !a.contains(&format!("{short}#{name}"))) {
                        continue;
                    }
                    let import = Arc::new(Import {
                        iface: short.to_string(),
                        func: name.to_string(),
                    });
                    if f.async_() {
                        into.func_new_concurrent(
                            name,
                            move |a: &Accessor<State>, ty, params, results| -> ConcurrentFuture<'_> {
                                let import = import.clone();
                                Box::pin(async move {
                                    let asked = a.with(|mut s| ask(s.as_context_mut(), &import, &ty, params, true))?;
                                    let value = match asked {
                                        Asked::Answered(v) => v,
                                        Asked::Wait(req, mut rx) => {
                                            let mut cancel = Cancel {
                                                host: a.with(|mut s| s.data_mut().host.clone()),
                                                req,
                                                done: false,
                                            };
                                            // github.write is refused outside of the person's operations, also to an
                                            // export that is not async and cannot wait: such a guest polls once, so
                                            // the host's answer is waited for here, a moment, before it is pending.
                                            let at_once = (import.iface.rsplit('/').next() == Some("github") && import.func.starts_with("write"))
                                                .then(|| tokio::task::block_in_place(|| soon(&mut rx)))
                                                .flatten();
                                            let reply = match at_once {
                                                Some(reply) => Ok(reply),
                                                None => rx.await,
                                            };
                                            cancel.done = true;
                                            reply
                                                .map_err(|_| format_err!("the instance is closed"))?
                                                .map_err(|e| format_err!("{e}"))?
                                        }
                                    };
                                    a.with(|mut s| answer(s.as_context_mut(), &ty, value, results))
                                })
                            },
                        )?;
                    } else {
                        into.func_new(name, move |mut store, ty, params, results| {
                            let value = match ask(store.as_context_mut(), &import, &ty, params, false)? {
                                Asked::Answered(v) => v,
                                // The guest does not go on until the host answers: so the thread waits.
                                Asked::Wait(_, rx) => tokio::task::block_in_place(|| rx.blocking_recv())
                                    .map_err(|_| format_err!("the instance is closed"))?
                                    .map_err(|e| format_err!("{e}"))?,
                            };
                            answer(store.as_context_mut(), &ty, value, results)
                        })?;
                    }
                }
                _ => {}
            }
        }
    }
    Ok(linker)
}

/// What the host needs to tell why (wasm-host/src/errors.rs).
fn why(e: &wasmtime::Error, exceeded: &AtomicBool, watch: &Watch) -> Value {
    json!({
        "exceeded": exceeded.load(Ordering::Relaxed),
        "cut": watch.cut(),
        "copied": e.downcast_ref::<Trap>() == Some(&Trap::HostcallFuelExhausted),
        "guest": e.is::<Trap>() || e.is::<WasmBacktrace>(),
        "rootCause": e.root_cause().to_string(),
        "message": format!("{e:#}"),
    })
}

pub struct Config {
    pub settings: Settings,
    pub wasi: Value,
    pub imports: Option<HashSet<String>>,
}

struct Serve {
    host: Arc<Shared>,
    instance: wasmtime::component::Instance,
    watch: Watch,
    groups: Groups,
    /// The exports' full names by their unversioned ones.
    exports: HashMap<String, String>,
}

impl Serve {
    fn done(&self, call: u64, outcome: std::result::Result<Value, Value>) {
        if !lock(&self.host.in_flight).remove(&call) {
            return;
        }
        let mut e = json!({"ev": "done", "inst": self.host.inst, "call": call});
        match outcome {
            Ok(v) => e["ok"] = v,
            Err(v) => e["error"] = v,
        }
        self.host.events.push(e);
    }

    /// Err: the guest trapped, and the store is no more to be used.
    async fn call(
        &self,
        a: &Accessor<State>,
        call: u64,
        iface: String,
        func: String,
        args: Vec<Value>,
        limit: Duration,
    ) -> Result<()> {
        let mut borrowed = Vec::new();
        let prepared = a.with(|mut s| -> Result<_> {
            let mut store = s.as_context_mut();
            // "" for a function the component exports at its top level.
            let i = match iface.as_str() {
                "" => None,
                _ => {
                    let full = self
                        .exports
                        .get(unversioned(&iface))
                        .map_or(iface.as_str(), String::as_str);
                    let i = self.instance.get_export_index(&mut store, None, full);
                    Some(i.ok_or_else(|| format_err!("no export {iface}"))?)
                }
            };
            let f = self
                .instance
                .get_export_index(&mut store, i.as_ref(), &func)
                .and_then(|i| self.instance.get_func(&mut store, i))
                .ok_or_else(|| format_err!("no export {iface} {func}"))?;
            let ty = f.ty(&store);
            if args.len() != ty.params().len() {
                bail!("{func} takes {} arguments", ty.params().len());
            }
            let mut params = Vec::new();
            for ((_, t), v) in ty.params().zip(&args) {
                params.push(from_json(&mut store, &t, v, &mut borrowed)?);
            }
            Ok((f, ty, params))
        });
        let (f, ty, params) = match prepared {
            Ok(p) => p,
            Err(e) => {
                self.done(call, Err(json!({"message": format!("{e:#}"), "args": true})));
                return Ok(());
            }
        };
        let mut results = vec![Val::Bool(false); ty.results().len()];
        self.watch.begin(call, limit);
        let started = a.with(|s| f.start_call_concurrent(s, &params, &mut results))?;
        lock(&self.groups.0).calls.insert(started.group(), call);
        let r = f.finish_call_concurrent(a, started).await;
        self.watch.end(call);
        r?;
        if a.with(|mut s| copied(&results) > s.as_context_mut().data().copy_limit) {
            return Err(Trap::HostcallFuelExhausted.into());
        }
        let value = a.with(|mut s| -> Result<Value> {
            let mut store = s.as_context_mut();
            for rep in borrowed {
                store.data_mut().objects.remove(&rep);
            }
            match ty.results().next() {
                Some(t) => to_json(&mut store, &t, &results[0]),
                None => Ok(Value::Null),
            }
        });
        match value {
            Ok(v) => self.done(call, Ok(v)),
            Err(e) => self.done(call, Err(json!({"message": format!("{e:#}"), "args": true}))),
        }
        Ok(())
    }

    async fn drop_resource(&self, a: &Accessor<State>, call: u64, handle: u64) -> Result<()> {
        match a.with(|mut s| s.data_mut().guest.remove(&handle)) {
            Some(r) => {
                r.resource_drop_concurrent(a).await?;
                self.done(call, Ok(Value::Null));
            }
            None => self.done(call, Err(json!({"message": "unknown resource", "args": true}))),
        }
        Ok(())
    }
}

pub async fn run(
    engine: Engine,
    component: Component,
    config: Config,
    host: Arc<Shared>,
    mut rx: mpsc::UnboundedReceiver<Cmd>,
) {
    let inst = host.inst;
    let events = host.events.clone();
    let watch = Watch::default();
    let limits = Limits::new(config.settings);
    let exceeded = limits.exceeded.clone();
    let built = async {
        let wasi = crate::wasi::build(&config.wasi, events.clone(), inst)?;
        let mut types = Vec::new();
        let linker = linker(&engine, &component, config.imports.as_ref(), &mut types)?;
        let groups = Groups::default();
        let mut store = Store::new(
            &engine,
            State {
                inst,
                host: host.clone(),
                wasi,
                table: ResourceTable::new(),
                limits,
                copy_limit: config.settings.hostcall_fuel,
                objects: HashMap::new(),
                next_object: 0,
                guest: HashMap::new(),
                next_guest: 0,
                types,
                groups: groups.clone(),
            },
        );
        watch.install(&mut store, config.settings, |s: &mut State| &mut s.limits);
        store.task_group_hook(groups.clone());
        let pre = linker.instantiate_pre(&component)?;
        let instance = pre.instantiate_async(&mut store).await?;
        let exports = component
            .component_type()
            .exports(&engine)
            .map(|(name, _)| (unversioned(name).to_string(), name.to_string()))
            .collect();
        wasmtime::error::Ok((
            store,
            Serve {
                host: host.clone(),
                instance,
                watch: watch.clone(),
                groups,
                exports,
            },
        ))
    };
    let (mut store, serve) = match built.await {
        Ok(x) => {
            events.push(json!({"ev": "instantiated", "inst": inst, "ok": true}));
            x
        }
        Err(e) => {
            events.push(json!({"ev": "instantiated", "inst": inst, "error": why(&e, &exceeded, &watch)}));
            return;
        }
    };
    let serve_ref = &serve;
    let rx_ref = &mut rx;
    let r = store
        .run_concurrent(async move |a: &Accessor<State>| -> Result<()> {
            use std::task::Poll;
            let mut calls: Vec<ConcurrentFuture<'_>> = Vec::new();
            loop {
                // The calls and the commands, in one poll.
                let cmd = std::future::poll_fn(|cx| {
                    let mut i = 0;
                    while i < calls.len() {
                        match calls[i].as_mut().poll(cx) {
                            Poll::Ready(Ok(())) => {
                                drop(calls.swap_remove(i));
                            }
                            Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                            Poll::Pending => i += 1,
                        }
                    }
                    rx_ref.poll_recv(cx).map(Ok)
                })
                .await?;
                match cmd {
                    None | Some(Cmd::Close) => return Ok(()),
                    Some(Cmd::Call {
                        call,
                        iface,
                        func,
                        args,
                        limit,
                    }) => calls.push(Box::pin(serve_ref.call(a, call, iface, func, args, limit))),
                    Some(Cmd::Drop { call, handle }) => calls.push(Box::pin(serve_ref.drop_resource(a, call, handle))),
                }
            }
        })
        .await;
    let closed = lock(&host.replies).closed;
    let failure = match r {
        Ok(Ok(())) => None,
        Ok(Err(e)) | Err(e) => (!closed).then(|| why(&e, &exceeded, &watch)),
    };
    drop(store);
    finish(&host, failure);
}

/// The instance is over: the calls not answered are, and "ended" says why (null: closed by the host).
pub fn finish(host: &Shared, failure: Option<Value>) {
    {
        let mut replies = lock(&host.replies);
        replies.closed = true;
        replies.waiting.clear();
    }
    let calls: Vec<u64> = lock(&host.in_flight).drain().collect();
    for call in calls {
        let error = failure
            .clone()
            .unwrap_or_else(|| json!({"message": "the instance is closed", "closed": true}));
        host.events
            .push(json!({"ev": "done", "inst": host.inst, "call": call, "error": error}));
    }
    host.events
        .push(json!({"ev": "ended", "inst": host.inst, "error": failure}));
}

/// A call is taken: it is answered even if the instance ends before it starts.
pub fn taken(host: &Shared, call: u64) {
    lock(&host.in_flight).insert(call);
}
