// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What every host of Gasho's plugins of plugin API 2 shares (4rtofl/Gasho.Epic#1174): the plugins' parts are
//! WebAssembly components of the WIT package gasho:plugin@2 (a copy of Gasho.Plugins' `wit/` is in `wit/`), run with
//! wasmtime and WASI 0.3. gasho-daemon runs the daemon parts with it; gasho-plugin-host (the hub parts) and Gasho.GPUI
//! (the app parts) are to use it as a git dependency. Nothing here knows gasho-daemon.
//!
//! - `engine`: wasmtime's engine, and the thread that advances its epochs.
//! - `cache`: the components given, checked against their SHA-256, and their compiled code.
//! - `turns`: the components are compiled one at a time, the smallest first.
//! - `sandbox`: WASI's fence: the part's folder only, no environment, no network, stdout and stderr to the log.
//! - `watch`: the limits: memory, how much a part gives the host in one call, and how long its code may run at a time.
//! - `core`: what every store holds, and the resources that are only data (types, ui-types).
//! - `redraws`: what a part asks to be drawn again (ui-host), told together.
//! - `tree`, `tree_2`: the checks of a view's tree and its JSON, of each revision of the parts.
//! - `views`: a part's views and contributions, of either revision.
//! - `asked`: which views the screens asked for and have not closed, in the order the messages came.
//! - `screens`: what a part asks of a screen, and how much it may.
//! - `streams`: the streams of the commands a part talks with.
//! - `errors`: why a part stopped, for the person and for the log, and how much of it the hosts keep.
//! - `groups`: which call an import comes from (whether it may write).
//! - `bindings`: world gasho:plugin/daemon-plugin, gasho:plugin/hub-plugin (`bindings::hub`), and the views of the parts
//!   built for plugin API 2.0 and 2.1 (`bindings::ui_1`).
pub mod asked;
pub mod bindings;
pub mod cache;
pub mod core;
pub mod engine;
pub mod errors;
pub mod groups;
pub mod redraws;
pub mod sandbox;
pub mod screens;
pub mod streams;
pub mod tree;
pub mod tree_2;
pub mod turns;
pub mod views;
pub mod watch;

// The hosts use these through this crate, at its versions.
pub use {wasmtime, wasmtime_wasi};

/// The plugin API 2 a host serves: plugins built for this one or an older 2.x.
pub const API: &str = "2.3";

/// The version of the WIT package gasho:plugin in `wit/`, which names the interfaces a part exports. Not API's: 2.3 added
/// only what a plugin's `contributes` may say (4rtofl/Gasho.Epic#1995), and its components are built with 2.2's WIT.
pub const WIT: &str = "2.2.0";

/// "2.N" as numbers.
fn parse(v: &str) -> Option<(u32, u32)> {
    let (major, minor) = v.split_once('.')?;
    Some((major.parse().ok()?, minor.parse().ok()?))
}

/// Whether a plugin built for `api` knows what the plugin API `since` ("2.N") added.
pub fn since(api: &str, since: &str) -> bool {
    match (parse(api), parse(since)) {
        (Some(a), Some(s)) => a >= s,
        _ => false,
    }
}

/// Whether a plugin built for `api` (gasho-plugin.json wasm.api, "2.N") runs on a host of API.
pub fn serves(api: &str) -> bool {
    match (parse(api), parse(API)) {
        (Some((m, n)), Some((hm, hn))) => m == hm && n <= hn,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_apis_served() {
        assert!(super::serves("2.0"));
        assert!(super::serves("2.1"));
        assert!(super::serves("2.2"));
        assert!(super::serves("2.3"));
        assert!(!super::serves("2.4"));
        assert!(!super::serves("1.31"));
        assert!(!super::serves("2"));
        assert!(!super::serves("x"));
    }

    // The plugin API goes up without the WIT when it adds nothing for a component (2.3: `contributes` only).
    #[test]
    fn the_wit_is_of_its_own_version() {
        let package = format!("package gasho:plugin@{};", super::WIT);
        assert!(include_str!("../wit/plugin.wit").contains(&package), "{package}");
    }

    #[test]
    fn what_a_plugin_knows() {
        assert!(super::since("2.1", "2.1"));
        assert!(super::since("2.10", "2.9"));
        assert!(!super::since("2.0", "2.1"));
        assert!(!super::since("x", "2.1"));
    }
}
