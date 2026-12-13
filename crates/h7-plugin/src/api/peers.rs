//! Plugin to plugin: `require("@lib")` (Task 17, in the sandbox), `h7.export` and
//! `h7.plugins.call` (Task 18), `h7.emit` (Task 19). Nothing crosses between states but JSON.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;
use mlua::thread::ThreadStatus;
use mlua::{Lua, Table, Thread, Value};

use super::sessions::{field, options, text_arg, whole_number};
use super::{ApiContext, host_async_reply, host_fn};
use crate::convert::{from_lua, to_lua};
use crate::error::{ErrorCode, HostError};
use crate::limits::{CALL_BUDGET, CALL_IO_BYTES, MAX_CALL_BUDGET, MAX_CALL_DEPTH, MAX_EXPORTS};
use crate::link::AbortOnDrop;
use crate::prelude::reply;
use crate::registry::ExportEntry;

pub(crate) const FEATURES: &[&str] = &["libraries", "plugin_calls"];

/// How long a caller waits past the call's budget for the callee's own timeout to arrive.
const CALLER_GRACE: Duration = Duration::from_millis(500);

/// How a plugin thread reaches the other plugins. Implemented by the manager (`peers_host.rs`).
pub trait Peers: Send + Sync {
    /// Runs `export` of plugin `to` for plugin `from` at call depth `depth` (1 for a call made
    /// outside any export). Called on a plugin thread; the future is `Send` because it is spawned
    /// on the server runtime, where the callee's job queue lives, and aborted with the caller.
    fn call(
        &self,
        from: String,
        to: String,
        export: String,
        args: serde_json::Value,
        depth: u32,
        deadline: Instant,
    ) -> BoxFuture<'static, Result<serde_json::Value, PeerError>>;
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PeerError {
    #[error("{0}")]
    NotFound(String),
    /// The callee raised; the message only (its traceback stays in the callee's log).
    #[error("{0}")]
    Failed(String),
    #[error("the call exceeded its time budget")]
    Timeout,
    #[error("the plugin is busy")]
    Busy,
    #[error("the plugin has stopped")]
    Stopped,
    /// Arguments or result were not valid JSON values, or too large.
    #[error("{0}")]
    Invalid(String),
}

impl PeerError {
    /// What the calling plugin sees. (A method, not `From`: a second `From` for `HostError` would
    /// make every `?` in a closure of the other API modules ambiguous.)
    fn into_host(self) -> HostError {
        let code = match &self {
            PeerError::NotFound(_) => ErrorCode::NotFound,
            PeerError::Failed(_) => ErrorCode::Failed,
            PeerError::Timeout => ErrorCode::Timeout,
            PeerError::Busy => ErrorCode::Limit,
            PeerError::Stopped => ErrorCode::Exited,
            PeerError::Invalid(_) => ErrorCode::InvalidArgument,
        };
        HostError::new(code, self.to_string())
    }
}

/// The depth of each Luau thread that runs an export handler or a task spawned from one.
/// Finished threads are swept on every change, so the table holds only live chains. A handler's
/// own entry carries its call's number and is dropped when that call ends, finished or not.
#[derive(Default)]
pub struct PeerState {
    depths: RefCell<Vec<(Thread, u32, Option<u64>)>>,
    /// Export calls whose handler has not entered yet, by the address of the call's `ctx` table,
    /// which the handler passes to `enter`. (Jobs interleave, so "the next enter" would not do.)
    armed: RefCell<Vec<(usize, u64)>>,
    next_call: Cell<u64>,
}

impl PeerState {
    /// Forgets the threads that are no longer live. mlua recycles a finished coroutine for the
    /// next call, so this runs before every call into Luau (`prelude::invoke`): a recycled
    /// thread never carries the depth of the chain it ran before.
    pub(crate) fn sweep(&self) {
        let Ok(mut depths) = self.depths.try_borrow_mut() else {
            return;
        };
        if depths.is_empty() {
            return;
        }
        depths.retain(|(t, _, _)| {
            matches!(
                t.status(),
                ThreadStatus::Resumable | ThreadStatus::Running | ThreadStatus::Normal
            )
        });
    }

    fn enter(&self, thread: Thread, depth: u32, ctx: Option<usize>) {
        self.sweep();
        let call = ctx.and_then(|ptr| {
            let mut armed = self.armed.borrow_mut();
            let at = armed.iter().position(|(p, _)| *p == ptr)?;
            Some(armed.swap_remove(at).1)
        });
        let mut depths = self.depths.borrow_mut();
        match depths.iter_mut().find(|(t, _, _)| *t == thread) {
            Some(entry) => {
                entry.1 = depth;
                entry.2 = call.or(entry.2);
            }
            None => depths.push((thread, depth, call)),
        }
    }

    /// Numbers the export call about to start with context table `ctx`; its handler's `enter`
    /// passes that table and so records the number.
    pub(crate) fn arm(&self, ctx: &mlua::Table) -> u64 {
        let call = self.next_call.get().wrapping_add(1);
        self.next_call.set(call);
        self.armed
            .borrow_mut()
            .push((ctx.to_pointer() as usize, call));
        call
    }

    /// The export call `call` ended: drop its handler's entry, live or not.
    pub(crate) fn forget(&self, call: u64) {
        if let Ok(mut armed) = self.armed.try_borrow_mut() {
            armed.retain(|(_, c)| *c != call);
        }
        if let Ok(mut depths) = self.depths.try_borrow_mut() {
            depths.retain(|(_, _, c)| *c != Some(call));
        }
    }

    fn depth_of(&self, thread: &Thread) -> u32 {
        self.depths
            .borrow()
            .iter()
            .find(|(t, _, _)| t == thread)
            .map_or(0, |(_, d, _)| *d)
    }
}

/// The call depth of the thread running now; 0 outside any export handler.
pub(crate) fn current_depth(lua: &Lua, cx: &ApiContext) -> u32 {
    cx.ext.peers.depth_of(&lua.current_thread())
}

fn json_size_ok(value: &serde_json::Value) -> bool {
    serde_json::to_vec(value).is_ok_and(|bytes| bytes.len() <= CALL_IO_BYTES)
}

fn export(cx: &ApiContext, name: Value, handler: Value) -> Result<(), HostError> {
    let mut reg = cx.registry.borrow_mut();
    if !reg.open {
        return Err(HostError::invalid_argument(
            "h7.export can only be called while the plugin loads",
        ));
    }
    let name = text_arg(&name, "h7.export(name, fn): the name")?;
    if !h7_protocol::plugin::is_tool_name(&name) {
        return Err(HostError::invalid_argument(format!(
            "h7.export: {name:?} is not a valid name (letters, digits, _ and -, at most 64)"
        )));
    }
    let Value::Function(handler) = handler else {
        return Err(HostError::invalid_argument(
            "h7.export(name, fn): fn must be a function",
        ));
    };
    if reg.exports.iter().any(|e| e.name == name) {
        return Err(HostError::invalid_argument(format!(
            "h7.export: {name} is exported already"
        )));
    }
    if reg.exports.len() >= MAX_EXPORTS {
        return Err(HostError::new(
            ErrorCode::Limit,
            format!("h7.export: at most {MAX_EXPORTS} exports"),
        ));
    }
    reg.exports.push(ExportEntry { name, handler });
    Ok(())
}

struct CallPlan {
    to: String,
    export: String,
    args: serde_json::Value,
    depth: u32,
    deadline: Instant,
}

fn call_plan(
    lua: &Lua,
    cx: &ApiContext,
    to: Value,
    name: Value,
    args: Value,
    opts: Value,
) -> Result<CallPlan, HostError> {
    let to = text_arg(
        &to,
        "h7.plugins.call(plugin, name, args?, opts?): the plugin",
    )?;
    let export = text_arg(
        &name,
        "h7.plugins.call(plugin, name, args?, opts?): the name",
    )?;
    cx.grants.peer(&to)?;
    let args: serde_json::Value = match args {
        Value::Nil => serde_json::Value::Null,
        value => from_lua(lua, value)
            .map_err(|e| HostError::invalid_argument(format!("h7.plugins.call: args: {e}")))?,
    };
    if !json_size_ok(&args) {
        return Err(HostError::new(
            ErrorCode::Limit,
            format!("h7.plugins.call: args are larger than {CALL_IO_BYTES} bytes"),
        ));
    }
    let opts = options(&opts, "h7.plugins.call")?;
    let budget = match field(&opts, "timeout") {
        Value::Nil => CALL_BUDGET,
        value => whole_number(&value)
            .map(Duration::from_millis)
            .filter(|d| !d.is_zero() && *d <= MAX_CALL_BUDGET)
            .ok_or_else(|| {
                HostError::invalid_argument(format!(
                    "h7.plugins.call: opts.timeout is a number of milliseconds, 1 to {}",
                    MAX_CALL_BUDGET.as_millis()
                ))
            })?,
    };
    let depth = current_depth(lua, cx) + 1;
    if depth > MAX_CALL_DEPTH {
        return Err(HostError::new(
            ErrorCode::Limit,
            format!("h7.plugins.call: calls nest at most {MAX_CALL_DEPTH} deep"),
        ));
    }
    Ok(CallPlan {
        to,
        export,
        args,
        depth,
        deadline: Instant::now() + budget,
    })
}

pub(super) fn install(lua: &Lua, raw: &Table, cx: &Rc<ApiContext>) -> mlua::Result<()> {
    let c = Rc::clone(cx);
    raw.set(
        "peers_export",
        host_fn(lua, move |lua, (name, handler): (Value, Value)| {
            reply(lua, export(&c, name, handler))
        })?,
    )?;
    let c = Rc::clone(cx);
    raw.set(
        "peers_call",
        host_async_reply(
            lua,
            move |lua, (to, name, args, opts): (Value, Value, Value, Value)| {
                let plan = call_plan(lua, &c, to, name, args, opts);
                let peers = c.peers.clone();
                let runtime = c.link.as_ref().map(|l| l.runtime.clone());
                let from = c.name.clone();
                async move {
                    let plan = plan?;
                    let Some(peers) = peers else {
                        return Err(HostError::new(
                            ErrorCode::Internal,
                            "plugin calls need a running server",
                        ));
                    };
                    let future = peers.call(
                        from,
                        plan.to,
                        plan.export,
                        plan.args,
                        plan.depth,
                        plan.deadline,
                    );
                    // The callee enforces the budget (and counts the fault); the grace lets its answer
                    // arrive before the caller stops waiting.
                    let wait_until = plan.deadline + CALLER_GRACE;
                    let result = match runtime {
                        // On the server runtime, where the callee's job queue lives; aborted if this
                        // caller stops waiting.
                        Some(runtime) => {
                            let joined = AbortOnDrop(runtime.spawn(future));
                            match tokio::time::timeout_at(wait_until.into(), joined).await {
                                Err(_) => return Err(PeerError::Timeout.into_host()),
                                Ok(Err(join)) => {
                                    return Err(HostError::new(
                                        ErrorCode::Internal,
                                        join.to_string(),
                                    ));
                                }
                                Ok(Ok(result)) => result.map_err(PeerError::into_host)?,
                            }
                        }
                        None => match tokio::time::timeout_at(wait_until.into(), future).await {
                            Err(_) => return Err(PeerError::Timeout.into_host()),
                            Ok(result) => result.map_err(PeerError::into_host)?,
                        },
                    };
                    Ok(JsonValue(result))
                }
            },
        )?,
    )?;
    let c = Rc::clone(cx);
    raw.set(
        "peers_depth",
        host_fn(lua, move |lua, ()| Ok(current_depth(lua, &c)))?,
    )?;
    let c = Rc::clone(cx);
    raw.set(
        "peers_enter",
        host_fn(lua, move |lua, (depth, ctx): (u32, Option<mlua::Table>)| {
            c.ext.peers.enter(
                lua.current_thread(),
                depth.min(MAX_CALL_DEPTH),
                ctx.map(|t| t.to_pointer() as usize),
            );
            Ok(())
        })?,
    )?;
    Ok(())
}

/// A JSON result, converted on the plugin thread once the call has returned.
struct JsonValue(serde_json::Value);

impl mlua::IntoLua for JsonValue {
    fn into_lua(self, lua: &Lua) -> mlua::Result<Value> {
        to_lua(lua, &self.0)
    }
}

/// Tests only: `h7.__test_enter(depth)`, so a test can stand where an export handler stands.
#[cfg(test)]
pub(crate) fn install_test_enter(lua: &Lua, h7: &Table) -> mlua::Result<()> {
    let cx = lua
        .app_data_ref::<Rc<ApiContext>>()
        .map(|c| Rc::clone(&c))
        .ok_or_else(|| mlua::Error::runtime("no ApiContext"))?;
    h7.raw_set(
        "__test_enter",
        host_fn(lua, move |lua, depth: u32| {
            cx.ext.peers.enter(lua.current_thread(), depth, None);
            Ok(())
        })?,
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::permissions::Grants;
    use crate::test_util::{TestState, on_plugin_thread};
    use h7_protocol::plugin::PermissionSet;
    use std::sync::Arc;
    use std::sync::Mutex;
    use std::time::Duration;

    /// One recorded call: from, to, export, args, depth.
    type Call = (String, String, String, serde_json::Value, u32);

    /// Answers every call with its own arguments and depth, and records it.
    #[derive(Default)]
    struct Echo {
        calls: Mutex<Vec<Call>>,
    }

    impl Peers for Echo {
        fn call(
            &self,
            from: String,
            to: String,
            export: String,
            args: serde_json::Value,
            depth: u32,
            _: Instant,
        ) -> BoxFuture<'static, Result<serde_json::Value, PeerError>> {
            self.calls.lock().unwrap().push((
                from,
                to.clone(),
                export.clone(),
                args.clone(),
                depth,
            ));
            Box::pin(async move {
                match export.as_str() {
                    "missing" => Err(PeerError::NotFound(format!(
                        "plugin {to} exports no function missing"
                    ))),
                    "boom" => Err(PeerError::Failed("calc: division by zero".into())),
                    "slow" => Err(PeerError::Timeout),
                    _ => Ok(serde_json::json!({ "args": args, "depth": depth })),
                }
            })
        }
    }

    fn state(plugins: &[&str], peers: Arc<Echo>) -> TestState {
        let grants = Grants::new(
            "test-plugin",
            std::path::Path::new("/p"),
            PermissionSet {
                plugins: plugins.iter().map(|p| p.to_string()).collect(),
                ..Default::default()
            },
        );
        TestState::with_peers(grants, peers)
    }

    #[test]
    fn calls_need_the_peer_grant_and_carry_json_and_depth() {
        on_plugin_thread(|| async {
            let echo = Arc::new(Echo::default());
            let st = state(&["calc"], Arc::clone(&echo));
            let out = st
                .run(
                    r#"local r = h7.plugins.call("calc", "add", { a = 1, b = 2 })
                       local ok, e = pcall(h7.plugins.call, "other", "add", {})
                       local ok2, e2 = pcall(h7.plugins.call, "calc", "missing")
                       local ok3, e3 = pcall(h7.plugins.call, "calc", "boom")
                       local ok4, e4 = pcall(h7.plugins.call, "calc", "slow")
                       local ok5, e5 = pcall(h7.plugins.call, "calc", "x", nil, { timeout = 61000 })
                       return r.args.a + r.args.b, r.depth, e.code, e2.code, e3.code .. ":" .. e3.message,
                              e4.code, e5.code"#,
                    Duration::from_secs(2),
                )
                .await
                .unwrap();
            let v: Vec<String> = out
                .into_iter()
                .map(|v| v.to_string().unwrap_or_default())
                .collect();
            assert_eq!(
                v,
                [
                    "3",
                    "1",
                    "permission_denied",
                    "not_found",
                    "failed:calc: division by zero",
                    "timeout",
                    "invalid_argument"
                ]
            );
            let calls = echo.calls.lock().unwrap();
            assert_eq!(calls[0].0, "test-plugin");
            assert_eq!((calls[0].1.as_str(), calls[0].2.as_str()), ("calc", "add"));
            assert_eq!(calls[0].4, 1);
            assert!(
                calls.iter().all(|c| c.1 == "calc"),
                "the denied call never left"
            );
        });
    }

    #[test]
    fn depth_comes_from_the_calling_thread_and_tasks_inherit_it() {
        on_plugin_thread(|| async {
            let echo = Arc::new(Echo::default());
            let st = state(&["calc"], Arc::clone(&echo));
            // Pretend this thread runs an export handler at depth 3, as the callee side records it.
            let out = st
                .run(
                    r#"h7.__test_enter(3)
                       local here = h7.plugins.call("calc", "x").depth
                       local t = h7.task.spawn(function() return h7.plugins.call("calc", "x").depth end)
                       local inherited = t:join()
                       h7.__test_enter(4)
                       local ok, e = pcall(h7.plugins.call, "calc", "x")
                       return here, inherited, e.code"#,
                    Duration::from_secs(2),
                )
                .await
                .unwrap();
            let v: Vec<String> = out
                .into_iter()
                .map(|v| v.to_string().unwrap_or_default())
                .collect();
            assert_eq!(v, ["4", "4", "limit"]);
        });
    }

    #[test]
    fn export_is_for_load_time_with_names_and_a_limit() {
        on_plugin_thread(|| async {
            let st = state(&[], Arc::new(Echo::default()));
            st.open_registry();
            let out = st
                .run(
                    r#"h7.export("add", function(a) return a.x + a.y end)
                       local ok1, e1 = pcall(h7.export, "add", function() end)
                       local ok2, e2 = pcall(h7.export, "bad name", function() end)
                       local ok3, e3 = pcall(h7.export, "f", 42)
                       return e1.message, e2.code, e3.code"#,
                    Duration::from_secs(1),
                )
                .await
                .unwrap();
            let v: Vec<String> = out
                .into_iter()
                .map(|v| v.to_string().unwrap_or_default())
                .collect();
            assert_eq!(
                v,
                [
                    "h7.export: add is exported already",
                    "invalid_argument",
                    "invalid_argument"
                ]
            );
            assert_eq!(st.registry.borrow().exports.len(), 1);
            st.close_registry();
            let e = st
                .run(
                    r#"local ok, e = pcall(h7.export, "late", function() end) return e.message"#,
                    Duration::from_secs(1),
                )
                .await
                .unwrap();
            assert_eq!(
                e.into_iter().next().unwrap().to_string().unwrap(),
                "h7.export can only be called while the plugin loads"
            );
        });
    }

    #[test]
    fn a_handler_entry_is_forgotten_when_its_call_ends_even_if_still_suspended() {
        let lua = crate::sandbox::new_state().unwrap();
        let state = PeerState::default();
        let body = || {
            let f: mlua::Function = lua.load("return function() end").eval().unwrap();
            lua.create_thread(f).unwrap()
        };
        let (handler, task) = (body(), body());
        let ctx = lua.create_table().unwrap();
        let call = state.arm(&ctx);
        state.enter(task.clone(), 2, None);
        state.enter(handler.clone(), 2, Some(ctx.to_pointer() as usize));
        assert_eq!(state.depth_of(&handler), 2);
        // Both threads are still resumable; the call's end drops only the handler's entry.
        state.forget(call);
        assert_eq!(state.depth_of(&handler), 0);
        assert_eq!(state.depth_of(&task), 2);
    }
}
