//! Signals (design spec 4.2): Roblox-style one-off events. A plugin calls
//! `:Connect(fn)`, `:Once(fn)` and `:Wait()` on them; the host fires them.
//!
//! Delivery is deferred. Firing only queues: each connected handler
//! becomes a task, and each task waiting on the signal is set to resume.
//! [`Vm::deliver`](super::Vm::deliver) runs what is queued, every task
//! slice as its own entry under the event budget, after the code that
//! fired has returned.
//!
//! A task is a Luau thread. It yields only by waiting (`:Wait()`), which
//! parks it on the signal until the next firing; any other yield is an
//! error. `:Wait()` outside a task, or inside a coroutine the task made,
//! fails with `h7/not_async`.
//!
//! Each VM has one [`Scheduler`] in its app data. [`unload`] disconnects
//! every connection and drops every queued or parked task; dropping a
//! [`Vm`](super::Vm) does it.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::{Rc, Weak};

use mlua::{
    Function, IntoLuaMulti, Lua, MetaMethod, MultiValue, Table, Thread, UserData, UserDataFields,
    UserDataMethods, UserDataRef, Value,
};

use crate::error::{NOT_ASYNC, thrown};
use mlua::thread::ThreadStatus;

/// The most task slices one [`Vm::deliver`](super::Vm::deliver) runs; the
/// rest stay queued, so a handler that fires its own signal cannot hold
/// the worker.
pub const MAX_DELIVERIES: usize = 1024;

/// `:Wait()`. `park` checks it runs in the current task and parks it;
/// the scheduler resumes it with `mark` first, so a plugin that resumes
/// its own parked task cannot fake a firing.
const WAIT: &str = r#"
local park, yield, mark = ...
local error, rawequal = error, rawequal
local function back(m, ...)
    if not rawequal(m, mark) then
        error("h7/not_async: only H7 resumes a waiting task", 0)
    end
    return ...
end
return function(signal)
    park(signal)
    return back(yield(mark))
end
"#;

/// One connection: the handler, and whether it still runs.
struct ConnState {
    function: Function,
    /// False once disconnected.
    connected: Cell<bool>,
    once: bool,
    /// A `:Once` connection that has fired.
    fired: Cell<bool>,
}

impl ConnState {
    fn live(&self) -> bool {
        self.connected.get() && !self.fired.get()
    }
}

#[derive(Default)]
struct SignalState {
    conns: RefCell<Vec<Rc<ConnState>>>,
    /// Parked tasks, in the order they started waiting.
    waiters: RefCell<Vec<Thread>>,
}

impl SignalState {
    fn drop_all(&self) {
        for conn in self.conns.borrow_mut().drain(..) {
            conn.connected.set(false);
        }
        self.waiters.borrow_mut().clear();
    }
}

/// What a firing queued.
enum Delivery {
    /// A handler's first slice, unless it was disconnected since.
    Start(Rc<ConnState>, Vec<Value>),
    /// A parked task, with the firing's arguments.
    Resume(Thread, Vec<Value>),
}

/// One VM's signals: the queue, the named host signals and the task that
/// runs now.
pub(crate) struct Scheduler {
    queue: RefCell<VecDeque<Delivery>>,
    /// Every signal made in this VM, for [`unload`].
    signals: RefCell<Vec<Weak<SignalState>>>,
    named: RefCell<HashMap<String, Signal>>,
    /// The task whose slice runs now.
    current: RefCell<Option<Thread>>,
    mark: Table,
    wait: Function,
    closed: Cell<bool>,
}

/// Puts the scheduler in `lua`'s app data. [`super::Vm::new`] calls it.
pub(crate) fn install(lua: &Lua) -> mlua::Result<()> {
    let mark = lua.create_table()?;
    let park = lua.create_function(|lua, signal: UserDataRef<Signal>| {
        let scheduler = scheduler(lua)?;
        let current = scheduler.current.borrow().clone();
        match current {
            Some(task) if task == lua.current_thread() => {
                signal.state.waiters.borrow_mut().push(task);
                Ok(())
            }
            _ => Err(thrown(
                NOT_ASYNC,
                "Wait works only inside a task (a handler, a command or Tasks:Spawn)",
            )),
        }
    })?;
    let coroutine: Table = lua.globals().get("coroutine")?;
    let yield_fn: Function = coroutine.get("yield")?;
    let wait: Function = lua
        .load(WAIT)
        .set_name("=h7")
        .call((park, yield_fn, mark.clone()))?;
    lua.set_app_data(Rc::new(Scheduler {
        queue: RefCell::default(),
        signals: RefCell::default(),
        named: RefCell::default(),
        current: RefCell::default(),
        mark,
        wait,
        closed: Cell::new(false),
    }));
    Ok(())
}

fn scheduler(lua: &Lua) -> mlua::Result<Rc<Scheduler>> {
    lua.app_data_ref::<Rc<Scheduler>>()
        .map(|s| Rc::clone(&s))
        .ok_or_else(|| mlua::Error::runtime("signals are not set up in this VM"))
}

/// A signal of one VM. The host keeps a clone to fire it, and hands it to
/// the plugin as userdata. It is not `Send`: it lives on the VM's worker.
#[derive(Clone)]
pub struct Signal {
    state: Rc<SignalState>,
}

impl Signal {
    /// A new signal in `lua`.
    pub fn new(lua: &Lua) -> mlua::Result<Signal> {
        let scheduler = scheduler(lua)?;
        let state = Rc::new(SignalState::default());
        let mut signals = scheduler.signals.borrow_mut();
        signals.retain(|s| s.strong_count() > 0);
        signals.push(Rc::downgrade(&state));
        Ok(Signal { state })
    }

    /// The VM's signal called `name` (`"Sessions.ToolCalled"`), made the
    /// first time it is asked for.
    pub fn named(lua: &Lua, name: &str) -> mlua::Result<Signal> {
        let scheduler = scheduler(lua)?;
        if let Some(signal) = scheduler.named.borrow().get(name) {
            return Ok(signal.clone());
        }
        let signal = Signal::new(lua)?;
        if !scheduler.closed.get() {
            (scheduler.named.borrow_mut()).insert(name.to_string(), signal.clone());
        }
        Ok(signal)
    }

    /// Queues the handlers connected now, and the tasks waiting now, with
    /// `args`. Nothing runs until [`Vm::deliver`](super::Vm::deliver).
    pub fn fire(&self, lua: &Lua, args: impl IntoLuaMulti) -> mlua::Result<()> {
        let scheduler = scheduler(lua)?;
        if scheduler.closed.get() {
            return Ok(());
        }
        let args = args.into_lua_multi(lua)?.into_vec();
        let mut queue = scheduler.queue.borrow_mut();
        let mut conns = self.state.conns.borrow_mut();
        conns.retain(|conn| conn.live());
        for conn in conns.iter() {
            if conn.once {
                conn.fired.set(true);
            }
            queue.push_back(Delivery::Start(Rc::clone(conn), args.clone()));
        }
        conns.retain(|conn| conn.live());
        for task in self.state.waiters.borrow_mut().drain(..) {
            queue.push_back(Delivery::Resume(task, args.clone()));
        }
        Ok(())
    }

    /// How many handlers are connected.
    pub fn connections(&self) -> usize {
        (self.state.conns.borrow().iter())
            .filter(|conn| conn.live())
            .count()
    }

    fn connect(&self, lua: &Lua, function: Function, once: bool) -> mlua::Result<Connection> {
        let conn = Rc::new(ConnState {
            function,
            connected: Cell::new(false),
            once,
            fired: Cell::new(false),
        });
        // After unload a connection is born disconnected.
        if !scheduler(lua)?.closed.get() {
            conn.connected.set(true);
            self.state.conns.borrow_mut().push(Rc::clone(&conn));
        }
        Ok(Connection {
            conn,
            signal: Rc::downgrade(&self.state),
        })
    }
}

impl UserData for Signal {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("Connect", |lua, this, function: Function| {
            this.connect(lua, function, false)
        });
        methods.add_method("Once", |lua, this, function: Function| {
            this.connect(lua, function, true)
        });
        // `Wait` is Luau, since it yields: look it up through `__index`.
        methods.add_meta_method(MetaMethod::Index, |lua, _, key: String| {
            if key == "Wait" {
                Ok(Value::Function(scheduler(lua)?.wait.clone()))
            } else {
                Ok(Value::Nil)
            }
        });
    }
}

/// What `:Connect` and `:Once` return.
pub struct Connection {
    conn: Rc<ConnState>,
    signal: Weak<SignalState>,
}

impl UserData for Connection {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("Connected", |_, this| Ok(this.conn.live()));
    }

    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("Disconnect", |_, this, ()| {
            this.conn.connected.set(false);
            if let Some(signal) = this.signal.upgrade() {
                signal.conns.borrow_mut().retain(|conn| conn.live());
            }
            Ok(())
        });
    }
}

/// How many task slices are queued.
pub(crate) fn pending(lua: &Lua) -> usize {
    scheduler(lua).map_or(0, |s| s.queue.borrow().len())
}

/// Runs the next queued task slice; false when nothing was queued. The
/// caller sets the budget: [`Vm::deliver`](super::Vm::deliver) runs each
/// slice as an event entry.
pub(crate) fn step(lua: &Lua) -> mlua::Result<bool> {
    let scheduler = scheduler(lua)?;
    let Some(delivery) = scheduler.queue.borrow_mut().pop_front() else {
        return Ok(false);
    };
    let (task, args) = match delivery {
        Delivery::Start(conn, args) => {
            if !conn.connected.get() {
                return Ok(true);
            }
            (lua.create_thread(conn.function.clone())?, args)
        }
        Delivery::Resume(task, mut args) => {
            // The plugin may have resumed it itself, which ended it.
            if task.status() != ThreadStatus::Resumable {
                return Ok(true);
            }
            args.insert(0, Value::Table(scheduler.mark.clone()));
            (task, args)
        }
    };
    let outer = scheduler.current.replace(Some(task.clone()));
    let out = task.resume::<MultiValue>(MultiValue::from_vec(args));
    *scheduler.current.borrow_mut() = outer;
    let out = out?;
    if task.status() == ThreadStatus::Resumable
        && !matches!(out.front(), Some(Value::Table(mark)) if *mark == scheduler.mark)
    {
        return Err(thrown(
            NOT_ASYNC,
            "a task may yield only by waiting (Signal:Wait or a Future)",
        ));
    }
    Ok(true)
}

/// Runs queued task slices, and the ones they queue, until none is left,
/// all inside the caller's entry: for test harnesses (H7Test's `Fire`).
/// Fails if more than [`MAX_DELIVERIES`] run.
pub fn drain(lua: &Lua) -> mlua::Result<()> {
    for _ in 0..MAX_DELIVERIES {
        if !step(lua)? {
            return Ok(());
        }
    }
    Err(mlua::Error::runtime(format!(
        "signals still firing after {MAX_DELIVERIES} deliveries"
    )))
}

/// Unload: disconnects every connection of the VM, drops its queued and
/// parked tasks, and from then on firing queues nothing.
pub fn unload(lua: &Lua) {
    let Ok(scheduler) = scheduler(lua) else {
        return;
    };
    scheduler.closed.set(true);
    scheduler.queue.borrow_mut().clear();
    scheduler.named.borrow_mut().clear();
    for signal in scheduler.signals.borrow_mut().drain(..) {
        if let Some(signal) = signal.upgrade() {
            signal.drop_all();
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn lua() -> Lua {
        let lua = Lua::new();
        install(&lua).unwrap();
        lua
    }

    #[test]
    fn firing_with_nothing_connected_queues_nothing() {
        let lua = lua();
        Signal::new(&lua).unwrap().fire(&lua, (1, 2)).unwrap();
        assert_eq!(pending(&lua), 0);
        assert!(!step(&lua).unwrap());
    }

    #[test]
    fn named_signals_are_one_per_name() {
        let lua = lua();
        let a = Signal::named(&lua, "A").unwrap();
        lua.globals().set("a", a.clone()).unwrap();
        lua.load("a:Connect(function() end)").exec().unwrap();
        assert_eq!(Signal::named(&lua, "A").unwrap().connections(), 1);
        assert_eq!(Signal::named(&lua, "B").unwrap().connections(), 0);
    }

    #[test]
    fn a_once_handler_is_queued_once() {
        let lua = lua();
        let a = Signal::new(&lua).unwrap();
        lua.globals().set("a", a.clone()).unwrap();
        lua.load("a:Once(function() end)").exec().unwrap();
        a.fire(&lua, ()).unwrap();
        a.fire(&lua, ()).unwrap();
        assert_eq!(pending(&lua), 1);
        assert_eq!(a.connections(), 0);
    }

    #[test]
    fn a_signal_has_no_other_fields() {
        let lua = lua();
        lua.globals().set("a", Signal::new(&lua).unwrap()).unwrap();
        let nothing: Value = lua.load("return a.Fire").eval().unwrap();
        assert_eq!(nothing, Value::Nil);
    }
}
