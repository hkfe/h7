//! JSON <-> Luau conversion rules.
//!
//! Rust to Luau: JSON `null` is `h7.null`, an array is a table carrying the
//! hidden array metatable (so an empty one stays an array, also after
//! `table.insert`), an object is a plain table.
//!
//! Luau to Rust: every key of a table is a string or an integer `>= 1`, else
//! the value is an error. A table is an array if its keys are exactly `1..n`
//! and it carries that metatable (`h7.json.array`) or `n > 0`; it is an object
//! if all its keys are strings, which includes `{}`; anything between (mixed
//! keys, holes, a tagged table with other keys) is an error instead of a
//! guess. Buffers, functions, threads, userdata, cycles, strings that are not
//! UTF-8 and more than 128 levels of nesting are errors, and so is a value
//! larger than `MAX_JSON_BYTES` once expanded (a table or string referenced
//! twice counts twice: mlua copies it twice). NaN and the infinities become
//! `null`.
//!
//! A trip through Luau is not value-identical for free-form JSON: `1.0`
//! comes back as `1`, and integers beyond 2^53 lose precision.

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;

use mlua::serde::de::Options;
use mlua::{Lua, LuaSerdeExt, Table, Value};

use crate::limits::{JSON_VALUE_BYTES, MAX_JSON_BYTES};

/// mlua's own limit for (de)serialization; deeper values are errors.
const MAX_DEPTH: usize = 128;

pub fn to_lua<T: serde::Serialize>(lua: &Lua, value: &T) -> mlua::Result<mlua::Value> {
    lua.to_value(value)
}

/// A JSON value returned from a host function as a Luau value.
pub struct JsonValue(pub serde_json::Value);

impl mlua::IntoLua for JsonValue {
    fn into_lua(self, lua: &Lua) -> mlua::Result<mlua::Value> {
        to_lua(lua, &self.0)
    }
}

pub fn from_lua<T: serde::de::DeserializeOwned>(
    lua: &Lua,
    value: mlua::Value,
) -> Result<T, String> {
    // mlua cannot be told these rules. By default it drops the `x` of
    // `{ 1, 2, x = 1 }` and the "c" of `{ [1] = "a", [3] = "c" }`; with its
    // `detect_mixed_tables` it pads the second with a null and turns `{}`
    // into an array. So the ambiguous tables are refused here first, and
    // what is left means the same to mlua's default rules as to ours.
    if let Value::Table(table) = &value {
        Walk::new(lua)?.size(table, 0)?;
    } else {
        add(0, flat_size(&value)?)?;
    }
    lua.from_value_with(value, Options::new())
        .map_err(|error| error.to_string())
}

/// Finds the tables that are neither an array nor an object, and measures
/// the value as mlua would expand it, before mlua builds any of it. Raw
/// access only: no metamethod of the plugin runs.
///
/// Every Luau value the walk holds takes one of mlua's reference slots (about
/// a million). It recurses inside `for_each`, so it holds the key and value
/// of one entry per level: O(depth) slots, never O(width). mlua's own
/// deserializer is the same. Where mlua only has a call that panics when no
/// slot is left (`Table::metatable`), the walk frees one of its own first.
struct Walk {
    /// The array metatable, by identity: it lives in the registry for as long
    /// as the state, so the pointer stays its own.
    array_metatable: *const c_void,
    /// A slot of the walk's own, given up just before `Table::metatable` so
    /// that mlua reuses it instead of growing its stack (that call panics if
    /// the stack cannot grow); the metatable then becomes the spare.
    spare: Option<Table>,
    /// The tables being walked, from the root down: meeting one again is a cycle.
    open: HashSet<*const c_void>,
    /// The tables already walked, with their expanded size: a table reachable
    /// twice is walked once, and counted twice.
    closed: HashMap<*const c_void, u64>,
}

/// What a value counts towards `MAX_JSON_BYTES`, without its tables; an
/// error for a value that has no JSON form. A buffer is refused rather than
/// measured: mlua copies it whole wherever it is referenced.
fn flat_size(value: &Value) -> Result<u64, String> {
    let more = match value {
        Value::String(text) => text.as_bytes().len() as u64,
        // An array of three numbers.
        Value::Vector(_) => 3 * JSON_VALUE_BYTES as u64,
        Value::Nil | Value::Boolean(_) | Value::Integer(_) | Value::Number(_) | Value::Table(_) => {
            0
        }
        // `h7.null`.
        Value::LightUserData(pointer) if pointer.0.is_null() => 0,
        other => return Err(format!("a {} cannot become JSON", other.type_name())),
    };
    Ok(JSON_VALUE_BYTES as u64 + more)
}

/// What a table key is: a string (an object key) or an array index.
enum Key {
    Name,
    Index(u64),
}

/// A string, or an integer `>= 1`; any other key is an error. mlua
/// deserializes keys like values, so a key that is a table, say, would be
/// expanded without being measured.
fn key_kind(key: &Value) -> Result<Key, String> {
    match key {
        Value::String(_) => Ok(Key::Name),
        Value::Integer(i) if *i >= 1 => Ok(Key::Index(i.unsigned_abs())),
        // The cast saturates; such an index is a hole anyway.
        Value::Number(n) if *n >= 1.0 && n.fract() == 0.0 => Ok(Key::Index(*n as u64)),
        Value::Integer(_) | Value::Number(_) => Err(format!(
            "a table key must be a string or an array index (1, 2, ...), not the number {}",
            key.to_string().unwrap_or_default()
        )),
        other => Err(format!(
            "a table key must be a string or an array index (1, 2, ...), not a {}",
            other.type_name()
        )),
    }
}

/// How the error of a value over `MAX_JSON_BYTES` begins.
pub const TOO_LARGE: &str = "the value is too large";

fn too_large() -> String {
    format!("{TOO_LARGE} (more than {MAX_JSON_BYTES} bytes once expanded)")
}

/// `total + more`, or the error once it passes the limit.
fn add(total: u64, more: u64) -> Result<u64, String> {
    let sum = total.saturating_add(more);
    if sum > MAX_JSON_BYTES as u64 {
        return Err(too_large());
    }
    Ok(sum)
}

/// What the walk has counted of one table so far.
#[derive(Default)]
struct Counts {
    keys: u64,
    /// Keys that are integers >= 1, and the largest of them.
    indexes: u64,
    largest: u64,
    size: u64,
}

impl Walk {
    fn new(lua: &Lua) -> Result<Walk, String> {
        // `Lua::array_metatable` takes its slot with the panicking call too:
        // a slot taken with a fallible one, then given up, is the one it gets.
        let slot = lua.create_table().map_err(|error| error.to_string())?;
        drop(slot);
        let array_metatable = lua.array_metatable();
        Ok(Walk {
            array_metatable: array_metatable.to_pointer(),
            spare: Some(array_metatable),
            open: HashSet::new(),
            closed: HashMap::new(),
        })
    }

    /// The expanded size of `table`; an error for a table that is not plain
    /// JSON, or once the size passes `MAX_JSON_BYTES`.
    fn size(&mut self, table: &Table, depth: usize) -> Result<u64, String> {
        let id = table.to_pointer();
        if let Some(size) = self.closed.get(&id) {
            return Ok(*size);
        }
        if depth >= MAX_DEPTH {
            return Err(format!(
                "the value is nested more than {MAX_DEPTH} levels deep"
            ));
        }
        if !self.open.insert(id) {
            return Err("the value contains itself".to_owned());
        }
        let mut counts = Counts {
            size: JSON_VALUE_BYTES as u64,
            ..Counts::default()
        };
        table
            .for_each(|key: Value, value: Value| {
                self.entry(key, value, depth, &mut counts)
                    .map_err(mlua::Error::runtime)
            })
            .map_err(|error| match error {
                mlua::Error::RuntimeError(message) => message,
                other => other.to_string(),
            })?;
        // An array is exactly its keys 1..n: tagged with the array metatable
        // (`h7.json.array`, or an array from Rust; then n may be 0), or not
        // tagged and n > 0. mlua would keep the sequence part of a tagged
        // table and drop the rest.
        if counts.indexes > 0 || self.is_tagged(table) {
            if counts.indexes != counts.keys {
                return Err("a table has both array and object keys".to_owned());
            }
            if counts.largest != counts.indexes {
                return Err("an array has holes (nil elements); use h7.null".to_owned());
            }
        }
        self.open.remove(&id);
        self.closed.insert(id, counts.size);
        Ok(counts.size)
    }

    /// Checks and counts one entry of a table at `depth`, walking its value
    /// now, while only this entry's key and value hold slots at this level.
    fn entry(
        &mut self,
        key: Value,
        value: Value,
        depth: usize,
        counts: &mut Counts,
    ) -> Result<(), String> {
        counts.keys += 1;
        if let Key::Index(index) = key_kind(&key)? {
            counts.indexes += 1;
            counts.largest = counts.largest.max(index);
        }
        counts.size = add(counts.size, flat_size(&key)?)?;
        drop(key);
        let value_size = match &value {
            Value::Table(nested) => self.size(nested, depth + 1)?,
            flat => flat_size(flat)?,
        };
        counts.size = add(counts.size, value_size)?;
        Ok(())
    }

    /// True if `table` carries the array metatable.
    fn is_tagged(&mut self, table: &Table) -> bool {
        if !table.has_metatable() {
            return false;
        }
        // `Table::metatable` takes the slot just freed rather than growing
        // mlua's stack, which it does with a call that panics when the stack
        // is full. It returns `Some` (the table has a metatable), which keeps
        // that slot as the next spare.
        self.spare = None;
        let metatable = table.metatable();
        let tagged = metatable.as_ref().map(Table::to_pointer) == Some(self.array_metatable);
        self.spare = metatable;
        tagged
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::test_util::{TestState, on_plugin_thread};
    use h7_protocol::event::{AgentEvent, NoticeLevel, ToolKind};
    use mlua::Value;
    use serde_json::{Value as Json, json};
    use std::time::Duration;

    const BUDGET: Duration = Duration::from_secs(10);

    /// Calls `source` (a chunk) with `args` and returns its first value.
    async fn eval(state: &TestState, source: &str, args: impl mlua::IntoLuaMulti) -> Value {
        let f = state.function(source);
        let mut values = state.call(&f, args, BUDGET).await.expect("the chunk runs");
        values.pop_front().unwrap_or(Value::Nil)
    }

    async fn json_of(state: &TestState, source: &str) -> Result<Json, String> {
        let value = eval(state, source, ()).await;
        from_lua::<Json>(&state.lua, value)
    }

    #[test]
    fn null_is_h7_null() {
        on_plugin_thread(|| async {
            let state = TestState::new();
            let event = to_lua(&state.lua, &json!({ "a": null, "list": [1, null] })).unwrap();
            let value = eval(
                &state,
                "local e = ... return e.a == h7.null and e.list[2] == h7.null and e.missing == nil",
                event,
            )
            .await;
            assert_eq!(value, Value::Boolean(true));
            assert_eq!(json_of(&state, "return h7.null").await, Ok(Json::Null));
            assert_eq!(json_of(&state, "return nil").await, Ok(Json::Null));
            assert_eq!(
                json_of(
                    &state,
                    "return { a = h7.null, list = h7.json.array({ 1, h7.null }) }"
                )
                .await,
                Ok(json!({ "a": null, "list": [1, null] }))
            );
        });
    }

    #[test]
    fn an_array_from_rust_stays_an_array() {
        on_plugin_thread(|| async {
            let state = TestState::new();
            for (start, source, expected) in [
                (
                    json!([]),
                    "local a = ... table.insert(a, 'x') return a",
                    json!(["x"]),
                ),
                (
                    json!([1, 2]),
                    "local a = ... table.insert(a, 3) return a",
                    json!([1, 2, 3]),
                ),
                (
                    json!([1]),
                    "local a = ... table.remove(a) return a",
                    json!([]),
                ),
                (json!([]), "return ...", json!([])),
            ] {
                let array = to_lua(&state.lua, &start).unwrap();
                let back = eval(&state, source, array).await;
                assert_eq!(from_lua::<Json>(&state.lua, back), Ok(expected), "{source}");
            }
        });
    }

    #[test]
    fn an_empty_table_is_an_object_unless_tagged() {
        on_plugin_thread(|| async {
            let state = TestState::new();
            assert_eq!(json_of(&state, "return {}").await, Ok(json!({})));
            assert_eq!(
                json_of(&state, "return h7.json.array({})").await,
                Ok(json!([]))
            );
            assert_eq!(
                json_of(&state, "return h7.json.array()").await,
                Ok(json!([]))
            );
            assert_eq!(json_of(&state, "return { 1, 2 }").await, Ok(json!([1, 2])));
            assert_eq!(
                json_of(&state, "return { list = {}, tagged = h7.json.array({}) }").await,
                Ok(json!({ "list": {}, "tagged": [] }))
            );
        });
    }

    #[test]
    fn ambiguous_and_unsupported_values_are_errors() {
        on_plugin_thread(|| async {
            let state = TestState::new();
            for source in [
                // Mixed, and sparse.
                "return { 1, 2, x = 1 }",
                "return { [1] = 'a', [3] = 'c' }",
                "return { nested = { { [1] = 'a', [3] = 'c' } } }",
                "return { 1, nil, 3 }",
                // A function value.
                "return { f = function() end }",
                "return print",
                // A numeric key in an object.
                "return { a = 1, [5] = 2 }",
                "return { [1.5] = 'x' }",
                "return { [0] = 'x' }",
                "return { [true] = 'x' }",
                // A cycle.
                "local t = {} t.me = t return t",
                "local a, b = {}, {} a.b = b b.a = a return { a }",
                // Not UTF-8.
                "return 'bad \\xff\\xfe bytes'",
                "return { ['\\xff'] = 1 }",
                // 200 levels.
                "local t = {} local c = t for i = 1, 200 do c.x = {} c = c.x end return t",
                "local t = {} local c = t for i = 1, 200 do c[1] = {} c = c[1] end return t",
            ] {
                let result = json_of(&state, source).await;
                assert!(result.is_err(), "{source} -> {result:?}");
            }
            // A shared table is not a cycle, and 100 levels are fine.
            assert_eq!(
                json_of(&state, "local s = { 1 } return { a = s, b = s }").await,
                Ok(json!({ "a": [1], "b": [1] }))
            );
            assert!(
                json_of(
                    &state,
                    "local t = {} local c = t for i = 1, 100 do c.x = {} c = c.x end return t"
                )
                .await
                .is_ok()
            );
        });
    }

    #[test]
    fn a_tagged_array_with_holes_is_an_error() {
        on_plugin_thread(|| async {
            let state = TestState::new();
            for source in [
                "return h7.json.array({ 1, nil, 3 })",
                "local a = h7.json.array({ 1, 2 }) a[4] = 4 return a",
                "local a = h7.json.array({ 1 }) a.x = 1 return a",
            ] {
                let result = json_of(&state, source).await;
                assert!(result.is_err(), "{source} -> {result:?}");
            }
        });
    }

    /// Shared subtrees are expanded by the conversion: a few kilobytes of
    /// Luau can stand for exabytes of JSON. Refused quickly, before any of it
    /// is built. In a child process: were it built, it would take the
    /// process down.
    #[test]
    fn a_value_that_expands_too_far_is_refused_quickly() {
        if !crate::test_util::in_child_process(
            "convert::tests::a_value_that_expands_too_far_is_refused_quickly",
        ) {
            return;
        }
        on_plugin_thread(|| async {
            let state = TestState::new();
            for source in [
                // A doubling tree: 2^21 leaves, then 2^60.
                "local t = { 1 } for i = 1, 21 do t = { t, t } end return t",
                "local t = { 1 } for i = 1, 60 do t = { t, t } end return t",
                // Many references to one big string: 200 MB, then 2 GB.
                "local s = string.rep('x', 1e6) local t = {} for i = 1, 200 do t[i] = s end return t",
                "local s = string.rep('x', 1e6) local t = {} for i = 1, 2000 do t[i] = s end return t",
                "local s = string.rep('x', 1e6) local t = {} for i = 1, 2000 do t['k' .. i] = s end return t",
            ] {
                let value = eval(&state, source, ()).await;
                let started = std::time::Instant::now();
                let result = from_lua::<Json>(&state.lua, value);
                let took = started.elapsed();
                let error = result.expect_err(source);
                assert!(error.contains("too large"), "{source}: {error}");
                assert!(took < Duration::from_secs(1), "{source}: {took:?}");
            }
            // The same through h7.json.encode.
            let values = state
                .run(
                    "local t = { 1 } for i = 1, 60 do t = { t, t } end \
                     local ok, e = pcall(h7.json.encode, t) \
                     return not ok and e.code == 'limit' and string.find(e.message, 'too large') ~= nil",
                    BUDGET,
                )
                .await
                .unwrap();
            assert_eq!(values.front(), Some(&Value::Boolean(true)));
            // Big but within the limit is fine.
            assert!(
                json_of(
                    &state,
                    "local s = string.rep('x', 1e6) local t = {} for i = 1, 4 do t[i] = s end return t"
                )
                .await
                .is_ok()
            );
        });
    }

    /// mlua deserializes table keys too, and copies buffers: a key that is a
    /// shared tree, or a buffer referenced many times, would expand without
    /// the walk measuring it. Through `AgentEvent`, whose internal tag makes
    /// serde buffer the whole map. In a child process: were the values
    /// built, they would take the process down.
    #[test]
    fn keys_and_buffers_cannot_carry_a_value_past_the_walk() {
        if !crate::test_util::in_child_process(
            "convert::tests::keys_and_buffers_cannot_carry_a_value_past_the_walk",
        ) {
            return;
        }
        on_plugin_thread(|| async {
            let state = TestState::new();
            const USAGE: &str = "type = 'usage', input_tokens = 1, output_tokens = 1";
            for (source, expected) in [
                // A doubling tree as a key: 2^60 nodes once expanded.
                (
                    format!("local t = {{ 1 }} for i = 1, 60 do t = {{ t, t }} end return {{ {USAGE}, [t] = 1 }}"),
                    "key",
                ),
                // A 32 MiB buffer referenced 2000 times: 64 GiB once copied.
                (
                    "local b = buffer.create(32 * 2^20) local e = { type = 'raw', backend = 'x', data = {} } \
                     for i = 1, 2000 do e.data[i] = b end return e"
                        .to_owned(),
                    "buffer",
                ),
                (
                    "return { type = 'raw', backend = 'x', data = buffer.create(16) }".to_owned(),
                    "buffer",
                ),
                (format!("return {{ {USAGE}, [buffer.create(16)] = 1 }}"), "key"),
                (format!("return {{ {USAGE}, [{{}}] = 1 }}"), "key"),
                (format!("return {{ {USAGE}, [1.5] = 1 }}"), "key"),
                (format!("return {{ {USAGE}, [true] = 1 }}"), "key"),
                (format!("return {{ {USAGE}, [0] = 1 }}"), "key"),
                (format!("return {{ {USAGE}, [-1] = 1 }}"), "key"),
                (format!("return {{ {USAGE}, [print] = 1 }}"), "key"),
            ] {
                let value = eval(&state, &source, ()).await;
                let started = std::time::Instant::now();
                let result = from_lua::<AgentEvent>(&state.lua, value);
                let took = started.elapsed();
                let error = result.expect_err(&source);
                assert!(error.contains(expected), "{source}: {error}");
                assert!(took < Duration::from_secs(1), "{source}: {took:?}");
            }
            // The same through h7.json.encode, and a buffer at the top.
            for source in [
                "return { [{}] = 1 }",
                "return { [1.5] = 1 }",
                "return { x = buffer.create(1) }",
                "return buffer.create(1)",
            ] {
                let result = json_of(&state, source).await;
                assert!(result.is_err(), "{source} -> {result:?}");
            }
            // Integer-valued keys stay array indexes.
            assert_eq!(
                json_of(&state, "return { [1.0] = 'a', [2] = 'b' }").await,
                Ok(json!(["a", "b"]))
            );
        });
    }

    /// The walk holds Luau references for the tables along one path, not for
    /// the elements of a wide table: mlua has about a million of them.
    #[test]
    fn a_wide_table_of_tables_converts() {
        on_plugin_thread(|| async {
            let state = TestState::new();
            let values = state
                .run(
                    "local a = {} for i = 1, 20000 do a[i] = {} end \
                     local ok, text = pcall(h7.json.encode, a) \
                     return ok and #text == 2 + 20000 * 3 - 1",
                    BUDGET,
                )
                .await
                .unwrap();
            assert_eq!(values.front(), Some(&Value::Boolean(true)));
            let value = eval(
                &state,
                "local e = { type = 'raw', backend = 'x', data = {} } \
                 for i = 1, 20000 do e.data[i] = {} end return e",
                (),
            )
            .await;
            match from_lua::<AgentEvent>(&state.lua, value) {
                Ok(AgentEvent::Raw { data, .. }) => {
                    assert_eq!(data.as_array().map(Vec::len), Some(20000));
                }
                other => panic!("{other:?}"),
            }
        });
    }

    /// Takes every reference slot mlua has (its auxiliary stack, up to
    /// `LUAI_MAXCSTACK`, a million with the vendored Luau) but about `free`:
    /// so that a test can reach the limit with a small value. Dropping the
    /// result gives them back.
    fn take_slots(lua: &mlua::Lua, free: usize) -> Vec<Value> {
        let anchor = lua.create_table().unwrap();
        anchor.raw_set(1, lua.create_table().unwrap()).unwrap();
        let mut held = Vec::new();
        // Each read is a new slot, until the stack cannot grow.
        while let Ok(value) = anchor.raw_get::<Value>(1) {
            held.push(value);
        }
        assert!(held.len() > free, "{} slots", held.len());
        held.truncate(held.len() - free);
        held
    }

    /// With about 8,000 reference slots left, a tagged array of tables whose
    /// width sweeps past them neither panics the host nor poisons the state:
    /// the walk holds a slot per level, not per element.
    #[test]
    fn widths_around_the_reference_limit_do_not_panic() {
        on_plugin_thread(|| async {
            // The slots taken are about 16 MiB of Luau heap.
            let state = TestState::with(256 * 1024 * 1024, |_| Ok(()));
            let held = take_slots(&state.lua, 8000);
            let values = state
                .run(
                    "local failed = 0 \
                     for n = 7800, 8100 do \
                       local a = h7.json.array({}) for i = 1, n do a[i] = {} end \
                       if not pcall(h7.json.encode, a) then failed += 1 end \
                     end \
                     return failed",
                    Duration::from_secs(50),
                )
                .await
                .unwrap();
            assert_eq!(crate::test_util::first_i64(&values), Some(0));
            // Still usable.
            assert_eq!(
                json_of(
                    &state,
                    "return h7.json.decode(h7.json.encode({ 1, { a = 2 } }))"
                )
                .await,
                Ok(json!([1, { "a": 2 }]))
            );

            let build = state.function(
                "local n = ... local e = { type = 'raw', backend = 'x', data = h7.json.array({}) } \
                 for i = 1, n do e.data[i] = {} end return e",
            );
            for n in 7800..=8100 {
                let mut values = state.call(&build, n, BUDGET).await.unwrap();
                let value = values.pop_front().unwrap();
                match from_lua::<AgentEvent>(&state.lua, value) {
                    Ok(AgentEvent::Raw { data, .. }) => {
                        assert_eq!(data.as_array().map(Vec::len), Some(n), "{n}");
                    }
                    other => panic!("{n}: {other:?}"),
                }
            }
            drop(held);
            assert_eq!(
                json_of(&state, "return { ok = true }").await,
                Ok(json!({ "ok": true }))
            );
        });
    }

    /// With no slot or only a few left, the conversion fails or succeeds; it
    /// never reaches a panicking mlua call.
    #[test]
    fn a_conversion_without_free_slots_is_an_error_not_a_panic() {
        on_plugin_thread(|| async {
            let state = TestState::new();
            let value = eval(
                &state,
                "return { type = 'raw', backend = 'x', data = { \
                   list = h7.json.array({ {}, h7.json.array({}), { a = 'b' } }), \
                   n = 1, s = 'text', o = { { 1 } } } }",
                (),
            )
            .await;
            let mut held = take_slots(&state.lua, 0);
            let mut converted = false;
            for free in 0..64 {
                let event = from_lua::<AgentEvent>(&state.lua, value.clone());
                let json = from_lua::<Json>(&state.lua, value.clone());
                assert!(
                    matches!(event, Ok(AgentEvent::Raw { .. }) | Err(_)),
                    "{free}"
                );
                if let Ok(json) = json {
                    assert_eq!(
                        json["data"]["list"],
                        json!([{}, [], { "a": "b" }]),
                        "{free}"
                    );
                    converted = true;
                }
                // One more slot free.
                held.pop();
            }
            drop(held);
            assert!(converted, "64 free slots are enough");
            assert_eq!(
                json_of(&state, "return h7.json.array({ {} })").await,
                Ok(json!([{}]))
            );
        });
    }

    #[test]
    fn numbers_follow_json() {
        on_plugin_thread(|| async {
            let state = TestState::new();
            assert_eq!(json_of(&state, "return 0/0").await, Ok(Json::Null));
            assert_eq!(
                json_of(&state, "return { n = 0/0 }").await,
                Ok(json!({ "n": null }))
            );
            // 1.0 becomes the integer 1, in both directions.
            let back = eval(
                &state,
                "return ...",
                to_lua(&state.lua, &json!(1.0)).unwrap(),
            )
            .await;
            let back = from_lua::<Json>(&state.lua, back).unwrap();
            assert_eq!(back.to_string(), "1");
            assert_eq!(
                json_of(&state, "return 1.0").await.unwrap().to_string(),
                "1"
            );
            assert_eq!(json_of(&state, "return 1.5").await, Ok(json!(1.5)));
        });
    }

    fn every_variant() -> Vec<AgentEvent> {
        // Payload numbers are integer-valued: a free-form 2.0 would come back as 2.
        let payload = json!({ "path": "a.rs", "lines": [1, 2, 3], "opts": {}, "none": null, "deep": [[], [{}]] });
        vec![
            AgentEvent::SessionStarted {
                backend: "claude".into(),
                model: Some("m".into()),
                backend_session_id: None,
            },
            AgentEvent::UserMessage {
                text: "hi".into(),
                turn: Some(3),
            },
            AgentEvent::UserMessage {
                text: String::new(),
                turn: None,
            },
            AgentEvent::AssistantText {
                text: "héllo \u{1F600}".into(),
                partial: true,
            },
            AgentEvent::ToolCall {
                id: "t1".into(),
                name: "read".into(),
                kind: ToolKind::Read,
                input: payload.clone(),
            },
            AgentEvent::ToolResult {
                id: "t1".into(),
                output: json!("text"),
                is_error: false,
            },
            AgentEvent::ToolResult {
                id: "t2".into(),
                output: json!([]),
                is_error: true,
            },
            AgentEvent::ApprovalRequested {
                id: "a1".into(),
                tool: "write".into(),
                kind: ToolKind::Edit,
                input: payload.clone(),
            },
            AgentEvent::ApprovalResolved {
                id: "a1".into(),
                approved: true,
            },
            AgentEvent::Usage {
                input_tokens: 12,
                output_tokens: 3_000_000_000,
                cost_usd: Some(0.25),
                context_tokens: None,
                context_window: None,
            },
            AgentEvent::Usage {
                input_tokens: 0,
                output_tokens: 0,
                cost_usd: None,
                context_tokens: None,
                context_window: None,
            },
            AgentEvent::TurnCompleted {
                is_error: false,
                result: Some("done".into()),
                turn: Some(3),
            },
            AgentEvent::TurnCompleted {
                is_error: true,
                result: None,
                turn: None,
            },
            AgentEvent::BackendError {
                message: "oops".into(),
            },
            AgentEvent::SessionExited { code: Some(-1) },
            AgentEvent::SessionExited { code: None },
            AgentEvent::Raw {
                backend: "claude".into(),
                data: payload,
            },
            AgentEvent::Raw {
                backend: "claude".into(),
                data: Json::Null,
            },
            AgentEvent::Notice {
                level: NoticeLevel::Warn,
                text: "plugin slow".into(),
            },
            AgentEvent::Notice {
                level: NoticeLevel::Info,
                text: String::new(),
            },
            AgentEvent::Unknown,
        ]
    }

    #[test]
    fn every_agent_event_survives_a_trip_through_luau() {
        on_plugin_thread(|| async {
            let state = TestState::new();
            let identity = state.function("local event = ... return event");
            for event in every_variant() {
                let value = to_lua(&state.lua, &event).unwrap();
                let mut values = state.call(&identity, value, BUDGET).await.unwrap();
                let back = from_lua::<AgentEvent>(&state.lua, values.pop_front().unwrap());
                assert_eq!(back.as_ref(), Ok(&event));
            }
        });
    }

    #[test]
    fn a_table_that_is_not_an_event_says_why() {
        on_plugin_thread(|| async {
            let state = TestState::new();
            let value = eval(&state, "return { text = 'x', partial = false }", ()).await;
            let error = from_lua::<AgentEvent>(&state.lua, value).unwrap_err();
            assert!(error.contains("type"), "{error}");
            let value = eval(
                &state,
                "return { type = 'assistant_text', partial = false }",
                (),
            )
            .await;
            let error = from_lua::<AgentEvent>(&state.lua, value).unwrap_err();
            assert!(error.contains("text"), "{error}");
        });
    }
}
