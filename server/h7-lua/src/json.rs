//! The strict JSON codec every new API uses: the store, `h7.http`'s
//! `:json()`, bus payloads and export data.
//!
//! - JSON `null` is `h7.null`, never `nil`, so an array keeps its holes
//!   and an object its keys.
//! - A table is an array when `h7.array` marked it, or when its keys are
//!   exactly `1..n`; an empty table is `{}` unless marked. A table with
//!   string keys is an object. Any other table fails.
//! - Functions, userdata other than `h7.null`, threads, cycles, NaN,
//!   infinities and strings that are not UTF-8 fail, with the path of the
//!   value that failed (`a.b[3]`).
//!
//! The older conversion of events into Lua (`to_lua`, where `null` is
//! `nil`) is not this codec and does not change.

use std::collections::HashSet;
use std::fmt;

use mlua::{Lua, LuaSerdeExt, Result, Table, Value};
use serde_json::{Map, Number, Value as Json};

/// How deep tables may nest.
pub const MAX_DEPTH: usize = 128;
/// The most values one encoding holds, counted as it expands: a table
/// shared many times counts each time.
pub const MAX_NODES: usize = 1_000_000;
/// The most string bytes one encoding holds, counted the same way.
pub const MAX_BYTES: usize = 64 * 1024 * 1024;

/// Tables `h7.array` marked (or that came from a JSON array), weakly held.
const ARRAYS: &str = "h7.json.arrays";

/// Why a value could not be encoded, and where.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodeError {
    /// Where in the value: `""` for the value itself, else `a.b[3]`.
    pub path: String,
    pub reason: String,
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.path.is_empty() {
            write!(f, "{}", self.reason)
        } else {
            write!(f, "{} at {}", self.reason, self.path)
        }
    }
}

impl EncodeError {
    /// The error as a value with `code`, `details.path` set.
    pub fn to_h7(&self, code: crate::error::Code) -> crate::error::H7Error {
        crate::error::H7Error::new(code, self.to_string()).detail("path", self.path.as_str())
    }
}

fn arrays(lua: &Lua) -> Result<Table> {
    if let Some(table) = lua.named_registry_value::<Option<Table>>(ARRAYS)? {
        return Ok(table);
    }
    let table = lua.create_table()?;
    let meta = lua.create_table()?;
    meta.raw_set("__mode", "k")?;
    table.set_metatable(Some(meta))?;
    lua.set_named_registry_value(ARRAYS, &table)?;
    Ok(table)
}

/// Marks `table` as a JSON array, so that it encodes as `[]` even empty.
pub fn mark_array(lua: &Lua, table: &Table) -> Result<()> {
    arrays(lua)?.raw_set(table, true)
}

/// Whether `table` was marked as a JSON array.
pub fn is_marked(lua: &Lua, table: &Table) -> Result<bool> {
    arrays(lua)?
        .raw_get::<Option<bool>>(table)
        .map(|b| b == Some(true))
}

/// `h7.null`: the JSON null.
pub fn null(lua: &Lua) -> Value {
    lua.null()
}

fn is_null(value: &Value) -> bool {
    matches!(value, Value::LightUserData(ud) if ud.0.is_null())
}

/// Encodes a Lua value. `nil` and `h7.null` are `null`.
pub fn encode(lua: &Lua, value: &Value) -> std::result::Result<Json, EncodeError> {
    encode_with_depth(lua, value, MAX_DEPTH)
}

/// As [`encode`], leaving room for a containing document when reading
/// the value back.
pub(crate) fn encode_with_depth(
    lua: &Lua,
    value: &Value,
    max_depth: usize,
) -> std::result::Result<Json, EncodeError> {
    let arrays = arrays(lua).map_err(|e| EncodeError {
        path: String::new(),
        reason: e.to_string(),
    })?;
    let mut encoder = Encoder {
        arrays,
        max_depth,
        path: Vec::new(),
        open: HashSet::new(),
        nodes: 0,
        bytes: 0,
    };
    encoder.value(value)
}

enum Step {
    Key(String),
    Index(usize),
}

struct Encoder {
    arrays: Table,
    max_depth: usize,
    path: Vec<Step>,
    /// The tables being encoded, outermost first: one seen again is a cycle.
    open: HashSet<usize>,
    /// Values and string bytes so far (see [`MAX_NODES`], [`MAX_BYTES`]).
    nodes: usize,
    bytes: usize,
}

impl Encoder {
    fn fail(&self, reason: impl Into<String>) -> EncodeError {
        let mut path = String::new();
        for step in &self.path {
            match step {
                Step::Key(key) => {
                    if !path.is_empty() {
                        path.push('.');
                    }
                    path.push_str(key);
                }
                Step::Index(i) => {
                    path.push('[');
                    path.push_str(&i.to_string());
                    path.push(']');
                }
            }
        }
        EncodeError {
            path,
            reason: reason.into(),
        }
    }

    fn value(&mut self, value: &Value) -> std::result::Result<Json, EncodeError> {
        self.nodes += 1;
        if self.nodes > MAX_NODES {
            return Err(self.fail(format!("more than {MAX_NODES} values")));
        }
        match value {
            Value::Nil => Ok(Json::Null),
            v if is_null(v) => Ok(Json::Null),
            Value::Boolean(b) => Ok(Json::Bool(*b)),
            Value::Integer(i) => Ok(Json::Number(Number::from(*i))),
            Value::Number(n) => self.number(*n),
            Value::String(s) => match s.to_str() {
                Ok(s) => {
                    self.bytes += s.len();
                    if self.bytes > MAX_BYTES {
                        return Err(self.fail(format!("more than {MAX_BYTES} bytes of text")));
                    }
                    Ok(Json::String(s.to_string()))
                }
                Err(_) => Err(self.fail("a string that is not UTF-8")),
            },
            Value::Table(t) => self.table(t),
            other => Err(self.fail(format!("a {} cannot be JSON", other.type_name()))),
        }
    }

    fn number(&self, n: f64) -> std::result::Result<Json, EncodeError> {
        if !n.is_finite() {
            return Err(self.fail("NaN or an infinity cannot be JSON"));
        }
        // Whole numbers stay whole: 3, not 3.0.
        if n.fract() == 0.0 && n.abs() < 9_007_199_254_740_992.0 {
            return Ok(Json::Number(Number::from(n as i64)));
        }
        Number::from_f64(n)
            .map(Json::Number)
            .ok_or_else(|| self.fail("a number that cannot be JSON"))
    }

    fn table(&mut self, table: &Table) -> std::result::Result<Json, EncodeError> {
        if self.path.len() >= self.max_depth {
            return Err(self.fail(format!("tables nested deeper than {}", self.max_depth)));
        }
        let pointer = table.to_pointer() as usize;
        if !self.open.insert(pointer) {
            return Err(self.fail("a table that contains itself"));
        }
        let result = self.table_inner(table);
        self.open.remove(&pointer);
        result
    }

    fn table_inner(&mut self, table: &Table) -> std::result::Result<Json, EncodeError> {
        let marked = (self.arrays.raw_get::<Option<bool>>(table))
            .map_err(|e| self.fail(e.to_string()))?
            == Some(true);
        let mut entries: Vec<(Value, Value)> = Vec::new();
        for pair in table.pairs::<Value, Value>() {
            entries.push(pair.map_err(|e| self.fail(e.to_string()))?);
        }
        if entries.is_empty() {
            return Ok(if marked {
                Json::Array(Vec::new())
            } else {
                Json::Object(Map::new())
            });
        }
        let index = |key: &Value| -> Option<usize> {
            match key {
                Value::Integer(i) if *i >= 1 => usize::try_from(*i).ok(),
                Value::Number(n) if n.fract() == 0.0 && *n >= 1.0 && *n < 9e15 => Some(*n as usize),
                _ => None,
            }
        };
        let all_strings = entries.iter().all(|(k, _)| matches!(k, Value::String(_)));
        let indices: Option<Vec<usize>> = entries.iter().map(|(k, _)| index(k)).collect();
        if let Some(indices) = indices {
            let n = entries.len();
            if indices.iter().any(|&i| i > n) {
                return Err(self.fail("an array with holes; put h7.null where a value is missing"));
            }
            let mut items: Vec<Option<Json>> = vec![None; n];
            let mut order: Vec<(usize, Value)> = indices
                .into_iter()
                .zip(entries.into_iter().map(|(_, v)| v))
                .collect();
            order.sort_by_key(|(i, _)| *i);
            for (i, value) in order {
                self.path.push(Step::Index(i));
                let item = self.value(&value)?;
                self.path.pop();
                items[i - 1] = Some(item);
            }
            return Ok(Json::Array(
                items.into_iter().map(|v| v.unwrap_or(Json::Null)).collect(),
            ));
        }
        if marked {
            return Err(self.fail("a table marked with h7.array has keys other than 1..n"));
        }
        if !all_strings {
            return Err(
                self.fail("a table with both string and number keys, or keys that are neither")
            );
        }
        let mut map = Map::new();
        for (key, value) in entries {
            let Value::String(key) = key else { continue };
            let Ok(key) = key.to_str().map(|k| k.to_string()) else {
                return Err(self.fail("a key that is not UTF-8"));
            };
            self.bytes += key.len();
            if self.bytes > MAX_BYTES {
                return Err(self.fail(format!("more than {MAX_BYTES} bytes of text")));
            }
            self.path.push(Step::Key(key.clone()));
            let item = self.value(&value)?;
            self.path.pop();
            map.insert(key, item);
        }
        Ok(Json::Object(map))
    }
}

/// Decodes JSON into a fresh Lua value: `null` is `h7.null`, arrays are
/// marked so that they encode as arrays again.
pub fn decode(lua: &Lua, json: &Json) -> Result<Value> {
    let arrays = arrays(lua)?;
    decode_with(lua, &arrays, json)
}

fn decode_with(lua: &Lua, arrays: &Table, json: &Json) -> Result<Value> {
    Ok(match json {
        Json::Null => lua.null(),
        Json::Bool(b) => Value::Boolean(*b),
        Json::Number(n) => match n.as_i64() {
            Some(i) => Value::Integer(i),
            None => Value::Number(n.as_f64().unwrap_or(f64::NAN)),
        },
        Json::String(s) => Value::String(lua.create_string(s)?),
        Json::Array(items) => {
            let table = lua.create_table_with_capacity(items.len(), 0)?;
            for (i, item) in items.iter().enumerate() {
                table.raw_set(i + 1, decode_with(lua, arrays, item)?)?;
            }
            arrays.raw_set(&table, true)?;
            Value::Table(table)
        }
        Json::Object(map) => {
            let table = lua.create_table_with_capacity(0, map.len())?;
            for (key, item) in map {
                table.raw_set(key.as_str(), decode_with(lua, arrays, item)?)?;
            }
            Value::Table(table)
        }
    })
}

/// A deep copy of `value` through JSON: what crosses between plugins.
pub fn copy(lua: &Lua, value: &Value) -> std::result::Result<Value, EncodeError> {
    let json = encode(lua, value)?;
    decode(lua, &json).map_err(|e| EncodeError {
        path: String::new(),
        reason: e.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn lua() -> Lua {
        let lua = Lua::new();
        let h7 = lua.create_table().unwrap();
        h7.set("null", null(&lua)).unwrap();
        h7.set(
            "array",
            lua.create_function(|lua, t: Option<Table>| {
                let t = match t {
                    Some(t) => t,
                    None => lua.create_table()?,
                };
                mark_array(lua, &t)?;
                Ok(t)
            })
            .unwrap(),
        )
        .unwrap();
        lua.globals().set("h7", h7).unwrap();
        lua
    }

    fn enc(lua: &Lua, code: &str) -> std::result::Result<Json, EncodeError> {
        let value: Value = lua.load(code).eval().unwrap();
        encode(lua, &value)
    }

    #[test]
    fn scalars() {
        let lua = lua();
        assert_eq!(enc(&lua, "return nil").unwrap(), json!(null));
        assert_eq!(enc(&lua, "return h7.null").unwrap(), json!(null));
        assert_eq!(enc(&lua, "return true").unwrap(), json!(true));
        assert_eq!(enc(&lua, "return 3").unwrap(), json!(3));
        assert_eq!(enc(&lua, "return -2.5").unwrap(), json!(-2.5));
        assert_eq!(enc(&lua, "return 'hé'").unwrap(), json!("hé"));
    }

    #[test]
    fn tables() {
        let lua = lua();
        assert_eq!(enc(&lua, "return {}").unwrap(), json!({}));
        assert_eq!(enc(&lua, "return h7.array()").unwrap(), json!([]));
        assert_eq!(enc(&lua, "return h7.array({})").unwrap(), json!([]));
        assert_eq!(enc(&lua, "return {1, 2, 3}").unwrap(), json!([1, 2, 3]));
        assert_eq!(
            enc(&lua, "return {1, h7.null, 3}").unwrap(),
            json!([1, null, 3])
        );
        assert_eq!(
            enc(&lua, "return {a = 1, b = {c = h7.null, d = {true}}}").unwrap(),
            json!({"a": 1, "b": {"c": null, "d": [true]}})
        );
        assert_eq!(
            enc(&lua, "return h7.array({'x', 'y'})").unwrap(),
            json!(["x", "y"])
        );
    }

    #[test]
    fn failures_name_their_path() {
        let lua = lua();
        let fails = |code: &str, path: &str| {
            let e = enc(&lua, code).unwrap_err();
            assert_eq!(e.path, path, "{code}: {e}");
        };
        fails("return {a = {b = {1, 2, print}}}", "a.b[3]");
        fails("return {a = 0/0}", "a");
        fails("return {a = math.huge}", "a");
        fails("return {1, 2, [4] = 4}", "");
        fails("return {1, x = 2}", "");
        fails("return {[true] = 1}", "");
        fails("return {[1.5] = 1}", "");
        fails("local t = {}; t.self = t; return {t = t}", "t.self");
        fails("return {co = coroutine.create(function() end)}", "co");
        fails("local t = h7.array(); t.x = 1; return t", "");
    }

    #[test]
    fn deep_nesting_fails() {
        let lua = lua();
        let e = enc(
            &lua,
            "local t = {} ; local r = t; for i = 1, 200 do t.x = {}; t = t.x end; return r",
        )
        .unwrap_err();
        assert!(e.reason.contains("deeper"), "{e}");
    }

    #[test]
    fn a_shared_table_that_expands_too_far_fails() {
        let lua = lua();
        let e = enc(
            &lua,
            "local t = {1}; for i = 1, 25 do t = {t, t} end; return {data = t}",
        )
        .unwrap_err();
        assert!(e.reason.contains("values"), "{e}");
    }

    #[test]
    fn shared_tables_are_not_cycles() {
        let lua = lua();
        assert_eq!(
            enc(&lua, "local s = {1}; return {a = s, b = s}").unwrap(),
            json!({"a": [1], "b": [1]})
        );
    }

    #[test]
    fn round_trip_every_shape() {
        let lua = lua();
        for value in [
            json!(null),
            json!(true),
            json!(0),
            json!(-7),
            json!(1.25),
            json!("text"),
            json!([]),
            json!({}),
            json!([null, null]),
            json!([1, null, 3]),
            json!({"a": null, "b": [], "c": {}}),
            json!({"nested": [{"x": [[]]}, {"y": {}}]}),
            json!(9_007_199_254_740_991_i64),
        ] {
            let lua_value = decode(&lua, &value).unwrap();
            assert_eq!(encode(&lua, &lua_value).unwrap(), value);
        }
    }

    #[test]
    fn null_decodes_to_h7_null_not_nil() {
        let lua = lua();
        let value = decode(&lua, &json!({"a": null, "list": [null, 2]})).unwrap();
        lua.globals().set("v", value).unwrap();
        let (has_a, null_eq, len): (bool, bool, i64) = lua
            .load("return v.a ~= nil, v.a == h7.null, #v.list")
            .eval()
            .unwrap();
        assert!(has_a);
        assert!(null_eq);
        assert_eq!(len, 2);
    }

    #[test]
    fn copy_is_deep() {
        let lua = lua();
        let original: Table = lua.load("return {a = {1, 2}}").eval().unwrap();
        let Value::Table(copied) = copy(&lua, &Value::Table(original.clone())).unwrap() else {
            panic!("not a table")
        };
        let inner: Table = copied.get("a").unwrap();
        inner.set(1, 99).unwrap();
        let first: i64 = original.get::<Table>("a").unwrap().get(1).unwrap();
        assert_eq!(first, 1);
    }
}
