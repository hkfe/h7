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

use crate::error::{INTERNAL, SERVICE_UNDECLARED, thrown};
use crate::future::{self, Failure};
use crate::outbox::{CallId, Outbox, Outgoing};
use crate::rt::{GetService, Signal};
use crate::stream;

/// Builds a local service table (`UI`, `Input`, `Tasks`...), given the
/// generated table when the schema has the service and the plugin
/// declared it.
pub type LocalFn = Arc<dyn Fn(&Lua, Option<Table>) -> mlua::Result<Table> + Send + Sync>;

/// The bridge holds no state and no `Lua`: what it tracks lives in the
/// VM's app data, so dropping the VM drops it all.
pub struct Bridge;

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

fn internal(message: impl Into<String>) -> Failure {
    Failure {
        code: INTERNAL.to_string(),
        message: message.into(),
        next: String::new(),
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
        let id = Outbox::of(lua)?.next_id();
        let fut = future::pending(lua, id)?;
        let call = Outgoing::Call {
            id,
            service: info.service,
            method: info.method,
            request,
        };
        if let Err(e) = Outbox::post(lua, call) {
            future::forget(lua, id);
            return Err(e);
        }
        wires(lua)?.decoders.borrow_mut().insert(id, decode);
        lua.create_userdata(fut).map(Value::UserData)
    }

    fn stream(
        &self,
        lua: &Lua,
        info: &'static MethodInfo,
        request: Vec<u8>,
        decode: DecodeFn,
    ) -> mlua::Result<Value> {
        let id = Outbox::of(lua)?.next_id();
        let s = stream::open(lua, id, decode)?;
        let open = Outgoing::Open {
            id,
            service: info.service,
            method: info.method,
            request,
        };
        if let Err(e) = Outbox::post(lua, open) {
            stream::end(lua, id, None)?;
            return Err(e);
        }
        lua.create_userdata(s).map(Value::UserData)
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
        }) => match decode(lua, &ok) {
            Ok(values) => Ok(first(values)),
            Err(e) => Err(internal(format!("the reply does not decode: {e}"))),
        },
        Ok(Reply {
            result: Some(reply::Result::Error(e)),
        }) => Err(failure_of(&e)),
        Ok(Reply { result: None }) | Err(_) => Err(internal("the reply does not decode")),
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
        }) => stream::end(lua, id, Some(failure_of(&e))),
        Ok(Reply { result: None }) | Err(_) => {
            stream::end(lua, id, Some(internal("a stream item does not decode")))
        }
    }
}

/// Ends stream `id` with its encoded `pb::common::StreamClose`.
pub fn close(lua: &Lua, id: CallId, bytes: &[u8]) -> mlua::Result<()> {
    let error = match StreamClose::decode(bytes) {
        Ok(StreamClose { error }) => error.as_ref().map(failure_of),
        Err(_) => Some(internal("the stream close does not decode")),
    };
    stream::end(lua, id, error)
}

/// Fires the signal of `service`'s `event`, if the plugin subscribed to
/// it. A body that does not decode is the decoder's coded error.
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
        lua.create_function(move |lua, (this, name): (Value, String)| {
            if !this.is_table() {
                return Err(crate::glue::colon("h7", "GetService"));
            }
            let cached = match wires(lua)?.tables.borrow().get(&name) {
                Some(key) => Some(lua.registry_value::<Value>(key)?),
                None => None,
            };
            if let Some(value) = cached {
                return Ok(value);
            }
            let declared = name != "Plugin" && allowed.contains(&name);
            let generated = if declared {
                service_table(lua, &name, Arc::new(Bridge))?
            } else {
                None
            };
            let table = match (locals.get(name.as_str()), generated) {
                (Some(local), generated) => local(lua, generated)?,
                (None, Some(t)) => t,
                (None, None) => {
                    if service_table(lua, &name, Arc::new(Probe))?.is_some() {
                        return Err(thrown(
                            SERVICE_UNDECLARED,
                            format!(
                                "{name} is not declared: add it under [services] in plugin.toml"
                            ),
                        ));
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
