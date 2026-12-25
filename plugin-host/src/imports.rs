// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What a hub part imports from gasho-plugin-host (world gasho:plugin/hub-plugin): its own state (hub-host), the
// working servers with their sessions and worktrees as gasho-hub told them, and their daemon parts (daemons: a call goes
// to gasho-hub, which picks where it goes), the values the Gasho server keeps for it (shared), and the apps' redraws
// (ui-host). No commands and no gh: the world has neither.
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use gasho_protocol::PluginHostToHub;
use gasho_wasm_host::bindings::hub::import::{daemons, hub_host};
use gasho_wasm_host::bindings::import::{shared, types, ui_host};
use gasho_wasm_host::core::{Core, Session, WorkingServer, Worktree};
use gasho_wasm_host::redraws::{Redraw, Redraws};
use gasho_wasm_host::wasmtime::component::{Accessor, HasData, Linker, Resource};
use gasho_wasm_host::wasmtime::{self, Result};
use gasho_wasm_host::wasmtime_wasi::{WasiCtxView, WasiView};
use serde_json::{Map, Value};
use types::{LogLevel, PluginError};

use crate::parts::{HubParts, Views};
use crate::world::World;

const BAD_JSON: &str = "値が JSON ではありません。";
/// What a part may give an import in one call (its arguments together), in bytes, as given and as sent to gasho-hub
/// (JSON): as much as gasho-daemon takes from the daemon parts. A shared value has less.
const GIVEN_LIMIT: usize = 4 << 20;
const GIVEN_TOO_MUCH: &str = "渡す値が大きすぎます（1 回の呼び出しで 4MB まで）。";
/// A shared value, as JSON, in bytes: the Gasho server's limit (maxSharedBytes), and its words.
const SHARED_LIMIT: usize = 64 << 10;
const SHARED_TOO_LARGE: &str = "値が大きすぎます（64KB まで）。";
const SHARED_WAIT: Duration = Duration::from_secs(10);
/// How long a call of a daemon part (daemons.call) is waited for: longer than the longest method (120 s).
const DAEMONS_WAIT: Duration = Duration::from_secs(130);
pub const NO_ANSWER: &str = "Gasho サーバーから答えがありません。";

/// What a part's imports work with, the same for all its calls.
pub struct PartCtx {
    pub id: String,
    /// gasho-plugin.json `version` (it may change with the same component).
    pub version: Mutex<String>,
    pub settings: Mutex<Map<String, Value>>,
    pub shared: Mutex<Map<String, Value>>,
    /// The views it has now.
    pub views: Arc<Views>,
    pub redraws: Arc<Redraws>,
    pub data_dir: PathBuf,
    pub world: Arc<Mutex<World>>,
    pub send: Arc<dyn Fn(PluginHostToHub) + Send + Sync>,
    pub parts: Weak<HubParts>,
}

/// The store's data.
pub struct PartState {
    pub core: Core,
    pub ctx: Arc<PartCtx>,
}

impl WasiView for PartState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        self.core.wasi_view()
    }
}

/// What the interfaces here are given: the store's PartState.
pub struct PartData;

impl HasData for PartData {
    type Data<'a> = &'a mut PartState;
}

pub fn linker(engine: &wasmtime::Engine) -> Result<Linker<PartState>> {
    let mut l = Linker::new(engine);
    gasho_wasm_host::core::add_to_linker(&mut l, |s: &mut PartState| &mut s.core)?;
    fn get(s: &mut PartState) -> &mut PartState {
        s
    }
    hub_host::add_to_linker::<PartState, PartData>(&mut l, get)?;
    daemons::add_to_linker::<PartState, PartData>(&mut l, get)?;
    shared::add_to_linker::<PartState, PartData>(&mut l, get)?;
    ui_host::add_to_linker::<PartState, PartData>(&mut l, get)?;
    Ok(l)
}

fn ctx_of<T>(accessor: &Accessor<T, PartData>) -> Arc<PartCtx> {
    accessor.with(|mut a| a.get().ctx.clone())
}

/// Whether an import was given more than GIVEN_LIMIT.
fn too_much(given: &[&str]) -> bool {
    given.iter().map(|v| v.len()).sum::<usize>() > GIVEN_LIMIT
}

/// How large it is as JSON, in bytes: once read, a value may be written longer than it was given (1e15).
fn json_len(v: &impl serde::Serialize) -> usize {
    serde_json::to_string(v).map_or(usize::MAX, |s| s.len())
}

/// The redraws the plugin `plugin` asks for, told to gasho-hub.
pub fn redraws(plugin: String, send: Arc<dyn Fn(PluginHostToHub) + Send + Sync>) -> Arc<Redraws> {
    Redraws::new(move |r| {
        let plugin = plugin.clone();
        send(match r {
            Redraw::Contributions => PluginHostToHub::PluginViewRefresh { plugin },
            Redraw::View(instance) => PluginHostToHub::PluginViewInvalidate { instance, plugin },
        });
    })
}

// ---- hub-host ----

impl hub_host::Host for PartState {
    fn id(&mut self) -> Result<String> {
        Ok(self.ctx.id.clone())
    }
    fn version(&mut self) -> Result<String> {
        Ok(self.ctx.version.lock().unwrap().clone())
    }
    fn api(&mut self) -> Result<String> {
        Ok(gasho_wasm_host::API.into())
    }
    fn settings(&mut self) -> Result<String> {
        Ok(Value::Object(self.ctx.settings.lock().unwrap().clone()).to_string())
    }
    fn data_dir(&mut self) -> Result<String> {
        Ok(self.ctx.data_dir.to_string_lossy().into_owned())
    }
    fn log(&mut self, level: LogLevel, message: String) -> Result<()> {
        let level = match level {
            LogLevel::Debug => "debug",
            LogLevel::Info => "info",
            LogLevel::Warn => "warn",
            LogLevel::Error => "error",
        };
        let message: String = message.chars().take(4000).collect();
        for line in message.lines() {
            crate::log!("plugin {} ({level}): {line}", self.ctx.id);
        }
        Ok(())
    }
}

// ---- daemons ----

impl daemons::Host for PartState {
    fn all(&mut self) -> Result<Vec<Resource<WorkingServer>>> {
        let all = self.ctx.world.lock().unwrap().machines(&self.ctx.id);
        all.into_iter().map(|m| Ok(self.core.table.push(m)?)).collect()
    }

    fn sessions(&mut self) -> Result<Vec<Resource<Session>>> {
        let all = self.ctx.world.lock().unwrap().sessions.clone();
        all.into_iter().map(|s| Ok(self.core.table.push(s)?)).collect()
    }

    fn worktrees(&mut self) -> Result<Vec<Resource<Worktree>>> {
        let all = self.ctx.world.lock().unwrap().worktrees.clone();
        all.into_iter().map(|w| Ok(self.core.table.push(w)?)).collect()
    }
}

impl daemons::HostWorkingServer for PartState {
    fn machine(&mut self, w: Resource<WorkingServer>) -> Result<types::MachineInfo> {
        let w = self.core.table.get(&w)?;
        Ok(types::MachineInfo {
            id: w.id.clone(),
            name: w.name.clone(),
        })
    }
    fn online(&mut self, w: Resource<WorkingServer>) -> Result<bool> {
        Ok(self.core.table.get(&w)?.online)
    }
    fn plugin_version(&mut self, w: Resource<WorkingServer>) -> Result<Option<String>> {
        Ok(self.core.table.get(&w)?.plugin_version.clone())
    }
    fn drop(&mut self, w: Resource<WorkingServer>) -> Result<()> {
        self.core.table.delete(w)?;
        Ok(())
    }
}

impl<T: Send + 'static> daemons::HostWithStore<T> for PartData {
    fn call(
        accessor: &Accessor<T, Self>,
        machine: String,
        method: String,
        params: String,
    ) -> impl Future<Output = Result<Result<String, PluginError>>> + Send {
        let ctx = ctx_of(accessor);
        async move {
            if too_much(&[&machine, &method, &params]) {
                return Ok(Err(PluginError::User(GIVEN_TOO_MUCH.into())));
            }
            let params = match serde_json::from_str::<Value>(&params) {
                Ok(v) => v,
                Err(_) => return Ok(Err(PluginError::User(BAD_JSON.into()))),
            };
            if json_len(&(&machine, &method, &params)) > GIVEN_LIMIT {
                return Ok(Err(PluginError::User(GIVEN_TOO_MUCH.into())));
            }
            let Some(parts) = ctx.parts.upgrade() else {
                return Ok(Err(PluginError::User(NO_ANSWER.into())));
            };
            let (request_id, answer) = parts.ask_daemons();
            (ctx.send)(PluginHostToHub::DaemonsCall {
                machine,
                method,
                params: Some(params),
                plugin: ctx.id.clone(),
                request_id: request_id.clone(),
            });
            Ok(match tokio::time::timeout(DAEMONS_WAIT, answer).await {
                Ok(Ok(Ok(v))) => Ok(v.unwrap_or(Value::Null).to_string()),
                Ok(Ok(Err(e))) => Err(PluginError::User(e)),
                _ => {
                    parts.forget_daemons(&request_id);
                    Err(PluginError::User(NO_ANSWER.into()))
                }
            })
        }
    }
}

// ---- shared ----

impl shared::Host for PartState {}

impl<T: Send + 'static> shared::HostWithStore<T> for PartData {
    fn get(
        accessor: &Accessor<T, Self>,
        key: String,
    ) -> impl Future<Output = Result<Result<Option<String>, PluginError>>> + Send {
        let ctx = ctx_of(accessor);
        async move { Ok(Ok(ctx.shared.lock().unwrap().get(&key).map(Value::to_string))) }
    }

    fn set(
        accessor: &Accessor<T, Self>,
        key: String,
        value: String,
    ) -> impl Future<Output = Result<Result<(), PluginError>>> + Send {
        let ctx = ctx_of(accessor);
        async move {
            if too_much(&[&key, &value]) {
                return Ok(Err(PluginError::User(GIVEN_TOO_MUCH.into())));
            }
            let Ok(value) = serde_json::from_str::<Value>(&value) else {
                return Ok(Err(PluginError::User(BAD_JSON.into())));
            };
            if json_len(&value) > SHARED_LIMIT {
                return Ok(Err(PluginError::User(SHARED_TOO_LARGE.into())));
            }
            if json_len(&key) > GIVEN_LIMIT {
                return Ok(Err(PluginError::User(GIVEN_TOO_MUCH.into())));
            }
            let Some(parts) = ctx.parts.upgrade() else {
                return Ok(Err(PluginError::User(NO_ANSWER.into())));
            };
            let (request_id, answer) = parts.ask_shared();
            (ctx.send)(PluginHostToHub::PluginSharedSet {
                key: key.clone(),
                plugin: ctx.id.clone(),
                request_id: request_id.clone(),
                value: value.clone(),
            });
            Ok(match tokio::time::timeout(SHARED_WAIT, answer).await {
                Ok(Ok(None)) => {
                    ctx.shared.lock().unwrap().insert(key, value);
                    Ok(())
                }
                Ok(Ok(Some(e))) => Err(PluginError::User(e)),
                _ => {
                    parts.forget_shared(&request_id);
                    Err(PluginError::User(NO_ANSWER.into()))
                }
            })
        }
    }
}

// ---- ui-host ----

impl ui_host::Host for PartState {
    fn invalidate(&mut self, instance: String) -> Result<()> {
        // Only a view it has: a name of its own making is of no page.
        if self.ctx.views.lock().unwrap().contains_key(&instance) {
            self.ctx.redraws.view(instance);
        }
        Ok(())
    }

    fn refresh(&mut self) -> Result<()> {
        self.ctx.redraws.contributions();
        Ok(())
    }
}
