//! Exports between plugins (design spec 8.1), across VMs.
//!
//! A provider declares `[exports] version` and calls `Plugins:Export(api)`
//! once, at load. A consumer declares the provider under `[dependencies]`
//! and calls `Plugins:Get(name)`, which checks the version against the
//! range and hands back a read-only table:
//!
//! - An exported function becomes a function that returns a [`Future`].
//!   The call runs in the provider's VM, as a task whose every slice has
//!   the call budget: the first runs at once; if it waits, later slices
//!   run when the provider's VM delivers. The reply goes back to the consumer's VM, and its
//!   Future settles there (`Then` handlers and waiting tasks run when
//!   that VM delivers).
//! - An exported ReadValue is mirrored: the provider's value is copied
//!   into a [`CoreValue`] whenever its `Changed` fires, and each consumer
//!   holds a read-only proxy of it, brought up to date by an empty entry
//!   on the consumer's VM.
//! - Anything else exported is plain data, copied once.
//!
//! Arguments and results are deep copies of JSON data. Functions, live
//! values, tables that hold themselves, tables that nest past
//! [`COPY_DEPTH`] and copies past [`COPY_BYTES`] of text are refused, in
//! the VM that sends them. Calls a provider makes while serving a call,
//! from any coroutine of the call's task, count as nested: the call at depth [`MAX_NESTING`] fails with
//! `h7/export_cycle`, which stops a cycle of awaits between plugins.
//! A plugin has at most [`MAX_IN_FLIGHT`] calls of its own waiting for a
//! reply; the next fails with `h7/call_failed` before its arguments are
//! copied. The nested calls its providers make while serving them are
//! counted apart, up to [`MAX_IN_FLIGHT`] times [`MAX_NESTING`], so its
//! own calls never starve them. A cancelled call still counts until its
//! reply comes back.
//!
//! A call's reply leaves after the provider's exported values are copied
//! into their mirrors, so code after `Await` reads what the call set.
//!
//! The registry, [`Exports`], is shared by every worker. Each VM that
//! takes part gets a link in its app data ([`Exports::link`]), which
//! also returns the table the Plugins service hands out as `Plugins`.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use mlua::{
    AnyUserData, Function, Lua, MetaMethod, MultiValue, ObjectLike, Table, UserData,
    UserDataMethods, UserDataRef, Value,
};
use semver::{Version, VersionReq};

use super::budget::Entry;
use super::reactive::{self, CoreValue, ReadValue};
use super::signal::{self, OnError, Signal};
use super::vm::{Fault, Vm};
use super::worker::VmHandle;
use crate::error::{
    CALL_FAILED, CANCELLED, DEP_MISSING, DEP_VERSION, EXPORT_CYCLE, bad_argument, thrown,
};

/// The call depth that fails with `h7/export_cycle`: a plugin's own call
/// is depth 1, a call its provider makes while serving it is depth 2.
pub const MAX_NESTING: usize = 8;

/// How many calls of its own one plugin may have waiting for a reply,
/// cancelled ones included: each holds its copied arguments and a run on
/// the provider. The nested calls made while serving them have a bound
/// of their own, this times [`MAX_NESTING`].
pub const MAX_IN_FLIGHT: usize = 64;

/// How deep a copied table may nest.
pub const COPY_DEPTH: usize = 32;

/// How many values one copy may hold. The copy runs in Rust, where the
/// budget cannot stop it.
const COPY_ITEMS: usize = 65_536;

/// How many bytes of strings (keys and values) one copy may hold, so a
/// copy cannot fill the heap of the VM that receives it.
pub const COPY_BYTES: usize = 1 << 20;

/// Await, the handler `Then` connects, and the runner of a call's task.
/// The runner has no `pcall`, which a task cannot wait inside: a failing
/// slice reaches the scheduler, which runs the call's `on_error`.
const HELPERS: &str = r#"
local pending, signal_of, result = ...
local function await(f)
    if pending(f) then
        signal_of(f):Wait()
    end
    return result(f)
end
local function after(f, fn)
    return function()
        fn(result(f))
    end
end
local function runner(f, reply, ...)
    reply(f(...))
end
return await, after, runner
"#;

/// A failed call: the code and the message.
type Failure = (&'static str, String);

/// What a call gives back, copied.
type Answer = Result<serde_json::Value, Failure>;

/// One provider's exports.
struct Provider {
    version: Version,
    vm: VmHandle,
    functions: BTreeSet<String>,
    data: BTreeMap<String, serde_json::Value>,
    /// The exported values; their mirrors are in [`Registry::mirrors`].
    values: BTreeSet<String>,
}

/// An exported value, and the VMs that hold a proxy of it.
struct Mirror {
    core: CoreValue,
    /// Each VM with a proxy, and the range it asked for. A reload takes
    /// the mirror over only in a version every range matches.
    watchers: Vec<(VmHandle, VersionReq)>,
    /// The values of mirrors that an incompatible reload replaced, kept
    /// so the consumers pinned to the old range keep their last value.
    frozen: Vec<CoreValue>,
}

/// Every provider's exports, by plugin name. Shared by the workers.
#[derive(Default)]
pub struct Exports {
    registry: Mutex<Registry>,
}

#[derive(Default)]
struct Registry {
    providers: HashMap<String, Provider>,
    /// The mirrors of exported values, by provider and key. They outlive
    /// the provider: consumers keep the last value while it is gone, and
    /// a reload that exports the key again in a version every consumer's
    /// range matches takes the mirror over, so their proxies follow the
    /// new value. Otherwise the reload gets a new mirror, and the old
    /// consumers keep the last value (all of them, since they share it;
    /// a consumer whose range matches follows again once it reloads).
    mirrors: HashMap<String, BTreeMap<String, Mirror>>,
}

impl Exports {
    pub fn new() -> Arc<Exports> {
        Arc::new(Exports::default())
    }

    fn lock(&self) -> MutexGuard<'_, Registry> {
        self.registry.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Links the VM `me` (run this on its worker, as one entry): `version`
    /// is its `[exports] version`, if any, and `deps` its
    /// `[dependencies]`. Returns the table with `Export` and `Get`.
    pub fn link(
        self: &Arc<Self>,
        lua: &Lua,
        me: VmHandle,
        version: Option<Version>,
        deps: HashMap<String, VersionReq>,
    ) -> mlua::Result<Table> {
        let pending = lua.create_function(|_, f: UserDataRef<Future>| Ok(f.0.pending()))?;
        let signal_of = lua.create_function(|_, f: UserDataRef<Future>| Ok(f.0.signal.clone()))?;
        let result = lua.create_function(|_, f: UserDataRef<Future>| {
            Ok((f.0.value.borrow().clone(), f.0.error.borrow().clone()))
        })?;
        let (await_fn, after, runner): (Function, Function, Function) = lua
            .load(HELPERS)
            .set_name("=h7")
            .call((pending, signal_of, result))?;
        let name = me.name().to_string();
        lua.set_app_data(Rc::new(Link {
            exports: Arc::clone(self),
            me,
            name,
            version,
            deps,
            exported: Cell::new(false),
            functions: RefCell::default(),
            values: RefCell::default(),
            calls: RefCell::default(),
            in_flight: Arc::default(),
            nested: Arc::default(),
            synced: Cell::new(None),
            next: Cell::new(0),
            chains: signal::weak_keys(lua)?,
            await_fn,
            after,
            runner,
        }));
        let plugins = lua.create_table()?;
        plugins.raw_set(
            "Export",
            lua.create_function(|lua, (_, api): (Value, Table)| export(lua, api))?,
        )?;
        plugins.raw_set(
            "Get",
            lua.create_function(|lua, (_, name): (Value, String)| get(lua, &name))?,
        )?;
        plugins.set_readonly(true);
        Ok(plugins)
    }

    /// Checks `deps` at load: each is exported, in a version its range
    /// matches. The first problem, as `"h7/dep_missing: ..."`.
    pub fn check(&self, deps: &HashMap<String, VersionReq>) -> Result<(), String> {
        let providers = self.lock();
        let mut names: Vec<&String> = deps.keys().collect();
        names.sort();
        for name in names {
            let provider = providers.providers.get(name.as_str());
            if let Err((code, message)) = matches(name, &deps[name], provider) {
                return Err(format!("{code}: {message}"));
            }
        }
        Ok(())
    }

    /// Drops the exports of the VM `vm`, when it unloads, and its place
    /// among the watchers of other plugins' values. Its mirrors keep their
    /// last value in the plugins that hold them, until it exports them
    /// again. A VM of the same plugin that has exported since keeps its
    /// exports, so the order of a reload's steps does not matter.
    pub fn remove(&self, vm: &VmHandle) {
        let mut registry = self.lock();
        let name = vm.name();
        if (registry.providers.get(name)).is_some_and(|provider| provider.vm.same(vm)) {
            registry.providers.remove(name);
        }
        for mirrors in registry.mirrors.values_mut() {
            for mirror in mirrors.values_mut() {
                mirror.watchers.retain(|(watcher, _)| !watcher.same(vm));
            }
        }
    }

    /// The exported value of the VM `pusher` changed: copy it, and bring
    /// each consumer's proxy up to date with an empty entry. Dropped
    /// unless `pusher` is the registered provider: a removed VM can still
    /// run work queued on its worker, and must not overwrite the value of
    /// the VM that replaced it. The comparison runs after the registry
    /// lock is dropped: only the provider's worker pushes its values.
    fn push(&self, pusher: &VmHandle, key: &str, value: serde_json::Value) {
        let provider = pusher.name();
        let (core, watchers): (CoreValue, Vec<VmHandle>) = {
            let registry = self.lock();
            if !(registry.providers.get(provider)).is_some_and(|p| p.vm.same(pusher)) {
                return;
            }
            let Some(mirror) = (registry.mirrors.get(provider)).and_then(|m| m.get(key)) else {
                return;
            };
            let watchers = mirror.watchers.iter().map(|(vm, _)| vm.clone()).collect();
            (mirror.core.clone(), watchers)
        };
        if core.set(value) {
            update(watchers);
        }
    }
}

/// Brings the proxies in `watchers` up to date, with an empty entry on
/// each VM. The profile keeps it as `mirror`, counted with the plugin's
/// calls: it is host work, but the Computeds it flushes are the plugin's.
fn update(watchers: Vec<VmHandle>) {
    for vm in watchers {
        vm.post(|vm| {
            if let Some(vm) = vm
                && let Err(fault) = vm.run_as(Entry::Event, "mirror", |_| Ok(()))
            {
                vm.keep(fault);
            }
        });
    }
}

/// Whether `provider` exports a version `req` matches.
fn matches(name: &str, req: &VersionReq, provider: Option<&Provider>) -> Result<(), Failure> {
    let Some(provider) = provider else {
        return Err((
            DEP_MISSING,
            format!("{name} is not loaded or exports nothing"),
        ));
    };
    if !req.matches(&provider.version) {
        return Err((
            DEP_VERSION,
            format!(
                "{name} exports version {}, and this plugin asks for {req}",
                provider.version
            ),
        ));
    }
    Ok(())
}

/// One VM's side of the exports, in its app data.
struct Link {
    exports: Arc<Exports>,
    me: VmHandle,
    name: String,
    version: Option<Version>,
    deps: HashMap<String, VersionReq>,
    exported: Cell<bool>,
    /// The functions this VM exports.
    functions: RefCell<HashMap<String, Function>>,
    /// The values this VM exports, by key.
    values: RefCell<Vec<(String, AnyUserData)>>,
    /// This VM's calls waiting for a reply, by id.
    calls: RefCell<HashMap<u64, Rc<FutureState>>>,
    /// This VM's own calls whose reply has not come back, cancelled ones
    /// included. Lowered by the reply, on the worker of the VM that made
    /// the call.
    in_flight: Arc<AtomicUsize>,
    /// Likewise, the nested calls providers make while serving this VM's
    /// calls.
    nested: Arc<AtomicUsize>,
    /// The reactive epoch at the last [`sync`]: none yet, or what was
    /// copied then.
    synced: Cell<Option<u64>>,
    next: Cell<u64>,
    /// The plugins each call task running here was called through: a
    /// [`Chain`] by the task's thread, in a weak-keyed table, so an entry
    /// goes with its task.
    chains: Table,
    await_fn: Function,
    after: Function,
    runner: Function,
}

fn link(lua: &Lua) -> mlua::Result<Rc<Link>> {
    lua.app_data_ref::<Rc<Link>>()
        .map(|link| Rc::clone(&link))
        .ok_or_else(|| mlua::Error::runtime("exports are not set up in this VM"))
}

/// `Plugins:Export(api)`.
fn export(lua: &Lua, api: Table) -> mlua::Result<()> {
    let link = link(lua)?;
    let Some(version) = link.version.clone() else {
        return Err(bad_argument(format!(
            "{} has no [exports] version in plugin.toml",
            link.name
        )));
    };
    if link.exported.get() {
        return Err(mlua::Error::runtime("Plugins:Export runs once, at load"));
    }
    let mut provider = Provider {
        version,
        vm: link.me.clone(),
        functions: BTreeSet::new(),
        data: BTreeMap::new(),
        values: BTreeSet::new(),
    };
    let mut values = Vec::new();
    let mut functions = HashMap::new();
    for pair in api.pairs::<Value, Value>() {
        let (key, value) = pair?;
        let Value::String(key) = key else {
            return Err(bad_argument("export names are strings"));
        };
        let key = key.to_str()?.to_string();
        match value {
            Value::Function(f) => {
                provider.functions.insert(key.clone());
                functions.insert(key, f);
            }
            Value::UserData(value) if value.is::<ReadValue>() => {
                let now = copy_of(&value.call_method::<Value>("Get", ())?)
                    .map_err(|err| bad_argument(format!("{key}: {err}")))?;
                provider.values.insert(key.clone());
                values.push((key, value, now));
            }
            value => {
                let data = copy_of(&value).map_err(|err| bad_argument(format!("{key}: {err}")))?;
                provider.data.insert(key, data);
            }
        }
    }
    // Watched only once every key copied: a failed Export leaves no
    // handler behind.
    for (key, value, _) in &values {
        watch(lua, &link, key, value)?;
    }
    link.exported.set(true);
    *link.functions.borrow_mut() = functions;
    *link.values.borrow_mut() = (values.iter())
        .map(|(key, value, _)| (key.clone(), value.clone()))
        .collect();
    let mut watchers = Vec::new();
    {
        let mut registry = link.exports.lock();
        let version = provider.version.clone();
        registry.providers.insert(link.name.clone(), provider);
        let mirrors = registry.mirrors.entry(link.name.clone()).or_default();
        for (key, _, now) in values {
            match mirrors.get_mut(&key) {
                // A reload: the consumers' proxies follow the new value.
                Some(mirror) if mirror.watchers.iter().all(|(_, req)| req.matches(&version)) => {
                    if mirror.core.set(now) {
                        watchers.extend(mirror.watchers.iter().map(|(vm, _)| vm.clone()));
                    }
                }
                // A first export, or a reload in a version some consumer's
                // range does not match, whose values it must not see.
                old => {
                    let frozen = match old {
                        Some(old) => {
                            let mut frozen = std::mem::take(&mut old.frozen);
                            frozen.push(old.core.clone());
                            frozen
                        }
                        None => Vec::new(),
                    };
                    let mirror = Mirror {
                        core: CoreValue::new(now),
                        watchers: Vec::new(),
                        frozen,
                    };
                    mirrors.insert(key, mirror);
                }
            }
        }
    }
    watchers.sort_by(|a, b| a.name().cmp(b.name()));
    watchers.dedup_by(|a, b| a.same(b));
    update(watchers);
    Ok(())
}

/// Copies this VM's exported values into their mirrors now. Their
/// `Changed` handlers would do it only at the VM's next deliver, after a
/// call's reply: run before a reply, so the update reaches each consumer
/// first. A value that fails to copy is left to its handler to report.
/// Skipped when no value of the VM changed since the last sync.
fn sync(lua: &Lua, link: &Link) {
    if link.values.borrow().is_empty() || link.synced.get() == Some(reactive::epoch(lua)) {
        return;
    }
    let values = link.values.borrow().clone();
    for (key, value) in values {
        let now = value.call_method::<Value>("Get", ());
        if let Ok(Ok(now)) = now.map(|now| copy_of(&now)) {
            link.exports.push(&link.me, &key, now);
        }
    }
    // After the copies: a `Get` may run a Computed, which moves the epoch.
    link.synced.set(Some(reactive::epoch(lua)));
}

/// Copies the exported `value` into its mirror whenever it changes. The
/// profile keeps the copy as host work named `export`.
fn watch(lua: &Lua, link: &Link, key: &str, value: &AnyUserData) -> mlua::Result<()> {
    let exports = Arc::clone(&link.exports);
    let (me, key) = (link.me.clone(), key.to_string());
    let source = value.clone();
    let push = lua.create_function(move |_, ()| {
        let now = copy_of(&source.call_method::<Value>("Get", ())?)
            .map_err(|err| bad_argument(format!("{key}: {err}")))?;
        exports.push(&me, &key, now);
        Ok(())
    })?;
    let changed = value.borrow::<ReadValue>()?.changed(lua)?;
    changed.connect_host(lua, push, "export")?;
    Ok(())
}

/// `Plugins:Get(name)`.
fn get(lua: &Lua, name: &str) -> mlua::Result<Table> {
    let link = link(lua)?;
    let Some(req) = link.deps.get(name) else {
        return Err(bad_argument(format!(
            "{name} is not under [dependencies] in plugin.toml"
        )));
    };
    let (functions, data, values) = {
        let mut registry = link.exports.lock();
        let Registry { providers, mirrors } = &mut *registry;
        let provider = providers.get(name);
        if let Err((code, message)) = matches(name, req, provider) {
            return Err(thrown(code, message));
        }
        let Some(provider) = provider else {
            return Err(thrown(DEP_MISSING, name));
        };
        let mirrors = mirrors.entry(name.to_string()).or_default();
        let mut values = Vec::new();
        for key in &provider.values {
            let Some(mirror) = mirrors.get_mut(key) else {
                continue;
            };
            // A plugin has one VM: a reloaded one takes the old one's place.
            if !mirror.watchers.iter().any(|(vm, _)| vm.same(&link.me)) {
                mirror.watchers.retain(|(vm, _)| vm.name() != link.name);
                mirror.watchers.push((link.me.clone(), req.clone()));
            }
            values.push((key.clone(), mirror.core.clone()));
        }
        (provider.functions.clone(), provider.data.clone(), values)
    };
    let api = lua.create_table()?;
    for function in functions {
        let (provider, called) = (name.to_string(), function.clone());
        let caller =
            lua.create_function(move |lua, args: MultiValue| call(lua, &provider, &called, args))?;
        api.raw_set(function, caller)?;
    }
    for (key, value) in data {
        api.raw_set(key, reactive::from_json(lua, &value)?)?;
    }
    for (key, core) in values {
        api.raw_set(key, reactive::proxy(lua, &core)?)?;
    }
    api.set_readonly(true);
    Ok(api)
}

/// A call to `provider`'s `function`, from this VM.
fn call(lua: &Lua, provider: &str, function: &str, args: MultiValue) -> mlua::Result<Future> {
    let link = link(lua)?;
    let id = link.next.get() + 1;
    link.next.set(id);
    let state = Rc::new(FutureState {
        id,
        status: Cell::new(Status::Pending),
        value: RefCell::new(Value::Nil),
        error: RefCell::new(Value::Nil),
        signal: Signal::new(lua)?,
    });
    // By the running task, not the running coroutine: a coroutine the
    // call's task made, which can hand its Future back, is the same call.
    let chained = match signal::current(lua) {
        Some(task) => link.chains.raw_get::<Option<UserDataRef<Chain>>>(task)?,
        None => None,
    };
    // A nested call counts against the plugin whose call it serves, apart
    // from that plugin's own calls, under a looser bound.
    let (mut chain, in_flight, nested, cap) = match chained {
        Some(chain) => (
            chain.names.to_vec(),
            Arc::clone(&chain.nested),
            Arc::clone(&chain.nested),
            MAX_IN_FLIGHT * MAX_NESTING,
        ),
        None => (
            Vec::new(),
            Arc::clone(&link.in_flight),
            Arc::clone(&link.nested),
            MAX_IN_FLIGHT,
        ),
    };
    // Before the copy: past the cap, nothing is copied or posted.
    if in_flight.load(Ordering::Relaxed) >= cap {
        let message = format!("{cap} calls are already waiting for a reply");
        state.settle(lua, Err((CALL_FAILED, message)))?;
        return Ok(Future(state));
    }
    let mut copied = Vec::with_capacity(args.len());
    for (index, arg) in args.iter().enumerate() {
        let arg =
            copy_of(arg).map_err(|err| bad_argument(format!("argument {}: {err}", index + 1)))?;
        copied.push(arg);
    }
    chain.push(link.name.clone());
    if chain.len() >= MAX_NESTING {
        let path = format!("{} -> {provider}", chain.join(" -> "));
        let message = format!("calls between plugins nest {} deep: {path}", chain.len());
        state.settle(lua, Err((EXPORT_CYCLE, message)))?;
        return Ok(Future(state));
    }
    // Checked again on each call: the provider may have been reloaded in
    // another version since `Get`.
    let target = {
        let registry = link.exports.lock();
        let found = registry.providers.get(provider);
        let checked = match link.deps.get(provider) {
            Some(req) => matches(provider, req, found),
            None => Ok(()),
        };
        checked.and_then(|()| {
            found.map(|p| p.vm.clone()).ok_or_else(|| {
                let message = format!("{provider} is not loaded or exports nothing");
                (DEP_MISSING, message)
            })
        })
    };
    let target = match target {
        Ok(target) => target,
        Err(failure) => {
            state.settle(lua, Err(failure))?;
            return Ok(Future(state));
        }
    };
    link.calls.borrow_mut().insert(id, Rc::clone(&state));
    in_flight.fetch_add(1, Ordering::Relaxed);
    let reply = Reply {
        to: link.me.clone(),
        id,
        in_flight: Arc::clone(&in_flight),
        sent: false,
    };
    let (provider, function) = (provider.to_string(), function.to_string());
    let chain = Chain {
        names: chain.into(),
        nested,
    };
    target.post(move |vm| serve(vm, &provider, &function, copied, chain, reply));
    Ok(Future(state))
}

/// On the provider's worker: starts the call's task. Its first slice runs
/// now, under the call budget.
fn serve(
    vm: Option<&mut Vm>,
    provider: &str,
    function: &str,
    args: Vec<serde_json::Value>,
    chain: Chain,
    reply: Reply,
) {
    let Some(vm) = vm else {
        reply.send(Err((DEP_MISSING, format!("{provider} is not running"))));
        return;
    };
    let reply = Rc::new(RefCell::new(Some(reply)));
    let held = Rc::clone(&reply);
    // Profiled under the function's name, as its later slices are.
    let name = format!("{provider}.{function}");
    let out = vm.run_as(Entry::Call, &name, |lua| {
        start(lua, function, args, chain, held)
    });
    let Err(fault) = out else {
        return;
    };
    // No sync: the task's own failures went to its `on_error`, so a
    // reply still here means none of the call's code ran.
    if let Some(reply) = reply.borrow_mut().take() {
        reply.send(Err((
            CALL_FAILED,
            format!("{provider}.{function}: {fault}"),
        )));
    }
    // An overrun counts against the provider, as in a later slice; a
    // plain error is the call's (bad input from the caller may cause it).
    vm.keep(match fault {
        Fault::Error(text) => Fault::CallError(text),
        fault => fault,
    });
}

fn start(
    lua: &Lua,
    function: &str,
    args: Vec<serde_json::Value>,
    chain: Chain,
    reply: Rc<RefCell<Option<Reply>>>,
) -> mlua::Result<()> {
    let link = link(lua)?;
    let Some(f) = link.functions.borrow().get(function).cloned() else {
        return Err(mlua::Error::runtime(format!(
            "{} exports no function {function}",
            link.name
        )));
    };
    let task = lua.create_thread(link.runner.clone())?;
    link.chains.raw_set(&task, chain)?;
    let name = format!("{}.{function}", link.name);
    let profiled: Rc<str> = Rc::from(name.as_str());
    // The task returned: its first value is the answer.
    let answer = {
        let (reply, name, link) = (Rc::clone(&reply), name.clone(), Rc::clone(&link));
        lua.create_function(move |lua, value: Value| {
            let answer =
                copy_of(&value).map_err(|err| (CALL_FAILED, format!("{name} returned {err}")));
            if let Some(reply) = reply.borrow_mut().take() {
                sync(lua, &link);
                reply.send(answer);
            }
            Ok(())
        })?
    };
    // A slice of the task failed: an error, an overrun, a bad yield.
    let excuse = Vm::excuse(lua);
    let (held, weak) = (Rc::clone(&link), lua.weak());
    let on_error: OnError = Box::new(move |err| {
        if let Some(excuse) = &excuse {
            excuse.set(true);
        }
        if let Some(reply) = reply.borrow_mut().take() {
            if let Some(lua) = weak.try_upgrade() {
                sync(&lua, &held);
            }
            reply.send(Err((CALL_FAILED, format!("{name}: {err}"))));
        }
    });
    let mut call = vec![Value::Function(f), Value::Function(answer)];
    for arg in &args {
        call.push(reactive::from_json(lua, arg)?);
    }
    let call = MultiValue::from_vec(call);
    signal::start(lua, task, call, Entry::Call, Some(profiled), on_error)
}

/// The plugins a call task was called through, kept under its thread,
/// and the count of nested calls in flight of the first of them, which
/// the task's own calls count against.
struct Chain {
    names: Arc<[String]>,
    nested: Arc<AtomicUsize>,
}

impl UserData for Chain {}

/// The way back to the caller. Dropped unsent (the provider's task
/// stopped, or its VM went away), it fails the call. Either way it lowers
/// the count of calls in flight it was charged to when it arrives.
struct Reply {
    to: VmHandle,
    id: u64,
    in_flight: Arc<AtomicUsize>,
    sent: bool,
}

impl Reply {
    /// Settles the caller's Future in an entry the profile keeps as
    /// host work named `reply`, apart from the plugin's own entries.
    fn send(mut self, answer: Answer) {
        self.sent = true;
        let (id, in_flight) = (self.id, Arc::clone(&self.in_flight));
        self.to.post(move |vm| {
            in_flight.fetch_sub(1, Ordering::Relaxed);
            if let Some(vm) = vm
                && let Err(fault) =
                    vm.run_host(Entry::Event, "reply", |lua| resolve(lua, id, answer))
            {
                vm.keep(fault);
            }
        });
    }
}

impl Drop for Reply {
    fn drop(&mut self) {
        if !self.sent {
            let reply = Reply {
                to: self.to.clone(),
                id: self.id,
                in_flight: Arc::clone(&self.in_flight),
                sent: false,
            };
            reply.send(Err((
                CALL_FAILED,
                "the call stopped before it answered".into(),
            )));
        }
    }
}

/// On the caller's worker: settles call `id`.
fn resolve(lua: &Lua, id: u64, answer: Answer) -> mlua::Result<()> {
    let Some(state) = link(lua)?.calls.borrow_mut().remove(&id) else {
        return Ok(());
    };
    let answer = match answer {
        Ok(value) => Ok(reactive::from_json(lua, &value)?),
        Err(failure) => Err(failure),
    };
    state.settle(lua, answer)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Status {
    Pending,
    Done,
    Failed,
    Cancelled,
}

impl Status {
    fn word(self) -> &'static str {
        match self {
            Status::Pending => "pending",
            Status::Done => "done",
            Status::Failed => "failed",
            Status::Cancelled => "cancelled",
        }
    }
}

struct FutureState {
    /// The call's id in [`Link::calls`].
    id: u64,
    status: Cell<Status>,
    value: RefCell<Value>,
    /// An H7Error table once failed or cancelled.
    error: RefCell<Value>,
    /// Fired once it settles: waiting tasks and `Then` handlers.
    signal: Signal,
}

impl FutureState {
    fn pending(&self) -> bool {
        self.status.get() == Status::Pending
    }

    /// Sets the outcome, unless it already has one, and wakes what waits.
    fn settle(&self, lua: &Lua, answer: Result<Value, Failure>) -> mlua::Result<()> {
        if !self.pending() {
            return Ok(());
        }
        match answer {
            Ok(value) => {
                *self.value.borrow_mut() = value;
                self.status.set(Status::Done);
            }
            Err((code, message)) => {
                *self.error.borrow_mut() = h7_error(lua, code, &message)?;
                self.status.set(if code == CANCELLED {
                    Status::Cancelled
                } else {
                    Status::Failed
                });
            }
        }
        self.signal.fire(lua, ())
    }
}

/// An H7Error: `{ code = ..., message = ... }`.
fn h7_error(lua: &Lua, code: &str, message: &str) -> mlua::Result<Value> {
    let error = lua.create_table()?;
    error.raw_set("code", code)?;
    error.raw_set("message", message)?;
    Ok(Value::Table(error))
}

/// A result that comes later (`Future<T>` in Core.d.luau): `Await`,
/// `Then`, `Cancel` and `State`.
pub struct Future(Rc<FutureState>);

impl UserData for Future {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("State", |_, this, ()| Ok(this.0.status.get().word()));
        methods.add_method("Cancel", |lua, this, ()| {
            // Its reply, if one ever comes, finds nothing to settle.
            link(lua)?.calls.borrow_mut().remove(&this.0.id);
            this.0
                .settle(lua, Err((CANCELLED, "the Future was cancelled".into())))
        });
        methods.add_function("Then", |lua, (future, f): (AnyUserData, Function)| {
            let state = Rc::clone(&future.borrow::<Future>()?.0);
            let handler: Function = link(lua)?.after.call((future.clone(), f))?;
            state.signal.connect(lua, handler, true)?;
            // Settled already: run it as a task all the same.
            if !state.pending() {
                state.signal.fire(lua, ())?;
            }
            Ok(future)
        });
        // `Await` is Luau, since it yields: look it up through `__index`.
        methods.add_meta_method(MetaMethod::Index, |lua, _, key: String| {
            if key == "Await" {
                Ok(Value::Function(link(lua)?.await_fn.clone()))
            } else {
                Ok(Value::Nil)
            }
        });
    }
}

/// A deep copy of `value` as JSON data, or why it cannot be copied.
fn copy_of(value: &Value) -> Result<serde_json::Value, String> {
    copy(value, &mut Vec::new(), &mut Size::default())
}

/// What a copy holds so far.
#[derive(Default)]
struct Size {
    items: usize,
    bytes: usize,
}

impl Size {
    fn text(&mut self, text: &str) -> Result<(), String> {
        self.bytes += text.len();
        if self.bytes > COPY_BYTES {
            return Err(format!(
                "more than {COPY_BYTES} bytes of text, too much to copy"
            ));
        }
        Ok(())
    }
}

fn copy(
    value: &Value,
    path: &mut Vec<usize>,
    size: &mut Size,
) -> Result<serde_json::Value, String> {
    size.items += 1;
    if size.items > COPY_ITEMS {
        return Err(format!("more than {COPY_ITEMS} values, too many to copy"));
    }
    Ok(match value {
        Value::Nil => serde_json::Value::Null,
        Value::Boolean(b) => serde_json::Value::Bool(*b),
        Value::Integer(n) => serde_json::Value::from(*n),
        Value::Number(n) => serde_json::Number::from_f64(*n)
            .map(serde_json::Value::Number)
            .ok_or("a number that is not finite")?,
        Value::String(text) => match text.to_str() {
            Ok(text) => {
                size.text(&text)?;
                serde_json::Value::String(text.to_string())
            }
            Err(_) => return Err("a string that is not UTF-8".into()),
        },
        Value::Table(table) => {
            let here = table.to_pointer() as usize;
            if path.contains(&here) {
                return Err("a table that holds itself, which cannot be copied".into());
            }
            if path.len() >= COPY_DEPTH {
                return Err(format!("tables nested more than {COPY_DEPTH} deep"));
            }
            path.push(here);
            let out = copy_table(table, path, size);
            path.pop();
            out?
        }
        Value::Function(_) => return Err("a function, which cannot be passed".into()),
        Value::UserData(data) if data.is::<ReadValue>() => {
            return Err("a live value, which only an export passes".into());
        }
        other => return Err(format!("a {}, which cannot be passed", other.type_name())),
    })
}

/// A table of only string keys is an object; one of only keys 1..n, a
/// list. Anything else is refused.
fn copy_table(
    table: &Table,
    path: &mut Vec<usize>,
    size: &mut Size,
) -> Result<serde_json::Value, String> {
    let mut named = serde_json::Map::new();
    let mut listed: Vec<(usize, serde_json::Value)> = Vec::new();
    for pair in table.pairs::<Value, Value>() {
        let (key, value) = pair.map_err(|err| err.to_string())?;
        let index = match key {
            Value::Integer(n) => usize::try_from(n).ok(),
            Value::Number(n) if n.fract() == 0.0 && n >= 1.0 && n <= u32::MAX as f64 => {
                Some(n as usize)
            }
            Value::String(text) => {
                let Ok(text) = text.to_str() else {
                    return Err("a key that is not UTF-8".into());
                };
                size.text(&text)?;
                named.insert(text.to_string(), copy(&value, path, size)?);
                continue;
            }
            _ => None,
        };
        match index {
            Some(index) if index >= 1 => listed.push((index, copy(&value, path, size)?)),
            _ => return Err(format!("a {} key, which cannot be copied", key.type_name())),
        }
    }
    if listed.is_empty() {
        return Ok(serde_json::Value::Object(named));
    }
    if !named.is_empty() {
        return Err("a table with both list items and named keys".into());
    }
    listed.sort_by_key(|(index, _)| *index);
    if listed
        .iter()
        .enumerate()
        .any(|(at, (index, _))| *index != at + 1)
    {
        return Err("a list with holes".into());
    }
    Ok(serde_json::Value::Array(
        listed.into_iter().map(|(_, value)| value).collect(),
    ))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::time::Duration;

    use super::*;
    use crate::rt::{Budgets, Pool, VmConfig};

    const WAIT: Duration = Duration::from_secs(20);

    /// A plugin with `Plugins` set up, and its source run at load.
    fn plugin(
        pool: &Pool,
        exports: &Arc<Exports>,
        name: &str,
        version: Option<&str>,
        deps: &[(&str, &str)],
        source: &str,
    ) -> VmHandle {
        let vm = pool
            .spawn(name, VmConfig::new(Budgets::scaled(500)))
            .unwrap();
        let (exports, me) = (Arc::clone(exports), vm.clone());
        let version = version.map(|v| Version::parse(v).unwrap());
        let deps = (deps.iter())
            .map(|(name, req)| (name.to_string(), VersionReq::parse(req).unwrap()))
            .collect();
        let source = source.to_string();
        vm.run(Entry::Load, move |lua| {
            let plugins = exports.link(lua, me, version, deps)?;
            lua.globals().set("Plugins", plugins)?;
            lua.load(source).exec()
        })
        .recv_timeout(WAIT)
        .unwrap()
        .unwrap();
        vm
    }

    fn watchers(exports: &Exports) -> Vec<VmHandle> {
        let registry = exports.lock();
        let watchers = &registry.mirrors["p"]["Count"].watchers;
        watchers.iter().map(|(vm, _)| vm.clone()).collect()
    }

    fn only(watchers: &[VmHandle], vm: &VmHandle) -> bool {
        watchers.len() == 1 && watchers[0].same(vm)
    }

    #[test]
    fn a_reloaded_or_removed_consumer_stops_watching() {
        let (pool, exports) = (Pool::new(1), Exports::new());
        let source = r#"Plugins:Export({ Count = h7.Root:Value(1) })"#;
        plugin(&pool, &exports, "p", Some("1.0.0"), &[], source);
        let get = r#"m = Plugins:Get("p")"#;
        let old = plugin(&pool, &exports, "c", None, &[("p", "^1")], get);
        assert!(only(&watchers(&exports), &old));
        pool.remove(&old);
        let new = plugin(&pool, &exports, "c", None, &[("p", "^1")], get);
        assert!(only(&watchers(&exports), &new));
        exports.remove(&new);
        assert!(watchers(&exports).is_empty());
    }

    #[test]
    fn cancel_forgets_the_call() {
        let (pool, exports) = (Pool::new(1), Exports::new());
        let source = r#"
            Plugins:Export({ Slow = function() h7.Root:Value(0).Changed:Wait() end })
        "#;
        plugin(&pool, &exports, "p", Some("1.0.0"), &[], source);
        let get = r#"p = Plugins:Get("p")"#;
        let c = plugin(&pool, &exports, "c", None, &[("p", "^1")], get);
        let calls = c
            .run(Entry::Event, |lua| {
                lua.load("p.Slow():Cancel()").exec()?;
                Ok(link(lua)?.calls.borrow().len())
            })
            .recv_timeout(WAIT)
            .unwrap()
            .unwrap();
        assert_eq!(calls, 0);
    }
}
