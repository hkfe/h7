//! The `ctx` tables a plugin function gets: one for hooks, one for commands, one for status.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use h7_protocol::event::NoticeLevel;
use h7_protocol::methods::capability;
use h7_protocol::ui::{PanelSpec, Region, Widget, is_ui_name, limits as ui_limits, panel_id};
use h7_server::plugins::{Origin, StatusCx};
use h7_server::session::SessionError;
use mlua::{Function, Lua, MultiValue, Table, Value};

use super::sessions::{no_server, on_server, text_arg};
use super::ui::UiCx;
use super::{core_host_error, host_async_reply, host_fn};
use crate::convert::{from_lua, to_lua};
use crate::error::{ErrorCode, HostError};
use crate::link::{AbortOnDrop, SessionLink};
use crate::prelude::reply;
use crate::ui_spec::panel_from_lua;

/// `{ session, approve, attach }`; approvals land in `approvals`. The ids in
/// `protected` may be denied but never allowed: they are the user's.
#[allow(clippy::too_many_arguments)]
pub(crate) fn hook_ctx(
    lua: &Lua,
    wrap: &Function,
    memory_for: &Function,
    plugin: &str,
    session: &str,
    approvals: Rc<RefCell<Vec<(String, bool)>>>,
    link: Option<SessionLink>,
    protected: Vec<String>,
) -> mlua::Result<Table> {
    let approve = host_fn(lua, move |lua, (id, allowed): (Value, Value)| {
        let result = match (id, allowed) {
            (Value::String(id), Value::Boolean(allowed)) => match id.to_str() {
                // Only the human allows a tunnel request (or a held message).
                Ok(id) if allowed && protected.iter().any(|p| *p == *id) => Err(HostError::new(
                    ErrorCode::PermissionDenied,
                    format!("ctx.approve: approval {} is the user's to allow", &*id),
                )),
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

/// The ctx function that switches the own session's model. There is no such function for the
/// permission mode: only the user changes it (`/permissions`).
fn switch_fn(
    lua: &Lua,
    wrap: &Function,
    session: &str,
    link: Option<SessionLink>,
) -> mlua::Result<Function> {
    let session = session.to_string();
    let switch = host_async_reply(lua, move |_lua, name: Value| {
        let (id, link) = (session.clone(), link.clone());
        let name = match name {
            Value::String(s) => s.to_str().map(|s| s.to_string()).ok(),
            _ => None,
        };
        async move {
            let name =
                name.ok_or_else(|| HostError::invalid_argument("ctx.set_model(name): a string"))?;
            on_server(link, move |actions| async move {
                actions.set_model(&id, name).await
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

/// `{ session, send, notice, attach, set_model, cwd, model, mode, backend }`.
pub(crate) fn command_ctx(
    lua: &Lua,
    wrap: &Function,
    memory_for: &Function,
    plugin: &str,
    session: &str,
    link: Option<SessionLink>,
) -> mlua::Result<Table> {
    let ctx = session_ctx(lua, wrap, memory_for, plugin, session, link)?;
    ctx.set_readonly(true);
    Ok(ctx)
}

/// A command's ctx table, not yet read-only: `ui_ctx` adds to it.
fn session_ctx(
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
        // Noted only for a send that goes out.
        if text.is_some() && link.is_some() {
            super::task::note_session(&id);
        }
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
    let (notice_id, notice_link, notice_plugin) =
        (session.to_string(), link.clone(), plugin.to_string());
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
            // Named after the plugin: a plugin's line can never pass for the
            // core's own (`permissions: bypassPermissions`).
            link.actions
                .notice(&notice_id, level, format!("[{notice_plugin}] {text}"))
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
    ctx.set("set_model", switch_fn(lua, wrap, session, link.clone())?)?;
    ctx.set("memory", memory_for.call::<Table>(session)?)?;
    if let Some(link) = &link {
        session_facts(lua, &ctx, session, link)?;
    }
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
    let ctx = sessionless_ctx(lua, wrap, memory_for)?;
    ctx.set_readonly(true);
    Ok(ctx)
}

/// A tool ctx without a session, not yet read-only.
fn sessionless_ctx(lua: &Lua, wrap: &Function, memory_for: &Function) -> mlua::Result<Table> {
    let ctx = lua.create_table()?;
    for name in ["send", "attach", "notice", "set_model"] {
        let refuse = host_fn(lua, |lua, _: MultiValue| {
            reply::<()>(
                lua,
                Err(HostError::invalid_argument("no session for this call")),
            )
        })?;
        ctx.set(name, wrap.call::<Function>(refuse)?)?;
    }
    ctx.set("memory", memory_for.call::<Table>(Value::Nil)?)?;
    Ok(ctx)
}

/// The ctx of a command, widget event or overlay: the session's (or a session-less one) plus
/// `{ client, emit, notify, overlay, switch_session }`.
pub(crate) fn ui_ctx(
    lua: &Lua,
    wrap: &Function,
    memory_for: &Function,
    ui: &Rc<UiCx>,
    origin: &Origin,
) -> mlua::Result<Table> {
    let ctx = match origin.session.as_deref() {
        Some(session) => session_ctx(lua, wrap, memory_for, &ui.name, session, ui.link.clone())?,
        None => sessionless_ctx(lua, wrap, memory_for)?,
    };
    let client = origin.client;
    ctx.set("client", client)?;
    ctx.set(
        "emit",
        wrap.call::<Function>(emit_fn(lua, ui, origin.session.clone())?)?,
    )?;

    let u = Rc::clone(ui);
    let notify = host_fn(lua, move |lua, (text, opts): (Value, Value)| {
        let result = match client {
            Some(client) => attached(&u, client, "ctx.notify")
                .and_then(|()| super::ui::notify(&u, Some(client), &text, &opts)),
            None => Err(HostError::invalid_argument("ctx.notify needs a window")),
        };
        reply(lua, result)
    })?;
    ctx.set("notify", wrap.call::<Function>(notify)?)?;

    let u = Rc::clone(ui);
    let overlay = host_fn(lua, move |lua, spec: Value| {
        reply(lua, open_overlay(lua, &u, client, spec))
    })?;
    ctx.set("overlay", wrap.call::<Function>(overlay)?)?;

    let u = Rc::clone(ui);
    let switch = host_fn(lua, move |lua, id: Value| {
        let result = (|| {
            let client = client
                .ok_or_else(|| HostError::invalid_argument("ctx.switch_session needs a window"))?;
            let id = text_arg(&id, "ctx.switch_session(id): the id")?;
            super::ui::hub(&u)?.switch_session(client, id);
            Ok(())
        })();
        reply(lua, result)
    })?;
    ctx.set("switch_session", wrap.call::<Function>(switch)?)?;
    ctx.set_readonly(true);
    Ok(ctx)
}

/// Refuses a window that shows no plugin UI (it never called `ui.attach`, or has gone): what
/// `what` would make there could never be seen, answered or closed.
fn attached(ui: &UiCx, client: u64, what: &str) -> Result<(), HostError> {
    if super::ui::hub(ui)?.is_attached(client) {
        Ok(())
    } else {
        Err(HostError::invalid_argument(format!(
            "{what}: window {client} shows no plugin UI (it has not called ui.attach)"
        )))
    }
}

/// `ctx.overlay(spec)`: an overlay on the window that acted.
fn open_overlay(lua: &Lua, ui: &UiCx, client: Option<u64>, spec: Value) -> Result<(), HostError> {
    let client = client.ok_or_else(|| HostError::invalid_argument("ctx.overlay needs a window"))?;
    attached(ui, client, "ctx.overlay")?;
    let Value::Table(spec) = spec else {
        return Err(HostError::invalid_argument("ctx.overlay(spec): a table"));
    };
    let (fields, handlers) = panel_from_lua(lua, &spec)?;
    if !matches!(fields.region, None | Some(Region::Overlay)) {
        return Err(HostError::invalid_argument(
            "ctx.overlay: an overlay has no other region; sidebar and bottom panels use h7.ui.panel",
        ));
    }
    let panel = PanelSpec {
        id: panel_id(&ui.name, &fields.local, Some(client)),
        plugin: ui.name.clone(),
        region: Region::Overlay,
        title: fields.title,
        order: fields.order,
        width: fields.width,
        height: fields.height,
        session: fields.session,
        client: Some(client),
        events: handlers.events(),
        widget: fields.widget,
    };
    let id = panel.id.clone();
    let hub = super::ui::hub(ui)?;
    if matches!(panel.widget, Widget::Diff { .. }) && !hub.client_has(client, capability::UI_DIFF) {
        return Err(HostError::invalid_argument(format!(
            "ctx.overlay: window {client} cannot draw a diff"
        )));
    }
    hub.upsert(panel).map_err(super::ui::ui_error)?;
    // By the full id: the same overlay open in two windows keeps each window's handlers.
    // Handlers of overlays the hub no longer holds (their window went) are dropped here.
    let mut registry = ui.registry.borrow_mut();
    registry
        .overlays
        .retain(|open, _| *open == id || hub.get(open).is_some());
    registry.overlays.insert(id, handlers);
    Ok(())
}

/// `ctx.emit(name, data)`: checked here, recorded on the server runtime.
fn emit_fn(lua: &Lua, ui: &UiCx, session: Option<String>) -> mlua::Result<Function> {
    let (link, plugin) = (ui.link.clone(), ui.name.clone());
    host_async_reply(lua, move |lua, (name, data): (Value, Value)| {
        let prepared = (|| {
            let session = session
                .clone()
                .ok_or_else(|| HostError::invalid_argument("ctx.emit needs a session"))?;
            let name = text_arg(&name, "ctx.emit(name, data): the name")?;
            if !is_ui_name(&name) {
                return Err(HostError::invalid_argument(format!(
                    "ctx.emit: '{name}' is not an event name"
                )));
            }
            let data: serde_json::Value =
                from_lua(lua, data).map_err(HostError::invalid_argument)?;
            if serde_json::to_vec(&data).map_or(usize::MAX, |b| b.len())
                > ui_limits::MAX_CUSTOM_DATA_BYTES
            {
                return Err(HostError::invalid_argument(
                    "ctx.emit: data is over 64 KiB as JSON",
                ));
            }
            let link = link.clone().ok_or_else(no_server)?;
            Ok((link, session, name, data))
        })();
        let plugin = plugin.clone();
        async move {
            let (link, session, name, data) = prepared?;
            let actions = Arc::clone(&link.actions);
            // On the server runtime: the formatter runs on this plugin's thread, which keeps
            // serving jobs while this one awaits.
            let task = AbortOnDrop(
                link.runtime
                    .spawn(async move { actions.emit(&session, &plugin, &name, data).await }),
            );
            match task.await {
                Ok(Ok(seq)) => Ok(seq),
                Ok(Err(error)) => Err(session_host_error(error)),
                Err(error) => Err(HostError::new(ErrorCode::Internal, error.to_string())),
            }
        }
    })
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
                vec!["t1".into()],
            )
            .unwrap();
            let f = st.function(
                r#"local ctx = ...
                   ctx.approve("a1", true) ctx.approve("a2", false)
                   ctx.approve("t1", false)
                   local _, e = pcall(ctx.approve, "t1", true)
                   assert(e.code == "permission_denied", e.code)
                   return ctx.session"#,
            );
            let values = st.call(&f, ctx.clone(), SECOND).await.unwrap();
            assert_eq!(values[0].to_string().unwrap(), "s1");
            assert_eq!(
                *approvals.borrow(),
                [
                    ("a1".to_string(), true),
                    ("a2".to_string(), false),
                    ("t1".to_string(), false)
                ]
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
                [
                    "send s1 hi",
                    "notice s1 Info [test-plugin] n",
                    "notice s1 Warn [test-plugin] n",
                ]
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
                   local _, e = pcall(ctx.attach, 5)
                   return e.code"#,
            );
            let values = st.call(&f, ctx, SECOND).await.unwrap();
            assert_eq!(values[0].to_string().unwrap(), "invalid_argument");
        });
        assert_eq!(
            *actions.calls.lock().unwrap(),
            ["attach s1 test-plugin x", "set_model s1 m"]
        );
        drop(rt);
    }

    #[test]
    fn a_plugin_has_no_way_to_set_the_mode() {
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
                   local ok, e = pcall(function() return ctx["set_mode"]("plan") end)
                   return tostring(ctx.set_mode) .. "|" .. tostring(ok)"#,
            );
            let values = st.call(&f, ctx, SECOND).await.unwrap();
            assert_eq!(values[0].to_string().unwrap(), "nil|false");
        });
        assert!(
            actions.calls.lock().unwrap().is_empty(),
            "nothing was called"
        );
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
                Vec::new(),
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
                   for _, name in { "attach", "send", "notice", "set_model" } do
                       local ok, e = pcall(ctx[name], "x")
                       table.insert(out, (ok and "ok" or e.code) .. ":" .. tostring(e.message))
                   end
                   return table.concat(out, "|")"#,
            );
            let values = st.call(&f, ctx, SECOND).await.unwrap();
            let one = "invalid_argument:no session for this call";
            assert_eq!(
                values[0].to_string().unwrap(),
                format!("nil|{one}|{one}|{one}|{one}")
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
        assert_eq!(
            *actions.calls.lock().unwrap(),
            ["notice s1 Info [test-plugin] n"]
        );
        drop(rt);
    }

    /// A `UiCx` for `test-plugin` over a link to `actions`.
    fn ui_cx(link: SessionLink) -> Rc<UiCx> {
        Rc::new(UiCx {
            name: "test-plugin".to_owned(),
            registry: Rc::new(RefCell::new(crate::registry::Registry::default())),
            link: Some(link),
        })
    }

    fn ui_link(
        rt: &tokio::runtime::Runtime,
        hub: &h7_server::ui::UiHub,
    ) -> (Arc<RecordingActions>, SessionLink) {
        let actions = Arc::new(RecordingActions {
            ui: Some(hub.clone()),
            ..RecordingActions::default()
        });
        let link = SessionLink {
            runtime: rt.handle().clone(),
            actions: actions.clone(),
        };
        (actions, link)
    }

    fn origin(client: Option<u64>, session: Option<&str>) -> Origin {
        Origin {
            client,
            session: session.map(str::to_owned),
        }
    }

    #[test]
    fn ctx_fields_follow_the_origin() {
        let rt = runtime();
        let hub = h7_server::ui::UiHub::new();
        let (_actions, link) = ui_link(&rt, &hub);
        on_plugin_thread(move || async move {
            let st = TestState::with_parts(no_grants(), Some(link.clone()));
            let ui = ui_cx(link);
            let ctx = ui_ctx(
                &st.lua,
                &st.wrap,
                &st.memory_for,
                &ui,
                &origin(Some(4), Some("a")),
            )
            .unwrap();
            let f = st.function("local ctx = ... return ctx.client, ctx.session");
            let values = st.call(&f, ctx, SECOND).await.unwrap();
            assert_eq!(num(&values[0]), Some(4.0));
            assert_eq!(values[1].to_string().unwrap(), "a");

            let ctx = ui_ctx(&st.lua, &st.wrap, &st.memory_for, &ui, &Origin::default()).unwrap();
            let f = st.function(
                r#"local ctx = ...
                   local function code(f, ...)
                       local ok, e = pcall(f, ...)
                       return ok and "ok" or (e.code .. ": " .. e.message)
                   end
                   return tostring(ctx.client), tostring(ctx.session),
                       code(ctx.notify, "x"), code(ctx.emit, "e", {}), code(ctx.send, "x")"#,
            );
            let values = st.call(&f, ctx, SECOND).await.unwrap();
            assert_eq!(values[0].to_string().unwrap(), "nil");
            assert_eq!(values[1].to_string().unwrap(), "nil");
            assert_eq!(
                values[2].to_string().unwrap(),
                "invalid_argument: ctx.notify needs a window"
            );
            assert_eq!(
                values[3].to_string().unwrap(),
                "invalid_argument: ctx.emit needs a session"
            );
            assert!(
                values[4]
                    .to_string()
                    .unwrap()
                    .starts_with("invalid_argument")
            );
        });
        drop(rt);
    }

    #[test]
    fn an_overlay_goes_to_the_acting_window() {
        let rt = runtime();
        let hub = h7_server::ui::UiHub::new();
        hub.attach(4);
        let probe = hub.clone();
        let (_actions, link) = ui_link(&rt, &hub);
        on_plugin_thread(move || async move {
            let registry = Rc::new(RefCell::new(crate::registry::Registry::default()));
            let st = TestState::with_parts(no_grants(), Some(link.clone()));
            let ui = Rc::new(UiCx {
                name: "test-plugin".to_owned(),
                registry: Rc::clone(&registry),
                link: Some(link),
            });
            let ctx = ui_ctx(
                &st.lua,
                &st.wrap,
                &st.memory_for,
                &ui,
                &origin(Some(4), None),
            )
            .unwrap();
            let f = st.function(
                r#"local ctx = ...
                   ctx.overlay({ id = "pick",
                       widget = { type = "picker", items = { { id = "a", text = "A" } } },
                       on_submit = function() end })
                   local ok, e = pcall(ctx.overlay, { id = "side", region = "sidebar",
                       widget = { type = "text", lines = { "x" } } })
                   return ok and "ok" or e.code"#,
            );
            let values = st.call(&f, ctx, SECOND).await.unwrap();
            assert_eq!(values[0].to_string().unwrap(), "invalid_argument");
            assert!(
                registry
                    .borrow()
                    .overlays
                    .contains_key("test-plugin/pick@4")
            );
            assert_eq!(registry.borrow().overlays.len(), 1);
        });
        let panel = probe.get("test-plugin/pick@4").expect("the overlay");
        assert_eq!(panel.region, Region::Overlay);
        assert_eq!(panel.client, Some(4));
        assert_eq!(panel.events, [h7_protocol::ui::UiEventKind::Submit]);
        drop(rt);
    }

    #[test]
    fn a_diff_overlay_needs_a_window_that_draws_diffs() {
        let rt = runtime();
        let hub = h7_server::ui::UiHub::new();
        hub.attach(4);
        hub.attach_caps(4, ["ui_diff".to_owned()]);
        hub.attach(5);
        let probe = hub.clone();
        let (_actions, link) = ui_link(&rt, &hub);
        on_plugin_thread(move || async move {
            let st = TestState::with_parts(no_grants(), Some(link.clone()));
            let ui = ui_cx(link);
            for (client, want) in [(4, "ok"), (5, "invalid_argument")] {
                let ctx = ui_ctx(
                    &st.lua,
                    &st.wrap,
                    &st.memory_for,
                    &ui,
                    &origin(Some(client), None),
                )
                .unwrap();
                let f = st.function(
                    r#"local ctx = ...
                       local ok, e = pcall(ctx.overlay, { id = "diff", title = "src/a.rs",
                           widget = { type = "diff", text = "@@ -1 +1 @@\n-a\n+b\n" } })
                       return ok and "ok" or e.code"#,
                );
                let values = st.call(&f, ctx, SECOND).await.unwrap();
                assert_eq!(values[0].to_string().unwrap(), want, "window {client}");
            }
        });
        let panel = probe.get("test-plugin/diff@4").expect("the overlay");
        assert!(matches!(panel.widget, Widget::Diff { .. }));
        assert!(probe.get("test-plugin/diff@5").is_none());
        drop(rt);
    }

    #[test]
    fn switch_and_notify_are_directed() {
        let rt = runtime();
        let hub = h7_server::ui::UiHub::new();
        let (_state, mut directed) = hub.subscribe();
        hub.attach(4);
        let (_actions, link) = ui_link(&rt, &hub);
        on_plugin_thread(move || async move {
            let st = TestState::with_parts(no_grants(), Some(link.clone()));
            let ui = ui_cx(link);
            let ctx = ui_ctx(
                &st.lua,
                &st.wrap,
                &st.memory_for,
                &ui,
                &origin(Some(4), None),
            )
            .unwrap();
            let f = st.function(
                r#"local ctx = ...
                   ctx.switch_session("s9")
                   ctx.notify("hi", { level = "warn" })"#,
            );
            st.call(&f, ctx, SECOND).await.unwrap();
        });
        let first = directed.try_recv().unwrap();
        assert_eq!(first.client, Some(4));
        match first.op {
            h7_protocol::ui::UiOp::SwitchSession { session_id } => assert_eq!(session_id, "s9"),
            other => panic!("unexpected {other:?}"),
        }
        let second = directed.try_recv().unwrap();
        assert_eq!(second.client, Some(4));
        match second.op {
            h7_protocol::ui::UiOp::Toast { toast } => {
                assert_eq!(toast.level, NoticeLevel::Warn);
                assert_eq!(toast.plugin, "test-plugin");
                assert_eq!(toast.text, "hi");
            }
            other => panic!("unexpected {other:?}"),
        }
        drop(rt);
    }

    #[test]
    fn emit_reaches_the_server_with_the_plugin_name() {
        let rt = runtime();
        let hub = h7_server::ui::UiHub::new();
        let (actions, link) = ui_link(&rt, &hub);
        on_plugin_thread(move || async move {
            let st = TestState::with_parts(no_grants(), Some(link.clone()));
            let ui = ui_cx(link);
            let ctx = ui_ctx(
                &st.lua,
                &st.wrap,
                &st.memory_for,
                &ui,
                &origin(None, Some("a")),
            )
            .unwrap();
            let f = st.function(
                r#"local ctx = ...
                   local function code(f, ...)
                       local ok, e = pcall(f, ...)
                       return ok and "ok" or e.code
                   end
                   local seq = ctx.emit("result", { n = 3 })
                   return seq, code(ctx.emit, "Bad", {}),
                       code(ctx.emit, "big", { s = string.rep("x", 70000) })"#,
            );
            let values = st.call(&f, ctx, SECOND).await.unwrap();
            assert_eq!(num(&values[0]), Some(7.0));
            assert_eq!(values[1].to_string().unwrap(), "invalid_argument");
            assert_eq!(values[2].to_string().unwrap(), "invalid_argument");

            let ctx = ui_ctx(
                &st.lua,
                &st.wrap,
                &st.memory_for,
                &ui,
                &origin(None, Some("missing")),
            )
            .unwrap();
            let f = st.function(
                r#"local ctx = ...
                   local ok, e = pcall(ctx.emit, "e", {})
                   return e.code"#,
            );
            let values = st.call(&f, ctx, SECOND).await.unwrap();
            assert_eq!(values[0].to_string().unwrap(), "not_found");
        });
        assert_eq!(
            *actions.emitted.lock().unwrap(),
            [(
                "a".to_owned(),
                "test-plugin".to_owned(),
                "result".to_owned(),
                serde_json::json!({ "n": 3 })
            )]
        );
        drop(rt);
    }
}
