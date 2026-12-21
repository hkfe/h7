//! Tasks (apis/tasks, design spec 5.4): timers and tasks for one plugin's
//! VM, ported from h7-lua's `task.rs` to the v2 surface.
//!
//! Every callback (a timer's, a spawned function, a `Then`) runs as a
//! task: a Luau thread. `Future:Await` is the only way a task yields; it
//! parks the task until the future has a result. Nothing runs inside the
//! call that asked for it: timers, spawns and resumed tasks wait for
//! [`TasksService::pump`], which the VM runtime calls when an entry
//! returns and when the next timer is due. The runtime also owns the
//! budgets and the parked-task wall cap (M3.1).
//!
//! The state lives in the VM (its app data), so dropping the VM drops
//! every timer and task of the plugin. The host itself only holds the
//! clock.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;
use std::sync::Arc;

use mlua::{
    Function, Lua, MultiValue, Thread, UserData, UserDataFields, UserDataMethods, UserDataRef,
    Value,
};

use mlua::thread::ThreadStatus;

use super::api::{Grant, TasksHost, bad_argument, thrown};
use super::{Clock, error_value, leading_code};

/// The shortest `Every`.
pub const MIN_EVERY_MS: u64 = 250;
/// The longest wait (a day).
pub const MAX_DELAY_MS: u64 = 86_400_000;
/// Timers one plugin holds at once (`Delay`, `Every`, a pending `Debounce`).
pub const MAX_TIMERS: usize = 64;
/// Pending `Sleep`s one plugin holds at once.
pub const MAX_SLEEPS: usize = 256;
/// Spawned tasks one plugin has at once, queued or parked.
pub const MAX_TASKS: usize = 32;
/// Jobs one pump runs at most, so a `Then` chain cannot spin forever.
const MAX_JOBS: usize = 10_000;

pub const TOO_MANY: &str = "h7/too_many";
pub const CANCELLED: &str = "h7/cancelled";
pub const NOT_ASYNC: &str = "h7/not_async";
/// A task's error that did not start with a code.
pub const TASK_FAILED: &str = "h7/task_failed";

type Fut = Rc<RefCell<FutState>>;

#[derive(Default)]
struct FutState {
    /// `(value, error)` once done.
    result: Option<(Value, Value)>,
    cancelled: bool,
    waiters: Vec<Task>,
    then: Vec<Function>,
}

struct Task {
    thread: Thread,
    /// The future its result goes to (a spawned task's).
    future: Option<Fut>,
    /// It counts against [`MAX_TASKS`].
    spawned: bool,
}

enum Job {
    Start {
        function: Function,
        args: Vec<Value>,
        future: Option<Fut>,
        spawned: bool,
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
    spawned: usize,
    /// The task being resumed: the only one that may `Await`.
    running: Option<Thread>,
}

impl Book {
    fn count(&self, sleeps: bool) -> usize {
        let is_sleep = |t: &&Timer| matches!(t.action, Action::Resolve(_));
        (self.timers.values())
            .filter(|t| is_sleep(t) == sleeps)
            .count()
    }

    fn add(&mut self, due: u64, every: Option<u64>, action: Action) -> u64 {
        self.next += 1;
        self.timers.insert(self.next, Timer { due, every, action });
        self.next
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
    for task in std::mem::take(&mut s.waiters) {
        let (value, error) = (value.clone(), error.clone());
        book.ready.push_back(Job::Resume { task, value, error });
    }
    for function in std::mem::take(&mut s.then) {
        book.ready.push_back(Job::Start {
            function,
            args: vec![value.clone(), error.clone()],
            future: None,
            spawned: false,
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

/// A timer as Lua sees it: `Remove`, `Next`.
struct TimerHandle(u64);

const AWAIT: &str = "h7.tasks.await";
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
            if let Some((value, error)) = &fut.0.borrow().result {
                return Ok((true, value.clone(), error.clone()));
            }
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
    let f: Function = lua
        .load(
            r#"local poll, token = ...
local yield, isyieldable = coroutine.yield, coroutine.isyieldable
return function(self)
  local done, value, err = poll(self, isyieldable())
  if done then return value, err end
  return yield(token, self)
end"#,
        )
        .set_name("=Tasks")
        .call((poll, token(lua)?))?;
    lua.set_named_registry_value(AWAIT, &f)?;
    Ok(f)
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
            if this.0.borrow().result.is_some() {
                return Ok(());
            }
            this.0.borrow_mut().cancelled = true;
            let error = error_value(lua, CANCELLED, "the future was cancelled", None)?;
            resolve(&mut book(lua).borrow_mut(), &this.0, Value::Nil, error);
            Ok(())
        });
        methods.add_function(
            "Then",
            |lua, (this, function): (mlua::AnyUserData, Function)| {
                let fut = Rc::clone(&this.borrow::<FutureHandle>()?.0);
                let done = fut.borrow().result.clone();
                match done {
                    Some((value, error)) => book(lua).borrow_mut().ready.push_back(Job::Start {
                        function,
                        args: vec![value, error],
                        future: None,
                        spawned: false,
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
            Ok(book(lua).borrow().timers.get(&this.0).map(|t| t.due as f64))
        });
    }
}

/// What one pump did.
#[derive(Debug, Default)]
pub struct Pump {
    /// Task slices run.
    pub ran: usize,
    /// The errors tasks ended with, for the runtime's fault book and log.
    pub failed: Vec<mlua::Error>,
    /// When the next timer is due, in server milliseconds.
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

    /// Fires the timers due now, then runs every queued task slice
    /// (including those the slices queue) up to a limit.
    pub fn pump(&self, lua: &Lua) -> mlua::Result<Pump> {
        let book = book(lua);
        let now = self.clock.now_ms();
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
        let mut pump = Pump::default();
        while pump.ran < MAX_JOBS {
            let Some(job) = book.borrow_mut().ready.pop_front() else {
                break;
            };
            pump.ran += 1;
            let (task, args) = match job {
                Job::Start {
                    function,
                    args,
                    future,
                    spawned,
                } => {
                    let thread = lua.create_thread(function)?;
                    let task = Task {
                        thread,
                        future,
                        spawned,
                    };
                    (task, MultiValue::from_iter(args))
                }
                Job::Resume { task, value, error } => (task, MultiValue::from_iter([value, error])),
            };
            if let Err(err) = step(lua, &book, task, args)? {
                pump.failed.push(err);
            }
        }
        pump.next_due_ms = book.borrow().timers.values().map(|t| t.due).min();
        Ok(pump)
    }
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
            function,
            args: Vec::new(),
            future: None,
            spawned: false,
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
            match awaited {
                Some(fut) => {
                    fut.borrow_mut().waiters.push(task);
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
    let text = error_text(&failure);
    let code = leading_code(&text).unwrap_or(TASK_FAILED).to_string();
    let error = error_value(lua, &code, &text, None)?;
    finish(book, &task, Value::Nil, error);
    Ok(Err(failure))
}

/// A task ended: its future gets the result, and a spawned one frees its
/// place.
fn finish(book: &Rc<RefCell<Book>>, task: &Task, value: Value, error: Value) {
    let mut b = book.borrow_mut();
    if task.spawned {
        b.spawned = b.spawned.saturating_sub(1);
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
        Ok(Value::UserData(lua.create_userdata(TimerHandle(id))?))
    }
}

impl TasksHost for TasksService {
    fn delay(&self, lua: &Lua, _: &Grant, ms: f64, fn_: Function) -> mlua::Result<Value> {
        let ms = wait_ms("Delay", ms, 0)?;
        self.timer(lua, "Delay", self.clock.now_ms() + ms, None, fn_)
    }

    fn every(&self, lua: &Lua, _: &Grant, ms: f64, fn_: Function) -> mlua::Result<Value> {
        let ms = wait_ms("Every", ms, MIN_EVERY_MS)?;
        self.timer(lua, "Every", self.clock.now_ms() + ms, Some(ms), fn_)
    }

    fn spawn(&self, lua: &Lua, _: &Grant, fn_: Function) -> mlua::Result<Value> {
        let book = book(lua);
        let mut b = book.borrow_mut();
        if b.spawned >= MAX_TASKS {
            return Err(thrown(
                TOO_MANY,
                format!("Tasks:Spawn: a plugin runs at most {MAX_TASKS} tasks at once"),
            ));
        }
        b.spawned += 1;
        let fut = Fut::default();
        b.ready.push_back(Job::Start {
            function: fn_,
            args: Vec::new(),
            future: Some(Rc::clone(&fut)),
            spawned: true,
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
        b.add(
            self.clock.now_ms() + ms,
            None,
            Action::Resolve(Rc::clone(&fut)),
        );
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
            let id = b.add(clock.now_ms() + ms, None, Action::Call(fn_.clone()));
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

    use super::*;
    use crate::services::FakeClock;

    /// A VM with `Tasks` as `h7:GetService("Tasks")` gives it, and `out`.
    fn vm() -> (Lua, Arc<TasksService>, FakeClock) {
        let lua = Lua::new();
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
        (lua, host, clock)
    }

    fn run(lua: &Lua, code: &str) {
        lua.load(code).exec().unwrap();
    }

    fn out<T: mlua::FromLua>(lua: &Lua, code: &str) -> T {
        lua.load(format!("return {code}")).eval().unwrap()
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
             a:Then(function(v, e) out.code = e.code end)",
        );
        let pump = host.pump(&lua).unwrap();
        assert_eq!(pump.failed.len(), 2);
        assert_eq!(out::<String>(&lua, "a:State()"), "failed");
        assert_eq!(out::<String>(&lua, "out.code"), "demo/broken");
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
        // What already started may finish; its result is dropped.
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
}
