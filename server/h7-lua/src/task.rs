//! Tasks and futures.
//!
//! Every entry point H7 calls (an event handler, key, command, timer, a
//! callback, `h7.spawn`) runs as a **task**: a Luau thread. If it returns,
//! it is done. If it waits on a [`Future`](LuaFuture) with `:await()`, it
//! yields and is parked until that future has a result, then resumed
//! with it. Waiting is the only way a task yields; anything else that
//! yields it is an error.
//!
//! Futures are separate from tasks: many tasks may wait on one future, in
//! the order they started waiting, and `:on_done(fn)` runs `fn` as a task
//! of its own. A result arriving for a future that already has one (it was
//! cancelled, or it ran out of time) is dropped.
//!
//! Each slice of a task has the budget of its kind, as every entry point
//! always had. A parked task has a wall-clock cap ([`WALL`]): past it, it
//! is dropped and its future gets `h7/deadline_exceeded`. A reload drops
//! every task, and turning a plugin off drops its own.
//!
//! What a task resumes, or a callback a resolved future runs, is queued
//! and run when the entry point that caused it returns: no task ever runs
//! inside another.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use h7_core::Session;
use mlua::{
    Function, Lua, MultiValue, Table, Thread, UserData, UserDataFields, UserDataMethods,
    UserDataRef, Value,
};

use crate::error::{Code, H7Error, throw};
use crate::{Entry, PluginId, Registry};

/// How long a task may live, parked or not, before it is dropped.
pub const WALL: Duration = Duration::from_secs(60);
/// The most tasks one plugin has at once (`h7.spawn` past it gives
/// `h7/too_many`).
pub const MAX_TASKS: usize = 32;
/// The most tasks one plugin may have parked; one more is dropped with an
/// error (an event handler that waits, for every event, never stacks up).
pub const MAX_PARKED: usize = 256;

/// The state of the registry an entry point restores each time it runs:
/// the session it is about, the one it may drive, its window, its list
/// row, and the session of `h7.with` around it.
#[derive(Clone, Default)]
pub(crate) struct EntryCtx {
    /// The load counter when this task or callback was registered.
    pub load_number: u64,
    pub session: Option<Session>,
    pub own: Option<Session>,
    pub window: Option<u64>,
    pub row: Option<String>,
    pub within: Option<(Session, String)>,
    /// The depth of the bus event it handles, or that the entry point
    /// that made it handled (0: none).
    pub depth: u32,
}

/// A task: an entry point's thread, parked or about to run.
pub(crate) struct Task {
    pub owner: Rc<PluginId>,
    pub script: String,
    pub thread: Thread,
    pub ctx: EntryCtx,
    pub entry: Entry,
    /// Dropped past this.
    pub wall: Instant,
    /// The future its end resolves (`h7.spawn`).
    pub future: Option<Rc<RefCell<FutureState>>>,
}

/// A callback `:on_done` registered, with who registered it.
pub(crate) struct DoneCall {
    pub function: Function,
    pub owner: Rc<PluginId>,
    pub script: String,
    pub ctx: EntryCtx,
}

/// A future's result and who waits for it.
pub(crate) struct FutureState {
    /// `(value, error)`: one of them is nil.
    pub result: Option<(Value, Value)>,
    /// Parked tasks, in the order they started waiting.
    pub waiters: Vec<u64>,
    pub on_done: Vec<DoneCall>,
    /// The task whose end resolves it (`h7.spawn`): cancelling it drops
    /// that task.
    pub task: Option<u64>,
}

/// What runs when the entry point under way returns.
pub(crate) enum Ready {
    /// A spawned task's first slice.
    Start(u64),
    /// A parked task, with its future's result.
    Resume(u64, Value, Value),
    /// A callback, with its arguments: an `:on_done` callback gets the
    /// result; another (a pick's, a model call's, a run's) also gets a
    /// fresh `ctx` (`true`).
    Call(DoneCall, Vec<Value>, bool),
}

/// A future as Lua sees it.
pub(crate) struct LuaFuture {
    pub state: Rc<RefCell<FutureState>>,
    pub registry: Rc<RefCell<Registry>>,
}

impl FutureState {
    pub fn new() -> Rc<RefCell<FutureState>> {
        Rc::new(RefCell::new(FutureState {
            result: None,
            waiters: Vec::new(),
            on_done: Vec::new(),
            task: None,
        }))
    }
}

/// Gives `state` its result, unless it has one: its waiters and
/// callbacks are queued, in order. False if it already had one.
pub(crate) fn resolve(
    registry: &mut Registry,
    state: &Rc<RefCell<FutureState>>,
    value: Value,
    error: Value,
) -> bool {
    let mut s = state.borrow_mut();
    if s.result.is_some() {
        return false;
    }
    s.result = Some((value.clone(), error.clone()));
    for task in std::mem::take(&mut s.waiters) {
        registry
            .ready
            .push_back(Ready::Resume(task, value.clone(), error.clone()));
    }
    for call in std::mem::take(&mut s.on_done) {
        registry
            .ready
            .push_back(Ready::Call(call, vec![value.clone(), error.clone()], false));
    }
    true
}

/// `(nil, error)` as Lua values.
pub(crate) fn failure(lua: &Lua, error: &H7Error) -> mlua::Result<(Value, Value)> {
    Ok((Value::Nil, Value::Table(error.to_lua(lua)?)))
}

/// Resolves `state` with `error` and drops the task it was spawned for.
pub(crate) fn cancel_with(
    lua: &Lua,
    registry: &Rc<RefCell<Registry>>,
    state: &Rc<RefCell<FutureState>>,
    error: &H7Error,
) -> mlua::Result<()> {
    let (value, error) = failure(lua, error)?;
    let mut r = registry.borrow_mut();
    if resolve(&mut r, state, value, error) {
        let task = state.borrow_mut().task.take();
        if let Some(task) = task {
            r.tasks.remove(&task);
        }
    }
    Ok(())
}

const AWAIT: &str = "h7.task.await";
const TOKEN: &str = "h7.task.token";

/// The value an `:await()` yields with: a private table, so a task that
/// yields anything else is told it may not.
pub(crate) fn token(lua: &Lua) -> mlua::Result<Table> {
    if let Some(token) = lua.named_registry_value::<Option<Table>>(TOKEN)? {
        return Ok(token);
    }
    let token = lua.create_table()?;
    token.set_readonly(true);
    lua.set_named_registry_value(TOKEN, &token)?;
    Ok(token)
}

/// Whether `values` (what a task yielded) are an `:await()`'s.
pub(crate) fn is_await(lua: &Lua, values: &MultiValue) -> bool {
    match (values.front(), token(lua)) {
        (Some(Value::Table(t)), Ok(token)) => t.to_pointer() == token.to_pointer(),
        _ => false,
    }
}

/// The Lua `await`: it asks Rust whether the future is done (and parks
/// the task with it if not), then yields with the token. What the task
/// is resumed with, `(value, error)`, is what `await` returns.
fn await_function(lua: &Lua) -> mlua::Result<Function> {
    if let Some(f) = lua.named_registry_value::<Option<Function>>(AWAIT)? {
        return Ok(f);
    }
    let prep = lua.create_function(
        |_, (future, yieldable, running): (UserDataRef<LuaFuture>, bool, Option<Thread>)| {
            prepare(&future, yieldable, running.as_ref())
        },
    )?;
    // Only H7 resumes a waiting task: one resumed by other code (a plugin
    // that kept its coroutine and called coroutine.resume) stops here.
    let check = lua.create_function(
        |_, (future, running): (UserDataRef<LuaFuture>, Option<Thread>)| {
            let r = future.registry.borrow();
            let ours = match (&r.current_task, &running) {
                (Some((_, thread, _)), Some(running)) => {
                    thread.to_pointer() == running.to_pointer() && r.resuming
                }
                _ => false,
            };
            if ours {
                Ok(())
            } else {
                Err(throw(
                    Code::NotAsync,
                    "a waiting task was resumed by something other than H7",
                ))
            }
        },
    )?;
    let f: Function = lua
        .load(
            r#"local prep, check, token = ...
local yield, isyieldable, running = coroutine.yield, coroutine.isyieldable, coroutine.running
return function(self)
  local ready, value, err = prep(self, isyieldable(), (running()))
  if ready then return value, err end
  local v, e = yield(token)
  check(self, (running()))
  return v, e
end"#,
        )
        .set_name("=h7")
        .call((prep, check, token(lua)?))?;
    lua.set_named_registry_value(AWAIT, &f)?;
    Ok(f)
}

/// `:await()`'s check: `(true, value, error)` when the future is done;
/// else the running task waits on it, `(false)`.
fn prepare(
    future: &LuaFuture,
    yieldable: bool,
    running: Option<&Thread>,
) -> mlua::Result<(bool, Value, Value)> {
    if let Some((value, error)) = &future.state.borrow().result {
        return Ok((true, value.clone(), error.clone()));
    }
    let r = future.registry.borrow();
    let (Some((task, thread, _)), Some(running)) = (&r.current_task, running) else {
        return Err(throw(
            Code::NotAsync,
            "cannot wait on a future while a file loads or inside an approvals hook or an exported function. Use :on_done instead",
        ));
    };
    if thread.to_pointer() != running.to_pointer() {
        return Err(throw(
            Code::NotAsync,
            "await works only in the task H7 started, not in a coroutine of your own",
        ));
    }
    if !yieldable {
        return Err(throw(
            Code::NotAsync,
            "cannot wait on a future inside an exported function, table.sort, a metamethod, h7.with, h7.window or another synchronous call",
        ));
    }
    let task = *task;
    drop(r);
    future.state.borrow_mut().waiters.push(task);
    Ok((false, Value::Nil, Value::Nil))
}

impl UserData for LuaFuture {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_function_get("await", |lua, _| await_function(lua));
    }

    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("done", |_, this, ()| {
            Ok(this.state.borrow().result.is_some())
        });
        methods.add_method("cancel", |lua, this, ()| {
            let error = H7Error::new(Code::Cancelled, "the future was cancelled");
            cancel_with(lua, &this.registry, &this.state, &error)
        });
        methods.add_method("on_done", |_, this, function: Function| {
            let mut r = this.registry.borrow_mut();
            let (owner, script) = match &r.acting {
                Some(acting) => (Rc::clone(acting), crate::api::script_of(&r, acting)),
                None => {
                    return Err(throw(
                        Code::NotAsync,
                        "on_done works only while a plugin runs",
                    ));
                }
            };
            let call = DoneCall {
                function,
                owner,
                script,
                ctx: r.entry_ctx(),
            };
            let done = this.state.borrow().result.clone();
            match done {
                Some((value, error)) => {
                    r.ready
                        .push_back(Ready::Call(call, vec![value, error], false))
                }
                None => this.state.borrow_mut().on_done.push(call),
            }
            Ok(())
        });
        methods.add_meta_method(mlua::MetaMethod::ToString, |_, this, ()| {
            Ok(match this.state.borrow().result {
                Some(_) => "future (done)",
                None => "future (waiting)",
            })
        });
    }
}

impl Registry {
    /// The entry state now, for a task or callback started from here.
    pub(crate) fn entry_ctx(&self) -> EntryCtx {
        EntryCtx {
            load_number: self.load_number,
            session: self.session.clone(),
            own: self.own.clone(),
            window: self.window,
            row: self.row.clone(),
            within: self
                .within
                .as_ref()
                .map(|(session, to)| (session.clone(), to.clone())),
            depth: self.bus_depth,
        }
    }

    /// Notes a pending future of plugin `id`: turning the plugin off
    /// cancels it.
    pub(crate) fn track(&mut self, id: &Rc<PluginId>, state: &Rc<RefCell<FutureState>>) {
        self.pending
            .retain(|(_, f)| f.upgrade().is_some_and(|f| f.borrow().result.is_none()));
        self.pending.push((Rc::clone(id), Rc::downgrade(state)));
    }

    /// The pending futures of plugin `id`, forgotten here.
    pub(crate) fn take_pending(&mut self, id: &PluginId) -> Vec<Rc<RefCell<FutureState>>> {
        let mut mine = Vec::new();
        self.pending.retain(|(owner, f)| {
            if **owner != *id {
                return true;
            }
            if let Some(f) = f.upgrade() {
                mine.push(f);
            }
            false
        });
        mine
    }

    /// Queue a spawned task or the test driver that runs an `it` body.
    pub(crate) fn start_task(
        &mut self,
        lua: &Lua,
        owner: Rc<PluginId>,
        script: String,
        function: Function,
        state: Rc<RefCell<FutureState>>,
    ) -> mlua::Result<u64> {
        let thread = lua.create_thread(function)?;
        let id = self.next_task_id();
        state.borrow_mut().task = Some(id);
        self.track(&owner, &state);
        let task = Task {
            owner,
            script,
            thread,
            ctx: self.entry_ctx(),
            entry: Entry::Call,
            wall: self.now() + WALL,
            future: Some(state),
        };
        self.tasks.insert(id, task);
        self.ready.push_back(Ready::Start(id));
        Ok(id)
    }

    /// How many tasks plugin `id` has, excluding the test driver.
    pub(crate) fn tasks_of(&self, id: &PluginId) -> usize {
        let driver = self.test_driver();
        self.tasks
            .iter()
            .filter(|(key, t)| Some(**key) != driver && *t.owner == *id)
            .count()
    }

    pub(crate) fn next_task_id(&mut self) -> u64 {
        self.next_task += 1;
        self.next_task
    }
}
