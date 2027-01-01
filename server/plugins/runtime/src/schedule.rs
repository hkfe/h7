//! Scheduled runs (plugin API v3 23.5): `Schedule:On(name, fn)` keeps one
//! handler per job the manifest declares under `[schedule.<name>]`, and
//! [`serve`] runs it when the schedule service fires the job.
//!
//! `Schedule:Set`, `Cancel` and `List` are the generated calls. `On` may
//! be called at any time, once per job until its handle's `Disconnect`.
//! The handle lives in the VM: when the plugin stops it goes, and the job
//! stays with the service, which fires it again once the plugin is back.
//!
//! The handler runs as a task of its own, queued for the next
//! [`Vm::deliver`](crate::rt::Vm::deliver). It gets
//! `{ Name, DueMs, LateMs, Missed, Payload? }`. It runs with caller kind
//! `schedule` (contract 5): what it sends goes to the person's most
//! recently active window, and it may not ask, start a turn or send to an
//! agent (`h7/schedule_no_person`), nor may the tasks it spawns. Its
//! return value is ignored. The host gives it 30 s: past that, [`expire`]
//! marks it, and it stops at its next wait.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::c_void;
use std::rc::Rc;
use std::sync::Arc;

use h7_errors::codes;
use h7_services_api::pb::schedule::FiredEvent;
use mlua::{Function, Lua, MultiValue, RegistryKey, Table, UserData, UserDataMethods, Value};

use crate::bridge::LocalFn;
use crate::error::{INTERNAL, SERVICE_UNDECLARED, bad_argument, thrown};
use crate::faults::cause_of;
use crate::future::Failure;
use crate::rt::Entry;
use crate::rt::signal::{self, OnError};
use crate::ui::intent;

/// The body of a run's task. `pcall` keeps what the handler raised, so a
/// coded error keeps its code. An overrun is not caught: the scheduler
/// runs the task's `on_error`.
const RUNNER: &str = "local f, reply, run = ...\nreply(pcall(f, run))";

/// The calls a scheduled run may not make, with what each would do: no
/// person is there to see a turn start or to answer.
pub const NO_PERSON: &[(&str, &str, &str)] = &[
    ("thread", "send", "start a turn"),
    ("thread", "steer", "start a turn"),
    ("thread", "queue_send_now", "start a turn"),
    ("thread", "spawn_agent", "send to an agent"),
];

/// What the host hears back from one run.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// The handler returned.
    Done,
    /// The plugin has no handler for the job: it never gave one, or it
    /// disconnected it.
    NoHandler,
    /// The handler raised an error or overran.
    Failed(Failure),
}

/// Where [`serve`] sends the run's outcome, once. It is dropped unsent
/// when the VM unloads while the handler runs.
pub type Reply = Box<dyn FnOnce(Outcome)>;

/// One VM's handlers and runs (app data, made the first time it is
/// needed).
struct Held {
    /// By job name: the handler and the id of the `On` that set it.
    handlers: RefCell<BTreeMap<String, (u64, RegistryKey)>>,
    next: Cell<u64>,
    /// The runs whose handler has not ended, by the host's run id: the
    /// task's thread, and whether it is past its deadline (it then stops
    /// at its next wait).
    runs: RefCell<BTreeMap<u64, (*const c_void, bool)>>,
    /// [`RUNNER`], compiled once.
    runner: Function,
}

fn held(lua: &Lua) -> mlua::Result<Rc<Held>> {
    if let Some(held) = lua.app_data_ref::<Rc<Held>>() {
        return Ok(Rc::clone(&held));
    }
    let runner = lua.load(RUNNER).set_name("=h7.schedule").into_function()?;
    let held = Rc::new(Held {
        handlers: RefCell::default(),
        next: Cell::new(1),
        runs: RefCell::default(),
        runner,
    });
    lua.try_set_app_data(Rc::clone(&held))
        .map_err(|_| thrown(INTERNAL, "the schedule state could not be set up"))?;
    Ok(held)
}

/// What `Schedule:On` returns: `Disconnect()` drops the handler.
struct Handle {
    job: String,
    id: u64,
}

impl UserData for Handle {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("Disconnect", |lua, this, ()| {
            let held = held(lua)?;
            let mut handlers = held.handlers.borrow_mut();
            if handlers
                .get(&this.job)
                .is_some_and(|(id, _)| *id == this.id)
            {
                handlers.remove(&this.job);
            }
            Ok(())
        });
    }
}

/// The `Schedule` table a plugin's `h7:GetService('Schedule')` returns:
/// the generated one and `On`. `names` are the jobs its manifest declares
/// under `[schedule]`: `On` refuses any other.
pub fn schedule_local(names: BTreeSet<String>) -> LocalFn {
    let names = Arc::new(names);
    Arc::new(move |lua: &Lua, generated: Option<Table>| {
        let Some(generated) = generated else {
            return Err(thrown(
                SERVICE_UNDECLARED,
                "Schedule is not declared: add a [schedule.<name>] table with a why to plugin.toml",
            ));
        };
        let table = lua.create_table()?;
        for pair in generated.pairs::<Value, Value>() {
            let (key, value) = pair?;
            table.raw_set(key, value)?;
        }
        let names = Arc::clone(&names);
        let on = lua.create_function(move |lua, (_this, name, f): (Value, Value, Value)| {
            on(lua, &names, name, f)
        })?;
        table.raw_set("On", on)?;
        table.set_readonly(true);
        Ok::<_, mlua::Error>(table)
    })
}

/// `Schedule:On(name, fn)`: one handler per declared job.
fn on(lua: &Lua, names: &BTreeSet<String>, name: Value, f: Value) -> mlua::Result<Handle> {
    let name = match name {
        Value::String(s) => s.to_str()?.to_string(),
        other => {
            return Err(bad_argument(format!(
                "Schedule:On takes a job's name from [schedule] in plugin.toml, not a {}",
                other.type_name()
            )));
        }
    };
    let Value::Function(f) = f else {
        return Err(bad_argument(format!(
            "Schedule:On({name:?}, fn) takes the handler as a function"
        )));
    };
    if !names.contains(&name) {
        return Err(thrown(
            codes::SCHEDULE_UNDECLARED,
            format!(
                "{name} is not a job the plugin declares: add [schedule.{name}] with why = \"...\" to plugin.toml"
            ),
        ));
    }
    let held = held(lua)?;
    let mut handlers = held.handlers.borrow_mut();
    if handlers.contains_key(&name) {
        return Err(bad_argument(format!(
            "{name} has a handler already; a job has one handler until its handle's Disconnect"
        )));
    }
    let id = held.next.get();
    held.next.set(id + 1);
    handlers.insert(name.clone(), (id, lua.create_registry_value(f)?));
    Ok(Handle { job: name, id })
}

/// The jobs the plugin gave a handler so far, sorted.
pub fn handled(lua: &Lua) -> Vec<String> {
    match held(lua) {
        Ok(held) => held.handlers.borrow().keys().cloned().collect(),
        Err(_) => Vec::new(),
    }
}

/// The error a scheduled run gets for a call that needs a person: `what`
/// says what the call would do (`start a turn`).
pub fn no_person(what: &str) -> mlua::Error {
    thrown(
        codes::SCHEDULE_NO_PERSON,
        format!("a scheduled run cannot {what}: no person is there"),
    )
}

/// What the call `service.method` would do that a scheduled run may not,
/// if it is one of [`NO_PERSON`].
pub fn needs_person(service: &str, method: &str) -> Option<&'static str> {
    (NO_PERSON.iter())
        .find(|(s, m, _)| *s == service && *m == method)
        .map(|(_, _, what)| *what)
}

/// Runs the plugin's handler for `fired.name` as run `id` (the host's
/// number for it), as a task queued for the next
/// [`Vm::deliver`](crate::rt::Vm::deliver). `reply` gets the outcome once.
/// With no handler it gets [`Outcome::NoHandler`] at once. When the task
/// cannot start (the payload does not fit in the VM's heap), `reply` gets
/// a failure and the error comes back too.
pub fn serve(lua: &Lua, id: u64, fired: &FiredEvent, reply: Reply) -> mlua::Result<()> {
    let reply = Rc::new(RefCell::new(Some(reply)));
    let out = begin(lua, id, fired, &reply);
    if let Err(err) = &out {
        let why = format!("the run could not start: {}", cause_of(&err.to_string()));
        send(&reply, Outcome::Failed(failed(&fired.name, &why)));
    }
    out
}

/// Sends `outcome` unless something was sent already.
fn send(reply: &Rc<RefCell<Option<Reply>>>, outcome: Outcome) {
    if let Some(reply) = reply.borrow_mut().take() {
        reply(outcome);
    }
}

/// `h7/plugin_task_failed` for job `name`, with its message.
fn failed(name: &str, why: &str) -> Failure {
    Failure {
        code: codes::PLUGIN_TASK_FAILED.to_string(),
        message: format!("the scheduled run of {name} failed: {why}"),
        next: String::new(),
    }
}

/// Run `id` has ended: it is no longer tracked.
fn ended(lua: &Lua, id: u64) {
    if let Ok(held) = held(lua) {
        held.runs.borrow_mut().remove(&id);
    }
}

/// [`serve`] up to the queued task.
fn begin(
    lua: &Lua,
    id: u64,
    fired: &FiredEvent,
    reply: &Rc<RefCell<Option<Reply>>>,
) -> mlua::Result<()> {
    let held = held(lua)?;
    let f: Option<Function> = match held.handlers.borrow().get(&fired.name) {
        Some((_, key)) => Some(lua.registry_value(key)?),
        None => None,
    };
    let Some(f) = f else {
        send(reply, Outcome::NoHandler);
        return Ok(());
    };
    let run = lua.create_table()?;
    run.raw_set("Name", fired.name.as_str())?;
    run.raw_set("DueMs", fired.due_ms as f64)?;
    run.raw_set("LateMs", fired.late_ms as f64)?;
    run.raw_set("Missed", fired.missed)?;
    if let Some(payload) = &fired.payload {
        run.raw_set("Payload", lua.create_buffer(payload)?)?;
    }
    run.set_readonly(true);
    let answer = {
        let reply = Rc::clone(reply);
        let name = fired.name.clone();
        lua.create_function(move |lua, out: MultiValue| {
            ended(lua, id);
            let mut out = out.into_iter();
            let ok = matches!(out.next(), Some(Value::Boolean(true)));
            let outcome = if ok {
                Outcome::Done
            } else {
                let raised = crate::errors::checked(lua, out.next().unwrap_or(Value::Nil))?;
                let failure = crate::tasks::failure_of(&raised);
                if failure.code == codes::PLUGIN_TASK_FAILED.as_str() {
                    Outcome::Failed(failed(&name, &failure.message))
                } else {
                    Outcome::Failed(failure)
                }
            };
            send(&reply, outcome);
            Ok(())
        })?
    };
    let task = lua.create_thread(held.runner.clone())?;
    // The run and what it spawns act for no person (contract 5).
    intent::adopt_scheduled(lua, &task)?;
    held.runs
        .borrow_mut()
        .insert(id, (task.to_pointer(), false));
    let on_error: OnError = {
        let reply = Rc::clone(reply);
        let name = fired.name.clone();
        let weak = lua.weak();
        Box::new(move |err| {
            if let Some(lua) = weak.try_upgrade() {
                ended(&lua, id);
            }
            let why = cause_of(&err.to_string());
            send(&reply, Outcome::Failed(failed(&name, &why)));
        })
    };
    let label: Rc<str> = format!("schedule:{}", fired.name).into();
    let args = vec![
        Value::Function(f),
        Value::Function(answer),
        Value::Table(run),
    ];
    let queued = signal::queue(
        lua,
        task,
        MultiValue::from_vec(args),
        Entry::Call,
        Some(label),
        on_error,
    );
    if queued.is_err() {
        ended(lua, id);
    }
    queued
}

/// Run `id` passed its deadline: its task stops at its next wait. False
/// when it had ended already.
pub fn expire(lua: &Lua, id: u64) -> bool {
    let Ok(held) = held(lua) else {
        return false;
    };
    let mut runs = held.runs.borrow_mut();
    match runs.get_mut(&id) {
        Some((_, expired)) => {
            *expired = true;
            true
        }
        None => false,
    }
}

/// Whether the task that runs now is a scheduled run past its deadline:
/// `Future:Await` then stops it, as it stops a cancelled task.
pub(crate) fn stop_if_expired(lua: &Lua) -> mlua::Result<()> {
    let Some(task) = signal::current(lua) else {
        return Ok(());
    };
    let Some(held) = lua.app_data_ref::<Rc<Held>>().map(|h| Rc::clone(&h)) else {
        return Ok(());
    };
    let ptr = task.to_pointer();
    let mut runs = held.runs.borrow_mut();
    let past = (runs.iter())
        .find(|(_, (t, expired))| *t == ptr && *expired)
        .map(|(id, _)| *id);
    if let Some(id) = past {
        runs.remove(&id);
        return Err(thrown(
            codes::CANCELLED,
            "the scheduled run passed its 30 s deadline, so it stops",
        ));
    }
    Ok(())
}

/// How many runs have not ended.
pub fn running(lua: &Lua) -> usize {
    lua.app_data_ref::<Rc<Held>>()
        .map_or(0, |h| h.runs.borrow().len())
}
