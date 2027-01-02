//! Context providers (plugin API v3 23.3): `Context:Provide(source,
//! handlers)` serves one source the manifest declares under
//! `[context.<source>]`, and [`serve`] runs its `Search` or `Fetch` for
//! the host.
//!
//! The host lists the sources from the manifest; the code gives each its
//! handlers. `Provide` returns a handle, and may run at any time, not
//! only as the plugin loads: `Disconnect` drops the handlers, and the
//! source may then be provided again. A source has one provider at a
//! time: a second `Provide` while the first holds it is refused. With no
//! provider, the host hears "no provider" when it asks.
//!
//! Each handler runs as a task of its own, queued for the next
//! [`Vm::deliver`](crate::rt::Vm::deliver), so it may wait like any task.
//! `Search(query, thread)` returns a list of `Choice` tables
//! (`{ Id, Label, Detail?, Group?, Keywords? }`). `Fetch(id, thread)`
//! returns `{ Title?, Text, Kind? }`: `Title` defaults to the id and
//! `Kind` to the source's first kind, and a `Kind` the source does not
//! declare is a fault. An error a handler raises is the plugin's own. A
//! call past its deadline is stopped: the host calls [`stop`], and the
//! handler's task never runs again, whatever it waits on.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::Arc;

use h7_services_api::pb::intents as i;
use mlua::thread::ThreadStatus;
use mlua::{
    Function, Lua, MultiValue, RegistryKey, Table, Thread, UserData, UserDataMethods, Value,
};

use crate::bridge::LocalFn;
use crate::error::{INTERNAL, SERVICE_UNDECLARED, bad_argument, thrown};
use crate::faults::cause_of;
use crate::future::Failure;
use crate::rt::Entry;
use crate::rt::signal::{self, OnError};

/// The body of a handler's task. `pcall` keeps what the handler raised,
/// so a coded error keeps its code. An overrun is not caught: the budget
/// stays tripped, and the scheduler runs the task's `on_error`.
const RUNNER: &str = "local f, reply, a, thread = ...\nreply(pcall(f, a, thread))";

/// An item a provider's `Fetch` gave, before the host cuts its text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub kind: String,
    pub title: String,
    pub text: String,
}

/// What the host hears back from one handler.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// `Search` answered, with at most the limit it was given.
    Choices(Vec<i::AskChoice>),
    /// `Fetch` answered.
    Item(Item),
    /// The source has no provider: the code never provided it, or it
    /// disconnected.
    NoProvider,
    /// The handler raised an error, overran, or returned what is not a
    /// search's or a fetch's answer. An uncoded error is a fault of the
    /// plugin (`h7/context_failed`).
    Failed(Failure),
}

/// Where [`serve`] sends the handler's outcome, once. It is dropped
/// unsent when the VM unloads while the handler runs.
pub type Reply = Box<dyn FnOnce(Outcome)>;

/// What the host asks of a source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    /// `Search(query, thread)`, giving at most `limit` choices.
    Search { query: String, limit: u32 },
    /// `Fetch(id, thread)`.
    Fetch { id: String },
}

/// One source's handlers, and the id of the handle that gave them.
struct Provider {
    id: u64,
    search: RegistryKey,
    fetch: RegistryKey,
}

/// One VM's providers (app data, made the first time it is needed).
struct Held {
    /// By source name.
    providers: RefCell<BTreeMap<String, Provider>>,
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
    let runner = lua.load(RUNNER).set_name("=h7.context").into_function()?;
    let held = Rc::new(Held {
        providers: RefCell::default(),
        next: Cell::new(1),
        running: RefCell::default(),
        runner,
    });
    lua.try_set_app_data(Rc::clone(&held))
        .map_err(|_| thrown(INTERNAL, "the context state could not be set up"))?;
    Ok(held)
}

/// What `Context:Provide` returns: `Disconnect()` drops the handlers.
struct Handle {
    source: String,
    id: u64,
}

impl UserData for Handle {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("Disconnect", |lua, this, ()| {
            let held = held(lua)?;
            let mut providers = held.providers.borrow_mut();
            if providers.get(&this.source).is_some_and(|p| p.id == this.id) {
                providers.remove(&this.source);
            }
            Ok(())
        });
    }
}

/// The `Context` table a plugin's `h7:GetService('Context')` returns: the
/// generated one and `Provide`. `sources` are the sources its manifest
/// declares under `[context]`, each with its kinds: `Provide` refuses
/// any other.
pub fn context_local(sources: BTreeMap<String, Vec<String>>) -> LocalFn {
    let names: Arc<BTreeSet<String>> = Arc::new(sources.into_keys().collect());
    Arc::new(move |lua: &Lua, generated: Option<Table>| {
        let Some(generated) = generated else {
            return Err(thrown(
                SERVICE_UNDECLARED,
                "Context is not declared: add a [context.<source>] to plugin.toml",
            ));
        };
        let table = lua.create_table()?;
        for pair in generated.pairs::<Value, Value>() {
            let (key, value) = pair?;
            table.raw_set(key, value)?;
        }
        let names = Arc::clone(&names);
        let provide = lua.create_function(
            move |lua, (_this, source, handlers): (Value, Value, Value)| {
                provide(lua, &names, source, handlers)
            },
        )?;
        table.raw_set("Provide", provide)?;
        table.set_readonly(true);
        Ok::<_, mlua::Error>(table)
    })
}

/// `Context:Provide(source, { Search = fn, Fetch = fn })`.
fn provide(
    lua: &Lua,
    names: &BTreeSet<String>,
    source: Value,
    handlers: Value,
) -> mlua::Result<Handle> {
    let source = match source {
        Value::String(s) => s.to_str()?.to_string(),
        other => {
            return Err(bad_argument(format!(
                "Context:Provide takes a source's name from [context] in plugin.toml, not a {}",
                other.type_name()
            )));
        }
    };
    if !names.contains(&source) {
        return Err(bad_argument(format!(
            "{source} is not declared: add [context.{source}] with doc, model_doc and kinds to plugin.toml"
        )));
    }
    let Value::Table(handlers) = handlers else {
        return Err(bad_argument(format!(
            "Context:Provide({source:?}, handlers) takes {{ Search = fn, Fetch = fn }}"
        )));
    };
    let handler = |key: &str| -> mlua::Result<Function> {
        match handlers.raw_get::<Value>(key)? {
            Value::Function(f) => Ok(f),
            _ => Err(bad_argument(format!(
                "Context:Provide({source:?}, handlers): {key} is a function"
            ))),
        }
    };
    let (search, fetch) = (handler("Search")?, handler("Fetch")?);
    for pair in handlers.pairs::<Value, Value>() {
        let (key, _) = pair?;
        if !key_in(&key, &["Search", "Fetch"]) {
            return Err(bad_argument(format!(
                "Context:Provide({source:?}, handlers) takes only Search and Fetch"
            )));
        }
    }
    let held = held(lua)?;
    let mut providers = held.providers.borrow_mut();
    if providers.contains_key(&source) {
        return Err(bad_argument(format!(
            "{source} has a provider already; Disconnect its handle first"
        )));
    }
    let id = held.next.get();
    held.next.set(id + 1);
    providers.insert(
        source.clone(),
        Provider {
            id,
            search: lua.create_registry_value(search)?,
            fetch: lua.create_registry_value(fetch)?,
        },
    );
    Ok(Handle { source, id })
}

/// The sources that have a provider now, sorted.
pub fn provided(lua: &Lua) -> Vec<String> {
    match held(lua) {
        Ok(held) => held.providers.borrow().keys().cloned().collect(),
        Err(_) => Vec::new(),
    }
}

/// One call the host makes of a source.
#[derive(Debug, Clone, Copy)]
pub struct Asked<'a> {
    /// The host's number for the call, which [`stop`] takes.
    pub call: u64,
    /// The source's id (`<plugin>.<source>`), which a failure's message
    /// starts with.
    pub named: &'a str,
    /// Its name in `[context]`.
    pub source: &'a str,
    /// The kinds it declares, first the default.
    pub kinds: &'a [String],
    pub ask: &'a Ask,
    /// The thread that asks.
    pub thread: &'a str,
}

/// Runs the handler `asked` names, as a task queued for the next
/// [`Vm::deliver`](crate::rt::Vm::deliver). `reply` gets the outcome
/// once. With no provider it gets [`Outcome::NoProvider`] at once.
///
/// When the task cannot start, `reply` gets a failure and the error
/// comes back too.
pub fn serve(lua: &Lua, asked: Asked<'_>, reply: Reply) -> mlua::Result<()> {
    let reply = Rc::new(RefCell::new(Some(reply)));
    let out = begin(lua, asked, &reply);
    if let Err(err) = &out {
        let why = format!("it could not start: {}", cause_of(&err.to_string()));
        send(&reply, Outcome::Failed(failed(asked.named, &why)));
    }
    out
}

/// Stops the handler of the host's call `call`, which ran past its
/// deadline: its task is dropped, queued or waiting, so it never runs
/// again, and it answers nothing. False when it had ended already.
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

/// `h7/context_failed` for the source H7 names `named`.
fn failed(named: &str, why: &str) -> Failure {
    let code = h7_errors::codes::CONTEXT_FAILED;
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
fn begin(lua: &Lua, asked: Asked<'_>, reply: &Rc<RefCell<Option<Reply>>>) -> mlua::Result<()> {
    let Asked {
        call,
        named,
        source,
        kinds,
        ask,
        thread,
    } = asked;
    let held = held(lua)?;
    let f: Option<Function> = match held.providers.borrow().get(source) {
        Some(p) => Some(lua.registry_value(match ask {
            Ask::Search { .. } => &p.search,
            Ask::Fetch { .. } => &p.fetch,
        })?),
        None => None,
    };
    let Some(f) = f else {
        send(reply, Outcome::NoProvider);
        return Ok(());
    };
    let (what, arg) = match ask {
        Ask::Search { query, .. } => ("search", query.as_str()),
        Ask::Fetch { id } => ("fetch", id.as_str()),
    };
    let answer = {
        let reply = Rc::clone(reply);
        let named = named.to_string();
        let kinds = kinds.to_vec();
        let ask = ask.clone();
        lua.create_function(move |lua, out: MultiValue| {
            let mut out = out.into_iter();
            let ok = matches!(out.next(), Some(Value::Boolean(true)));
            let first = out.next().unwrap_or(Value::Nil);
            let outcome = if ok {
                let given = match &ask {
                    Ask::Search { limit, .. } => choices(&first, *limit).map(Outcome::Choices),
                    Ask::Fetch { id } => item(&first, id, &kinds).map(Outcome::Item),
                };
                given.unwrap_or_else(|why| Outcome::Failed(failed(&named, &why)))
            } else {
                let raised = crate::errors::checked(lua, first)?;
                let failure = crate::tasks::failure_of(&raised);
                if failure.code == h7_errors::codes::PLUGIN_TASK_FAILED.as_str() {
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
    let name: Rc<str> = format!("context.{what}:{named}").into();
    let args = vec![
        Value::Function(f),
        Value::Function(answer),
        Value::String(lua.create_string(arg)?),
        Value::String(lua.create_string(thread)?),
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

/// Whether a table's `key` is one of `known`.
fn key_in(key: &Value, known: &[&str]) -> bool {
    matches!(key, Value::String(s) if known.contains(&s.to_string_lossy().as_str()))
}

/// What a `Search` returned, as at most `limit` choices; nil for none.
/// Err: why it is not a list of choices.
// h7-lint: allow(plain-error) the reason is h7/context_failed's why
fn choices(v: &Value, limit: u32) -> Result<Vec<i::AskChoice>, String> {
    let listed = match v {
        Value::Nil => return Ok(Vec::new()),
        Value::Table(t) => t,
        other => {
            // h7-lint: allow(plain-error) the same reason
            return Err(format!(
                "Search returned a {}, not a list of choices",
                other.type_name()
            ));
        }
    };
    let mut out = Vec::new();
    for item in listed.sequence_values::<Table>() {
        if out.len() >= limit as usize {
            break;
        }
        // h7-lint: allow(plain-error) the same reason
        let item = item.map_err(|_| {
            "Search returned items that are not { Id, Label, Detail?, Group?, Keywords? } tables"
                .to_string()
        })?;
        let choice =
            crate::ui::intent::choice_of("Search", &item).map_err(|e| cause_of(&e.to_string()))?;
        out.push(choice);
    }
    Ok(out)
}

/// What a `Fetch` of `id` returned, as an item of one of `kinds`. Err:
/// why it is not an item.
// h7-lint: allow(plain-error) the reason is h7/context_failed's why
fn item(v: &Value, id: &str, kinds: &[String]) -> Result<Item, String> {
    const SHAPE: &str = "return { Title?, Text, Kind? }";
    let Value::Table(t) = v else {
        // h7-lint: allow(plain-error) the same reason
        return Err(format!("Fetch returned a {}: {SHAPE}", v.type_name()));
    };
    // h7-lint: allow(plain-error) the same reason
    let text = |key: &str| -> Result<Option<String>, String> {
        match t
            .raw_get::<Value>(key)
            .map_err(|e| cause_of(&e.to_string()))?
        {
            Value::Nil => Ok(None),
            Value::String(s) => Ok(Some(s.to_string_lossy())),
            // h7-lint: allow(plain-error) the same reason
            other => Err(format!(
                "Fetch returned {key} = a {}, where a string goes",
                other.type_name()
            )),
        }
    };
    for pair in t.pairs::<Value, Value>() {
        let (key, _) = pair.map_err(|e| cause_of(&e.to_string()))?;
        if !key_in(&key, &["Title", "Text", "Kind"]) {
            // h7-lint: allow(plain-error) the same reason
            return Err(format!("Fetch returned a table with other keys: {SHAPE}"));
        }
    }
    let Some(body) = text("Text")? else {
        // h7-lint: allow(plain-error) the same reason
        return Err(format!("Fetch returned no Text: {SHAPE}"));
    };
    let kind = match text("Kind")? {
        Some(kind) if kinds.contains(&kind) => kind,
        Some(kind) => {
            // h7-lint: allow(plain-error) the same reason
            return Err(format!(
                "Fetch returned Kind {kind:?}, which the source does not declare: its kinds are {}",
                kinds.join(", ")
            ));
        }
        None => kinds.first().cloned().unwrap_or_else(|| "text".to_string()),
    };
    Ok(Item {
        kind,
        title: text("Title")?.unwrap_or_else(|| id.to_string()),
        text: body,
    })
}
