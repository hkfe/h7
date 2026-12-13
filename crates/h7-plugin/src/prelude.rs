//! The Luau prelude and the one way plugin functions are called.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::task::{Context, Poll};
use std::time::Instant;

use mlua::{Function, IntoLuaMulti, Lua, LuaSerdeExt, MultiValue, Table, Value};

use crate::error::{HandlerError, HostError};
use crate::gate::{Gate, Guarded};
use crate::sandbox::{MemoryLimit, load_text};

const PRELUDE: &str = include_str!("prelude.luau");

/// What the prelude returns: the public `h7` table, the `invoke` shim and `wrap`
/// (which turns a host function's `(ok, value)` answer into a return or a raise).
pub struct Prelude {
    pub h7: Table,
    pub invoke: Function,
    pub wrap: Function,
    /// `memory_for(session)`: the table that becomes `ctx.memory`.
    pub memory_for: Function,
}

/// Runs prelude.luau with (raw, null, array_mt) and returns the public table, the shim and `wrap`.
pub fn load(lua: &Lua, raw: Table) -> mlua::Result<Prelude> {
    let chunk = load_text(lua, PRELUDE.as_bytes(), "=h7/prelude")?;
    let (h7, invoke, wrap, memory_for) = chunk.call::<(Table, Function, Function, Function)>((
        raw,
        lua.null(),
        lua.array_metatable(),
    ))?;
    Ok(Prelude {
        h7,
        invoke,
        wrap,
        memory_for,
    })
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
///
/// A host function that panicked during the call (or during an earlier call
/// whose `invoke` was dropped, or one interleaved with this one) panics here,
/// with the same payload, whatever the plugin made of the error it saw.
/// Poisoning is terminal: once a panic has been resumed, this call (if it
/// was interleaved with the one that panicked) and every later one on the
/// state fail with `HandlerError::Poisoned`, the first without running any
/// plugin code. The owner of the state must drop it.
pub async fn invoke(
    lua: &Lua,
    gate: &Arc<Gate>,
    shim: &Function,
    f: &Function,
    args: impl IntoLuaMulti,
    deadline: Instant,
) -> Result<MultiValue, HandlerError> {
    if gate.is_poisoned() {
        if let Some(payload) = gate.take_panic() {
            std::panic::resume_unwind(payload);
        }
        return Err(HandlerError::Poisoned);
    }
    // The coroutine this call runs on may be a recycled one: forget any call depth it had.
    if let Some(cx) = lua.app_data_ref::<std::rc::Rc<crate::api::ApiContext>>() {
        cx.ext.peers.sweep();
    }
    let call = shim.call_async::<MultiValue>((f.clone(), args));
    let guarded = gate.guard(deadline, call);
    let fired = guarded.fired();
    let guarded = PastDeadline {
        inner: guarded,
        deadline,
    };
    // The timer is for a handler that waits (in `h7.sleep`, say): nothing
    // polls it, so something has to wake us at the deadline.
    let result = tokio::time::timeout_at(deadline.into(), guarded)
        .await
        .unwrap_or(Err(PastTheDeadline));
    if gate.is_poisoned() {
        drop(result);
        collect_if_full(lua);
        if let Some(payload) = gate.take_panic() {
            std::panic::resume_unwind(payload);
        }
        return Err(HandlerError::Poisoned);
    }
    // Whatever came back, an error raised by the gate is a budget error: it
    // is a plain string a plugin could have caught, wrapped or replaced.
    let fired = fired.load(Ordering::Relaxed);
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
    // A job ended by its budget may have been dropped while its coroutine
    // was yielded by the gate rather than by an async host call; mlua then
    // leaves the coroutine, and the host future it holds (a running
    // `h7.exec`, say), to the collector. Collect now, so that future is
    // dropped and what it holds is released at once, not at some later GC.
    if full || matches!(error, HandlerError::Memory | HandlerError::Budget) {
        collect(lua);
    }
    Err(error)
}

/// Collects the heap: a state that ran out of memory stays unusable until
/// it is. Twice: the first pass only finalizes some objects.
fn collect(lua: &Lua) {
    for _ in 0..2 {
        if let Err(error) = lua.gc_collect() {
            tracing::warn!(%error, "collecting a plugin's heap failed");
        }
    }
}

fn collect_if_full(lua: &Lua) {
    if heap_is_nearly_full(lua) {
        collect(lua);
    }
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
    use std::cell::RefCell;
    use std::panic::AssertUnwindSafe;
    use std::rc::Rc;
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

    /// Runs each source, on a fresh state from `make`, which calls a host
    /// function that panics and tries to go on after it (`print('swallowed')`).
    /// The panic must come out of `invoke`, with its payload; no host function
    /// may run after it; and the state is poisoned for good: every later call
    /// is refused.
    async fn panics_cross(make: impl Fn() -> TestState, sources: &[&str], expected: &str) {
        for source in sources {
            let state = make();
            let f = state.function(source);
            let outcome = AssertUnwindSafe(state.call(&f, (), BUDGET))
                .catch_unwind()
                .await;
            let payload = match outcome {
                Err(payload) => payload,
                Ok(result) => {
                    panic!("the panic must cross the plugin's pcall: {source}: {result:?}")
                }
            };
            let message = payload
                .downcast_ref::<&str>()
                .copied()
                .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
                .unwrap_or_default();
            assert_eq!(message, expected, "{source}");
            assert!(
                state.logged.borrow().is_empty(),
                "{source}: plugin code called the host after the panic: {:?}",
                state.logged.borrow()
            );
            assert!(state.gate.take_panic().is_none(), "{source}");
            assert!(state.gate.is_poisoned(), "{source}");
            let result = state.run("return 1 + 1", BUDGET).await;
            assert!(
                matches!(result, Err(HandlerError::Poisoned)),
                "{source}: {result:?}"
            );
        }
    }

    /// A state with `raw_panic`, a host function that panics.
    fn with_raw_panic() -> TestState {
        TestState::with(64 * 1024 * 1024, |lua| {
            let panics =
                crate::api::host_fn(lua, |_, ()| -> mlua::Result<()> { panic!("{}", PANICKED) })?;
            lua.globals().set("raw_panic", panics)
        })
    }

    const PANICKED: &str = "a host function panicked (this test expects it)";

    #[test]
    fn a_host_panic_cannot_be_swallowed() {
        on_plugin_thread(|| async {
            let make = || {
                let state = with_raw_panic();
                std::fs::write(state.dir().join("panics.luau"), "raw_panic() return {}").unwrap();
                state
            };
            let sources = [
                "local ok = pcall(raw_panic) print('swallowed') return ok",
                // Not through the global name.
                "local p = pcall local ok = p(raw_panic) print('swallowed') return ok",
                "local ok = select(2, pcall(pcall, raw_panic)) print('swallowed') return ok",
                "while true do pcall(raw_panic) print('swallowed') end",
                // xpcall, with a handler that replaces the error.
                "local ok = xpcall(raw_panic, function() return 'handled' end) print('swallowed') return ok",
                "local x = xpcall local ok = x(raw_panic, function() return 1 end) print('swallowed') return ok",
                // Nested, and after a wait.
                "pcall(function() h7.sleep(1) pcall(raw_panic) print('swallowed') end) print('swallowed')",
                // Through the host's own shim, found on the stack.
                "local shim for level = 1, 10 do local f = debug.info(level, 'f') \
                 if f and debug.info(f, 'n') == 'invoke' then shim = f end end \
                 assert(shim, 'the shim is on the stack') shim(raw_panic) print('swallowed')",
                // Where Luau cannot yield.
                "pcall(table.sort, {2, 1}, function() pcall(raw_panic) print('swallowed') return true end) print('swallowed')",
                "local t = setmetatable({}, { __index = function() pcall(raw_panic) print('swallowed') end }) local _ = t.x print('swallowed')",
                // In an error handler: Luau turns any error there into
                // "error in error handling" and drops what was raised.
                "local ok = xpcall(function() error('x') end, function(e) raw_panic() return e end) print('swallowed') return ok",
                "local ok = xpcall(error, function(e) pcall(raw_panic) return e end, 'x') print('swallowed') return ok",
                "pcall(function() xpcall(error, function() raw_panic() end) end) print('swallowed')",
                // In a module's top level.
                "pcall(require, 'panics') print('swallowed')",
                "pcall(require, 'panics') pcall(require, 'panics') print('swallowed')",
            ];
            panics_cross(make, &sources, PANICKED).await;
        });
    }

    #[test]
    fn a_panic_in_an_async_host_function_cannot_be_swallowed() {
        on_plugin_thread(|| async {
            let make = || {
                TestState::with(64 * 1024 * 1024, |lua| {
                    // 0: returns at once; 1: panics at once; more: panics after
                    // waiting that long.
                    let panics = crate::api::host_async_fn(lua, |lua, ms: u64| async move {
                        drop(lua);
                        if ms == 1 {
                            panic!("{}", PANICKED);
                        }
                        tokio::time::sleep(Duration::from_millis(ms)).await;
                        if ms > 0 {
                            panic!("{}", PANICKED);
                        }
                        Ok(())
                    })?;
                    lua.globals().set("panic_later", panics)
                })
            };
            let sources = [
                "local ok = pcall(panic_later, 5) print('swallowed') return ok",
                "local ok = xpcall(panic_later, function() return 1 end, 5) print('swallowed') return ok",
                "local ok = pcall(panic_later, 1) print('swallowed') return ok",
                // Where it cannot wait, but can panic before it would.
                "local ok = xpcall(error, function() return pcall(panic_later, 1) end) print('swallowed') return ok",
                "pcall(table.sort, {2, 1}, function() pcall(panic_later, 1) return true end) print('swallowed')",
            ];
            panics_cross(make, &sources, PANICKED).await;
            // It works when it does not panic.
            let values = make().run("panic_later(0) return 3", BUDGET).await.unwrap();
            assert_eq!(first_i64(&values), Some(3));
        });
    }

    #[test]
    fn a_latched_panic_stops_all_plugin_code_for_good() {
        on_plugin_thread(|| async {
            let state = TestState::new();
            // As if a host function had panicked in a call whose `invoke`
            // was then dropped before it could look.
            state.gate.latch_panic(Box::new("left over"));
            // Luau run outside `invoke` raises at its first interrupt.
            let f = state.function("local x = 1 return x");
            let error = f.call::<i64>(()).unwrap_err();
            assert!(
                error.to_string().contains(crate::gate::PANIC_MESSAGE),
                "{error}"
            );
            // The next `invoke` resumes the panic before it runs anything.
            let outcome = AssertUnwindSafe(state.run("print('ran')", BUDGET))
                .catch_unwind()
                .await;
            let payload = outcome.expect_err("the latched panic comes out");
            assert_eq!(payload.downcast_ref::<&str>(), Some(&"left over"));
            assert!(state.logged.borrow().is_empty());
            // And then the state refuses everything: `invoke` at once, Luau
            // run outside it at its first interrupt.
            for _ in 0..3 {
                let result = state.run("print('ran')", BUDGET).await;
                assert!(matches!(result, Err(HandlerError::Poisoned)), "{result:?}");
            }
            assert!(f.call::<i64>(()).is_err());
            assert!(state.logged.borrow().is_empty());
        });
    }

    /// Metamethods are called without an interrupt check (Luau's VM_INTERRUPT
    /// sits at calls, returns, back-edges and FASTPCALL only), so a host
    /// function set as one could run after a panic; it refuses instead.
    #[test]
    fn host_functions_refuse_a_poisoned_state() {
        on_plugin_thread(|| async {
            for source in [
                "local t = setmetatable({}, { __index = count }) pcall(raw_panic) local m = t.mymod",
                "local t = setmetatable({}, { __newindex = count }) pcall(raw_panic) t.x = 1",
                "local t = setmetatable({}, { __add = count }) pcall(raw_panic) local m = t + 1",
                "local t = setmetatable({}, { __concat = count }) pcall(raw_panic) local m = t .. 'x'",
                "local t = setmetatable({}, { __len = count }) pcall(raw_panic) local m = #t",
                "local t = setmetatable({}, { __lt = count }) pcall(raw_panic) local m = t < t",
                "local t = setmetatable({}, { __index = require }) pcall(raw_panic) local m = t.mymod",
            ] {
                let calls = Rc::new(std::cell::Cell::new(0usize));
                let counter = Rc::clone(&calls);
                let state = TestState::with(64 * 1024 * 1024, move |lua| {
                    let panics = crate::api::host_fn(lua, |_, ()| -> mlua::Result<()> {
                        panic!("{}", PANICKED)
                    })?;
                    lua.globals().set("raw_panic", panics)?;
                    let count = crate::api::host_fn(lua, move |_, _: MultiValue| {
                        counter.set(counter.get() + 1);
                        Ok(true)
                    })?;
                    lua.globals().set("count", count)
                });
                // A module whose top level would log, were `require` to run it.
                std::fs::write(state.dir().join("mymod.luau"), "return 1").unwrap();
                let outcome = AssertUnwindSafe(state.run(source, BUDGET))
                    .catch_unwind()
                    .await;
                let payload = outcome.expect_err(source);
                assert_eq!(
                    payload.downcast_ref::<String>().map(String::as_str),
                    Some(PANICKED)
                );
                assert_eq!(
                    calls.get(),
                    0,
                    "{source}: a host function ran after the panic"
                );
            }
        });
    }

    /// Calls interleaved with the one that panicked end too: none of them
    /// goes on, whichever `invoke` resumes the panic.
    #[test]
    fn a_panic_poisons_the_calls_interleaved_with_it() {
        on_plugin_thread(|| async {
            // A waits in a host function until B's panicking call has started:
            // A is suspended when the panic happens, whatever the timing.
            let state = TestState::with(64 * 1024 * 1024, |lua| {
                let panicking = Rc::new(tokio::sync::Notify::new());
                let signal = Rc::clone(&panicking);
                let panics = crate::api::host_fn(lua, move |_, ()| -> mlua::Result<()> {
                    signal.notify_one();
                    panic!("{}", PANICKED)
                })?;
                lua.globals().set("raw_panic", panics)?;
                let wait = crate::api::host_async_fn(lua, move |lua, ()| {
                    drop(lua);
                    let panicking = Rc::clone(&panicking);
                    async move {
                        panicking.notified().await;
                        Ok(())
                    }
                })?;
                lua.globals().set("wait_for_the_panic", wait)
            });
            let a = state.function("wait_for_the_panic() print('a went on') return 1");
            let b = state.function("pcall(raw_panic) print('b went on') return 2");
            let (from_a, from_b) = futures_util::future::join(
                AssertUnwindSafe(state.call(&a, (), BUDGET)).catch_unwind(),
                AssertUnwindSafe(state.call(&b, (), BUDGET)).catch_unwind(),
            )
            .await;
            // One of them resumes the panic (B, unless its call gave its
            // thread back before ending); the other finds the state poisoned.
            let (panicked, poisoned) = match (from_a, from_b) {
                (Ok(other), Err(payload)) | (Err(payload), Ok(other)) => (payload, other),
                (a, b) => panic!("exactly one call panics: {a:?} {b:?}"),
            };
            assert_eq!(
                panicked.downcast_ref::<String>().map(String::as_str),
                Some(PANICKED)
            );
            assert!(
                matches!(poisoned, Err(HandlerError::Poisoned)),
                "{poisoned:?}"
            );
            assert!(
                state.logged.borrow().is_empty(),
                "{:?}",
                state.logged.borrow()
            );
            let later = state.run("return 1", BUDGET).await;
            assert!(matches!(later, Err(HandlerError::Poisoned)), "{later:?}");
        });
    }

    #[test]
    fn a_host_panic_on_a_full_heap_cannot_be_swallowed() {
        const ON_A_FULL_HEAP: &str =
            "a host function panicked on a full heap (this test expects it)";
        on_plugin_thread(|| async {
            let make = || {
                TestState::with(8 * 1024 * 1024, |lua| {
                    // Fills the plugin's heap to the last byte, then panics: every
                    // allocation on the way back to Rust fails.
                    let fill_then_panic =
                        crate::api::host_fn(lua, |lua, ()| -> mlua::Result<()> {
                            let mut kept = Vec::new();
                            for size in [4096, 256, 16, 1] {
                                while let Ok(text) = lua.create_string(vec![b'x'; size]) {
                                    kept.push(text);
                                }
                            }
                            panic!("{}", ON_A_FULL_HEAP)
                        })?;
                    lua.globals().set("fill_then_panic", fill_then_panic)
                })
            };
            let sources = [
                "local ok = pcall(fill_then_panic) print('swallowed') return ok",
                "local ok = xpcall(fill_then_panic, function(e) return e end) print('swallowed') return ok",
                "local ok = xpcall(error, function() fill_then_panic() end) print('swallowed') return ok",
                "fill_then_panic()",
            ];
            panics_cross(make, &sources, ON_A_FULL_HEAP).await;
        });
    }

    #[test]
    fn a_deadline_is_met_without_help_from_the_gate() {
        on_plugin_thread(|| async {
            let state = TestState::new();
            let f = state.function("while true do end");
            let mut past_deadline = 0;
            for _ in 0..5 {
                // `invoke`, by hand, to see which way the call ended.
                let started = Instant::now();
                let deadline = started + 100 * MS;
                let guarded = state
                    .gate
                    .guard(deadline, state.shim.call_async::<MultiValue>(f.clone()));
                let fired = guarded.fired();
                let result = tokio::time::timeout_at(
                    deadline.into(),
                    PastDeadline {
                        inner: guarded,
                        deadline,
                    },
                )
                .await;
                let took = started.elapsed();
                // Ended by `PastDeadline` at a slice after the deadline, not
                // by tokio's timer. Or, should this thread not get the CPU
                // until `deadline + GATE_GRACE` had passed, by the gate.
                let fired = fired.load(Ordering::Relaxed);
                match result {
                    Ok(Err(PastTheDeadline)) => past_deadline += 1,
                    Ok(Ok(_)) if fired => {}
                    _ => panic!("ended neither by PastDeadline nor by the gate: {took:?}"),
                }
                assert!(took >= 100 * MS, "{took:?}");
                assert!(took < Duration::from_secs(2), "{took:?}");
            }
            // The gate is the exception, not the way a deadline is met.
            assert!(past_deadline >= 1, "every call was ended by the gate");
        });
    }

    #[test]
    fn a_handler_cannot_reach_the_thread_of_another_call() {
        on_plugin_thread(|| async {
            let state = TestState::new();
            // A keeps its own thread and waits; B tries to resume it, which
            // would run A's code (and catch its errors) inside B.
            let a = state.function("co = coroutine.running() h7.sleep(50) return 1");
            let b = state.function(
                "h7.sleep(10) local ok = pcall(coroutine.resume, co) print('resumed', ok) \
                 pcall(coroutine.close, co) return 2",
            );
            let (from_a, from_b) = futures_util::future::join(
                AssertUnwindSafe(state.call(&a, (), BUDGET)).catch_unwind(),
                AssertUnwindSafe(state.call(&b, (), BUDGET)).catch_unwind(),
            )
            .await;
            let from_a = from_a.expect("no panic in A");
            // `coroutine.running` is not there to call.
            let (_, message, _) = raised(from_a);
            assert!(message.contains("attempt to call a nil value"), "{message}");
            let from_b = from_b.expect("no panic in B").expect("B runs");
            assert_eq!(first_i64(&from_b), Some(2));
            assert_eq!(
                *state.logged.borrow(),
                [(crate::api::LogLevel::Info, "resumed\tfalse".to_owned())]
            );
        });
    }

    #[test]
    fn a_nested_call_keeps_the_time_limit_of_the_outer_one() {
        on_plugin_thread(|| async {
            type Slot = Rc<RefCell<Option<(Arc<Gate>, Function)>>>;
            let slot: Slot = Rc::default();
            let inner_slot = Rc::clone(&slot);
            let state = TestState::with(64 * 1024 * 1024, move |lua| {
                // A host function that calls back into the plugin through
                // `invoke`, as later host functions taking callbacks will.
                let nested = crate::api::host_async_fn(lua, move |lua, f: Function| {
                    let slot = Rc::clone(&inner_slot);
                    async move {
                        let (gate, shim) = slot.borrow().clone().expect("the slot is filled");
                        let deadline = Instant::now() + Duration::from_secs(5);
                        let result = invoke(&lua, &gate, &shim, &f, (), deadline).await;
                        Ok(result.is_ok())
                    }
                })?;
                lua.globals().set("nested", nested)
            });
            *slot.borrow_mut() = Some((Arc::clone(&state.gate), state.shim.clone()));
            let started = Instant::now();
            let result = state
                .run(
                    "assert(nested(function() return 1 end)) while true do end",
                    100 * MS,
                )
                .await;
            assert!(matches!(result, Err(HandlerError::Budget)), "{result:?}");
            assert!(started.elapsed() < Duration::from_secs(2));
            // An inner call with a longer budget ends with the outer one.
            let started = Instant::now();
            let result = state
                .run("nested(function() while true do end end)", 100 * MS)
                .await;
            assert!(matches!(result, Err(HandlerError::Budget)), "{result:?}");
            assert!(started.elapsed() < Duration::from_secs(2));
            assert_eq!(
                first_i64(&state.run("return 1 + 1", BUDGET).await.unwrap()),
                Some(2)
            );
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
                    -- They are Luau's own.
                    eq(debug.info(pcall, "s"), "[C]") eq(debug.info(xpcall, "s"), "[C]")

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
