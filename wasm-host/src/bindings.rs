// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The bindings of world gasho:plugin/daemon-plugin (and, in `hub`, of gasho:plugin/hub-plugin), made from the copy of
// Gasho.Plugins' WIT in ../wit (README.md), and of the views of the parts built for plugin API 2.0 and 2.1 (`ui_1`).
// WASI's interfaces are wasmtime-wasi's (p3); the resources the host makes are the types of core.rs and of the host that
// runs the part (`Child`, for one). Every import may trap (an error of the host, which ends the part); the exports are
// called concurrently (inside Store::run_concurrent), as WASI 0.3's async needs.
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
        "gasho:plugin/ui-types.notice-options": crate::core::NoticeOptions,
        "gasho:plugin/sessions.input-options": crate::core::InputOptions,
        "gasho:plugin/sessions.launch-options": crate::core::LaunchOptions,
        "gasho:plugin/sessions.message": crate::core::Message,
        "gasho:plugin/sessions.ask-options": crate::core::AskOptions,
        "gasho:plugin/sessions.asked": crate::core::Asked,
        "gasho:plugin/github.attachment": crate::core::GithubImage,
        "gasho:plugin/process.child": crate::core::Child,
    },
    require_store_data_send: true,
});

pub use self::exports::gasho::plugin as export;
pub use self::gasho::plugin as import;

/// The bindings of world gasho:plugin/hub-plugin (gasho-plugin-host). The interfaces it shares with daemon-plugin are
/// those above (`with`), so that a tree, a session or a view's context is the same type in both, and core.rs serves
/// them alike; `hub-host` and `daemons` are its own, with a working server of core.rs.
pub mod hub {
    wasmtime::component::bindgen!({
        path: "wit",
        world: "gasho:plugin/hub-plugin",
        imports: { default: trappable },
        exports: { default: async | store },
        with: {
            "wasi": wasmtime_wasi::p3::bindings,
            "gasho:plugin/types": crate::bindings::gasho::plugin::types,
            "gasho:plugin/ui-types": crate::bindings::gasho::plugin::ui_types,
            "gasho:plugin/parts-2": crate::bindings::gasho::plugin::parts_2,
            "gasho:plugin/shared": crate::bindings::gasho::plugin::shared,
            "gasho:plugin/ui-host": crate::bindings::gasho::plugin::ui_host,
            "gasho:plugin/daemons.working-server": crate::core::WorkingServer,
            "gasho:plugin/daemons.agent": crate::core::Agent,
            "gasho:plugin/daemons.agent-model": crate::core::AgentModel,
            "gasho:plugin/daemons.call-options": crate::core::CallOptions,
        },
        require_store_data_send: true,
    });

    pub use self::exports::gasho::plugin as export;
    pub use self::gasho::plugin as import;
}

/// The interface `ui` with the parts of revision 1, which the parts built for plugin API 2.0 and 2.1 export in place of
/// `ui-2`: no world of 2.2 has it, so it is given one here. Its types but the parts' are those above.
pub mod ui_1 {
    wasmtime::component::bindgen!({
        path: "wit",
        inline: "
            package gasho:wasm-host;

            world ui-one {
                export gasho:plugin/ui@2.2.0;
            }
        ",
        world: "gasho:wasm-host/ui-one",
        imports: { default: trappable },
        exports: { default: async | store },
        with: {
            "gasho:plugin/types": crate::bindings::gasho::plugin::types,
            "gasho:plugin/ui-types": crate::bindings::gasho::plugin::ui_types,
        },
        require_store_data_send: true,
    });

    pub use self::exports::gasho::plugin as export;
    pub use self::gasho::plugin as import;
}
