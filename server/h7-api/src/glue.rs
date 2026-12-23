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
            .strip_prefix(BAD_ARGUMENT)
            .and_then(|rest| rest.strip_prefix(": "))
            .unwrap_or(&text);
        bad_argument(format!("{record}.{key}: {text}"))
    })
}

/// A Luau `JsonObject`.
#[derive(Debug, Clone, PartialEq)]
pub struct JsonObject(pub serde_json::Map<String, serde_json::Value>);

impl FromLua for JsonObject {
    fn from_lua(value: Value, lua: &Lua) -> mlua::Result<Self> {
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
