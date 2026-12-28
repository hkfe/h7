//! Reactive values (design spec 4.3), Fusion 0.3 style: a [`Scope`] makes
//! `Value`, `Computed`, `ForValues`, `ForPairs` and `Observer`, and owns
//! them and its cleanups. `use(value)` inside a Computed (or a
//! ForValues/ForPairs callback) reads a value and records it as a
//! dependency.
//!
//! Each VM has one graph in its app data. Setting a value only marks what
//! depends on it: a direct dependent is dirty, the ones further down are
//! to be checked. [`flush`], which [`Vm::run`](super::Vm::run) calls when
//! an entry returns, brings every marked node up to date, so a Computed
//! re-runs once per entry however many of its inputs changed, then fires
//! `Changed` for what really changed. Reading a marked node with `:Get()`
//! or `use` brings it up to date first, so a read is never stale. A node
//! whose new value equals its old one (`==`, or deep-equal for plain
//! tables) does not count as changed, and what depends on it does not
//! re-run.
//!
//! A run gets a fresh inner scope. The old one is cleaned once the run
//! has succeeded, so both are live while the run is in progress; if it
//! fails, the node keeps its last value and its old inner scope, depends
//! on what the failed run read as well as on its old dependencies, and the
//! error goes to whoever asked (the reader, or the entry whose flush ran
//! it). A node that `use`s it gets that last value and runs on, so it
//! comes out the same whether the failing node or the reader ran first;
//! the error still goes to whoever asked. Cleanups run only once the outermost update has ended, when every
//! node it ran has its new value, so a cleanup may set values wherever the
//! cleaning started, and what it marks is brought up to date before the
//! read or the flush returns. When the entry
//! runs past its deadline, a node whose run failed stays marked for the
//! next entry instead of keeping its last value.
//!
//! ForValues and ForPairs keep one item node per input item, matched by
//! the item's `Key` field, by value or reference (ForValues), or by key
//! (ForPairs). Only new or changed items, and items whose own
//! dependencies changed, re-run.
//!
//! A value H7 owns is a [`CoreValue`], shared by every VM: each VM gets a
//! read-only proxy of it ([`proxy`]), brought up to date when an entry of
//! that VM starts and when it ends. H7 pushes a change by running an entry
//! on the VM.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex, PoisonError, Weak as ArcWeak};

use mlua::{
    AnyUserData, Function, Lua, LuaSerdeExt, MultiValue, UserData, UserDataFields, UserDataMethods,
    Value,
};

use super::budget::Gate;
use super::signal::{Connection, Signal};
use super::vm::Vm;
use crate::error::bad_argument;

/// How many times one [`flush`] goes round when cleanups keep setting
/// values.
const MAX_ROUNDS: usize = 100;

/// How deep two plain tables are compared; deeper ones count as changed.
const EQUAL_DEPTH: usize = 32;

/// How many entries one comparison visits; past that the tables count
/// as changed. The walk runs in Rust, where the budget cannot stop it.
const EQUAL_ENTRIES: usize = 4096;

/// How many updates may nest. A chain of Computeds being checked
/// recurses in Rust with no Lua frame between levels, so Luau's own
/// C-call limit does not stop it, and a native stack overflow would
/// abort the process. Each level of a chain that runs again also goes
/// through Lua and `use`, so this stays low enough for a debug build on
/// a 2 MiB stack.
const MAX_DEPTH: usize = 64;

/// What one node or scope costs the host, roughly: the entry, its map
/// slot and a few links. Nodes and scopes count against the VM heap.
const HOST_BYTES: usize = 256;

/// Runs a cleanup that is a Connection or a Handle.
const CLEANUP: &str = r#"
return function(what)
    local disconnect = what.Disconnect
    if disconnect then
        disconnect(what)
    else
        what:Remove()
    end
end
"#;

type NodeId = u64;
type ScopeId = u64;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum State {
    Clean,
    /// Something further up changed: check the dependencies first.
    Check,
    /// A dependency changed: run again.
    Dirty,
}

/// What a ForValues or ForPairs reads.
enum Input {
    Const(Value),
    Live(NodeId),
}

/// One item of a ForValues or ForPairs: how it is matched, and its node.
#[derive(Clone)]
struct Slot {
    ident: Ident,
    node: NodeId,
}

enum Kind {
    Value,
    /// A proxy of a core value, and the version it shows. Weak, so the
    /// proxy goes once H7 drops the core value.
    Proxy(CoreRef, u64),
    Computed {
        f: Function,
        scope: Option<ScopeId>,
    },
    For {
        input: Input,
        f: Function,
        pairs: bool,
        items: Vec<Slot>,
    },
    Item {
        owner: NodeId,
        /// The input key (ForPairs).
        key: Value,
        /// The input item (ForValues) or value (ForPairs).
        input: Value,
        scope: Option<ScopeId>,
        /// The output key (ForPairs).
        out_key: Value,
    },
}

struct Node {
    kind: Kind,
    value: Value,
    state: State,
    deps: Vec<NodeId>,
    dependents: BTreeSet<NodeId>,
    /// The epoch of the last change of `value`.
    changed_at: u64,
    /// The epoch of the last run, or check.
    ran_at: u64,
    /// The change `Changed` last fired for.
    fired_at: u64,
    /// The value `Changed` last fired with (at first, the first value):
    /// a value set back to it in one entry does not fire.
    fired: Value,
    running: bool,
    changed: Option<Signal>,
}

/// What a scope owns, cleaned newest first.
enum Owned {
    Node(NodeId),
    Scope(ScopeId),
    Cleanup(Value),
    Observer(Rc<ObserverState>),
}

struct ScopeState {
    owned: Vec<Owned>,
    parent: Option<ScopeId>,
}

#[derive(Default)]
struct Inner {
    nodes: HashMap<NodeId, Node>,
    scopes: HashMap<ScopeId, ScopeState>,
    next: u64,
    epoch: u64,
    /// The nodes to bring up to date, and to fire `Changed` for, at the
    /// next flush.
    pending: BTreeSet<NodeId>,
    /// The dependencies `use` recorded, one list per run in progress.
    frames: Vec<Vec<NodeId>>,
    /// How many [`update`]s are in progress: a cleanup runs only at 0.
    depth: usize,
    /// What a run replaced or dropped, cleaned once no update is in
    /// progress, so a cleanup sees the same rules wherever it runs.
    doomed: VecDeque<Owned>,
    /// The first error a dependency's run raised while a reader used its
    /// last value; the outermost update returns it.
    fault: Option<mlua::Error>,
    /// Such an error from a node's first run, which made the node anyway
    /// ([`Scope::make`]): the entry's flush returns it; the next
    /// [`begin`] drops it if the flush did not run.
    late: Option<mlua::Error>,
    /// Each core value's proxy, by the core value's address. The weak
    /// reference in the node keeps that address from being reused while
    /// the entry is here.
    proxies: HashMap<usize, (NodeId, AnyUserData)>,
    root: ScopeId,
    /// The VM heap limit, which nodes and scopes count against.
    heap: usize,
    closed: bool,
    /// Runs of Computeds, `ForValues`, `ForPairs` and their items, for
    /// the profile.
    recomputes: u64,
}

/// One VM's reactive graph.
pub(crate) struct Graph {
    inner: RefCell<Inner>,
    use_fn: Function,
    cleanup_fn: Function,
}

/// How many nodes and scopes a VM holds, for leak checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stats {
    pub nodes: usize,
    pub scopes: usize,
    pub proxies: usize,
}

/// Puts the graph, with its root scope, in `lua`'s app data; its nodes
/// and scopes count against `heap`. [`super::Vm::new`] calls it.
pub fn install(lua: &Lua, heap: usize) -> mlua::Result<()> {
    let use_fn = lua.create_function(|lua, value: Value| {
        let Some((graph, id)) = live(lua, &value)? else {
            return Ok(value);
        };
        if graph.inner.borrow().frames.is_empty() {
            return read(lua, &graph, id, true);
        }
        update_dep(lua, &graph, id)?;
        value_of(&graph, id, true)
    })?;
    let cleanup_fn: Function = lua.load(CLEANUP).set_name("=h7").eval()?;
    let root = ScopeState {
        owned: Vec::new(),
        parent: None,
    };
    let inner = Inner {
        next: 1,
        root: 1,
        scopes: HashMap::from([(1, root)]),
        heap,
        ..Inner::default()
    };
    lua.set_app_data(Rc::new(Graph {
        inner: RefCell::new(inner),
        use_fn,
        cleanup_fn,
    }));
    Ok(())
}

fn graph(lua: &Lua) -> mlua::Result<Rc<Graph>> {
    lua.app_data_ref::<Rc<Graph>>()
        .map(|g| Rc::clone(&g))
        .ok_or_else(|| mlua::Error::runtime("reactive values are not set up in this VM"))
}

/// The plugin-lifetime scope, `h7.Root`.
pub fn root(lua: &Lua) -> mlua::Result<Scope> {
    let graph = graph(lua)?;
    let id = graph.inner.borrow().root;
    Ok(Scope {
        id,
        graph: Rc::downgrade(&graph),
    })
}

/// How many nodes and scopes the VM holds now.
pub fn stats(lua: &Lua) -> Stats {
    graph(lua).map_or(
        Stats {
            nodes: 0,
            scopes: 0,
            proxies: 0,
        },
        |g| {
            let inner = g.inner.borrow();
            Stats {
                nodes: inner.nodes.len(),
                scopes: inner.scopes.len(),
                proxies: inner.proxies.len(),
            }
        },
    )
}

/// How many times the VM's Computeds, `ForValues`, `ForPairs` and their
/// items ran, first runs included. 0 without a graph.
pub fn recomputes(lua: &Lua) -> u64 {
    graph(lua).map_or(0, |g| g.inner.borrow().recomputes)
}

/// The graph's epoch, which moves on whenever a value in it changes:
/// equal epochs mean nothing changed in between. 0 without a graph.
pub fn epoch(lua: &Lua) -> u64 {
    graph(lua).map_or(0, |g| g.inner.borrow().epoch)
}

/// Whether anything still reads a node `scope` owns: a node that depends
/// on it, or a handler on its `Changed`. False for a scope that is gone.
/// A host that made the scope can destroy it once the plugin dropped the
/// value and this says false.
pub fn scope_in_use(lua: &Lua, scope: &AnyUserData) -> mlua::Result<bool> {
    let scope = scope.borrow::<Scope>()?;
    let graph = own_graph(lua, &scope.graph, "scope")?;
    let inner = graph.inner.borrow();
    let Some(state) = inner.scopes.get(&scope.id) else {
        return Ok(false);
    };
    Ok(state.owned.iter().any(|owned| {
        let Owned::Node(id) = owned else {
            return false;
        };
        inner.nodes.get(id).is_some_and(|node| {
            !node.dependents.is_empty()
                || (node.changed.as_ref()).is_some_and(|s| s.connections() > 0)
        })
    }))
}

/// Whether an overrun entry left something to clean.
pub fn leftover(lua: &Lua) -> bool {
    graph(lua).is_ok_and(|g| {
        let inner = g.inner.borrow();
        !inner.closed && !inner.doomed.is_empty()
    })
}

/// Cleans what an overrun entry left to clean (see [`clean_doomed`]).
/// The first error a cleanup raised, after all have run.
/// [`super::Vm::run`] runs it as an entry of its own.
pub fn clean(lua: &Lua) -> mlua::Result<()> {
    let Ok(graph) = graph(lua) else {
        return Ok(());
    };
    if graph.inner.borrow().closed {
        return Ok(());
    }
    clean_doomed(lua, &graph)
}

/// Starts a batch: brings the core proxies up to date, so an entry that
/// delivers a core change reads the new value. [`super::Vm::run`] calls it
/// before the entry runs. A late error an earlier entry left unflushed (it
/// overran) is dropped: it is not this entry's.
pub fn begin(lua: &Lua) -> mlua::Result<()> {
    let Ok(graph) = graph(lua) else {
        return Ok(());
    };
    let late = graph.inner.borrow_mut().late.take();
    if let Some(err) = late {
        Vm::note(lua, &err);
    }
    if graph.inner.borrow().closed {
        return Ok(());
    }
    sync(lua, &graph)
}

/// Ends a batch: brings the core proxies and every marked node up to
/// date, then fires `Changed` for what changed. The first error a run
/// raised, after all have run; once the entry is past its deadline it
/// stops at the first error, and what it did not bring up to date stays
/// for the next entry.
pub fn flush(lua: &Lua) -> mlua::Result<()> {
    let Ok(graph) = graph(lua) else {
        return Ok(());
    };
    if graph.inner.borrow().closed {
        return Ok(());
    }
    sync(lua, &graph)?;
    let mut first = graph.inner.borrow_mut().late.take();
    for _ in 0..MAX_ROUNDS {
        let ids: Vec<NodeId> = std::mem::take(&mut graph.inner.borrow_mut().pending)
            .into_iter()
            .collect();
        if ids.is_empty() {
            return first.map_or(Ok(()), Err);
        }
        for &id in &ids {
            if exists(&graph, id)
                && let Err(err) = update(lua, &graph, id)
            {
                keep(lua, &mut first, err);
                // Past the deadline every run fails, and the failing
                // nodes stay pending for the next entry: stop now.
                if Gate::tripped_on(lua) {
                    let inner = &mut *graph.inner.borrow_mut();
                    let live = ids.iter().filter(|id| inner.nodes.contains_key(id));
                    inner.pending.extend(live);
                    return first.map_or(Ok(()), Err);
                }
            }
        }
        for &id in &ids {
            let fire = {
                let mut inner = graph.inner.borrow_mut();
                inner.nodes.get_mut(&id).and_then(|node| {
                    if node.changed_at <= node.fired_at {
                        return None;
                    }
                    node.fired_at = node.changed_at;
                    // Set and set back in one entry: nothing changed.
                    if same(&node.fired, &node.value).unwrap_or(false) {
                        return None;
                    }
                    node.fired = node.value.clone();
                    (node.changed.clone()).map(|signal| (signal, node.value.clone()))
                })
            };
            if let Some((signal, value)) = fire {
                signal.fire(lua, value)?;
            }
        }
    }
    Err(mlua::Error::runtime(format!(
        "values still changing after {MAX_ROUNDS} rounds of cleanups"
    )))
}

/// Unload: drops every node and scope without running the plugin's
/// cleanups (the plugin is going), closes every `Changed` and Observer,
/// and from then on nothing can be made.
pub fn unload(lua: &Lua) {
    let Ok(graph) = graph(lua) else {
        return;
    };
    let (nodes, scopes, proxies, doomed) = {
        let mut inner = graph.inner.borrow_mut();
        inner.closed = true;
        inner.pending.clear();
        inner.frames.clear();
        inner.depth = 0;
        inner.fault = None;
        inner.late = None;
        (
            std::mem::take(&mut inner.nodes),
            std::mem::take(&mut inner.scopes),
            std::mem::take(&mut inner.proxies),
            std::mem::take(&mut inner.doomed),
        )
    };
    for node in nodes.values() {
        if let Some(signal) = &node.changed {
            signal.close();
        }
    }
    let owned = scopes.values().flat_map(|scope| &scope.owned);
    for owned in owned.chain(&doomed) {
        if let Owned::Observer(observer) = owned {
            observer.close();
        }
    }
    drop((nodes, scopes, proxies, doomed));
}

// ---- core values --------------------------------------------------------

/// A value H7 owns, shared by every VM that reads it: thread-safe, cheap
/// to clone. Each VM reads it through a read-only proxy ([`proxy`]).
#[derive(Clone)]
pub struct CoreValue(Arc<Mutex<(u64, serde_json::Value)>>);

impl CoreValue {
    pub fn new(value: serde_json::Value) -> CoreValue {
        CoreValue(Arc::new(Mutex::new((0, value))))
    }

    /// The current value.
    pub fn get(&self) -> serde_json::Value {
        self.snapshot().1
    }

    /// Sets the value; false, and nothing changes, if it is equal. The
    /// proxies see it when an entry of their VM starts or ends.
    pub fn set(&self, value: serde_json::Value) -> bool {
        let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if state.1 == value {
            return false;
        }
        state.0 += 1;
        state.1 = value;
        true
    }

    fn snapshot(&self) -> (u64, serde_json::Value) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn version(&self) -> u64 {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).0
    }

    fn key(&self) -> usize {
        Arc::as_ptr(&self.0) as usize
    }
}

/// A proxy's weak reference to its core value.
struct CoreRef(ArcWeak<Mutex<(u64, serde_json::Value)>>);

impl CoreRef {
    fn get(&self) -> Option<CoreValue> {
        self.0.upgrade().map(CoreValue)
    }

    fn key(&self) -> usize {
        self.0.as_ptr() as usize
    }
}

/// The VM's read-only proxy of `core`: the same object every time.
pub fn proxy(lua: &Lua, core: &CoreValue) -> mlua::Result<AnyUserData> {
    let graph = graph(lua)?;
    if graph.inner.borrow().closed {
        return Err(destroyed());
    }
    if let Some((_, proxy)) = graph.inner.borrow().proxies.get(&core.key()) {
        return Ok(proxy.clone());
    }
    let (version, json) = core.snapshot();
    let value = from_json(lua, &json)?;
    let id = new_node(
        lua,
        &graph,
        Kind::Proxy(CoreRef(Arc::downgrade(&core.0)), version),
        value,
        State::Clean,
    )?;
    let proxy = lua.create_userdata(ReadValue {
        id,
        graph: Rc::downgrade(&graph),
    })?;
    (graph.inner.borrow_mut().proxies).insert(core.key(), (id, proxy.clone()));
    Ok(proxy)
}

pub(crate) fn from_json(lua: &Lua, json: &serde_json::Value) -> mlua::Result<Value> {
    let mut options = mlua::serde::SerializeOptions::new().set_array_metatable(false);
    options.serialize_none_to_null = false;
    options.serialize_unit_to_null = false;
    lua.to_value_with(json, options)
}

/// Brings every proxy whose core value moved on up to date, and drops
/// the proxies of core values H7 dropped.
fn sync(lua: &Lua, graph: &Rc<Graph>) -> mlua::Result<()> {
    let mut gone = Vec::new();
    let mut moved = Vec::new();
    {
        let inner = graph.inner.borrow();
        for (id, _) in inner.proxies.values() {
            let Some(Kind::Proxy(core, seen)) = inner.nodes.get(id).map(|n| &n.kind) else {
                continue;
            };
            match core.get() {
                None => gone.push(*id),
                Some(core) if core.version() != *seen => moved.push((*id, core)),
                Some(_) => {}
            }
        }
    }
    for id in gone {
        destroy_node(lua, graph, id)?;
    }
    for (id, core) in moved {
        let (version, json) = core.snapshot();
        let value = from_json(lua, &json)?;
        if let Some(node) = graph.inner.borrow_mut().nodes.get_mut(&id) {
            node.kind = Kind::Proxy(CoreRef(Arc::downgrade(&core.0)), version);
        }
        set(graph, id, value)?;
    }
    Ok(())
}

// ---- the graph ----------------------------------------------------------

/// A run read its own node, maybe through others. It fails every run on
/// the way, unlike other errors a reader gets past.
#[derive(Debug)]
struct Cycle;

impl std::fmt::Display for Cycle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a Computed depends on itself")
    }
}

impl std::error::Error for Cycle {}

/// Updates nested more than [`MAX_DEPTH`] deep. Like [`Cycle`], it fails
/// every run on the way.
#[derive(Debug)]
struct TooDeep;

impl std::fmt::Display for TooDeep {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "values depend on each other more than {MAX_DEPTH} deep")
    }
}

impl std::error::Error for TooDeep {}

/// Whether `err` fails every run on the way, not just the one that
/// raised it.
fn fails_through(err: &mlua::Error) -> bool {
    err.downcast_ref::<Cycle>().is_some() || err.downcast_ref::<TooDeep>().is_some()
}

/// Counts one more node or scope against the VM heap: an out-of-memory
/// if it does not fit, which kills the VM.
fn charge(lua: &Lua, inner: &Inner) -> mlua::Result<()> {
    let host = (inner.nodes.len() + inner.scopes.len() + 1) * HOST_BYTES;
    if lua.used_memory().saturating_add(host) > inner.heap {
        return Err(mlua::Error::MemoryError(
            "not enough memory for another reactive value".into(),
        ));
    }
    Ok(())
}

fn destroyed() -> mlua::Error {
    mlua::Error::runtime("this value was destroyed with its scope")
}

fn exists(graph: &Graph, id: NodeId) -> bool {
    graph.inner.borrow().nodes.contains_key(&id)
}

fn new_node(
    lua: &Lua,
    graph: &Graph,
    kind: Kind,
    value: Value,
    state: State,
) -> mlua::Result<NodeId> {
    let mut inner = graph.inner.borrow_mut();
    charge(lua, &inner)?;
    inner.next += 1;
    let id = inner.next;
    let epoch = inner.epoch;
    inner.nodes.insert(
        id,
        Node {
            kind,
            fired: value.clone(),
            value,
            state,
            deps: Vec::new(),
            dependents: BTreeSet::new(),
            changed_at: epoch,
            ran_at: epoch,
            fired_at: epoch,
            running: false,
            changed: None,
        },
    );
    Ok(id)
}

fn new_scope(lua: &Lua, graph: &Graph, parent: Option<ScopeId>) -> mlua::Result<ScopeId> {
    let mut inner = graph.inner.borrow_mut();
    charge(lua, &inner)?;
    inner.next += 1;
    let id = inner.next;
    inner.scopes.insert(
        id,
        ScopeState {
            owned: Vec::new(),
            parent,
        },
    );
    if let Some(parent) = parent.and_then(|p| inner.scopes.get_mut(&p)) {
        parent.owned.push(Owned::Scope(id));
    }
    Ok(id)
}

fn own(graph: &Graph, scope: ScopeId, what: Owned) -> mlua::Result<()> {
    let mut inner = graph.inner.borrow_mut();
    let scope = inner.scopes.get_mut(&scope).ok_or_else(scope_gone)?;
    scope.owned.push(what);
    Ok(())
}

fn scope_gone() -> mlua::Error {
    mlua::Error::runtime("this scope was destroyed")
}

/// The node's value, brought up to date; `track` records it as a
/// dependency of the run in progress.
fn read(lua: &Lua, graph: &Rc<Graph>, id: NodeId, track: bool) -> mlua::Result<Value> {
    update(lua, graph, id)?;
    value_of(graph, id, track)
}

/// The node's value as it is; `track` records it as a dependency of the
/// run in progress.
fn value_of(graph: &Graph, id: NodeId, track: bool) -> mlua::Result<Value> {
    let inner = &mut *graph.inner.borrow_mut();
    let node = inner.nodes.get(&id).ok_or_else(destroyed)?;
    if track
        && let Some(frame) = inner.frames.last_mut()
        && !frame.contains(&id)
    {
        frame.push(id);
    }
    Ok(node.value.clone())
}

/// Brings a dependency up to date for a run in progress. If the
/// dependency's own run fails it keeps its last value, which the reader
/// then uses, and the error goes to whoever asked for the outermost
/// update. So the reader comes out the same whichever of the two ran
/// first. An overrun, a cycle or nesting too deep still fails the reader.
fn update_dep(lua: &Lua, graph: &Rc<Graph>, id: NodeId) -> mlua::Result<()> {
    match update(lua, graph, id) {
        Err(err) if !Gate::tripped_on(lua) && exists(graph, id) && !fails_through(&err) => {
            keep(lua, &mut graph.inner.borrow_mut().fault, err);
            Ok(())
        }
        out => out,
    }
}

/// Keeps `err` in `first` unless an error is there already. Either way an
/// out-of-memory marks the VM for death ([`Vm::checked`]), so one that
/// is dropped here still kills it.
fn keep(lua: &Lua, first: &mut Option<mlua::Error>, err: mlua::Error) {
    Vm::note(lua, &err);
    first.get_or_insert(err);
}

/// Sets a Value or a proxy: marks what depends on it if it changed.
fn set(graph: &Graph, id: NodeId, value: Value) -> mlua::Result<()> {
    let inner = &mut *graph.inner.borrow_mut();
    if !inner.frames.is_empty() {
        return Err(mlua::Error::runtime("a Computed must not set values"));
    }
    let node = inner.nodes.get_mut(&id).ok_or_else(destroyed)?;
    if same(&node.value, &value)? {
        return Ok(());
    }
    inner.epoch += 1;
    node.value = value;
    node.changed_at = inner.epoch;
    inner.pending.insert(id);
    let mut stack: Vec<(NodeId, State)> = (node.dependents.iter())
        .map(|&d| (d, State::Dirty))
        .collect();
    while let Some((id, want)) = stack.pop() {
        let Some(node) = inner.nodes.get_mut(&id) else {
            continue;
        };
        let was = node.state;
        if want == State::Dirty {
            node.state = State::Dirty;
        } else if was == State::Clean {
            node.state = State::Check;
        }
        inner.pending.insert(id);
        if was == State::Clean {
            stack.extend(node.dependents.iter().map(|&d| (d, State::Check)));
        }
    }
    Ok(())
}

/// Brings a node up to date (see [`refresh`]). The outermost update
/// then cleans what the runs left to clean, and if a cleanup marked the
/// node again, brings it up to date again. It also returns the error of
/// a dependency a reader got past (see [`update_dep`]).
fn update(lua: &Lua, graph: &Rc<Graph>, id: NodeId) -> mlua::Result<()> {
    match update_apart(lua, graph, id) {
        (Ok(()), Some(fault)) => Err(fault),
        (out, _) => out,
    }
}

/// [`update`], with the node's own result apart from the error of a
/// dependency a reader got past.
fn update_apart(
    lua: &Lua,
    graph: &Rc<Graph>,
    id: NodeId,
) -> (mlua::Result<()>, Option<mlua::Error>) {
    let mut out = step(lua, graph, id);
    if graph.inner.borrow().depth > 0 {
        return (out, None);
    }
    for _ in 0..MAX_ROUNDS {
        if let Err(err) = clean_doomed(lua, graph) {
            Vm::note(lua, &err);
            out = out.and(Err(err));
        }
        let marked = (graph.inner.borrow().nodes.get(&id)).is_some_and(|n| n.state != State::Clean);
        if out.is_err() || !marked {
            let fault = graph.inner.borrow_mut().fault.take();
            return (out, fault);
        }
        out = step(lua, graph, id);
    }
    graph.inner.borrow_mut().fault = None;
    let err = mlua::Error::runtime(format!(
        "values still changing after {MAX_ROUNDS} rounds of cleanups"
    ));
    (Err(err), None)
}

/// One [`refresh`], counted in the depth.
///
/// If the entry ran past its deadline, every run fails until it ends: the
/// node then stays marked, and pending, for the next entry. A node cut
/// off by the depth also stays marked and pending: the flush brings it
/// up to date from less deep, one level at a time.
fn step(lua: &Lua, graph: &Rc<Graph>, id: NodeId) -> mlua::Result<()> {
    {
        let mut inner = graph.inner.borrow_mut();
        if inner.depth >= MAX_DEPTH {
            return Err(mlua::Error::external(TooDeep));
        }
        inner.depth += 1;
    }
    let out = refresh(lua, graph, id);
    let inner = &mut *graph.inner.borrow_mut();
    inner.depth -= 1;
    let again = out
        .as_ref()
        .is_err_and(|err| Gate::tripped_on(lua) || err.downcast_ref::<TooDeep>().is_some());
    if again && inner.nodes.contains_key(&id) {
        inner.pending.insert(id);
    }
    out
}

/// Cleans what [`retire`] put aside, in the order the runs dropped it.
/// The first error a cleanup raised, after all have run. Past the
/// entry's deadline every cleanup would fail, and a node or scope is
/// cleaned only once: what is left stays for the next entry ([`clean`]).
fn clean_doomed(lua: &Lua, graph: &Rc<Graph>) -> mlua::Result<()> {
    let mut first = None;
    loop {
        if Gate::tripped_on(lua) {
            return first.map_or(Ok(()), Err);
        }
        let Some(owned) = graph.inner.borrow_mut().doomed.pop_front() else {
            return first.map_or(Ok(()), Err);
        };
        if let Err(err) = destroy(lua, graph, owned) {
            keep(lua, &mut first, err);
        }
    }
}

/// Cleans a node or scope a run dropped: now if no update is in
/// progress, otherwise once the outermost one ends (or, past the
/// entry's deadline, at the start of the next entry).
fn retire(lua: &Lua, graph: &Rc<Graph>, what: Owned) -> mlua::Result<()> {
    {
        let inner = &mut *graph.inner.borrow_mut();
        if inner.depth > 0 || Gate::tripped_on(lua) {
            if let Owned::Node(node) = what {
                inner.pending.remove(&node);
            }
            inner.doomed.push_back(what);
            return Ok(());
        }
    }
    destroy(lua, graph, what)
}

/// Brings a node up to date: checks its dependencies, and runs it again
/// if one of them changed since its last run.
fn refresh(lua: &Lua, graph: &Rc<Graph>, id: NodeId) -> mlua::Result<()> {
    let (state, deps, ran_at) = {
        let inner = graph.inner.borrow();
        let node = inner.nodes.get(&id).ok_or_else(destroyed)?;
        if node.running {
            return Err(mlua::Error::external(Cycle));
        }
        (node.state, node.deps.clone(), node.ran_at)
    };
    match state {
        State::Clean => return Ok(()),
        State::Dirty => {}
        State::Check => {
            let mut dirty = false;
            for dep in deps {
                if !exists(graph, dep) {
                    continue;
                }
                update_dep(lua, graph, dep)?;
                let inner = graph.inner.borrow();
                if inner.nodes.get(&dep).is_some_and(|d| d.changed_at > ran_at) {
                    dirty = true;
                    break;
                }
            }
            if !dirty {
                if let Some(node) = graph.inner.borrow_mut().nodes.get_mut(&id) {
                    node.state = State::Clean;
                }
                return Ok(());
            }
        }
    }
    let out = run(lua, graph, id);
    if let Err(err) = &out
        && !Gate::tripped_on(lua)
    {
        // Keep the last value until a dependency changes again. A run
        // cut off by the depth never got its inputs: it stays marked
        // (see [`step`]).
        let inner = &mut *graph.inner.borrow_mut();
        if err.downcast_ref::<TooDeep>().is_none()
            && let Some(node) = inner.nodes.get_mut(&id)
        {
            node.state = State::Clean;
            node.ran_at = inner.epoch;
        }
    }
    out
}

fn run(lua: &Lua, graph: &Rc<Graph>, id: NodeId) -> mlua::Result<()> {
    enum What {
        Computed(Function),
        For,
        Item(NodeId),
        Plain,
    }
    let what = match &graph
        .inner
        .borrow()
        .nodes
        .get(&id)
        .ok_or_else(destroyed)?
        .kind
    {
        Kind::Computed { f, .. } => What::Computed(f.clone()),
        Kind::For { .. } => What::For,
        Kind::Item { owner, .. } => What::Item(*owner),
        Kind::Value | Kind::Proxy(..) => What::Plain,
    };
    if !matches!(what, What::Plain) {
        graph.inner.borrow_mut().recomputes += 1;
    }
    match what {
        What::Computed(f) => {
            let use_fn = graph.use_fn.clone();
            let (out, deps, scope) = run_tracked(lua, graph, id, |scope| {
                f.call::<MultiValue>((use_fn, scope))
            })?;
            let value = out.into_iter().next().unwrap_or(Value::Nil);
            finish(lua, graph, id, deps, Some(scope), value, None)
        }
        What::Item(owner) => run_item(lua, graph, id, owner),
        What::For => run_for(lua, graph, id),
        What::Plain => {
            let inner = &mut *graph.inner.borrow_mut();
            if let Some(node) = inner.nodes.get_mut(&id) {
                node.state = State::Clean;
                node.ran_at = inner.epoch;
            }
            Ok(())
        }
    }
}

/// Runs `call` with a fresh inner scope while `use` records into a new
/// frame. On error the fresh scope is cleaned and the node depends on
/// what the run read as well as on its old dependencies.
fn run_tracked(
    lua: &Lua,
    graph: &Rc<Graph>,
    id: NodeId,
    call: impl FnOnce(Scope) -> mlua::Result<MultiValue>,
) -> mlua::Result<(MultiValue, Vec<NodeId>, ScopeId)> {
    let scope = new_scope(lua, graph, None)?;
    {
        let mut inner = graph.inner.borrow_mut();
        if let Some(node) = inner.nodes.get_mut(&id) {
            node.running = true;
        }
        inner.frames.push(Vec::new());
    }
    let out = call(Scope {
        id: scope,
        graph: Rc::downgrade(graph),
    });
    let deps = {
        let mut inner = graph.inner.borrow_mut();
        if let Some(node) = inner.nodes.get_mut(&id) {
            node.running = false;
        }
        inner.frames.pop().unwrap_or_default()
    };
    match out {
        Ok(out) => Ok((out, deps, scope)),
        Err(err) => {
            link_more(&mut graph.inner.borrow_mut(), id, deps);
            // The run's error is the one that matters.
            if let Err(err) = retire(lua, graph, Owned::Scope(scope)) {
                Vm::note(lua, &err);
            }
            Err(err)
        }
    }
}

/// After a failed run: adds what it read to `id`'s dependencies, keeping
/// the old ones, so a change to either runs it again.
fn link_more(inner: &mut Inner, id: NodeId, deps: Vec<NodeId>) {
    let Some(node) = inner.nodes.get(&id) else {
        return;
    };
    let mut all = node.deps.clone();
    for dep in deps {
        if !all.contains(&dep) {
            all.push(dep);
        }
    }
    relink(inner, id, all);
}

/// After a run that succeeded: swaps in the new inner scope and
/// dependencies, keeps the value (and, for a ForPairs item, its key), and
/// cleans the old scope.
fn finish(
    lua: &Lua,
    graph: &Rc<Graph>,
    id: NodeId,
    deps: Vec<NodeId>,
    scope: Option<ScopeId>,
    value: Value,
    out_key: Option<Value>,
) -> mlua::Result<()> {
    let old = {
        let inner = &mut *graph.inner.borrow_mut();
        match inner.nodes.get_mut(&id) {
            // Destroyed during its own run.
            None => scope,
            Some(_) => commit(inner, id, deps, scope, value, out_key)?,
        }
    };
    match old {
        Some(old) => retire(lua, graph, Owned::Scope(old)),
        None => Ok(()),
    }
}

/// Keeps a run's result; the inner scope it replaced.
fn commit(
    inner: &mut Inner,
    id: NodeId,
    deps: Vec<NodeId>,
    scope: Option<ScopeId>,
    value: Value,
    out_key: Option<Value>,
) -> mlua::Result<Option<ScopeId>> {
    let old = {
        let Some(node) = inner.nodes.get_mut(&id) else {
            return Ok(scope);
        };
        let mut changed = !same(&node.value, &value)?;
        let old = match &mut node.kind {
            Kind::Computed { scope: s, .. } => std::mem::replace(s, scope),
            Kind::Item {
                scope: s,
                out_key: k,
                ..
            } => {
                if let Some(key) = out_key
                    && *k != key
                {
                    *k = key;
                    changed = true;
                }
                std::mem::replace(s, scope)
            }
            _ => scope,
        };
        if changed {
            inner.epoch += 1;
            node.value = value;
            node.changed_at = inner.epoch;
        }
        node.state = State::Clean;
        node.ran_at = inner.epoch;
        old
    };
    relink(inner, id, deps);
    Ok(old)
}

/// Replaces `id`'s dependencies with `deps`.
fn relink(inner: &mut Inner, id: NodeId, mut deps: Vec<NodeId>) {
    deps.retain(|d| inner.nodes.contains_key(d));
    let old = match inner.nodes.get_mut(&id) {
        Some(node) => std::mem::replace(&mut node.deps, deps.clone()),
        None => return,
    };
    for dep in old.iter().filter(|d| !deps.contains(d)) {
        if let Some(node) = inner.nodes.get_mut(dep) {
            node.dependents.remove(&id);
        }
    }
    for dep in &deps {
        if let Some(node) = inner.nodes.get_mut(dep) {
            node.dependents.insert(id);
        }
    }
}

fn run_item(lua: &Lua, graph: &Rc<Graph>, id: NodeId, owner: NodeId) -> mlua::Result<()> {
    let (key, input) = match &graph
        .inner
        .borrow()
        .nodes
        .get(&id)
        .ok_or_else(destroyed)?
        .kind
    {
        Kind::Item { key, input, .. } => (key.clone(), input.clone()),
        _ => return Ok(()),
    };
    let (f, pairs) = match &graph
        .inner
        .borrow()
        .nodes
        .get(&owner)
        .ok_or_else(destroyed)?
        .kind
    {
        Kind::For { f, pairs, .. } => (f.clone(), *pairs),
        _ => return Ok(()),
    };
    let use_fn = graph.use_fn.clone();
    let (out, deps, scope) = run_tracked(lua, graph, id, |scope| {
        if pairs {
            f.call::<MultiValue>((use_fn, scope, key, input))
        } else {
            f.call::<MultiValue>((use_fn, scope, input))
        }
    })?;
    let mut out = out.into_iter();
    let (out_key, value) = if pairs {
        let key = out.next().unwrap_or(Value::Nil);
        (Some(key), out.next().unwrap_or(Value::Nil))
    } else {
        (None, out.next().unwrap_or(Value::Nil))
    };
    finish(lua, graph, id, deps, Some(scope), value, out_key)
}

fn run_for(lua: &Lua, graph: &Rc<Graph>, id: NodeId) -> mlua::Result<()> {
    let (input, pairs, old) = match &graph
        .inner
        .borrow()
        .nodes
        .get(&id)
        .ok_or_else(destroyed)?
        .kind
    {
        Kind::For {
            input,
            pairs,
            items,
            ..
        } => (
            match input {
                Input::Const(value) => Input::Const(value.clone()),
                Input::Live(node) => Input::Live(*node),
            },
            *pairs,
            items.clone(),
        ),
        _ => return Ok(()),
    };
    let (list, input_dep) = match input {
        Input::Const(value) => (value, None),
        Input::Live(node) => {
            update_dep(lua, graph, node)?;
            (value_of(graph, node, false)?, Some(node))
        }
    };
    let entries = entries(&list, pairs)?;

    // Match the input to the old items.
    let mut free: HashMap<Ident, VecDeque<NodeId>> = HashMap::new();
    for slot in old {
        free.entry(slot.ident).or_default().push_back(slot.node);
    }
    let mut slots = Vec::with_capacity(entries.len());
    for (ident, key, item) in entries {
        let reused = free.get_mut(&ident).and_then(VecDeque::pop_front);
        let node = match reused {
            Some(node) => {
                let mut inner = graph.inner.borrow_mut();
                if let Some(n) = inner.nodes.get_mut(&node)
                    && let Kind::Item {
                        key: k, input: i, ..
                    } = &mut n.kind
                    && (*k != key || *i != item)
                {
                    *k = key;
                    *i = item;
                    n.state = State::Dirty;
                }
                node
            }
            None => new_node(
                lua,
                graph,
                Kind::Item {
                    owner: id,
                    key,
                    input: item,
                    scope: None,
                    out_key: Value::Nil,
                },
                Value::Nil,
                State::Dirty,
            )?,
        };
        slots.push(Slot { ident, node });
    }
    if let Some(node) = graph.inner.borrow_mut().nodes.get_mut(&id)
        && let Kind::For { items, .. } = &mut node.kind
    {
        *items = slots.clone();
    }
    let mut first = None;
    for node in free.into_values().flatten() {
        if let Err(err) = retire(lua, graph, Owned::Node(node)) {
            keep(lua, &mut first, err);
        }
    }
    let mut cut = None;
    for slot in &slots {
        match update(lua, graph, slot.node) {
            Err(err) if fails_through(&err) => keep(lua, &mut cut, err),
            Err(err) => keep(lua, &mut first, err),
            Ok(()) => {}
        }
        if Gate::tripped_on(lua) {
            break;
        }
    }
    // An overrun, or an item cut off by the depth (or in a cycle), left
    // some items unrun: stay Dirty so the next flush finishes them
    // instead of committing a partial output.
    if Gate::tripped_on(lua) {
        return Err(first.unwrap_or_else(|| mlua::Error::runtime("ran past its deadline")));
    }
    let deps: Vec<NodeId> = input_dep
        .into_iter()
        .chain(slots.iter().map(|s| s.node))
        .collect();
    if let Some(err) = cut {
        // Link to the new items too, so the For runs again once the cut
        // goes away.
        link_more(&mut graph.inner.borrow_mut(), id, deps);
        return Err(err);
    }
    let out = match collect(lua, graph, &slots, pairs) {
        Ok(out) => out,
        Err(err) => {
            link_more(&mut graph.inner.borrow_mut(), id, deps);
            return Err(err);
        }
    };
    finish(lua, graph, id, deps, None, Value::Table(out), None)?;
    first.map_or(Ok(()), Err)
}

/// The output of a ForValues or ForPairs from its items' values.
fn collect(lua: &Lua, graph: &Graph, slots: &[Slot], pairs: bool) -> mlua::Result<mlua::Table> {
    let out = lua.create_table()?;
    {
        let inner = graph.inner.borrow();
        for slot in slots {
            let Some(node) = inner.nodes.get(&slot.node) else {
                continue;
            };
            if node.value.is_nil() {
                continue;
            }
            if pairs {
                let Kind::Item { out_key, .. } = &node.kind else {
                    continue;
                };
                if out_key.is_nil() {
                    return Err(bad_argument("ForPairs gave a nil key"));
                }
                if !out.raw_get::<Value>(out_key.clone())?.is_nil() {
                    return Err(bad_argument("ForPairs: two pairs give the same key"));
                }
                out.raw_set(out_key.clone(), node.value.clone())?;
            } else {
                out.raw_push(node.value.clone())?;
            }
        }
    }
    Ok(out)
}

/// The items of a ForValues list or ForPairs map: how each is matched,
/// its key and its value.
fn entries(list: &Value, pairs: bool) -> mlua::Result<Vec<(Ident, Value, Value)>> {
    let table = match list {
        Value::Nil => return Ok(Vec::new()),
        Value::Table(table) => table,
        _ => {
            let what = if pairs {
                "ForPairs needs a table"
            } else {
                "ForValues needs a list"
            };
            return Err(bad_argument(what));
        }
    };
    let mut out = Vec::new();
    if pairs {
        table.for_each::<Value, Value>(|key, value| {
            out.push((ident(&key), key, value));
            Ok(())
        })?;
    } else {
        for i in 1..=table.raw_len() {
            let item: Value = table.raw_get(i)?;
            let by = match &item {
                Value::Table(t) => match t.raw_get::<Value>("Key")? {
                    Value::Nil => ident(&item),
                    key => ident(&key),
                },
                _ => ident(&item),
            };
            out.push((by, Value::Nil, item));
        }
    }
    Ok(out)
}

/// Removes a node: unlinks it, closes its `Changed`, cleans its inner
/// scope and, for a ForValues or ForPairs, its items.
fn destroy_node(lua: &Lua, graph: &Rc<Graph>, id: NodeId) -> mlua::Result<()> {
    destroy(lua, graph, Owned::Node(id))
}

/// Cleans `what` and everything under it (a scope's owned things newest
/// first; cleaning it again does nothing), depth first in the order a
/// recursive walk would take, but with a stack of its own: a deep chain
/// of scopes must not overflow the native stack. The first error a
/// cleanup raised, after all have run. Past the entry's deadline every
/// cleanup would fail: what is left goes to the front of the queue, in
/// order, for the next entry ([`clean`]).
fn destroy(lua: &Lua, graph: &Rc<Graph>, what: Owned) -> mlua::Result<()> {
    let mut first = None;
    let mut stack = vec![what];
    while let Some(owned) = stack.pop() {
        if Gate::tripped_on(lua) {
            stack.push(owned);
            let doomed = &mut graph.inner.borrow_mut().doomed;
            for owned in stack {
                doomed.push_front(owned);
            }
            break;
        }
        let out = match owned {
            Owned::Node(id) => {
                unlink_node(graph, id, &mut stack);
                Ok(())
            }
            Owned::Scope(id) => {
                unlink_scope(graph, id, &mut stack);
                Ok(())
            }
            Owned::Cleanup(Value::Function(f)) => f.call::<()>(()),
            Owned::Cleanup(what) => graph.cleanup_fn.call::<()>(what),
            Owned::Observer(observer) => {
                observer.close();
                Ok(())
            }
        };
        if let Err(err) = out {
            keep(lua, &mut first, err);
        }
    }
    first.map_or(Ok(()), Err)
}

/// Removes a node from the graph and closes its `Changed`; pushes its
/// inner scope and items on `stack`, the first item on top.
fn unlink_node(graph: &Graph, id: NodeId, stack: &mut Vec<Owned>) {
    let node = {
        let inner = &mut *graph.inner.borrow_mut();
        let Some(node) = inner.nodes.remove(&id) else {
            return;
        };
        inner.pending.remove(&id);
        for dep in &node.deps {
            if let Some(dep) = inner.nodes.get_mut(dep) {
                dep.dependents.remove(&id);
            }
        }
        for dependent in &node.dependents {
            if let Some(dependent) = inner.nodes.get_mut(dependent) {
                dependent.deps.retain(|d| *d != id);
            }
        }
        if let Kind::Proxy(core, _) = &node.kind {
            inner.proxies.remove(&core.key());
        }
        node
    };
    if let Some(signal) = &node.changed {
        signal.close();
    }
    match node.kind {
        Kind::Computed { scope: Some(s), .. } | Kind::Item { scope: Some(s), .. } => {
            stack.push(Owned::Scope(s));
        }
        Kind::For { items, .. } => {
            stack.extend(items.into_iter().rev().map(|slot| Owned::Node(slot.node)));
        }
        _ => {}
    }
}

/// Removes a scope and unlinks it from its parent; pushes what it owns
/// on `stack`, the newest on top.
fn unlink_scope(graph: &Graph, id: ScopeId, stack: &mut Vec<Owned>) {
    let inner = &mut *graph.inner.borrow_mut();
    let Some(state) = inner.scopes.remove(&id) else {
        return;
    };
    if let Some(parent) = state.parent.and_then(|p| inner.scopes.get_mut(&p)) {
        parent
            .owned
            .retain(|owned| !matches!(owned, Owned::Scope(s) if *s == id));
    }
    stack.extend(state.owned);
}

fn changed_signal(lua: &Lua, graph: &Graph, id: NodeId) -> mlua::Result<Signal> {
    if let Some(signal) = &graph
        .inner
        .borrow()
        .nodes
        .get(&id)
        .ok_or_else(destroyed)?
        .changed
    {
        return Ok(signal.clone());
    }
    let signal = Signal::new(lua)?;
    let mut inner = graph.inner.borrow_mut();
    let node = inner.nodes.get_mut(&id).ok_or_else(destroyed)?;
    node.changed = Some(signal.clone());
    Ok(signal)
}

// ---- equality -----------------------------------------------------------

/// `==`, or deep-equal for plain tables (no metatable). Tables deeper
/// than [`EQUAL_DEPTH`] or with more than [`EQUAL_ENTRIES`] entries in
/// all count as changed.
fn same(a: &Value, b: &Value) -> mlua::Result<bool> {
    let mut walk = Walk {
        left: EQUAL_ENTRIES,
        seen: HashSet::new(),
    };
    walk.same(a, b, EQUAL_DEPTH)
}

/// One deep-equal: the entries still allowed, and the table pairs
/// already compared (or being compared), so shared children are walked
/// once.
struct Walk {
    left: usize,
    seen: HashSet<(usize, usize)>,
}

impl Walk {
    fn same(&mut self, a: &Value, b: &Value, depth: usize) -> mlua::Result<bool> {
        let (Value::Table(x), Value::Table(y)) = (a, b) else {
            return Ok(a == b);
        };
        if x == y {
            return Ok(true);
        }
        if depth == 0 || x.metatable().is_some() || y.metatable().is_some() {
            return Ok(false);
        }
        // A pair seen before is equal or still being compared: any
        // difference ends the whole walk, so it needs no second visit.
        let pair = (x.to_pointer() as usize, y.to_pointer() as usize);
        if !self.seen.insert(pair) {
            return Ok(true);
        }
        let mut count = 0usize;
        for pair in x.pairs::<Value, Value>() {
            let (key, value) = pair?;
            if !self.step() {
                return Ok(false);
            }
            count += 1;
            let other: Value = y.raw_get(key)?;
            if !self.same(&value, &other, depth - 1)? {
                return Ok(false);
            }
        }
        let mut others = 0usize;
        for pair in y.pairs::<Value, Value>() {
            pair?;
            if !self.step() {
                return Ok(false);
            }
            others += 1;
        }
        Ok(count == others)
    }

    /// Takes one entry from the allowance; false once it is used up.
    fn step(&mut self) -> bool {
        match self.left.checked_sub(1) {
            Some(left) => {
                self.left = left;
                true
            }
            None => false,
        }
    }
}

/// How an item is matched: by value for plain values, by reference for
/// the rest.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Ident {
    Nil,
    Bool(bool),
    Num(u64),
    Str(Vec<u8>),
    Ptr(usize),
}

fn ident(value: &Value) -> Ident {
    let num = |n: f64| Ident::Num(if n == 0.0 { 0.0f64 } else { n }.to_bits());
    match value {
        Value::Nil => Ident::Nil,
        Value::Boolean(b) => Ident::Bool(*b),
        Value::Integer(i) => num(*i as f64),
        Value::Number(n) => num(*n),
        Value::String(s) => Ident::Str(s.as_bytes().to_vec()),
        other => Ident::Ptr(other.to_pointer() as usize),
    }
}

// ---- the plugin's objects -----------------------------------------------

/// The graph `weak` belongs to, if `lua` is its VM.
fn own_graph(lua: &Lua, weak: &Weak<Graph>, what: &str) -> mlua::Result<Rc<Graph>> {
    let Some(graph) = weak.upgrade() else {
        return Err(mlua::Error::runtime(format!("this {what}'s VM is gone")));
    };
    if !Rc::ptr_eq(&graph, &self::graph(lua)?) {
        return Err(mlua::Error::runtime(format!(
            "this {what} belongs to another VM"
        )));
    }
    Ok(graph)
}

/// The graph and node of a reactive value; `None` for anything else.
fn live(lua: &Lua, value: &Value) -> mlua::Result<Option<(Rc<Graph>, NodeId)>> {
    let Value::UserData(ud) = value else {
        return Ok(None);
    };
    let Ok(live) = ud.borrow::<ReadValue>() else {
        return Ok(None);
    };
    Ok(Some((own_graph(lua, &live.graph, "value")?, live.id)))
}

/// A `Value`, `Computed`, `ForValues`, `ForPairs` or core proxy, as the
/// plugin holds it.
pub struct ReadValue {
    id: NodeId,
    graph: Weak<Graph>,
}

impl ReadValue {
    /// Whether `Set` takes a value: a live `Value`, not a `Computed`, a
    /// `For` list or a core proxy. A UI node's two-way prop (spec 9.6)
    /// answers its event only then.
    pub fn writable(&self) -> bool {
        self.graph.upgrade().is_some_and(|graph| {
            graph
                .inner
                .borrow()
                .nodes
                .get(&self.id)
                .is_some_and(|n| matches!(n.kind, Kind::Value))
        })
    }

    /// Its `Changed` signal, for host code (an export's mirror).
    #[allow(dead_code, reason = "used by exports, Plan 10 Task 11")]
    pub(crate) fn changed(&self, lua: &Lua) -> mlua::Result<Signal> {
        let graph = own_graph(lua, &self.graph, "value")?;
        changed_signal(lua, &graph, self.id)
    }
}

impl UserData for ReadValue {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("Changed", |lua, this| {
            let graph = own_graph(lua, &this.graph, "value")?;
            changed_signal(lua, &graph, this.id)
        });
    }

    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("Get", |lua, this, ()| {
            let graph = own_graph(lua, &this.graph, "value")?;
            read(lua, &graph, this.id, false)
        });
        methods.add_method("Set", |lua, this, value: Value| {
            let graph = own_graph(lua, &this.graph, "value")?;
            let writable = matches!(
                graph
                    .inner
                    .borrow()
                    .nodes
                    .get(&this.id)
                    .ok_or_else(destroyed)?
                    .kind,
                Kind::Value
            );
            if !writable {
                return Err(mlua::Error::runtime("this value is read-only"));
            }
            set(&graph, this.id, value)
        });
    }
}

/// An Observer's connections.
struct ObserverState {
    node: NodeId,
    graph: Weak<Graph>,
    conns: RefCell<Vec<Rc<Connection>>>,
    closed: Cell<bool>,
}

impl ObserverState {
    fn close(&self) {
        self.closed.set(true);
        for conn in self.conns.borrow_mut().drain(..) {
            conn.disconnect();
        }
    }

    fn on_change(&self, lua: &Lua, f: Function) -> mlua::Result<Function> {
        if self.closed.get() {
            return Err(mlua::Error::runtime("this Observer's scope was destroyed"));
        }
        let graph = own_graph(lua, &self.graph, "Observer")?;
        let conn = Rc::new(changed_signal(lua, &graph, self.node)?.connect(lua, f, false)?);
        let mut conns = self.conns.borrow_mut();
        conns.retain(|c| c.connected());
        conns.push(Rc::clone(&conn));
        lua.create_function(move |_, ()| {
            conn.disconnect();
            Ok(())
        })
    }
}

/// What `scope:Observer(value)` returns.
pub struct Observer(Rc<ObserverState>);

impl UserData for Observer {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("OnChange", |lua, this, f: Function| {
            this.0.on_change(lua, f)
        });
        methods.add_method("OnBind", |lua, this, f: Function| {
            if this.0.closed.get() {
                return Err(mlua::Error::runtime("this Observer's scope was destroyed"));
            }
            f.call::<()>(())?;
            this.0.on_change(lua, f)
        });
    }
}

/// A scope, as the plugin holds it.
pub struct Scope {
    id: ScopeId,
    graph: Weak<Graph>,
}

impl Scope {
    fn graph(&self, lua: &Lua) -> mlua::Result<Rc<Graph>> {
        let graph = own_graph(lua, &self.graph, "scope")?;
        if !graph.inner.borrow().scopes.contains_key(&self.id) {
            return Err(scope_gone());
        }
        Ok(graph)
    }

    fn value(&self, graph: &Rc<Graph>, id: NodeId) -> ReadValue {
        ReadValue {
            id,
            graph: Rc::downgrade(graph),
        }
    }

    /// Makes a node owned by this scope and runs it once; a node whose
    /// first run fails is not kept. A dependency that failed while the
    /// node used its last value does not undo the node: its error goes to
    /// the next flush.
    fn make(&self, lua: &Lua, graph: &Rc<Graph>, kind: Kind) -> mlua::Result<ReadValue> {
        let id = new_node(lua, graph, kind, Value::Nil, State::Dirty)?;
        own(graph, self.id, Owned::Node(id))?;
        let (out, fault) = update_apart(lua, graph, id);
        if let Some(fault) = fault {
            keep(lua, &mut graph.inner.borrow_mut().late, fault);
        }
        if let Err(err) = out {
            if let Some(scope) = graph.inner.borrow_mut().scopes.get_mut(&self.id) {
                scope
                    .owned
                    .retain(|o| !matches!(o, Owned::Node(n) if *n == id));
            }
            // Inside a run its cleanups wait until the run ends.
            if let Err(err) = retire(lua, graph, Owned::Node(id)) {
                Vm::note(lua, &err);
            }
            return Err(err);
        }
        if let Some(node) = graph.inner.borrow_mut().nodes.get_mut(&id) {
            node.fired_at = node.changed_at;
            node.fired = node.value.clone();
        }
        Ok(self.value(graph, id))
    }

    fn input(lua: &Lua, value: Value) -> mlua::Result<Input> {
        Ok(match live(lua, &value)? {
            Some((_, id)) => Input::Live(id),
            None => Input::Const(value),
        })
    }
}

impl UserData for Scope {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("Value", |lua, this, initial: Value| {
            let graph = this.graph(lua)?;
            let id = new_node(lua, &graph, Kind::Value, initial, State::Clean)?;
            own(&graph, this.id, Owned::Node(id))?;
            Ok(this.value(&graph, id))
        });
        methods.add_method("Computed", |lua, this, f: Function| {
            let graph = this.graph(lua)?;
            this.make(lua, &graph, Kind::Computed { f, scope: None })
        });
        methods.add_method("ForValues", |lua, this, (list, f): (Value, Function)| {
            let graph = this.graph(lua)?;
            let input = Scope::input(lua, list)?;
            let kind = Kind::For {
                input,
                f,
                pairs: false,
                items: Vec::new(),
            };
            this.make(lua, &graph, kind)
        });
        methods.add_method("ForPairs", |lua, this, (map, f): (Value, Function)| {
            let graph = this.graph(lua)?;
            let input = Scope::input(lua, map)?;
            let kind = Kind::For {
                input,
                f,
                pairs: true,
                items: Vec::new(),
            };
            this.make(lua, &graph, kind)
        });
        methods.add_method("Observer", |lua, this, value: Value| {
            let graph = this.graph(lua)?;
            let Some((_, node)) = live(lua, &value)? else {
                return Err(bad_argument("Observer needs a reactive value"));
            };
            let state = Rc::new(ObserverState {
                node,
                graph: Rc::downgrade(&graph),
                conns: RefCell::default(),
                closed: Cell::new(false),
            });
            own(&graph, this.id, Owned::Observer(Rc::clone(&state)))?;
            Ok(Observer(state))
        });
        methods.add_method("Cleanup", |lua, this, what: Value| {
            let graph = this.graph(lua)?;
            if !matches!(
                what,
                Value::Function(_) | Value::Table(_) | Value::UserData(_)
            ) {
                return Err(bad_argument(
                    "Cleanup needs a function, a Connection or a Handle",
                ));
            }
            own(&graph, this.id, Owned::Cleanup(what))
        });
        methods.add_method("Inner", |lua, this, ()| {
            let graph = this.graph(lua)?;
            let id = new_scope(lua, &graph, Some(this.id))?;
            Ok(Scope {
                id,
                graph: Rc::downgrade(&graph),
            })
        });
        methods.add_method("Destroy", |lua, this, ()| {
            let graph = own_graph(lua, &this.graph, "scope")?;
            if graph.inner.borrow().root == this.id {
                return Err(mlua::Error::runtime(
                    "h7.Root lives as long as the plugin and cannot be destroyed",
                ));
            }
            // Inside a run, clean it once the outermost update ends, like
            // a scope a run drops, so its cleanups may set values.
            retire(lua, &graph, Owned::Scope(this.id))
        });
    }
}
