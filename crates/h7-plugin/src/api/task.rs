//! `h7.task`: work of a plugin that outlives one command's budget.
//!
//! A task is a local task on the plugin thread (like a timer) that calls its
//! function through `prelude::invoke` under its own deadline, so it runs
//! beside every other job of the plugin and interleaves with them at awaits
//! and time slices. Plugins cannot do this alone: the sandbox gives them no
//! coroutines, and every other job has a short budget.
//!
//! Cancellation is structured. A task never outlives its parent's deadline;
//! when a task ends, however it ends, its running children are cancelled and
//! waited for first, then its `finally` runs, then its joiners wake. `cancel`
//! drops the running call at once (its server-side work is aborted through
//! `AbortOnDrop`, as for a job cut at its budget). Stopping the plugin drops
//! every task without running `finally`.
//!
//! Every running task is also on the plugin's [`TaskBoard`], which the server
//! side reads: a task's name (`opts.name`, default `task <id>`), when it
//! started and the sessions it sent to. A reload waits for, or refuses over,
//! what is on the board (the reload guard), and names the tasks it cancels.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::panic::AssertUnwindSafe;
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures_util::FutureExt;
use mlua::{Function, IntoLuaMulti, Lua, MultiValue, Table, Value, WeakLua};
use tokio::sync::watch;

use super::{ApiContext, host_async_fn, host_fn, system};
use crate::error::{ErrorCode, HandlerError, HostError};
use crate::gate::Gate;
use crate::instance::panic_reason;
use crate::limits::{FINALLY_BUDGET, FINISHED_TASKS_KEPT, MAX_TASK_BUDGET, MAX_TASKS, TASK_BUDGET};
use crate::prelude::{self, reply};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TaskStatus {
    Running,
    Done,
    Failed,
    Timeout,
    Cancelled,
}

impl TaskStatus {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            TaskStatus::Running => "running",
            TaskStatus::Done => "done",
            TaskStatus::Failed => "failed",
            TaskStatus::Timeout => "timeout",
            TaskStatus::Cancelled => "cancelled",
        }
    }
}

pub(crate) enum Outcome {
    Done(Value),
    Failed { code: String, message: String },
    Timeout,
    Cancelled,
}

impl Outcome {
    fn status(&self) -> TaskStatus {
        match self {
            Outcome::Done(_) => TaskStatus::Done,
            Outcome::Failed { .. } => TaskStatus::Failed,
            Outcome::Timeout => TaskStatus::Timeout,
            Outcome::Cancelled => TaskStatus::Cancelled,
        }
    }
}

pub(crate) struct TaskEntry {
    id: u64,
    deadline: Instant,
    children: RefCell<Vec<u64>>,
    /// The local task running the function; taken by whoever aborts it.
    abort: RefCell<Option<tokio::task::AbortHandle>>,
    finally: RefCell<Option<Function>>,
    /// Set by whoever ends the task first (its own run, or a cancel). Never cleared.
    ending: Cell<bool>,
    outcome: RefCell<Option<Outcome>>,
    done: watch::Sender<bool>,
    /// A durable job's task or one of its children (see [`BoardTask::durable`]).
    durable: bool,
}

impl TaskEntry {
    /// True for the one caller that gets to end the task.
    fn claim(&self) -> bool {
        !self.ending.replace(true)
    }
}

/// A running task as the server sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardTask {
    pub id: u64,
    pub name: String,
    pub started_at_ms: u64,
    /// The sessions it sent to (`h7.sessions.send`, `create`), for the notice when it is cancelled.
    pub sessions: BTreeSet<String>,
    /// A durable job's task (`h7.job`), or one of its children: it does not hold up a reload,
    /// and a reload cancels it without a notice. Only the job resumes, from its record; its
    /// children are cancelled with it and come back only if the job's code spawns them again.
    pub durable: bool,
}

#[derive(Default)]
struct BoardInner {
    tasks: BTreeMap<u64, BoardTask>,
    /// Commands and tool calls running in the plugin.
    in_flight: usize,
}

/// What one plugin is busy with, shared between its thread and the server: its running tasks
/// and its in-flight commands and tool calls. Moves `changes` on every change.
#[derive(Clone)]
pub struct TaskBoard {
    inner: Arc<Mutex<BoardInner>>,
    changes: Arc<watch::Sender<u64>>,
}

impl Default for TaskBoard {
    fn default() -> Self {
        TaskBoard {
            inner: Arc::default(),
            changes: Arc::new(watch::channel(0).0),
        }
    }
}

/// Counts one command or tool call as in flight while it lives.
pub struct InFlight(TaskBoard);

impl Drop for InFlight {
    fn drop(&mut self) {
        self.0
            .update(|b| b.in_flight = b.in_flight.saturating_sub(1));
    }
}

impl TaskBoard {
    fn lock(&self) -> std::sync::MutexGuard<'_, BoardInner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn update(&self, f: impl FnOnce(&mut BoardInner)) {
        f(&mut self.lock());
        self.changes.send_modify(|n| *n = n.wrapping_add(1));
    }

    fn add(&self, id: u64, name: String, durable: bool) {
        let started_at_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        self.update(|b| {
            b.tasks.insert(
                id,
                BoardTask {
                    id,
                    name,
                    started_at_ms,
                    sessions: BTreeSet::new(),
                    durable,
                },
            );
        });
    }

    fn remove(&self, id: u64) {
        self.update(|b| {
            b.tasks.remove(&id);
        });
    }

    pub(crate) fn note_session(&self, id: u64, session: &str) {
        let mut inner = self.lock();
        if let Some(task) = inner.tasks.get_mut(&id) {
            task.sessions.insert(session.to_owned());
        }
    }

    /// Counts a command or tool call until the guard drops.
    pub fn in_flight(&self) -> InFlight {
        self.update(|b| b.in_flight += 1);
        InFlight(self.clone())
    }

    /// The running tasks, oldest first.
    pub fn tasks(&self) -> Vec<BoardTask> {
        self.lock().tasks.values().cloned().collect()
    }

    /// Commands and tool calls in flight.
    pub fn in_flight_count(&self) -> usize {
        self.lock().in_flight
    }

    /// True while a task other than a durable job runs or a command or tool call is in flight.
    pub fn busy(&self) -> bool {
        let inner = self.lock();
        inner.tasks.values().any(|t| !t.durable) || inner.in_flight > 0
    }

    /// What holds up a reload, for messages: the task names (durable jobs left out), then
    /// `N commands or tool calls`.
    pub fn describe(&self) -> Vec<String> {
        let inner = self.lock();
        let mut items: Vec<String> = inner
            .tasks
            .values()
            .filter(|t| !t.durable)
            .map(|t| t.name.clone())
            .collect();
        match inner.in_flight {
            0 => {}
            1 => items.push("1 command or tool call".into()),
            n => items.push(format!("{n} commands or tool calls")),
        }
        items
    }

    /// Moves on every change.
    pub fn changes(&self) -> watch::Receiver<u64> {
        self.changes.subscribe()
    }
}

tokio::task_local! {
    /// The task whose call is being polled, and its board, so that host functions know which
    /// task acts.
    static CURRENT: (u64, TaskBoard);
}

/// The task whose call is being polled now, if any, with its board.
pub(crate) fn current_task() -> Option<(u64, TaskBoard)> {
    CURRENT.try_with(Clone::clone).ok()
}

/// Notes that the task running now, if any, sent to `session`.
pub(crate) fn note_session(session: &str) {
    let _ = CURRENT.try_with(|(id, board)| board.note_session(*id, session));
}

/// The tasks of one plugin state (`ApiContext.tasks`).
#[derive(Default)]
pub struct Tasks {
    next_id: u64,
    entries: HashMap<u64, Rc<TaskEntry>>,
    finished: VecDeque<u64>,
    /// The running tasks as the server sees them.
    board: TaskBoard,
}

impl Tasks {
    /// Tasks that show on `board`.
    pub fn with_board(board: TaskBoard) -> Self {
        Tasks {
            board,
            ..Tasks::default()
        }
    }

    fn get(&self, id: u64) -> Option<Rc<TaskEntry>> {
        self.entries.get(&id).cloned()
    }

    fn running(&self) -> usize {
        self.entries
            .values()
            .filter(|e| e.outcome.borrow().is_none())
            .count()
    }

    fn finished(&mut self, id: u64) {
        self.finished.push_back(id);
        while self.finished.len() > FINISHED_TASKS_KEPT {
            if let Some(old) = self.finished.pop_front() {
                self.entries.remove(&old);
            }
        }
    }
}

struct Options {
    timeout: Duration,
    parent: Option<u64>,
    finally: Option<Function>,
    name: Option<String>,
    durable: bool,
}

/// The longest task name kept, in bytes.
const TASK_NAME_BYTES: usize = 200;

fn options(value: Value) -> Result<Options, HostError> {
    let mut options = Options {
        timeout: TASK_BUDGET,
        parent: None,
        finally: None,
        name: None,
        durable: false,
    };
    let table = match value {
        Value::Nil => return Ok(options),
        Value::Table(table) => table,
        _ => {
            return Err(HostError::invalid_argument(
                "h7.task.spawn(fn, opts?): opts must be a table",
            ));
        }
    };
    match table.raw_get::<Value>("timeout").map_err(lua_error)? {
        Value::Nil => {}
        value => {
            let ms = whole_ms(&value)
                .filter(|ms| *ms >= 1 && u128::from(*ms) <= MAX_TASK_BUDGET.as_millis());
            let ms = ms.ok_or_else(|| {
                HostError::invalid_argument(format!(
                    "h7.task.spawn: timeout is a whole number of milliseconds from 1 to {}",
                    MAX_TASK_BUDGET.as_millis()
                ))
            })?;
            options.timeout = Duration::from_millis(ms);
        }
    }
    match table.raw_get::<Value>("parent").map_err(lua_error)? {
        Value::Nil => {}
        value => {
            options.parent = Some(whole_ms(&value).ok_or_else(|| {
                HostError::invalid_argument("h7.task.spawn: parent must be a task")
            })?)
        }
    }
    match table.raw_get::<Value>("name").map_err(lua_error)? {
        Value::Nil => {}
        Value::String(name) => {
            let name = name.to_string_lossy();
            let name: String = name
                .chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect();
            let mut end = name.len().min(TASK_NAME_BYTES);
            while !name.is_char_boundary(end) {
                end -= 1;
            }
            options.name = Some(name[..end].trim().to_owned()).filter(|n| !n.is_empty());
        }
        _ => {
            return Err(HostError::invalid_argument(
                "h7.task.spawn: name must be a string",
            ));
        }
    }
    match table.raw_get::<Value>("finally").map_err(lua_error)? {
        Value::Nil => {}
        Value::Function(f) => options.finally = Some(f),
        _ => {
            return Err(HostError::invalid_argument(
                "h7.task.spawn: finally must be a function",
            ));
        }
    }
    // Set only by the prelude's `h7.job`; `h7.task.spawn` never passes it.
    options.durable = matches!(table.raw_get::<Value>("durable"), Ok(Value::Boolean(true)));
    Ok(options)
}

/// A non-negative whole number (Luau numbers may be integers or floats).
fn whole_ms(value: &Value) -> Option<u64> {
    match value {
        Value::Integer(n) => u64::try_from(*n).ok(),
        Value::Number(n) if n.fract() == 0.0 && *n >= 0.0 && *n <= u64::MAX as f64 => {
            Some(*n as u64)
        }
        _ => None,
    }
}

fn lua_error(error: mlua::Error) -> HostError {
    HostError::new(ErrorCode::Internal, error.to_string())
}

fn not_found(id: u64) -> HostError {
    HostError::new(
        ErrorCode::NotFound,
        format!("no task {id} (unknown, or finished long ago)"),
    )
}

fn task_id(value: Value) -> Result<u64, HostError> {
    whole_ms(&value).ok_or_else(|| HostError::invalid_argument("a task id is a whole number"))
}

pub(super) fn install(lua: &Lua, raw: &Table, cx: &Rc<ApiContext>) -> mlua::Result<()> {
    let c = Rc::clone(cx);
    raw.set(
        "task_spawn",
        host_fn(lua, move |lua, (f, opts): (Value, Value)| {
            reply(lua, spawn(lua, &c, f, opts))
        })?,
    )?;
    let c = Rc::clone(cx);
    raw.set(
        "task_cancel",
        host_fn(lua, move |lua, id: Value| {
            reply(lua, task_id(id).and_then(|id| cancel(lua, &c, id)))
        })?,
    )?;
    let c = Rc::clone(cx);
    raw.set(
        "task_status",
        host_fn(lua, move |lua, id: Value| {
            let status = task_id(id).and_then(|id| {
                let entry = c.tasks.borrow().get(id).ok_or_else(|| not_found(id))?;
                let status = entry
                    .outcome
                    .borrow()
                    .as_ref()
                    .map_or(TaskStatus::Running, Outcome::status);
                Ok(status.as_str())
            });
            reply(lua, status)
        })?,
    )?;
    let c = Rc::clone(cx);
    raw.set(
        "task_join",
        host_async_fn(lua, move |lua, id: Value| join(lua, Rc::clone(&c), id))?,
    )?;
    let c = Rc::clone(cx);
    raw.set(
        "task_any",
        host_async_fn(lua, move |lua, ids: Value| any(lua, Rc::clone(&c), ids))?,
    )?;
    Ok(())
}

fn spawn(lua: &Lua, cx: &Rc<ApiContext>, f: Value, opts: Value) -> Result<u64, HostError> {
    if cx.registry.borrow().open {
        return Err(HostError::invalid_argument(
            "h7.task.spawn cannot be called while the plugin loads",
        ));
    }
    let Value::Function(f) = f else {
        return Err(HostError::invalid_argument(
            "h7.task.spawn(fn, opts?): fn must be a function",
        ));
    };
    let options = options(opts)?;
    let mut deadline = Instant::now() + options.timeout;
    let mut tasks = cx.tasks.borrow_mut();
    if tasks.running() >= MAX_TASKS {
        return Err(HostError::new(
            ErrorCode::Limit,
            format!("h7.task.spawn: at most {MAX_TASKS} tasks run at once"),
        ));
    }
    let parent = match options.parent {
        None => None,
        Some(id) => {
            let parent = tasks.get(id).ok_or_else(|| not_found(id))?;
            if parent.ending.get() {
                return Err(HostError::new(
                    ErrorCode::Cancelled,
                    format!("task {id} is ending"),
                ));
            }
            deadline = deadline.min(parent.deadline);
            Some(parent)
        }
    };
    tasks.next_id += 1;
    let id = tasks.next_id;
    let durable = options.durable || parent.as_ref().is_some_and(|p| p.durable);
    let entry = Rc::new(TaskEntry {
        id,
        deadline,
        children: RefCell::default(),
        abort: RefCell::default(),
        finally: RefCell::new(options.finally),
        ending: Cell::new(false),
        outcome: RefCell::default(),
        done: watch::channel(false).0,
        durable,
    });
    tasks.entries.insert(id, Rc::clone(&entry));
    let name = options.name.unwrap_or_else(|| format!("task {id}"));
    tasks.board.add(id, name, durable);
    drop(tasks);
    if let Some(parent) = parent {
        parent.children.borrow_mut().push(id);
    }
    // Starts once the caller yields: the prelude has made the handle by then.
    let handle = tokio::task::spawn_local(run(Rc::clone(cx), lua.weak(), Rc::clone(&entry), f));
    *entry.abort.borrow_mut() = Some(handle.abort_handle());
    Ok(id)
}

/// The gate and the shim, to call plugin functions from a local task.
fn invoker(lua: &Lua, cx: &ApiContext) -> Option<(std::sync::Arc<Gate>, Function)> {
    Some((Gate::of(lua)?, system::shim(cx)?))
}

/// Calls `f` as the timers do: a panic latched by a host function (resumed by `invoke`)
/// or a poisoned state stops the plugin instead of unwinding through the plugin thread.
/// `None` when the state is gone or unusable.
async fn call(
    cx: &ApiContext,
    weak: &WeakLua,
    f: &Function,
    args: impl mlua::IntoLuaMulti,
    deadline: Instant,
) -> Option<Result<MultiValue, HandlerError>> {
    let lua = weak.try_upgrade()?;
    let (gate, shim) = invoker(&lua, cx)?;
    let result = AssertUnwindSafe(prelude::invoke(&lua, &gate, &shim, f, args, deadline))
        .catch_unwind()
        .await;
    match result {
        Ok(Err(HandlerError::Poisoned)) => {
            if let Some(faults) = &cx.system.faults {
                faults.stop("a host function failed");
            }
            None
        }
        Ok(result) => Some(result),
        Err(payload) => {
            stop_on_panic(cx, payload);
            None
        }
    }
}

fn stop_on_panic(cx: &ApiContext, payload: Box<dyn Any + Send>) {
    let reason = panic_reason(&*payload);
    tracing::error!(plugin = %cx.name, %reason, "a task panicked; stopping the plugin");
    if let Some(faults) = &cx.system.faults {
        faults.stop(format!("panicked: {reason}"));
    }
    // Leaked, not dropped: a payload whose drop panics must not end the thread here.
    std::mem::forget(payload);
}

async fn run(cx: Rc<ApiContext>, weak: WeakLua, entry: Rc<TaskEntry>, f: Function) {
    // `None`: the state is being dropped or the plugin is stopping; nothing more runs.
    let board = cx.tasks.borrow().board.clone();
    let Some(result) = CURRENT
        .scope((entry.id, board), call(&cx, &weak, &f, (), entry.deadline))
        .await
    else {
        return;
    };
    let outcome = match result {
        Ok(values) => Outcome::Done(values.into_iter().next().unwrap_or(Value::Nil)),
        Err(HandlerError::Raised { code, message, .. }) => Outcome::Failed {
            code: code.unwrap_or_else(|| ErrorCode::Failed.as_str().to_string()),
            message,
        },
        Err(HandlerError::Budget) => Outcome::Timeout,
        Err(HandlerError::Memory) => Outcome::Failed {
            code: ErrorCode::Limit.as_str().to_string(),
            message: "the plugin ran out of memory".into(),
        },
        Err(HandlerError::Poisoned) => return, // handled by `call`
    };
    if !matches!(outcome, Outcome::Done(_)) {
        tracing::debug!(plugin = %cx.name, task = entry.id, status = outcome.status().as_str(), "a task ended");
    }
    if entry.claim() {
        finish(cx, weak, entry, outcome).await;
    }
}

/// Ends a task that is not ending yet: drops its running call and finishes it as cancelled in a new local task.
fn end(cx: &Rc<ApiContext>, weak: &WeakLua, entry: &Rc<TaskEntry>) {
    if entry.claim() {
        if let Some(abort) = entry.abort.borrow_mut().take() {
            abort.abort();
        }
        // Boxed: `finish` ends children through `end`, so the future type would be recursive.
        tokio::task::spawn_local(Box::pin(finish(
            Rc::clone(cx),
            weak.clone(),
            Rc::clone(entry),
            Outcome::Cancelled,
        )));
    }
}

fn cancel(lua: &Lua, cx: &Rc<ApiContext>, id: u64) -> Result<(), HostError> {
    let entry = cx.tasks.borrow().get(id).ok_or_else(|| not_found(id))?;
    end(cx, &lua.weak(), &entry);
    Ok(())
}

async fn finish(cx: Rc<ApiContext>, weak: WeakLua, entry: Rc<TaskEntry>, outcome: Outcome) {
    // Children first: a task's work does not outlive it.
    let children = std::mem::take(&mut *entry.children.borrow_mut());
    let mut waits = Vec::new();
    for id in children {
        let Some(child) = cx.tasks.borrow().get(id) else {
            continue;
        };
        end(&cx, &weak, &child);
        waits.push(child.done.subscribe());
    }
    for mut done in waits {
        // A child's finish is bounded by its own finally budget; this bound only guards against a lost state.
        let _ = tokio::time::timeout(
            FINALLY_BUDGET + Duration::from_secs(1),
            done.wait_for(|d| *d),
        )
        .await;
    }
    let finally = entry.finally.borrow_mut().take();
    let table = match (&finally, weak.try_upgrade()) {
        (Some(_), Some(lua)) => match outcome_table(&lua, &outcome) {
            Ok(table) => Some(table),
            Err(error) => {
                tracing::warn!(plugin = %cx.name, task = entry.id, %error, "a task's outcome could not be built");
                None
            }
        },
        _ => None, // the strong `Lua` is dropped here, before the call below upgrades again
    };
    if let (Some(finally), Some(table)) = (finally, table) {
        let deadline = Instant::now() + FINALLY_BUDGET;
        // Still the task: the sessions its `finally` drives are noted too.
        let board = cx.tasks.borrow().board.clone();
        let called = CURRENT
            .scope(
                (entry.id, board),
                call(&cx, &weak, &finally, table, deadline),
            )
            .await;
        if let Some(Err(error)) = called {
            tracing::warn!(plugin = %cx.name, task = entry.id, error = ?error, "a task's finally failed");
        }
    }
    *entry.outcome.borrow_mut() = Some(outcome);
    entry.done.send_replace(true);
    let mut tasks = cx.tasks.borrow_mut();
    tasks.board.remove(entry.id);
    tasks.finished(entry.id);
}

/// `{ status, value?, error = { code, message }? }` for `finally`.
fn outcome_table(lua: &Lua, outcome: &Outcome) -> mlua::Result<Table> {
    let table = lua.create_table()?;
    table.set("status", outcome.status().as_str())?;
    match outcome {
        Outcome::Done(value) => table.set("value", value.clone())?,
        Outcome::Failed { code, message } => {
            let error = lua.create_table()?;
            error.set("code", code.as_str())?;
            error.set("message", message.as_str())?;
            table.set("error", error)?;
        }
        Outcome::Timeout | Outcome::Cancelled => {}
    }
    Ok(table)
}

/// `(true, value)` or `(false, { code, message })`, for the prelude's `wrap`.
fn joined(lua: &Lua, outcome: Option<&Outcome>) -> mlua::Result<MultiValue> {
    let raise = |code: &str, message: &str| -> mlua::Result<MultiValue> {
        let error = lua.create_table()?;
        error.set("code", code)?;
        error.set("message", message)?;
        (false, error).into_lua_multi(lua)
    };
    match outcome {
        Some(Outcome::Done(value)) => (true, value.clone()).into_lua_multi(lua),
        Some(Outcome::Failed { code, message }) => raise(code, message),
        Some(Outcome::Timeout) => raise("timeout", "the task ran out of time"),
        Some(Outcome::Cancelled) => raise("cancelled", "the task was cancelled"),
        None => raise("internal", "the task ended without an outcome"),
    }
}

fn join(
    lua: Lua,
    cx: Rc<ApiContext>,
    id: Value,
) -> impl std::future::Future<Output = mlua::Result<MultiValue>> {
    let weak = lua.weak();
    let found = task_id(id).and_then(|id| cx.tasks.borrow().get(id).ok_or_else(|| not_found(id)));
    drop(lua); // never keep the state alive while waiting
    async move {
        let entry = match found {
            Ok(entry) => entry,
            Err(error) => {
                let lua = weak
                    .try_upgrade()
                    .ok_or_else(|| mlua::Error::runtime("the plugin's state is gone"))?;
                return reply(&lua, Err::<(), _>(error));
            }
        };
        let mut done = entry.done.subscribe();
        let _ = done.wait_for(|d| *d).await;
        let lua = weak
            .try_upgrade()
            .ok_or_else(|| mlua::Error::runtime("the plugin's state is gone"))?;
        joined(&lua, entry.outcome.borrow().as_ref())
    }
}

fn any(
    lua: Lua,
    cx: Rc<ApiContext>,
    ids: Value,
) -> impl std::future::Future<Output = mlua::Result<MultiValue>> {
    let weak = lua.weak();
    let entries: Result<Vec<Rc<TaskEntry>>, HostError> = (|| {
        let Value::Table(list) = ids else {
            return Err(HostError::invalid_argument(
                "h7.task.any(tasks): an array of tasks",
            ));
        };
        let mut entries = Vec::new();
        for value in list.sequence_values::<Value>() {
            let id = task_id(value.map_err(lua_error)?)?;
            entries.push(cx.tasks.borrow().get(id).ok_or_else(|| not_found(id))?);
        }
        if entries.is_empty() || entries.len() > MAX_TASKS {
            return Err(HostError::invalid_argument(format!(
                "h7.task.any: 1 to {MAX_TASKS} tasks"
            )));
        }
        Ok(entries)
    })();
    drop(lua);
    async move {
        let result = match entries {
            Err(error) => Err(error),
            Ok(entries) => {
                let waits = entries.iter().map(|entry| {
                    let mut done = entry.done.subscribe();
                    Box::pin(async move {
                        let _ = done.wait_for(|d| *d).await;
                    })
                });
                let ((), index, _) = futures_util::future::select_all(waits).await;
                Ok(entries[index].id)
            }
        };
        let lua = weak
            .try_upgrade()
            .ok_or_else(|| mlua::Error::runtime("the plugin's state is gone"))?;
        reply(&lua, result)
    }
}
#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::time::{Duration, Instant};

    use mlua::Value;

    use crate::error::HandlerError;
    use crate::test_util::{TestState, on_plugin_thread};

    const LONG: Duration = Duration::from_secs(10);

    fn state() -> TestState {
        let st = TestState::new();
        st.close_registry();
        st
    }

    async fn run_text(st: &TestState, source: &str) -> String {
        let values = st.run(source, LONG).await.unwrap();
        match values.into_iter().next() {
            Some(Value::String(text)) => text.to_string_lossy(),
            other => panic!("expected a string, got {other:?}"),
        }
    }

    #[test]
    fn a_task_runs_beside_its_caller_and_join_returns_its_value() {
        on_plugin_thread(|| async {
            let st = state();
            let text = run_text(
                &st,
                r#"
                local t = h7.task.spawn(function(self) h7.sleep(20) return "v" .. self.id end)
                local before = t:status()
                local value = t:join()
                return before .. " " .. value .. " " .. t:status() .. " " .. t:join()
            "#,
            )
            .await;
            assert_eq!(text, "running v1 done v1");
        });
    }

    #[test]
    fn join_raises_the_tasks_error_with_its_code() {
        on_plugin_thread(|| async {
            let st = state();
            let text = run_text(&st, r#"
                local a = h7.task.spawn(function() error({ code = "nope", message = "x" }) end)
                local b = h7.task.spawn(function() error("plain") end)
                local _, ea = pcall(a.join, a)
                local _, eb = pcall(b.join, b)
                return ea.code .. " " .. ea.message .. " " .. eb.code .. " " .. tostring(string.find(eb.message, "plain") ~= nil) .. " " .. a:status()
            "#).await;
            assert_eq!(text, "nope x failed true failed");
        });
    }

    #[test]
    fn a_task_ends_at_its_timeout() {
        on_plugin_thread(|| async {
            let st = state();
            let started = Instant::now();
            let text = run_text(
                &st,
                r#"
                local t = h7.task.spawn(function() h7.sleep(5000) end, { timeout = 50 })
                local _, e = pcall(t.join, t)
                return e.code .. " " .. t:status()
            "#,
            )
            .await;
            assert_eq!(text, "timeout timeout");
            assert!(started.elapsed() < Duration::from_secs(4));
        });
    }

    #[test]
    fn cancel_drops_the_running_call_then_runs_finally() {
        on_plugin_thread(|| async {
            let st = state();
            let started = Instant::now();
            let text = run_text(
                &st,
                r#"
                local ended
                local t = h7.task.spawn(function() h7.sleep(5000) return "late" end,
                    { finally = function(o) ended = o.status end })
                h7.sleep(10)
                t:cancel()
                t:cancel()
                local _, e = pcall(t.join, t)
                return e.code .. " " .. tostring(ended) .. " " .. t:status()
            "#,
            )
            .await;
            assert_eq!(text, "cancelled cancelled cancelled");
            assert!(started.elapsed() < Duration::from_secs(4));
        });
    }

    #[test]
    fn finally_sees_the_value_and_the_error() {
        on_plugin_thread(|| async {
            let st = state();
            let text = run_text(&st, r#"
                local seen = {}
                local ok = h7.task.spawn(function() return 7 end, { finally = function(o) table.insert(seen, o.status .. "=" .. o.value) end })
                local bad = h7.task.spawn(function() error({ code = "x", message = "m" }) end,
                    { finally = function(o) table.insert(seen, o.status .. "=" .. o.error.code .. "/" .. o.error.message) end })
                ok:join()
                pcall(bad.join, bad)
                return table.concat(seen, " ")
            "#).await;
            assert_eq!(text, "done=7 failed=x/m");
        });
    }

    #[test]
    fn children_end_with_their_parent_before_its_finally() {
        on_plugin_thread(|| async {
            let st = state();
            let text = run_text(&st, r#"
                local log = {}
                local child
                local parent = h7.task.spawn(function(self)
                    child = h7.task.spawn(function() h7.sleep(5000) end,
                        { parent = self, finally = function(o) table.insert(log, "child " .. o.status) end })
                    h7.sleep(10)
                    return "parent"
                end, { finally = function(o) table.insert(log, "parent " .. o.status) end })
                local value = parent:join()
                return value .. " | " .. table.concat(log, ", ") .. " | " .. child:status()
            "#).await;
            assert_eq!(text, "parent | child cancelled, parent done | cancelled");
        });
    }

    #[test]
    fn cancelling_a_parent_cancels_its_children() {
        on_plugin_thread(|| async {
            let st = state();
            let text = run_text(
                &st,
                r#"
                local child
                local parent = h7.task.spawn(function(self)
                    child = h7.task.spawn(function() h7.sleep(5000) end, { parent = self })
                    h7.sleep(5000)
                end)
                h7.sleep(20)
                parent:cancel()
                pcall(parent.join, parent)
                return parent:status() .. " " .. child:status()
            "#,
            )
            .await;
            assert_eq!(text, "cancelled cancelled");
        });
    }

    #[test]
    fn a_child_never_outlives_its_parents_deadline() {
        on_plugin_thread(|| async {
            let st = state();
            let started = Instant::now();
            let text = run_text(&st, r#"
                local child
                local parent = h7.task.spawn(function(self)
                    child = h7.task.spawn(function() h7.sleep(5000) end, { parent = self, timeout = 600000 })
                    child:join()
                end, { timeout = 100 })
                pcall(parent.join, parent)
                return child:status()
            "#).await;
            // The child's own deadline was cut to its parent's; whichever noticed first, it is over.
            assert!(text == "timeout" || text == "cancelled", "{text}");
            assert!(started.elapsed() < Duration::from_secs(4));
        });
    }

    #[test]
    fn any_returns_the_first_to_finish() {
        on_plugin_thread(|| async {
            let st = state();
            let text = run_text(
                &st,
                r#"
                local a = h7.task.spawn(function() h7.sleep(400) return "a" end)
                local b = h7.task.spawn(function() h7.sleep(20) return "b" end)
                local c = h7.task.spawn(function() h7.sleep(300) return "c" end)
                local first = h7.task.any({ a, b, c })
                return first:join() .. " " .. tostring(first == b)
            "#,
            )
            .await;
            assert_eq!(text, "b true");
        });
    }

    #[test]
    fn bad_calls_raise_codes() {
        on_plugin_thread(|| async {
            let st = state();
            let text = run_text(&st, r#"
                local function code(f, ...) local ok, e = pcall(f, ...) return ok and "ok" or e.code end
                local f = function() end
                return table.concat({
                    code(h7.task.spawn, 42),
                    code(h7.task.spawn, f, { timeout = 0 }),
                    code(h7.task.spawn, f, { timeout = 1.5 }),
                    code(h7.task.spawn, f, { timeout = 4 * 3600 * 1000 + 1 }),
                    code(h7.task.spawn, f, { finally = 3 }),
                    code(h7.task.spawn, f, { parent = 3 }),
                    code(h7.task.spawn, f, { parent = { id = 999 } }),
                    code(h7.task.any, {}),
                    code(h7.task.any, { 1 }),
                }, " ")
            "#).await;
            assert_eq!(
                text,
                "invalid_argument invalid_argument invalid_argument invalid_argument invalid_argument invalid_argument not_found invalid_argument invalid_argument"
            );
        });
    }

    #[test]
    fn at_most_64_tasks_run_at_once() {
        on_plugin_thread(|| async {
            let st = state();
            let text = run_text(
                &st,
                r#"
                local tasks = {}
                for i = 1, 64 do tasks[i] = h7.task.spawn(function() h7.sleep(5000) end) end
                local ok, e = pcall(h7.task.spawn, function() end)
                tasks[1]:cancel()
                pcall(tasks[1].join, tasks[1])
                local again = h7.task.spawn(function() return "ok" end)
                local out = e.code .. " " .. again:join()
                for _, t in tasks do t:cancel() end
                return out
            "#,
            )
            .await;
            assert_eq!(text, "limit ok");
        });
    }

    #[test]
    fn no_task_while_the_plugin_loads() {
        on_plugin_thread(|| async {
            let st = TestState::new();
            st.open_registry();
            let text = run_text(&st, r#"local ok, e = pcall(h7.task.spawn, function() end) return e.code .. ": " .. e.message"#).await;
            assert_eq!(
                text,
                "invalid_argument: h7.task.spawn cannot be called while the plugin loads"
            );
        });
    }

    #[test]
    fn a_caller_that_stops_waiting_leaves_the_task_running() {
        on_plugin_thread(|| async {
            let st = state();
            // The joining call runs out of budget; the task does not care.
            let first = st.call(&st.function(r#"saved = h7.task.spawn(function() h7.sleep(100) return "done" end) saved:join()"#), (), Duration::from_millis(30)).await;
            assert!(matches!(first, Err(HandlerError::Budget)), "{first:?}");
            assert_eq!(
                run_text(&st, r#"return saved:join() .. " " .. saved:status()"#).await,
                "done done"
            );
        });
    }
}
