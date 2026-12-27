//! The view node wire form clients draw (spec 9.3): a [`Node`] is
//! `{"t", "k"?, "p", "c"}` ([`Node::to_json`], [`Node::from_json`]), with
//! snake_case prop names. [`Op`] and [`apply`] are the patch ops the
//! differ makes and their meaning on a tree.
//!
//! A tree is at most [`MAX_DEPTH`] nodes deep: [`Node::from_json`]
//! refuses a deeper one. The other functions here and the differ recurse
//! once per level, so code that builds a [`Node`] by hand must keep to
//! the same limit.

use std::collections::BTreeMap;
use std::fmt;

use serde_json::Value;

/// How deep a view tree may be, the root counting as 1. Deeper trees
/// would overflow the stack of the recursive walks here.
pub const MAX_DEPTH: usize = 256;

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

    /// The wire form clients draw: `{"t", "k"?, "p", "c"}`. `k` is there
    /// only when the node has a key; `p` and `c` always are.
    pub fn to_json(&self) -> Value {
        let mut m = serde_json::Map::new();
        m.insert("t".into(), self.t.clone().into());
        if let Some(k) = &self.k {
            m.insert("k".into(), k.clone().into());
        }
        m.insert(
            "p".into(),
            Value::Object(self.p.clone().into_iter().collect()),
        );
        m.insert(
            "c".into(),
            self.c.iter().map(Node::to_json).collect::<Vec<_>>().into(),
        );
        Value::Object(m)
    }

    /// Reads the wire form back: an object with a string `t`, and `k` (a
    /// string or `null`), `p` (an object) and `c` (a list of nodes) when
    /// present. A tree deeper than [`MAX_DEPTH`] is an error.
    pub fn from_json(v: &Value) -> Result<Node, NodeError> {
        Node::from_json_at(v, 1)
    }

    fn from_json_at(v: &Value, depth: usize) -> Result<Node, NodeError> {
        if depth > MAX_DEPTH {
            return Err(NodeError::TooDeep);
        }
        let o = v.as_object().ok_or(NodeError::NotObject)?;
        let t = o
            .get("t")
            .and_then(Value::as_str)
            .ok_or(NodeError::BadComponent)?;
        let k = match o.get("k") {
            None | Some(Value::Null) => None,
            Some(Value::String(k)) => Some(k.clone()),
            Some(_) => return Err(NodeError::BadKey),
        };
        let p = match o.get("p") {
            Some(Value::Object(p)) => p.clone().into_iter().collect(),
            None => BTreeMap::new(),
            Some(_) => return Err(NodeError::BadProps),
        };
        let c = match o.get("c") {
            Some(Value::Array(c)) => c
                .iter()
                .map(|child| Node::from_json_at(child, depth + 1))
                .collect::<Result<_, _>>()?,
            None => Vec::new(),
            Some(_) => return Err(NodeError::BadChildren),
        };
        Ok(Node {
            t: t.to_string(),
            k,
            p,
            c,
        })
    }
}

/// Why [`Node::from_json`] refused a value. The text of each names the
/// rule the value broke.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum NodeError {
    /// The value (or one of its children) is not an object.
    #[error("a view node is an object")]
    NotObject,
    /// `t` is missing or not a string.
    #[error("a view node needs a string t")]
    BadComponent,
    /// `k` is there, not `null` and not a string.
    #[error("a view node's k is a string")]
    BadKey,
    /// `p` is there and not an object.
    #[error("a view node's p is an object")]
    BadProps,
    /// `c` is there and not a list.
    #[error("a view node's c is a list")]
    BadChildren,
    /// The tree is deeper than [`MAX_DEPTH`].
    #[error("a view node is nested deeper than {MAX_DEPTH}")]
    TooDeep,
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

/// Applies the ops of one patch to `tree`, in order, each to the tree
/// the one before it left. All or nothing: if any op does not fit, the
/// tree is as it was and the error is that op's.
pub fn apply(tree: &mut Node, ops: &[Op]) -> Result<(), OpError> {
    match ops {
        [] => Ok(()),
        [op] => apply_op(tree, op),
        _ => {
            let mut next = tree.clone();
            for op in ops {
                apply_op(&mut next, op)?;
            }
            *tree = next;
            Ok(())
        }
    }
}

/// Applies one `op` to `tree`. On an error the tree is as it was.
pub fn apply_op(tree: &mut Node, op: &Op) -> Result<(), OpError> {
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
