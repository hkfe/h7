//! Tool handlers (plugin API v3 14.1): `Tools:Handle(name, fn)` keeps one
//! handler per tool the manifest declares under `[tools.<name>]`, and
//! [`serve`] runs it for the host and turns what it returns into the
//! text a model reads.
//!
//! The host lists the tools from the manifest; the code only gives each
//! a handler, as it loads, as for hooks. A later `Handle` is refused. A
//! handle's `Disconnect` drops the handler; the host then hears "no
//! handler" when it calls.
//!
//! The handler runs as a task of its own, queued for the next
//! [`Vm::deliver`](crate::rt::Vm::deliver), so it may wait like any task.
//! It gets the input as a Luau value and `{ Thread = address? }`. It
//! returns a string (the text), `{ Text = s }`, `{ Json = v }` (sent as
//! JSON text) or `{ Error = s }` (text the model reads as an error). An
//! error it raises is the plugin's own: a coded one keeps its code, and
//! the host words it for the model by its class.
//!
//! A call past its tool's `timeout_ms` is stopped: the host calls
//! [`stop`], and the handler's task never runs again, whatever it waits
//! on.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::Arc;

use h7_errors::codes;
use mlua::thread::ThreadStatus;
use mlua::{
    Function, Lua, MultiValue, RegistryKey, Table, Thread, UserData, UserDataMethods, Value,
};

use crate::bridge::LocalFn;
use crate::error::{INTERNAL, SERVICE_UNDECLARED, bad_argument, thrown};
use crate::exports::copy_of;
use crate::faults::cause_of;
use crate::future::Failure;
use crate::rt::Entry;
use crate::rt::reactive::from_json;
use crate::rt::signal::{self, OnError};

/// The body of a tool's task. `pcall` keeps what the handler raised, so
/// a coded error keeps its code. An overrun is not caught: the budget
/// stays tripped, and the scheduler runs the task's `on_error`.
const RUNNER: &str = "local f, reply, input, cx = ...\nreply(pcall(f, input, cx))";

/// What the host hears back from one handler.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// The handler answered: the text, and whether the model reads it as
    /// an error (`{ Error = ... }`).
    Output { text: String, is_error: bool },
    /// The plugin has no handler for the tool: it never gave one, or it
    /// disconnected it.
    NoHandler,
    /// The handler raised an error, overran, or returned something that
    /// is not a tool's output. An uncoded error is `h7/tools_failed`.
    Failed(Failure),
}

/// Where [`serve`] sends the handler's outcome, once. It is dropped
/// unsent when the VM unloads while the handler runs.
pub type Reply = Box<dyn FnOnce(Outcome)>;

/// One VM's handlers (app data, made the first time it is needed).
struct Held {
    /// Set once the plugin has loaded.
    done: Cell<bool>,
    /// By tool name: the handler and the id of the `Handle` that set it.
    handlers: RefCell<BTreeMap<String, (u64, RegistryKey)>>,
    next: Cell<u64>,
    /// By the host's call number: the task of each handler that may still
    /// run, for [`stop`].
    running: RefCell<BTreeMap<u64, Thread>>,
    /// [`RUNNER`], compiled once.
    runner: Function,
}

fn held(lua: &Lua) -> mlua::Result<Rc<Held>> {
    if let Some(held) = lua.app_data_ref::<Rc<Held>>() {
        return Ok(Rc::clone(&held));
    }
    let runner = lua.load(RUNNER).set_name("=h7.tool").into_function()?;
    let held = Rc::new(Held {
        done: Cell::new(false),
        handlers: RefCell::default(),
        next: Cell::new(1),
        running: RefCell::default(),
        runner,
    });
    lua.try_set_app_data(Rc::clone(&held))
        .map_err(|_| thrown(INTERNAL, "the tool state could not be set up"))?;
    Ok(held)
}

/// What `Tools:Handle` returns: `Disconnect()` drops the handler.
struct Handle {
    tool: String,
    id: u64,
}

impl UserData for Handle {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("Disconnect", |lua, this, ()| {
            let held = held(lua)?;
            let mut handlers = held.handlers.borrow_mut();
            if handlers
                .get(&this.tool)
                .is_some_and(|(id, _)| *id == this.id)
            {
                handlers.remove(&this.tool);
            }
            Ok(())
        });
    }
}

/// The `Tools` table a plugin's `h7:GetService('Tools')` returns: the
/// generated one and `Handle`. `names` are the tools its manifest
/// declares under `[tools]`: `Handle` refuses any other.
pub fn tools_local(names: BTreeSet<String>) -> LocalFn {
    let names = Arc::new(names);
    Arc::new(move |lua: &Lua, generated: Option<Table>| {
        let Some(generated) = generated else {
            return Err(thrown(
                SERVICE_UNDECLARED,
                "Tools is not declared: add it under [services] in plugin.toml",
            ));
        };
        let table = lua.create_table()?;
        for pair in generated.pairs::<Value, Value>() {
            let (key, value) = pair?;
            table.raw_set(key, value)?;
        }
        let names = Arc::clone(&names);
        let handle = lua.create_function(move |lua, (_this, name, f): (Value, Value, Value)| {
            handle(lua, &names, name, f)
        })?;
        table.raw_set("Handle", handle)?;
        table.set_readonly(true);
        Ok::<_, mlua::Error>(table)
    })
}

/// `Tools:Handle(name, fn)`: one handler per tool, while the plugin loads.
fn handle(lua: &Lua, names: &BTreeSet<String>, name: Value, f: Value) -> mlua::Result<Handle> {
    let name = match name {
        Value::String(s) => s.to_str()?.to_string(),
        other => {
            return Err(bad_argument(format!(
                "Tools:Handle takes a tool's name from [tools] in plugin.toml, not a {}",
                other.type_name()
            )));
        }
    };
    let Value::Function(f) = f else {
        return Err(bad_argument(format!(
            "Tools:Handle({name:?}, fn) takes the handler as a function"
        )));
    };
    if !names.contains(&name) {
        return Err(bad_argument(format!(
            "{name} is not declared: add [tools.{name}] with a description to plugin.toml"
        )));
    }
    let held = held(lua)?;
    if held.done.get() {
        return Err(bad_argument(format!(
            "Tools:Handle({name:?}) runs as the plugin loads: give every handler in init.luau"
        )));
    }
    let mut handlers = held.handlers.borrow_mut();
    if handlers.contains_key(&name) {
        return Err(bad_argument(format!(
            "{name} has a handler already; a tool has one handler"
        )));
    }
    let id = held.next.get();
    held.next.set(id + 1);
    handlers.insert(name.clone(), (id, lua.create_registry_value(f)?));
    Ok(Handle { tool: name, id })
}

/// Ends the plugin's load for tools: a later `Tools:Handle` is refused.
/// Returns the tools it gave a handler, sorted. The host calls it once
/// the load entry returns.
pub fn loaded(lua: &Lua) -> Vec<String> {
    match held(lua) {
        Ok(held) => {
            held.done.set(true);
            held.handlers.borrow().keys().cloned().collect()
        }
        Err(_) => Vec::new(),
    }
}

/// Runs the plugin's handler for `tool` (its name in `[tools]`) with
/// `input_json` (the model's input, a JSON object) and `thread` (the
/// calling thread's address, when known), as a task queued for the next
/// [`Vm::deliver`](crate::rt::Vm::deliver). `call` is the host's number
/// for the call, which [`stop`] takes. `named` is the tool's H7 name
/// (`<plugin>.<tool>`), which a failure's message starts with. `reply`
/// gets the outcome once. With no handler it gets [`Outcome::NoHandler`]
/// at once.
///
/// Input that is not JSON is the caller's fault, not the plugin's:
/// `reply` gets a failure and this returns `Ok`. When the task cannot
/// start for another reason (the input does not fit in the VM's heap),
/// `reply` gets a failure and the error comes back too.
pub fn serve(
    lua: &Lua,
    call: u64,
    named: &str,
    tool: &str,
    input_json: &str,
    thread: Option<&str>,
    reply: Reply,
) -> mlua::Result<()> {
    let reply = Rc::new(RefCell::new(Some(reply)));
    let input: serde_json::Value = match serde_json::from_str(input_json) {
        Ok(input) => input,
        Err(e) => {
            let why = format!("the input is not JSON: {e}");
            send(&reply, Outcome::Failed(failed(named, &why)));
            return Ok(());
        }
    };
    let out = begin(lua, call, named, tool, &input, thread, &reply);
    if let Err(err) = &out {
        let why = format!("the tool could not start: {}", cause_of(&err.to_string()));
        send(&reply, Outcome::Failed(failed(named, &why)));
    }
    out
}

/// Stops the handler of the host's call `call`, which ran past its
/// tool's timeout: its task is dropped, queued or waiting, so it never
/// runs again, and it answers nothing. False when it had ended already.
pub fn stop(lua: &Lua, call: u64) -> mlua::Result<bool> {
    let held = held(lua)?;
    let task = held.running.borrow_mut().remove(&call);
    let Some(task) = task.filter(|t| t.status() == ThreadStatus::Resumable) else {
        return Ok(false);
    };
    signal::abandon(lua, &task)?;
    Ok(true)
}

/// Sends `outcome` unless something was sent already.
fn send(reply: &Rc<RefCell<Option<Reply>>>, outcome: Outcome) {
    if let Some(reply) = reply.borrow_mut().take() {
        reply(outcome);
    }
}

/// `h7/tools_failed` for the tool H7 names `named`, with its message
/// filled.
fn failed(named: &str, why: &str) -> Failure {
    let code = codes::TOOLS_FAILED;
    let next = (h7_errors::global().get(code))
        .map(|s| s.next.to_string())
        .unwrap_or_default();
    Failure {
        code: code.to_string(),
        message: format!("{named} failed: {why}"),
        next,
    }
}

/// [`serve`] up to the queued task.
fn begin(
    lua: &Lua,
    call: u64,
    named: &str,
    tool: &str,
    input: &serde_json::Value,
    thread: Option<&str>,
    reply: &Rc<RefCell<Option<Reply>>>,
) -> mlua::Result<()> {
    let held = held(lua)?;
    let f: Option<Function> = match held.handlers.borrow().get(tool) {
        Some((_, key)) => Some(lua.registry_value(key)?),
        None => None,
    };
    let Some(f) = f else {
        send(reply, Outcome::NoHandler);
        return Ok(());
    };
    let input = from_json(lua, input)?;
    let cx = lua.create_table()?;
    if let Some(thread) = thread {
        cx.raw_set("Thread", thread)?;
    }
    cx.set_readonly(true);
    let answer = {
        let reply = Rc::clone(reply);
        let named = named.to_string();
        lua.create_function(move |lua, out: MultiValue| {
            let mut out = out.into_iter();
            let ok = matches!(out.next(), Some(Value::Boolean(true)));
            let first = out.next().unwrap_or(Value::Nil);
            let outcome = if ok {
                match output(&first) {
                    Ok((text, is_error)) => Outcome::Output { text, is_error },
                    Err(NotOutput(why)) => Outcome::Failed(failed(&named, &why)),
                }
            } else {
                let raised = crate::errors::checked(lua, first)?;
                let failure = crate::tasks::failure_of(&raised);
                if failure.code == codes::PLUGIN_TASK_FAILED.as_str() {
                    Outcome::Failed(failed(&named, &failure.message))
                } else {
                    Outcome::Failed(failure)
                }
            };
            send(&reply, outcome);
            Ok(())
        })?
    };
    let task = lua.create_thread(held.runner.clone())?;
    {
        // A task that ended can no longer be stopped: forget it.
        let mut running = held.running.borrow_mut();
        running.retain(|_, t| t.status() == ThreadStatus::Resumable);
        running.insert(call, task.clone());
    }
    let on_error: OnError = {
        let reply = Rc::clone(reply);
        let named = named.to_string();
        Box::new(move |err| {
            let why = cause_of(&err.to_string());
            send(&reply, Outcome::Failed(failed(&named, &why)));
        })
    };
    let name: Rc<str> = format!("tool:{named}").into();
    let args = vec![
        Value::Function(f),
        Value::Function(answer),
        input,
        Value::Table(cx),
    ];
    signal::queue(
        lua,
        task,
        MultiValue::from_vec(args),
        Entry::Call,
        Some(name),
        on_error,
    )
}

/// Why what a handler returned is not a tool's output: the failure's
/// message.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
struct NotOutput(String);

impl From<mlua::Error> for NotOutput {
    fn from(e: mlua::Error) -> NotOutput {
        NotOutput(cause_of(&e.to_string()))
    }
}

fn not(why: String) -> NotOutput {
    NotOutput(why)
}

/// What a handler returned, as the text a model reads and whether it is
/// an error. Err: why it is not a tool's output.
fn output(v: &Value) -> Result<(String, bool), NotOutput> {
    const SHAPES: &str = "return a string, { Text = s }, { Json = v } or { Error = s }";
    let t = match v {
        Value::String(s) => return Ok((s.to_string_lossy(), false)),
        Value::Table(t) => t,
        other => {
            return Err(not(format!(
                "it returned a {}: {SHAPES}",
                other.type_name()
            )));
        }
    };
    let mut found: Option<(String, Value)> = None;
    for pair in t.pairs::<Value, Value>() {
        let (k, v) = pair?;
        let key = match &k {
            Value::String(s) => s.to_string_lossy(),
            other => {
                return Err(not(format!(
                    "it returned a table with a {} key: {SHAPES}",
                    other.type_name()
                )));
            }
        };
        if !matches!(key.as_str(), "Text" | "Json" | "Error") {
            return Err(not(format!("it returned a table with {key:?}: {SHAPES}")));
        }
        if found.is_some() {
            return Err(not(format!("it returned a table with two keys: {SHAPES}")));
        }
        found = Some((key, v));
    }
    let Some((key, v)) = found else {
        return Err(not(format!("it returned an empty table: {SHAPES}")));
    };
    match (key.as_str(), v) {
        ("Json", v) => copy_of(&v)
            .map(|json| (json.to_string(), false))
            .map_err(|why| not(format!("its Json cannot be sent: {why}"))),
        ("Text", Value::String(s)) => Ok((s.to_string_lossy(), false)),
        ("Error", Value::String(s)) => Ok((s.to_string_lossy(), true)),
        (key, other) => Err(not(format!(
            "{key} = a {}, where a string goes",
            other.type_name()
        ))),
    }
}
