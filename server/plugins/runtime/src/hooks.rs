//! Hook handlers (plugin API v3 8.4): `Hooks:On(point, fn)` keeps one
//! handler per point, and [`serve`] runs it for the host and turns what it
//! returns into the point's verdict.
//!
//! A plugin registers its handlers as it loads, as it exports: the host
//! reads [`loaded`] once the load entry returns and lists the plugin in
//! the point's chain. A later `Hooks:On` is refused, so the chain the host
//! keeps stays what the plugin registered. A handle's `Disconnect` drops
//! the handler; the host then hears "no handler" when it calls.
//!
//! The handler runs as a task of its own, queued for the next
//! [`Vm::deliver`](crate::rt::Vm::deliver), so it may wait like any task.
//! An error it raises is the plugin's own and counts against it.
//!
//! `Hooks:Coverage(thread)` says how much each point sees on the backend
//! the thread runs on (plugin API v3 8.6), so a guard can say when it is
//! partly blind.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::Arc;

use h7_errors::{Code, codes};
use h7_services_api::luau;
use h7_services_api::pb::catalog as c;
use h7_services_api::pb::thread as pb;
use h7_services_api::registry;
use h7_services_api::rt::HookInfo;
use mlua::{Function, Lua, MultiValue, RegistryKey, Table, UserData, UserDataMethods, Value};
use prost::Message;

use crate::bridge::LocalFn;
use crate::error::{INTERNAL, bad_argument, thrown};
use crate::faults::cause_of;
use crate::rt::Entry;
use crate::rt::signal::{self, OnError};

/// The body of a hook's task: the handler, the reply and the input. As
/// for a served export, no `pcall`: a failing slice reaches the
/// scheduler, which runs the task's `on_error`.
const RUNNER: &str = "local f, reply, input = ...\nreply(f(input))";

/// What the host hears back from one handler.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// The handler answered a verdict the point takes.
    Verdict(pb::HookVerdictOut),
    /// The plugin has no handler for the point: it never registered one,
    /// or it disconnected it.
    NoHandler,
    /// The handler raised an error (`h7/plugin_hook_fault`) or answered
    /// something the point does not take (`h7/plugin_hook_bad_verdict`).
    Fault { code: Code, why: String },
}

/// Where [`serve`] sends the handler's outcome, once. It is dropped
/// unsent when the VM unloads while the handler runs.
pub type Reply = Box<dyn FnOnce(Outcome)>;

/// One VM's handlers (app data, made the first time it is needed).
struct Held {
    /// Set once the plugin has loaded.
    done: Cell<bool>,
    /// By point: the handler and the id of the `On` that set it.
    handlers: RefCell<BTreeMap<&'static str, (u64, RegistryKey)>>,
    next: Cell<u64>,
    /// [`RUNNER`], compiled once.
    runner: Function,
}

fn held(lua: &Lua) -> mlua::Result<Rc<Held>> {
    if let Some(held) = lua.app_data_ref::<Rc<Held>>() {
        return Ok(Rc::clone(&held));
    }
    let runner = lua.load(RUNNER).set_name("=h7.hook").into_function()?;
    let held = Rc::new(Held {
        done: Cell::new(false),
        handlers: RefCell::default(),
        next: Cell::new(1),
        runner,
    });
    lua.try_set_app_data(Rc::clone(&held))
        .map_err(|_| thrown(INTERNAL, "the hook state could not be set up"))?;
    Ok(held)
}

/// What `Hooks:On` returns: `Disconnect()` drops the handler.
struct Handle {
    point: &'static str,
    id: u64,
}

impl UserData for Handle {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("Disconnect", |lua, this, ()| {
            let held = held(lua)?;
            let mut handlers = held.handlers.borrow_mut();
            if handlers
                .get(this.point)
                .is_some_and(|(id, _)| *id == this.id)
            {
                handlers.remove(this.point);
            }
            Ok(())
        });
    }
}

/// Where `Hooks:Coverage` reads how much each point sees on the backend
/// a thread runs on now (plugin API v3 8.6): the catalog's provider for
/// that backend. Must be quick: it is read inside the VM.
pub trait CoverageOf: Send + Sync + 'static {
    /// One entry per point for the thread at `thread`; `None` when no
    /// thread has that address.
    fn coverage(&self, thread: &str) -> Option<Vec<c::HookCoverage>>;
}

/// No catalog to read (tests): every thread is unknown.
pub struct NoCoverage;

impl CoverageOf for NoCoverage {
    fn coverage(&self, _thread: &str) -> Option<Vec<c::HookCoverage>> {
        None
    }
}

/// The `Hooks` table a plugin's `h7:GetService('Hooks')` returns. `points`
/// are the dotted names of the points its manifest declares under
/// `[hooks]`: `On` refuses any other. `Coverage` reads `coverage`, for a
/// plugin that declares at least one point.
pub fn hooks_local(points: BTreeSet<String>, coverage: Arc<dyn CoverageOf>) -> LocalFn {
    let points = Arc::new(points);
    Arc::new(move |lua: &Lua, _generated: Option<Table>| {
        let table = lua.create_table()?;
        let guard = !points.is_empty();
        let points = Arc::clone(&points);
        let on = lua.create_function(move |lua, (_this, name, f): (Value, Value, Value)| {
            on(lua, &points, name, f)
        })?;
        table.raw_set("On", on)?;
        let source = Arc::clone(&coverage);
        let of = lua.create_function(move |lua, (_this, thread): (Value, Value)| {
            if !guard {
                return Err(bad_argument(
                    "Hooks:Coverage is for a plugin that declares a hook point: add [hooks.tool_check] with why = \"...\" to plugin.toml",
                ));
            }
            coverage_of(lua, source.as_ref(), thread)
        })?;
        table.raw_set("Coverage", of)?;
        Ok::<_, mlua::Error>(table)
    })
}

/// `Hooks:Coverage(thread)`: how much each point sees on the backend the
/// thread runs on now, as a list of `{ Point = "tool.check", Reach =
/// "asked" }`. A guard can report a gap in its `health()`. It is read
/// again on every call, so a thread that moved to another backend answers
/// for the new one.
fn coverage_of(lua: &Lua, source: &dyn CoverageOf, thread: Value) -> mlua::Result<Table> {
    let thread = match thread {
        Value::String(s) => s.to_str()?.to_string(),
        other => {
            return Err(bad_argument(format!(
                "Hooks:Coverage takes a thread's address, not a {}",
                other.type_name()
            )));
        }
    };
    let Some(list) = source.coverage(&thread) else {
        return Err(thrown(
            codes::THREADS_NOT_FOUND,
            format!("no thread {thread}"),
        ));
    };
    let out = lua.create_table()?;
    for (i, h) in (1..).zip(&list) {
        out.raw_set(i, luau::to_lua_catalog_hook_coverage(lua, h)?)?;
    }
    Ok(out)
}

/// `Hooks:On(name, fn)`: one handler per point, while the plugin loads.
fn on(lua: &Lua, points: &BTreeSet<String>, name: Value, f: Value) -> mlua::Result<Handle> {
    let name = match name {
        Value::String(s) => s.to_str()?.to_string(),
        other => {
            return Err(bad_argument(format!(
                "Hooks:On takes a hook point's name, such as \"tool.check\", not a {}",
                other.type_name()
            )));
        }
    };
    let Value::Function(f) = f else {
        return Err(bad_argument(format!(
            "Hooks:On({name:?}, fn) takes the handler as a function"
        )));
    };
    let Some(point) = registry::hook_named(&name) else {
        let names: Vec<&str> = registry::HOOKS.iter().map(|h| h.name).collect();
        return Err(bad_argument(format!(
            "there is no hook point {name:?}; the points are {}",
            names.join(", ")
        )));
    };
    if !points.contains(point.name) {
        return Err(bad_argument(format!(
            "{name} is not declared: add [hooks.{}] with why = \"...\" to plugin.toml",
            point.key
        )));
    }
    let held = held(lua)?;
    if held.done.get() {
        return Err(bad_argument(format!(
            "Hooks:On({name:?}) runs as the plugin loads: register every handler in init.luau"
        )));
    }
    let mut handlers = held.handlers.borrow_mut();
    if handlers.contains_key(point.name) {
        return Err(bad_argument(format!(
            "{name} has a handler already; a plugin has one handler per point"
        )));
    }
    let id = held.next.get();
    held.next.set(id + 1);
    handlers.insert(point.name, (id, lua.create_registry_value(f)?));
    Ok(Handle {
        point: point.name,
        id,
    })
}

/// Ends the plugin's load for hooks: a later `Hooks:On` is refused.
/// Returns the points it registered a handler for, by dotted name,
/// sorted. The host calls it once the load entry returns.
pub fn loaded(lua: &Lua) -> Vec<&'static str> {
    match held(lua) {
        Ok(held) => {
            held.done.set(true);
            held.handlers.borrow().keys().copied().collect()
        }
        Err(_) => Vec::new(),
    }
}

/// Runs the plugin's handler for the point named `point` (dotted) with
/// `input`, the point's input message encoded, as a task queued for the
/// next [`Vm::deliver`](crate::rt::Vm::deliver). `reply` gets the
/// outcome once. With no handler it gets [`Outcome::NoHandler`] at once.
///
/// When the task cannot even start (the input does not decode, or does
/// not fit in the VM's heap), `reply` gets a fault and the error comes
/// back too.
pub fn serve(lua: &Lua, point: &str, input: &[u8], reply: Reply) -> mlua::Result<()> {
    let reply = Rc::new(RefCell::new(Some(reply)));
    let out = begin(lua, point, input, &reply);
    if let Err(err) = &out {
        send(
            &reply,
            Outcome::Fault {
                code: codes::PLUGIN_HOOK_FAULT,
                why: format!("the hook could not start: {}", cause_of(&err.to_string())),
            },
        );
    }
    out
}

/// Sends `outcome` unless something was sent already.
fn send(reply: &Rc<RefCell<Option<Reply>>>, outcome: Outcome) {
    if let Some(reply) = reply.borrow_mut().take() {
        reply(outcome);
    }
}

/// [`serve`] up to the queued task.
fn begin(
    lua: &Lua,
    point: &str,
    input: &[u8],
    reply: &Rc<RefCell<Option<Reply>>>,
) -> mlua::Result<()> {
    let Some(info) = registry::hook_named(point) else {
        return Err(thrown(
            INTERNAL,
            format!("there is no hook point {point:?}"),
        ));
    };
    let held = held(lua)?;
    let f: Option<Function> = match held.handlers.borrow().get(info.name) {
        Some((_, key)) => Some(lua.registry_value(key)?),
        None => None,
    };
    let Some(f) = f else {
        send(reply, Outcome::NoHandler);
        return Ok(());
    };
    let input = input_value(lua, info, input)?;
    let answer = {
        let reply = Rc::clone(reply);
        lua.create_function(move |lua, out: MultiValue| {
            let first = out.into_iter().next().unwrap_or(Value::Nil);
            let outcome = match verdict(lua, info, first) {
                Ok(v) => Outcome::Verdict(v),
                Err(NotVerdict(why)) => Outcome::Fault {
                    code: codes::PLUGIN_HOOK_BAD_VERDICT,
                    why,
                },
            };
            send(&reply, outcome);
            Ok(())
        })?
    };
    let task = lua.create_thread(held.runner.clone())?;
    let on_error: OnError = {
        let reply = Rc::clone(reply);
        Box::new(move |err| {
            send(
                &reply,
                Outcome::Fault {
                    code: codes::PLUGIN_HOOK_FAULT,
                    why: cause_of(&err.to_string()),
                },
            );
        })
    };
    let name: Rc<str> = format!("hook:{}", info.name).into();
    let args = vec![Value::Function(f), Value::Function(answer), input];
    signal::queue(
        lua,
        task,
        MultiValue::from_vec(args),
        Entry::Call,
        Some(name),
        on_error,
    )
}

/// The point's input as Luau sees it, decoded from its message.
fn input_value(lua: &Lua, info: &HookInfo, bytes: &[u8]) -> mlua::Result<Value> {
    let bad = |e: prost::DecodeError| {
        thrown(
            INTERNAL,
            format!("the {} input does not decode: {e}", info.name),
        )
    };
    // `info.input` is the full message name, such as `h7.svc.thread.ToolCheck`.
    match info.input {
        "h7.svc.thread.ToolCheck" => {
            luau::to_lua_thread_tool_check(lua, &pb::ToolCheck::decode(bytes).map_err(bad)?)
        }
        "h7.svc.thread.BeforeSend" => {
            luau::to_lua_thread_before_send(lua, &pb::BeforeSend::decode(bytes).map_err(bad)?)
        }
        "h7.svc.thread.OnStop" => {
            luau::to_lua_thread_on_stop(lua, &pb::OnStop::decode(bytes).map_err(bad)?)
        }
        input => Err(thrown(
            INTERNAL,
            format!("this H7 cannot read {input}, the input of {}", info.name),
        )),
    }
}

/// The verdict keys of a table answer, by `HookVerdict` value.
const KEYS: &[(&str, &str)] = &[
    ("Pass", "pass"),
    ("Ask", "ask"),
    ("Deny", "deny"),
    ("Rewrite", "rewrite"),
    ("AddContext", "add_context"),
    ("Block", "block"),
    ("Continue", "continue"),
];

/// Why what a handler returned is not a verdict its point takes: the
/// fault's `why`.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
struct NotVerdict(String);

impl From<mlua::Error> for NotVerdict {
    fn from(e: mlua::Error) -> NotVerdict {
        NotVerdict(cause_of(&e.to_string()))
    }
}

fn not(why: impl Into<String>) -> NotVerdict {
    NotVerdict(why.into())
}

/// What a handler returned, as the point's verdict: `"pass"`, `"ask"`,
/// `{ Ask = reason }`, `{ Deny = reason }`, `{ Rewrite = text }`,
/// `{ AddContext = chip }`, `{ Block = reason }`, `{ Continue = message }`,
/// and on `tool.check` `{ Pass = true, Offer = ... }` or
/// `{ Ask = reason, Offer = ... }`.
fn verdict(lua: &Lua, info: &HookInfo, v: Value) -> Result<pb::HookVerdictOut, NotVerdict> {
    let mut out = pb::HookVerdictOut::default();
    let name = match &v {
        Value::String(s) => {
            let s = s.to_str()?.to_string();
            match s.as_str() {
                "pass" => "pass",
                "ask" => "ask",
                _ => {
                    return Err(not(format!(
                        "{s:?}, which is not a verdict: answer \"pass\", \"ask\" or a table such as {{ Deny = reason }}"
                    )));
                }
            }
        }
        Value::Table(t) => table_verdict(lua, info, t, &mut out)?,
        other => {
            return Err(not(format!(
                "a {}, which is not a verdict: answer \"pass\" or a table such as {{ Deny = reason }}",
                other.type_name()
            )));
        }
    };
    if !info.verdicts.contains(&name) {
        return Err(not(format!(
            "{name}, which {} does not take; it takes {}",
            info.name,
            info.verdicts.join(", ")
        )));
    }
    let value = Value::String(lua.create_string(name)?);
    out.verdict = luau::enum_from_thread_hook_verdict(lua, value, "verdict")?;
    Ok(out)
}

/// A table answer: one verdict key, and on `tool.check` an `Offer`.
/// Returns the verdict's value name.
fn table_verdict(
    lua: &Lua,
    info: &HookInfo,
    t: &Table,
    out: &mut pb::HookVerdictOut,
) -> Result<&'static str, NotVerdict> {
    let mut found: Option<(&'static str, &'static str, Value)> = None;
    let mut offer = Value::Nil;
    for pair in t.pairs::<Value, Value>() {
        let (k, v) = pair?;
        let key = match &k {
            Value::String(s) => s.to_str()?.to_string(),
            other => return Err(not(format!("a table with a {} key", other.type_name()))),
        };
        if key == "Offer" {
            offer = v;
            continue;
        }
        let Some(&(k, name)) = KEYS.iter().find(|(k, _)| *k == key) else {
            return Err(not(format!("a table with {key:?}, which is not a verdict")));
        };
        if found.is_some() {
            return Err(not("a table with two verdicts"));
        }
        found = Some((k, name, v));
    }
    let Some((key, name, v)) = found else {
        return Err(not("a table with no verdict"));
    };
    let text = |v: Value| -> Result<String, NotVerdict> {
        match v {
            Value::String(s) => Ok(s.to_str()?.to_string()),
            other => Err(not(format!(
                "{key} = a {}, where a string goes",
                other.type_name()
            ))),
        }
    };
    match key {
        "Pass" => {
            if !matches!(v, Value::Boolean(true)) {
                return Err(not("Pass = something other than true"));
            }
        }
        "Ask" | "Deny" | "Block" => out.reason = Some(text(v)?),
        "Rewrite" | "Continue" => out.text = Some(text(v)?),
        "AddContext" => {
            out.chip = Some(luau::from_lua_thread_context_chip(lua, v, "AddContext")?);
        }
        _ => {}
    }
    if !offer.is_nil() {
        // Only the approval card has a "don't ask again" offer, and only a
        // pass or an ask leaves it there.
        if info.key != "tool_check" || !matches!(key, "Pass" | "Ask") {
            return Err(not(format!(
                "{key} with an Offer, which only pass or ask on tool.check take"
            )));
        }
        out.offer = Some(offer_of(offer)?);
    }
    Ok(name)
}

/// `Offer = "none"` takes the offer away; `Offer = { "thread", ... }`
/// keeps only the scopes listed.
fn offer_of(v: Value) -> Result<pb::OfferChoice, NotVerdict> {
    match v {
        Value::String(s) if s.to_str().is_ok_and(|s| &*s == "none") => Ok(pb::OfferChoice {
            suppress: true,
            scopes: Vec::new(),
        }),
        Value::Table(t) => {
            let mut scopes = Vec::new();
            for item in t.sequence_values::<Value>() {
                match item? {
                    Value::String(s) => scopes.push(s.to_str()?.to_string()),
                    other => {
                        return Err(not(format!(
                            "an Offer scope that is a {}",
                            other.type_name()
                        )));
                    }
                }
            }
            if scopes.is_empty() {
                return Err(not(
                    "an empty Offer list: write Offer = \"none\" to take the offer away",
                ));
            }
            Ok(pb::OfferChoice {
                suppress: false,
                scopes,
            })
        }
        _ => Err(not("an Offer that is not \"none\" or a list of scopes")),
    }
}
