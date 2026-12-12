//! The `ctx` tables a plugin function gets: one for hooks, one for commands, one for status.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use h7_protocol::event::NoticeLevel;
use h7_server::plugins::{SessionActions, StatusCx, refuse_unasked_mode};
use h7_server::session::SessionError;
use mlua::{Function, Lua, MultiValue, Table, Value};

use super::sessions::{no_server, on_server};
use super::{core_host_error, host_async_reply, host_fn};
use crate::convert::to_lua;
use crate::error::{ErrorCode, HostError};
use crate::link::{AbortOnDrop, SessionLink};
use crate::prelude::reply;

/// `{ session, approve, attach }`; approvals land in `approvals`.
pub(crate) fn hook_ctx(
    lua: &Lua,
    wrap: &Function,
    memory_for: &Function,
    plugin: &str,
    session: &str,
    approvals: Rc<RefCell<Vec<(String, bool)>>>,
    link: Option<SessionLink>,
) -> mlua::Result<Table> {
    let approve = host_fn(lua, move |lua, (id, allowed): (Value, Value)| {
        let result = match (id, allowed) {
            (Value::String(id), Value::Boolean(allowed)) => match id.to_str() {
                Ok(id) => {
                    approvals.borrow_mut().push((id.to_string(), allowed));
                    Ok(())
                }
                Err(_) => Err(HostError::invalid_argument(
                    "ctx.approve: the id is not UTF-8",
                )),
            },
            _ => Err(HostError::invalid_argument(
                "ctx.approve(id, allowed): a string and a boolean",
            )),
        };
        reply(lua, result)
    })?;
    let ctx = lua.create_table()?;
    ctx.set("session", session)?;
    ctx.set("approve", wrap.call::<Function>(approve)?)?;
    ctx.set("attach", attach_fn(lua, wrap, plugin, session, link)?)?;
    ctx.set("memory", memory_for.call::<Table>(session)?)?;
    ctx.set_readonly(true);
    Ok(ctx)
}

/// `ctx.attach(text)`: context for the session's next user message, from this plugin.
fn attach_fn(
    lua: &Lua,
    wrap: &Function,
    plugin: &str,
    session: &str,
    link: Option<SessionLink>,
) -> mlua::Result<Function> {
    let (plugin, session) = (plugin.to_string(), session.to_string());
    // `SessionActions::attach` is synchronous and takes only std locks: safe on the plugin thread.
    let attach = host_fn(lua, move |lua, text: Value| {
        let result = (|| {
            let text = match text {
                Value::String(s) => s.to_str().map(|s| s.to_string()).map_err(|_| {
                    HostError::invalid_argument("ctx.attach: the text is not UTF-8")
                })?,
                _ => return Err(HostError::invalid_argument("ctx.attach(text): a string")),
            };
            let link = link.as_ref().ok_or_else(no_server)?;
            link.actions
                .attach(&session, &plugin, text)
                .map_err(core_host_error)
        })();
        reply(lua, result)
    })?;
    wrap.call::<Function>(attach)
}

/// The ctx function that switches the own session's model (or, with `mode`, its mode).
fn switch_fn(
    lua: &Lua,
    wrap: &Function,
    session: &str,
    link: Option<SessionLink>,
    mode: bool,
) -> mlua::Result<Function> {
    let session = session.to_string();
    let switch = host_async_reply(lua, move |_lua, name: Value| {
        let (id, link) = (session.clone(), link.clone());
        let name = match name {
            Value::String(s) => s.to_str().map(|s| s.to_string()).ok(),
            _ => None,
        };
        async move {
            let what = if mode {
                "ctx.set_mode"
            } else {
                "ctx.set_model"
            };
            let name =
                name.ok_or_else(|| HostError::invalid_argument(format!("{what}(name): a string")))?;
            if mode {
                // Also refused by the server's actions; checked here so no call is made.
                if let Some(backend) = link.as_ref().and_then(|l| l.actions.backend_info(&id).ok())
                {
                    refuse_unasked_mode(&backend, Some(&name)).map_err(core_host_error)?;
                }
            }
            on_server(link, move |actions| async move {
                if mode {
                    // Called by path: tests/source_rules.rs keeps the method-call spelling for the sandbox.
                    SessionActions::set_mode(&*actions, &id, name).await
                } else {
                    actions.set_model(&id, name).await
                }
            })
            .await
        }
    })?;
    wrap.call::<Function>(switch)
}

/// What a command or tool ctx says about its session, read once when the ctx is built:
/// `cwd`, `model`, `mode` and the frozen `backend = { name, models, modes }`.
fn session_facts(lua: &Lua, ctx: &Table, session: &str, link: &SessionLink) -> mlua::Result<()> {
    if let Some(info) = link.actions.list().into_iter().find(|s| s.id == session) {
        ctx.set("cwd", info.cwd.to_string_lossy().as_ref())?;
        ctx.set("model", info.model)?;
        ctx.set("mode", info.mode)?;
    }
    if let Ok(backend) = link.actions.backend_info(session) {
        let value = to_lua(
            lua,
            &serde_json::json!({
                "name": backend.name,
                "models": backend.models,
                "modes": backend.modes,
            }),
        )?;
        if let Value::Table(table) = &value {
            for key in ["models", "modes"] {
                if let Ok(list) = table.get::<Table>(key) {
                    list.set_readonly(true);
                }
            }
            table.set_readonly(true);
        }
        ctx.set("backend", value)?;
    }
    Ok(())
}

/// `{ session, send, notice, attach, set_model, set_mode, cwd, model, mode, backend }`.
pub(crate) fn command_ctx(
    lua: &Lua,
    wrap: &Function,
    memory_for: &Function,
    plugin: &str,
    session: &str,
    link: Option<SessionLink>,
) -> mlua::Result<Table> {
    let (send_id, send_link) = (session.to_string(), link.clone());
    // The send waits on the server runtime; the plugin thread only awaits the join handle,
    // and dropping that (budget, poison) aborts the server-side task.
    let send = host_async_reply(lua, move |_lua, text: Value| {
        let (id, link) = (send_id.clone(), send_link.clone());
        let text = match text {
            Value::String(s) => s.to_str().map(|s| s.to_string()).ok(),
            _ => None,
        };
        async move {
            let text =
                text.ok_or_else(|| HostError::invalid_argument("ctx.send(text): a string"))?;
            let link =
                link.ok_or_else(|| HostError::new(ErrorCode::Internal, "no server to send to"))?;
            let actions = Arc::clone(&link.actions);
            let task = AbortOnDrop(
                link.runtime
                    .spawn(async move { actions.send(&id, text).await }),
            );
            match task.await {
                Ok(Ok(turn)) => Ok(turn),
                Ok(Err(error)) => Err(session_host_error(error)),
                Err(error) => Err(HostError::new(ErrorCode::Internal, error.to_string())),
            }
        }
    })?;
    // `SessionActions::notice` is synchronous and takes only std locks: safe to call from the plugin thread.
    let (notice_id, notice_link) = (session.to_string(), link.clone());
    let notice = host_fn(lua, move |lua, (text, level): (Value, Option<String>)| {
        let result = (|| {
            let Value::String(text) = text else {
                return Err(HostError::invalid_argument(
                    "ctx.notice(text, level?): a string",
                ));
            };
            let text = text
                .to_str()
                .map_err(|_| HostError::invalid_argument("ctx.notice: the text is not UTF-8"))?
                .to_string();
            let level = match level.as_deref() {
                None | Some("info") => NoticeLevel::Info,
                Some("warn") => NoticeLevel::Warn,
                Some("error") => NoticeLevel::Error,
                Some(other) => {
                    return Err(HostError::invalid_argument(format!(
                        "ctx.notice: unknown level '{other}'"
                    )));
                }
            };
            let link = notice_link
                .as_ref()
                .ok_or_else(|| HostError::new(ErrorCode::Internal, "no server to notify"))?;
            link.actions
                .notice(&notice_id, level, text)
                .map_err(session_host_error)
        })();
        reply(lua, result)
    })?;
    let ctx = lua.create_table()?;
    ctx.set("session", session)?;
    ctx.set("send", wrap.call::<Function>(send)?)?;
    ctx.set("notice", wrap.call::<Function>(notice)?)?;
    ctx.set(
        "attach",
        attach_fn(lua, wrap, plugin, session, link.clone())?,
    )?;
    ctx.set(
        "set_model",
        switch_fn(lua, wrap, session, link.clone(), false)?,
    )?;
    ctx.set(
        "set_mode",
        switch_fn(lua, wrap, session, link.clone(), true)?,
    )?;
    ctx.set("memory", memory_for.call::<Table>(session)?)?;
    if let Some(link) = &link {
        session_facts(lua, &ctx, session, link)?;
    }
    ctx.set_readonly(true);
    Ok(ctx)
}

/// The ctx of a plugin tool: a command's for the session whose agent called it, and without
/// one (a call from outside an agent) a table whose session actions raise `invalid_argument`.
pub(crate) fn tool_ctx(
    lua: &Lua,
    wrap: &Function,
    memory_for: &Function,
    plugin: &str,
    session: Option<&str>,
    link: Option<SessionLink>,
) -> mlua::Result<Table> {
    if let Some(session) = session {
        return command_ctx(lua, wrap, memory_for, plugin, session, link);
    }
    let ctx = lua.create_table()?;
    for name in ["send", "attach", "notice", "set_model", "set_mode"] {
        let refuse = host_fn(lua, |lua, _: MultiValue| {
            reply::<()>(
                lua,
                Err(HostError::invalid_argument("no session for this call")),
            )
        })?;
        ctx.set(name, wrap.call::<Function>(refuse)?)?;
    }
    ctx.set("memory", memory_for.call::<Table>(Value::Nil)?)?;
    ctx.set_readonly(true);
    Ok(ctx)
}

fn session_host_error(error: SessionError) -> HostError {
    match error {
        SessionError::NotFound(id) => {
            HostError::new(ErrorCode::NotFound, format!("no session {id}"))
        }
        SessionError::Exited(id) => {
            HostError::new(ErrorCode::Exited, format!("session {id} has exited"))
        }
        other => HostError::new(ErrorCode::Internal, other.to_string()),
    }
}

/// `{ session, state, cwd, model, input_tokens, output_tokens, cost_usd }`.
pub(crate) fn status_ctx(lua: &Lua, cx: &StatusCx) -> mlua::Result<Table> {
    let ctx = lua.create_table()?;
    ctx.set("session", cx.session.as_str())?;
    ctx.set(
        "state",
        match cx.state {
            h7_protocol::event::SessionState::Starting => "starting",
            h7_protocol::event::SessionState::Running => "running",
            h7_protocol::event::SessionState::Idle => "idle",
            h7_protocol::event::SessionState::Exited => "exited",
        },
    )?;
    ctx.set("cwd", cx.cwd.to_string_lossy().as_ref())?;
    ctx.set("model", cx.model.as_deref())?;
    ctx.set("input_tokens", cx.input_tokens as f64)?;
    ctx.set("output_tokens", cx.output_tokens as f64)?;
    ctx.set("cost_usd", cx.cost_usd)?;
    ctx.set_readonly(true);
    Ok(ctx)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    use h7_protocol::event::SessionState;

    use super::*;
    use crate::error::HandlerError;
    use crate::permissions::Grants;
    use crate::test_util::{RecordingActions, SECOND, TestState, on_plugin_thread, runtime};

    fn num(value: &Value) -> Option<f64> {
        match value {
            Value::Integer(n) => Some(*n as f64),
            Value::Number(n) => Some(*n),
            _ => None,
        }
    }

    #[test]
    fn hook_ctx_collects_approvals() {
        on_plugin_thread(|| async {
            let st = TestState::new();
            let approvals = Rc::new(RefCell::new(Vec::new()));
            let ctx = hook_ctx(
                &st.lua,
                &st.wrap,
                &st.memory_for,
                "test-plugin",
                "s1",
                Rc::clone(&approvals),
                None,
            )
            .unwrap();
            let f = st.function(
                r#"local ctx = ...
                   ctx.approve("a1", true) ctx.approve("a2", false)
                   return ctx.session"#,
            );
            let values = st.call(&f, ctx.clone(), SECOND).await.unwrap();
            assert_eq!(values[0].to_string().unwrap(), "s1");
            assert_eq!(
                *approvals.borrow(),
                [("a1".to_string(), true), ("a2".to_string(), false)]
            );
            let f = st.function(
                r#"local ctx = ...
                   local _, e = pcall(ctx.approve, 1, true)
                   local ok = pcall(function() ctx.session = "x" end)
                   return e.code, ok"#,
            );
            let values = st.call(&f, ctx, SECOND).await.unwrap();
            assert_eq!(values[0].to_string().unwrap(), "invalid_argument");
            assert_eq!(values[1], Value::Boolean(false));
        });
    }

    #[test]
    fn command_ctx_sends_and_notices_through_the_link() {
        let rt = runtime();
        let handle = rt.handle().clone();
        let actions = Arc::new(RecordingActions::default());
        let link = SessionLink {
            runtime: handle,
            actions: actions.clone(),
        };
        let probe = actions.clone();
        on_plugin_thread(move || async move {
            let st = TestState::new();
            let ctx = command_ctx(
                &st.lua,
                &st.wrap,
                &st.memory_for,
                "test-plugin",
                "s1",
                Some(link),
            )
            .unwrap();
            let f = st.function(
                r#"local ctx = ...
                   local turn = ctx.send("hi")
                   ctx.notice("n")
                   ctx.notice("n", "warn")
                   local _, e = pcall(ctx.notice, "n", "loud")
                   return turn, e.code"#,
            );
            let values = st.call(&f, ctx, SECOND).await.unwrap();
            assert_eq!(num(&values[0]), Some(3.0));
            assert_eq!(values[1].to_string().unwrap(), "invalid_argument");
            assert_eq!(
                *probe.calls.lock().unwrap(),
                ["send s1 hi", "notice s1 Info n", "notice s1 Warn n",]
            );
            let thread = probe.thread.lock().unwrap().clone().unwrap();
            assert!(!thread.starts_with("h7-plugin"), "{thread}");

            let ctx =
                command_ctx(&st.lua, &st.wrap, &st.memory_for, "test-plugin", "s1", None).unwrap();
            let f = st.function(
                r#"local ctx = ...
                   local _, e = pcall(ctx.send, "x")
                   return e.code"#,
            );
            let values = st.call(&f, ctx, SECOND).await.unwrap();
            assert_eq!(values[0].to_string().unwrap(), "internal");
        });
        drop(rt);
    }

    #[test]
    fn a_dropped_send_aborts_its_server_task() {
        let rt = runtime();
        let actions = Arc::new(RecordingActions::default());
        let link = SessionLink {
            runtime: rt.handle().clone(),
            actions: actions.clone(),
        };
        let hung = Arc::clone(&actions.hung);
        on_plugin_thread(move || async move {
            let st = TestState::new();
            let ctx = command_ctx(
                &st.lua,
                &st.wrap,
                &st.memory_for,
                "test-plugin",
                "s1",
                Some(link),
            )
            .unwrap();
            let f = st.function(r#"local ctx = ... ctx.send("hang")"#);
            let result = st.call(&f, ctx, Duration::from_millis(100)).await;
            assert!(matches!(result, Err(HandlerError::Budget)), "{result:?}");
        });
        let started = std::time::Instant::now();
        while !hung.load(Ordering::SeqCst) {
            assert!(
                started.elapsed() < Duration::from_secs(1),
                "the server task was not aborted"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(rt);
    }

    #[test]
    fn status_ctx_carries_the_session_facts() {
        on_plugin_thread(|| async {
            let st = TestState::new();
            let mut cx = StatusCx {
                session: "s".into(),
                state: SessionState::Idle,
                model: Some("m".into()),
                input_tokens: 5,
                output_tokens: 7,
                cost_usd: Some(0.5),
                cwd: std::env::temp_dir(),
            };
            let source = r#"local ctx = ...
                return ctx.session, ctx.state, ctx.model, ctx.input_tokens, ctx.output_tokens, ctx.cost_usd"#;
            let f = st.function(source);
            let values = st
                .call(&f, status_ctx(&st.lua, &cx).unwrap(), SECOND)
                .await
                .unwrap();
            assert_eq!(values[0].to_string().unwrap(), "s");
            assert_eq!(values[1].to_string().unwrap(), "idle");
            assert_eq!(values[2].to_string().unwrap(), "m");
            assert_eq!(num(&values[3]), Some(5.0));
            assert_eq!(num(&values[4]), Some(7.0));
            assert_eq!(num(&values[5]), Some(0.5));
            cx.model = None;
            cx.cost_usd = None;
            let values = st
                .call(&f, status_ctx(&st.lua, &cx).unwrap(), SECOND)
                .await
                .unwrap();
            assert_eq!(values[2], Value::Nil);
            assert_eq!(values[5], Value::Nil);
        });
    }

    fn state_with_link(rt: &tokio::runtime::Runtime) -> (Arc<RecordingActions>, SessionLink) {
        let actions = Arc::new(RecordingActions::default());
        let link = SessionLink {
            runtime: rt.handle().clone(),
            actions: actions.clone(),
        };
        (actions, link)
    }

    fn no_grants() -> Grants {
        Grants::none("test-plugin", std::path::Path::new("."))
    }

    #[test]
    fn command_ctx_has_the_session_facts() {
        let rt = runtime();
        let (_actions, link) = state_with_link(&rt);
        on_plugin_thread(move || async move {
            let st = TestState::new();
            let ctx = command_ctx(
                &st.lua,
                &st.wrap,
                &st.memory_for,
                "test-plugin",
                "a",
                Some(link.clone()),
            )
            .unwrap();
            let f = st.function(
                r#"local ctx = ...
                   local frozen = not pcall(function() ctx.backend.name = "x" end)
                   local frozen_list = not pcall(function() table.insert(ctx.backend.models, "x") end)
                   return ctx.cwd, ctx.model, tostring(ctx.mode), ctx.backend.name,
                       table.concat(ctx.backend.models, ","), table.concat(ctx.backend.modes, ","),
                       frozen, frozen_list"#,
            );
            let values = st.call(&f, ctx, SECOND).await.unwrap();
            assert_eq!(
                values[0].to_string().unwrap(),
                std::env::temp_dir().to_string_lossy()
            );
            assert_eq!(values[1].to_string().unwrap(), "fake-1");
            assert_eq!(values[2].to_string().unwrap(), "nil");
            assert_eq!(values[3].to_string().unwrap(), "fake");
            assert_eq!(values[4].to_string().unwrap(), "fake-1,fake-2");
            assert_eq!(values[5].to_string().unwrap(), "");
            assert_eq!(values[6], Value::Boolean(true));
            assert_eq!(values[7], Value::Boolean(true));

            // A session without a model reports nil.
            let ctx = command_ctx(
                &st.lua,
                &st.wrap,
                &st.memory_for,
                "test-plugin",
                "b",
                Some(link),
            )
            .unwrap();
            let f = st.function(r#"local ctx = ... return tostring(ctx.model)"#);
            let values = st.call(&f, ctx, SECOND).await.unwrap();
            assert_eq!(values[0].to_string().unwrap(), "nil");
        });
        drop(rt);
    }

    #[test]
    fn attach_and_switch_go_to_the_own_session() {
        let rt = runtime();
        let (actions, link) = state_with_link(&rt);
        on_plugin_thread(move || async move {
            // No grant at all: these are about the plugin's own session.
            let st = TestState::with_parts(no_grants(), Some(link.clone()));
            let ctx = command_ctx(
                &st.lua,
                &st.wrap,
                &st.memory_for,
                "test-plugin",
                "s1",
                Some(link),
            )
            .unwrap();
            let f = st.function(
                r#"local ctx = ...
                   ctx.attach("x")
                   ctx.set_model("m")
                   ctx["set_mode"]("plan")
                   local _, e = pcall(ctx.attach, 5)
                   return e.code"#,
            );
            let values = st.call(&f, ctx, SECOND).await.unwrap();
            assert_eq!(values[0].to_string().unwrap(), "invalid_argument");
        });
        assert_eq!(
            *actions.calls.lock().unwrap(),
            [
                "attach s1 test-plugin x",
                "set_model s1 m",
                "set_mode s1 plan"
            ]
        );
        drop(rt);
    }

    #[test]
    fn set_mode_refuses_modes_that_never_ask() {
        let rt = runtime();
        let (actions, link) = state_with_link(&rt);
        on_plugin_thread(move || async move {
            let st = TestState::with_parts(no_grants(), Some(link.clone()));
            let ctx = command_ctx(
                &st.lua,
                &st.wrap,
                &st.memory_for,
                "test-plugin",
                "s1",
                Some(link),
            )
            .unwrap();
            let f = st.function(
                r#"local ctx = ...
                   local codes = {}
                   for _, mode in { "bypassPermissions", "dontAsk", "full-access", "acceptEdits" } do
                       local ok, e = pcall(ctx.set_mode, mode)
                       table.insert(codes, ok and "ok" or e.code)
                   end
                   return table.concat(codes, ",")"#,
            );
            let values = st.call(&f, ctx, SECOND).await.unwrap();
            assert_eq!(
                values[0].to_string().unwrap(),
                "permission_denied,permission_denied,permission_denied,permission_denied"
            );
        });
        assert!(actions.calls.lock().unwrap().is_empty());
        drop(rt);
    }

    #[test]
    fn hook_ctx_attach() {
        let rt = runtime();
        let (actions, link) = state_with_link(&rt);
        on_plugin_thread(move || async move {
            let st = TestState::new();
            let approvals = Rc::new(RefCell::new(Vec::new()));
            let ctx = hook_ctx(
                &st.lua,
                &st.wrap,
                &st.memory_for,
                "test-plugin",
                "s1",
                Rc::clone(&approvals),
                Some(link),
            )
            .unwrap();
            let f = st.function(
                r#"local ctx = ...
                   ctx.attach("from a hook")
                   ctx.approve("a1", true)"#,
            );
            st.call(&f, ctx, SECOND).await.unwrap();
            assert_eq!(*approvals.borrow(), [("a1".to_string(), true)]);
        });
        assert_eq!(
            *actions.calls.lock().unwrap(),
            ["attach s1 test-plugin from a hook"]
        );
        drop(rt);
    }

    #[test]
    fn tool_ctx_without_a_session() {
        let rt = runtime();
        let (actions, link) = state_with_link(&rt);
        on_plugin_thread(move || async move {
            let st = TestState::new();
            let ctx = tool_ctx(
                &st.lua,
                &st.wrap,
                &st.memory_for,
                "test-plugin",
                None,
                Some(link.clone()),
            )
            .unwrap();
            let f = st.function(
                r#"local ctx = ...
                   local out = { tostring(ctx.session) }
                   for _, name in { "attach", "send", "notice", "set_model", "set_mode" } do
                       local ok, e = pcall(ctx[name], "x")
                       table.insert(out, (ok and "ok" or e.code) .. ":" .. tostring(e.message))
                   end
                   return table.concat(out, "|")"#,
            );
            let values = st.call(&f, ctx, SECOND).await.unwrap();
            let one = "invalid_argument:no session for this call";
            assert_eq!(
                values[0].to_string().unwrap(),
                format!("nil|{one}|{one}|{one}|{one}|{one}")
            );

            // With a session it is the command's ctx.
            let ctx = tool_ctx(
                &st.lua,
                &st.wrap,
                &st.memory_for,
                "test-plugin",
                Some("s1"),
                Some(link),
            )
            .unwrap();
            let f = st.function(r#"local ctx = ... ctx.notice("n") return ctx.session"#);
            let values = st.call(&f, ctx, SECOND).await.unwrap();
            assert_eq!(values[0].to_string().unwrap(), "s1");
        });
        assert_eq!(*actions.calls.lock().unwrap(), ["notice s1 Info n"]);
        drop(rt);
    }
}
