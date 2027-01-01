//! The state tree: nodes keyed by address, each property with its value,
//! the tree version of its last change and the log entry that set it.
//! Pure and synchronous; the replicator owns it behind a lock.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::ops::Bound;

use h7_kernel::{AddrPattern, Address};

use crate::TreeError;
use crate::image::{Image, Mark, NodeImage, PropImage, Src};
use crate::schema::{Lifetime, NodeType, NodeTypes, Visibility};
use crate::traits::TreeRead;
use crate::value::Value;

pub const DEFAULT_TOMBSTONES: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Server,
    Client,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    Set {
        addr: Address,
        ty: &'static str,
        prop: &'static str,
        value: Value,
        ver: u64,
        src: Option<Src>,
    },
    Removed {
        addr: Address,
        ty: &'static str,
        ver: u64,
        src: Option<Src>,
    },
}

impl Change {
    pub fn addr(&self) -> &Address {
        match self {
            Change::Set { addr, .. } | Change::Removed { addr, .. } => addr,
        }
    }
    pub fn ver(&self) -> u64 {
        match self {
            Change::Set { ver, .. } | Change::Removed { ver, .. } => *ver,
        }
    }
    pub fn src(&self) -> Option<&Src> {
        match self {
            Change::Set { src, .. } | Change::Removed { src, .. } => src.as_ref(),
        }
    }
    pub fn ty(&self) -> &'static str {
        match self {
            Change::Set { ty, .. } | Change::Removed { ty, .. } => ty,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Scan {
    pub changes: Vec<Change>,
    /// The version scanned up to: the next `after`.
    pub cursor: u64,
    /// The scan reached the current version.
    pub done: bool,
    /// Removals after `after` were forgotten: start over with a full subtree.
    pub reset: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SubtreePage {
    pub changes: Vec<Change>,
    /// The key to pass as `from` for the next page; `None` at the end.
    pub next: Option<String>,
}

struct Prop {
    value: Value,
    ver: u64,
    src: Option<Src>,
}

struct Node {
    addr: Address,
    ty: &'static NodeType,
    props: BTreeMap<&'static str, Prop>,
}

enum Slot {
    Prop(String, &'static str),
    Tomb {
        addr: Address,
        ty: &'static NodeType,
        src: Option<Src>,
    },
}

pub struct NodeRef<'a> {
    pub addr: &'a Address,
    pub ty: &'static NodeType,
    props: &'a BTreeMap<&'static str, Prop>,
    view: View,
}

impl<'a> NodeRef<'a> {
    pub fn get(&self, prop: &str) -> Option<&'a Value> {
        let def = self.ty.prop(prop)?;
        if self.view == View::Client && !self.ty.shows(def) {
            return None;
        }
        self.props.get(def.name).map(|p| &p.value)
    }
}

pub struct StateTree {
    types: NodeTypes,
    nodes: BTreeMap<String, Node>,
    by_ver: BTreeMap<u64, Slot>,
    tombs: VecDeque<u64>,
    tomb_cap: usize,
    tomb_floor_ver: u64,
    floors: HashMap<Address, u64>,
    /// Per thread: the highest position seq it had when `drop_thread` ran.
    /// One entry per dropped thread, until a restart.
    drop_heads: HashMap<Address, u64>,
    positions: HashMap<Address, Mark>,
    version: u64,
}

/// The address text before the pattern's first wildcard. Every address the
/// pattern matches starts with it (a literal prefix of the text, so
/// `thread/42` also yields `thread/420`; callers still check `matches`).
fn prefix_of(pattern: &AddrPattern) -> String {
    let text = pattern.to_string();
    let body = text.strip_prefix("h7://").unwrap_or(&text);
    let mut out = String::from("h7://");
    for (i, seg) in body.split('/').enumerate() {
        if seg == "*" || seg == "**" {
            break;
        }
        if i > 0 {
            out.push('/');
        }
        out.push_str(seg);
    }
    out
}

impl StateTree {
    pub fn new(types: NodeTypes) -> StateTree {
        StateTree::with_tombstones(types, DEFAULT_TOMBSTONES)
    }

    pub fn with_tombstones(types: NodeTypes, cap: usize) -> StateTree {
        StateTree {
            types,
            nodes: BTreeMap::new(),
            by_ver: BTreeMap::new(),
            tombs: VecDeque::new(),
            tomb_cap: cap.max(1),
            tomb_floor_ver: 0,
            floors: HashMap::new(),
            drop_heads: HashMap::new(),
            positions: HashMap::new(),
            version: 0,
        }
    }

    pub fn types(&self) -> &NodeTypes {
        &self.types
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub fn node_type(&self, addr: &Address) -> Option<&'static NodeType> {
        self.nodes.get(&addr.to_string()).map(|n| n.ty)
    }

    pub fn set(
        &mut self,
        addr: &Address,
        prop: &str,
        value: Value,
        src: Option<Src>,
    ) -> Result<Option<Change>, TreeError> {
        self.write(addr, prop, value, src, false)
    }

    /// `set`, except that `restore` keeps a null prop even when the node or
    /// prop is not there yet. `from_image` uses it, so an image restores
    /// exactly: null props and nodes left with only null props survive a
    /// checkpoint, as they survive a rebuild from the log.
    fn write(
        &mut self,
        addr: &Address,
        prop: &str,
        value: Value,
        src: Option<Src>,
        restore: bool,
    ) -> Result<Option<Change>, TreeError> {
        let key = addr.to_string();
        let ty = match self.nodes.get(&key) {
            Some(n) => n.ty,
            None => self
                .types
                .for_addr(addr)
                .ok_or_else(|| TreeError::UnknownType(key.clone()))?,
        };
        let def = ty.prop(prop).ok_or_else(|| TreeError::UnknownProp {
            ty: ty.name.to_owned(),
            prop: prop.to_owned(),
        })?;
        if !value.fits(def.kind) {
            return Err(TreeError::WrongKind {
                ty: ty.name.to_owned(),
                prop: def.name.to_owned(),
                want: def.kind.name(),
                got: value.kind_name(),
            });
        }
        // Null is absent: clearing a prop that is not there is a same-value
        // set. It must not bump the version or create a node with only null
        // props (a ghost every client would then see).
        let had = self
            .nodes
            .get(&key)
            .is_some_and(|n| n.props.contains_key(def.name));
        if !had && value.is_null() && !restore {
            return Ok(None);
        }
        let node = self.nodes.entry(key.clone()).or_insert_with(|| Node {
            addr: addr.clone(),
            ty,
            props: BTreeMap::new(),
        });
        if let Some(old) = node.props.get(def.name) {
            if same(&old.value, &value) {
                return Ok(None);
            }
            self.by_ver.remove(&old.ver);
        }
        self.version += 1;
        let ver = self.version;
        node.props.insert(
            def.name,
            Prop {
                value: value.clone(),
                ver,
                src: src.clone(),
            },
        );
        self.by_ver.insert(ver, Slot::Prop(key, def.name));
        Ok(Some(Change::Set {
            addr: addr.clone(),
            ty: ty.name,
            prop: def.name,
            value,
            ver,
            src,
        }))
    }

    pub fn remove(&mut self, addr: &Address, src: Option<Src>) -> Vec<Change> {
        self.remove_where(addr, src, |_| true)
    }

    /// `remove` for a log's remove op (a deriver's): the ephemeral nodes
    /// below `addr` stay, as only their live writer may take them away. A
    /// plugin's start removes its subtree, and its UI mounts (spec 9.6),
    /// which the host may already have written, must survive that.
    pub fn remove_logged(&mut self, addr: &Address, src: Src) -> Vec<Change> {
        self.remove_where(addr, Some(src), |n| n.ty.lifetime == Lifetime::Derived)
    }

    fn remove_where(
        &mut self,
        addr: &Address,
        src: Option<Src>,
        takes: impl Fn(&Node) -> bool,
    ) -> Vec<Change> {
        let base = addr.to_string();
        let keys: Vec<String> = self
            .nodes
            .range(base.clone()..)
            .take_while(|(k, _)| k.starts_with(&base))
            .filter(|(_, n)| n.addr.is_within(addr) && takes(n))
            .map(|(k, _)| k.clone())
            .collect();
        let mut out = Vec::new();
        for key in keys {
            out.extend(self.remove_key(&key, src.clone()));
        }
        self.trim_tombs();
        out
    }

    /// Removes exactly one node (not the nodes below it), leaving a tombstone.
    /// The caller trims tombstones.
    fn remove_key(&mut self, key: &str, src: Option<Src>) -> Option<Change> {
        let node = self.nodes.remove(key)?;
        for p in node.props.values() {
            self.by_ver.remove(&p.ver);
        }
        self.version += 1;
        let ver = self.version;
        self.by_ver.insert(
            ver,
            Slot::Tomb {
                addr: node.addr.clone(),
                ty: node.ty,
                src: src.clone(),
            },
        );
        self.tombs.push_back(ver);
        Some(Change::Removed {
            addr: node.addr,
            ty: node.ty.name,
            ver,
            src,
        })
    }

    fn trim_tombs(&mut self) {
        while self.tombs.len() > self.tomb_cap {
            let Some(v) = self.tombs.pop_front() else {
                break;
            };
            if let Some(Slot::Tomb { src: Some(s), .. }) = self.by_ver.remove(&v) {
                let floor = self.floors.entry(s.thread).or_insert(0);
                *floor = (*floor).max(s.seq);
            }
            self.tomb_floor_ver = self.tomb_floor_ver.max(v);
        }
    }

    pub fn drop_thread(&mut self, thread: &Address) -> Vec<Change> {
        if let Some(m) = self.positions.get(thread) {
            let head = self.drop_heads.entry(thread.clone()).or_insert(0);
            *head = (*head).max(m.seq);
        }
        let mut hits: Vec<(Address, &'static str)> = Vec::new();
        // Node keys, so removal order (tombstone versions, the returned
        // changes, which tombstones are trimmed first) is deterministic.
        let mut emptied: BTreeSet<String> = BTreeSet::new();
        for (key, node) in &self.nodes {
            let mut mine = 0;
            let mut rest_null = true;
            for (name, p) in &node.props {
                if p.src.as_ref().is_some_and(|s| &s.thread == thread) {
                    mine += 1;
                    hits.push((node.addr.clone(), *name));
                } else if p.value != Value::Null {
                    rest_null = false;
                }
            }
            // Emptied: the thread set something here and every other
            // property is already absent (Null), so no all-Null node is left.
            if mine > 0 && rest_null {
                emptied.insert(key.clone());
            }
        }
        let mut out = Vec::new();
        for (addr, prop) in hits {
            if emptied.contains(&addr.to_string()) {
                continue;
            }
            // Clearing a prop sets it to Null, which is absent by rule. The
            // node keeps the Null prop at a new version, so a scan sends the
            // clear to clients and an image restores it; a node left with
            // only Null props is removed below instead.
            let src = Some(Src {
                thread: thread.clone(),
                seq: 0,
            });
            if let Ok(Some(c)) = self.set(&addr, prop, Value::Null, src) {
                out.push(c);
            }
        }
        // A node whose every property came from the forked thread would not
        // exist in a rebuild: remove it (and only it) with a tombstone.
        let src = Some(Src {
            thread: thread.clone(),
            seq: 0,
        });
        for key in emptied {
            out.extend(self.remove_key(&key, src.clone()));
        }
        self.trim_tombs();
        out
    }

    pub fn position(&self, thread: &Address) -> Option<Mark> {
        self.positions.get(thread).copied()
    }

    pub fn set_position(&mut self, thread: &Address, mark: Mark) {
        self.positions.insert(thread.clone(), mark);
    }

    pub fn clear_position(&mut self, thread: &Address) {
        self.positions.remove(thread);
    }

    pub fn positions(&self) -> impl Iterator<Item = (&Address, &Mark)> + '_ {
        self.positions.iter()
    }

    /// The highest position seq the thread had when `drop_thread` ran (0
    /// if it never ran). A client mark below it can still be on the new
    /// chain, but the client may hold values of the dropped branch past
    /// it, so a resume must reset the thread. The tree does not know where
    /// a fork starts (the replicator drops the whole thread and replays it
    /// from genesis), so this keeps the old head: a mark issued after the
    /// drop but below it also resets its thread, which costs a resend of
    /// that thread, never a wrong replica. Not in the image: a restart
    /// raises every floor to the position, which covers it.
    pub fn drop_head(&self, thread: &Address) -> u64 {
        self.drop_heads.get(thread).copied().unwrap_or(0)
    }

    pub fn floor(&self, thread: &Address) -> u64 {
        self.floors.get(thread).copied().unwrap_or(0)
    }

    /// Every thread with a floor above 0 (its removals up to that seq are
    /// forgotten: tombstone cap, or a restart from a checkpoint), with the
    /// floor.
    pub fn floors(&self) -> impl Iterator<Item = (&Address, u64)> + '_ {
        self.floors
            .iter()
            .filter(|(_, s)| **s > 0)
            .map(|(a, s)| (a, *s))
    }

    pub fn changes_after(
        &self,
        after: u64,
        pattern: &AddrPattern,
        view: View,
        max_scan: usize,
    ) -> Scan {
        if after < self.tomb_floor_ver {
            return Scan {
                changes: Vec::new(),
                cursor: after,
                done: false,
                reset: true,
            };
        }
        let mut changes = Vec::new();
        let mut cursor = after;
        // At least one slot per call, so a zero budget still makes progress.
        let max_scan = max_scan.max(1);
        for (scanned, (ver, slot)) in self.by_ver.range(after.saturating_add(1)..).enumerate() {
            if scanned == max_scan {
                return Scan {
                    changes,
                    cursor,
                    done: false,
                    reset: false,
                };
            }
            cursor = *ver;
            if let Some(c) = self.slot_change(*ver, slot, pattern, view) {
                changes.push(c);
            }
        }
        Scan {
            changes,
            cursor: self.version.max(after),
            done: true,
            reset: false,
        }
    }

    fn slot_change(
        &self,
        ver: u64,
        slot: &Slot,
        pattern: &AddrPattern,
        view: View,
    ) -> Option<Change> {
        match slot {
            Slot::Prop(key, prop) => {
                let node = self.nodes.get(key)?;
                if !pattern.matches(&node.addr) {
                    return None;
                }
                let def = node.ty.prop(prop)?;
                if view == View::Client && !node.ty.shows(def) {
                    return None;
                }
                let p = node.props.get(def.name)?;
                Some(Change::Set {
                    addr: node.addr.clone(),
                    ty: node.ty.name,
                    prop: def.name,
                    value: p.value.clone(),
                    ver,
                    src: p.src.clone(),
                })
            }
            Slot::Tomb { addr, ty, src } => {
                if !pattern.matches(addr)
                    || (view == View::Client && ty.visibility != Visibility::Replicated)
                {
                    return None;
                }
                Some(Change::Removed {
                    addr: addr.clone(),
                    ty: ty.name,
                    ver,
                    src: src.clone(),
                })
            }
        }
    }

    pub fn subtree_page(
        &self,
        pattern: &AddrPattern,
        view: View,
        from: Option<&str>,
        max_nodes: usize,
        keep: &mut dyn FnMut(&Change) -> bool,
    ) -> SubtreePage {
        let prefix = prefix_of(pattern);
        let lower = match from {
            Some(k) => Bound::Excluded(k.to_owned()),
            None => Bound::Included(prefix.clone()),
        };
        let mut changes = Vec::new();
        let mut seen = 0usize;
        let mut last: Option<String> = None;
        for (key, node) in self.nodes.range((lower, Bound::Unbounded)) {
            if !key.starts_with(&prefix) {
                break;
            }
            if !pattern.matches(&node.addr) {
                continue;
            }
            if seen == max_nodes.max(1) {
                return SubtreePage {
                    changes,
                    next: last,
                };
            }
            seen += 1;
            last = Some(key.clone());
            if view == View::Client && node.ty.visibility != Visibility::Replicated {
                continue;
            }
            for (name, p) in &node.props {
                let Some(def) = node.ty.prop(name) else {
                    continue;
                };
                if view == View::Client && !node.ty.shows(def) {
                    continue;
                }
                let c = Change::Set {
                    addr: node.addr.clone(),
                    ty: node.ty.name,
                    prop: def.name,
                    value: p.value.clone(),
                    ver: p.ver,
                    src: p.src.clone(),
                };
                if keep(&c) {
                    changes.push(c);
                }
            }
        }
        SubtreePage {
            changes,
            next: None,
        }
    }

    pub fn subtree(&self, pattern: &AddrPattern, view: View) -> Vec<Change> {
        let mut out = self
            .subtree_page(pattern, view, None, usize::MAX, &mut |_| true)
            .changes;
        out.sort_by_key(Change::ver);
        out
    }

    pub fn tombstones_where(
        &self,
        pattern: &AddrPattern,
        view: View,
        thread: &dyn Fn(&Address) -> bool,
    ) -> Vec<Change> {
        self.tombs
            .iter()
            .filter_map(|v| {
                let slot = self.by_ver.get(v)?;
                match slot {
                    Slot::Tomb { src: Some(s), .. } if thread(&s.thread) => {
                        self.slot_change(*v, slot, pattern, view)
                    }
                    _ => None,
                }
            })
            .collect()
    }

    pub fn tombstones_since(
        &self,
        pattern: &AddrPattern,
        view: View,
        thread: &Address,
        seq: u64,
    ) -> Vec<Change> {
        self.tombs
            .iter()
            .filter_map(|v| {
                let slot = self.by_ver.get(v)?;
                match slot {
                    Slot::Tomb { src: Some(s), .. } if &s.thread == thread && s.seq > seq => {
                        self.slot_change(*v, slot, pattern, view)
                    }
                    _ => None,
                }
            })
            .collect()
    }

    pub fn visit(&self, pattern: &AddrPattern, view: View, f: &mut dyn FnMut(NodeRef<'_>)) {
        let prefix = prefix_of(pattern);
        for (key, node) in self.nodes.range(prefix.clone()..) {
            if !key.starts_with(&prefix) {
                break;
            }
            if !pattern.matches(&node.addr)
                || (view == View::Client && node.ty.visibility != Visibility::Replicated)
            {
                continue;
            }
            f(NodeRef {
                addr: &node.addr,
                ty: node.ty,
                props: &node.props,
                view,
            });
        }
    }

    pub fn image(&self, rules: u32) -> Image {
        let nodes = self
            .nodes
            .values()
            .filter(|n| n.ty.lifetime == Lifetime::Derived)
            .map(|n| NodeImage {
                addr: n.addr.clone(),
                ty: n.ty.name.to_owned(),
                props: n
                    .props
                    .iter()
                    .map(|(name, p)| PropImage {
                        name: (*name).to_owned(),
                        value: p.value.clone(),
                        src: p.src.clone(),
                    })
                    .collect(),
            })
            .collect();
        // Sorted by address, so equal trees give equal images.
        let positions: BTreeMap<Address, Mark> = self
            .positions
            .iter()
            .map(|(a, m)| (a.clone(), *m))
            .collect();
        let floors: BTreeMap<Address, u64> =
            self.floors.iter().map(|(a, s)| (a.clone(), *s)).collect();
        let positions: Vec<(Address, Mark)> = positions.into_iter().collect();
        let floors: Vec<(Address, u64)> = floors.into_iter().collect();
        Image {
            rules,
            positions,
            floors,
            nodes,
        }
    }

    pub fn from_image(types: NodeTypes, image: &Image, cap: usize) -> (StateTree, usize) {
        let mut tree = StateTree::with_tombstones(types, cap);
        let mut skipped = 0;
        for node in &image.nodes {
            let same_type = tree
                .types
                .for_addr(&node.addr)
                .is_some_and(|t| t.name == node.ty);
            if !same_type {
                skipped += node.props.len();
                continue;
            }
            for p in &node.props {
                if tree
                    .write(&node.addr, &p.name, p.value.clone(), p.src.clone(), true)
                    .is_err()
                {
                    skipped += 1;
                }
            }
        }
        for (a, m) in &image.positions {
            tree.positions.insert(a.clone(), *m);
        }
        for (a, s) in &image.floors {
            tree.floors.insert(a.clone(), *s);
        }
        // No tombstones survive a checkpoint: removals up to each position
        // are unknown to this tree, so marks below it reset (review C3).
        for (a, m) in &image.positions {
            let floor = tree.floors.entry(a.clone()).or_insert(0);
            *floor = (*floor).max(m.seq);
        }
        (tree, skipped)
    }
}

impl TreeRead for StateTree {
    fn get(&self, addr: &Address, prop: &str) -> Option<&Value> {
        self.nodes
            .get(&addr.to_string())?
            .props
            .get(prop)
            .map(|p| &p.value)
    }

    fn exists(&self, addr: &Address) -> bool {
        self.nodes.contains_key(&addr.to_string())
    }

    fn children(&self, parent: &Address, kind: &str) -> Vec<Address> {
        let prefix = format!("{parent}/{kind}/");
        self.nodes
            .range(prefix.clone()..)
            .map(|(key, _)| key)
            .take_while(|key| key.starts_with(&prefix))
            // A grandchild's key has more segments after the id.
            .filter(|key| !key[prefix.len()..].contains('/'))
            .filter_map(|key| key.parse::<Address>().ok())
            .collect()
    }
}

/// "Same value, no change": like `==`, but floats compare by bits, so a
/// re-set NaN is not a change and `0.0 -> -0.0` is.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::F64(x), Value::F64(y)) => x.to_bits() == y.to_bits(),
        (Value::List(x), Value::List(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(x, y)| same(x, y))
        }
        (Value::Map(x), Value::Map(y)) => {
            x.len() == y.len()
                && x.iter()
                    .zip(y)
                    .all(|((kx, vx), (ky, vy))| kx == ky && same(vx, vy))
        }
        _ => a == b,
    }
}
