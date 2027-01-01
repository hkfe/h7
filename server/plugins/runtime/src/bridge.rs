//! What the generated Luau bindings call (Plan 5's `LuauBridge`), and
//! `h7:GetService`. Everything it sends leaves through the plugin's outbox;
//! the host answers with [`reply`], [`chunk`], [`close`] and [`event`].

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use h7_services_api::luau::{DecodeFn, LuauBridge, service_table};
use h7_services_api::pb::common::{Reply, ServiceError, StreamClose, reply};
use h7_services_api::rt::{EventInfo, MethodInfo};
use mlua::{Lua, MultiValue, RegistryKey, Table, Value};
use prost::Message;

use crate::error::{INTERNAL, SERVICE_UNDECLARED, bad_argument, thrown};
use crate::future::{self, Failure};
use crate::outbox::{self, CallId, Outbox, Outgoing};
use crate::rt::{GetService, Signal};
use crate::stream;

/// Builds a local service table (`UI`, `Input`, `Tasks`...), given the
/// generated table when the schema has the service and the plugin
/// declared it.
pub type LocalFn = Arc<dyn Fn(&Lua, Option<Table>) -> mlua::Result<Table> + Send + Sync>;

/// The bridge holds no state and no `Lua`: what it tracks lives in the
/// VM's app data, so dropping the VM drops it all. Its calls go to the
/// service's actor at `<node>/svc/<key>`.
pub struct Bridge;

/// Services a plugin reaches at one actor's own address, never at
/// `<node>/svc/<key>`: `(name, key)`. `h7:GetService` hands out a table
/// whose only function is `At(address)`, which returns the generated table
/// bound to that address (`Thread:At(thread):Rename("notes")`). The Warden
/// checks each call's tool as for any other call (G4: one check path).
pub const ADDRESSED: &[(&str, &str)] = &[("Thread", "thread")];

/// A bridge whose calls and streams go to one actor's address. It never
/// subscribes: a thread's events reach plugins through the `threads`
/// service (`Threads.Events`, `events.rs`), not per thread.
struct At(String);

/// A service event: `(service, event)`.
type EventKey = (&'static str, &'static str);

/// Per-VM bookkeeping the bridge keeps in app data, set once when the
/// VM's `h7.GetService` is made.
#[derive(Default)]
struct Wires {
    /// The reply decoder of each call in flight.
    decoders: RefCell<BTreeMap<CallId, DecodeFn>>,
    /// The signal of each subscribed event and its body's decoder.
    signals: RefCell<BTreeMap<EventKey, (Signal, DecodeFn)>>,
    /// The tables `h7:GetService` handed out, by name.
    tables: RefCell<BTreeMap<String, RegistryKey>>,
}

fn wires(lua: &Lua) -> mlua::Result<mlua::AppDataRef<'_, Wires>> {
    lua.app_data_ref::<Wires>()
        .ok_or_else(|| thrown(INTERNAL, "the bridge has no state in this VM"))
}

/// Drops call `id`'s reply decoder: the call was cancelled, or never went
/// out. A VM without the bridge's state has nothing to drop.
pub(crate) fn forget(lua: &Lua, id: CallId) {
    if let Some(w) = lua.app_data_ref::<Wires>() {
        w.decoders.borrow_mut().remove(&id);
    }
}

/// How many call replies the bridge holds a decoder for: calls sent and
/// not yet answered or cancelled.
pub fn awaiting(lua: &Lua) -> usize {
    lua.app_data_ref::<Wires>()
        .map(|w| w.decoders.borrow().len())
        .unwrap_or(0)
}

fn internal(message: impl Into<String>) -> Failure {
    Failure {
        code: INTERNAL.to_string(),
        message: message.into(),
        next: String::new(),
    }
}

/// Posts a call and returns its Future. Everything the reply needs is in
/// place before the call goes out, so a call never leaves without a Future
/// and a decoder to settle.
fn post_call(
    lua: &Lua,
    info: &'static MethodInfo,
    request: Vec<u8>,
    decode: DecodeFn,
    at: Option<String>,
) -> mlua::Result<Value> {
    // A scheduled run acts for no person (plugin API v3 23.5).
    if let Some(what) = crate::schedule::needs_person(info.service, info.method)
        && crate::ui::intent::scheduled(lua)
    {
        return Err(crate::schedule::no_person(what));
    }
    let id = Outbox::of(lua)?.next_id();
    wires(lua)?.decoders.borrow_mut().insert(id, decode);
    let fut = match future::pending(lua, id) {
        Ok(fut) => fut,
        Err(e) => {
            forget(lua, id);
            return Err(e);
        }
    };
    let call = Outgoing::Call {
        id,
        service: info.service,
        method: info.method,
        request,
        at,
        trace: outbox::trace(lua),
    };
    if let Err(e) = Outbox::post(lua, call) {
        future::forget(lua, id);
        forget(lua, id);
        return Err(e);
    }
    lua.create_userdata(fut).map(Value::UserData)
}

/// Posts a stream call and returns its Stream.
fn post_stream(
    lua: &Lua,
    info: &'static MethodInfo,
    request: Vec<u8>,
    decode: DecodeFn,
    at: Option<String>,
) -> mlua::Result<Value> {
    let id = Outbox::of(lua)?.next_id();
    let s = stream::open(lua, id, decode)?;
    let open = Outgoing::Open {
        id,
        service: info.service,
        method: info.method,
        request,
        at,
        trace: outbox::trace(lua),
    };
    if let Err(e) = Outbox::post(lua, open) {
        stream::end(lua, id, None)?;
        return Err(e);
    }
    lua.create_userdata(s).map(Value::UserData)
}

impl LuauBridge for At {
    fn call(
        &self,
        lua: &Lua,
        info: &'static MethodInfo,
        request: Vec<u8>,
        decode: DecodeFn,
    ) -> mlua::Result<Value> {
        post_call(lua, info, request, decode, Some(self.0.clone()))
    }

    fn stream(
        &self,
        lua: &Lua,
        info: &'static MethodInfo,
        request: Vec<u8>,
        decode: DecodeFn,
    ) -> mlua::Result<Value> {
        post_stream(lua, info, request, decode, Some(self.0.clone()))
    }

    fn signal(&self, _: &Lua, _: &'static EventInfo, _: DecodeFn) -> mlua::Result<Value> {
        Ok(Value::Nil)
    }
}

impl LuauBridge for Bridge {
    fn call(
        &self,
        lua: &Lua,
        info: &'static MethodInfo,
        request: Vec<u8>,
        decode: DecodeFn,
    ) -> mlua::Result<Value> {
        post_call(lua, info, request, decode, None)
    }

    fn stream(
        &self,
        lua: &Lua,
        info: &'static MethodInfo,
        request: Vec<u8>,
        decode: DecodeFn,
    ) -> mlua::Result<Value> {
        post_stream(lua, info, request, decode, None)
    }

    fn signal(&self, lua: &Lua, info: &'static EventInfo, decode: DecodeFn) -> mlua::Result<Value> {
        let key = (info.service, info.event);
        let known = wires(lua)?
            .signals
            .borrow()
            .get(&key)
            .map(|(sig, _)| sig.clone());
        if let Some(sig) = known {
            return lua.create_userdata(sig).map(Value::UserData);
        }
        let sig = Signal::named(lua, &format!("{}.{}", info.service, info.event))?;
        Outbox::post(
            lua,
            Outgoing::Subscribe {
                service: info.service,
                event: info.event,
            },
        )?;
        wires(lua)?
            .signals
            .borrow_mut()
            .insert(key, (sig.clone(), decode));
        lua.create_userdata(sig).map(Value::UserData)
    }
}

/// A bridge that answers nil to everything: building a table with it only
/// tells whether the schema has the service. It sends nothing.
struct Probe;

impl LuauBridge for Probe {
    fn call(
        &self,
        _: &Lua,
        _: &'static MethodInfo,
        _: Vec<u8>,
        _: DecodeFn,
    ) -> mlua::Result<Value> {
        Ok(Value::Nil)
    }

    fn stream(
        &self,
        _: &Lua,
        _: &'static MethodInfo,
        _: Vec<u8>,
        _: DecodeFn,
    ) -> mlua::Result<Value> {
        Ok(Value::Nil)
    }

    fn signal(&self, _: &Lua, _: &'static EventInfo, _: DecodeFn) -> mlua::Result<Value> {
        Ok(Value::Nil)
    }
}

/// A service's error as the plugin sees it.
pub fn failure_of(e: &ServiceError) -> Failure {
    Failure {
        code: e.code.clone(),
        message: e.message.clone(),
        next: e.next.clone(),
    }
}

fn first(values: MultiValue) -> Value {
    values.into_iter().next().unwrap_or(Value::Nil)
}

/// Settles call `id` with its encoded `pb::common::Reply`. A cancelled or
/// stale call ignores it; a reply that does not decode fails the Future
/// with `h7/internal`.
pub fn reply(lua: &Lua, id: CallId, bytes: &[u8]) -> mlua::Result<()> {
    let decode = wires(lua)?.decoders.borrow_mut().remove(&id);
    let Some(decode) = decode else {
        return Ok(());
    };
    let answer = match Reply::decode(bytes) {
        Ok(Reply {
            result: Some(reply::Result::Ok(ok)),
            taint: _,
        }) => match decode(lua, &ok) {
            Ok(values) => Ok(first(values)),
            Err(e) => Err(internal(format!("the reply does not decode: {e}"))),
        },
        Ok(Reply {
            result: Some(reply::Result::Error(e)),
            taint: _,
        }) => Err(failure_of(&e)),
        Ok(Reply { result: None, .. }) | Err(_) => Err(internal("the reply does not decode")),
    };
    future::settle(lua, id, answer)
}

/// Queues a stream item (a `Reply` with ok) for stream `id`; an error
/// reply ends the stream with it. An item that does not decode ends the
/// stream with `h7/internal`: a service bug is not the plugin's fault.
pub fn chunk(lua: &Lua, id: CallId, bytes: &[u8]) -> mlua::Result<()> {
    let Some(decode) = stream::decoder(lua, id) else {
        return Ok(());
    };
    match Reply::decode(bytes) {
        Ok(Reply {
            result: Some(reply::Result::Ok(ok)),
            taint: _,
        }) => match decode(lua, &ok) {
            Ok(values) => stream::push(lua, id, first(values)),
            Err(e) => stream::end(
                lua,
                id,
                Some(internal(format!("a stream item does not decode: {e}"))),
            ),
        },
        Ok(Reply {
            result: Some(reply::Result::Error(e)),
            taint: _,
        }) => stream::end(lua, id, Some(failure_of(&e))),
        Ok(Reply { result: None, .. }) | Err(_) => {
            stream::end(lua, id, Some(internal("a stream item does not decode")))
        }
    }
}

/// Ends stream `id` with its encoded `pb::common::StreamClose`.
pub fn close(lua: &Lua, id: CallId, bytes: &[u8]) -> mlua::Result<()> {
    let error = match StreamClose::decode(bytes) {
        Ok(StreamClose { error, .. }) => error.as_ref().map(failure_of),
        Err(_) => Some(internal("the stream close does not decode")),
    };
    stream::end(lua, id, error)
}

/// Fires the signal of `service`'s `event`, if the plugin subscribed to
/// it. A body that does not decode is the decoder's coded error: a
/// service bug, which the host logs as `h7/internal` and does not count
/// as the plugin's fault.
pub fn event(lua: &Lua, service: &str, event: &str, body: &[u8]) -> mlua::Result<()> {
    let found = wires(lua)?
        .signals
        .borrow()
        .iter()
        .find(|((s, e), _)| *s == service && *e == event)
        .map(|(_, (sig, decode))| (sig.clone(), *decode));
    match found {
        Some((sig, decode)) => {
            let args = decode(lua, body)?;
            sig.fire(lua, args)
        }
        None => Ok(()),
    }
}

/// The table `h7:GetService(name)` hands out for an [`ADDRESSED`] service:
/// `At(address)` returns the generated table bound to `address`; any other
/// field throws `h7/bad_argument` naming `At`. The host checks that the
/// address is one of the service's actors before it sends anything.
fn addressed_table(lua: &Lua, name: &str) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    let svc = name.to_string();
    let at = lua.create_function(move |lua, (this, addr): (Value, Value)| {
        if !this.is_table() {
            return Err(crate::glue::colon(&svc, "At"));
        }
        let addr = match addr {
            Value::String(s) => s.to_str()?.to_string(),
            other => {
                return Err(bad_argument(format!(
                    "{svc}:At takes an address, not a {}",
                    other.type_name()
                )));
            }
        };
        if addr.trim().is_empty() {
            return Err(bad_argument(format!("{svc}:At takes an address, not \"\"")));
        }
        service_table(lua, &svc, Arc::new(At(addr)))?
            .ok_or_else(|| thrown(INTERNAL, format!("the schema has no {svc} table")))
    })?;
    t.raw_set("At", at)?;
    let meta = lua.create_table()?;
    let svc = name.to_string();
    let index = lua.create_function(move |_, (_, key): (Value, Value)| -> mlua::Result<Value> {
        let key = match key {
            Value::String(s) => s.to_string_lossy(),
            other => other.type_name().to_string(),
        };
        Err(bad_argument(format!(
            "{svc} calls go to one actor: call {svc}:At(address):{key}(..)"
        )))
    })?;
    meta.raw_set("__index", index)?;
    t.set_metatable(Some(meta))?;
    t.set_readonly(true);
    Ok(t)
}

/// Makes a VM's `h7:GetService(name)`: a local table if `locals` names it
/// (built with the generated table when `name` is also allowed); else the
/// generated table when allowed; else, when the schema has a service of
/// that name, a thrown `h7/service_undeclared`; else `nil`. `Plugin` is
/// never handed out. Tables are cached per VM.
pub fn get_service(allowed: BTreeSet<String>, locals: Vec<(&'static str, LocalFn)>) -> GetService {
    let allowed = Arc::new(allowed);
    let locals: Arc<BTreeMap<&'static str, LocalFn>> = Arc::new(locals.into_iter().collect());
    Arc::new(move |lua: &Lua| {
        // Runs as the VM is made, before anything holds its app data.
        lua.set_app_data(Wires::default());
        let allowed = Arc::clone(&allowed);
        let locals = Arc::clone(&locals);
        lua.create_function(move |lua, (this, name): (Value, Value)| {
            if !this.is_table() {
                return Err(crate::glue::colon("h7", "GetService"));
            }
            let name = match name {
                Value::String(s) => s.to_str()?.to_string(),
                other => {
                    return Err(bad_argument(format!(
                        "h7:GetService takes a service name, not a {}",
                        other.type_name()
                    )));
                }
            };
            let cached = match wires(lua)?.tables.borrow().get(&name) {
                Some(key) => Some(lua.registry_value::<Value>(key)?),
                None => None,
            };
            if let Some(value) = cached {
                return Ok(value);
            }
            let declared = name != "Plugin" && allowed.contains(&name);
            let generated = if !declared {
                None
            } else if ADDRESSED.iter().any(|(n, _)| *n == name) {
                Some(addressed_table(lua, &name)?)
            } else {
                service_table(lua, &name, Arc::new(Bridge))?
            };
            let table = match (locals.get(name.as_str()), generated) {
                (Some(local), generated) => local(lua, generated)?,
                (None, Some(t)) => t,
                (None, None) => {
                    if service_table(lua, &name, Arc::new(Probe))?.is_some() {
                        let message = if name == "Plugin" {
                            "Plugin is H7's own service and is never handed to plugins".to_string()
                        } else {
                            format!(
                                "{name} is not declared: add it under [services] in plugin.toml"
                            )
                        };
                        return Err(thrown(SERVICE_UNDECLARED, message));
                    }
                    return Ok(Value::Nil);
                }
            };
            let key = lua.create_registry_value(table.clone())?;
            wires(lua)?.tables.borrow_mut().insert(name, key);
            Ok(Value::Table(table))
        })
    })
}
