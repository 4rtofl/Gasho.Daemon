// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The types of the messages between a screen's app and gasho-hub (`HubToClient`, `ClientToHub`), made by protogen from
//! protocol/schema/protocol.ts, as gasho-protocol's are (protocol/README.md). They read by the same rules, and one more:
//! a field that is not known is passed by, however deep, so that a gasho-hub or a gasho-daemon that says more does not
//! cost an app the whole message. The tree of a plugin's view (`PluginAnyTree`) is a `serde_json::Value`: read it as
//! `PluginTree` or `PluginTree2` by the message's `revision`.
//!
//! They are kept apart from gasho-protocol's, so that a type that only the screens have changes neither that crate nor
//! gasho-daemon's releases. `int` and `unknown` are the same files as there.
#[path = "../../protocol/src/int.rs"]
pub mod int;
mod open;
#[path = "../../protocol/src/unknown.rs"]
pub mod unknown;

#[allow(
    clippy::clone_on_copy,
    clippy::derivable_impls,
    clippy::large_enum_variant,
    clippy::match_single_binding,
    clippy::needless_lifetimes,
    clippy::redundant_closure_call,
    clippy::to_string_trait_impl,
    clippy::uninlined_format_args
)]
mod generated;

pub use generated::*;
pub use int::Int;
