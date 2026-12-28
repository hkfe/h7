//! Schema messages as a plugin sees them in Luau, and back.
//!
//! The generated bindings give a plugin each field under its schema name
//! in UpperCamelCase (`input_tokens` is `InputTokens`), enums by their
//! schema value name (`"toggle"`), bytes as a buffer, an unset optional
//! field as nil, and a list or map as a table. A spec writes stub replies
//! and events in the same shape, and reads calls back in it. This works
//! from the schema's descriptors, so every service is covered without
//! code per message.

use std::sync::LazyLock;

use bytes::Bytes;
use heck::{ToShoutySnakeCase, ToSnakeCase, ToUpperCamelCase};
use mlua::{Lua, Table, Value as Lv};
use prost::Message;
use prost_reflect::{
    DescriptorPool, DynamicMessage, EnumDescriptor, FieldDescriptor, Kind, MapKey,
    MessageDescriptor, ReflectMessage, Value,
};

/// The schema's descriptors, decoded once.
static POOL: LazyLock<Option<DescriptorPool>> =
    LazyLock::new(|| DescriptorPool::decode(h7_services_api::pb::DESCRIPTORS).ok());

fn bad(why: impl std::fmt::Display) -> mlua::Error {
    mlua::Error::runtime(why.to_string())
}

/// The message named `full_name` (`h7.svc.<key>.<Name>`).
pub fn message(full_name: &str) -> mlua::Result<MessageDescriptor> {
    let pool = POOL
        .as_ref()
        .ok_or_else(|| bad("the schema descriptors do not decode"))?;
    pool.get_message_by_name(full_name)
        .ok_or_else(|| bad(format!("the schema has no message {full_name}")))
}

/// The name a plugin reads a field by.
pub fn lua_name(field: &FieldDescriptor) -> String {
    field.name().to_upper_camel_case()
}

/// `PHASE_RUNNING` of enum `Phase` is `running` in the schema (the prefix
/// the `.proto` emitter writes), as the bindings and canonical JSON read it.
fn schema_value(e: &EnumDescriptor, n: i32) -> String {
    let Some(v) = e.get_value(n) else {
        return "unspecified".into();
    };
    let prefix = format!("{}_", e.name().to_shouty_snake_case());
    v.name()
        .strip_prefix(&prefix)
        .unwrap_or(v.name())
        .to_ascii_lowercase()
}

/// Value `n` of enum `full_name` (`h7.svc.<key>.<Name>`) as a plugin reads
/// it: `screen` for `UI_SLOT_SCREEN`.
pub fn enum_value(full_name: &str, n: i32) -> mlua::Result<String> {
    let pool = POOL
        .as_ref()
        .ok_or_else(|| bad("the schema descriptors do not decode"))?;
    let e = pool
        .get_enum_by_name(full_name)
        .ok_or_else(|| bad(format!("the schema has no enum {full_name}")))?;
    Ok(schema_value(&e, n))
}

fn enum_number(e: &EnumDescriptor, name: &str, what: &str) -> mlua::Result<i32> {
    if let Some(v) = e.values().find(|v| schema_value(e, v.number()) == name) {
        return Ok(v.number());
    }
    if name == "unspecified" {
        return Ok(0);
    }
    let names: Vec<String> = e
        .values()
        .map(|v| schema_value(e, v.number()))
        .filter(|n| n != "unspecified")
        .collect();
    Err(bad(format!(
        "{what}: \"{name}\" is not one of {}",
        names.join(", ")
    )))
}

/// Decodes `bytes` as `desc` and gives the plugin's table for it.
pub fn decode_to_lua(lua: &Lua, desc: &MessageDescriptor, bytes: &[u8]) -> mlua::Result<Lv> {
    let msg = DynamicMessage::decode(desc.clone(), bytes)
        .map_err(|e| bad(format!("{} does not decode: {e}", desc.full_name())))?;
    message_to_lua(lua, &msg)
}

/// A message as the plugin's table: every field, unset optional ones nil.
pub fn message_to_lua(lua: &Lua, msg: &DynamicMessage) -> mlua::Result<Lv> {
    let t = lua.create_table()?;
    for field in msg.descriptor().fields() {
        if field.supports_presence() && !msg.has_field(&field) {
            continue;
        }
        let value = msg.get_field(&field);
        t.raw_set(lua_name(&field), value_to_lua(lua, &field.kind(), &value)?)?;
    }
    Ok(Lv::Table(t))
}

fn key_to_lua(lua: &Lua, key: &MapKey) -> mlua::Result<Lv> {
    Ok(match key {
        MapKey::Bool(b) => Lv::Boolean(*b),
        MapKey::I32(n) => Lv::Number(f64::from(*n)),
        MapKey::U32(n) => Lv::Number(f64::from(*n)),
        MapKey::I64(n) => Lv::Number(*n as f64),
        MapKey::U64(n) => Lv::Number(*n as f64),
        MapKey::String(s) => Lv::String(lua.create_string(s)?),
    })
}

fn value_to_lua(lua: &Lua, kind: &Kind, value: &Value) -> mlua::Result<Lv> {
    Ok(match value {
        Value::Bool(b) => Lv::Boolean(*b),
        Value::I32(n) => Lv::Number(f64::from(*n)),
        Value::U32(n) => Lv::Number(f64::from(*n)),
        Value::I64(n) => Lv::Number(*n as f64),
        Value::U64(n) => Lv::Number(*n as f64),
        Value::F32(x) => Lv::Number(f64::from(*x)),
        Value::F64(x) => Lv::Number(*x),
        Value::String(s) => Lv::String(lua.create_string(s)?),
        Value::Bytes(b) => Lv::Buffer(lua.create_buffer(b.as_ref())?),
        Value::EnumNumber(n) => match kind {
            Kind::Enum(e) => Lv::String(lua.create_string(schema_value(e, *n))?),
            _ => Lv::Number(f64::from(*n)),
        },
        Value::Message(m) => message_to_lua(lua, m)?,
        Value::List(items) => {
            let t = lua.create_table()?;
            for (i, item) in items.iter().enumerate() {
                t.raw_set(i + 1, value_to_lua(lua, kind, item)?)?;
            }
            Lv::Table(t)
        }
        Value::Map(entries) => {
            let value_kind = match kind {
                Kind::Message(entry) => entry.map_entry_value_field().kind(),
                other => other.clone(),
            };
            let t = lua.create_table()?;
            for (k, v) in entries {
                t.raw_set(key_to_lua(lua, k)?, value_to_lua(lua, &value_kind, v)?)?;
            }
            Lv::Table(t)
        }
    })
}

/// Builds `desc` from the plugin's table. A key that is no field of the
/// message is an error, so a misspelt stub fails where it is written.
pub fn message_from_lua(
    desc: &MessageDescriptor,
    v: Lv,
    what: &str,
) -> mlua::Result<DynamicMessage> {
    let mut msg = DynamicMessage::new(desc.clone());
    let t = match v {
        Lv::Nil => return Ok(msg),
        Lv::Table(t) => t,
        other => {
            return Err(bad(format!(
                "{what}: expected a table for {}, got {}",
                desc.name(),
                other.type_name()
            )));
        }
    };
    for pair in t.pairs::<Lv, Lv>() {
        let (k, v) = pair?;
        let key = match &k {
            Lv::String(s) => s.to_str()?.to_string(),
            other => {
                return Err(bad(format!(
                    "{what}: {} has fields named by strings, not a {}",
                    desc.name(),
                    other.type_name()
                )));
            }
        };
        let field = desc
            .get_field_by_name(&key.to_snake_case())
            .filter(|f| lua_name(f) == key)
            .ok_or_else(|| {
                let names: Vec<String> = desc.fields().map(|f| lua_name(&f)).collect();
                bad(format!(
                    "{what}: {} has no field {key} (it has {})",
                    desc.name(),
                    names.join(", ")
                ))
            })?;
        if v.is_nil() {
            continue;
        }
        let at = format!("{what}.{key}");
        let value = field_from_lua(&field, v, &at)?;
        msg.set_field(&field, value);
    }
    Ok(msg)
}

fn field_from_lua(field: &FieldDescriptor, v: Lv, what: &str) -> mlua::Result<Value> {
    if field.is_map() {
        let Kind::Message(entry) = field.kind() else {
            return Err(bad(format!("{what}: a map field with no entry type")));
        };
        let (key_field, value_field) = (entry.map_entry_key_field(), entry.map_entry_value_field());
        let t = table(v, what)?;
        let mut out = std::collections::HashMap::new();
        for pair in t.pairs::<Lv, Lv>() {
            let (k, item) = pair?;
            let key = match scalar_from_lua(&key_field.kind(), k, what)? {
                Value::Bool(b) => MapKey::Bool(b),
                Value::I32(n) => MapKey::I32(n),
                Value::I64(n) => MapKey::I64(n),
                Value::U32(n) => MapKey::U32(n),
                Value::U64(n) => MapKey::U64(n),
                Value::String(s) => MapKey::String(s),
                _ => return Err(bad(format!("{what}: not a map key"))),
            };
            out.insert(key, scalar_from_lua(&value_field.kind(), item, what)?);
        }
        return Ok(Value::Map(out));
    }
    if field.is_list() {
        let t = table(v, what)?;
        let len = t.raw_len();
        let mut items = Vec::with_capacity(len);
        for i in 1..=len {
            let item: Lv = t.raw_get(i)?;
            items.push(scalar_from_lua(
                &field.kind(),
                item,
                &format!("{what}[{i}]"),
            )?);
        }
        return Ok(Value::List(items));
    }
    scalar_from_lua(&field.kind(), v, what)
}

fn table(v: Lv, what: &str) -> mlua::Result<Table> {
    match v {
        Lv::Table(t) => Ok(t),
        other => Err(bad(format!(
            "{what}: expected a table, got {}",
            other.type_name()
        ))),
    }
}

fn number(v: &Lv, what: &str) -> mlua::Result<f64> {
    match v {
        Lv::Integer(n) => Ok(*n as f64),
        Lv::Number(x) => Ok(*x),
        other => Err(bad(format!(
            "{what}: expected a number, got {}",
            other.type_name()
        ))),
    }
}

/// A whole number in `[lo, hi]`.
fn whole(v: &Lv, what: &str, lo: f64, hi: f64) -> mlua::Result<f64> {
    let x = number(v, what)?;
    if x.fract() != 0.0 || x < lo || x > hi {
        return Err(bad(format!("{what}: {x} is not a whole number in range")));
    }
    Ok(x)
}

fn scalar_from_lua(kind: &Kind, v: Lv, what: &str) -> mlua::Result<Value> {
    Ok(match kind {
        Kind::Bool => match v {
            Lv::Boolean(b) => Value::Bool(b),
            other => {
                return Err(bad(format!(
                    "{what}: expected a boolean, got {}",
                    other.type_name()
                )));
            }
        },
        Kind::Int32 | Kind::Sint32 | Kind::Sfixed32 => {
            Value::I32(whole(&v, what, f64::from(i32::MIN), f64::from(i32::MAX))? as i32)
        }
        Kind::Uint32 | Kind::Fixed32 => {
            Value::U32(whole(&v, what, 0.0, f64::from(u32::MAX))? as u32)
        }
        Kind::Int64 | Kind::Sint64 | Kind::Sfixed64 => {
            Value::I64(whole(&v, what, i64::MIN as f64, i64::MAX as f64)? as i64)
        }
        Kind::Uint64 | Kind::Fixed64 => Value::U64(whole(&v, what, 0.0, u64::MAX as f64)? as u64),
        Kind::Float => Value::F32(number(&v, what)? as f32),
        Kind::Double => Value::F64(number(&v, what)?),
        Kind::String => match v {
            Lv::String(s) => Value::String(s.to_str()?.to_string()),
            other => {
                return Err(bad(format!(
                    "{what}: expected a string, got {}",
                    other.type_name()
                )));
            }
        },
        Kind::Bytes => match v {
            Lv::String(s) => Value::Bytes(Bytes::from(s.as_bytes().to_vec())),
            Lv::Buffer(b) => Value::Bytes(Bytes::from(b.to_vec())),
            other => {
                return Err(bad(format!(
                    "{what}: expected a buffer or a string, got {}",
                    other.type_name()
                )));
            }
        },
        Kind::Enum(e) => match v {
            Lv::String(s) => Value::EnumNumber(enum_number(e, &s.to_str()?, what)?),
            other => {
                return Err(bad(format!(
                    "{what}: expected one of {}'s names, got {}",
                    e.name(),
                    other.type_name()
                )));
            }
        },
        Kind::Message(m) => Value::Message(message_from_lua(m, v, what)?),
    })
}

/// A call's or event's message from what a plugin would pass or get: a
/// message with exactly one field takes that field's value itself, as the
/// bindings hand a one-field reply to the plugin unwrapped.
pub fn encode_from_lua(desc: &MessageDescriptor, v: Lv, what: &str) -> mlua::Result<Vec<u8>> {
    let fields: Vec<FieldDescriptor> = desc.fields().collect();
    let msg = match fields.as_slice() {
        [] => DynamicMessage::new(desc.clone()),
        [only] => {
            let mut msg = DynamicMessage::new(desc.clone());
            if !v.is_nil() {
                let value = field_from_lua(only, v, what)?;
                msg.set_field(only, value);
            }
            msg
        }
        _ => message_from_lua(desc, v, what)?,
    };
    Ok(msg.encode_to_vec())
}
