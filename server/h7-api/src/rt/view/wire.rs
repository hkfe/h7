//! A local stand-in for the protocol-8 view types of M5.1 (PR #715,
//! `protocol/rust/src/view/{mod,ops}.rs`), which are not on this branch
//! yet: the same [`Node`], [`Op`] and [`apply`], without serde. Once M5.1
//! lands, this file goes and `view.rs` uses `h7_protocol::view` instead.

use std::collections::BTreeMap;
use std::fmt;

use serde_json::Value;

/// One node of a view: a component (`t`), its key among its siblings
/// (`k`), its props (`p`) and its children (`c`).
#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub t: String,
    pub k: Option<String>,
    pub p: BTreeMap<String, Value>,
    pub c: Vec<Node>,
}

impl Node {
    /// A `component` with no key, props or children.
    pub fn new(component: impl Into<String>) -> Node {
        Node {
            t: component.into(),
            k: None,
            p: BTreeMap::new(),
            c: Vec::new(),
        }
    }

    pub fn key(mut self, key: impl Into<String>) -> Node {
        self.k = Some(key.into());
        self
    }

    pub fn prop(mut self, name: impl Into<String>, value: Value) -> Node {
        self.p.insert(name.into(), value);
        self
    }

    pub fn child(mut self, node: Node) -> Node {
        self.c.push(node);
        self
    }
}

/// One change to a view's tree. A `path` names a node by child indices
/// from the root; the ops of one patch apply in order, each to the tree
/// the one before it left.
#[derive(Debug, Clone, PartialEq)]
pub enum Op {
    /// Sets props of the node at `path`; the others stay. A `null`
    /// removes a prop.
    Set {
        path: Vec<u32>,
        props: BTreeMap<String, Value>,
    },
    /// Inserts `node` among the children of the node at `path`, at
    /// `index`.
    Insert {
        path: Vec<u32>,
        index: u32,
        node: Node,
    },
    /// Removes the node at `path` (not the root).
    Remove { path: Vec<u32> },
    /// Moves a child of the node at `path` from `from` to `to`: `to` is
    /// its index once moved.
    Move { path: Vec<u32>, from: u32, to: u32 },
    /// Puts `node` in place of the node at `path` (the root, too).
    Replace { path: Vec<u32>, node: Node },
}

/// Why an op does not fit the tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpError {
    NoNode {
        path: Vec<u32>,
    },
    BadIndex {
        path: Vec<u32>,
        index: u32,
        len: usize,
    },
    Root,
}

impl fmt::Display for OpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OpError::NoNode { path } => write!(f, "no node at {path:?}"),
            OpError::BadIndex { path, index, len } => {
                write!(f, "index {index} past the {len} children at {path:?}")
            }
            OpError::Root => f.write_str("the root cannot be removed"),
        }
    }
}

impl std::error::Error for OpError {}

fn node_at<'a>(tree: &'a mut Node, path: &[u32]) -> Result<&'a mut Node, OpError> {
    let mut node = tree;
    for &i in path {
        node = node.c.get_mut(i as usize).ok_or_else(|| OpError::NoNode {
            path: path.to_vec(),
        })?;
    }
    Ok(node)
}

fn bad_index(path: &[u32], index: u32, len: usize) -> OpError {
    OpError::BadIndex {
        path: path.to_vec(),
        index,
        len,
    }
}

/// Applies `op` to `tree`. On an error the tree is as it was.
pub fn apply(tree: &mut Node, op: &Op) -> Result<(), OpError> {
    match op {
        Op::Set { path, props } => {
            let node = node_at(tree, path)?;
            for (name, value) in props {
                if value.is_null() {
                    node.p.remove(name);
                } else {
                    node.p.insert(name.clone(), value.clone());
                }
            }
        }
        Op::Insert { path, index, node } => {
            let parent = node_at(tree, path)?;
            if *index as usize > parent.c.len() {
                return Err(bad_index(path, *index, parent.c.len()));
            }
            parent.c.insert(*index as usize, node.clone());
        }
        Op::Remove { path } => {
            let (last, parent_path) = path.split_last().ok_or(OpError::Root)?;
            let parent = node_at(tree, parent_path)?;
            if *last as usize >= parent.c.len() {
                return Err(OpError::NoNode { path: path.clone() });
            }
            parent.c.remove(*last as usize);
        }
        Op::Move { path, from, to } => {
            let parent = node_at(tree, path)?;
            let len = parent.c.len();
            for index in [*from, *to] {
                if index as usize >= len {
                    return Err(bad_index(path, index, len));
                }
            }
            let moved = parent.c.remove(*from as usize);
            parent.c.insert(*to as usize, moved);
        }
        Op::Replace { path, node } => {
            *node_at(tree, path)? = node.clone();
        }
    }
    Ok(())
}
