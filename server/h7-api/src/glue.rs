//! What the generated glue shares: the receiver check and the Json types.

use mlua::{FromLua, IntoLua, Lua, LuaSerdeExt, Value};

use crate::error::bad_argument;

/// Methods are called with a colon: `Tasks:Now()`, so the first argument
/// is the service's table.
pub fn receiver(this: &Value, service: &str, method: &str) -> mlua::Result<()> {
    if this.is_table() {
        Ok(())
    } else {
        Err(bad_argument(format!(
            "call {service}:{method} with a colon"
        )))
    }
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
