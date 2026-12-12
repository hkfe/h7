//! JSON <-> Luau conversion rules.
//!
//! Rust to Luau: JSON `null` is `h7.null`, an array is a table carrying the
//! hidden array metatable (so an empty one stays an array, also after
//! `table.insert`), an object is a plain table.
//!
//! Luau to Rust: a table is an array if it carries that metatable
//! (`h7.json.array`) or if its keys are exactly `1..n` with `n > 0`; it is an
//! object if all its keys are strings, which includes `{}`; anything between
//! (mixed keys, holes) is an error instead of a guess. Functions, cycles,
//! strings that are not UTF-8 and more than 128 levels of nesting are errors.
//! NaN and the infinities become `null`.
//!
//! A trip through Luau is not value-identical for free-form JSON: `1.0`
//! comes back as `1`, and integers beyond 2^53 lose precision.

use std::collections::HashSet;
use std::ffi::c_void;

use mlua::serde::de::Options;
use mlua::{Lua, LuaSerdeExt, Table, Value};

/// mlua's own limit for (de)serialization; deeper values are errors.
const MAX_DEPTH: usize = 128;

pub fn to_lua<T: serde::Serialize>(lua: &Lua, value: &T) -> mlua::Result<mlua::Value> {
    lua.to_value(value)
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
    let array_metatable = lua.array_metatable();
    let mut walk = Walk {
        array_metatable: &array_metatable,
        open: HashSet::new(),
        closed: HashSet::new(),
    };
    walk.check(&value, 0)?;
    lua.from_value_with(value, Options::new())
        .map_err(|error| error.to_string())
}

/// Finds the tables that are neither an array nor an object. Raw access
/// only: no metamethod of the plugin runs.
struct Walk<'a> {
    array_metatable: &'a Table,
    /// The tables being walked, from the root down: meeting one again is a cycle.
    open: HashSet<*const c_void>,
    /// The tables already walked: a table reachable twice is walked once.
    closed: HashSet<*const c_void>,
}

impl Walk<'_> {
    fn check(&mut self, value: &Value, depth: usize) -> Result<(), String> {
        let Value::Table(table) = value else {
            return Ok(());
        };
        let id = table.to_pointer();
        if self.closed.contains(&id) {
            return Ok(());
        }
        if depth >= MAX_DEPTH {
            return Err(format!(
                "the value is nested more than {MAX_DEPTH} levels deep"
            ));
        }
        if !self.open.insert(id) {
            return Err("the value contains itself".to_owned());
        }
        // (count of keys, count of keys that are integers >= 1, the largest of those)
        let (mut keys, mut indexes, mut largest) = (0u64, 0u64, 0u64);
        let mut nested = Vec::new();
        table
            .for_each(|key: Value, value: Value| {
                keys += 1;
                let index = match key {
                    Value::Integer(i) if i >= 1 => Some(i.unsigned_abs()),
                    // The cast saturates; such an index is a hole anyway.
                    Value::Number(n) if n >= 1.0 && n.fract() == 0.0 => Some(n as u64),
                    _ => None,
                };
                if let Some(index) = index {
                    indexes += 1;
                    largest = largest.max(index);
                }
                if matches!(value, Value::Table(_)) {
                    nested.push(value);
                }
                Ok(())
            })
            .map_err(|error| error.to_string())?;
        // A table with the array metatable is an array of its sequence part,
        // whatever else it holds: that is mlua's rule for values from Rust.
        if table.metatable().as_ref() != Some(self.array_metatable) && indexes > 0 {
            if indexes != keys {
                return Err("a table has both array and object keys".to_owned());
            }
            if largest != indexes {
                return Err("an array has holes (nil elements); use h7.null".to_owned());
            }
        }
        for value in &nested {
            self.check(value, depth + 1)?;
        }
        self.open.remove(&id);
        self.closed.insert(id);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::test_util::{TestState, on_plugin_thread};
    use h7_protocol::event::AgentEvent;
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
            },
            AgentEvent::Usage {
                input_tokens: 0,
                output_tokens: 0,
                cost_usd: None,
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
