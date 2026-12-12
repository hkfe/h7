//! The `ctx` tables a plugin function gets: one for hooks, one for commands, one for status.
//!
//! The plugin instance that calls them arrives with the next tasks.
#![allow(dead_code)]

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use h7_protocol::event::NoticeLevel;
use h7_server::plugins::StatusCx;
use h7_server::session::SessionError;
use mlua::{Function, Lua, Table, Value};

use super::{host_async_reply, host_fn};
use crate::error::{ErrorCode, HostError};
use crate::link::{AbortOnDrop, SessionLink};
use crate::prelude::reply;

/// `{ session, approve }`; approvals land in `approvals`.
pub(crate) fn hook_ctx(
    lua: &Lua,
    wrap: &Function,
    session: &str,
    approvals: Rc<RefCell<Vec<(String, bool)>>>,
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
    ctx.set_readonly(true);
    Ok(ctx)
}

/// `{ session, send, notice }`.
pub(crate) fn command_ctx(
    lua: &Lua,
    wrap: &Function,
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
    let (notice_id, notice_link) = (session.to_string(), link);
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

/// `{ session, state, model, input_tokens, output_tokens, cost_usd }`.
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
    ctx.set("model", cx.model.as_deref())?;
    ctx.set("input_tokens", cx.input_tokens as f64)?;
    ctx.set("output_tokens", cx.output_tokens as f64)?;
    ctx.set("cost_usd", cx.cost_usd)?;
    ctx.set_readonly(true);
    Ok(ctx)
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use h7_protocol::event::SessionState;

    use super::*;
    use crate::error::HandlerError;
    use crate::test_util::{SECOND, TestState, on_plugin_thread};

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
            let ctx = hook_ctx(&st.lua, &st.wrap, "s1", Rc::clone(&approvals)).unwrap();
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

    #[derive(Default)]
    struct RecordingActions {
        calls: Mutex<Vec<String>>,
        thread: Mutex<Option<String>>,
        hung: Arc<AtomicBool>,
    }

    struct SetOnDrop(Arc<AtomicBool>);
    impl Drop for SetOnDrop {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    #[async_trait::async_trait]
    impl h7_server::plugins::SessionActions for RecordingActions {
        async fn send(&self, session_id: &str, text: String) -> Result<u64, SessionError> {
            if text == "hang" {
                let _guard = SetOnDrop(Arc::clone(&self.hung));
                std::future::pending::<()>().await;
            }
            *self.thread.lock().unwrap() = std::thread::current().name().map(str::to_string);
            self.calls
                .lock()
                .unwrap()
                .push(format!("send {session_id} {text}"));
            Ok(3)
        }

        fn notice(
            &self,
            session_id: &str,
            level: NoticeLevel,
            text: String,
        ) -> Result<(), SessionError> {
            self.calls
                .lock()
                .unwrap()
                .push(format!("notice {session_id} {level:?} {text}"));
            Ok(())
        }
    }

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("test-server")
            .enable_all()
            .build()
            .unwrap()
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
            let ctx = command_ctx(&st.lua, &st.wrap, "s1", Some(link)).unwrap();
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

            let ctx = command_ctx(&st.lua, &st.wrap, "s1", None).unwrap();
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
            let ctx = command_ctx(&st.lua, &st.wrap, "s1", Some(link)).unwrap();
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
}
