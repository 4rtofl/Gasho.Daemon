// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// A question put to a copy of a session (sessions.ask-copy, with the permission "session.ask"). The copy is
// gasho-daemon's (PartHost::ask_copy); here is the handle on it (sessions.asked): dropped, by the part or with it, the
// copy is stopped.
use gasho_wasm_host::bindings::import::sessions;
use gasho_wasm_host::bindings::import::types::PluginError;
use gasho_wasm_host::core::{AskOptions, Asked};
use gasho_wasm_host::wasmtime::Result as Trap;
use gasho_wasm_host::wasmtime::component::{Accessor, Resource};
use tokio::sync::watch;

use super::imports::{PartCtx, PartData, PartState, SESSION_ASK};

const NO_ANSWER: &str = "the copy of the session ended without an answer";

/// Whether a copy of the session can be asked, or why not, for the person.
pub fn can_ask(ctx: &PartCtx, id: &str) -> Result<(), String> {
    match ctx.permitted(SESSION_ASK) {
        Err(PluginError::User(e) | PluginError::Internal(e)) => Err(e),
        Ok(()) => ctx.host.can_ask_copy(id),
    }
}

/// Starts asking; what it answers comes to the handle.
pub fn ask(ctx: &PartCtx, id: &str, prompt: String, options: AskOptions) -> Result<Asked, PluginError> {
    can_ask(ctx, id).map_err(PluginError::User)?;
    let (stop, stopped) = watch::channel(false);
    let (tx, answer) = watch::channel(None);
    let ask = ctx.host.ask_copy(id, prompt, options, stopped);
    // To its end also when the handle is gone: the copy is stopped, and what it left removed.
    tokio::spawn(async move {
        let _ = tx.send(Some(ask.await));
    });
    Ok(Asked { stop, answer })
}

impl sessions::HostAskOptions for PartState {
    fn new(&mut self) -> Trap<Resource<AskOptions>> {
        Ok(self.core.table.push(AskOptions::default())?)
    }
    fn set_model(&mut self, o: Resource<AskOptions>, model: String) -> Trap<()> {
        self.core.table.get_mut(&o)?.model = Some(model);
        Ok(())
    }
    fn set_effort(&mut self, o: Resource<AskOptions>, effort: String) -> Trap<()> {
        self.core.table.get_mut(&o)?.effort = Some(effort);
        Ok(())
    }
    fn set_timeout_ms(&mut self, o: Resource<AskOptions>, ms: u32) -> Trap<()> {
        self.core.table.get_mut(&o)?.timeout_ms = Some(ms);
        Ok(())
    }
    fn drop(&mut self, o: Resource<AskOptions>) -> Trap<()> {
        self.core.table.delete(o)?;
        Ok(())
    }
}

impl sessions::HostAsked for PartState {
    fn drop(&mut self, a: Resource<Asked>) -> Trap<()> {
        // Its `stop` goes with it.
        self.core.table.delete(a)?;
        Ok(())
    }
}

impl<T: Send + 'static> sessions::HostAskedWithStore<T> for PartData {
    fn answer(
        accessor: &Accessor<T, Self>,
        a: Resource<Asked>,
    ) -> impl Future<Output = Trap<Result<String, PluginError>>> + Send {
        let answer = accessor.with(|mut s| s.get().core.table.get(&a).map(|a| a.answer.clone()));
        async move {
            let mut answer = answer?;
            Ok(match answer.wait_for(Option::is_some).await {
                Ok(v) => v
                    .clone()
                    .unwrap_or_else(|| Err(PluginError::Internal(NO_ANSWER.into()))),
                Err(_) => Err(PluginError::Internal(NO_ANSWER.into())),
            })
        }
    }
}
