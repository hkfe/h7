//! Tasks (apis/tasks, design spec 5.4): timers and tasks for one plugin's
//! VM, ported from h7-lua's `task.rs` to the v2 surface.
//!
//! Every callback (a timer's, a spawned function, a `Then`) runs as a
//! task: a Luau thread. `Future:Await` is the only way a task yields; it
//! parks the task until the future has a result. Nothing runs inside the
//! call that asked for it: timers, spawns and resumed tasks wait for
//! [`TasksService::pump`], which the VM runtime calls when an entry
//! returns and when the next timer or wall cap is due. The runtime owns
//! the per-slice budgets (M3.1).
//!
//! A parked task lives in the VM's book, not in the future it waits on
//! (the future only holds its id), so the book can count it, cap it
//! ([`MAX_PARKED`]) and drop it past its wall cap ([`WALL_MS`]) or when
//! its future is cancelled.
//!
//! A spawned task's error is the plugin's to handle when it awaits the
//! task's future or gives it a `Then`: such a failure goes to
//! [`Pump::handled`] (logged, not counted against the plugin). One that
//! nothing observed by the end of the next pump goes to [`Pump::failed`],
//! as does every error of a timer, a `Then` or a handler, which nothing
//! else can see.
//!
//! The state lives in the VM (its app data), so dropping the VM drops
//! every timer and task of the plugin. The host itself only holds the
//! clock.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::rc::Rc;
use std::sync::Arc;

use mlua::{
    Function, Lua, MultiValue, Thread, UserData, UserDataFields, UserDataMethods, UserDataRef,
    Value,
};

use mlua::thread::ThreadStatus;

use h7_api::rt::overran;

use super::api::{Grant, TasksHost, bad_argument, thrown};
use super::{Clock, error_value, leading_code};

/// The shortest `Every`.
pub const MIN_EVERY_MS: u64 = 250;
/// The longest wait (a day). A task still ends at [`WALL_MS`], so a
/// longer `Sleep` can only be awaited by `Then`; waits past the wall cap
/// belong in `Every` or `Delay`.
pub const MAX_DELAY_MS: u64 = 86_400_000;
/// Timers one plugin holds at once (`Delay`, `Every`, a pending `Debounce`).
pub const MAX_TIMERS: usize = 64;
/// Pending `Sleep`s one plugin holds at once.
pub const MAX_SLEEPS: usize = 256;
/// Spawned tasks one plugin has at once, queued or parked.
pub const MAX_TASKS: usize = 32;
/// Tasks one plugin has parked at once; one more ends with
/// [`TOO_MANY`].
pub const MAX_PARKED: usize = 256;
/// How long a task may live from its start, parked or not, before it is
/// dropped with [`DEADLINE_EXCEEDED`] (h7-lua's `task.rs` WALL).
pub const WALL_MS: u64 = 60_000;
/// Jobs one pump runs at most, so a `Then` chain cannot spin forever.
const MAX_JOBS: usize = 10_000;

pub const TOO_MANY: &str = "h7/too_many";
pub const CANCELLED: &str = "h7/cancelled";
pub const NOT_ASYNC: &str = "h7/not_async";
pub const DEADLINE_EXCEEDED: &str = "h7/deadline_exceeded";
/// A task's error that did not start with a code.
pub const TASK_FAILED: &str = "h7/task_failed";

type Fut = Rc<RefCell<FutState>>;

#[derive(Default)]
struct FutState {
    /// `(value, error)` once done.
    result: Option<(Value, Value)>,
    cancelled: bool,
    /// The ids of the parked tasks that wait on it, in order.
    waiters: Vec<u64>,
    then: Vec<Function>,
    /// The `Sleep` timer that resolves it, for `Cancel`.
    timer: Option<u64>,
    /// The spawned task that resolves it, for `Cancel`.
    task: Option<u64>,
    /// The task that resolves it was ended by its own wall cap.
    walled: bool,
    /// The plugin awaited it or gave it a `Then`: its failure is handled.
    observed: bool,
}

struct Task {
    id: u64,
    /// When it started, on [`Clock::mono_ms`] (for its wall cap).
    started_ms: u64,
    /// How long it may live from its start: [`WALL_MS`], or a tool
    /// call's budget.
    wall_ms: u64,
    thread: Thread,
    /// The future its result goes to (a spawned task's).
    future: Option<Fut>,
    /// It counts against [`MAX_TASKS`].
    spawned: bool,
}

enum Job {
    Start {
        /// Set for a spawned task (its id is known from `Spawn` on).
        id: Option<u64>,
        function: Function,
        args: Vec<Value>,
        future: Option<Fut>,
        wall_ms: u64,
    },
    Resume {
        task: Task,
        value: Value,
        error: Value,
    },
}

enum Action {
    Call(Function),
    Resolve(Fut),
}

struct Timer {
    /// When it fires, on [`Clock::mono_ms`].
    due: u64,
    every: Option<u64>,
    action: Action,
}

/// One VM's timers and tasks.
#[derive(Default)]
struct Book {
    next: u64,
    timers: BTreeMap<u64, Timer>,
    ready: VecDeque<Job>,
    /// The spawned tasks not yet ended or cancelled (queued, running or
    /// parked); each counts against [`MAX_TASKS`] once.
    spawned: BTreeSet<u64>,
    /// The tasks waiting on a future, by id.
    parked: BTreeMap<u64, Task>,
    /// The task being resumed: the only one that may `Await`.
    running: Option<Thread>,
    /// Pumps run so far.
    pumps: u64,
    /// Spawned tasks that failed before their future was observed, with
    /// the pump they failed in: each waits until the end of the next pump
    /// for an `Await` or `Then`.
    unobserved: Vec<(Fut, mlua::Error, u64)>,
}

impl Book {
    fn count(&self, sleeps: bool) -> usize {
        let is_sleep = |t: &&Timer| matches!(t.action, Action::Resolve(_));
        (self.timers.values())
            .filter(|t| is_sleep(t) == sleeps)
            .count()
    }

    fn add(&mut self, due: u64, every: Option<u64>, action: Action) -> u64 {
        let id = self.id();
        self.timers.insert(id, Timer { due, every, action });
        id
    }

    fn id(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    /// Ends spawned task `id` for good; whether it was still live.
    fn end(&mut self, id: u64) -> bool {
        self.parked.remove(&id);
        self.spawned.remove(&id)
    }
}

fn book(lua: &Lua) -> Rc<RefCell<Book>> {
    if let Some(book) = lua.app_data_ref::<Rc<RefCell<Book>>>() {
        return Rc::clone(&book);
    }
    let book = Rc::new(RefCell::new(Book::default()));
    lua.set_app_data(Rc::clone(&book));
    book
}

/// Gives `fut` its result unless it has one, and queues its waiters and
/// `Then` callbacks, in order.
fn resolve(book: &mut Book, fut: &Fut, value: Value, error: Value) {
    let mut s = fut.borrow_mut();
    if s.result.is_some() {
        return;
    }
    s.result = Some((value.clone(), error.clone()));
    for id in std::mem::take(&mut s.waiters) {
        // A waiter dropped meanwhile (cancelled, past its wall) is gone.
        let Some(task) = book.parked.remove(&id) else {
            continue;
        };
        let (value, error) = (value.clone(), error.clone());
        book.ready.push_back(Job::Resume { task, value, error });
    }
    for function in std::mem::take(&mut s.then) {
        book.ready.push_back(Job::Start {
            id: None,
            function,
            args: vec![value.clone(), error.clone()],
            future: None,
            wall_ms: WALL_MS,
        });
    }
}

/// `ms` as whole milliseconds, within `[min, MAX_DELAY_MS]`.
fn wait_ms(method: &str, ms: f64, min: u64) -> mlua::Result<u64> {
    if !ms.is_finite() {
        return Err(bad_argument(format!("Tasks:{method}: ms is a number")));
    }
    Ok((ms.clamp(0.0, MAX_DELAY_MS as f64) as u64).max(min))
}

/// The text of a task's error, without mlua's wrapping.
fn error_text(err: &mlua::Error) -> String {
    match err {
        mlua::Error::RuntimeError(text) => text.clone(),
        mlua::Error::CallbackError { cause, .. } => error_text(cause),
        other => other.to_string(),
    }
}

/// A future as Lua sees it: `Await`, `Then`, `Cancel`, `State`.
struct FutureHandle(Fut);

/// A timer as Lua sees it: `Remove`, `Next`. The clock turns its due
/// time into server time for `Next`.
struct TimerHandle(u64, Arc<dyn Clock>);

const AWAIT: &str = "h7.tasks.await";
const GUARD: &str = "h7.tasks.guard";
/// The error tables tasks raised, by thread (weak keys), kept by the
/// guard for [`step`].
const RAISED: &str = "h7.tasks.raised";
const TOKEN: &str = "h7.tasks.token";

/// The private value an `Await` yields with.
fn token(lua: &Lua) -> mlua::Result<mlua::Table> {
    if let Some(token) = lua.named_registry_value::<Option<mlua::Table>>(TOKEN)? {
        return Ok(token);
    }
    let token = lua.create_table()?;
    token.set_readonly(true);
    lua.set_named_registry_value(TOKEN, &token)?;
    Ok(token)
}

/// `Future:Await`: done already, its result; else the running task
/// yields with the token and the future, and is resumed with the result.
fn await_function(lua: &Lua) -> mlua::Result<Function> {
    if let Some(f) = lua.named_registry_value::<Option<Function>>(AWAIT)? {
        return Ok(f);
    }
    let poll = lua.create_function(
        |lua, (fut, yieldable): (UserDataRef<FutureHandle>, bool)| {
            let mut s = fut.0.borrow_mut();
            s.observed = true;
            if let Some((value, error)) = &s.result {
                return Ok((true, value.clone(), error.clone()));
            }
            drop(s);
            let book = book(lua);
            let ours = match (&book.borrow().running, lua.current_thread()) {
                (Some(task), current) => task.to_pointer() == current.to_pointer(),
                _ => false,
            };
            if !ours || !yieldable {
                return Err(thrown(
                    NOT_ASYNC,
                    "Await works only in a task H7 runs (a timer, Spawn or Then), not while a file loads or in a coroutine of your own; use Then",
                ));
            }
            Ok((false, Value::Nil, Value::Nil))
        },
    )?;
    // Only a pump may resume a parked task. One the plugin resumes itself
    // (it kept `coroutine.running()`) ends here, with its future failed.
    let check = lua.create_function(|lua, values: MultiValue| {
        let book = book(lua);
        let current = lua.current_thread();
        let ours = (book.borrow().running.as_ref())
            .is_some_and(|task| task.to_pointer() == current.to_pointer());
        if ours {
            return Ok(values);
        }
        const RESUMED: &str = "only H7 may resume a task waiting in Await";
        let failure = thrown(NOT_ASYNC, RESUMED);
        let task = {
            let mut b = book.borrow_mut();
            let id = (b.parked.values())
                .find(|t| t.thread.to_pointer() == current.to_pointer())
                .map(|t| t.id);
            id.and_then(|id| b.parked.remove(&id))
        };
        if let Some(task) = task {
            let error = error_value(lua, NOT_ASYNC, RESUMED, None)?;
            finish(&book, &task, Value::Nil, error);
        }
        Err(failure)
    })?;
    let f: Function = lua
        .load(
            r#"local poll, check, token = ...
local yield, isyieldable = coroutine.yield, coroutine.isyieldable
return function(self)
  local done, value, err = poll(self, isyieldable())
  if done then return value, err end
  return check(yield(token, self))
end"#,
        )
        .set_name("=Tasks")
        .call((poll, check, token(lua)?))?;
    lua.set_named_registry_value(AWAIT, &f)?;
    Ok(f)
}

/// Wraps a task's function so an error table with a string `code` (an
/// `H7Error`) ends the task as the text `"<code>: <message>"`. mlua turns
/// any other table into its address, which loses the code. The table
/// itself is kept in [`RAISED`], so the task's future fails with its
/// message and vars as raised.
fn guard(lua: &Lua, function: Function) -> mlua::Result<Function> {
    let wrap = match lua.named_registry_value::<Option<Function>>(GUARD)? {
        Some(wrap) => wrap,
        None => {
            // `xpcall` is read as the task runs, not passed in: in a v2 VM
            // it is the guarded one (Luau's own underneath, which a task
            // can yield across, so the task can Await).
            let raised = lua.create_table()?;
            let weak = lua.create_table()?;
            weak.set("__mode", "k")?;
            raised.set_metatable(Some(weak))?;
            lua.set_named_registry_value(RAISED, &raised)?;
            let wrap: Function = lua
                .load(
                    r#"local raised = ...
local function handler(e)
  if type(e) == "table" and type(rawget(e, "code")) == "string" then
    raised[coroutine.running()] = e
    local message = rawget(e, "message")
    return rawget(e, "code") .. ": " .. (type(message) == "string" and message or "")
  end
  return e
end
local function finish(ok, ...)
  if ok then return ... end
  error((...), 0)
end
return function(f)
  return function(...)
    return finish(xpcall(f, handler, ...))
  end
end"#,
                )
                .set_name("=Tasks")
                .call(raised)?;
            lua.set_named_registry_value(GUARD, &wrap)?;
            wrap
        }
    };
    wrap.call(function)
}

impl UserData for FutureHandle {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_function_get("Await", |lua, _| await_function(lua));
    }

    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("State", |_, this, ()| {
            let s = this.0.borrow();
            Ok(match &s.result {
                None => "pending",
                Some(_) if s.cancelled => "cancelled",
                Some((_, Value::Nil)) => "done",
                Some(_) => "failed",
            })
        });
        methods.add_method("Cancel", |lua, this, ()| {
            let (timer, task) = {
                let mut s = this.0.borrow_mut();
                if s.result.is_some() {
                    return Ok(());
                }
                s.cancelled = true;
                (s.timer.take(), s.task.take())
            };
            let error = error_value(lua, CANCELLED, "the future was cancelled", None)?;
            let book = book(lua);
            let mut b = book.borrow_mut();
            // The sleep's timer and the spawned task go too, freeing
            // their places. A task cancelled while it runs stops at its
            // next Await.
            if let Some(timer) = timer {
                b.timers.remove(&timer);
            }
            if let Some(task) = task {
                b.end(task);
            }
            resolve(&mut b, &this.0, Value::Nil, error);
            Ok(())
        });
        methods.add_function(
            "Then",
            |lua, (this, function): (mlua::AnyUserData, Function)| {
                let fut = Rc::clone(&this.borrow::<FutureHandle>()?.0);
                fut.borrow_mut().observed = true;
                let done = fut.borrow().result.clone();
                match done {
                    Some((value, error)) => book(lua).borrow_mut().ready.push_back(Job::Start {
                        id: None,
                        function,
                        args: vec![value, error],
                        future: None,
                        wall_ms: WALL_MS,
                    }),
                    None => fut.borrow_mut().then.push(function),
                }
                Ok(this)
            },
        );
    }
}

impl UserData for TimerHandle {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("Remove", |lua, this, ()| {
            book(lua).borrow_mut().timers.remove(&this.0);
            Ok(())
        });
        methods.add_method("Next", |lua, this, ()| {
            let due = book(lua).borrow().timers.get(&this.0).map(|t| t.due);
            let clock = &this.1;
            // Server time: now plus what is left.
            Ok(due.map(|due| {
                let left = due.saturating_sub(clock.mono_ms());
                clock.now_ms().saturating_add(left) as f64
            }))
        });
    }
}

/// What one pump did.
#[derive(Debug, Default)]
pub struct Pump {
    /// Task slices run.
    pub ran: usize,
    /// The errors tasks ended with that nothing handled, for the
    /// runtime's fault book and log; a task dropped past its wall cap ends
    /// with [`DEADLINE_EXCEEDED`].
    pub failed: Vec<mlua::Error>,
    /// The errors of spawned tasks whose future the plugin awaited or gave
    /// a `Then`: the plugin handles them, so they are only logged.
    pub handled: Vec<mlua::Error>,
    /// When to pump next, on [`Clock::mono_ms`]: the next timer or wall
    /// cap, or now when jobs are left over (past [`MAX_JOBS`]).
    pub next_due_ms: Option<u64>,
}

/// The Tasks host.
pub struct TasksService {
    clock: Arc<dyn Clock>,
}

impl TasksService {
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self { clock }
    }

    /// Now on the clock [`Pump::next_due_ms`] is on.
    pub fn mono_ms(&self) -> u64 {
        self.clock.mono_ms()
    }

    /// Drops the parked tasks past their wall cap, fires the timers due
    /// now, then runs every queued task slice (including those the slices
    /// queue) up to a limit, or until one ran past the entry's deadline.
    pub fn pump(&self, lua: &Lua) -> mlua::Result<Pump> {
        let book = book(lua);
        let now = self.clock.mono_ms();
        let mut pump = Pump::default();
        let seq = {
            let mut b = book.borrow_mut();
            b.pumps += 1;
            b.pumps
        };
        let late: Vec<Task> = {
            let mut b = book.borrow_mut();
            let ids: Vec<u64> = (b.parked.values())
                .filter(|t| t.started_ms.saturating_add(t.wall_ms) <= now)
                .map(|t| t.id)
                .collect();
            ids.iter().filter_map(|id| b.parked.remove(id)).collect()
        };
        for task in late {
            let why = past_wall(task.wall_ms);
            let failure = thrown(DEADLINE_EXCEEDED, &why);
            let error = error_value(lua, DEADLINE_EXCEEDED, &why, None)?;
            if let Some(fut) = &task.future {
                fut.borrow_mut().walled = true;
            }
            finish(&book, &task, Value::Nil, error);
            report(&book, &mut pump, &task, failure, seq);
        }
        {
            let mut b = book.borrow_mut();
            let mut due: Vec<(u64, u64)> = (b.timers.iter())
                .filter(|(_, t)| t.due <= now)
                .map(|(id, t)| (t.due, *id))
                .collect();
            due.sort_unstable();
            for (_, id) in due {
                fire(&mut b, id, now);
            }
        }
        // Past the entry's deadline every slice is stopped at once, whatever
        // it does: those left wait for the next pump.
        while pump.ran < MAX_JOBS && !overran(lua) {
            let Some(job) = book.borrow_mut().ready.pop_front() else {
                break;
            };
            let (task, args) = match job {
                Job::Start {
                    id,
                    function,
                    args,
                    future,
                    wall_ms,
                } => {
                    let thread = lua.create_thread(guard(lua, function)?)?;
                    let task = Task {
                        id: id.unwrap_or_else(|| book.borrow_mut().id()),
                        started_ms: now,
                        wall_ms,
                        thread,
                        future,
                        spawned: id.is_some(),
                    };
                    (task, MultiValue::from_iter(args))
                }
                // Closed by the plugin while it waited: it ends here.
                Job::Resume { task, .. } if task.thread.status() != ThreadStatus::Resumable => {
                    const CLOSED: &str = "a task waiting in Await was closed";
                    let failure = thrown(NOT_ASYNC, CLOSED);
                    let error = error_value(lua, NOT_ASYNC, CLOSED, None)?;
                    finish(&book, &task, Value::Nil, error);
                    report(&book, &mut pump, &task, failure, seq);
                    continue;
                }
                Job::Resume { task, value, error } => (task, MultiValue::from_iter([value, error])),
            };
            // A spawned task cancelled before it ran (or resumed) is gone.
            if task.spawned && !book.borrow().spawned.contains(&task.id) {
                continue;
            }
            pump.ran += 1;
            let spawned = (task.spawned).then(|| task.future.clone()).flatten();
            if let Err(err) = step(lua, &book, task, args)? {
                match spawned {
                    Some(fut) => watch(&book, &mut pump, fut, err, seq),
                    None => pump.failed.push(err),
                }
            }
        }
        // A failure from before this pump that nothing observed by now
        // is the plugin's fault.
        let waited = std::mem::take(&mut book.borrow_mut().unobserved);
        for (fut, err, at) in waited {
            if fut.borrow().observed {
                pump.handled.push(err);
            } else if at < seq {
                pump.failed.push(err);
            } else {
                book.borrow_mut().unobserved.push((fut, err, at));
            }
        }
        let b = book.borrow();
        let timers = b.timers.values().map(|t| t.due);
        let walls = (b.parked.values()).map(|t| t.started_ms.saturating_add(t.wall_ms));
        // Jobs left over, or a failure waiting to be observed: pump again
        // now.
        let left = (!b.ready.is_empty() || !b.unobserved.is_empty()).then_some(now);
        pump.next_due_ms = timers.chain(walls).chain(left).min();
        Ok(pump)
    }
}

/// Where the failure of a task that ended outside a slice goes: see
/// [`watch`] for a spawned task's; anything else is a fault.
fn report(book: &Rc<RefCell<Book>>, pump: &mut Pump, task: &Task, err: mlua::Error, seq: u64) {
    match (task.spawned, &task.future) {
        (true, Some(fut)) => watch(book, pump, Rc::clone(fut), err, seq),
        _ => pump.failed.push(err),
    }
}

/// A spawned task failed: handled when the plugin observed its future,
/// else kept until the end of the next pump for an `Await` or `Then`.
fn watch(book: &Rc<RefCell<Book>>, pump: &mut Pump, fut: Fut, err: mlua::Error, seq: u64) {
    if fut.borrow().observed {
        pump.handled.push(err);
    } else {
        book.borrow_mut().unobserved.push((fut, err, seq));
    }
}

/// Why a task past its wall cap ended.
fn past_wall(wall_ms: u64) -> String {
    let secs = wall_ms / 1_000;
    if wall_ms == WALL_MS {
        format!(
            "a task waited past its {secs} s wall cap; for longer waits use Tasks:Every or Tasks:Delay"
        )
    } else {
        format!("a task ran past its {secs} s budget")
    }
}

/// A task H7 started for an entry that answers later (a tool call): its
/// result, once it has one.
pub struct Started(Fut);

impl Started {
    /// `(value, error)` once the task ended; `error` is an `H7Error`
    /// table or nil.
    pub fn result(&self) -> Option<(Value, Value)> {
        self.0.borrow().result.clone()
    }

    /// The task itself ran past its wall cap. A task it awaited that hit
    /// its own cap does not count.
    pub fn timed_out(&self) -> bool {
        self.0.borrow().walled
    }
}

/// Starts `function(args...)` as a task of `lua`'s VM at its next pump,
/// ended with [`DEADLINE_EXCEEDED`] once parked past `wall_ms` from its
/// start. It does not count against [`MAX_TASKS`]: the plugin did not ask
/// for it.
pub fn start(lua: &Lua, function: Function, args: Vec<Value>, wall_ms: u64) -> Started {
    let fut = Fut::default();
    book(lua).borrow_mut().ready.push_back(Job::Start {
        id: None,
        function,
        args,
        future: Some(Rc::clone(&fut)),
        wall_ms,
    });
    Started(fut)
}

/// Runs `function(args...)` as a task of `lua`'s VM at its next pump: a
/// signal's handler, after the code that fired it returned.
pub fn defer(lua: &Lua, function: Function, args: Vec<Value>) {
    book(lua).borrow_mut().ready.push_back(Job::Start {
        id: None,
        function,
        args,
        future: None,
        wall_ms: WALL_MS,
    });
}

/// Fires timer `id`: queues its callback or resolves its sleep, then
/// reschedules a repeating one.
fn fire(book: &mut Book, id: u64, now: u64) {
    let Some(timer) = book.timers.get_mut(&id) else {
        return;
    };
    let action = match &timer.action {
        Action::Call(function) => Action::Call(function.clone()),
        Action::Resolve(fut) => Action::Resolve(Rc::clone(fut)),
    };
    match timer.every {
        // Behind by a period or more (a machine that slept): fire once,
        // then keep the period from now.
        Some(every) => {
            let next = timer.due + every;
            timer.due = if next > now { next } else { now + every };
        }
        None => {
            book.timers.remove(&id);
        }
    }
    match action {
        Action::Call(function) => book.ready.push_back(Job::Start {
            id: None,
            function,
            args: Vec::new(),
            future: None,
            wall_ms: WALL_MS,
        }),
        Action::Resolve(fut) => resolve(book, &fut, Value::Nil, Value::Nil),
    }
}

/// Runs one slice of `task`. The outer error is H7's own; the inner one
/// is the task's, which ends it.
fn step(
    lua: &Lua,
    book: &Rc<RefCell<Book>>,
    task: Task,
    args: MultiValue,
) -> mlua::Result<Result<(), mlua::Error>> {
    book.borrow_mut().running = Some(task.thread.clone());
    let result = task.thread.resume::<MultiValue>(args);
    book.borrow_mut().running = None;
    let failure = match result {
        Ok(values) if task.thread.status() == ThreadStatus::Resumable => {
            let awaited = match (values.front(), values.get(1)) {
                (Some(Value::Table(t)), Some(Value::UserData(fut)))
                    if t.to_pointer() == token(lua)?.to_pointer() =>
                {
                    fut.borrow::<FutureHandle>().ok().map(|f| Rc::clone(&f.0))
                }
                _ => None,
            };
            let mut b = book.borrow_mut();
            match awaited {
                // Cancelled while it ran: it stops here.
                Some(_) if task.spawned && !b.spawned.contains(&task.id) => return Ok(Ok(())),
                Some(_) if b.parked.len() >= MAX_PARKED => thrown(
                    TOO_MANY,
                    format!("a plugin has at most {MAX_PARKED} tasks waiting at once"),
                ),
                Some(fut) => {
                    // Waiters dropped meanwhile (cancelled, past their
                    // wall) go, so a long-pending future does not grow.
                    let mut s = fut.borrow_mut();
                    s.waiters.retain(|id| b.parked.contains_key(id));
                    s.waiters.push(task.id);
                    drop(s);
                    b.parked.insert(task.id, task);
                    return Ok(Ok(()));
                }
                None => thrown(
                    NOT_ASYNC,
                    "a task may only wait through Future:Await, not coroutine.yield",
                ),
            }
        }
        Ok(values) => {
            let value = values.into_iter().next().unwrap_or(Value::Nil);
            finish(book, &task, value, Value::Nil);
            return Ok(Ok(()));
        }
        Err(err) => err,
    };
    let error = failed_with(lua, &task.thread, &failure)?;
    finish(book, &task, Value::Nil, error);
    Ok(Err(failure))
}

/// The `H7Error` a task that ended with `failure` hands its future: the
/// table it raised, when it raised one with a code; else the code its
/// text starts with (or [`TASK_FAILED`]) and the text after it, without
/// the stack traceback. The traceback and all stay in `failure`, for the
/// log.
fn failed_with(lua: &Lua, thread: &Thread, failure: &mlua::Error) -> mlua::Result<Value> {
    let text = error_text(failure);
    let text = text.split("\nstack traceback:").next().unwrap_or_default();
    let Some(code) = leading_code(text) else {
        return error_value(lua, TASK_FAILED, text, None);
    };
    let raised = match lua.named_registry_value::<Option<mlua::Table>>(RAISED)? {
        Some(raised) => {
            let e = raised.raw_get::<Option<mlua::Table>>(thread.clone())?;
            raised.raw_set(thread.clone(), Value::Nil)?;
            e
        }
        None => None,
    };
    let same =
        |e: &mlua::Table| matches!(e.raw_get::<Option<String>>("code"), Ok(Some(c)) if c == code);
    if let Some(e) = raised.filter(same) {
        let message = match e.raw_get::<Value>("message")? {
            Value::String(m) => m.to_str()?.to_string(),
            _ => String::new(),
        };
        let vars = Some(e.raw_get::<Value>("vars")?).filter(|v| !v.is_nil());
        return error_value(lua, code, &message, vars);
    }
    let (_, rest) = text.split_once(':').unwrap_or_default();
    error_value(lua, code, rest.trim_start(), None)
}

/// A future a host settles later, on the VM's thread: work done off the
/// VM (a History read) hands its result back through
/// [`Promise::resolve`] or [`Promise::fail`]. The waiting tasks run at the
/// next [`TasksService::pump`]. Settling a cancelled one does nothing.
pub struct Promise(Fut);

/// A pending future for Lua, and the promise that settles it.
pub fn promise(lua: &Lua) -> mlua::Result<(Value, Promise)> {
    let fut = Fut::default();
    let value = Value::UserData(lua.create_userdata(FutureHandle(Rc::clone(&fut)))?);
    Ok((value, Promise(fut)))
}

impl Promise {
    pub fn resolve(&self, lua: &Lua, value: Value) {
        resolve(&mut book(lua).borrow_mut(), &self.0, value, Value::Nil);
    }

    /// Fails it with the error value `{code, message}`.
    pub fn fail(&self, lua: &Lua, code: &str, message: &str) -> mlua::Result<()> {
        let error = error_value(lua, code, message, None)?;
        resolve(&mut book(lua).borrow_mut(), &self.0, Value::Nil, error);
        Ok(())
    }
}

/// A task ended: its future gets the result, and a spawned one frees its
/// place.
fn finish(book: &Rc<RefCell<Book>>, task: &Task, value: Value, error: Value) {
    let mut b = book.borrow_mut();
    if task.spawned {
        b.end(task.id);
    }
    if let Some(fut) = &task.future {
        resolve(&mut b, fut, value, error);
    }
}

impl TasksService {
    fn timer(
        &self,
        lua: &Lua,
        method: &str,
        due: u64,
        every: Option<u64>,
        function: Function,
    ) -> mlua::Result<Value> {
        let book = book(lua);
        let mut b = book.borrow_mut();
        if b.count(false) >= MAX_TIMERS {
            return Err(thrown(
                TOO_MANY,
                format!(
                    "Tasks:{method}: a plugin holds at most {MAX_TIMERS} timers; Remove one first"
                ),
            ));
        }
        let id = b.add(due, every, Action::Call(function));
        drop(b);
        Ok(Value::UserData(lua.create_userdata(TimerHandle(
            id,
            Arc::clone(&self.clock),
        ))?))
    }
}

impl TasksHost for TasksService {
    fn delay(&self, lua: &Lua, _: &Grant, ms: f64, fn_: Function) -> mlua::Result<Value> {
        let ms = wait_ms("Delay", ms, 0)?;
        self.timer(lua, "Delay", self.clock.mono_ms() + ms, None, fn_)
    }

    fn every(&self, lua: &Lua, _: &Grant, ms: f64, fn_: Function) -> mlua::Result<Value> {
        let ms = wait_ms("Every", ms, MIN_EVERY_MS)?;
        self.timer(lua, "Every", self.clock.mono_ms() + ms, Some(ms), fn_)
    }

    fn spawn(&self, lua: &Lua, _: &Grant, fn_: Function) -> mlua::Result<Value> {
        let book = book(lua);
        let mut b = book.borrow_mut();
        if b.spawned.len() >= MAX_TASKS {
            return Err(thrown(
                TOO_MANY,
                format!("Tasks:Spawn: a plugin runs at most {MAX_TASKS} tasks at once"),
            ));
        }
        let id = b.id();
        b.spawned.insert(id);
        let fut = Fut::default();
        fut.borrow_mut().task = Some(id);
        b.ready.push_back(Job::Start {
            id: Some(id),
            function: fn_,
            args: Vec::new(),
            future: Some(Rc::clone(&fut)),
            wall_ms: WALL_MS,
        });
        drop(b);
        Ok(Value::UserData(lua.create_userdata(FutureHandle(fut))?))
    }

    fn sleep(&self, lua: &Lua, _: &Grant, ms: f64) -> mlua::Result<Value> {
        let ms = wait_ms("Sleep", ms, 0)?;
        let book = book(lua);
        let mut b = book.borrow_mut();
        if b.count(true) >= MAX_SLEEPS {
            return Err(thrown(
                TOO_MANY,
                format!("Tasks:Sleep: a plugin has at most {MAX_SLEEPS} sleeps pending"),
            ));
        }
        let fut = Fut::default();
        let timer = b.add(
            self.clock.mono_ms() + ms,
            None,
            Action::Resolve(Rc::clone(&fut)),
        );
        fut.borrow_mut().timer = Some(timer);
        drop(b);
        Ok(Value::UserData(lua.create_userdata(FutureHandle(fut))?))
    }

    fn debounce(&self, lua: &Lua, _: &Grant, ms: f64, fn_: Function) -> mlua::Result<Function> {
        let ms = wait_ms("Debounce", ms, 0)?;
        let clock = Arc::clone(&self.clock);
        let pending: Rc<Cell<Option<u64>>> = Rc::default();
        lua.create_function(move |lua, ()| {
            let book = book(lua);
            let mut b = book.borrow_mut();
            if let Some(id) = pending.take() {
                b.timers.remove(&id);
            }
            if b.count(false) >= MAX_TIMERS {
                return Err(thrown(
                    TOO_MANY,
                    format!("Tasks:Debounce: a plugin holds at most {MAX_TIMERS} timers"),
                ));
            }
            let id = b.add(clock.mono_ms() + ms, None, Action::Call(fn_.clone()));
            pending.set(Some(id));
            Ok(())
        })
    }

    fn now(&self, _: &Lua, _: &Grant) -> mlua::Result<f64> {
        Ok(self.clock.now_ms() as f64)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use h7_api::rt::{Budgets, Entry, Fault, Vm, VmConfig};

    use super::*;
    use crate::services::FakeClock;

    /// A VM with `Tasks` as `h7:GetService("Tasks")` gives it, and `out`.
    fn vm() -> (Lua, Arc<TasksService>, FakeClock) {
        let lua = Lua::new();
        let (host, clock) = install(&lua);
        (lua, host, clock)
    }

    fn install(lua: &Lua) -> (Arc<TasksService>, FakeClock) {
        let clock = FakeClock::at(1_000);
        let host = Arc::new(TasksService::new(Arc::new(clock.clone())));
        let grant = Arc::new(Grant::new("demo"));
        let t = lua.create_table().unwrap();
        macro_rules! method {
            ($name:literal, $args:ty, |$lua:ident, $h:ident, $g:ident, $a:pat_param| $body:expr) => {{
                let ($h, $g) = (Arc::clone(&host), Arc::clone(&grant));
                let f = lua
                    .create_function(move |$lua, (_this, $a): (Value, $args)| $body)
                    .unwrap();
                t.set($name, f).unwrap();
            }};
        }
        method!("Delay", (f64, Function), |l, h, g, (ms, f)| h
            .delay(l, &g, ms, f));
        method!("Every", (f64, Function), |l, h, g, (ms, f)| h
            .every(l, &g, ms, f));
        method!("Spawn", Function, |l, h, g, f| h.spawn(l, &g, f));
        method!("Sleep", f64, |l, h, g, ms| h.sleep(l, &g, ms));
        method!("Debounce", (f64, Function), |l, h, g, (ms, f)| h
            .debounce(l, &g, ms, f));
        method!("Now", (), |l, h, g, ()| h.now(l, &g));
        lua.globals().set("Tasks", t).unwrap();
        lua.load("out = {}").exec().unwrap();
        (host, clock)
    }

    fn run(lua: &Lua, code: &str) {
        lua.load(code).exec().unwrap();
    }

    fn out<T: mlua::FromLua>(lua: &Lua, code: &str) -> T {
        lua.load(format!("return {code}")).eval().unwrap()
    }

    /// One task that runs too long takes no other with it: those waiting,
    /// and the `Then` that hears of it, run in the next pump.
    #[test]
    fn tasks_left_after_an_overrun_run_in_the_next_pump() {
        let budgets = Budgets {
            event: std::time::Duration::from_millis(20),
            ..Budgets::default()
        };
        let mut vm = Vm::new("demo", VmConfig::new(budgets)).unwrap();
        let host = vm
            .run(Entry::Load, |lua| {
                let (host, _clock) = install(lua);
                run(
                    lua,
                    "Tasks:Spawn(function() while true do end end)
                        :Then(function(_, err) out.err = err.code end)
                     Tasks:Spawn(function() out.other = true end)",
                );
                Ok(host)
            })
            .unwrap();
        let stopped = vm.run(Entry::Event, |lua| host.pump(lua).map(|_| ()));
        assert!(matches!(stopped, Err(Fault::Timeout { .. })), "{stopped:?}");
        vm.run(Entry::Event, |lua| {
            host.pump(lua)?;
            assert!(out::<Option<bool>>(lua, "out.other").is_some());
            assert!(out::<Option<String>>(lua, "out.err").is_some());
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn delay_fires_once_after_its_time() {
        let (lua, host, clock) = vm();
        run(
            &lua,
            "out.n = 0; t = Tasks:Delay(100, function() out.n += 1 end)",
        );
        assert_eq!(out::<f64>(&lua, "t:Next()"), 1_100.0);
        host.pump(&lua).unwrap();
        clock.advance(99);
        assert_eq!(host.pump(&lua).unwrap().next_due_ms, Some(1_100));
        assert_eq!(out::<u32>(&lua, "out.n"), 0);
        clock.advance(1);
        host.pump(&lua).unwrap();
        clock.advance(1_000);
        host.pump(&lua).unwrap();
        assert_eq!(out::<u32>(&lua, "out.n"), 1);
        assert!(out::<Option<f64>>(&lua, "t:Next()").is_none());
    }

    #[test]
    fn every_repeats_no_faster_than_250_ms_until_removed() {
        let (lua, host, clock) = vm();
        run(
            &lua,
            "out.n = 0; t = Tasks:Every(10, function() out.n += 1 end)",
        );
        assert_eq!(out::<f64>(&lua, "t:Next()"), 1_250.0);
        for _ in 0..2 {
            clock.advance(250);
            host.pump(&lua).unwrap();
        }
        assert_eq!(out::<u32>(&lua, "out.n"), 2);
        assert_eq!(out::<f64>(&lua, "t:Next()"), 1_750.0);
        run(&lua, "t:Remove()");
        clock.advance(1_000);
        host.pump(&lua).unwrap();
        assert_eq!(out::<u32>(&lua, "out.n"), 2);
    }

    #[test]
    fn a_promise_settles_its_future_and_wakes_its_waiters_at_the_next_pump() {
        let (lua, host, _) = vm();
        let (ok, ok_promise) = promise(&lua).unwrap();
        let (bad, bad_promise) = promise(&lua).unwrap();
        let (gone, gone_promise) = promise(&lua).unwrap();
        lua.globals().set("ok", ok).unwrap();
        lua.globals().set("bad", bad).unwrap();
        lua.globals().set("gone", gone).unwrap();
        run(
            &lua,
            "Tasks:Spawn(function() out.v = ok:Await() end)
             bad:Then(function(_, e) out.code = e.code end)
             gone:Cancel()",
        );
        host.pump(&lua).unwrap();
        assert_eq!(out::<String>(&lua, "ok:State()"), "pending");
        ok_promise.resolve(&lua, Value::Integer(7));
        bad_promise.fail(&lua, "h7/not_found", "no chat x").unwrap();
        gone_promise.resolve(&lua, Value::Integer(1));
        assert!(out::<Option<i64>>(&lua, "out.v").is_none());
        host.pump(&lua).unwrap();
        assert_eq!(out::<i64>(&lua, "out.v"), 7);
        assert_eq!(out::<String>(&lua, "out.code"), "h7/not_found");
        assert_eq!(out::<String>(&lua, "bad:State()"), "failed");
        assert_eq!(out::<String>(&lua, "gone:State()"), "cancelled");
    }

    #[test]
    fn spawn_runs_after_the_entry_and_its_future_has_the_result() {
        let (lua, host, _) = vm();
        run(
            &lua,
            "f = Tasks:Spawn(function() return 42 end)
             Tasks:Spawn(function() out.v, out.e = f:Await() end)",
        );
        assert_eq!(out::<String>(&lua, "f:State()"), "pending");
        host.pump(&lua).unwrap();
        assert_eq!(out::<String>(&lua, "f:State()"), "done");
        assert_eq!(out::<u32>(&lua, "out.v"), 42);
        assert!(out::<Option<Value>>(&lua, "out.e").is_none());
    }

    #[test]
    fn sleep_parks_a_task_until_the_clock_moves() {
        let (lua, host, clock) = vm();
        run(
            &lua,
            "Tasks:Spawn(function() Tasks:Sleep(500):Await(); out.woke = Tasks:Now() end)",
        );
        assert_eq!(host.pump(&lua).unwrap().next_due_ms, Some(1_500));
        assert!(out::<Option<f64>>(&lua, "out.woke").is_none());
        clock.advance(500);
        host.pump(&lua).unwrap();
        assert_eq!(out::<f64>(&lua, "out.woke"), 1_500.0);
    }

    #[test]
    fn await_outside_a_task_is_refused() {
        let (lua, _, _) = vm();
        let err = lua.load("Tasks:Sleep(1):Await()").exec().unwrap_err();
        assert!(err.to_string().contains(NOT_ASYNC), "{err}");
        // A coroutine of the plugin's own is not a task either.
        let err = (lua.load("coroutine.wrap(function() Tasks:Sleep(1):Await() end)()"))
            .exec()
            .unwrap_err();
        assert!(err.to_string().contains(NOT_ASYNC), "{err}");
    }

    #[test]
    fn a_failed_task_fails_its_future_and_is_reported() {
        let (lua, host, _) = vm();
        run(
            &lua,
            "a = Tasks:Spawn(function() error('demo/broken: no disk', 0) end)
             b = Tasks:Spawn(function() error({}) end)
             a:Then(function(v, e) out.code, out.message = e.code, e.message end)",
        );
        // a's future has a Then, so its failure is handled; nothing has
        // observed b's yet, and it waits a pump for that.
        let pump = host.pump(&lua).unwrap();
        assert_eq!((pump.failed.len(), pump.handled.len()), (0, 1), "{pump:?}");
        assert_eq!(pump.next_due_ms, Some(1_000));
        assert_eq!(out::<String>(&lua, "a:State()"), "failed");
        assert_eq!(out::<String>(&lua, "out.code"), "demo/broken");
        assert_eq!(out::<String>(&lua, "out.message"), "no disk");
        let pump = host.pump(&lua).unwrap();
        assert_eq!((pump.failed.len(), pump.handled.len()), (1, 0), "{pump:?}");
        assert_eq!(pump.next_due_ms, None);
        // A finished future's Await returns at once, even outside a task.
        let code: String = lua
            .load("local _, e = b:Await(); return e.code")
            .eval()
            .unwrap();
        assert_eq!(code, TASK_FAILED);
    }

    #[test]
    fn cancel_gives_waiters_cancelled() {
        let (lua, host, clock) = vm();
        run(
            &lua,
            "f = Tasks:Spawn(function() Tasks:Sleep(1000):Await(); return 1 end)
             Tasks:Spawn(function() local _, e = f:Await(); out.code = e.code end)",
        );
        host.pump(&lua).unwrap();
        run(&lua, "f:Cancel()");
        assert_eq!(out::<String>(&lua, "f:State()"), "cancelled");
        host.pump(&lua).unwrap();
        assert_eq!(out::<String>(&lua, "out.code"), CANCELLED);
        // The cancelled task is dropped; its sleep ending later is a no-op.
        assert!(book(&lua).borrow().parked.is_empty());
        clock.advance(1_000);
        assert!(host.pump(&lua).unwrap().failed.is_empty());
        assert_eq!(out::<String>(&lua, "f:State()"), "cancelled");
    }

    #[test]
    fn then_on_a_done_future_runs_as_its_own_task() {
        let (lua, host, _) = vm();
        run(&lua, "f = Tasks:Spawn(function() return 'x' end)");
        host.pump(&lua).unwrap();
        run(&lua, "f:Then(function(v) out.v = v end)");
        assert!(out::<Option<String>>(&lua, "out.v").is_none());
        host.pump(&lua).unwrap();
        assert_eq!(out::<String>(&lua, "out.v"), "x");
    }

    #[test]
    fn debounce_calls_once_after_the_last_of_a_burst() {
        let (lua, host, clock) = vm();
        run(
            &lua,
            "out.n = 0; d = Tasks:Debounce(100, function() out.n += 1 end); d()",
        );
        clock.advance(50);
        run(&lua, "d()");
        clock.advance(60);
        host.pump(&lua).unwrap();
        assert_eq!(out::<u32>(&lua, "out.n"), 0);
        clock.advance(40);
        host.pump(&lua).unwrap();
        assert_eq!(out::<u32>(&lua, "out.n"), 1);
    }

    #[test]
    fn a_yield_other_than_await_ends_the_task() {
        let (lua, host, _) = vm();
        run(&lua, "f = Tasks:Spawn(function() coroutine.yield(1) end)");
        host.pump(&lua).unwrap();
        let pump = host.pump(&lua).unwrap();
        assert!(pump.failed[0].to_string().contains(NOT_ASYNC));
        assert_eq!(out::<String>(&lua, "f:State()"), "failed");
    }

    #[test]
    fn limits_and_bad_arguments_are_refused() {
        let (lua, host, _) = vm();
        let err = (lua.load(format!(
            "for i = 1, {} do Tasks:Spawn(function() end) end",
            MAX_TASKS + 1
        )))
        .exec()
        .unwrap_err();
        assert!(err.to_string().contains(TOO_MANY), "{err}");
        // Finished tasks free their places.
        host.pump(&lua).unwrap();
        run(&lua, "Tasks:Spawn(function() end)");
        let err = (lua.load(format!(
            "for i = 1, {} do Tasks:Delay(10, function() end) end",
            MAX_TIMERS + 1
        )))
        .exec()
        .unwrap_err();
        assert!(err.to_string().contains(TOO_MANY), "{err}");
        let err = lua.load("Tasks:Sleep(0/0)").exec().unwrap_err();
        assert!(err.to_string().contains("h7/bad_argument"), "{err}");
    }

    #[test]
    fn parked_tasks_are_capped() {
        let (lua, host, _) = vm();
        run(
            &lua,
            &format!(
                "pending = Tasks:Sleep(100000)
                 done = Tasks:Spawn(function() end)
                 for i = 1, {} do done:Then(function() pending:Await() end) end",
                MAX_PARKED + 1
            ),
        );
        let pump = host.pump(&lua).unwrap();
        assert_eq!(pump.failed.len(), 1);
        assert!(pump.failed[0].to_string().contains(TOO_MANY), "{pump:?}");
        assert_eq!(book(&lua).borrow().parked.len(), MAX_PARKED);
    }

    #[test]
    fn setting_the_wall_clock_moves_no_timer_or_wall_cap() {
        let (lua, host, clock) = vm();
        run(
            &lua,
            "out.n = 0
             t = Tasks:Delay(100, function() out.n += 1 end)
             f = Tasks:Spawn(function() Tasks:Sleep(86400000):Await() end)",
        );
        host.pump(&lua).unwrap();
        // Forward by two wall caps: nothing fires, nothing is dropped.
        clock.set_wall(1_000 + 2 * WALL_MS);
        let pump = host.pump(&lua).unwrap();
        assert!(pump.failed.is_empty(), "{pump:?}");
        assert_eq!(out::<u32>(&lua, "out.n"), 0);
        assert_eq!(out::<String>(&lua, "f:State()"), "pending");
        assert_eq!(out::<f64>(&lua, "t:Next()"), (1_100 + 2 * WALL_MS) as f64);
        // Back to zero: the timer still fires 100 ms after it was set.
        clock.set_wall(0);
        clock.advance(100);
        host.pump(&lua).unwrap();
        assert_eq!(out::<u32>(&lua, "out.n"), 1);
    }

    #[test]
    fn a_task_past_its_wall_cap_is_dropped() {
        let (lua, host, clock) = vm();
        run(
            &lua,
            "f = Tasks:Spawn(function() Tasks:Sleep(86400000):Await() end)",
        );
        assert_eq!(host.pump(&lua).unwrap().next_due_ms, Some(1_000 + WALL_MS));
        clock.advance(WALL_MS - 1);
        assert!(host.pump(&lua).unwrap().failed.is_empty());
        clock.advance(1);
        // Nothing awaits f: its failure is a fault once a pump has passed.
        assert!(host.pump(&lua).unwrap().failed.is_empty());
        let pump = host.pump(&lua).unwrap();
        assert!(
            pump.failed[0].to_string().contains(DEADLINE_EXCEEDED),
            "{pump:?}"
        );
        assert_eq!(out::<String>(&lua, "f:State()"), "failed");
        let code: String = lua
            .load("local _, e = f:Await(); return e.code")
            .eval()
            .unwrap();
        assert_eq!(code, DEADLINE_EXCEEDED);
        let b = book(&lua);
        assert!(b.borrow().parked.is_empty() && b.borrow().spawned.is_empty());
    }

    #[test]
    fn a_task_that_raises_an_error_table_keeps_its_code() {
        let (lua, host, clock) = vm();
        run(
            &lua,
            r#"f = Tasks:Spawn(function()
  Tasks:Sleep(10):Await()
  error({code = "demo/no_repo", message = "gone"})
end)"#,
        );
        host.pump(&lua).unwrap();
        clock.advance(10);
        host.pump(&lua).unwrap();
        let pump = host.pump(&lua).unwrap();
        assert!(
            pump.failed[0].to_string().contains("demo/no_repo: gone"),
            "{pump:?}"
        );
        // The log keeps the whole text; the future has the error as raised.
        let (code, message): (String, String) = lua
            .load("local _, e = f:Await(); return e.code, e.message")
            .eval()
            .unwrap();
        assert_eq!((code.as_str(), message.as_str()), ("demo/no_repo", "gone"));
    }

    #[test]
    fn a_failed_tasks_error_has_no_stack_traceback() {
        let (lua, host, _) = vm();
        run(
            &lua,
            r#"local function finish(f) f:Then(function(_, e) table.insert(out, e) end) end
finish(Tasks:Spawn(function() error({code = "demo/no_repo", message = "gone", vars = {repo = "x"}}) end))
finish(Tasks:Spawn(function() error("demo/broken: no disk", 0) end))
finish(Tasks:Spawn(function() error("boom") end))
finish(Tasks:Spawn(function() error({code = "demo/a", message = 3}) end))"#,
        );
        host.pump(&lua).unwrap();
        host.pump(&lua).unwrap();
        let got: Vec<(String, String)> = (1..=4)
            .map(|i| out(&lua, &format!("{{out[{i}].code, out[{i}].message}}")))
            .map(|t: mlua::Table| (t.get(1).unwrap(), t.get(2).unwrap()))
            .collect();
        assert_eq!(got[0], ("demo/no_repo".into(), "gone".into()));
        assert_eq!(out::<String>(&lua, "out[1].vars.repo"), "x");
        assert_eq!(got[1], ("demo/broken".into(), "no disk".into()));
        assert_eq!(got[2].0, TASK_FAILED);
        assert!(got[2].1.ends_with("boom"), "{got:?}");
        assert_eq!(got[3], ("demo/a".into(), String::new()));
        for (_, message) in &got {
            assert!(!message.contains("stack traceback"), "{got:?}");
        }
    }

    #[test]
    fn spawn_failures_the_plugin_handles_are_not_faults() {
        let (lua, host, _) = vm();
        // A retry loop: six failures, each awaited and read.
        run(
            &lua,
            "out.n = 0
             Tasks:Spawn(function()
               for i = 1, 6 do
                 local _, e = Tasks:Spawn(function() error('demo/flaky: try ' .. i, 0) end):Await()
                 if e then out.n += 1 end
               end
             end)
             later = Tasks:Spawn(function() error('demo/later: x', 0) end)",
        );
        let mut handled = 0;
        for _ in 0..10 {
            let pump = host.pump(&lua).unwrap();
            assert!(pump.failed.is_empty(), "{pump:?}");
            handled += pump.handled.len();
            // Observed in the pump after the one it failed in.
            run(&lua, "later:Then(function() end)");
        }
        assert_eq!(out::<u32>(&lua, "out.n"), 6);
        assert_eq!(handled, 7);
    }

    #[test]
    fn cancel_frees_the_sleep_timer() {
        let (lua, _, _) = vm();
        run(
            &lua,
            &format!(
                "for i = 1, {} do Tasks:Sleep(1000):Cancel() end",
                MAX_SLEEPS + 1
            ),
        );
        assert!(book(&lua).borrow().timers.is_empty());
    }

    #[test]
    fn cancel_frees_the_spawn_slot_once() {
        let (lua, host, _) = vm();
        run(
            &lua,
            &format!(
                "fs = {{}}
                 for i = 1, {MAX_TASKS} do fs[i] = Tasks:Spawn(function() Tasks:Sleep(1000):Await() end) end"
            ),
        );
        host.pump(&lua).unwrap();
        run(&lua, "for _, f in fs do f:Cancel() end");
        assert!(book(&lua).borrow().spawned.is_empty());
        assert!(book(&lua).borrow().parked.is_empty());
        // A queued task cancelled before it runs never runs.
        run(
            &lua,
            "g = Tasks:Spawn(function() out.ran = true end); g:Cancel()",
        );
        // One cancelled while it runs stops at its next Await, and ending
        // does not free its place twice.
        run(
            &lua,
            "h = Tasks:Spawn(function() h:Cancel(); out.after = true; Tasks:Sleep(1):Await(); out.woke = true end)
             k = Tasks:Spawn(function() Tasks:Sleep(1000):Await() end)",
        );
        host.pump(&lua).unwrap();
        assert!(out::<Option<bool>>(&lua, "out.ran").is_none());
        assert!(out::<bool>(&lua, "out.after"));
        assert!(out::<Option<bool>>(&lua, "out.woke").is_none());
        assert_eq!(book(&lua).borrow().spawned.len(), 1);
    }

    #[test]
    fn a_task_resumed_by_the_plugin_ends_with_not_async() {
        let (lua, host, clock) = vm();
        run(
            &lua,
            "f = Tasks:Spawn(function() out.co = coroutine.running(); Tasks:Sleep(1000):Await(); return 'real' end)
             g = Tasks:Spawn(function() out.cg = coroutine.running(); Tasks:Sleep(1000):Await(); return 'real' end)",
        );
        host.pump(&lua).unwrap();
        run(
            &lua,
            "out.ok, out.err = coroutine.resume(out.co, 'fake')
             coroutine.close(out.cg)",
        );
        assert!(!out::<bool>(&lua, "out.ok"));
        assert!(out::<String>(&lua, "tostring(out.err)").contains(NOT_ASYNC));
        assert_eq!(out::<String>(&lua, "f:State()"), "failed");
        assert_eq!(out::<String>(&lua, "select(2, f:Await()).code"), NOT_ASYNC);
        assert_eq!(book(&lua).borrow().parked.len(), 1);
        // The closed one ends when its sleep resolves; neither runs again.
        clock.advance(1_000);
        host.pump(&lua).unwrap();
        let pump = host.pump(&lua).unwrap();
        assert_eq!(pump.failed.len(), 1, "{pump:?}");
        assert!(pump.failed[0].to_string().contains(NOT_ASYNC), "{pump:?}");
        assert_eq!(out::<String>(&lua, "select(2, g:Await()).code"), NOT_ASYNC);
        let b = book(&lua);
        assert!(b.borrow().parked.is_empty() && b.borrow().spawned.is_empty());
    }

    #[test]
    fn dropped_waiters_leave_a_pending_future() {
        let (lua, host, clock) = vm();
        run(
            &lua,
            "pending = Tasks:Sleep(86400000)
             Tasks:Every(250, function() pending:Await() end)",
        );
        for _ in 0..5 {
            clock.advance(WALL_MS);
            host.pump(&lua).unwrap();
        }
        let pending: mlua::AnyUserData = lua.globals().get("pending").unwrap();
        let waiters = pending
            .borrow::<FutureHandle>()
            .unwrap()
            .0
            .borrow()
            .waiters
            .len();
        assert_eq!(waiters, 1);
        assert_eq!(book(&lua).borrow().parked.len(), 1);
    }

    #[test]
    fn a_sleep_past_the_wall_cap_names_every_and_delay() {
        let (lua, host, clock) = vm();
        run(
            &lua,
            "f = Tasks:Spawn(function() Tasks:Sleep(120000):Await() end)",
        );
        host.pump(&lua).unwrap();
        clock.advance(WALL_MS);
        host.pump(&lua).unwrap();
        let pump = host.pump(&lua).unwrap();
        assert_eq!(pump.failed.len(), 1, "{pump:?}");
        let text = pump.failed[0].to_string();
        assert!(text.contains(DEADLINE_EXCEEDED), "{text}");
        assert!(
            text.contains("Tasks:Every") && text.contains("Tasks:Delay"),
            "{text}"
        );
        assert_eq!(out::<String>(&lua, "f:State()"), "failed");
    }

    #[test]
    fn jobs_left_over_ask_for_a_pump_now() {
        let (lua, host, _) = vm();
        run(
            &lua,
            &format!(
                "done = Tasks:Spawn(function() end)
                 for i = 1, {MAX_JOBS} do done:Then(function() end) end"
            ),
        );
        let pump = host.pump(&lua).unwrap();
        assert_eq!(pump.ran, MAX_JOBS);
        assert_eq!(pump.next_due_ms, Some(1_000));
        let pump = host.pump(&lua).unwrap();
        assert_eq!(pump.ran, 1);
        assert_eq!(pump.next_due_ms, None);
    }

    #[test]
    fn a_task_in_a_plugins_sandboxed_vm_can_await() {
        use h7_api::rt::{Entry, Vm, VmConfig};
        let mut vm = Vm::new("demo", VmConfig::default()).unwrap();
        let host = Arc::new(TasksService::new(Arc::new(FakeClock::at(1_000))));
        let spawner = Arc::clone(&host);
        let kept: Rc<RefCell<Option<Promise>>> = Rc::default();
        let promised = Rc::clone(&kept);
        vm.run(Entry::Load, move |lua| {
            let (fut, promise) = promise(lua)?;
            *promised.borrow_mut() = Some(promise);
            lua.globals().set("fut", fut)?;
            let f: Function = lua
                .load("return function() out = { fut:Await() } end")
                .eval()?;
            spawner.spawn(lua, &Grant::new("demo"), f).map(|_| ())
        })
        .unwrap();
        let pumper = Arc::clone(&host);
        let failed = vm.run(Entry::Event, move |lua| Ok(pumper.pump(lua)?.failed.len()));
        assert_eq!(failed.unwrap(), 0, "the task waits");
        vm.run(Entry::Event, move |lua| {
            if let Some(p) = kept.borrow_mut().take() {
                p.resolve(lua, Value::Integer(7));
            }
            host.pump(lua)?;
            let got: i64 = lua.load("return out[1]").eval()?;
            assert_eq!(got, 7);
            Ok(())
        })
        .unwrap();
    }
}
