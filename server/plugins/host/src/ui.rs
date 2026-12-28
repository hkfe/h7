//! Plugin UI in the state tree (spec 9.6): a plugin's mounts and accents
//! become the ephemeral `Mount` and `Accent` nodes at
//! `plugin/<name>/ui/<id>` and `plugin/<name>/accent/<id>`.
//!
//! The VM posts a mount or an accent whole when it changed; the actor
//! hands it to its incarnation's [`UiWriter`], which writes through the
//! host's [`UiSink`] (the server's replicator). Warden scoping by
//! construction: the writer builds every address under the actor's own
//! address, never from a name the plugin gives. At most
//! [`WRITES_PER_SECOND`] writes go out per plugin in any second; more
//! wait, and a newer change of the same mount or accent replaces the one
//! that waits (the last one wins). When the plugin stops or restarts, the
//! writer removes everything it wrote.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use h7_kernel::Address;
use h7_plugins_runtime::outbox::{AccentOut, MountOut};
use h7_statetree::Value;
use prost::Message;

/// How many tree writes (a mount or accent set or removed) one plugin
/// makes in any second.
pub const WRITES_PER_SECOND: usize = 10;

/// The window [`WRITES_PER_SECOND`] counts over.
const WINDOW: Duration = Duration::from_secs(1);

/// Where plugin UI goes: the state tree's ephemeral nodes. The server
/// implements it over the replicator; tests use `testing::fake_ui_sink`.
pub trait UiSink: Send + Sync {
    /// Sets these props of the node at `addr`, making the node if needed.
    fn set(&self, addr: &Address, props: Vec<(&'static str, Value)>);
    /// Removes the node at `addr`.
    fn remove(&self, addr: &Address);
}

/// A sink that drops every write: a host with no state tree.
pub struct NoUi;

impl UiSink for NoUi {
    fn set(&self, _: &Address, _: Vec<(&'static str, Value)>) {}
    fn remove(&self, _: &Address) {}
}

/// A mount or an accent of one plugin, by id.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum UiKey {
    Mount(String),
    Accent(String),
}

/// A change the VM posted: the new mount or accent, or None for its
/// removal.
#[derive(Debug, Clone, PartialEq)]
pub enum UiChange {
    Mount {
        id: String,
        mount: Option<Box<MountOut>>,
    },
    Accent {
        id: String,
        accent: Option<Box<AccentOut>>,
    },
}

/// A list prop of messages: each item its protobuf encoding, which
/// clients decode with the generated type.
fn list<M: Message>(items: &[M]) -> Value {
    Value::List(
        items
            .iter()
            .map(|m| Value::Bytes(Bytes::from(m.encode_to_vec())))
            .collect(),
    )
}

/// The `Mount` node's props. `nodes` goes last, so a reader that sees
/// the tree sees where it shows.
pub fn mount_props(m: MountOut) -> Vec<(&'static str, Value)> {
    vec![
        ("slot", Value::I64(i64::from(m.slot as i32))),
        ("show", Value::I64(i64::from(m.show as i32))),
        ("title", Value::Str(m.title)),
        ("order", Value::F64(m.order)),
        ("target", Value::Str(m.target)),
        ("at", Value::U64(m.at)),
        ("nodes", list(&m.nodes)),
    ]
}

/// The `Accent` node's props.
pub fn accent_props(a: AccentOut) -> Vec<(&'static str, Value)> {
    vec![
        ("kind", Value::I64(i64::from(a.kind as i32))),
        ("label", Value::Str(a.label)),
        ("colors", list(&a.colors)),
        (
            "words",
            Value::List(a.words.into_iter().map(Value::Str).collect()),
        ),
    ]
}

/// One plugin incarnation's UI writes.
pub struct UiWriter {
    /// The plugin's own address: every write goes under it.
    plugin: Address,
    sink: Arc<dyn UiSink>,
    /// What waits to be written, by key: props, or None for a removal.
    waiting: BTreeMap<UiKey, Option<Vec<(&'static str, Value)>>>,
    /// The newest change seen for each key, by the pump's number.
    seen: BTreeMap<UiKey, u64>,
    /// What the tree holds now.
    written: BTreeSet<UiKey>,
    /// When the writes of the last second went out.
    recent: VecDeque<Instant>,
}

impl UiWriter {
    pub fn new(plugin: Address, sink: Arc<dyn UiSink>) -> UiWriter {
        UiWriter {
            plugin,
            sink,
            waiting: BTreeMap::new(),
            seen: BTreeMap::new(),
            written: BTreeSet::new(),
            recent: VecDeque::new(),
        }
    }

    fn addr(&self, key: &UiKey) -> Option<Address> {
        match key {
            UiKey::Mount(id) => self.plugin.child("ui", id).ok(),
            UiKey::Accent(id) => self.plugin.child("accent", id).ok(),
        }
    }

    /// Takes change number `seq` (the pump numbers them in the order the
    /// VM posted them): it replaces what waits for its mount or accent.
    /// A change older than one already taken is dropped.
    pub fn offer(&mut self, seq: u64, change: UiChange) {
        let (key, props) = match change {
            UiChange::Mount { id, mount } => (UiKey::Mount(id), mount.map(|m| mount_props(*m))),
            UiChange::Accent { id, accent } => {
                (UiKey::Accent(id), accent.map(|a| accent_props(*a)))
            }
        };
        if self.seen.get(&key).is_some_and(|last| *last >= seq) {
            return;
        }
        self.seen.insert(key.clone(), seq);
        self.waiting.insert(key, props);
    }

    /// Writes what waits, as far as this second's writes allow. Returns
    /// when to flush again while something still waits.
    pub fn flush(&mut self, now: Instant) -> Option<Instant> {
        while self
            .recent
            .front()
            .is_some_and(|t| now.saturating_duration_since(*t) >= WINDOW)
        {
            self.recent.pop_front();
        }
        while self.recent.len() < WRITES_PER_SECOND {
            let Some((key, props)) = self.waiting.pop_first() else {
                return None;
            };
            let Some(addr) = self.addr(&key) else {
                continue;
            };
            match props {
                Some(props) => {
                    self.sink.set(&addr, props);
                    self.written.insert(key);
                }
                // Never written: nothing to remove, nothing counted.
                None if !self.written.remove(&key) => continue,
                None => self.sink.remove(&addr),
            }
            self.recent.push_back(now);
        }
        if self.waiting.is_empty() {
            None
        } else {
            self.recent.front().map(|t| *t + WINDOW)
        }
    }

    /// Removes every mount and accent written (the plugin stopped or
    /// restarts) and drops what waits. Not limited: the plugin is gone.
    pub fn clear(&mut self) {
        self.waiting.clear();
        self.seen.clear();
        self.recent.clear();
        for key in std::mem::take(&mut self.written) {
            if let Some(addr) = self.addr(&key) {
                self.sink.remove(&addr);
            }
        }
    }
}
