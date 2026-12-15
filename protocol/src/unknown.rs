// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! An optional field of the protocol whose type is `unknown` (the params of a plugin's method, what it returned, the data
//! of its event). `null` there is a value the other side gave, as JavaScript keeps it apart from `undefined`; serde
//! would read it as absent, as it does for any `Option`. protogen names this for those fields (`deserialize_with`).
use serde::{Deserialize, Deserializer};
use serde_json::Value;

/// A field that is there: `Some`, also for `null`. One that is absent is `None` (by `#[serde(default)]`).
pub fn present<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(d).map(Some)
}

/// An optional field that may be `null` (`emoji?: string | null`), whose `null` says something else than its absence
/// (take it away, against keep it): `Some(None)` for `null`, `Some(Some(…))` for a value, and `None` when it is absent
/// (by `#[serde(default)]`). protogen names this for those fields too.
pub fn nullable<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<Option<T>>, D::Error> {
    Option::<T>::deserialize(d).map(Some)
}
