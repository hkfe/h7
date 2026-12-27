//! A result that comes later (`Future<T>` in Core.d.luau): `Await`,
//! `Then`, `Cancel` and `State`. A call's Future lives in this module's app
//! data until its reply settles it, it is cancelled, or the VM goes.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use mlua::{AnyUserData, Function, Lua, MetaMethod, UserData, UserDataMethods, Value};

use crate::error::{CANCELLED, INTERNAL, thrown};
use crate::outbox::CallId;
use crate::rt::Signal;

/// `Await` and the handler `Then` connects. `Await` is Luau, since it
/// yields. It marks the Future observed, and once its wait ends it stops
/// a spawned task whose own Future was cancelled (`tasks`).
const HELPERS: &str = r#"
local pending, signal_of, result, observe, stop = ...
local function await(f)
    observe(f)
    if pending(f) then
        signal_of(f):Wait()
    end
    stop()
    return result(f)
end
local function after(f, fn)
    return function()
        fn(result(f))
    end
end
return await, after
"#;

/// A failed call: its code, message and the next step (empty when H7
/// does not know one).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub code: String,
    pub message: String,
    pub next: String,
}

/// The calls of one VM that wait for a reply.
struct Futures {
    calls: RefCell<HashMap<CallId, Rc<FutureState>>>,
    await_fn: Function,
    after_fn: Function,
}

/// Sets up Futures and Streams in `lua`. Once per VM, before the plugin
/// loads: app data is never set later, while a call may hold a reference
/// to it.
pub fn install(lua: &Lua) -> mlua::Result<()> {
    let pending = lua.create_function(|_, f: AnyUserData| Ok(f.borrow::<Future>()?.0.pending()))?;
    let signal_of = lua.create_function(|lua, f: AnyUserData| {
        let signal = f.borrow::<Future>()?.0.signal.clone();
        lua.create_userdata(signal)
    })?;
    let result = lua.create_function(|_, f: AnyUserData| {
        let state = Rc::clone(&f.borrow::<Future>()?.0);
        let value = state.value.borrow().clone();
        let error = state.error.borrow().clone();
        Ok((value, error))
    })?;
    let observe = lua.create_function(|_, f: AnyUserData| {
        f.borrow::<Future>()?.0.observed.set(true);
        Ok(())
    })?;
    let stop = lua.create_function(|lua, ()| crate::tasks::stop_if_cancelled(lua))?;
    let (await_fn, after_fn): (Function, Function) = lua
        .load(HELPERS)
        .set_name("=h7.future")
        .call((pending, signal_of, result, observe, stop))?;
    lua.set_app_data(Futures {
        calls: RefCell::new(HashMap::new()),
        await_fn,
        after_fn,
    });
    crate::stream::install(lua)
}

fn futures(lua: &Lua) -> mlua::Result<mlua::AppDataRef<'_, Futures>> {
    lua.app_data_ref::<Futures>()
        .ok_or_else(|| thrown(INTERNAL, "futures are not installed in this VM"))
}

/// A pending Future for call `id`. It never refuses: the outbox backlog
/// bounds a plugin that calls in a loop.
pub fn pending(lua: &Lua, id: CallId) -> mlua::Result<Future> {
    let state = Rc::new(FutureState::new(lua)?);
    futures(lua)?
        .calls
        .borrow_mut()
        .insert(id, Rc::clone(&state));
    Ok(Future(state))
}

/// A Future that has failed already.
pub fn failed(lua: &Lua, failure: Failure) -> mlua::Result<Future> {
    let state = Rc::new(FutureState::new(lua)?);
    state.settle(lua, Err(failure))?;
    Ok(Future(state))
}

/// Settles call `id`. An unknown id (cancelled, or a stale reply after a
/// restart) does nothing.
pub fn settle(lua: &Lua, id: CallId, answer: Result<Value, Failure>) -> mlua::Result<()> {
    let state = futures(lua)?.calls.borrow_mut().remove(&id);
    match state {
        Some(state) => state.settle(lua, answer),
        None => Ok(()),
    }
}

/// Drops call `id` without settling it.
pub fn forget(lua: &Lua, id: CallId) {
    if let Ok(fs) = futures(lua) {
        fs.calls.borrow_mut().remove(&id);
    }
}

/// How many calls wait for a reply.
pub fn in_flight(lua: &Lua) -> usize {
    futures(lua).map(|fs| fs.calls.borrow().len()).unwrap_or(0)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Status {
    Pending,
    Done,
    Failed,
    Cancelled,
}

impl Status {
    fn word(self) -> &'static str {
        match self {
            Status::Pending => "pending",
            Status::Done => "done",
            Status::Failed => "failed",
            Status::Cancelled => "cancelled",
        }
    }
}

struct FutureState {
    status: Cell<Status>,
    value: RefCell<Value>,
    /// An H7Error table once failed or cancelled.
    error: RefCell<Value>,
    /// Fired once it settles: waiting tasks and `Then` handlers.
    signal: Signal,
    /// Set for good by `Then` and `Await`: the plugin takes its outcome.
    observed: Cell<bool>,
}

impl FutureState {
    fn new(lua: &Lua) -> mlua::Result<FutureState> {
        Ok(FutureState {
            status: Cell::new(Status::Pending),
            value: RefCell::new(Value::Nil),
            error: RefCell::new(Value::Nil),
            signal: Signal::new(lua)?,
            observed: Cell::new(false),
        })
    }

    fn pending(&self) -> bool {
        self.status.get() == Status::Pending
    }

    /// Sets the outcome, unless it already has one, and wakes what waits.
    fn settle(&self, lua: &Lua, answer: Result<Value, Failure>) -> mlua::Result<()> {
        if !self.pending() {
            return Ok(());
        }
        match answer {
            Ok(value) => {
                *self.value.borrow_mut() = value;
                self.status.set(Status::Done);
            }
            Err(failure) => {
                let cancelled = CANCELLED == failure.code.as_str();
                *self.error.borrow_mut() = h7_error(lua, &failure)?;
                self.status.set(if cancelled {
                    Status::Cancelled
                } else {
                    Status::Failed
                });
            }
        }
        self.signal.fire(lua, ())
    }
}

/// An H7Error: `{ code, message, next }`, with `next` only when H7 knows
/// one (it is `string?` in Core.d.luau).
pub(crate) fn h7_error(lua: &Lua, failure: &Failure) -> mlua::Result<Value> {
    let error = lua.create_table()?;
    error.raw_set("code", failure.code.as_str())?;
    error.raw_set("message", failure.message.as_str())?;
    if !failure.next.is_empty() {
        error.raw_set("next", failure.next.as_str())?;
    }
    Ok(Value::Table(error))
}

/// A result that comes later (`Future<T>` in Core.d.luau).
pub struct Future(Rc<FutureState>);

impl Future {
    /// Another handle on the same Future.
    pub(crate) fn handle(&self) -> Future {
        Future(Rc::clone(&self.0))
    }

    /// Whether it has no outcome yet (not done, failed or cancelled).
    pub(crate) fn is_pending(&self) -> bool {
        self.0.pending()
    }

    /// Whether the plugin ever called `Then` or `Await` on it.
    pub(crate) fn observed(&self) -> bool {
        self.0.observed.get()
    }
}

impl UserData for Future {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("State", |_, this, ()| Ok(this.0.status.get().word()));
        methods.add_method("Cancel", |lua, this, ()| {
            // Its reply, if one ever comes, finds nothing to settle. The map
            // is released before settling: a handler may make a call.
            let cancelled = {
                let fs = futures(lua)?;
                let mut calls = fs.calls.borrow_mut();
                let id = calls
                    .iter()
                    .find(|(_, state)| Rc::ptr_eq(state, &this.0))
                    .map(|(id, _)| *id);
                if let Some(id) = id {
                    calls.remove(&id);
                }
                id
            };
            // Nothing waits for the reply now, so its decoder goes too.
            if let Some(id) = cancelled {
                crate::bridge::forget(lua, id);
            }
            let failure = Failure {
                code: CANCELLED.to_string(),
                message: "the Future was cancelled".into(),
                next: String::new(),
            };
            this.0.settle(lua, Err(failure))
        });
        methods.add_function("Then", |lua, (future, f): (AnyUserData, Function)| {
            let state = Rc::clone(&future.borrow::<Future>()?.0);
            state.observed.set(true);
            let after = futures(lua)?.after_fn.clone();
            let handler: Function = after.call((future.clone(), f))?;
            state.signal.connect(lua, handler, true)?;
            // Settled already: run it as a task all the same.
            if !state.pending() {
                state.signal.fire(lua, ())?;
            }
            Ok(future)
        });
        // `Await` is Luau, since it yields: look it up through `__index`.
        methods.add_meta_method(MetaMethod::Index, |lua, _, key: String| {
            if key == "Await" {
                let await_fn = futures(lua)?.await_fn.clone();
                Ok(Value::Function(await_fn))
            } else {
                Ok(Value::Nil)
            }
        });
    }
}
