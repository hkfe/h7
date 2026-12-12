//! The Luau prelude and the one way plugin functions are called.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Instant;

use mlua::chunk::ChunkMode;
use mlua::{Function, IntoLuaMulti, Lua, LuaSerdeExt, MultiValue, Table, Value};

use crate::error::{HandlerError, HostError};
use crate::gate::{Gate, Guarded};
use crate::sandbox::MemoryLimit;

const PRELUDE: &str = include_str!("prelude.luau");

/// What the prelude returns: the public `h7` table and the `invoke` shim.
pub struct Prelude {
    pub h7: Table,
    pub invoke: Function,
}

/// Runs prelude.luau with (raw, null, array_mt) and returns the public table and the shim.
///
/// It also replaces the globals `pcall` and `xpcall` by the prelude's (see
/// prelude.luau for why), so it must run before the sandbox closes.
pub fn load(lua: &Lua, raw: Table) -> mlua::Result<Prelude> {
    let globals = lua.globals();
    // The prelude's environment: the globals, except that `pcall` and
    // `xpcall` stay the host's own whatever the globals of those names
    // become. `safeenv` (a promise that it never changes, kept by making it
    // read-only) is what lets Luau use its fast protected call in there.
    let env = lua.create_table()?;
    for name in ["pcall", "xpcall"] {
        env.raw_set(name, globals.raw_get::<Value>(name)?)?;
    }
    let meta = lua.create_table()?;
    meta.raw_set("__index", &globals)?;
    meta.set_readonly(true);
    env.set_metatable(Some(meta))?;
    env.set_readonly(true);
    // Text mode and an explicit name, as in `load_text`, but without what
    // `load_text` does to keep the fast protected call out of plugin code.
    let chunk = lua
        .load(PRELUDE)
        .set_name("=h7/prelude")
        .set_mode(ChunkMode::Text)
        .set_environment(env.clone())
        .into_function()?;
    env.set_safeenv(true);
    // Taking a caught panic as a `Value` is what resumes it: mlua does that
    // for every panic object that reaches Rust.
    let rethrow = lua.create_function(|_, _caught: Value| Ok(()))?;
    let (h7, invoke, pcall, xpcall) = chunk.call::<(Table, Function, Function, Function)>((
        raw,
        lua.null(),
        lua.array_metatable(),
        rethrow,
    ))?;
    globals.raw_set("pcall", pcall)?;
    globals.raw_set("xpcall", xpcall)?;
    Ok(Prelude { h7, invoke })
}

/// For raw host functions: `Ok(v)` becomes `(true, v…)`, `Err(HostError)` becomes `(false, { code, message })`.
pub fn reply<T: IntoLuaMulti>(lua: &Lua, result: Result<T, HostError>) -> mlua::Result<MultiValue> {
    match result {
        Ok(values) => {
            let mut values = values.into_lua_multi(lua)?;
            values.push_front(Value::Boolean(true));
            Ok(values)
        }
        Err(error) => {
            let table = lua.create_table()?;
            table.set("code", error.code.as_str())?;
            table.set("message", error.message)?;
            (false, table).into_lua_multi(lua)
        }
    }
}

/// Calls a plugin function through the shim with `call_async`, under the gate and the deadline.
///
/// This is the only caller of plugin functions. The values are what the
/// function returned. After `HandlerError::Memory` the heap has already been
/// collected, so the state is usable again.
pub async fn invoke(
    lua: &Lua,
    gate: &Arc<Gate>,
    shim: &Function,
    f: &Function,
    args: impl IntoLuaMulti,
    deadline: Instant,
) -> Result<MultiValue, HandlerError> {
    let call = shim.call_async::<MultiValue>((f.clone(), args));
    let guarded = PastDeadline {
        inner: gate.guard(deadline, call),
        deadline,
    };
    // The timer is for a handler that waits (in `h7.sleep`, say): nothing
    // polls it, so something has to wake us at the deadline.
    let result = tokio::time::timeout_at(deadline.into(), guarded)
        .await
        .unwrap_or(Err(PastTheDeadline));
    // Whatever came back, an error raised by the gate is a budget error: it
    // is a plain string a plugin could have caught, wrapped or replaced.
    let fired = gate.take_fired();
    let error = match result {
        Err(PastTheDeadline) => HandlerError::Budget,
        _ if fired => HandlerError::Budget,
        Ok(Err(error)) => from_host_side(&error, String::new()),
        Ok(Ok(mut values)) => match values.pop_front() {
            Some(Value::Boolean(true)) => return Ok(values),
            _ => from_shim(values.pop_front().unwrap_or(Value::Nil)),
        },
    };
    // The shim's error handler allocates (a table, a traceback). When the
    // error is the heap being full and that allocation failed too, all that
    // is left of it is Luau's "error in error handling".
    let full = heap_is_nearly_full(lua);
    let error = match error {
        HandlerError::Raised { message, .. } if full && message == ERROR_IN_HANDLER => {
            HandlerError::Memory
        }
        other => other,
    };
    if full || matches!(error, HandlerError::Memory) {
        // A state that ran out of memory stays unusable until its heap is
        // collected. Twice: the first pass only finalizes some objects.
        for _ in 0..2 {
            if let Err(error) = lua.gc_collect() {
                tracing::warn!(%error, "collecting a plugin's heap after it ran out of memory failed");
            }
        }
    }
    Err(error)
}

struct PastTheDeadline;

/// Ends a handler that is still pending when it is polled after its
/// deadline.
///
/// A spinning handler is polled again and again (each time slice ends in a
/// yield, which is `Pending` plus a wake). `tokio::time::timeout_at` alone
/// would notice the deadline late: tokio's timer fires only when the runtime
/// turns its time driver, between two polls, and the timeout polls the
/// handler before it looks at the timer, so the handler would get one or two
/// more slices.
struct PastDeadline<F> {
    inner: Guarded<F>,
    deadline: Instant,
}

impl<F: Future> Future for PastDeadline<F> {
    type Output = Result<F::Output, PastTheDeadline>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        // `Guarded` is `Unpin` (it boxes its future), and so is this.
        match Pin::new(&mut self.inner).poll(cx) {
            Poll::Ready(output) => Poll::Ready(Ok(output)),
            Poll::Pending if Instant::now() >= self.deadline => Poll::Ready(Err(PastTheDeadline)),
            Poll::Pending => Poll::Pending,
        }
    }
}

/// The Luau message of a failed allocation: no position, no traceback.
const OUT_OF_MEMORY: &str = "not enough memory";

/// What Luau makes of an error raised by an error handler.
const ERROR_IN_HANDLER: &str = "error in error handling";

/// True if less than an eighth of the state's memory limit is free.
fn heap_is_nearly_full(lua: &Lua) -> bool {
    let Some(limit) = lua.app_data_ref::<MemoryLimit>().map(|limit| limit.0) else {
        return false;
    };
    limit > 0 && lua.used_memory() >= limit - limit / 8
}

/// The second value of the shim after a failure: `{ error, traceback }` from
/// its error handler, or the bare error if the handler itself failed (which
/// is what running out of memory inside it looks like).
fn from_shim(caught: Value) -> HandlerError {
    if let Value::Table(table) = &caught
        && let Ok(Value::String(traceback)) = table.raw_get::<Value>("traceback")
    {
        // (The shim has already raised a host panic again. Were one still
        // in here, this read would resume it: mlua does that for every
        // panic object that reaches Rust.)
        let error = table.raw_get::<Value>("error").unwrap_or(Value::Nil);
        return from_plugin_side(error, traceback.to_string_lossy());
    }
    from_plugin_side(caught, String::new())
}

/// An error value as Luau had it. Nothing here calls back into Luau: a
/// `__tostring` or `__index` of the plugin would run outside the gate.
fn from_plugin_side(error: Value, traceback: String) -> HandlerError {
    let (code, message) = match error {
        Value::String(message) => {
            if message.as_bytes() == OUT_OF_MEMORY.as_bytes() {
                return HandlerError::Memory;
            }
            (None, message.to_string_lossy())
        }
        Value::Table(table) => {
            let field = |name: &str| match table.raw_get::<Value>(name) {
                Ok(Value::String(text)) => Some(text.to_string_lossy()),
                _ => None,
            };
            let message = field("message")
                .unwrap_or_else(|| "(the error is a table without a message)".to_owned());
            (field("code"), message)
        }
        // What a failed host function (not one answering through `reply`)
        // raised and the plugin did not catch.
        Value::Error(error) => return from_host_side(&error, traceback),
        primitive @ (Value::Nil | Value::Boolean(_) | Value::Integer(_) | Value::Number(_)) => {
            // `to_string` of these runs no Luau.
            (None, primitive.to_string().unwrap_or_default())
        }
        other => (None, format!("(the error is a {})", other.type_name())),
    };
    HandlerError::Raised {
        code,
        message,
        traceback,
    }
}

/// An `mlua::Error`. `traceback` is the shim's, used if the error has none.
fn from_host_side(error: &mlua::Error, traceback: String) -> HandlerError {
    let mut innermost = error;
    let mut callback_traceback = None;
    loop {
        match innermost {
            mlua::Error::MemoryError(_) => return HandlerError::Memory,
            mlua::Error::CallbackError { traceback, cause } => {
                callback_traceback.get_or_insert(traceback);
                innermost = cause;
            }
            mlua::Error::WithContext { cause, .. } => innermost = cause,
            _ => break,
        }
    }
    let code = error
        .downcast_ref::<HostError>()
        .map(|host| host.code.as_str().to_owned());
    // mlua appends the traceback of a runtime error to its message.
    let text = innermost.to_string();
    let (message, own_traceback) = match text.split_once("\nstack traceback:\n") {
        Some((message, traceback)) => (message.to_owned(), traceback.to_owned()),
        None => (text, String::new()),
    };
    let traceback = [traceback, own_traceback]
        .into_iter()
        .chain(callback_traceback.cloned())
        .find(|candidate| !candidate.is_empty())
        .unwrap_or_default();
    HandlerError::Raised {
        code,
        message,
        traceback,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::test_util::{MS, TestState, first_i64, on_plugin_thread};
    use futures_util::FutureExt;
    use std::panic::AssertUnwindSafe;
    use std::time::Duration;

    const BUDGET: Duration = Duration::from_secs(10);

    fn raised(result: Result<MultiValue, HandlerError>) -> (Option<String>, String, String) {
        match result {
            Err(HandlerError::Raised {
                code,
                message,
                traceback,
            }) => (code, message, traceback),
            other => panic!("expected Raised, got {other:?}"),
        }
    }

    #[test]
    fn a_handler_gets_its_arguments_and_returns_its_values() {
        on_plugin_thread(|| async {
            let state = TestState::new();
            let f = state.function("local a, b = ... return a + b, 'x', nil");
            let values = state.call(&f, (2, 3), BUDGET).await.unwrap();
            assert_eq!(values.len(), 3);
            assert_eq!(first_i64(&values), Some(5));
        });
    }

    #[test]
    fn a_host_error_is_a_table_in_luau() {
        on_plugin_thread(|| async {
            let state = TestState::new();
            let values = state
                .run(
                    r#"local ok, e = pcall(h7.json.decode, "{") return ok, e.code, type(e.message)"#,
                    BUDGET,
                )
                .await
                .unwrap();
            let values: Vec<String> = values.iter().map(|v| v.to_string().unwrap()).collect();
            assert_eq!(values, ["false", "invalid_argument", "string"]);
        });
    }

    #[test]
    fn an_uncaught_host_error_keeps_its_code() {
        on_plugin_thread(|| async {
            let state = TestState::new();
            let (code, message, traceback) =
                raised(state.run(r#"return h7.json.decode("{")"#, BUDGET).await);
            assert_eq!(code.as_deref(), Some("invalid_argument"));
            assert!(!message.is_empty());
            assert!(traceback.contains("main"), "{traceback}");
        });
    }

    #[test]
    fn a_plugin_error_table_keeps_its_fields() {
        on_plugin_thread(|| async {
            let state = TestState::new();
            let (code, message, traceback) = raised(
                state
                    .run(r#"error({ code = "limit", message = "too big" })"#, BUDGET)
                    .await,
            );
            assert_eq!(code.as_deref(), Some("limit"));
            assert_eq!(message, "too big");
            assert!(traceback.contains("main"), "{traceback}");
        });
    }

    #[test]
    fn a_string_error_has_position_and_traceback() {
        on_plugin_thread(|| async {
            let state = TestState::new();
            let (code, message, traceback) = raised(
                state
                    .run("local function inner() error('boom') end\ninner()", BUDGET)
                    .await,
            );
            assert_eq!(code, None);
            assert_eq!(message, "main:1: boom");
            assert!(traceback.contains("main:2"), "{traceback}");
        });
    }

    #[test]
    fn odd_error_values_are_reported_without_running_plugin_code() {
        on_plugin_thread(|| async {
            let state = TestState::new();
            let (_, message, _) = raised(state.run("error(42)", BUDGET).await);
            assert_eq!(message, "main:1: 42");
            let (_, message, _) = raised(state.run("error(true)", BUDGET).await);
            assert_eq!(message, "true");
            let (_, message, _) = raised(state.run("error(nil)", BUDGET).await);
            assert_eq!(message, "nil");
            // A `__tostring` that would spin is never called by the host.
            let (code, message, _) = raised(
                state
                    .run(
                        "error(setmetatable({}, { __tostring = function() while true do end end }))",
                        BUDGET,
                    )
                    .await,
            );
            assert_eq!(code, None);
            assert!(message.contains("table"), "{message}");
        });
    }

    #[test]
    fn an_async_host_function_works_through_the_shim() {
        on_plugin_thread(|| async {
            let state = TestState::new();
            for source in [
                "h7.sleep(10) return 7",
                "local ok = pcall(h7.sleep, 10) return ok and 7",
                "local ok, e = pcall(h7.sleep, 'soon') return not ok and e.code == 'invalid_argument' and 7",
            ] {
                let started = Instant::now();
                let values = state.run(source, BUDGET).await.unwrap();
                assert_eq!(first_i64(&values), Some(7), "{source}");
                if !source.contains("soon") {
                    assert!(started.elapsed() >= 10 * MS, "{source}");
                }
            }
        });
    }

    #[test]
    fn an_async_host_function_in_a_sort_comparator_is_a_plain_error() {
        on_plugin_thread(|| async {
            let state = TestState::new();
            let result = state
                .run(
                    "table.sort({3, 2, 1}, function(a, b) h7.sleep(1) return a < b end)",
                    BUDGET,
                )
                .await;
            let (_, message, _) = raised(result);
            assert!(message.contains("yield"), "{message}");
            assert_eq!(
                first_i64(&state.run("return 1 + 1", BUDGET).await.unwrap()),
                Some(2)
            );
        });
    }

    #[test]
    fn a_dropped_handler_leaves_the_state_usable() {
        on_plugin_thread(|| async {
            let state = TestState::new();
            let started = Instant::now();
            let result = state.run("h7.sleep(60000) flag = true", 50 * MS).await;
            assert!(matches!(result, Err(HandlerError::Budget)), "{result:?}");
            assert!(started.elapsed() < Duration::from_secs(2));
            // The next call works, and the line after the sleep never ran.
            let values = state.run("return flag == nil and 2", BUDGET).await.unwrap();
            assert_eq!(first_i64(&values), Some(2));
            tokio::time::sleep(20 * MS).await;
            let values = state.run("return flag == nil and 2", BUDGET).await.unwrap();
            assert_eq!(first_i64(&values), Some(2));
        });
    }

    #[test]
    fn a_host_panic_cannot_be_swallowed() {
        on_plugin_thread(|| async {
            let state = TestState::with(64 * 1024 * 1024, |lua| {
                let panics = lua.create_function(|_, ()| -> mlua::Result<()> {
                    panic!("a host function panicked (this test expects it)")
                })?;
                lua.globals().set("raw_panic", panics)
            });
            for source in [
                "local ok = pcall(raw_panic) swallowed = true return ok",
                // Not through the global name.
                "local p = pcall local ok = p(raw_panic) swallowed = true return ok",
                "local ok = select(2, pcall(pcall, raw_panic)) swallowed = true return ok",
                "while true do pcall(raw_panic) swallowed = true end",
                // xpcall, with a handler that replaces the error.
                "local ok = xpcall(raw_panic, function() return 'handled' end) swallowed = true return ok",
                "local x = xpcall local ok = x(raw_panic, function() return 1 end) swallowed = true return ok",
                // Nested, and after a wait.
                "pcall(function() h7.sleep(1) pcall(raw_panic) swallowed = true end) swallowed = true",
                // Through the host's own shim, found on the stack.
                "local shim for level = 1, 10 do local f = debug.info(level, 'f') \
                 if f and debug.info(f, 'n') == 'invoke' then shim = f end end \
                 assert(shim, 'the shim is on the stack') shim(raw_panic) swallowed = true",
                // Where Luau cannot yield.
                "pcall(table.sort, {2, 1}, function() pcall(raw_panic) swallowed = true return true end) swallowed = true",
                "local t = setmetatable({}, { __index = function() pcall(raw_panic) swallowed = true end }) local _ = t.x swallowed = true",
            ] {
                let f = state.function(source);
                let outcome = AssertUnwindSafe(state.call(&f, (), BUDGET))
                    .catch_unwind()
                    .await;
                assert!(
                    outcome.is_err(),
                    "the panic must cross the plugin's pcall: {source}"
                );
                // The state is not poisoned, the gate is idle again, and the
                // plugin's code after the pcall never ran.
                let values = state
                    .run("return swallowed == nil and 2", BUDGET)
                    .await
                    .unwrap();
                assert_eq!(first_i64(&values), Some(2), "{source}");
            }
        });
    }

    #[test]
    fn pcall_and_xpcall_behave_as_luau_s() {
        on_plugin_thread(|| async {
            let state = TestState::new();
            let values = state
                .run(
                    r##"
                    local function eq(a, b) assert(a == b, tostring(a) .. " ~= " .. tostring(b)) end
                    local ok, a, b, c = pcall(function(...) return ... end, 1, nil, 3)
                    eq(ok, true) eq(a, 1) eq(b, nil) eq(c, 3)
                    eq(select("#", pcall(function() end)), 1)
                    local ok, e = pcall(error, "plain", 0)
                    eq(ok, false) eq(e, "plain")
                    local t = {}
                    ok, e = pcall(error, t)
                    eq(ok, false) eq(e, t)
                    ok, e = pcall(function() error("where") end)
                    eq(ok, false) eq(e, "main:11: where")
                    ok, e = pcall(nil)
                    eq(ok, false)
                    ok, e = pcall(setmetatable({}, { __call = function(_, x) return x end }), 5)
                    eq(ok, true) eq(e, 5)

                    local seen
                    ok, a, b = xpcall(function(x) return x, 2 end, function(e) seen = e end, 1)
                    eq(ok, true) eq(a, 1) eq(b, 2) eq(seen, nil)
                    ok, e = xpcall(function() error(t) end, function(e) seen = e return "handled" end)
                    eq(ok, false) eq(e, "handled") eq(seen, t)
                    ok, e = xpcall(function() error("x", 0) end, debug.traceback)
                    eq(ok, false) assert(string.find(e, "x", 1, true))
                    eq((pcall(xpcall, function() end, nil)), false)

                    -- A host error (not a panic) is caught like any other.
                    ok, e = pcall(require, "no-such-module")
                    eq(ok, false) assert(string.find(tostring(e), "not found", 1, true), tostring(e))

                    -- Both can be waited in.
                    local before = h7.now()
                    ok = pcall(h7.sleep, 20)
                    eq(ok, true)
                    ok, a = xpcall(function() h7.sleep(20) return "slept" end, print)
                    eq(ok, true) eq(a, "slept")
                    assert(h7.now() - before >= 39, "slept twice")
                    return 1
                    "##,
                    BUDGET,
                )
                .await;
            assert_eq!(first_i64(&values.unwrap()), Some(1));
        });
    }

    #[test]
    fn syntax_errors_name_the_chunk() {
        on_plugin_thread(|| async {
            let state = TestState::new();
            let error =
                crate::sandbox::load_text(&state.lua, b"local = 1", "@main.luau").unwrap_err();
            assert!(error.to_string().contains("main.luau:1"), "{error}");
        });
    }

    #[test]
    fn reply_turns_results_into_pairs() {
        on_plugin_thread(|| async {
            let state = TestState::new();
            let ok = reply(&state.lua, Ok((1, "two"))).unwrap();
            assert_eq!(ok.len(), 3);
            assert_eq!(ok.front(), Some(&Value::Boolean(true)));
            let failed = reply::<()>(
                &state.lua,
                Err(HostError::new(
                    crate::error::ErrorCode::NotFound,
                    "no such thing",
                )),
            )
            .unwrap();
            assert_eq!(failed.front(), Some(&Value::Boolean(false)));
            let table = failed
                .get(1)
                .and_then(Value::as_table)
                .expect("an error table");
            assert_eq!(table.get::<String>("code").unwrap(), "not_found");
            assert_eq!(table.get::<String>("message").unwrap(), "no such thing");
        });
    }
}
