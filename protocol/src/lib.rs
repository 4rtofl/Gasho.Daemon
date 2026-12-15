// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The types of Gasho's protocol (4rtofl/Gasho.Legacy's packages/protocol), made by protogen from
//! protocol/schema/protocol.ts. They read as 4rtofl/Gasho.Hub#1 agreed: a `type` or a value not known is `Unrecognized`
//! rather than a failure, an optional array or map that is absent stays apart from one that is empty, and an integer
//! may come as a finite number, which is rounded. In an optional field of `unknown`, `null` is a value
//! (`Some(Value::Null)`), not its absence; an optional field that may be `null` is an `Option<Option<…>>`, whose
//! `Some(None)` is `null`.
pub mod int;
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
