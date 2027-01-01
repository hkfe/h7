//! Signals (design spec 4.2): Roblox-style one-off events. A plugin calls
//! `:Connect(fn)`, `:Once(fn)` and `:Wait()` on them; the host fires them.
//!
//! Delivery is deferred. Firing only queues: each connected handler
//! becomes a task, and each task waiting on the signal is set to resume.
//! [`Vm::deliver`](super::Vm::deliver) runs what is queued, every task
//! slice as its own entry, after the code that fired has returned. A
//! slice runs under the event budget, unless its task was begun by
//! [`start`] under another entry (a call's task keeps the call budget).
//!
//! A task is a Luau thread. It yields only by waiting (`:Wait()`), which
//! parks it on the signal until the next firing; any other yield is an
//! error. `:Wait()` outside a task, or inside a coroutine the task made,
//! fails with `h7/not_async`. Only the scheduler resumes a parked task:
//! the checks are on the Rust side, so a plugin cannot get past them with
//! `pcall` or by resuming the task itself.
//!
//! Each VM has one [`Scheduler`] in its app data. [`unload`] disconnects
//! every connection and drops every queued or parked task; dropping a
//! [`Vm`](super::Vm) does it.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::rc::{Rc, Weak};

use mlua::{
    AnyUserData, Function, IntoLuaMulti, Lua, MetaMethod, MultiValue, Table, Thread, UserData,
    UserDataFields, UserDataMethods, UserDataRef, Value,
};

use super::budget::Entry;
use crate::error::{NOT_ASYNC, thrown};
use mlua::thread::ThreadStatus;

/// The most task slices one [`Vm::deliver`](super::Vm::deliver) runs; the
/// rest stay queued. `deliver` also stops after a total time (see there).
pub const MAX_DELIVERIES: usize = 1024;

/// `:Wait()`. `park` checks it runs in the current task and hands back a
/// ticket the task yields; only a yield of that ticket parks the task.
/// `unpark` fails unless the scheduler is the one resuming it.
const WAIT: &str = r#"
local park, yield, unpark = ...
return function(signal)
    return unpark(yield(park(signal)))
end
"#;

/// What `park` hands to `:Wait()` for its yield: the signal and the task.
/// Only `:Wait()` ever holds one.
struct Ticket {
    signal: Weak<SignalState>,
    task: *const c_void,
    used: Cell<bool>,
}

impl UserData for Ticket {}

/// One connection: the handler, and whether it still runs.
struct ConnState {
    /// Taken when it can no longer run, so a handler that holds its own
    /// connection does not keep itself alive.
    function: RefCell<Option<Function>>,
    /// False once disconnected.
    connected: Cell<bool>,
    once: bool,
    /// A `:Once` connection that has fired.
    fired: Cell<bool>,
    /// For a host handler ([`Signal::connect_host`]), the name its
    /// slices are profiled under, as host work.
    host: Option<Rc<str>>,
}

impl ConnState {
    fn live(&self) -> bool {
        self.connected.get() && !self.fired.get()
    }

    fn disconnect(&self) {
        self.connected.set(false);
        self.function.borrow_mut().take();
    }
}

#[derive(Default)]
struct SignalState {
    conns: RefCell<Vec<Rc<ConnState>>>,
    /// Parked tasks, in the order they started waiting, each with its
    /// park number.
    waiters: RefCell<Vec<(Thread, u64)>>,
    /// The name of a [`Signal::named`] signal, which names the slices it
    /// queues in the VM's profile.
    name: Option<Rc<str>>,
}

impl SignalState {
    fn drop_all(&self) {
        for conn in self.conns.borrow_mut().drain(..) {
            conn.disconnect();
        }
        self.waiters.borrow_mut().clear();
    }
}

/// What a firing queued.
enum Delivery {
    /// A handler's first slice, unless it was disconnected since, with
    /// the name of the signal that fired.
    Start(Rc<ConnState>, Function, Vec<Value>, Option<Rc<str>>),
    /// A parked task, its park number and the firing's arguments. Its
    /// name is the one its first slice ran under, kept in
    /// [`Scheduler::parked`].
    Resume(Thread, u64, Vec<Value>),
    /// The first slice of a task [`queue`] began, its arguments and the
    /// name its slices are profiled under. Its [`Hook`] is in
    /// [`Scheduler::on_error`].
    Begin(Thread, Vec<Value>, Option<Rc<str>>),
}

/// A parked task's park number, and the name its first slice ran under
/// (the signal that started it), which names its later slices too.
type Park = (u64, Option<Rc<str>>);

/// What [`step`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Slice {
    /// Nothing was queued.
    Empty,
    /// The next delivery was stale (a disconnected handler, a task no
    /// longer parked for it) and was dropped unrun.
    Skipped,
    /// A slice ran.
    Ran,
}

/// What [`start`] runs when a slice of its task fails.
pub(crate) type OnError = Box<dyn FnOnce(&mlua::Error)>;

/// A started task's [`OnError`] and the entry its slices run as, kept
/// under the task in a weak-keyed table: a task that is dropped while it
/// waits takes it along, unrun.
struct Hook {
    on_error: RefCell<Option<OnError>>,
    entry: Entry,
}

impl UserData for Hook {}

/// A table whose keys do not keep their values alive: an entry goes
/// when its key (a task's thread) is collected.
pub(crate) fn weak_keys(lua: &Lua) -> mlua::Result<Table> {
    let table = lua.create_table()?;
    let mode = lua.create_table()?;
    mode.raw_set("__mode", "k")?;
    table.set_metatable(Some(mode))?;
    Ok(table)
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
    /// Parked tasks, by thread, with the number of their park and their
    /// name. Only a task in here is resumed, and only for that park.
    parked: RefCell<HashMap<*const c_void, Park>>,
    next_park: Cell<u64>,
    /// Set by `step` just before it resumes a parked task; `unpark`
    /// takes it.
    resuming: Cell<bool>,
    wait: Function,
    closed: Cell<bool>,
    /// The tasks [`start`] began, and what to run if one fails: a
    /// [`Hook`] by thread, in a [`weak_keys`] table.
    on_error: Table,
}

impl Scheduler {
    /// Takes `task`'s [`OnError`] out, if it has one.
    fn take_hook(&self, task: &Thread) -> Option<OnError> {
        let hook = self.on_error.raw_get::<Option<AnyUserData>>(task).ok()??;
        let _ = self.on_error.raw_set(task, Value::Nil);
        let hook = hook.borrow::<Hook>().ok()?;
        hook.on_error.borrow_mut().take()
    }

    /// A task dropped from `park` while parked: it is no longer parked,
    /// and its `on_error` runs.
    fn forget(&self, task: &Thread, park: u64) {
        let ptr = task.to_pointer();
        {
            let mut parked = self.parked.borrow_mut();
            if parked.get(&ptr).map(|p| p.0) != Some(park) {
                return;
            }
            parked.remove(&ptr);
        }
        if let Some(on_error) = self.take_hook(task) {
            on_error(&dropped());
        }
    }
}

/// What a task's `on_error` gets when the task is dropped while it waits.
fn dropped() -> mlua::Error {
    mlua::Error::runtime("the task was dropped while it waited: what it waited on is gone")
}

/// Puts the scheduler in `lua`'s app data. [`super::Vm::new`] calls it.
pub(crate) fn install(lua: &Lua) -> mlua::Result<()> {
    let park = lua.create_function(|lua, signal: UserDataRef<Signal>| {
        // A signal of another VM would park this task where nothing
        // resumes it.
        let Some(scheduler) = signal.own(lua)? else {
            return Err(mlua::Error::runtime("this signal's VM is gone"));
        };
        let current = scheduler.current.borrow().clone();
        match current {
            Some(task) if task == lua.current_thread() => Ok(Ticket {
                signal: Rc::downgrade(&signal.state),
                task: task.to_pointer(),
                used: Cell::new(false),
            }),
            _ => Err(thrown(
                NOT_ASYNC,
                "Wait works only inside a task (a handler, a command or Tasks:Spawn)",
            )),
        }
    })?;
    let unpark = lua.create_function(|lua, args: MultiValue| {
        let scheduler = scheduler(lua)?;
        let task = lua.current_thread();
        let ours =
            scheduler.resuming.replace(false) && scheduler.current.borrow().as_ref() == Some(&task);
        if !ours {
            // Someone else resumed it: it is no longer parked, and no
            // firing resumes it.
            scheduler.parked.borrow_mut().remove(&task.to_pointer());
            return Err(thrown(NOT_ASYNC, "only H7 resumes a waiting task"));
        }
        Ok(args)
    })?;
    let coroutine: Table = lua.globals().get("coroutine")?;
    let yield_fn: Function = coroutine.get("yield")?;
    let wait: Function = lua
        .load(WAIT)
        .set_name("=h7")
        .call((park, yield_fn, unpark))?;
    lua.set_app_data(Rc::new(Scheduler {
        queue: RefCell::default(),
        signals: RefCell::default(),
        named: RefCell::default(),
        current: RefCell::default(),
        parked: RefCell::default(),
        next_park: Cell::new(0),
        resuming: Cell::new(false),
        wait,
        closed: Cell::new(false),
        on_error: weak_keys(lua)?,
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
    /// The scheduler of the VM it was made in.
    scheduler: Weak<Scheduler>,
}

impl Signal {
    /// A new signal in `lua`. A handler that captures the signal stays
    /// alive until it is disconnected or the VM is unloaded.
    pub fn new(lua: &Lua) -> mlua::Result<Signal> {
        Signal::make(lua, None)
    }

    fn make(lua: &Lua, name: Option<Rc<str>>) -> mlua::Result<Signal> {
        let scheduler = scheduler(lua)?;
        let state = Rc::new(SignalState {
            name,
            ..SignalState::default()
        });
        let mut signals = scheduler.signals.borrow_mut();
        signals.retain(|s| s.strong_count() > 0);
        signals.push(Rc::downgrade(&state));
        Ok(Signal {
            state,
            scheduler: Rc::downgrade(&scheduler),
        })
    }

    /// The scheduler of the signal's VM if `lua` is that VM; `None` when
    /// that VM is gone. A signal used with another VM is an error, since
    /// its handlers belong to its own VM.
    fn own(&self, lua: &Lua) -> mlua::Result<Option<Rc<Scheduler>>> {
        let Some(own) = self.scheduler.upgrade() else {
            return Ok(None);
        };
        if !Rc::ptr_eq(&own, &scheduler(lua)?) {
            return Err(mlua::Error::runtime("this signal belongs to another VM"));
        }
        Ok(Some(own))
    }

    /// The VM's signal called `name` (`"Sessions.ToolCalled"`), made the
    /// first time it is asked for.
    pub fn named(lua: &Lua, name: &str) -> mlua::Result<Signal> {
        let scheduler = scheduler(lua)?;
        if let Some(signal) = scheduler.named.borrow().get(name) {
            return Ok(signal.clone());
        }
        let signal = Signal::make(lua, Some(name.into()))?;
        if !scheduler.closed.get() {
            (scheduler.named.borrow_mut()).insert(name.to_string(), signal.clone());
        }
        Ok(signal)
    }

    /// Queues the handlers connected now, and the tasks waiting now, with
    /// `args`. Nothing runs until [`Vm::deliver`](super::Vm::deliver).
    /// Once its VM is unloaded or gone, firing does nothing; firing it in
    /// another VM is an error.
    pub fn fire(&self, lua: &Lua, args: impl IntoLuaMulti) -> mlua::Result<()> {
        let Some(scheduler) = self.own(lua)? else {
            return Ok(());
        };
        if scheduler.closed.get() {
            return Ok(());
        }
        let args = args.into_lua_multi(lua)?.into_vec();
        let mut queue = scheduler.queue.borrow_mut();
        let mut conns = self.state.conns.borrow_mut();
        conns.retain(|conn| conn.live());
        for conn in conns.iter() {
            let function = if conn.once {
                conn.fired.set(true);
                conn.function.borrow_mut().take()
            } else {
                conn.function.borrow().clone()
            };
            if let Some(function) = function {
                let name = conn.host.clone().or_else(|| self.state.name.clone());
                queue.push_back(Delivery::Start(
                    Rc::clone(conn),
                    function,
                    args.clone(),
                    name,
                ));
            }
        }
        conns.retain(|conn| conn.live());
        for (task, park) in self.state.waiters.borrow_mut().drain(..) {
            queue.push_back(Delivery::Resume(task, park, args.clone()));
        }
        Ok(())
    }

    /// How many handlers are connected.
    pub fn connections(&self) -> usize {
        (self.state.conns.borrow().iter())
            .filter(|conn| conn.live())
            .count()
    }

    /// How many of this signal's handler starts wait in the queue, not
    /// yet run: how far its handlers are behind (`Threads.Events`).
    pub(crate) fn queued(&self) -> usize {
        let Some(scheduler) = self.scheduler.upgrade() else {
            return 0;
        };
        let conns = self.state.conns.borrow();
        (scheduler.queue.borrow().iter())
            .filter(|d| match d {
                Delivery::Start(conn, ..) => conns.iter().any(|c| Rc::ptr_eq(c, conn)),
                _ => false,
            })
            .count()
    }

    /// Disconnects every handler and drops every waiting task, as unload
    /// does for one signal. A destroyed reactive value closes its
    /// `Changed`. A dropped task that [`start`] began runs its
    /// `on_error`.
    pub(crate) fn close(&self) {
        let waiters = std::mem::take(&mut *self.state.waiters.borrow_mut());
        self.state.drop_all();
        if let Some(scheduler) = self.scheduler.upgrade() {
            for (task, park) in &waiters {
                scheduler.forget(task, *park);
            }
        }
    }

    pub(crate) fn connect(
        &self,
        lua: &Lua,
        function: Function,
        once: bool,
    ) -> mlua::Result<Connection> {
        self.connect_as(lua, function, once, None)
    }

    /// Connects a host `function`, whose slices the profile keeps as
    /// host work named `name` (`export`), not as the plugin's events.
    pub(crate) fn connect_host(
        &self,
        lua: &Lua,
        function: Function,
        name: &str,
    ) -> mlua::Result<Connection> {
        self.connect_as(lua, function, false, Some(name.into()))
    }

    fn connect_as(
        &self,
        lua: &Lua,
        function: Function,
        once: bool,
        host: Option<Rc<str>>,
    ) -> mlua::Result<Connection> {
        let conn = Rc::new(ConnState {
            function: RefCell::new(Some(function)),
            connected: Cell::new(false),
            once,
            fired: Cell::new(false),
            host,
        });
        // After unload a connection is born disconnected.
        if self.own(lua)?.is_some_and(|s| !s.closed.get()) {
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
            this.disconnect();
            Ok(())
        });
    }
}

impl Connection {
    /// Whether the handler still runs.
    pub(crate) fn connected(&self) -> bool {
        self.conn.live()
    }

    /// Stops the handler; doing it twice is harmless.
    pub(crate) fn disconnect(&self) {
        self.conn.disconnect();
        if let Some(signal) = self.signal.upgrade() {
            signal.conns.borrow_mut().retain(|conn| conn.live());
        }
    }
}

/// How many task slices are queued.
pub(crate) fn pending(lua: &Lua) -> usize {
    scheduler(lua).map_or(0, |s| s.queue.borrow().len())
}

/// The task whose slice runs now, if any. Code in a coroutine the task
/// made runs inside that slice, so it gets the task too.
pub(crate) fn current(lua: &Lua) -> Option<Thread> {
    scheduler(lua).ok()?.current.borrow().clone()
}

/// The entry the next queued slice runs as: the one its task was begun
/// under by [`start`] or [`queue`], or an event.
pub(crate) fn next_entry(lua: &Lua) -> Entry {
    let Ok(scheduler) = scheduler(lua) else {
        return Entry::Event;
    };
    let queue = scheduler.queue.borrow();
    let (Some(Delivery::Resume(task, ..)) | Some(Delivery::Begin(task, ..))) = queue.front() else {
        return Entry::Event;
    };
    (scheduler
        .on_error
        .raw_get::<Option<UserDataRef<Hook>>>(task))
    .ok()
    .flatten()
    .map_or(Entry::Event, |hook| hook.entry)
}

/// The name the next slice is profiled under: the signal whose firing
/// started its task, so every slice of a handler counts under one name,
/// or the name a task [`start`] began was given; `None` for an unnamed
/// signal or an empty queue.
pub(crate) fn next_name(lua: &Lua) -> Option<Rc<str>> {
    let scheduler = scheduler(lua).ok()?;
    let queue = scheduler.queue.borrow();
    match queue.front()? {
        Delivery::Start(.., name) | Delivery::Begin(.., name) => name.clone(),
        Delivery::Resume(task, park, _) => {
            let parked = scheduler.parked.borrow();
            let (number, name) = parked.get(&task.to_pointer())?;
            if number == park { name.clone() } else { None }
        }
    }
}

/// Whether the next slice is a host handler's first one
/// ([`Signal::connect_host`]), which the profile keeps as host work.
pub(crate) fn next_host(lua: &Lua) -> bool {
    scheduler(lua).is_ok_and(|scheduler| {
        matches!(
            scheduler.queue.borrow().front(),
            Some(Delivery::Start(conn, ..)) if conn.host.is_some()
        )
    })
}

/// Runs the next queued task slice. The caller sets the budget:
/// [`Vm::deliver`](super::Vm::deliver) runs each slice as the entry
/// [`next_entry`] gives.
pub(crate) fn step(lua: &Lua) -> mlua::Result<Slice> {
    let scheduler = scheduler(lua)?;
    let Some(delivery) = scheduler.queue.borrow_mut().pop_front() else {
        return Ok(Slice::Empty);
    };
    let (task, resuming, args, name) = match delivery {
        Delivery::Start(conn, function, args, name) => {
            if !conn.connected.get() {
                return Ok(Slice::Skipped);
            }
            (lua.create_thread(function)?, false, args, name)
        }
        Delivery::Resume(task, park, args) => {
            // Skip it unless it is still parked for this firing: the
            // plugin may have resumed or closed it since. A closed task
            // leaves its park here too.
            let ptr = task.to_pointer();
            let name = {
                let mut parked = scheduler.parked.borrow_mut();
                if parked.get(&ptr).map(|p| p.0) != Some(park) {
                    return Ok(Slice::Skipped);
                }
                parked.remove(&ptr).and_then(|(_, name)| name)
            };
            if task.status() != ThreadStatus::Resumable {
                return Ok(Slice::Skipped);
            }
            (task, true, args, name)
        }
        Delivery::Begin(task, args, name) => {
            // Nothing outside H7 holds the task before it starts, but a
            // task that cannot start still answers its caller.
            if task.status() != ThreadStatus::Resumable {
                if let Some(on_error) = scheduler.take_hook(&task) {
                    on_error(&dropped());
                }
                return Ok(Slice::Skipped);
            }
            (task, false, args, name)
        }
    };
    slice(&scheduler, task, resuming, args, name)?;
    Ok(Slice::Ran)
}

/// Starts `task` as a new task and runs its first slice now, inside the
/// caller's entry; if it waits, a later firing resumes it, and that slice
/// runs as `entry` too. For a call from another VM, whose every slice
/// runs under the call budget. Its later slices are profiled under
/// `name` (`p.Bump`).
/// `on_error` runs if a slice of the task fails, or if the task is
/// dropped while it waits (its signal is closed or gone); it is dropped
/// unrun when the task returns, or when the VM unloads with the task
/// parked.
#[allow(dead_code, reason = "used by exports, Plan 10 Task 11")]
pub(crate) fn start(
    lua: &Lua,
    task: Thread,
    args: MultiValue,
    entry: Entry,
    name: Option<Rc<str>>,
    on_error: OnError,
) -> mlua::Result<()> {
    let scheduler = scheduler(lua)?;
    if scheduler.closed.get() {
        return Ok(());
    }
    let hook = Hook {
        on_error: RefCell::new(Some(on_error)),
        entry,
    };
    scheduler.on_error.raw_set(&task, hook)?;
    slice(&scheduler, task, false, args.into_vec(), name)
}

/// [`start`], deferred: the task's first slice runs at the next
/// [`Vm::deliver`](super::Vm::deliver), not now, and it and every later
/// slice run as `entry`. For a call from another VM, which must not run
/// inside the host code that received it. `on_error` runs as for
/// [`start`]; it is dropped unrun if the VM is unloaded first, and
/// nothing is queued once it is.
pub(crate) fn queue(
    lua: &Lua,
    task: Thread,
    args: MultiValue,
    entry: Entry,
    name: Option<Rc<str>>,
    on_error: OnError,
) -> mlua::Result<()> {
    let scheduler = scheduler(lua)?;
    if scheduler.closed.get() {
        return Ok(());
    }
    let hook = Hook {
        on_error: RefCell::new(Some(on_error)),
        entry,
    };
    scheduler.on_error.raw_set(&task, hook)?;
    (scheduler.queue.borrow_mut()).push_back(Delivery::Begin(task, args.into_vec(), name));
    Ok(())
}

/// Drops `task`, a task [`start`] or [`queue`] began: queued or parked,
/// it never runs again, and its `on_error` is dropped unrun. For a task
/// its caller gave up on (a tool call past its timeout). It must not be
/// the task that runs now.
pub(crate) fn abandon(lua: &Lua, task: &Thread) -> mlua::Result<()> {
    let scheduler = scheduler(lua)?;
    let ptr = task.to_pointer();
    scheduler.parked.borrow_mut().remove(&ptr);
    scheduler.queue.borrow_mut().retain(|d| match d {
        Delivery::Begin(t, ..) | Delivery::Resume(t, ..) => t.to_pointer() != ptr,
        Delivery::Start(..) => true,
    });
    drop(scheduler.take_hook(task));
    Ok(())
}

/// Runs one slice of `task`, then parks it under `name` if it waited.
fn slice(
    scheduler: &Scheduler,
    task: Thread,
    resuming: bool,
    args: Vec<Value>,
    name: Option<Rc<str>>,
) -> mlua::Result<()> {
    let outer = scheduler.current.replace(Some(task.clone()));
    scheduler.resuming.set(resuming);
    let out = task.resume::<MultiValue>(MultiValue::from_vec(args));
    scheduler.resuming.set(false);
    *scheduler.current.borrow_mut() = outer;
    let mut dropped = false;
    let out = out.and_then(|out| {
        if task.status() == ThreadStatus::Resumable {
            match park(scheduler, &task, &out, name) {
                Parked::Yes => {}
                Parked::Dropped => dropped = true,
                Parked::Bad => {
                    return Err(thrown(
                        NOT_ASYNC,
                        "a task may yield only by waiting (Signal:Wait or a Future)",
                    ));
                }
            }
        }
        Ok(())
    });
    let ended = match &out {
        Err(_) => true,
        Ok(()) => dropped || task.status() != ThreadStatus::Resumable,
    };
    if ended && let Some(on_error) = scheduler.take_hook(&task) {
        match &out {
            Err(err) => on_error(err),
            Ok(()) if dropped => on_error(&self::dropped()),
            Ok(()) => {}
        }
    }
    out
}

/// What [`park`] made of a yield.
enum Parked {
    /// Parked on its signal.
    Yes,
    /// It waited on a signal that is gone, which never fires: the task is
    /// dropped.
    Dropped,
    /// Not a yield of its own unused ticket.
    Bad,
}

/// Parks `task` under `name` if it yielded `out`, its own unused
/// [`Ticket`], and only that.
fn park(scheduler: &Scheduler, task: &Thread, out: &MultiValue, name: Option<Rc<str>>) -> Parked {
    let (1, Some(Value::UserData(ticket))) = (out.len(), out.front()) else {
        return Parked::Bad;
    };
    let Ok(ticket) = ticket.borrow::<Ticket>() else {
        return Parked::Bad;
    };
    if ticket.task != task.to_pointer() || ticket.used.replace(true) {
        return Parked::Bad;
    }
    let Some(signal) = ticket.signal.upgrade() else {
        return Parked::Dropped;
    };
    let park = scheduler.next_park.get() + 1;
    scheduler.next_park.set(park);
    (scheduler.parked.borrow_mut()).insert(task.to_pointer(), (park, name));
    let parked = scheduler.parked.borrow();
    let mut waiters = signal.waiters.borrow_mut();
    // Drop the tasks that are no longer parked here.
    waiters.retain(|(t, p)| parked.get(&t.to_pointer()).map(|q| q.0) == Some(*p));
    waiters.push((task.clone(), park));
    Parked::Yes
}

/// How many tasks are parked.
#[cfg(test)]
fn parked(lua: &Lua) -> usize {
    scheduler(lua).map_or(0, |s| s.parked.borrow().len())
}

/// Runs queued task slices, and the ones they queue, until none is left,
/// all inside the caller's entry: for test harnesses (H7Test's `Fire`).
/// Fails if more than [`MAX_DELIVERIES`] run.
pub fn drain(lua: &Lua) -> mlua::Result<()> {
    for _ in 0..MAX_DELIVERIES {
        if step(lua)? == Slice::Empty {
            return Ok(());
        }
    }
    if pending(lua) == 0 {
        return Ok(());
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
    scheduler.parked.borrow_mut().clear();
    let hooks: Vec<AnyUserData> = (scheduler.on_error.pairs::<Value, AnyUserData>())
        .filter_map(Result::ok)
        .map(|(_, hook)| hook)
        .collect();
    let _ = scheduler.on_error.clear();
    for hook in hooks {
        if let Ok(hook) = hook.borrow::<Hook>() {
            drop(hook.on_error.borrow_mut().take());
        }
    }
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
        assert_eq!(step(&lua).unwrap(), Slice::Empty);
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
    fn a_closed_waiting_task_leaves_no_park_behind() {
        let lua = lua();
        let a = Signal::new(&lua).unwrap();
        let b = Signal::new(&lua).unwrap();
        lua.globals().set("a", a.clone()).unwrap();
        lua.globals().set("b", b.clone()).unwrap();
        lua.load("a:Connect(function() task = coroutine.running() b:Wait() end)")
            .exec()
            .unwrap();
        a.fire(&lua, ()).unwrap();
        assert_eq!(step(&lua).unwrap(), Slice::Ran);
        assert_eq!(parked(&lua), 1);
        lua.load("coroutine.close(task)").exec().unwrap();
        b.fire(&lua, ()).unwrap();
        assert_eq!(step(&lua).unwrap(), Slice::Skipped);
        assert_eq!(parked(&lua), 0);
    }

    #[test]
    fn a_started_task_dropped_while_waiting_runs_its_on_error() {
        let lua = lua();
        let a = Signal::new(&lua).unwrap();
        lua.globals().set("a", a.clone()).unwrap();
        let f: Function = lua.load("return function() a:Wait() end").eval().unwrap();
        let task = lua.create_thread(f).unwrap();
        let ran = Rc::new(RefCell::new(None));
        let mine = Rc::clone(&ran);
        let on_error: OnError = Box::new(move |err| *mine.borrow_mut() = Some(err.to_string()));
        start(&lua, task, MultiValue::new(), Entry::Call, None, on_error).unwrap();
        assert_eq!(next_entry(&lua), Entry::Event);
        assert_eq!(parked(&lua), 1);
        assert!(ran.borrow().is_none());
        // A destroyed value closes its signal: the task is dropped.
        a.close();
        assert_eq!(parked(&lua), 0);
        assert!(
            ran.borrow()
                .as_deref()
                .is_some_and(|e| e.contains("dropped"))
        );
        assert_eq!(Rc::strong_count(&ran), 1);
    }

    #[test]
    fn a_started_task_keeps_its_entry_when_it_resumes() {
        let lua = lua();
        let a = Signal::new(&lua).unwrap();
        lua.globals().set("a", a.clone()).unwrap();
        lua.load("a:Connect(function() end)").exec().unwrap();
        let f: Function = lua.load("return function() a:Wait() end").eval().unwrap();
        let task = lua.create_thread(f).unwrap();
        let name = Some(Rc::from("p.Work"));
        start(
            &lua,
            task,
            MultiValue::new(),
            Entry::Call,
            name,
            Box::new(|_| {}),
        )
        .unwrap();
        a.fire(&lua, ()).unwrap();
        // The handler is an event; the started task resumes as a call,
        // under the name it was started with.
        assert_eq!(next_entry(&lua), Entry::Event);
        assert_eq!(next_name(&lua), None);
        assert_eq!(step(&lua).unwrap(), Slice::Ran);
        assert_eq!(next_entry(&lua), Entry::Call);
        assert_eq!(next_name(&lua).as_deref(), Some("p.Work"));
        assert_eq!(step(&lua).unwrap(), Slice::Ran);
        assert_eq!(next_entry(&lua), Entry::Event);
    }

    #[test]
    fn a_queued_task_runs_at_the_next_delivery_as_its_entry() {
        let lua = lua();
        let f: Function = lua.load("return function(x) ran = x end").eval().unwrap();
        let task = lua.create_thread(f).unwrap();
        let name = Some(Rc::from("export:F"));
        let args = (7).into_lua_multi(&lua).unwrap();
        queue(&lua, task, args, Entry::Call, name, Box::new(|_| {})).unwrap();
        let ran: Value = lua.globals().get("ran").unwrap();
        assert_eq!(ran, Value::Nil, "nothing runs before the delivery");
        assert_eq!(pending(&lua), 1);
        assert_eq!(next_entry(&lua), Entry::Call);
        assert_eq!(next_name(&lua).as_deref(), Some("export:F"));
        assert!(!next_host(&lua));
        assert_eq!(step(&lua).unwrap(), Slice::Ran);
        let ran: i64 = lua.globals().get("ran").unwrap();
        assert_eq!(ran, 7);
        assert_eq!(next_entry(&lua), Entry::Event);
    }

    #[test]
    fn a_queued_task_runs_its_on_error_when_it_fails_or_is_dropped() {
        let lua = lua();
        let a = Signal::new(&lua).unwrap();
        lua.globals().set("a", a.clone()).unwrap();
        let seen = Rc::new(RefCell::new(Vec::new()));
        for source in [
            "return function() error('boom') end",
            "return function() a:Wait() end",
        ] {
            let f: Function = lua.load(source).eval().unwrap();
            let task = lua.create_thread(f).unwrap();
            let mine = Rc::clone(&seen);
            let on_error: OnError = Box::new(move |err| mine.borrow_mut().push(err.to_string()));
            queue(&lua, task, MultiValue::new(), Entry::Call, None, on_error).unwrap();
        }
        assert!(step(&lua).is_err());
        assert_eq!(step(&lua).unwrap(), Slice::Ran);
        assert_eq!(parked(&lua), 1);
        a.close();
        let seen = seen.borrow();
        assert_eq!(seen.len(), 2, "{seen:?}");
        assert!(seen[0].contains("boom"));
        assert!(seen[1].contains("dropped"));
    }

    #[test]
    fn an_abandoned_task_never_runs_again_and_skips_its_on_error() {
        let lua = lua();
        let a = Signal::new(&lua).unwrap();
        lua.globals().set("a", a.clone()).unwrap();
        let seen = Rc::new(RefCell::new(Vec::new()));
        let mut tasks = Vec::new();
        for source in [
            "return function() a:Wait() ran = 'waiter' end",
            "return function() ran = 'queued' end",
        ] {
            let f: Function = lua.load(source).eval().unwrap();
            let task = lua.create_thread(f).unwrap();
            let mine = Rc::clone(&seen);
            let on_error: OnError = Box::new(move |err| mine.borrow_mut().push(err.to_string()));
            tasks.push(task.clone());
            queue(&lua, task, MultiValue::new(), Entry::Call, None, on_error).unwrap();
            if tasks.len() == 1 {
                assert_eq!(step(&lua).unwrap(), Slice::Ran);
                assert_eq!(parked(&lua), 1);
            }
        }
        // One waits, one is queued: both are dropped.
        for task in &tasks {
            abandon(&lua, task).unwrap();
        }
        assert_eq!(parked(&lua), 0);
        assert_eq!(pending(&lua), 0);
        a.fire(&lua, ()).unwrap();
        drain(&lua).unwrap();
        a.close();
        let ran: Value = lua.globals().get("ran").unwrap();
        assert_eq!(ran, Value::Nil);
        assert!(seen.borrow().is_empty(), "{:?}", seen.borrow());
    }

    #[test]
    fn nothing_is_queued_after_unload() {
        let lua = lua();
        unload(&lua);
        let f: Function = lua.load("return function() end").eval().unwrap();
        let task = lua.create_thread(f).unwrap();
        queue(
            &lua,
            task,
            MultiValue::new(),
            Entry::Call,
            None,
            Box::new(|_| {}),
        )
        .unwrap();
        assert_eq!(pending(&lua), 0);
    }

    #[test]
    fn a_signal_works_only_in_its_own_vm() {
        let one = lua();
        let other = lua();
        let a = Signal::new(&one).unwrap();
        let b = Signal::new(&other).unwrap();
        assert!(a.fire(&other, ()).is_err());
        other.globals().set("a", a.clone()).unwrap();
        other.globals().set("b", b.clone()).unwrap();
        other
            .load("b:Connect(function() a:Wait() end)")
            .exec()
            .unwrap();
        // Waiting on it from the other VM fails and parks nothing.
        b.fire(&other, ()).unwrap();
        assert!(step(&other).is_err());
        assert_eq!(parked(&other), 0);
        drop(one);
        // Its VM is gone: firing does nothing, and waiting fails.
        a.fire(&other, ()).unwrap();
        assert_eq!(pending(&other), 0);
        b.fire(&other, ()).unwrap();
        assert!(step(&other).is_err());
        assert_eq!(parked(&other), 0);
    }

    #[test]
    fn a_signal_has_no_other_fields() {
        let lua = lua();
        lua.globals().set("a", Signal::new(&lua).unwrap()).unwrap();
        let nothing: Value = lua.load("return a.Fire").eval().unwrap();
        assert_eq!(nothing, Value::Nil);
    }
}
