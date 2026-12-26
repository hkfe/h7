//! What the generated glue shares: the receiver check and the Json types.

use mlua::{FromLua, IntoLua, Lua, LuaSerdeExt, Table, Value};

use crate::error::{BAD_ARGUMENT, bad_argument};

/// Methods are called with a colon: `Tasks:Now()`, so the first argument
/// is the service's own table, `handle` (its `to_pointer`). Any other
/// value, even another table, is a dot call.
pub fn receiver(this: &Value, handle: usize, service: &str, method: &str) -> mlua::Result<()> {
    if this.is_table() && this.to_pointer() as usize == handle {
        Ok(())
    } else {
        Err(colon(service, method))
    }
}

/// The error for a dot call: `call Tasks:Now with a colon`.
pub fn colon(service: &str, method: &str) -> mlua::Error {
    bad_argument(format!("call {service}:{method} with a colon"))
}

/// A record's field: a missing or wrongly typed one is an
/// `h7/bad_argument` that names it, `Note.Title: ...`.
pub fn field<T: FromLua>(table: &Table, record: &str, key: &str) -> mlua::Result<T> {
    table.get(key).map_err(|err| {
        let text = match &err {
            mlua::Error::RuntimeError(text) => text.clone(),
            other => other.to_string(),
        };
        let text = text
            .strip_prefix(BAD_ARGUMENT.as_str())
            .and_then(|rest| rest.strip_prefix(": "))
            .unwrap_or(&text);
        bad_argument(format!("{record}.{key}: {text}"))
    })
}

/// How many table entries one conversion of a Lua value to JSON may
/// walk. The conversion runs in Rust, where the budget cannot stop it:
/// 3 million entries took a second.
pub const JSON_ENTRIES: usize = 1 << 18;

/// Refuses a value with more than [`JSON_ENTRIES`] table entries, before
/// `from_value` converts it. A table reached twice counts twice, as the
/// conversion walks it twice. A table that holds itself, or one nested
/// deeper than the conversion's own limit, is not walked further: the
/// conversion refuses it with its own error.
pub fn check_json_size(value: &Value) -> mlua::Result<()> {
    fn walk(
        value: &Value,
        left: &mut usize,
        path: &mut Vec<*const std::ffi::c_void>,
    ) -> mlua::Result<()> {
        let Value::Table(table) = value else {
            return Ok(());
        };
        let at = table.to_pointer();
        if path.len() >= DEPTH || path.contains(&at) {
            return Ok(());
        }
        path.push(at);
        table.for_each(|_: Value, value: Value| {
            if *left == 0 {
                return Err(bad_argument(format!(
                    "more than {JSON_ENTRIES} entries, too many to convert to JSON"
                )));
            }
            *left -= 1;
            walk(&value, left, path)
        })?;
        path.pop();
        Ok(())
    }
    /// mlua's `recursion_limit`.
    const DEPTH: usize = 128;
    let mut left = JSON_ENTRIES;
    walk(value, &mut left, &mut Vec::new())
}

/// A Luau `JsonObject`.
#[derive(Debug, Clone, PartialEq)]
pub struct JsonObject(pub serde_json::Map<String, serde_json::Value>);

impl FromLua for JsonObject {
    fn from_lua(value: Value, lua: &Lua) -> mlua::Result<Self> {
        check_json_size(&value)?;
        lua.from_value(value)
            .map(JsonObject)
            .map_err(|err| bad_argument(format!("not a JSON object: {err}")))
    }
}

impl IntoLua for JsonObject {
    fn into_lua(self, lua: &Lua) -> mlua::Result<Value> {
        lua.to_value(&self.0)
    }
}

/// A Luau `Json` value.
#[derive(Debug, Clone, PartialEq)]
pub struct Json(pub serde_json::Value);

impl FromLua for Json {
    fn from_lua(value: Value, lua: &Lua) -> mlua::Result<Self> {
        check_json_size(&value)?;
        lua.from_value(value)
            .map(Json)
            .map_err(|err| bad_argument(format!("not a JSON value: {err}")))
    }
}

impl IntoLua for Json {
    fn into_lua(self, lua: &Lua) -> mlua::Result<Value> {
        lua.to_value(&self.0)
    }
}
