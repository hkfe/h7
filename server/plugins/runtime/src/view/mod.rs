//! The server-side view trees (0.5 design 6.4, 6.5, ported). Each open
//! surface of a plugin keeps the tree its `Render` last made ([`Views`]);
//! every client draws the same view (spec 9.3), so there is one tree per
//! surface. A new tree is compared with the old one ([`diff`]) and only
//! the difference goes out, as ops ([`Change`]).
//!
//! The diff is a shallow prop diff per node and a keyed child diff:
//! children are matched by `Key` (unkeyed ones by their place among the
//! unkeyed), the children kept in the longest run already in order stay
//! where they are, and only the rest move. A node whose component or key
//! changed is replaced whole.
//!
//! Recomputes are limited per plugin VM ([`RecomputeLimit`]): above 120
//! a second, changes wait for the next frame (33 ms) and go together.

pub mod wire;

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

use serde_json::Value;

pub use wire::{MAX_DEPTH, Node, NodeError, Op, OpError, apply, apply_op};

/// How many recomputes one plugin VM gets per second before changes
/// coalesce (0.5 design 6.4).
pub const RECOMPUTES_PER_SECOND: usize = 120;

/// The frame window changes over the limit wait for (0.5 design 6.4).
pub const FRAME: Duration = Duration::from_millis(33);

/// The ops that turn `old` into `new`, in order: applying them to `old`
/// with [`apply`] gives `new`. A prop set to `null` counts as no prop.
pub fn diff(old: &Node, new: &Node) -> Vec<Op> {
    let mut ops = Vec::new();
    diff_node(old, new, &mut Vec::new(), &mut ops);
    ops
}

fn diff_node(old: &Node, new: &Node, path: &mut Vec<u32>, ops: &mut Vec<Op>) {
    if old.t != new.t || old.k != new.k {
        ops.push(Op::Replace {
            path: path.clone(),
            node: new.clone(),
        });
        return;
    }
    let props = diff_props(&old.p, &new.p);
    if !props.is_empty() {
        ops.push(Op::Set {
            path: path.clone(),
            props,
        });
    }
    diff_children(&old.c, &new.c, path, ops);
}

/// The props to set to turn `old` into `new`: `null` for one to drop.
fn diff_props(
    old: &BTreeMap<String, Value>,
    new: &BTreeMap<String, Value>,
) -> BTreeMap<String, Value> {
    let mut set = BTreeMap::new();
    for (name, value) in new {
        if !value.is_null() && old.get(name) != Some(value) {
            set.insert(name.clone(), value.clone());
        }
    }
    for (name, value) in old {
        if !value.is_null() && new.get(name).is_none_or(Value::is_null) {
            set.insert(name.clone(), Value::Null);
        }
    }
    set
}

/// What matches a child with one of the other tree: its key, or for an
/// unkeyed child its place among the unkeyed ones.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Ident<'a> {
    Key(&'a str),
    Unkeyed(usize),
}

/// Each child's [`Ident`]; `None` for a key an earlier sibling has, as
/// such a child cannot be matched.
fn idents(children: &[Node]) -> Vec<Option<Ident<'_>>> {
    let mut keys = HashSet::new();
    let mut unkeyed = 0;
    children
        .iter()
        .map(|child| match &child.k {
            Some(key) => keys.insert(key.as_str()).then_some(Ident::Key(key)),
            None => {
                unkeyed += 1;
                Some(Ident::Unkeyed(unkeyed - 1))
            }
        })
        .collect()
}

fn index(i: usize) -> u32 {
    u32::try_from(i).unwrap_or(u32::MAX)
}

fn child_path(path: &[u32], i: usize) -> Vec<u32> {
    let mut child = path.to_vec();
    child.push(index(i));
    child
}

/// Removes the old children with no match, moves the kept ones outside
/// the longest run in order, inserts the new ones, then diffs each kept
/// child at its new index.
fn diff_children(old: &[Node], new: &[Node], path: &mut Vec<u32>, ops: &mut Vec<Op>) {
    let wanted: HashMap<Ident, usize> = idents(new)
        .into_iter()
        .enumerate()
        .filter_map(|(i, id)| Some((id?, i)))
        .collect();
    // For each old child, its index in `new` if it is kept.
    let target: Vec<Option<usize>> = idents(old)
        .into_iter()
        .map(|id| id.and_then(|id| wanted.get(&id).copied()))
        .collect();
    // For each new child, the old child it keeps.
    let mut source = vec![None; new.len()];
    for (j, i) in target.iter().enumerate() {
        if let Some(i) = *i {
            source[i] = Some(j);
        }
    }
    for j in (0..old.len()).rev() {
        if target[j].is_none() {
            ops.push(Op::Remove {
                path: child_path(path, j),
            });
        }
    }
    // The kept children as they are now, by their index in `new`.
    let now: Vec<usize> = target.iter().flatten().copied().collect();
    if now.is_sorted_by(|a, b| a < b) {
        // The kept children are in order: only inserts are needed. Going
        // up, each new child goes at its own index, as all before it are
        // in place.
        for (i, child) in new.iter().enumerate() {
            if source[i].is_none() {
                ops.push(Op::Insert {
                    path: path.clone(),
                    index: index(i),
                    node: child.clone(),
                });
            }
        }
    } else {
        reorder(&now, new, &source, path, ops);
    }
    for (i, child) in new.iter().enumerate() {
        if let Some(j) = source[i] {
            path.push(index(i));
            diff_node(&old[j], child, path, ops);
            path.pop();
        }
    }
}

/// Moves the kept children outside the longest run and inserts the new
/// ones. `now` is the kept children in their old order, by index in `new`.
///
/// From the last child back, each goes just before the next one, which
/// is in place already. Every child has a fixed slot in the final order
/// of all slots, so a child's index is a count of the filled slots
/// before it, kept in a Fenwick tree: O(n log n) in all.
fn reorder(now: &[usize], new: &[Node], source: &[Option<usize>], path: &[u32], ops: &mut Vec<Op>) {
    let mut stays = vec![false; new.len()];
    for at in longest_increasing(now) {
        stays[now[at]] = true;
    }
    let mut old_at = vec![0; new.len()];
    for (at, &i) in now.iter().enumerate() {
        old_at[i] = at;
    }
    // A kept child in its old place is slot (old index, 1, 0). A child
    // placed before the next one that stays, at old index `p` (or the
    // end), is slot (p, 0, new index): after the old children before
    // `p`, before `p` itself, in new order.
    let mut placed = vec![(0, 0, 0); new.len()];
    let mut next = now.len();
    for i in (0..new.len()).rev() {
        placed[i] = if stays[i] {
            next = old_at[i];
            (next, 1, 0)
        } else {
            (next, 0, i)
        };
    }
    let mut slots: Vec<(usize, u8, usize)> = (0..now.len()).map(|p| (p, 1, 0)).collect();
    slots.extend(placed.iter().copied().filter(|s| s.1 == 0));
    slots.sort_unstable();
    let rank = |slot: (usize, u8, usize)| slots.partition_point(|&s| s < slot);
    let mut filled = Fenwick::new(slots.len());
    for p in 0..now.len() {
        filled.add(rank((p, 1, 0)), 1);
    }
    for i in (0..new.len()).rev() {
        let anchor = match placed.get(i + 1) {
            Some(&slot) => filled.before(rank(slot)),
            None => filled.before(slots.len()),
        };
        match source[i] {
            None => {
                ops.push(Op::Insert {
                    path: path.to_vec(),
                    index: index(anchor),
                    node: new[i].clone(),
                });
                filled.add(rank(placed[i]), 1);
            }
            Some(_) if stays[i] => {}
            Some(_) => {
                let old_slot = rank((old_at[i], 1, 0));
                let from = filled.before(old_slot);
                let to = if from < anchor { anchor - 1 } else { anchor };
                if from != to {
                    ops.push(Op::Move {
                        path: path.to_vec(),
                        from: index(from),
                        to: index(to),
                    });
                }
                filled.add(old_slot, -1);
                filled.add(rank(placed[i]), 1);
            }
        }
    }
}

/// Counts of filled slots, with prefix sums in O(log n).
struct Fenwick(Vec<isize>);

impl Fenwick {
    fn new(len: usize) -> Self {
        Fenwick(vec![0; len + 1])
    }

    fn add(&mut self, slot: usize, by: isize) {
        let mut i = slot + 1;
        while i < self.0.len() {
            self.0[i] += by;
            i += i & i.wrapping_neg();
        }
    }

    /// The number of filled slots before `slot`.
    fn before(&self, slot: usize) -> usize {
        let mut sum = 0;
        let mut i = slot;
        while i > 0 {
            sum += self.0[i];
            i -= i & i.wrapping_neg();
        }
        usize::try_from(sum).unwrap_or(0)
    }
}

/// The positions of a longest strictly increasing run in `xs`.
fn longest_increasing(xs: &[usize]) -> Vec<usize> {
    // tails[l]: the position of the smallest last item of a run of l + 1.
    let mut tails: Vec<usize> = Vec::new();
    let mut before = vec![None; xs.len()];
    for (at, &x) in xs.iter().enumerate() {
        let l = tails.partition_point(|&t| xs[t] < x);
        if l > 0 {
            before[at] = Some(tails[l - 1]);
        }
        if l == tails.len() {
            tails.push(at);
        } else {
            tails[l] = at;
        }
    }
    let mut run = Vec::with_capacity(tails.len());
    let mut at = tails.last().copied();
    while let Some(i) = at {
        run.push(i);
        at = before[i];
    }
    run.reverse();
    run
}

/// What changed on a surface after a render (the plugin actor turns it
/// into a tree update).
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    /// The surface had no tree: the whole new tree.
    Mount(Node),
    /// The tree changed: these ops turn the old tree into the new one.
    Patch(Vec<Op>),
    /// The surface rendered nothing: take it down.
    Unmount,
}

/// The last tree drawn on each surface. Every client draws the same view
/// (spec 9.3), so there is one tree per surface, not one per window.
#[derive(Debug, Default)]
pub struct Views {
    trees: BTreeMap<String, Node>,
}

impl Views {
    pub fn new() -> Views {
        Views::default()
    }

    /// Records `tree` for `surface` (`None`: the surface went away) and
    /// says what changed, or `None` when nothing did. The tree kept is
    /// always the one given, even when it differs from the last only in
    /// `null` props (which count as no prop, so no change goes out).
    pub fn render(&mut self, surface: &str, tree: Option<Node>) -> Option<Change> {
        match (self.trees.remove(surface), tree) {
            (None, None) => None,
            (Some(_), None) => Some(Change::Unmount),
            (None, Some(new)) => {
                self.trees.insert(surface.to_string(), new.clone());
                Some(Change::Mount(new))
            }
            (Some(old), Some(new)) => {
                let ops = diff(&old, &new);
                self.trees.insert(surface.to_string(), new);
                (!ops.is_empty()).then_some(Change::Patch(ops))
            }
        }
    }

    /// The tree `surface` shows (what a client that joins late draws).
    pub fn tree(&self, surface: &str) -> Option<&Node> {
        self.trees.get(surface)
    }

    /// The surfaces with a tree, in name order.
    pub fn surfaces(&self) -> Vec<String> {
        self.trees.keys().cloned().collect()
    }

    /// Forgets every surface (the VM stopped) and names the ones it had,
    /// in name order.
    pub fn clear(&mut self) -> Vec<String> {
        std::mem::take(&mut self.trees).into_keys().collect()
    }
}

/// When a recompute asked for may run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recompute {
    /// Now.
    Now,
    /// At the next frame: run it then, when [`RecomputeLimit::due`] says.
    At(Instant),
    /// With the one already waiting for its frame.
    Queued,
}

/// The recompute limit of one plugin VM (0.5 design 6.4).
#[derive(Debug, Default)]
pub struct RecomputeLimit {
    /// When the recomputes of the last second ran.
    ran: VecDeque<Instant>,
    /// When the recompute waiting for its frame runs.
    waiting: Option<Instant>,
}

impl RecomputeLimit {
    /// A change wants a recompute at `now`.
    pub fn request(&mut self, now: Instant) -> Recompute {
        if self.waiting.is_some() {
            return Recompute::Queued;
        }
        self.forget(now);
        if self.ran.len() < RECOMPUTES_PER_SECOND {
            self.ran.push_back(now);
            return Recompute::Now;
        }
        let at = now + FRAME;
        self.waiting = Some(at);
        Recompute::At(at)
    }

    /// Whether the recompute waiting for its frame is due at `now`; if
    /// it is, it counts as run.
    pub fn due(&mut self, now: Instant) -> bool {
        match self.waiting {
            Some(at) if at <= now => {
                self.waiting = None;
                self.forget(now);
                self.ran.push_back(now);
                true
            }
            _ => false,
        }
    }

    /// Drops the recomputes older than a second.
    fn forget(&mut self, now: Instant) {
        while self
            .ran
            .front()
            .is_some_and(|&t| now.saturating_duration_since(t) >= Duration::from_secs(1))
        {
            self.ran.pop_front();
        }
    }
}
