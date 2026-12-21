//! The server-side view trees (design spec 6.4, 6.5). Each open surface
//! of a plugin keeps, per window, the tree its `Render` last made
//! ([`Views`]). A new tree is compared with the old one ([`diff`]) and
//! only the difference goes to the client, as `view.patch` ops.
//!
//! The diff is a shallow prop diff per node and a keyed child diff:
//! children are matched by `Key` (unkeyed ones by their place among the
//! unkeyed), the children kept in the longest run already in order stay
//! where they are, and only the rest move. A node whose component or key
//! changed is replaced whole.
//!
//! Recomputes are limited per plugin VM ([`RecomputeLimit`]): above 120
//! a second, changes wait for the next frame (33 ms) and go together.

mod wire;

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

use serde_json::Value;

pub use wire::{Node, Op, OpError, apply};

/// How many recomputes one plugin VM gets per second before changes
/// coalesce (spec 6.4).
pub const RECOMPUTES_PER_SECOND: usize = 120;

/// The frame window changes over the limit wait for (spec 6.4).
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
    // The children as they are now, by their index in `new`.
    let mut now: Vec<usize> = target.iter().flatten().copied().collect();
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
        let mut stays = vec![false; new.len()];
        for at in longest_increasing(&now) {
            stays[now[at]] = true;
        }
        // From the last child back: each goes just before the next one,
        // which is in place already.
        for i in (0..new.len()).rev() {
            let anchor = if i + 1 < new.len() {
                now.iter().position(|&n| n == i + 1).unwrap_or(now.len())
            } else {
                now.len()
            };
            match source[i] {
                None => {
                    ops.push(Op::Insert {
                        path: path.clone(),
                        index: index(anchor),
                        node: new[i].clone(),
                    });
                    now.insert(anchor, i);
                }
                Some(_) if stays[i] => {}
                Some(_) => {
                    let from = now.iter().position(|&n| n == i).unwrap_or(anchor);
                    let to = if from < anchor { anchor - 1 } else { anchor };
                    if from != to {
                        ops.push(Op::Move {
                            path: path.clone(),
                            from: index(from),
                            to: index(to),
                        });
                        now.remove(from);
                        now.insert(to, i);
                    }
                }
            }
        }
    }
    for (i, child) in new.iter().enumerate() {
        if let Some(j) = source[i] {
            path.push(index(i));
            diff_node(&old[j], child, path, ops);
            path.pop();
        }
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

/// What the client is to be sent after a render.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    /// The view was not shown: send the whole tree (`view.mount`).
    Mount(Node),
    /// The view changed: send these ops (`view.patch`).
    Patch(Vec<Op>),
    /// The view rendered nothing: take it down (`view.unmount`).
    Unmount,
}

/// The trees of the views shown, per (view, window): each window renders
/// its own tree (spec 6.1).
#[derive(Debug, Default)]
pub struct Views {
    trees: HashMap<(String, u64), Node>,
}

impl Views {
    /// Keeps `tree` as what `view` shows in `window` (`None`: nothing),
    /// and says what to send for it; `None` when nothing changed.
    pub fn render(&mut self, view: &str, window: u64, tree: Option<Node>) -> Option<Change> {
        let at = (view.to_string(), window);
        match (self.trees.remove(&at), tree) {
            (None, None) => None,
            (Some(_), None) => Some(Change::Unmount),
            (None, Some(tree)) => {
                self.trees.insert(at, tree.clone());
                Some(Change::Mount(tree))
            }
            (Some(old), Some(tree)) => {
                let ops = diff(&old, &tree);
                self.trees.insert(at, tree);
                (!ops.is_empty()).then_some(Change::Patch(ops))
            }
        }
    }

    /// The tree `view` shows in `window` (what a `view.resync` sends).
    pub fn tree(&self, view: &str, window: u64) -> Option<&Node> {
        self.trees.get(&(view.to_string(), window))
    }

    /// Forgets every tree of `window`, and names their views.
    pub fn close_window(&mut self, window: u64) -> Vec<String> {
        let mut gone = Vec::new();
        self.trees.retain(|(view, w), _| {
            if *w == window {
                gone.push(view.clone());
            }
            *w != window
        });
        gone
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

/// The recompute limit of one plugin VM (spec 6.4).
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
