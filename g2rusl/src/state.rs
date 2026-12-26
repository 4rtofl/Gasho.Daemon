// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The person's values: what they have set of a text's states. It outlives a calculation, so an app may write it down
//! as JSON and read it back (`Program::restore`); what is read back is not trusted.
use std::fmt;
use std::sync::Arc;

use serde::ser::{Serialize, SerializeMap, Serializer};

use crate::limits;
use crate::syntax::Span;
use crate::value::{Value, number_json};

/// A state of a text.
#[derive(Debug)]
pub(crate) struct Slot {
    pub name: Arc<str>,
    /// Its first value's place in the text.
    pub at: Span,
    /// The value it has before the person sets it.
    pub first: Value,
    /// Of a Slider's or a Step's, as they are written.
    pub least: Option<f64>,
    pub most: Option<f64>,
    /// A Choice of texts sets it: 「その他」 is one of its values.
    pub other: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct Set {
    value: Value,
    /// The person wrote it for 「その他」.
    other: bool,
    /// The text's own first value, fitted to what there is: the person has not set it.
    fitted: bool,
}

/// The values the person has set; the others are the text's first ones.
#[derive(Clone, Debug)]
pub struct State {
    slots: Arc<Vec<Slot>>,
    /// By slot.
    set: Vec<Option<Set>>,
}

/// Why a value is not set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// The text has no state of this name.
    Unknown,
    /// The state's values are of another kind (a number state takes a text that is a number).
    Kind,
    /// It is over STATE_TEXT or SEQUENCE.
    TooLong,
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Refused::Unknown => "この名前の値はありません。",
            Refused::Kind => "値の種類が違います。",
            Refused::TooLong => "値が長すぎます。",
        })
    }
}

impl std::error::Error for Refused {}

fn short(text: &str) -> Result<(), Refused> {
    if text.len() > limits::STATE_TEXT {
        Err(Refused::TooLong)
    } else {
        Ok(())
    }
}

impl Slot {
    /// `value` as this state has it.
    fn take(&self, value: Value) -> Result<Value, Refused> {
        match (&self.first, value) {
            (Value::Number(_), Value::Number(n)) => Ok(Value::number(n)),
            // As it is typed in a field.
            (Value::Number(_), Value::Text(t)) => {
                let n: f64 = t.trim().parse().map_err(|_| Refused::Kind)?;
                if n.is_finite() {
                    Ok(Value::number(n))
                } else {
                    Err(Refused::Kind)
                }
            }
            (Value::Text(_) | Value::None, Value::Text(t)) => short(&t).map(|()| Value::Text(t)),
            (Value::Flag(_), v @ Value::Flag(_)) | (Value::None, v @ (Value::Flag(_) | Value::Number(_))) => Ok(v),
            (Value::List(_), Value::List(l)) => {
                if l.items().len() > limits::SEQUENCE {
                    return Err(Refused::TooLong);
                }
                let mut length = 0;
                for item in l.items() {
                    match item {
                        Value::Text(t) => length += t.len(),
                        Value::Number(_) | Value::Flag(_) => {}
                        _ => return Err(Refused::Kind),
                    }
                }
                if length > limits::STATE_TEXT {
                    Err(Refused::TooLong)
                } else {
                    Ok(Value::List(l))
                }
            }
            _ => Err(Refused::Kind),
        }
    }
}

impl State {
    pub(crate) fn new(slots: Arc<Vec<Slot>>) -> State {
        let set = vec![None; slots.len()];
        State { slots, set }
    }

    /// What of `saved` (a State as JSON) is of these states; the rest is as it was first.
    pub(crate) fn read(slots: Arc<Vec<Slot>>, saved: &serde_json::Value) -> State {
        let mut state = State::new(slots);
        let slots = state.slots.clone();
        for (i, slot) in slots.iter().enumerate() {
            let Some(saved) = saved.get(&*slot.name) else { continue };
            let other = saved.get("other");
            let Some(value) = plain(other.unwrap_or(saved)) else {
                continue;
            };
            if other.is_some() && !(slot.other && matches!(value, Value::Text(_))) {
                continue;
            }
            // A saved text is no number: only what is typed is read as one.
            if matches!(slot.first, Value::Number(_)) && !matches!(value, Value::Number(_)) {
                continue;
            }
            let Ok(value) = slot.take(value) else { continue };
            let outside = |n: f64| slot.least.is_some_and(|l| n < l) || slot.most.is_some_and(|m| n > m);
            if !value.as_number().is_some_and(outside) {
                state.set[i] = Some(Set {
                    value,
                    other: other.is_some(),
                    fitted: false,
                });
            }
        }
        state
    }

    pub(crate) fn slots(&self) -> &Arc<Vec<Slot>> {
        &self.slots
    }

    fn slot(&self, name: &str) -> Result<usize, Refused> {
        self.slots.iter().position(|s| &*s.name == name).ok_or(Refused::Unknown)
    }

    pub(crate) fn value(&self, slot: usize) -> &Value {
        self.set[slot].as_ref().map_or(&self.slots[slot].first, |s| &s.value)
    }

    /// Whether the person has set it.
    pub(crate) fn is_set(&self, slot: usize) -> bool {
        self.set[slot].as_ref().is_some_and(|s| !s.fitted)
    }

    pub(crate) fn is_other(&self, slot: usize) -> bool {
        self.set[slot].as_ref().is_some_and(|s| s.other)
    }

    pub(crate) fn unset(&mut self, slot: usize) {
        self.set[slot] = None;
    }

    pub(crate) fn put(&mut self, slot: usize, value: Value) {
        self.set[slot] = Some(Set {
            value,
            other: false,
            fitted: false,
        });
    }

    /// Changes a value to one there is: whether the person has set it stays as it is.
    pub(crate) fn fit(&mut self, slot: usize, value: Value) {
        self.set[slot] = Some(Set {
            value,
            other: false,
            fitted: !self.is_set(slot),
        });
    }

    /// Puts back the text's own values: they are fitted to what there is each time.
    pub(crate) fn unfit(&mut self) {
        for set in &mut self.set {
            if set.as_ref().is_some_and(|s| s.fitted) {
                *set = None;
            }
        }
    }

    /// The value of a state now.
    pub fn get(&self, name: &str) -> Option<&Value> {
        self.slot(name).ok().map(|i| self.value(i))
    }

    /// Sets a state as an input does.
    pub fn set(&mut self, name: &str, value: impl Into<Value>) -> Result<(), Refused> {
        let slot = self.slot(name)?;
        let value = self.slots[slot].take(value.into())?;
        self.put(slot, value);
        Ok(())
    }

    /// Sets a Choice's state to what the person wrote for 「その他」 (empty while they have not written).
    pub fn set_other(&mut self, name: &str, text: &str) -> Result<(), Refused> {
        let slot = self.slot(name)?;
        if !self.slots[slot].other {
            return Err(Refused::Kind);
        }
        short(text)?;
        self.set[slot] = Some(Set {
            value: text.into(),
            other: true,
            fitted: false,
        });
        Ok(())
    }

    /// Presses a shape or a solid (its `Press`): a list takes the value in or out, a flag turns, and others take it.
    pub fn press(&mut self, name: &str, value: impl Into<Value>) -> Result<(), Refused> {
        let slot = self.slot(name)?;
        let value = value.into();
        let next = match self.value(slot) {
            Value::Flag(b) => Value::Flag(!b),
            Value::List(l) => {
                let mut items: Vec<Value> = l.items().iter().filter(|v| **v != value).cloned().collect();
                if items.len() == l.items().len() {
                    items.push(value);
                }
                Value::list(items).ok_or(Refused::Kind)?
            }
            _ => value,
        };
        self.set(name, next)
    }

    /// Sets every state to its first value.
    pub fn reset(&mut self) {
        self.set.fill(None);
    }
}

/// A value of one thing, or a list of them: all that a state the person sets is.
fn plain(json: &serde_json::Value) -> Option<Value> {
    fn one(json: &serde_json::Value) -> Option<Value> {
        match json {
            serde_json::Value::Bool(b) => Some(Value::Flag(*b)),
            serde_json::Value::Number(n) => n.as_f64().filter(|n| n.is_finite()).map(Value::number),
            serde_json::Value::String(t) => Some(Value::text(t.as_str())),
            _ => None,
        }
    }
    match json {
        serde_json::Value::Array(items) => Value::list(items.iter().map(one).collect::<Option<Vec<_>>>()?),
        other => one(other),
    }
}

/// The values the person has set, by name; one written for 「その他」 is `{"other": text}`.
impl Serialize for State {
    fn serialize<S: Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        fn json(value: &Value) -> serde_json::Value {
            match value {
                Value::Flag(b) => (*b).into(),
                Value::Number(n) => number_json(*n),
                Value::Text(t) => (**t).into(),
                Value::List(l) => l.items().iter().map(json).collect(),
                Value::None | Value::Record(_) => serde_json::Value::Null,
            }
        }
        let mut map = to.serialize_map(None)?;
        for (slot, set) in self.slots.iter().zip(&self.set) {
            match set {
                None | Some(Set { fitted: true, .. }) => {}
                Some(Set {
                    value, other: false, ..
                }) => map.serialize_entry(&*slot.name, &json(value))?,
                Some(Set { value, other: true, .. }) => {
                    map.serialize_entry(&*slot.name, &serde_json::json!({ "other": json(value) }))?;
                }
            }
        }
        map.end()
    }
}
