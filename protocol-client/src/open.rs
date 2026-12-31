// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What a member of a union holds beside its tag, where it holds nothing in this version: passed by, so that a member not
//! known reads as `Unrecognized` (`{ type: "future"; path: "/x" }`), and a known one as itself when a newer peer adds to it
//! (`{ type: "worktree"; path: "/x" }`). protogen names this for the unions whose members hold one value (`--open`).
use serde::de::IgnoredAny;
use serde::{Deserialize, Deserializer};

pub(crate) fn anything<'de, D: Deserializer<'de>>(d: D) -> Result<(), D::Error> {
    IgnoredAny::deserialize(d).map(|_| ())
}
