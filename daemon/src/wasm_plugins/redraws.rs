// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The redraws a daemon part asks for (gasho_wasm_host::redraws), told to the Gasho server.
use std::sync::Arc;

use gasho_protocol::DaemonToHub;
#[cfg(all(test, unix))]
pub use gasho_wasm_host::redraws::GATHER;
use gasho_wasm_host::redraws::Redraw;
pub use gasho_wasm_host::redraws::Redraws;

/// Those of the plugin `plugin`.
pub fn of(plugin: String, send: Arc<dyn Fn(DaemonToHub) + Send + Sync>) -> Arc<Redraws> {
    Redraws::new(move |r| {
        let plugin = plugin.clone();
        send(match r {
            Redraw::Contributions => DaemonToHub::PluginViewRefresh { plugin },
            Redraw::View(instance) => DaemonToHub::PluginViewInvalidate { instance, plugin },
        });
    })
}
