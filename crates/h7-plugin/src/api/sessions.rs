//! `h7.sessions.*`: reading other sessions and driving them.
//!
//! Every call does, in this order: the grant check (Rust, `permission_denied`), the
//! argument checks (`invalid_argument`), for `create` and `send` the rate limit
//! (`limit`), and then the core call, which runs on the server runtime. The plugin
//! thread only awaits the join handle: dropping it (budget, poison) aborts the
//! server-side task.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::future::Future;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use h7_protocol::methods::{
    LABEL_VALUE_CHARS, MAX_LABELS, SessionCreateParams, SessionInfo, is_label_key, is_label_value,
};
use h7_protocol::plugin::SessionAccess;
use h7_server::plugins::{CoreError, SessionActions, refuse_unasked_mode};
use h7_server::session::{HISTORY_LIMIT, LabelChanges, WaitFor};
use mlua::{Lua, Table, Value};
use serde::Serialize;

use super::{ApiContext, core_host_error, host_async_reply, host_fn, task};
use crate::convert::to_lua;
use crate::error::{ErrorCode, HostError};
use crate::limits::{SESSION_SENDS_PER_MINUTE, WAIT_DEFAULT};
use crate::link::{AbortOnDrop, SessionLink};
use crate::prelude::reply;

/// Runs a core action on the server runtime and waits for it here.
pub(crate) async fn on_server<T, Fut>(
    link: Option<SessionLink>,
    action: impl FnOnce(Arc<dyn SessionActions>) -> Fut,
) -> Result<T, HostError>
where
    T: Send + 'static,
    Fut: Future<Output = Result<T, CoreError>> + Send + 'static,
{
    let link = link.ok_or_else(no_server)?;
    let task = AbortOnDrop(link.runtime.spawn(action(Arc::clone(&link.actions))));
    match task.await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(error)) => Err(core_host_error(error)),
        Err(error) => Err(HostError::new(ErrorCode::Internal, error.to_string())),
    }
}

pub(crate) fn no_server() -> HostError {
    HostError::new(ErrorCode::Internal, "no server to talk to")
}

pub(super) fn text_arg(value: &Value, what: &str) -> Result<String, HostError> {
    match value {
        Value::String(s) => s
            .to_str()
            .map(|s| s.to_string())
            .map_err(|_| HostError::invalid_argument(format!("{what} is not UTF-8"))),
        _ => Err(HostError::invalid_argument(format!(
            "{what} must be a string"
        ))),
    }
}

pub(super) fn whole_number(value: &Value) -> Option<u64> {
    match value {
        Value::Integer(n) => u64::try_from(*n).ok(),
        Value::Number(f) if f.fract() == 0.0 && *f >= 0.0 && *f < 9.0e15 => Some(*f as u64),
        _ => None,
    }
}

/// An optional options table: nil is none, anything else but a table is an error.
pub(super) fn options(value: &Value, call: &str) -> Result<Option<Table>, HostError> {
    match value {
        Value::Nil => Ok(None),
        Value::Table(table) => Ok(Some(table.clone())),
        _ => Err(HostError::invalid_argument(format!(
            "{call}: the options must be a table"
        ))),
    }
}

/// A field of an options table; raw access, so no metamethod of the plugin runs.
pub(super) fn field(table: &Option<Table>, name: &str) -> Value {
    table
        .as_ref()
        .and_then(|t| t.raw_get::<Value>(name).ok())
        .unwrap_or(Value::Nil)
}

/// Counts a create or a send; refuses the one past `SESSION_SENDS_PER_MINUTE` in the last minute.
fn rate_check(log: &RefCell<VecDeque<Instant>>) -> Result<(), HostError> {
    let now = Instant::now();
    let mut log = log.borrow_mut();
    while log
        .front()
        .is_some_and(|at| now.duration_since(*at) >= Duration::from_secs(60))
    {
        log.pop_front();
    }
    if log.len() >= SESSION_SENDS_PER_MINUTE {
        return Err(HostError::new(
            ErrorCode::Limit,
            format!(
                "at most {SESSION_SENDS_PER_MINUTE} sessions.create and sessions.send calls per minute"
            ),
        ));
    }
    log.push_back(now);
    Ok(())
}

fn state_name(state: h7_protocol::event::SessionState) -> String {
    serde_json::to_value(state)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

#[derive(Serialize)]
struct Entry<'a> {
    seq: u64,
    event: &'a h7_protocol::event::AgentEvent,
}

pub(super) fn install(lua: &Lua, raw: &Table, cx: &Rc<ApiContext>) -> mlua::Result<()> {
    let (grants, link, sends) = (Rc::clone(&cx.grants), cx.link.clone(), Rc::clone(&cx.sends));

    // --- synchronous reads: the core answers from memory, under std locks ---
    let (g, l) = (Rc::clone(&grants), link.clone());
    raw.set(
        "sessions_list",
        host_fn(lua, move |lua, ()| {
            let result = (|| {
                g.sessions(SessionAccess::Read)?;
                let link = l.as_ref().ok_or_else(no_server)?;
                to_lua(lua, &link.actions.list()).map_err(internal)
            })();
            reply(lua, result)
        })?,
    )?;

    let (g, l) = (Rc::clone(&grants), link.clone());
    raw.set(
        "sessions_get",
        host_fn(lua, move |lua, id: Value| {
            let result = (|| {
                g.sessions(SessionAccess::Read)?;
                let id = text_arg(&id, "sessions.get(id): the id")?;
                let link = l.as_ref().ok_or_else(no_server)?;
                let info: SessionInfo = link
                    .actions
                    .list()
                    .into_iter()
                    .find(|s| s.id == id)
                    .ok_or_else(|| {
                        HostError::new(ErrorCode::NotFound, format!("no session {id}"))
                    })?;
                to_lua(lua, &info).map_err(internal)
            })();
            reply(lua, result)
        })?,
    )?;

    let (g, l) = (Rc::clone(&grants), link.clone());
    raw.set(
        "sessions_history",
        host_fn(lua, move |lua, (id, from, limit): (Value, Value, Value)| {
            let result = (|| {
                g.sessions(SessionAccess::Read)?;
                let id = text_arg(&id, "sessions.history(id, from_seq, limit): the id")?;
                let from = match from {
                    Value::Nil => 0,
                    other => whole_number(&other).ok_or_else(|| {
                        HostError::invalid_argument(
                            "sessions.history: from_seq must be a whole number",
                        )
                    })?,
                };
                let limit = match limit {
                    Value::Nil => HISTORY_LIMIT,
                    other => whole_number(&other)
                        .map(|n| (n as usize).min(HISTORY_LIMIT))
                        .ok_or_else(|| {
                            HostError::invalid_argument(
                                "sessions.history: limit must be a whole number",
                            )
                        })?,
                };
                let link = l.as_ref().ok_or_else(no_server)?;
                let events = link
                    .actions
                    .history(&id, from, limit)
                    .map_err(core_host_error)?;
                let entries: Vec<Entry> = events
                    .iter()
                    .map(|(seq, event)| Entry { seq: *seq, event })
                    .collect();
                to_lua(lua, &entries).map_err(internal)
            })();
            reply(lua, result)
        })?,
    )?;

    let (g, l) = (Rc::clone(&grants), link.clone());
    raw.set(
        "sessions_label",
        host_fn(lua, move |lua, (id, labels): (Value, Value)| {
            let result = (|| {
                g.sessions(SessionAccess::Drive)?;
                let id = text_arg(&id, "sessions.label(id, labels): the id")?;
                let changes = label_changes(labels, true)?;
                let link = l.as_ref().ok_or_else(no_server)?;
                let now = link.actions.label(&id, changes).map_err(core_host_error)?;
                let table = lua.create_table().map_err(internal)?;
                for (key, value) in now {
                    table.raw_set(key, value).map_err(internal)?;
                }
                Ok(table)
            })();
            reply(lua, result)
        })?,
    )?;

    // --- asynchronous: they wait for the core ---
    let (g, l) = (Rc::clone(&grants), link.clone());
    raw.set(
        "sessions_wait",
        host_async_reply(lua, move |_lua, (id, opts): (Value, Value)| {
            let prepared = (|| {
                g.sessions(SessionAccess::Read)?;
                let id = text_arg(&id, "sessions.wait(id, opts): the id")?;
                let opts = options(&opts, "sessions.wait")?;
                // `until` is a reserved word in Luau: `{ ["until"] = "idle" }`, or `state` for short.
                let until_key = match field(&opts, "until") {
                    Value::Nil => field(&opts, "state"),
                    other => other,
                };
                let until = match (until_key, field(&opts, "turn")) {
                    (Value::Nil, Value::Nil) => WaitFor::Idle,
                    (until, Value::Nil) => match text_arg(&until, "sessions.wait: until")?.as_str() {
                        "idle" => WaitFor::Idle,
                        "exited" => WaitFor::Exited,
                        other => {
                            return Err(HostError::invalid_argument(format!(
                                "sessions.wait: until (or state) is \"idle\" or \"exited\", not '{other}'"
                            )));
                        }
                    },
                    (Value::Nil, turn) => WaitFor::Turn(whole_number(&turn).ok_or_else(|| {
                        HostError::invalid_argument("sessions.wait: turn must be a whole number")
                    })?),
                    _ => {
                        return Err(HostError::invalid_argument(
                            "sessions.wait: give until or turn, not both",
                        ));
                    }
                };
                let timeout = match field(&opts, "timeout") {
                    Value::Nil => WAIT_DEFAULT,
                    other => match whole_number(&other) {
                        Some(ms) if ms > 0 => Duration::from_millis(ms).min(WAIT_DEFAULT),
                        _ => {
                            return Err(HostError::invalid_argument(
                                "sessions.wait: timeout is a number of milliseconds, at least 1",
                            ));
                        }
                    },
                };
                Ok((id, until, timeout))
            })();
            let l = l.clone();
            async move {
                let (id, until, timeout) = prepared?;
                let outcome = on_server(l, move |actions| async move {
                    actions.wait(&id, until, timeout).await
                })
                .await?;
                Ok(WaitResult {
                    state: state_name(outcome.state),
                    turn: outcome.turn.as_ref().map(|t| t.turn),
                    is_error: outcome.turn.as_ref().map(|t| t.is_error),
                    result: outcome.turn.and_then(|t| t.result),
                })
            }
        })?,
    )?;

    let (g, l, log, me) = (
        Rc::clone(&grants),
        link.clone(),
        Rc::clone(&sends),
        cx.name.clone(),
    );
    raw.set(
        "sessions_create",
        host_async_reply(lua, move |_lua, opts: Value| {
            let prepared = (|| {
                g.sessions(SessionAccess::Drive)?;
                let opts = options(&opts, "sessions.create")?;
                if opts.is_none() {
                    return Err(HostError::invalid_argument(
                        "sessions.create({ backend = …, cwd = … }): the options are required",
                    ));
                }
                let backend = text_arg(&field(&opts, "backend"), "sessions.create: backend")?;
                let cwd = text_arg(&field(&opts, "cwd"), "sessions.create: cwd")?;
                let optional = |name: &str| -> Result<Option<String>, HostError> {
                    match field(&opts, name) {
                        Value::Nil => Ok(None),
                        other => text_arg(&other, &format!("sessions.create: {name}")).map(Some),
                    }
                };
                let params = SessionCreateParams {
                    backend,
                    cwd: PathBuf::from(cwd),
                    prompt: optional("prompt")?,
                    permission_mode: optional("permission_mode")?,
                    model: optional("model")?,
                };
                let labels = match field(&opts, "labels") {
                    Value::Nil => None,
                    value => Some(label_changes(value, false)?),
                };
                rate_check(&log)?;
                Ok((params, labels))
            })();
            let (l, name) = (l.clone(), me.clone());
            // The task creating it drives it (named in a notice if the task is cancelled).
            let driver = task::current_task();
            async move {
                let (params, labels) = prepared?;
                on_server(l, move |actions| async move {
                    // Also refused by the server's actions; checked here so no call is made.
                    let granted = actions.allowed_modes(&name);
                    if let Some(backend) = actions.backend(&params.backend) {
                        refuse_unasked_mode(&backend, params.permission_mode.as_deref(), &granted)?;
                    }
                    let id = actions.create(&name, params).await?;
                    if let Some((task, board)) = driver {
                        board.note_session(task, &id);
                    }
                    if let Some(labels) = labels {
                        actions.label(&id, labels).map_err(|error| {
                            CoreError::Invalid(format!(
                                "session {id} was created but not labelled: {error}"
                            ))
                        })?;
                    }
                    Ok(id)
                })
                .await
            }
        })?,
    )?;

    let (g, l, log, me) = (
        Rc::clone(&grants),
        link.clone(),
        Rc::clone(&sends),
        cx.name.clone(),
    );
    raw.set(
        "sessions_send",
        host_async_reply(lua, move |_lua, (id, text, opts): (Value, Value, Value)| {
            let prepared = (|| {
                g.sessions(SessionAccess::Drive)?;
                let id = text_arg(&id, "sessions.send(id, text, opts): the id")?;
                let text = text_arg(&text, "sessions.send(id, text, opts): the text")?;
                let opts = options(&opts, "sessions.send")?;
                let from = match field(&opts, "from") {
                    Value::Nil => None,
                    other => Some(text_arg(&other, "sessions.send: from")?),
                };
                rate_check(&log)?;
                task::note_session(&id);
                Ok((id, text, from))
            })();
            let (l, name) = (l.clone(), me.clone());
            async move {
                let (id, text, from) = prepared?;
                on_server(l, move |actions| async move {
                    // Into a session that does not ask, the message may be held for
                    // the user at dispatch (the server's mode policy); never refused here.
                    match from {
                        Some(from) => actions.relay(&name, &from, &id, text).await,
                        None => actions
                            .send_from(&name, &id, text)
                            .await
                            .map_err(CoreError::from),
                    }
                })
                .await
            }
        })?,
    )?;

    for (name, close) in [("sessions_interrupt", false), ("sessions_close", true)] {
        let (g, l) = (Rc::clone(&grants), link.clone());
        raw.set(
            name,
            host_async_reply(lua, move |_lua, id: Value| {
                let prepared = (|| {
                    g.sessions(SessionAccess::Drive)?;
                    text_arg(&id, "the session id")
                })();
                let l = l.clone();
                async move {
                    let id = prepared?;
                    on_server(l, move |actions| async move {
                        if close {
                            actions.close(&id).await
                        } else {
                            actions.interrupt(&id).await
                        }
                    })
                    .await
                }
            })?,
        )?;
    }
    Ok(())
}

fn internal(error: mlua::Error) -> HostError {
    HostError::new(ErrorCode::Internal, error.to_string())
}

/// What `h7.sessions.wait` returns; the last three are nil when no turn ended.
struct WaitResult {
    state: String,
    turn: Option<u64>,
    is_error: Option<bool>,
    result: Option<String>,
}

impl mlua::IntoLua for WaitResult {
    fn into_lua(self, lua: &Lua) -> mlua::Result<Value> {
        let table = lua.create_table()?;
        table.set("state", self.state)?;
        table.set("turn", self.turn)?;
        table.set("is_error", self.is_error)?;
        table.set("result", self.result)?;
        Ok(Value::Table(table))
    }
}

/// A Luau table of labels: string keys; a string value sets, `false` removes (only if `allow_remove`).
/// Checked here too, so that a bad label fails before anything happens (e.g. before a create).
pub(crate) fn label_changes(value: Value, allow_remove: bool) -> Result<LabelChanges, HostError> {
    let what = if allow_remove {
        "a string or false"
    } else {
        "a string"
    };
    let Value::Table(table) = value else {
        return Err(HostError::invalid_argument(
            "labels must be a table of key = value",
        ));
    };
    let mut changes = LabelChanges::new();
    // `pairs` uses raw `next`: no plugin metamethod runs here.
    for pair in table.pairs::<Value, Value>() {
        let (key, value) = pair.map_err(|error| HostError::invalid_argument(error.to_string()))?;
        let Value::String(key) = key else {
            return Err(HostError::invalid_argument("label keys are strings"));
        };
        let key = key
            .to_str()
            .map_err(|_| HostError::invalid_argument("a label key is not UTF-8"))?
            .to_string();
        if !is_label_key(&key) {
            return Err(HostError::invalid_argument(format!(
                "label key '{key}' must match [a-z][a-z0-9_.-]* (at most 32)"
            )));
        }
        let value = match value {
            Value::String(text) => {
                let text = text
                    .to_str()
                    .map_err(|_| HostError::invalid_argument("a label value is not UTF-8"))?
                    .to_string();
                if !is_label_value(&text) {
                    return Err(HostError::invalid_argument(format!(
                        "label {key}: 1 to {LABEL_VALUE_CHARS} characters without control characters"
                    )));
                }
                Some(text)
            }
            Value::Boolean(false) if allow_remove => None,
            _ => {
                return Err(HostError::invalid_argument(format!("label {key}: {what}")));
            }
        };
        changes.insert(key, value);
    }
    if changes.len() > MAX_LABELS {
        return Err(HostError::invalid_argument(format!(
            "at most {MAX_LABELS} labels"
        )));
    }
    Ok(changes)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use h7_protocol::plugin::PermissionSet;

    use super::*;
    use crate::permissions::Grants;
    use crate::test_util::{RecordingActions, SECOND, TestState, on_plugin_thread, runtime};

    fn grants(access: SessionAccess) -> Grants {
        Grants::new(
            "test-plugin",
            Path::new("."),
            PermissionSet {
                sessions: access,
                ..PermissionSet::default()
            },
        )
    }

    /// Runs `source` (which returns one string) with the given access against the recording actions.
    fn run(access: SessionAccess, source: &str) -> (String, Vec<String>) {
        run_with(access, source, &[])
    }

    /// `run`, with the plugin's `config.toml` values `settings`.
    fn run_with(
        access: SessionAccess,
        source: &str,
        settings: &[(&str, serde_json::Value)],
    ) -> (String, Vec<String>) {
        let source = source.to_owned();
        let rt = runtime();
        let actions = Arc::new(RecordingActions::default());
        for (key, value) in settings {
            actions
                .settings
                .lock()
                .unwrap()
                .insert((*key).to_owned(), value.clone());
        }
        let link = SessionLink {
            runtime: rt.handle().clone(),
            actions: actions.clone(),
        };
        let (tx, rx) = std::sync::mpsc::channel();
        on_plugin_thread(move || async move {
            let st = TestState::with_parts(grants(access), Some(link));
            let values = st.run(&source, SECOND).await.unwrap();
            let _ = tx.send(values[0].to_string().unwrap().to_string());
        });
        let out = rx.recv().unwrap();
        let calls = actions.calls.lock().unwrap().clone();
        drop(rt);
        (out, calls)
    }

    const CODES: &str = r#"
        local function code(f, ...)
            local ok, e = pcall(f, ...)
            return ok and "ok" or e.code
        end
    "#;

    #[test]
    fn sessions_need_their_grant() {
        let source = r#"
            local function code(f, ...)
                local ok, e = pcall(f, ...)
                return ok and "ok" or e.code
            end
            local s = h7.sessions
            return table.concat({
                code(s.list), code(s.get, "a"), code(s.history, "a", 0, 1), code(s.wait, "a", { turn = 1 }),
                code(s.create, { backend = "fake", cwd = "/tmp" }), code(s.send, "a", "x"),
                code(s.interrupt, "a"), code(s.close, "a"), code(s.label, "a", { role = "x" }),
            }, ",")"#;
        let denied = "permission_denied";
        let (out, calls) = run(SessionAccess::None, source);
        assert_eq!(out, [denied; 9].join(","));
        assert!(calls.is_empty(), "{calls:?}");

        let (out, calls) = run(SessionAccess::Read, source);
        assert_eq!(
            out,
            format!("ok,ok,ok,ok,{denied},{denied},{denied},{denied},{denied}")
        );
        assert_eq!(calls, ["history a 0 1", "wait a Turn(1) 600s"]);

        let (out, _) = run(SessionAccess::Drive, source);
        assert_eq!(out, "ok,ok,ok,ok,ok,ok,ok,ok,ok");
    }

    #[test]
    fn label_needs_drive_and_goes_to_the_core() {
        let (out, calls) = run(
            SessionAccess::Read,
            r#"local ok, e = pcall(h7.sessions.label, "a", { role = "x" })
               return ok and "ok" or e.code"#,
        );
        assert_eq!(out, "permission_denied");
        assert!(calls.is_empty(), "{calls:?}");
        let (out, calls) = run(
            SessionAccess::Drive,
            r#"local l = h7.sessions.label("a", { role = "x", team = false })
               return l.role .. "," .. tostring(l.team)"#,
        );
        assert_eq!(out, "x,nil");
        assert_eq!(calls, [r#"label a {"role": Some("x"), "team": None}"#]);
    }

    #[test]
    fn label_arguments_are_checked_before_the_core() {
        let (out, calls) = run(
            SessionAccess::Drive,
            r#"
            local function code(...)
                local ok, e = pcall(h7.sessions.label, ...)
                return ok and "ok" or e.code
            end
            return table.concat({
                code("a", { role = 3 }),
                code("a", { "positional" }),
                code("a", { Bad = "x" }),
                code("a", { role = string.rep("v", 65) }),
                code("a", "role"),
                code(42, { role = "x" }),
                code("a", { refused = "x" }),
            }, " ")"#,
        );
        assert_eq!(out, ["invalid_argument"; 7].join(" "));
        // Only the last one reached the core (which refused it).
        assert_eq!(calls, [r#"label a {"refused": Some("x")}"#]);
    }

    #[test]
    fn create_labels_the_new_session() {
        let (out, calls) = run(
            SessionAccess::Drive,
            r#"
            local id = h7.sessions.create({ backend = "fake", cwd = "/tmp", labels = { role = "worker" } })
            -- `false` is not allowed at create, and a bad label creates nothing.
            local ok, e = pcall(h7.sessions.create, { backend = "fake", cwd = "/tmp", labels = { role = false } })
            -- The model goes to the core, which checks it against the backend's models.
            h7.sessions.create({ backend = "fake", cwd = "/tmp", model = "fake-2" })
            local ok2, e2 = pcall(h7.sessions.create, { backend = "fake", cwd = "/tmp", model = 2 })
            return id .. "," .. e.code .. "," .. e2.code"#,
        );
        assert_eq!(out, "c1,invalid_argument,invalid_argument");
        assert_eq!(
            calls,
            [
                "create fake prompt=None mode=None",
                r#"label c1 {"role": Some("worker")}"#,
                "create fake prompt=None mode=None model=fake-2",
            ]
        );
    }

    #[test]
    fn reads_return_session_values() {
        let (out, _) = run(
            SessionAccess::Read,
            r#"
            local all = h7.sessions.list()
            local a = h7.sessions.get("a")
            local h = h7.sessions.history("a", 0, 10)
            local w = h7.sessions.wait("a", { turn = 3 })
            local w2 = h7.sessions.wait("a")
            local ok, e = pcall(h7.sessions.get, "missing")
            return table.concat({
                #all, a.id, a.backend, a.state, tostring(a.mode), a.model, #h, h[1].seq, h[1].event.type,
                h[2].event.level, w.state, w.turn, tostring(w.is_error), w.result,
                tostring(w2.turn), tostring(w2.result), e.code,
            }, ",")"#,
        );
        assert_eq!(
            out,
            "2,a,fake,idle,nil,fake-1,2,1,notice,warn,idle,3,false,done,nil,nil,not_found"
        );
    }

    #[test]
    fn send_with_from_is_a_relay() {
        let (out, calls) = run(
            SessionAccess::Drive,
            r#"
            local relayed = h7.sessions.send("b", "x", { from = "a" })
            local plain = h7.sessions.send("b", "y")
            return relayed .. "," .. plain"#,
        );
        assert_eq!(out, "4,3");
        assert_eq!(calls, ["relay a b x", "send b y"]);
    }

    #[test]
    fn a_send_into_a_session_that_does_not_ask_is_not_refused() {
        // "wild" runs in a mode in which its agent acts without asking: the
        // server holds a plugin's message there for the user at dispatch,
        // so the call itself goes through.
        let (out, calls) = run(
            SessionAccess::Drive,
            &format!(
                "{CODES}{}",
                r#"
            return table.concat({
                code(h7.sessions.send, "wild", "x"),
                code(h7.sessions.send, "wild", "x", { from = "a" }),
                code(h7.sessions.send, "a", "y", { from = "wild" }),
            }, ",")"#
            ),
        );
        assert_eq!(out, "ok,ok,ok");
        assert_eq!(calls, ["send wild x", "relay a wild x", "relay wild a y"]);
    }

    #[test]
    fn create_and_close() {
        let (out, calls) = run(
            SessionAccess::Drive,
            r#"
            local id = h7.sessions.create({ backend = "fake", cwd = "/tmp", prompt = "hi" })
            h7.sessions.interrupt(id)
            h7.sessions.close(id)
            local ok, e = pcall(h7.sessions.create, { backend = "fake" })
            return id .. "," .. e.code"#,
        );
        assert_eq!(out, "c1,invalid_argument");
        assert_eq!(
            calls,
            [
                "create fake prompt=Some(\"hi\") mode=None",
                "interrupt c1",
                "close c1"
            ]
        );
    }

    #[test]
    fn create_refuses_modes_that_never_ask() {
        let (out, calls) = run(
            SessionAccess::Drive,
            &format!(
                "{CODES}{}",
                r#"
            local codes = {}
            for _, mode in { "bypassPermissions", "dontAsk", "full-access", "acceptEdits" } do
                table.insert(codes, code(h7.sessions.create,
                    { backend = "claude", cwd = "/tmp", prompt = "hi", permission_mode = mode }))
            end
            table.insert(codes, code(h7.sessions.create,
                { backend = "fake", cwd = "/tmp", permission_mode = "plan" }))
            -- No mode is the backend's default, which Codex runs without asking.
            table.insert(codes, code(h7.sessions.create, { backend = "codex", cwd = "/tmp" }))
            table.insert(codes, code(h7.sessions.create,
                { backend = "codex", cwd = "/tmp", permission_mode = "read-only" }))
            return table.concat(codes, ",")"#
            ),
        );
        assert_eq!(
            out,
            "permission_denied,permission_denied,permission_denied,permission_denied,ok,permission_denied,ok"
        );
        assert_eq!(
            calls,
            [
                "create fake prompt=None mode=Some(\"plan\")",
                "create codex prompt=None mode=Some(\"read-only\")"
            ]
        );
    }

    #[test]
    fn create_allows_the_modes_the_user_granted() {
        let (out, calls) = run_with(
            SessionAccess::Drive,
            &format!(
                "{CODES}{}",
                r#"
            local codes = {}
            for _, mode in { "bypassPermissions", "dontAsk" } do
                table.insert(codes, code(h7.sessions.create,
                    { backend = "claude", cwd = "/tmp", permission_mode = mode }))
            end
            table.insert(codes, code(h7.sessions.create,
                { backend = "codex", cwd = "/tmp", permission_mode = "full-access" }))
            return table.concat(codes, ",")"#
            ),
            &[("allow_modes", serde_json::json!(["bypassPermissions"]))],
        );
        assert_eq!(out, "ok,permission_denied,ok");
        assert_eq!(
            calls,
            [
                "create claude prompt=None mode=Some(\"bypassPermissions\")",
                "create codex prompt=None mode=Some(\"full-access\")"
            ]
        );
    }

    #[test]
    fn wait_options() {
        let (out, calls) = run(
            SessionAccess::Read,
            &format!(
                "{CODES}{}",
                r#"
            h7.sessions.wait("a", { ["until"] = "idle" })
            h7.sessions.wait("a", { ["until"] = "exited" })
            h7.sessions.wait("a", { turn = 3 })
            h7.sessions.wait("a", { state = "exited" })
            h7.sessions.wait("a", { timeout = 50 })
            return table.concat({
                code(h7.sessions.wait, "a", { ["until"] = "soon" }),
                code(h7.sessions.wait, "a", { ["until"] = "idle", turn = 1 }),
                code(h7.sessions.wait, "a", { timeout = 0 }),
                code(h7.sessions.wait, "a", "idle"),
                code(h7.sessions.history, "a", -1),
            }, ",")"#
            ),
        );
        assert_eq!(
            out,
            "invalid_argument,invalid_argument,invalid_argument,invalid_argument,invalid_argument"
        );
        assert_eq!(
            calls,
            [
                "wait a Idle 600s",
                "wait a Exited 600s",
                "wait a Turn(3) 600s",
                "wait a Exited 600s",
                "wait a Idle 50ms"
            ]
        );
    }

    #[test]
    fn errors_map_to_codes() {
        let (out, _) = run(
            SessionAccess::Drive,
            &format!(
                "{CODES}{}",
                r#"
            local s = h7.sessions
            local _, hops = pcall(s.send, "hops", "x", { from = "a" })
            return table.concat({
                code(s.interrupt, "missing"), code(s.close, "gone"), code(s.send, "hops", "x", { from = "a" }),
                code(s.wait, "slow"), code(s.send, "missing", "x"), hops.message,
            }, ",")"#
            ),
        );
        assert_eq!(
            out,
            "not_found,exited,limit,timeout,not_found,relay from a to hops refused: hop 5 is more than 4"
        );
    }

    #[test]
    fn sends_are_rate_limited() {
        let (out, calls) = run(
            SessionAccess::Drive,
            r#"
            local done = 0
            for i = 1, 120 do
                if i % 2 == 0 then
                    h7.sessions.send("b", "x")
                else
                    h7.sessions.create({ backend = "fake", cwd = "/tmp" })
                end
                done = done + 1
            end
            local ok, e = pcall(h7.sessions.send, "b", "x")
            local ok2, e2 = pcall(h7.sessions.create, { backend = "fake", cwd = "/tmp" })
            -- reads are not counted
            h7.sessions.list()
            return done .. "," .. e.code .. "," .. e2.code"#,
        );
        assert_eq!(out, "120,limit,limit");
        assert_eq!(calls.len(), 120);
    }

    #[test]
    fn the_rate_limit_forgets_old_entries() {
        let log = RefCell::new(VecDeque::new());
        let long_ago = Instant::now()
            .checked_sub(Duration::from_secs(61))
            .unwrap_or_else(Instant::now);
        for _ in 0..SESSION_SENDS_PER_MINUTE {
            log.borrow_mut().push_back(long_ago);
        }
        assert!(rate_check(&log).is_ok());
        assert_eq!(log.borrow().len(), 1);
    }

    #[test]
    fn without_a_server_the_calls_fail_internally() {
        on_plugin_thread(|| async {
            let st = TestState::with_parts(grants(SessionAccess::Drive), None);
            let values = st
                .run(
                    r#"local _, e = pcall(h7.sessions.list) local _, f = pcall(h7.sessions.send, "a", "x")
                       return e.code .. "," .. f.code"#,
                    SECOND,
                )
                .await
                .unwrap();
            assert_eq!(values[0].to_string().unwrap(), "internal,internal");
        });
    }
}
