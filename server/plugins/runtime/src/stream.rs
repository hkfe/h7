//! A stream call's replies (`Stream<T>` in Core.d.luau): `Next` waits for
//! the next item and returns `(item, nil)`, then `(nil, nil)` on a clean
//! end or `(nil, H7Error)`; `Close` ends it early.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

use h7_services_api::luau::DecodeFn;
use mlua::{AnyUserData, Function, Lua, MetaMethod, UserData, UserDataMethods, Value};

use crate::error::{INTERNAL, STREAM_OVERRUN, thrown};
use crate::future::{Failure, h7_error};
use crate::outbox::{CallId, Outbox, Outgoing};
use crate::rt::Signal;

/// Unread items a stream holds. One more means the plugin is not reading:
/// the stream ends with `h7/stream_overrun` and the service is told to stop
/// (`Outgoing::Close`), so no item is ever dropped without the plugin
/// knowing (spec 1.2: no silent failures).
pub const STREAM_QUEUE: usize = 256;

/// `Next`: takes an item, or waits for the stream's signal. Luau, since
/// it yields; it waits only when nothing is queued and the stream is open.
const HELPERS: &str = r#"
local take, signal_of = ...
return function(s)
    while true do
        local ready, item, err = take(s)
        if ready then return item, err end
        signal_of(s):Wait()
    end
end
"#;

struct StreamState {
    id: CallId,
    decode: DecodeFn,
    queue: RefCell<VecDeque<Value>>,
    ended: Cell<bool>,
    /// An H7Error table when the stream ended with one.
    error: RefCell<Value>,
    /// Fired on each item and at the end.
    signal: Signal,
}

/// The open streams of one VM.
struct Streams {
    open: RefCell<HashMap<CallId, Rc<StreamState>>>,
    next_fn: Function,
}

/// A stream call's replies, handed to the plugin.
pub struct Stream(Rc<StreamState>);

/// Sets up streams in `lua` ([`crate::future::install`] calls it).
pub(crate) fn install(lua: &Lua) -> mlua::Result<()> {
    let take = lua.create_function(|_, s: AnyUserData| {
        let st = Rc::clone(&s.borrow::<Stream>()?.0);
        if let Some(item) = st.queue.borrow_mut().pop_front() {
            return Ok((true, item, Value::Nil));
        }
        let error = st.error.borrow().clone();
        Ok((st.ended.get(), Value::Nil, error))
    })?;
    let signal_of = lua.create_function(|lua, s: AnyUserData| {
        let signal = s.borrow::<Stream>()?.0.signal.clone();
        lua.create_userdata(signal)
    })?;
    let next_fn: Function = lua
        .load(HELPERS)
        .set_name("=h7.stream")
        .call((take, signal_of))?;
    lua.set_app_data(Streams {
        open: RefCell::new(HashMap::new()),
        next_fn,
    });
    Ok(())
}

fn streams(lua: &Lua) -> mlua::Result<mlua::AppDataRef<'_, Streams>> {
    lua.app_data_ref::<Streams>()
        .ok_or_else(|| thrown(INTERNAL, "streams are not installed in this VM"))
}

fn get(lua: &Lua, id: CallId) -> mlua::Result<Option<Rc<StreamState>>> {
    Ok(streams(lua)?.open.borrow().get(&id).cloned())
}

/// An open stream for call `id`, whose items `decode` reads.
pub fn open(lua: &Lua, id: CallId, decode: DecodeFn) -> mlua::Result<Stream> {
    let state = Rc::new(StreamState {
        id,
        decode,
        queue: RefCell::new(VecDeque::new()),
        ended: Cell::new(false),
        error: RefCell::new(Value::Nil),
        signal: Signal::new(lua)?,
    });
    streams(lua)?
        .open
        .borrow_mut()
        .insert(id, Rc::clone(&state));
    Ok(Stream(state))
}

/// The decoder of open stream `id`.
pub(crate) fn decoder(lua: &Lua, id: CallId) -> Option<DecodeFn> {
    streams(lua).ok()?.open.borrow().get(&id).map(|s| s.decode)
}

/// Queues an item. A full queue ends the stream with `h7/stream_overrun`
/// and tells the service to stop. Not `h7/busy`, which means "wait and
/// retry": this stream is closed. An unknown or ended stream ignores it.
pub fn push(lua: &Lua, id: CallId, item: Value) -> mlua::Result<()> {
    let Some(st) = get(lua, id)? else {
        return Ok(());
    };
    if st.queue.borrow().len() >= STREAM_QUEUE {
        Outbox::post(lua, Outgoing::Close { id })?;
        let failure = Failure {
            code: STREAM_OVERRUN.to_string(),
            message: format!(
                "the plugin did not read {STREAM_QUEUE} items of this stream, so it was closed"
            ),
            next: "call Next in a loop while the stream is open".into(),
        };
        return end(lua, id, Some(failure));
    }
    st.queue.borrow_mut().push_back(item);
    st.signal.fire(lua, ())
}

/// Ends stream `id`, cleanly or with `error`. Items already queued can
/// still be read. Later chunks and closes for it are ignored.
pub fn end(lua: &Lua, id: CallId, error: Option<Failure>) -> mlua::Result<()> {
    let st = streams(lua)?.open.borrow_mut().remove(&id);
    let Some(st) = st else {
        return Ok(());
    };
    if let Some(failure) = error {
        *st.error.borrow_mut() = h7_error(lua, &failure)?;
    }
    st.ended.set(true);
    st.signal.fire(lua, ())
}

impl UserData for Stream {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("Close", |lua, this, ()| {
            if !this.0.ended.get() {
                Outbox::post(lua, Outgoing::Close { id: this.0.id })?;
                end(lua, this.0.id, None)?;
            }
            Ok(())
        });
        // `Next` is Luau, since it yields: look it up through `__index`.
        methods.add_meta_method(MetaMethod::Index, |lua, _, key: String| {
            if key == "Next" {
                let next_fn = streams(lua)?.next_fn.clone();
                Ok(Value::Function(next_fn))
            } else {
                Ok(Value::Nil)
            }
        });
    }
}
