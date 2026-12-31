// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What a member that is not known of a union holds beside its tag (`{ type: "future"; path: "/x" }`): passed by, so that
//! the member reads as `Unrecognized`. protogen names this for the unions whose members hold one value (`--open`).
use serde::de::IgnoredAny;
use serde::{Deserialize, Deserializer};

pub(crate) fn anything<'de, D: Deserializer<'de>>(d: D) -> Result<(), D::Error> {
    IgnoredAny::deserialize(d).map(|_| ())
}
