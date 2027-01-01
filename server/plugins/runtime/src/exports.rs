//! Exports between plugins (decision 9): a plugin's exported functions
//! answer `plugin.invoke` calls, its plain data is copied once, and its
//! live values are mirrored (plugin API v3 13.2).
//!
//! `Plugins:Export(api)` runs once, as the plugin loads. `Plugins:Get(name)`
//! hands back a read-only proxy whose every field is a function: calling
//! it posts [`Outgoing::Invoke`] and returns a `Future` that [`answered`]
//! settles. An incoming call is [`serve`]d as a task of its own, queued
//! for the next [`Vm::deliver`](crate::rt::Vm::deliver), so the function
//! may wait like any task; every slice of it runs under the call budget.
//!
//! A live value (a `ReadValue` at the top of the export table) travels
//! over the same invoke channel. Calling it with no arguments answers its
//! value now, and the caller's Future settles with a mirror: a read-only
//! `ReadValue` of the caller's own VM. The mirror then asks again with the
//! change it has seen (`[seq]`), and the provider holds that call until
//! the value changes. The mirror asks at most [`MIRROR_RATE`] times a
//! second, so changes are coalesced. When the provider stops, or a value
//! cannot be copied, the mirror keeps its last value and is stale:
//! `Plugins:Stale(mirror)` gives the coded error, and calling the export
//! again brings the mirror back.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use mlua::{AnyUserData, Function, Lua, MultiValue, ObjectLike, RegistryKey, Table, Value};

use crate::bridge::LocalFn;
use crate::error::{
    BAD_ARGUMENT, CALL_FAILED, DEP_MISSING, EXPORT_CYCLE, INTERNAL, bad_argument, thrown,
};
use crate::faults::cause_of;
use crate::future::{self, Failure};
use crate::outbox::{AnswerError, CallId, Outbox, Outgoing};
use crate::rt::reactive::{self, CoreValue, ReadValue, from_json};
use crate::rt::signal::{self, OnError};
use crate::rt::{Entry, Vm};

/// The call depth that fails with `h7/export_cycle`: a plugin's own call
/// is depth 0, a call its provider makes while serving it is depth 1.
pub const MAX_NESTING: u32 = 8;

/// How deep a copied table may nest.
pub const COPY_DEPTH: usize = 32;

/// How many values one copy may hold. The copy runs in Rust, where the
/// budget cannot stop it.
const COPY_ITEMS: usize = 65_536;

/// How many bytes of strings (keys and values) one copy may hold, so a
/// copy cannot fill the heap of the VM that receives it.
pub const COPY_BYTES: usize = 1 << 20;

/// The next step of an error H7 itself caused.
const BUG: &str = "this is an H7 bug; h7 bug --with-log reports it";

/// The next step of a call that nests too deep: the plugin's author breaks
/// the cycle.
const LOOK: &str = "update the plugin, or tell its author: /plugin log shows what it did";

/// The next step of an exported function that failed.
const LOG: &str = "/plugin log of the plugin that exports it shows why";

/// How many times a second a mirror takes a change at most.
pub const MIRROR_RATE: u32 = 30;

/// How long a mirror waits after a change before it asks for the next:
/// a little over a second / [`MIRROR_RATE`].
pub const MIRROR_GAP: Duration = Duration::from_millis(34);

/// How a live value's answer starts: `@live <seq> <json>`. A JSON answer
/// never starts with `@`, so it cannot be taken for one.
const LIVE: &str = "@live ";

/// The body of a served call's task: the function, the reply and the
/// arguments. It has no `pcall`, as 0.5's had none: a failing slice
/// reaches the scheduler, which runs the call's `on_error`, and an
/// overrun or an out-of-memory there still answers the caller.
const RUNNER: &str = "local f, reply = ...\nreply(f(select(3, ...)))";

/// A live value this VM exports.
struct Live {
    /// The `ReadValue`.
    value: RegistryKey,
    /// Counts its changes; a mirror asks with the last one it saw.
    seq: Cell<u64>,
    /// The calls that wait for its next change.
    waiting: RefCell<Vec<CallId>>,
    /// Whether its `Changed` is connected: from the first call on.
    hooked: Cell<bool>,
}

/// Another plugin's live value, as this VM mirrors it.
struct Mirror {
    /// What the mirror shows: the `ReadValue` is its read-only proxy.
    core: CoreValue,
    /// The provider's change the mirror shows.
    seq: Cell<u64>,
    /// Whether a call waits for the next change, or a timer to send it.
    watching: Cell<bool>,
    /// Why the mirror stopped following the value.
    stale: RefCell<Option<Failure>>,
}

/// A mirror's key: the provider and the export's name.
type MirrorKey = (String, String);

/// One VM's exports (app data, made the first time it is needed).
struct Exported {
    /// Set by the first `Plugins:Export`, even one that failed.
    done: Cell<bool>,
    version: RefCell<String>,
    functions: RefCell<BTreeMap<String, RegistryKey>>,
    data: RefCell<serde_json::Map<String, serde_json::Value>>,
    lives: RefCell<BTreeMap<String, Rc<Live>>>,
    /// The calls this VM made that wait for an answer: which export
    /// each called, so a live answer knows what it mirrors.
    calls: RefCell<HashMap<CallId, MirrorKey>>,
    /// The mirrors' calls that wait for a change.
    watches: RefCell<HashMap<CallId, MirrorKey>>,
    /// The mirrors' timers: each sends the next wait.
    timers: RefCell<HashMap<CallId, MirrorKey>>,
    mirrors: RefCell<BTreeMap<MirrorKey, Rc<Mirror>>>,
    /// The depth of the call each task serves, by task, in a weak-keyed
    /// table: a call a task makes is one deeper.
    depths: Table,
    /// The plugin whose call each task serves, by task, in a weak-keyed
    /// table: `h7:Deprecate` names it.
    callers: Table,
    /// [`RUNNER`], compiled once.
    runner: Function,
}

/// The VM's exports, made the first time. No caller holds another app
/// data reference while it runs, so setting it cannot fail in practice;
/// if it does, the error is `h7/internal`, never a panic.
fn exported(lua: &Lua) -> mlua::Result<Rc<Exported>> {
    if let Some(exported) = lua.app_data_ref::<Rc<Exported>>() {
        return Ok(Rc::clone(&exported));
    }
    let runner = lua.load(RUNNER).set_name("=h7.serve").into_function()?;
    let exported = Rc::new(Exported {
        done: Cell::new(false),
        version: RefCell::default(),
        functions: RefCell::default(),
        data: RefCell::default(),
        lives: RefCell::default(),
        calls: RefCell::default(),
        watches: RefCell::default(),
        timers: RefCell::default(),
        mirrors: RefCell::default(),
        depths: signal::weak_keys(lua)?,
        callers: signal::weak_keys(lua)?,
        runner,
    });
    lua.try_set_app_data(Rc::clone(&exported))
        .map_err(|_| thrown(INTERNAL, "the export state could not be set up"))?;
    Ok(exported)
}

/// Sets the version the plugin's exports are listed under: the
/// manifest's `[exports] version`.
pub fn set_version(lua: &Lua, version: &str) {
    if let Ok(exported) = exported(lua) {
        *exported.version.borrow_mut() = version.to_string();
    }
}

/// Ends the plugin's load for exports: a later `Plugins:Export` (from a
/// handler or a task) is refused, so the listing the host reads after
/// load stays what the plugin exported. The host calls it once the load
/// entry returns.
pub fn loaded(lua: &Lua) {
    if let Ok(exported) = exported(lua) {
        exported.done.set(true);
    }
}

/// What a plugin exported, for `plugin.exports`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    pub version: String,
    /// The names a consumer can call, sorted: the exported functions and
    /// live values.
    pub functions: Vec<String>,
    /// The exported data, a JSON object (`{}` when there is none).
    pub data: String,
}

/// What the plugin exported; empty when it exported nothing.
pub fn listing(lua: &Lua) -> Listing {
    match exported(lua) {
        Ok(exported) => Listing {
            version: exported.version.borrow().clone(),
            functions: {
                let functions = exported.functions.borrow();
                let lives = exported.lives.borrow();
                let mut names: Vec<String> =
                    functions.keys().chain(lives.keys()).cloned().collect();
                names.sort();
                names
            },
            data: serde_json::Value::Object(exported.data.borrow().clone()).to_string(),
        },
        Err(_) => Listing {
            version: String::new(),
            functions: Vec::new(),
            data: "{}".into(),
        },
    }
}

/// `Plugins:Export(api)`: functions and live values are kept, anything
/// else must copy as JSON. Nothing is kept unless all of it is. The copy
/// limits hold for the whole Export, not for each key; a live value's
/// value now counts, and each later value is held to them alone.
fn export(lua: &Lua, api: Table) -> mlua::Result<()> {
    let exported = exported(lua)?;
    if exported.done.replace(true) {
        return Err(bad_argument(
            "Plugins:Export: a plugin exports once, when it loads",
        ));
    }
    let mut functions = BTreeMap::new();
    let mut data = serde_json::Map::new();
    let mut lives = BTreeMap::new();
    let mut size = Size::default();
    for pair in api.pairs::<Value, Value>() {
        let (key, value) = pair?;
        let key = match key {
            Value::String(key) => key.to_str()?.to_string(),
            other => {
                return Err(bad_argument(format!(
                    "Plugins:Export: export names are strings, not a {}",
                    other.type_name()
                )));
            }
        };
        size.text(&key)
            .map_err(|why| bad_argument(format!("Plugins:Export: {why}")))?;
        match value {
            Value::Function(f) => {
                functions.insert(key, lua.create_registry_value(f)?);
            }
            Value::UserData(ud) if ud.is::<ReadValue>() => {
                let now: Value = ud.call_method("Get", ())?;
                copy_with(&now, &mut size)
                    .map_err(|why| bad_argument(format!("Plugins:Export: {key}: {why}")))?;
                let live = Live {
                    value: lua.create_registry_value(ud)?,
                    seq: Cell::new(1),
                    waiting: RefCell::default(),
                    hooked: Cell::new(false),
                };
                lives.insert(key, Rc::new(live));
            }
            other => {
                let copy = copy_with(&other, &mut size)
                    .map_err(|why| bad_argument(format!("Plugins:Export: {key}: {why}")))?;
                data.insert(key, copy);
            }
        }
    }
    *exported.functions.borrow_mut() = functions;
    *exported.data.borrow_mut() = data;
    *exported.lives.borrow_mut() = lives;
    Ok(())
}

/// The depth of a call made now: one deeper than the call the current
/// task serves, or 0 outside a served call.
fn depth_now(lua: &Lua, exported: &Exported) -> u32 {
    signal::current(lua)
        .and_then(|task| exported.depths.raw_get::<Option<u32>>(task).ok().flatten())
        .map_or(0, |depth| depth.saturating_add(1))
}

/// The plugin whose exported call the current task serves, when the host
/// named it.
pub fn caller_now(lua: &Lua) -> Option<String> {
    let exported = lua.app_data_ref::<Rc<Exported>>().map(|e| Rc::clone(&e))?;
    let task = signal::current(lua)?;
    exported
        .callers
        .raw_get::<Option<String>>(task)
        .ok()
        .flatten()
}

/// Calls `plugin`'s exported `function` with `args`: a Future that
/// settles when the provider answers. The copy limits hold for all the
/// arguments together.
fn invoke(lua: &Lua, plugin: &str, function: &str, args: MultiValue) -> mlua::Result<Value> {
    let exported = exported(lua)?;
    let mut list = Vec::with_capacity(args.len());
    let mut size = Size::default();
    for (at, arg) in args.iter().enumerate() {
        let copy = copy_with(arg, &mut size).map_err(|why| {
            bad_argument(format!("{plugin}.{function}: argument {}: {why}", at + 1))
        })?;
        list.push(copy);
    }
    let id = Outbox::of(lua)?.next_id();
    let fut = future::pending(lua, id)?;
    let out = Outgoing::Invoke {
        id,
        plugin: plugin.to_string(),
        function: function.to_string(),
        args: serde_json::Value::Array(list).to_string(),
        depth: depth_now(lua, &exported),
    };
    if let Err(err) = Outbox::post(lua, out) {
        future::forget(lua, id);
        return Err(err);
    }
    let key = (plugin.to_string(), function.to_string());
    exported.calls.borrow_mut().insert(id, key);
    lua.create_userdata(fut).map(Value::UserData)
}

/// The read-only table `Plugins:Get(plugin)` returns: every field is a
/// function that calls `plugin`'s export of that name.
fn proxy(lua: &Lua, plugin: String) -> mlua::Result<Table> {
    let table = lua.create_table()?;
    let meta = lua.create_table()?;
    let index = lua.create_function(move |lua, (this, key): (Table, Value)| {
        let key = match key {
            Value::String(key) => key.to_str()?.to_string(),
            other => {
                return Err(bad_argument(format!(
                    "export names are strings, not a {}",
                    other.type_name()
                )));
            }
        };
        let plugin = plugin.clone();
        lua.create_function(move |lua, mut args: MultiValue| {
            // `git:Branch()` passes the proxy first: it is not an argument.
            if matches!(args.front(), Some(Value::Table(t)) if t.to_pointer() == this.to_pointer())
            {
                args.pop_front();
            }
            invoke(lua, &plugin, &key, args)
        })
    })?;
    meta.raw_set("__index", index)?;
    let newindex = lua.create_function(|_, _: MultiValue| -> mlua::Result<()> {
        Err(bad_argument("an export table is read-only"))
    })?;
    meta.raw_set("__newindex", newindex)?;
    table.set_metatable(Some(meta))?;
    Ok(table)
}

/// Finds the plugin that provides a named interface (plugin API v3 13.2)
/// for `Plugins:Interface(name)`: its name, or the code and message to
/// refuse with. The host decides: the interface must be under the
/// manifest's `[uses]`, and the setting `interfaces/<name>` picks among
/// its providers.
pub type FindInterface =
    Arc<dyn Fn(&str) -> Result<String, (h7_errors::Code, String)> + Send + Sync>;

/// A [`FindInterface`] for a plugin that uses no interface.
pub fn no_interfaces() -> FindInterface {
    Arc::new(|name: &str| {
        Err((
            DEP_MISSING,
            format!("{name} is not under [uses] in plugin.toml"),
        ))
    })
}

/// The `Plugins` table a plugin's `h7:GetService('Plugins')` returns:
/// `Export`, `Get` for the plugins in `deps` (the manifest's
/// `[dependencies]`), `Interface` for the named interfaces `find`
/// resolves and, through `__index`, the generated `Plugins` service table
/// when the manifest declares `plugins`.
pub fn plugins_local(deps: BTreeSet<String>, find: FindInterface) -> LocalFn {
    let deps = Arc::new(deps);
    Arc::new(move |lua: &Lua, generated: Option<Table>| {
        let table = lua.create_table()?;
        let export_fn =
            lua.create_function(|lua, (_this, api): (Value, Table)| export(lua, api))?;
        table.raw_set("Export", export_fn)?;
        let deps = Arc::clone(&deps);
        let get = lua.create_function(move |lua, (_this, name): (Value, String)| {
            if !deps.contains(&name) {
                return Err(thrown(
                    DEP_MISSING,
                    format!("{name} is not under [dependencies] in plugin.toml"),
                ));
            }
            proxy(lua, name)
        })?;
        table.raw_set("Get", get)?;
        // `Plugins:Interface(name)`: the winning provider's exports, called
        // as `Plugins:Get` calls a dependency's.
        let find = Arc::clone(&find);
        let interface = lua.create_function(
            move |lua, (_this, name): (Value, String)| match find(&name) {
                Ok(plugin) => proxy(lua, plugin),
                Err((code, message)) => Err(thrown(code, message)),
            },
        )?;
        table.raw_set("Interface", interface)?;
        let stale =
            lua.create_function(|lua, (_this, value): (Value, Value)| stale_of(lua, &value))?;
        table.raw_set("Stale", stale)?;
        if let Some(generated) = generated {
            let meta = lua.create_table()?;
            meta.raw_set("__index", generated)?;
            table.set_metatable(Some(meta))?;
        }
        Ok::<_, mlua::Error>(table)
    })
}

/// The provider's answer to this VM's [`Outgoing::Invoke`] `id`: the JSON
/// result, or why it failed. An answer that is not JSON fails the Future
/// with `h7/internal`. An unknown id (cancelled, or from before a
/// restart) does nothing.
///
/// A live value's answer settles the Future with its mirror, and a
/// mirror's own call brings it the change (or makes it stale). No mirror
/// is made for a Future that no longer waits.
pub fn answered(lua: &Lua, id: CallId, result: Result<String, Failure>) -> mlua::Result<()> {
    let exported = exported(lua)?;
    let mirror_call = exported.watches.borrow_mut().remove(&id);
    if let Some(key) = mirror_call {
        return changed(lua, &exported, key, result);
    }
    let call = exported.calls.borrow_mut().remove(&id);
    if let (Some(key), Ok(text)) = (call, &result)
        && let Some(live) = text.strip_prefix(LIVE)
    {
        if !future::waits(lua, id) {
            return Ok(());
        }
        let value = match mirrored(lua, &exported, key, live) {
            Ok(mirror) => Ok(Value::UserData(mirror)),
            Err(failure) => Err(failure),
        };
        return future::settle(lua, id, value);
    }
    let value = match result {
        Ok(text) => match serde_json::from_str::<serde_json::Value>(&text) {
            Ok(json) => match from_json(lua, &json) {
                Ok(value) => Ok(value),
                Err(err) => {
                    Vm::note(lua, &err);
                    Err(bug(format!("the answer could not be read: {err}")))
                }
            },
            Err(err) => Err(bug(format!("the answer is not JSON: {err}"))),
        },
        Err(failure) => Err(failure),
    };
    future::settle(lua, id, value)
}

/// A failure H7 caused.
fn bug(message: String) -> Failure {
    Failure {
        code: INTERNAL.to_string(),
        message,
        next: BUG.into(),
    }
}

/// Posts the answer to the incoming call `id`.
fn answer(lua: &Lua, id: CallId, result: Result<String, AnswerError>) -> mlua::Result<()> {
    Outbox::post(lua, Outgoing::Answer { id, result })
}

/// An answer error with spec 10.2's three parts.
fn refused(code: h7_errors::Code, message: String, next: &str) -> AnswerError {
    AnswerError {
        code: code.to_string(),
        message,
        next: next.to_string(),
    }
}

/// Serves the incoming `plugin.invoke` the host numbered `id`: calls the
/// exported `function` with `args` (a JSON array) as a task queued for
/// the next [`Vm::deliver`](crate::rt::Vm::deliver), whose slices run
/// under the call budget, and answers with [`Outgoing::Answer`]. `depth`
/// is the call's nesting; calls the task makes are one deeper.
///
/// Only the refusals answer at once: nesting [`MAX_NESTING`] deep, no
/// such function, arguments that are not a JSON array. A live value
/// answers at once too, or holds a mirror's call until it changes. A
/// function that raises, overruns or returns what cannot be copied answers
/// `h7/call_failed`. A raised error is logged as the caller's
/// (`Fault::CallError`); an overrun still counts against the provider.
/// When the call cannot even start (say, the arguments do not fit in
/// the VM's heap), it answers `h7/call_failed` and returns the error.
///
/// A call task still queued or waiting when the VM unloads or restarts
/// is dropped unanswered, as is a call served once the VM has unloaded:
/// the host answers every call it handed this incarnation and did not
/// see answered with "the plugin stopped".
pub fn serve(lua: &Lua, id: CallId, function: &str, args: &str, depth: u32) -> mlua::Result<()> {
    serve_for(lua, id, function, args, depth, None)
}

/// [`serve`] for the plugin `caller`, when the host knows it: while the
/// call runs, [`caller_now`] names it.
pub fn serve_for(
    lua: &Lua,
    id: CallId,
    function: &str,
    args: &str,
    depth: u32,
    caller: Option<&str>,
) -> mlua::Result<()> {
    let out = begin(lua, id, function, args, depth, caller);
    if let Err(err) = &out {
        let message = format!("the call could not start: {}", cause_of(&err.to_string()));
        let _ = answer(lua, id, Err(refused(CALL_FAILED, message, BUG)));
    }
    out
}

/// [`serve`] up to the queued task; an error here means nothing will
/// answer the call.
fn begin(
    lua: &Lua,
    id: CallId,
    function: &str,
    args: &str,
    depth: u32,
    caller: Option<&str>,
) -> mlua::Result<()> {
    if depth >= MAX_NESTING {
        let message = format!("calls between plugins nested {depth} deep");
        return answer(lua, id, Err(refused(EXPORT_CYCLE, message, LOOK)));
    }
    let exported = exported(lua)?;
    let live = exported.lives.borrow().get(function).cloned();
    if let Some(live) = live {
        return watched(lua, id, function, &live, args);
    }
    let f: Option<Function> = match exported.functions.borrow().get(function) {
        Some(key) => Some(lua.registry_value(key)?),
        None => None,
    };
    let Some(f) = f else {
        let message = format!("this plugin exports no function {function}");
        let next = "check the name in Plugins:Get(..)";
        return answer(lua, id, Err(refused(CALL_FAILED, message, next)));
    };
    let items = match serde_json::from_str::<serde_json::Value>(args) {
        Ok(serde_json::Value::Array(items)) => items,
        _ => {
            let message = "the arguments are not a JSON array".to_string();
            return answer(lua, id, Err(refused(BAD_ARGUMENT, message, BUG)));
        }
    };
    let once = Rc::new(Cell::new(false));
    let reply = {
        let once = Rc::clone(&once);
        let function = function.to_string();
        lua.create_function(move |lua, out: MultiValue| {
            if once.replace(true) {
                return Ok(());
            }
            let first = out.into_iter().next().unwrap_or(Value::Nil);
            let result = copy_of(&first)
                .map(|json| json.to_string())
                .map_err(|why| refused(CALL_FAILED, format!("{function} returned {why}"), LOG));
            answer(lua, id, result)
        })?
    };
    let mut values = Vec::with_capacity(items.len() + 2);
    values.push(Value::Function(f));
    values.push(Value::Function(reply));
    for item in &items {
        values.push(from_json(lua, item)?);
    }
    let task = lua.create_thread(exported.runner.clone())?;
    exported.depths.raw_set(&task, depth)?;
    if let Some(caller) = caller {
        exported.callers.raw_set(&task, caller)?;
    }
    let weak = lua.weak();
    let excuse = Vm::excuse(lua);
    let on_error: OnError = Box::new(move |err| {
        // The caller's input may cause it: logged, not counted. An
        // overrun still counts, since the entry's trip wins.
        if let Some(excuse) = &excuse {
            excuse.set(true);
        }
        if once.replace(true) {
            return;
        }
        if let Some(lua) = weak.try_upgrade() {
            let message = cause_of(&err.to_string());
            let _ = answer(&lua, id, Err(refused(CALL_FAILED, message, LOG)));
        }
    });
    let name: Rc<str> = format!("export:{function}").into();
    signal::queue(
        lua,
        task,
        MultiValue::from_vec(values),
        Entry::Call,
        Some(name),
        on_error,
    )
}

// ---- live values: the provider ------------------------------------------

/// A call to the live value `name`: `[]` answers its value now, `[seq]`
/// answers once it is past change `seq` (at once if it is already).
fn watched(lua: &Lua, id: CallId, name: &str, live: &Rc<Live>, args: &str) -> mlua::Result<()> {
    let items = match serde_json::from_str::<serde_json::Value>(args) {
        Ok(serde_json::Value::Array(items)) => items,
        _ => {
            let message = "the arguments are not a JSON array".to_string();
            return answer(lua, id, Err(refused(BAD_ARGUMENT, message, BUG)));
        }
    };
    let seen = match items.as_slice() {
        [] => Ok(None),
        [seq] => seq.as_u64().map(Some).ok_or(()),
        _ => Err(()),
    };
    let seen = match seen {
        Ok(seen) => seen,
        Err(()) => {
            let message = format!("{name} is a live value: call it with no arguments");
            let next = "call it as Plugins:Get(..).Name() to get its mirror";
            return answer(lua, id, Err(refused(BAD_ARGUMENT, message, next)));
        }
    };
    // Changes are counted from the first call on, so a mirror that asks
    // with the change it saw never misses one.
    hook(lua, name, live)?;
    match seen {
        Some(seq) if seq == live.seq.get() => {
            live.waiting.borrow_mut().push(id);
            Ok(())
        }
        _ => answer(lua, id, current(lua, name, live)),
    }
}

/// Why a live value cannot be sent now.
enum Unsent {
    /// Reading it threw this.
    Unread(String),
    /// It holds a value that cannot be copied.
    Uncopied(CopyError),
}

/// The live value's answer now: `@live <seq> <json>`, or why it cannot
/// be sent.
fn snapshot(lua: &Lua, live: &Live) -> Result<String, Unsent> {
    let value = lua
        .registry_value::<AnyUserData>(&live.value)
        .and_then(|ud| ud.call_method::<Value>("Get", ()))
        .map_err(|err| Unsent::Unread(cause_of(&err.to_string())))?;
    let json = copy_of(&value).map_err(Unsent::Uncopied)?;
    Ok(format!("{LIVE}{} {json}", live.seq.get()))
}

/// The answer for a call to the live value `name`.
fn current(lua: &Lua, name: &str, live: &Live) -> Result<String, AnswerError> {
    snapshot(lua, live).map_err(|why| refusal(name, &why))
}

/// The refusal a caller of the live value `name` gets when it cannot be
/// sent.
fn refusal(name: &str, why: &Unsent) -> AnswerError {
    let message = match why {
        Unsent::Unread(cause) => format!("{name} could not be read: {cause}"),
        Unsent::Uncopied(why) => format!("{name} holds {why}"),
    };
    refused(CALL_FAILED, message, LOG)
}

/// Connects the live value's `Changed`, once: each change counts, and
/// answers the calls that wait for it.
fn hook(lua: &Lua, name: &str, live: &Rc<Live>) -> mlua::Result<()> {
    if live.hooked.replace(true) {
        return Ok(());
    }
    let ud: AnyUserData = lua.registry_value(&live.value)?;
    let signal = ud.borrow::<ReadValue>()?.changed(lua)?;
    let weak = Rc::downgrade(live);
    let name = name.to_string();
    let on_change = lua.create_function(move |lua, _: MultiValue| {
        let Some(live) = weak.upgrade() else {
            return Ok(());
        };
        live.seq.set(live.seq.get() + 1);
        let waiting = std::mem::take(&mut *live.waiting.borrow_mut());
        if waiting.is_empty() {
            return Ok(());
        }
        let now = snapshot(lua, &live);
        let sent = match &now {
            Ok(text) => Ok(text.clone()),
            Err(why) => Err(refusal(&name, why)),
        };
        for id in waiting {
            answer(lua, id, sent.clone())?;
        }
        // A value that cannot be sent is the provider's fault.
        match now {
            Ok(_) => Ok(()),
            Err(Unsent::Unread(cause)) => Err(bad_argument(format!(
                "{name} could not be read after a change: {cause}"
            ))),
            Err(Unsent::Uncopied(why)) => Err(bad_argument(format!("{name} changed to {why}"))),
        }
    })?;
    signal.connect_host(lua, on_change, "export")?;
    Ok(())
}

// ---- live values: the consumer ------------------------------------------

/// Reads a live answer's `<seq> <json>`.
fn parse_live(text: &str) -> Option<(u64, serde_json::Value)> {
    let (seq, json) = text.split_once(' ')?;
    Some((seq.parse().ok()?, serde_json::from_str(json).ok()?))
}

/// The mirror of `key` with the value of a live answer, made the first
/// time; it starts following the value unless it does already.
fn mirrored(
    lua: &Lua,
    exported: &Exported,
    key: MirrorKey,
    text: &str,
) -> Result<AnyUserData, Failure> {
    let Some((seq, json)) = parse_live(text) else {
        return Err(bug("a live answer could not be read".into()));
    };
    let mirror = {
        let mut mirrors = exported.mirrors.borrow_mut();
        let mirror = mirrors.entry(key.clone()).or_insert_with(|| {
            Rc::new(Mirror {
                core: CoreValue::new(json.clone()),
                seq: Cell::new(seq),
                watching: Cell::new(false),
                stale: RefCell::new(None),
            })
        });
        Rc::clone(mirror)
    };
    // A call's answer is the value now, so the mirror takes it whatever
    // its seq: the provider may have restarted, counting from 1 again.
    show(&mirror, seq, json);
    *mirror.stale.borrow_mut() = None;
    let proxy = reactive::proxy(lua, &mirror.core).map_err(|err| {
        Vm::note(lua, &err);
        bug(format!("the mirror could not be made: {err}"))
    })?;
    if !mirror.watching.get() {
        watch(lua, exported, key, &mirror);
    }
    Ok(proxy)
}

/// Sends the mirror's call for the next change. If it cannot go, the
/// mirror is stale.
fn watch(lua: &Lua, exported: &Exported, key: MirrorKey, mirror: &Mirror) {
    let sent = Outbox::of(lua).and_then(|outbox| {
        let id = outbox.next_id();
        let out = Outgoing::Invoke {
            id,
            plugin: key.0.clone(),
            function: key.1.clone(),
            args: format!("[{}]", mirror.seq.get()),
            depth: 0,
        };
        Outbox::post(lua, out).map(|()| id)
    });
    match sent {
        Ok(id) => {
            mirror.watching.set(true);
            exported.watches.borrow_mut().insert(id, key);
        }
        Err(err) => went_stale(mirror, failure_of(&err)),
    }
}

/// A mirror's call came back: the change, then a pause of
/// [`MIRROR_GAP`] before the next call; or the mirror is stale.
fn changed(
    lua: &Lua,
    exported: &Exported,
    key: MirrorKey,
    result: Result<String, Failure>,
) -> mlua::Result<()> {
    let Some(mirror) = exported.mirrors.borrow().get(&key).cloned() else {
        return Ok(());
    };
    let live = match &result {
        Ok(text) => text.strip_prefix(LIVE).and_then(parse_live),
        Err(_) => None,
    };
    let Some((seq, json)) = live else {
        let failure = match result {
            Err(failure) => failure,
            Ok(_) => bug("a live answer could not be read".into()),
        };
        went_stale(&mirror, failure);
        return Ok(());
    };
    // Only one wait is out, and the provider answers it early only when
    // its seq differs: after a restart that may be a lower one.
    show(&mirror, seq, json);
    let armed = Outbox::of(lua).and_then(|outbox| {
        let id = outbox.next_id();
        Outbox::post(
            lua,
            Outgoing::Timer {
                id,
                after: MIRROR_GAP,
            },
        )
        .map(|()| id)
    });
    match armed {
        Ok(id) => {
            exported.timers.borrow_mut().insert(id, key);
        }
        Err(err) => went_stale(&mirror, failure_of(&err)),
    }
    Ok(())
}

/// Timer `id` came due. A mirror's timer sends its next call; any other
/// id does nothing. The host calls it for every timer.
pub fn fired(lua: &Lua, id: CallId) -> mlua::Result<()> {
    let Some(exported) = lua.app_data_ref::<Rc<Exported>>().map(|e| Rc::clone(&e)) else {
        return Ok(());
    };
    let Some(key) = exported.timers.borrow_mut().remove(&id) else {
        return Ok(());
    };
    let mirror = exported.mirrors.borrow().get(&key).cloned();
    if let Some(mirror) = mirror {
        watch(lua, &exported, key, &mirror);
    }
    Ok(())
}

/// Shows change `seq` in the mirror.
fn show(mirror: &Mirror, seq: u64, json: serde_json::Value) {
    mirror.core.set(json);
    mirror.seq.set(seq);
}

/// The mirror keeps its last value and stops following.
fn went_stale(mirror: &Mirror, failure: Failure) {
    mirror.watching.set(false);
    *mirror.stale.borrow_mut() = Some(failure);
}

/// A failure from a thrown error, for a mirror that could not ask.
fn failure_of(err: &mlua::Error) -> Failure {
    let text = cause_of(&err.to_string());
    if let Some((code, message)) = text.split_once(": ")
        && code.starts_with("h7/")
    {
        return Failure {
            code: code.to_string(),
            message: message.to_string(),
            next: String::new(),
        };
    }
    Failure {
        code: INTERNAL.to_string(),
        message: text,
        next: String::new(),
    }
}

/// `Plugins:Stale(mirror)`: why the mirror stopped following its value,
/// as an H7Error, or nil while it follows.
fn stale_of(lua: &Lua, value: &Value) -> mlua::Result<Value> {
    let Value::UserData(value) = value else {
        return Err(bad_argument(
            "Plugins:Stale: not a mirror of another plugin's live value",
        ));
    };
    let exported = exported(lua)?;
    let mirrors: Vec<Rc<Mirror>> = exported.mirrors.borrow().values().cloned().collect();
    for mirror in mirrors {
        let proxy = reactive::proxy(lua, &mirror.core)?;
        if proxy.to_pointer() == value.to_pointer() {
            return match &*mirror.stale.borrow() {
                Some(failure) => future::h7_error(lua, failure),
                None => Ok(Value::Nil),
            };
        }
    }
    Err(bad_argument(
        "Plugins:Stale: not a mirror of another plugin's live value",
    ))
}

/// Why a value cannot be copied between plugins.
#[derive(Debug, Clone, thiserror::Error)]
pub enum CopyError {
    #[error("more than {} values, too many to copy", COPY_ITEMS)]
    TooMany,
    #[error("more than {} bytes of text, too much to copy", COPY_BYTES)]
    TooLong,
    #[error("tables nested more than {} deep", COPY_DEPTH)]
    TooDeep,
    #[error("a number that is not finite")]
    NotFinite,
    #[error("a string that is not UTF-8")]
    NotUtf8,
    #[error("a key that is not UTF-8")]
    KeyNotUtf8,
    #[error("a table that holds itself, which cannot be copied")]
    HoldsItself,
    #[error("a function, which cannot be passed")]
    Function,
    #[error("a live value, which passes between plugins only as an export of its own")]
    Live,
    #[error("a {0}, which cannot be passed")]
    Kind(&'static str),
    #[error("a {0} key, which cannot be copied")]
    Key(&'static str),
    #[error("a table with both list items and named keys")]
    Mixed,
    #[error("a list with holes")]
    Holes,
    #[error("a table that could not be read: {0}")]
    Read(#[from] mlua::Error),
}

/// A deep copy of `value` as JSON data, or why it cannot be copied.
pub fn copy_of(value: &Value) -> Result<serde_json::Value, CopyError> {
    copy_with(value, &mut Size::default())
}

/// [`copy_of`], counting into `size`, so that several values copied for
/// one Export or one call share the limits.
fn copy_with(value: &Value, size: &mut Size) -> Result<serde_json::Value, CopyError> {
    copy(value, &mut Vec::new(), size)
}

/// What a copy holds so far.
#[derive(Default)]
struct Size {
    items: usize,
    bytes: usize,
}

impl Size {
    fn text(&mut self, text: &str) -> Result<(), CopyError> {
        self.bytes += text.len();
        if self.bytes > COPY_BYTES {
            return Err(CopyError::TooLong);
        }
        Ok(())
    }
}

fn copy(
    value: &Value,
    path: &mut Vec<usize>,
    size: &mut Size,
) -> Result<serde_json::Value, CopyError> {
    size.items += 1;
    if size.items > COPY_ITEMS {
        return Err(CopyError::TooMany);
    }
    Ok(match value {
        Value::Nil => serde_json::Value::Null,
        Value::Boolean(b) => serde_json::Value::Bool(*b),
        Value::Integer(n) => serde_json::Value::from(*n),
        Value::Number(n) => serde_json::Number::from_f64(*n)
            .map(serde_json::Value::Number)
            .ok_or(CopyError::NotFinite)?,
        Value::String(text) => match text.to_str() {
            Ok(text) => {
                size.text(&text)?;
                serde_json::Value::String(text.to_string())
            }
            Err(_) => return Err(CopyError::NotUtf8),
        },
        Value::Table(table) => {
            let here = table.to_pointer() as usize;
            if path.contains(&here) {
                return Err(CopyError::HoldsItself);
            }
            if path.len() >= COPY_DEPTH {
                return Err(CopyError::TooDeep);
            }
            path.push(here);
            let out = copy_table(table, path, size);
            path.pop();
            out?
        }
        Value::Function(_) => return Err(CopyError::Function),
        Value::UserData(data) if data.is::<ReadValue>() => return Err(CopyError::Live),
        other => return Err(CopyError::Kind(other.type_name())),
    })
}

/// A table of only string keys is an object; one of only keys 1..n, a
/// list. Anything else is refused.
fn copy_table(
    table: &Table,
    path: &mut Vec<usize>,
    size: &mut Size,
) -> Result<serde_json::Value, CopyError> {
    let mut named = serde_json::Map::new();
    let mut listed: Vec<(usize, serde_json::Value)> = Vec::new();
    for pair in table.pairs::<Value, Value>() {
        let (key, value) = pair?;
        let index = match key {
            Value::Integer(n) => usize::try_from(n).ok(),
            Value::Number(n) if n.fract() == 0.0 && n >= 1.0 && n <= u32::MAX as f64 => {
                Some(n as usize)
            }
            Value::String(text) => {
                let Ok(text) = text.to_str() else {
                    return Err(CopyError::KeyNotUtf8);
                };
                size.text(&text)?;
                named.insert(text.to_string(), copy(&value, path, size)?);
                continue;
            }
            _ => None,
        };
        match index {
            Some(index) if index >= 1 => listed.push((index, copy(&value, path, size)?)),
            _ => return Err(CopyError::Key(key.type_name())),
        }
    }
    if listed.is_empty() {
        return Ok(serde_json::Value::Object(named));
    }
    if !named.is_empty() {
        return Err(CopyError::Mixed);
    }
    listed.sort_by_key(|(index, _)| *index);
    if listed
        .iter()
        .enumerate()
        .any(|(at, (index, _))| *index != at + 1)
    {
        return Err(CopyError::Holes);
    }
    Ok(serde_json::Value::Array(
        listed.into_iter().map(|(_, value)| value).collect(),
    ))
}
