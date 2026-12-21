// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The bindings of world gasho:plugin/daemon-plugin, made from the copy of Gasho.Plugins' WIT in ../wit (README.md).
// WASI's interfaces are wasmtime-wasi's (p3); the resources the host makes are the types of core.rs and of the host
// that runs the part (`Child`, for one). Every import may trap (an error of the host, which ends the part); the
// exports are called concurrently (inside Store::run_concurrent), as WASI 0.3's async needs.
wasmtime::component::bindgen!({
    path: "wit",
    world: "gasho:plugin/daemon-plugin",
    imports: {
        "gasho:plugin/process.[method]child.write-stdin": store | trappable,
        "gasho:plugin/process.[method]child.read-stdout": store | trappable,
        "gasho:plugin/process.[method]child.read-stderr": store | trappable,
        default: trappable,
    },
    exports: { default: async | store },
    with: {
        "wasi": wasmtime_wasi::p3::bindings,
        "gasho:plugin/types.session": crate::core::Session,
        "gasho:plugin/types.worktree": crate::core::Worktree,
        "gasho:plugin/types.call-context": crate::core::CallContext,
        "gasho:plugin/ui-types.app-info": crate::core::AppInfo,
        "gasho:plugin/ui-types.view-context": crate::core::ViewContext,
        "gasho:plugin/ui-types.screen": crate::core::Screen,
        "gasho:plugin/sessions.input-options": crate::core::InputOptions,
        "gasho:plugin/sessions.launch-options": crate::core::LaunchOptions,
        "gasho:plugin/process.child": crate::core::Child,
    },
    require_store_data_send: true,
});

pub use self::exports::gasho::plugin as export;
pub use self::gasho::plugin as import;
