// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// WIT values as JSON, by the component's own types (include/gasho_wasm.h says the shapes).
use serde_json::{Map, Value, json};
use wasmtime::component::{
    FutureAny, FutureReader, ResourceAny, ResourceDynamic, ResourceType, StreamReader, Type, Val,
};
use wasmtime::{Result, StoreContextMut, bail, format_err};

use crate::instance::{Obj, State};
use crate::streams::{Consumed, Produced, StreamError};

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn base64(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = c
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, b)| n | u32::from(*b) << (16 - 8 * i));
        for i in 0..4 {
            if i <= c.len() {
                out.push(B64[(n >> (18 - 6 * i)) as usize & 63] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

pub fn unbase64(s: &str) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    let (mut n, mut bits) = (0u32, 0);
    for c in s.bytes().take_while(|c| *c != b'=') {
        let v = B64
            .iter()
            .position(|b| *b == c)
            .ok_or_else(|| format_err!("bad base64"))?;
        n = n << 6 | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((n >> bits) as u8);
        }
    }
    Ok(out)
}

/// The host resource type `rt` is, if it is one the host defines.
fn host_type(store: &StoreContextMut<'_, State>, rt: ResourceType) -> Option<u32> {
    (0..store.data().types.len() as u32).find(|i| rt == ResourceType::host_dynamic(*i))
}

/// What copying `vals` from the guest takes, in bytes: as Wasmtime counts it for typed values (a list<u8> a byte
/// each), which is what the limit of one call is about.
pub fn copied(vals: &[Val]) -> usize {
    vals.iter().map(copied_one).sum()
}

fn copied_one(v: &Val) -> usize {
    match v {
        Val::Bool(_) | Val::S8(_) | Val::U8(_) | Val::Enum(_) => 1,
        Val::S16(_) | Val::U16(_) => 2,
        Val::S64(_) | Val::U64(_) | Val::Float64(_) => 8,
        Val::String(s) => s.len(),
        Val::List(items) => copied(items),
        Val::Record(fields) => fields.iter().map(|(_, v)| copied_one(v)).sum(),
        Val::Tuple(items) => copied(items),
        Val::Variant(_, x) | Val::Option(x) => 1 + x.as_deref().map_or(0, copied_one),
        Val::Result(Ok(x) | Err(x)) => 1 + x.as_deref().map_or(0, copied_one),
        _ => 4,
    }
}

/// The value the guest gave, as JSON. A host resource it gave back is {"rep": …}: owned ones leave the store's table.
pub fn to_json(store: &mut StoreContextMut<'_, State>, ty: &Type, val: &Val) -> Result<Value> {
    Ok(match (ty, val) {
        (_, Val::Bool(v)) => json!(v),
        (_, Val::S8(v)) => json!(v),
        (_, Val::U8(v)) => json!(v),
        (_, Val::S16(v)) => json!(v),
        (_, Val::U16(v)) => json!(v),
        (_, Val::S32(v)) => json!(v),
        (_, Val::U32(v)) => json!(v),
        (_, Val::S64(v)) => json!(v),
        (_, Val::U64(v)) => json!(v),
        (_, Val::Float32(v)) => json!(v),
        (_, Val::Float64(v)) => json!(v),
        (_, Val::Char(v)) => json!(v.to_string()),
        (_, Val::String(v)) => json!(v),
        (Type::List(l), Val::List(items)) => {
            let of = l.ty();
            if of == Type::U8 {
                let bytes: Vec<u8> = items
                    .iter()
                    .filter_map(|v| if let Val::U8(b) = v { Some(*b) } else { None })
                    .collect();
                json!({"$b": base64(&bytes)})
            } else {
                Value::Array(items.iter().map(|v| to_json(store, &of, v)).collect::<Result<_>>()?)
            }
        }
        (Type::Record(r), Val::Record(fields)) => {
            let mut m = Map::new();
            for (f, (name, v)) in r.fields().zip(fields) {
                m.insert(name.clone(), to_json(store, &f.ty, v)?);
            }
            Value::Object(m)
        }
        (Type::Tuple(t), Val::Tuple(items)) => Value::Array(
            t.types()
                .zip(items)
                .map(|(t, v)| to_json(store, &t, v))
                .collect::<Result<_>>()?,
        ),
        (Type::Variant(t), Val::Variant(name, payload)) => {
            let case = t
                .cases()
                .find(|c| c.name == name)
                .ok_or_else(|| format_err!("no case {name}"))?;
            let mut m = Map::new();
            m.insert("tag".into(), json!(name));
            if let (Some(t), Some(v)) = (case.ty, payload) {
                m.insert("val".into(), to_json(store, &t, v)?);
            }
            Value::Object(m)
        }
        (_, Val::Enum(name)) => json!(name),
        (Type::Option(o), Val::Option(v)) => {
            let inner = o.ty();
            match v {
                None => Value::Null,
                Some(v) if matches!(inner, Type::Option(_)) => json!({"$some": to_json(store, &inner, v)?}),
                Some(v) => to_json(store, &inner, v)?,
            }
        }
        (Type::Result(t), Val::Result(r)) => {
            let (key, ty, v) = match r {
                Ok(v) => ("ok", t.ok(), v),
                Err(v) => ("err", t.err(), v),
            };
            let v = match (ty, v) {
                (Some(t), Some(v)) => to_json(store, &t, v)?,
                _ => Value::Null,
            };
            let mut m = Map::new();
            m.insert(key.into(), v);
            Value::Object(m)
        }
        (_, Val::Flags(f)) => json!(f),
        (Type::Own(rt) | Type::Borrow(rt), Val::Resource(r)) => {
            let owned = matches!(ty, Type::Own(_));
            resource_to_json(store, *rt, *r, owned)?
        }
        (_, Val::Stream(s)) => {
            let reader: StreamReader<u8> = s.clone().try_into_stream_reader()?;
            let (id, acks) = store.data().host.consumed();
            let consumer = Consumed {
                acks,
                waiting: false,
                events: store.data().host.events.clone(),
                inst: store.data().inst,
                id,
            };
            reader.pipe(&mut *store, consumer)?;
            json!({"$stream": id})
        }
        _ => bail!("a value of a type the shim does not carry"),
    })
}

fn resource_to_json(
    store: &mut StoreContextMut<'_, State>,
    rt: ResourceType,
    r: ResourceAny,
    owned: bool,
) -> Result<Value> {
    if host_type(store, rt).is_some() {
        let shim_rep = r.try_into_resource_dynamic(&mut *store)?.rep();
        let objects = &mut store.data_mut().objects;
        let rep = if owned {
            objects.remove(&shim_rep).map(|o| o.rep)
        } else {
            objects.get(&shim_rep).map(|o| o.rep)
        };
        return Ok(json!({"rep": rep.ok_or_else(|| format_err!("unknown resource"))?}));
    }
    // The guest's own: kept until gsw_drop.
    let data = store.data_mut();
    data.next_guest += 1;
    let h = data.next_guest;
    data.guest.insert(h, r);
    Ok(json!({"$res": h}))
}

fn int(v: &Value) -> Result<i64> {
    v.as_i64().ok_or_else(|| format_err!("not an integer: {v}"))
}

fn uint(v: &Value) -> Result<u64> {
    v.as_u64().ok_or_else(|| format_err!("not an unsigned integer: {v}"))
}

fn text(v: &Value) -> Result<&str> {
    v.as_str().ok_or_else(|| format_err!("not a string: {v}"))
}

fn array(v: &Value) -> Result<&Vec<Value>> {
    v.as_array().ok_or_else(|| format_err!("not an array: {v}"))
}

/// The host's JSON as a value of `ty`. The shim's reps of the host resources made for borrows are added to `borrowed`.
pub fn from_json(store: &mut StoreContextMut<'_, State>, ty: &Type, v: &Value, borrowed: &mut Vec<u32>) -> Result<Val> {
    Ok(match ty {
        Type::Bool => Val::Bool(v.as_bool().ok_or_else(|| format_err!("not a bool: {v}"))?),
        Type::S8 => Val::S8(int(v)?.try_into()?),
        Type::U8 => Val::U8(uint(v)?.try_into()?),
        Type::S16 => Val::S16(int(v)?.try_into()?),
        Type::U16 => Val::U16(uint(v)?.try_into()?),
        Type::S32 => Val::S32(int(v)?.try_into()?),
        Type::U32 => Val::U32(uint(v)?.try_into()?),
        Type::S64 => Val::S64(int(v)?),
        Type::U64 => Val::U64(uint(v)?),
        Type::Float32 => Val::Float32(v.as_f64().ok_or_else(|| format_err!("not a number"))? as f32),
        Type::Float64 => Val::Float64(v.as_f64().ok_or_else(|| format_err!("not a number"))?),
        Type::Char => Val::Char(text(v)?.chars().next().ok_or_else(|| format_err!("empty char"))?),
        Type::String => Val::String(text(v)?.into()),
        Type::List(l) => {
            let of = l.ty();
            if of == Type::U8
                && let Some(b) = v.get("$b")
            {
                Val::List(unbase64(text(b)?)?.into_iter().map(Val::U8).collect())
            } else {
                let items = array(v)?;
                Val::List(
                    items
                        .iter()
                        .map(|v| from_json(store, &of, v, borrowed))
                        .collect::<Result<_>>()?,
                )
            }
        }
        Type::Record(r) => {
            let mut out = Vec::new();
            for f in r.fields() {
                let item = v.get(f.name).unwrap_or(&Value::Null);
                out.push((f.name.to_string(), from_json(store, &f.ty, item, borrowed)?));
            }
            Val::Record(out)
        }
        Type::Tuple(t) => {
            let items = array(v)?;
            if items.len() != t.types().len() {
                bail!("a tuple of the wrong length");
            }
            Val::Tuple(
                t.types()
                    .zip(items)
                    .map(|(t, v)| from_json(store, &t, v, borrowed))
                    .collect::<Result<_>>()?,
            )
        }
        Type::Variant(t) => {
            let tag = text(&v["tag"])?;
            let case = t
                .cases()
                .find(|c| c.name == tag)
                .ok_or_else(|| format_err!("no case {tag}"))?;
            let payload = match case.ty {
                Some(t) => Some(Box::new(from_json(store, &t, &v["val"], borrowed)?)),
                None => None,
            };
            Val::Variant(tag.into(), payload)
        }
        Type::Enum(e) => {
            let name = text(v)?;
            if !e.names().any(|n| n == name) {
                bail!("no enum case {name}");
            }
            Val::Enum(name.into())
        }
        Type::Option(o) => {
            let inner = o.ty();
            if v.is_null() {
                Val::Option(None)
            } else {
                let v = if matches!(inner, Type::Option(_)) {
                    &v["$some"]
                } else {
                    v
                };
                Val::Option(Some(Box::new(from_json(store, &inner, v, borrowed)?)))
            }
        }
        Type::Result(t) => {
            let (ok, ty, item) = match (v.get("ok"), v.get("err")) {
                (Some(x), None) => (true, t.ok(), x),
                (None, Some(x)) => (false, t.err(), x),
                _ => bail!("a result is {{\"ok\": …}} or {{\"err\": …}}: {v}"),
            };
            let item = match ty {
                Some(t) => Some(Box::new(from_json(store, &t, item, borrowed)?)),
                None => None,
            };
            Val::Result(if ok { Ok(item) } else { Err(item) })
        }
        Type::Flags(_) => Val::Flags(
            array(v)?
                .iter()
                .map(|v| Ok(text(v)?.to_string()))
                .collect::<Result<_>>()?,
        ),
        Type::Own(rt) | Type::Borrow(rt) => {
            let owned = matches!(ty, Type::Own(_));
            if let Some(h) = v.get("$res") {
                let h = uint(h)?;
                let r = *store
                    .data()
                    .guest
                    .get(&h)
                    .ok_or_else(|| format_err!("unknown resource {h}"))?;
                if owned {
                    store.data_mut().guest.remove(&h);
                }
                return Ok(Val::Resource(r));
            }
            let Some(tid) = host_type(store, *rt) else {
                bail!("not a resource of the guest: {v}");
            };
            let obj = Obj {
                ty: tid,
                rep: v.get("rep").and_then(Value::as_u64).unwrap_or(0),
                data: v.get("$obj").and_then(Value::as_object).cloned().map(Into::into),
            };
            let shim_rep = store.data_mut().add_object(obj);
            let r = if owned {
                ResourceDynamic::new_own(shim_rep, tid)
            } else {
                borrowed.push(shim_rep);
                ResourceDynamic::new_borrow(shim_rep, tid)
            };
            Val::Resource(r.try_into_resource_any(&mut *store)?)
        }
        Type::Stream(_) => {
            let id = uint(&v["$stream"])?;
            let inst = store.data().inst;
            let rx = store
                .data()
                .host
                .produced(id)
                .ok_or_else(|| format_err!("unknown stream {id}"))?;
            let producer = Produced {
                rx,
                rest: Vec::new(),
                at: 0,
                events: store.data().host.events.clone(),
                inst,
                id,
            };
            let reader = StreamReader::new(&mut *store, producer)?;
            Val::Stream(reader.try_into_stream_any(&mut *store)?)
        }
        Type::Future(_) => {
            let id = uint(&v["$future"])?;
            let rx = store
                .data()
                .host
                .future(id)
                .ok_or_else(|| format_err!("unknown future {id}"))?;
            let reader: FutureReader<std::result::Result<(), StreamError>> = FutureReader::new(
                &mut *store,
                async move { wasmtime::error::Ok(rx.await.unwrap_or(Ok(()))) },
            )?;
            Val::Future(FutureAny::try_from_future_reader(&mut *store, reader)?)
        }
        _ => bail!("a value of a type the shim does not carry"),
    })
}
