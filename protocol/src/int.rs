// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The protocol's integer (`Int` in protocol.ts, `@asType integer`). Written as an integer; read leniently, since the
//! TypeScript side (gasho-daemon, the Gasho server) and the outside values it passes on do not make sure they are whole:
//! - an integer is taken as it is
//! - a finite number with a fraction is rounded half away from zero (2.5 is 3, 1004.9999999999999 is 1005)
//! - a number out of the range of i64, or a value that is no number, does not read (`null` in an optional field is
//!   read as absent, as serde reads any `Option`)
use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Int(pub i64);

impl Int {
    /// A finite number rounded as the protocol reads it, or `None` (not finite, or out of the range of i64).
    pub fn from_f64(v: f64) -> Option<Int> {
        let r = v.round();
        // i64::MAX as f64 is 2^63, one more than i64::MAX: compared with `<`.
        (r.is_finite() && r >= i64::MIN as f64 && r < i64::MAX as f64).then_some(Int(r as i64))
    }

    /// An outside value that the protocol has as an integer: a finite number, rounded; anything else is none.
    pub fn from_json(v: &serde_json::Value) -> Option<Int> {
        match v {
            serde_json::Value::Number(n) => match n.as_i64() {
                Some(i) => Some(Int(i)),
                None => n.as_f64().and_then(Int::from_f64),
            },
            _ => None,
        }
    }
}

impl From<i64> for Int {
    fn from(v: i64) -> Self {
        Int(v)
    }
}

impl From<Int> for i64 {
    fn from(v: Int) -> Self {
        v.0
    }
}

impl std::ops::Deref for Int {
    type Target = i64;
    fn deref(&self) -> &i64 {
        &self.0
    }
}

impl fmt::Display for Int {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl Serialize for Int {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_i64(self.0)
    }
}

impl<'de> Deserialize<'de> for Int {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl de::Visitor<'_> for Visitor {
            type Value = Int;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("an integer (a finite number is rounded)")
            }
            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Int, E> {
                Ok(Int(v))
            }
            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Int, E> {
                i64::try_from(v)
                    .map(Int)
                    .map_err(|_| E::custom(format!("{v} is out of the range of i64")))
            }
            fn visit_f64<E: de::Error>(self, v: f64) -> Result<Int, E> {
                Int::from_f64(v).ok_or_else(|| E::custom(format!("{v} is out of the range of i64")))
            }
        }
        d.deserialize_any(Visitor)
    }
}
