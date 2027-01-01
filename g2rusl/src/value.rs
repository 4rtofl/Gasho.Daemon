// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The values of a text. A number is always finite: what has no answer (a division by 0, a missing field) is
//! `Value::None`, which goes on through the calculation and is written "—".
use std::sync::Arc;

use serde::{Serialize, Serializer};

use crate::catalog::Takes;
use crate::limits::VALUE_DEPTH;

#[derive(Clone, Debug, Default)]
pub enum Value {
    /// Nothing there.
    #[default]
    None,
    Flag(bool),
    Number(f64),
    Text(Arc<str>),
    List(Arc<List>),
    Record(Arc<Record>),
}

/// Values in order. It knows how deep it is nested, so that nothing recurses without a limit.
#[derive(Debug)]
pub struct List {
    items: Vec<Value>,
    depth: u8,
}

/// Values by name, in the order they are written.
#[derive(Debug)]
pub struct Record {
    fields: Vec<(Arc<str>, Value)>,
    depth: u8,
}

impl List {
    pub fn items(&self) -> &[Value] {
        &self.items
    }
}

impl Record {
    pub fn fields(&self) -> &[(Arc<str>, Value)] {
        &self.fields
    }

    pub fn get(&self, name: &str) -> Option<&Value> {
        self.fields.iter().find(|(n, _)| &**n == name).map(|(_, v)| v)
    }
}

fn depth_over<'a>(values: impl Iterator<Item = &'a Value>) -> Option<u8> {
    let depth = values.map(Value::depth).max().unwrap_or(0) + 1;
    (depth <= VALUE_DEPTH).then_some(depth)
}

impl Value {
    /// A number, or None when it is not finite.
    pub fn number(n: f64) -> Value {
        // -0 is 0: it is written so.
        if n.is_finite() {
            Value::Number(n + 0.0)
        } else {
            Value::None
        }
    }

    pub fn text(text: impl Into<Arc<str>>) -> Value {
        Value::Text(text.into())
    }

    /// A list, unless it is nested deeper than VALUE_DEPTH.
    pub fn list(items: Vec<Value>) -> Option<Value> {
        let depth = depth_over(items.iter())?;
        Some(Value::List(Arc::new(List { items, depth })))
    }

    /// A record, unless it is nested deeper than VALUE_DEPTH. Of a name written twice, the later value is taken.
    pub fn record(fields: Vec<(Arc<str>, Value)>) -> Option<Value> {
        let mut kept: Vec<(Arc<str>, Value)> = Vec::with_capacity(fields.len());
        for (name, value) in fields {
            match kept.iter_mut().find(|(n, _)| *n == name) {
                Some(field) => field.1 = value,
                None => kept.push((name, value)),
            }
        }
        let depth = depth_over(kept.iter().map(|(_, v)| v))?;
        Some(Value::Record(Arc::new(Record { fields: kept, depth })))
    }

    fn depth(&self) -> u8 {
        match self {
            Value::List(l) => l.depth,
            Value::Record(r) => r.depth,
            _ => 0,
        }
    }

    pub fn as_number(&self) -> Option<f64> {
        match self {
            Value::Number(n) => Some(*n),
            _ => None,
        }
    }

    pub fn as_text(&self) -> Option<&str> {
        match self {
            Value::Text(t) => Some(t),
            _ => None,
        }
    }

    pub fn as_list(&self) -> Option<&[Value]> {
        match self {
            Value::List(l) => Some(&l.items),
            _ => None,
        }
    }

    /// Whether it is of the kind a part takes; one that takes anything takes nothing too.
    pub(crate) fn is(&self, takes: Takes) -> bool {
        match takes {
            Takes::Number => matches!(self, Value::Number(_)),
            Takes::Text => matches!(self, Value::Text(_)),
            Takes::Flag => matches!(self, Value::Flag(_)),
            Takes::List => matches!(self, Value::List(_)),
            Takes::Record => matches!(self, Value::Record(_)),
            _ => true,
        }
    }

    /// Whether a condition holds: not nothing, false, 0, an empty text or an empty list.
    pub fn holds(&self) -> bool {
        match self {
            Value::None => false,
            Value::Flag(b) => *b,
            Value::Number(n) => *n != 0.0,
            Value::Text(t) => !t.is_empty(),
            Value::List(l) => !l.items.is_empty(),
            Value::Record(_) => true,
        }
    }

    pub(crate) fn scalar(&self) -> Scalar {
        match self {
            Value::Flag(b) => Scalar::Flag(*b),
            Value::Number(n) => Scalar::Number(*n),
            Value::Text(t) => Scalar::Text(t.clone()),
            Value::None | Value::List(_) | Value::Record(_) => Scalar::None,
        }
    }
}

impl PartialEq for Value {
    fn eq(&self, other: &Value) -> bool {
        match (self, other) {
            (Value::None, Value::None) => true,
            (Value::Flag(a), Value::Flag(b)) => a == b,
            (Value::Number(a), Value::Number(b)) => a == b,
            (Value::Text(a), Value::Text(b)) => a == b,
            (Value::List(a), Value::List(b)) => Arc::ptr_eq(a, b) || a.items == b.items,
            (Value::Record(a), Value::Record(b)) => Arc::ptr_eq(a, b) || a.fields == b.fields,
            _ => false,
        }
    }
}

impl From<bool> for Value {
    fn from(b: bool) -> Value {
        Value::Flag(b)
    }
}

impl From<f64> for Value {
    fn from(n: f64) -> Value {
        Value::number(n)
    }
}

impl From<&str> for Value {
    fn from(t: &str) -> Value {
        Value::text(t)
    }
}

impl From<Scalar> for Value {
    fn from(s: Scalar) -> Value {
        match s {
            Scalar::None => Value::None,
            Scalar::Flag(b) => Value::Flag(b),
            Scalar::Number(n) => Value::number(n),
            Scalar::Text(t) => Value::Text(t),
        }
    }
}

/// A number as JSON has it: 3 and not 3.0, as an app in another language writes it.
pub(crate) fn number_json(n: f64) -> serde_json::Value {
    if n.fract() == 0.0 && n.abs() < 9e15 {
        serde_json::Value::from(n as i64)
    } else {
        serde_json::Number::from_f64(n).map_or(serde_json::Value::Null, serde_json::Value::Number)
    }
}

/// A value of one thing: what an option, a shape or a point of a plot holds.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Scalar {
    #[default]
    None,
    Flag(bool),
    Number(f64),
    Text(Arc<str>),
}

impl Serialize for Scalar {
    fn serialize<S: Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        match self {
            Scalar::None => to.serialize_none(),
            Scalar::Flag(b) => to.serialize_bool(*b),
            Scalar::Number(n) => number_json(*n).serialize(to),
            Scalar::Text(t) => to.serialize_str(t),
        }
    }
}
