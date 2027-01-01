//! `Threads.Events` (plugin API v3 8.5): typed thread events.
//!
//! `Threads.Events:Connect({ Kinds, Thread }, fn, onError)` asks the host
//! for the thread log entries that match. The host filters by kind and
//! thread, stamps `turn` and `backend` from the Thread node, and hands each
//! one in as an encoded `threads.ThreadEvent` ([`deliver`]). Its body is
//! decoded here into the table of its kind's message, and `fn` runs as a
//! task, as a signal's handler does.
//!
//! A connection whose handler falls [`BEHIND`] events behind is closed
//! with `h7/svc_busy`: `onError` gets the code, the last seq handed to
//! `fn` and a message, after every event before it. The plugin may
//! connect again and read what it missed with `Threads:Transcript`. The
//! host closes a connection the same way ([`closed`]): a missing scope,
//! or a lost subscription.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;

use h7_errors::codes;
use h7_services_api::luau::log_body_to_lua;
use h7_services_api::pb::threads::ThreadEvent;
use h7_services_api::registry;
use mlua::{Lua, Table, UserData, UserDataFields, UserDataMethods, Value};
use prost::Message;

use crate::bridge::LocalFn;
use crate::error::{INTERNAL, SERVICE_UNDECLARED, bad_argument, thrown};
use crate::outbox::{CallId, Outbox, Outgoing};
use crate::rt::Signal;
use crate::rt::signal::Connection;

/// How many events a connection's handler may have waiting before it is
/// closed with `h7/svc_busy`.
pub const BEHIND: usize = 1000;

/// `h7/svc_busy`: the connection fell behind.
pub const BUSY: &str = codes::SVC_BUSY.as_str();

/// One open connection.
struct Sub {
    /// Fires `fn` with each event.
    events: Signal,
    /// Fires `onError` once with the code, the last seq and why.
    errors: Signal,
    /// The seq of the last event handed to `fn`; 0 before the first.
    last: Cell<u64>,
}

/// The VM's open connections, by id.
#[derive(Default)]
struct Subs(RefCell<BTreeMap<CallId, Rc<Sub>>>);

fn sub(lua: &Lua, id: CallId) -> Option<Rc<Sub>> {
    let subs = lua.app_data_ref::<Subs>()?;
    subs.0.borrow().get(&id).cloned()
}

fn take(lua: &Lua, id: CallId) -> Option<Rc<Sub>> {
    let subs = lua.app_data_ref::<Subs>()?;
    subs.0.borrow_mut().remove(&id)
}

fn add(lua: &Lua, id: CallId, s: Rc<Sub>) {
    if lua.app_data_ref::<Subs>().is_none() {
        lua.set_app_data(Subs::default());
    }
    if let Some(subs) = lua.app_data_ref::<Subs>() {
        subs.0.borrow_mut().insert(id, s);
    }
}

/// How many connections are open, for tests.
pub fn open(lua: &Lua) -> usize {
    lua.app_data_ref::<Subs>()
        .map_or(0, |subs| subs.0.borrow().len())
}

/// A log kind as the host knows it: a name without a dot is the thread's
/// own (`tool_result` is `thread.tool_result`).
pub fn log_kind(name: &str) -> String {
    if name.contains('.') {
        name.to_string()
    } else {
        format!("thread.{name}")
    }
}

/// The `Threads` table: the generated one, with `Events`. Building it
/// when `threads` is not declared raises `h7/service_undeclared`, as the
/// generated table would.
pub fn threads_local() -> LocalFn {
    Arc::new(|lua: &Lua, generated: Option<Table>| {
        let Some(generated) = generated else {
            return Err(thrown(
                SERVICE_UNDECLARED,
                "Threads is not declared: add it under [services] in plugin.toml",
            ));
        };
        let table = lua.create_table()?;
        table.raw_set("Events", events_table(lua)?)?;
        let meta = lua.create_table()?;
        meta.raw_set("__index", generated)?;
        table.set_metatable(Some(meta))?;
        table.set_readonly(true);
        Ok(table)
    })
}

/// `Threads.Events`: one function, `Connect`.
fn events_table(lua: &Lua) -> mlua::Result<Table> {
    let table = lua.create_table()?;
    let handle = table.to_pointer() as usize;
    let connect = lua.create_function(
        move |lua, (this, filter, f, on_error): (Value, Value, Value, Value)| {
            if !matches!(&this, Value::Table(t) if t.to_pointer() as usize == handle) {
                return Err(crate::glue::colon("Threads.Events", "Connect"));
            }
            connect(lua, filter, f, on_error)
        },
    )?;
    table.raw_set("Connect", connect)?;
    table.set_readonly(true);
    Ok(table)
}

/// The filter's kinds, as log kinds; an empty list is every kind.
fn kinds_of(v: Value) -> mlua::Result<Vec<String>> {
    let t = match v {
        Value::Nil => return Ok(Vec::new()),
        Value::Table(t) => t,
        other => {
            return Err(bad_argument(format!(
                "Events:Connect Kinds takes a list of log kinds, not a {}",
                other.type_name()
            )));
        }
    };
    let mut kinds = Vec::new();
    for v in t.sequence_values::<Value>() {
        let name = match v? {
            Value::String(s) => s.to_str()?.to_string(),
            other => {
                return Err(bad_argument(format!(
                    "Events:Connect Kinds takes log kinds as strings, not a {}",
                    other.type_name()
                )));
            }
        };
        let kind = log_kind(&name);
        if registry::event_by_log_kind(&kind).is_none() {
            return Err(bad_argument(format!(
                "Events:Connect: {name:?} is not a log kind"
            )));
        }
        if !kinds.contains(&kind) {
            kinds.push(kind);
        }
    }
    Ok(kinds)
}

fn connect(lua: &Lua, filter: Value, f: Value, on_error: Value) -> mlua::Result<Value> {
    let filter = match filter {
        Value::Table(t) => t,
        other => {
            return Err(bad_argument(format!(
                "Events:Connect takes a filter table first ({{ Kinds, Thread }}), not a {}",
                other.type_name()
            )));
        }
    };
    let kinds = kinds_of(filter.raw_get("Kinds")?)?;
    let thread = match filter.raw_get::<Value>("Thread")? {
        Value::Nil => None,
        Value::String(s) => {
            let s = s.to_str()?.trim().to_string();
            if s.is_empty() {
                return Err(bad_argument(
                    "Events:Connect Thread takes a thread's address, not \"\"",
                ));
            }
            Some(s)
        }
        other => {
            return Err(bad_argument(format!(
                "Events:Connect Thread takes a thread's address, not a {}",
                other.type_name()
            )));
        }
    };
    let Value::Function(f) = f else {
        return Err(bad_argument(
            "Events:Connect takes the function to call second",
        ));
    };
    let on_error = match on_error {
        Value::Nil => None,
        Value::Function(g) => Some(g),
        other => {
            return Err(bad_argument(format!(
                "Events:Connect takes an error function third, not a {}",
                other.type_name()
            )));
        }
    };
    let id = Outbox::of(lua)?.next_id();
    let events = Signal::new(lua)?;
    let conn = events.connect(lua, f, false)?;
    let errors = Signal::new(lua)?;
    if let Some(g) = on_error {
        errors.connect(lua, g, true)?;
    }
    add(
        lua,
        id,
        Rc::new(Sub {
            events,
            errors,
            last: Cell::new(0),
        }),
    );
    if let Err(e) = Outbox::post(lua, Outgoing::ThreadEvents { id, kinds, thread }) {
        take(lua, id);
        conn.disconnect();
        return Err(e);
    }
    lua.create_userdata(EventConnection { id, conn })
        .map(Value::UserData)
}

/// What `Events:Connect` returns.
struct EventConnection {
    id: CallId,
    conn: Connection,
}

impl UserData for EventConnection {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("Connected", |lua, this| {
            Ok(this.conn.connected() && sub(lua, this.id).is_some())
        });
    }

    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("Disconnect", |lua, this, ()| {
            this.conn.disconnect();
            if take(lua, this.id).is_some() {
                // Nothing more comes for it; a full outbox only delays it.
                let _ = Outbox::post(lua, Outgoing::ThreadEventsOff { id: this.id });
            }
            Ok(())
        });
    }
}

/// Hands connection `id` an encoded `threads.ThreadEvent`. A connection
/// that is gone ignores it. One whose handler is [`BEHIND`] is closed with
/// `h7/svc_busy` instead, and the host is told to stop. A body that does
/// not decode is a service bug: the error is `h7/internal`, and the
/// plugin's handler does not run.
pub fn deliver(lua: &Lua, id: CallId, bytes: &[u8]) -> mlua::Result<()> {
    let Some(s) = sub(lua, id) else {
        return Ok(());
    };
    if s.events.queued() >= BEHIND {
        let why = format!(
            "this Threads.Events connection fell {BEHIND} events behind; connect again and read what it missed with Threads:Transcript"
        );
        close(lua, id, BUSY, &why)?;
        let _ = Outbox::post(lua, Outgoing::ThreadEventsOff { id });
        return Ok(());
    }
    let ev = ThreadEvent::decode(bytes)
        .map_err(|e| thrown(INTERNAL, format!("a thread event does not decode: {e}")))?;
    let body = log_body_to_lua(lua, &ev.kind, &ev.body)
        .map_err(|e| {
            thrown(
                INTERNAL,
                format!("the {} body does not decode: {e}", ev.kind),
            )
        })?
        .unwrap_or(Value::Nil);
    let t = lua.create_table()?;
    t.raw_set("Thread", ev.thread)?;
    t.raw_set("Seq", ev.seq)?;
    t.raw_set("Turn", ev.turn)?;
    t.raw_set("Kind", ev.kind)?;
    t.raw_set("AtMs", ev.at_ms)?;
    t.raw_set("Backend", ev.backend)?;
    t.raw_set("Body", body)?;
    s.last.set(ev.seq);
    s.events.fire(lua, t)
}

/// The host closed connection `id` with `code`: a missing scope
/// (`h7/tool_not_granted`, the message naming it), or a subscription that
/// fell behind (`h7/svc_busy`). `onError` gets the code, the last seq and
/// the message, after the events already queued.
pub fn closed(lua: &Lua, id: CallId, code: &str, message: &str) -> mlua::Result<()> {
    close(lua, id, code, message)
}

/// Closes every open connection with `code`: the subscription they all
/// come through was lost.
pub fn closed_all(lua: &Lua, code: &str, message: &str) -> mlua::Result<()> {
    let ids: Vec<CallId> = lua
        .app_data_ref::<Subs>()
        .map(|subs| subs.0.borrow().keys().copied().collect())
        .unwrap_or_default();
    for id in ids {
        close(lua, id, code, message)?;
    }
    Ok(())
}

/// Drops connection `id` and fires its `onError` with `code`, the last
/// seq and `message`. Events already queued still run first: the queue
/// keeps its order.
fn close(lua: &Lua, id: CallId, code: &str, message: &str) -> mlua::Result<()> {
    let Some(s) = take(lua, id) else {
        return Ok(());
    };
    let last = s.last.get();
    s.errors
        .fire(lua, (code.to_string(), last, message.to_string()))
}
