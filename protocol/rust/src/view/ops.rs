//! Patch ops: how a mounted view changes (`view.patch`).
//!
//! A `path` names a node by child indices from the root: `[]` is the
//! root, `[1, 4]` the root's second child's fifth child. The ops of one
//! patch apply in order, each to the tree the one before it left.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::Node;

/// One change to a view's tree.
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "ViewOp"))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    /// Sets props of the node at `path`; the others stay. A `null`
    /// removes a prop.
    Set {
        path: Vec<u32>,
        #[cfg_attr(test, ts(type = "Record<string, unknown>"))]
        props: BTreeMap<String, Value>,
    },
    /// Inserts `node` among the children of the node at `path`, at
    /// `index` (at most the number of children).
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

/// Why an op does not fit the tree: the client asks `view.resync`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpError {
    /// No node at `path`.
    NoNode { path: Vec<u32> },
    /// `index` is past the `len` children of the node at `path`.
    BadIndex {
        path: Vec<u32>,
        index: u32,
        len: usize,
    },
    /// The root cannot be removed (the view is unmounted instead).
    Root,
    /// A patch's `surface` is of another kind than the view's (a segment
    /// made a float): a new kind needs a new mount.
    SurfaceKind,
}

impl fmt::Display for OpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OpError::NoNode { path } => write!(f, "no node at {path:?}"),
            OpError::BadIndex { path, index, len } => {
                write!(f, "index {index} past the {len} children at {path:?}")
            }
            OpError::Root => f.write_str("the root cannot be removed"),
            OpError::SurfaceKind => {
                f.write_str("a patch cannot change the surface's kind: mount the view again")
            }
        }
    }
}

impl std::error::Error for OpError {}

impl Op {
    /// Whether this op may change which node `path` names: it inserts or
    /// removes a node at or before a step of `path`, moves one across a
    /// step, or replaces a node on it. A `set` never does, nor a move of
    /// a child to where it is.
    pub fn moves(&self, path: &[u32]) -> bool {
        // Whether `path` goes through a child of the node at `parent`
        // whose index is in `low..=high`.
        let through = |parent: &[u32], low: u32, high: u32| {
            path.len() > parent.len()
                && path.starts_with(parent)
                && (low..=high).contains(&path[parent.len()])
        };
        match self {
            Op::Set { .. } => false,
            Op::Insert {
                path: parent,
                index,
                ..
            } => through(parent, *index, u32::MAX),
            Op::Remove { path: removed } => match removed.split_last() {
                Some((last, parent)) => through(parent, *last, u32::MAX),
                None => true,
            },
            Op::Move {
                path: parent,
                from,
                to,
            } => from != to && through(parent, *from.min(to), *from.max(to)),
            Op::Replace { path: replaced, .. } => path.starts_with(replaced),
        }
    }
}

fn node_at<'a>(tree: &'a mut Node, path: &[u32]) -> Result<&'a mut Node, OpError> {
    let mut node = tree;
    for &i in path {
        node = node.c.get_mut(i as usize).ok_or_else(|| OpError::NoNode {
            path: path.to_vec(),
        })?;
    }
    Ok(node)
}

fn check_index(path: &[u32], index: u32, len: usize) -> Result<usize, OpError> {
    let at = index as usize;
    if at > len {
        return Err(OpError::BadIndex {
            path: path.to_vec(),
            index,
            len,
        });
    }
    Ok(at)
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
            let at = check_index(path, *index, parent.c.len())?;
            parent.c.insert(at, node.clone());
        }
        Op::Remove { path } => {
            let (last, parent_path) = path.split_last().ok_or(OpError::Root)?;
            let parent = node_at(tree, parent_path)?;
            if (*last as usize) >= parent.c.len() {
                return Err(OpError::NoNode { path: path.clone() });
            }
            parent.c.remove(*last as usize);
        }
        Op::Move { path, from, to } => {
            let parent = node_at(tree, path)?;
            let len = parent.c.len();
            if (*from as usize) >= len {
                return Err(OpError::BadIndex {
                    path: path.clone(),
                    index: *from,
                    len,
                });
            }
            if (*to as usize) >= len {
                return Err(OpError::BadIndex {
                    path: path.clone(),
                    index: *to,
                    len,
                });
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

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn text(key: &str) -> Node {
        Node::new("Text").key(key).prop("text", json!(key))
    }

    fn keys(node: &Node) -> Vec<&str> {
        node.c.iter().filter_map(|c| c.k.as_deref()).collect()
    }

    fn list() -> Node {
        Node::new("Column")
            .child(Node::new("Row").child(text("a")).child(text("b")))
            .child(
                Node::new("List")
                    .child(text("x"))
                    .child(text("y"))
                    .child(text("z")),
            )
    }

    #[test]
    fn set_merges_props_and_null_removes_one() {
        let mut tree = list();
        let props = [
            ("text".to_string(), json!("A")),
            ("bold".to_string(), json!(true)),
        ];
        apply(
            &mut tree,
            &Op::Set {
                path: vec![0, 0],
                props: props.into(),
            },
        )
        .unwrap();
        assert_eq!(tree.c[0].c[0].p["text"], json!("A"));
        assert_eq!(tree.c[0].c[0].p["bold"], json!(true));
        let unset = [("bold".to_string(), Value::Null)];
        apply(
            &mut tree,
            &Op::Set {
                path: vec![0, 0],
                props: unset.into(),
            },
        )
        .unwrap();
        assert!(!tree.c[0].c[0].p.contains_key("bold"));
        assert_eq!(tree.c[0].c[0].p["text"], json!("A"));
    }

    #[test]
    fn set_on_the_root() {
        let mut tree = list();
        let props = [("gap".to_string(), json!(1))];
        apply(
            &mut tree,
            &Op::Set {
                path: vec![],
                props: props.into(),
            },
        )
        .unwrap();
        assert_eq!(tree.p["gap"], json!(1));
    }

    #[test]
    fn insert_at_the_start_middle_and_end() {
        let mut tree = list();
        for (index, key) in [(0, "w"), (2, "m"), (5, "end")] {
            let op = Op::Insert {
                path: vec![1],
                index,
                node: text(key),
            };
            apply(&mut tree, &op).unwrap();
        }
        assert_eq!(keys(&tree.c[1]), ["w", "x", "m", "y", "z", "end"]);
    }

    #[test]
    fn insert_past_the_end_is_refused() {
        let mut tree = list();
        let before = tree.clone();
        let op = Op::Insert {
            path: vec![1],
            index: 4,
            node: text("q"),
        };
        assert_eq!(
            apply(&mut tree, &op),
            Err(OpError::BadIndex {
                path: vec![1],
                index: 4,
                len: 3
            })
        );
        assert_eq!(tree, before);
    }

    #[test]
    fn remove_a_child_but_never_the_root() {
        let mut tree = list();
        apply(&mut tree, &Op::Remove { path: vec![1, 1] }).unwrap();
        assert_eq!(keys(&tree.c[1]), ["x", "z"]);
        assert_eq!(
            apply(&mut tree, &Op::Remove { path: vec![] }),
            Err(OpError::Root)
        );
        assert_eq!(
            apply(&mut tree, &Op::Remove { path: vec![1, 2] }),
            Err(OpError::NoNode { path: vec![1, 2] })
        );
    }

    #[test]
    fn move_puts_the_child_at_its_new_index() {
        let mut tree = list();
        apply(
            &mut tree,
            &Op::Move {
                path: vec![1],
                from: 2,
                to: 0,
            },
        )
        .unwrap();
        assert_eq!(keys(&tree.c[1]), ["z", "x", "y"]);
        apply(
            &mut tree,
            &Op::Move {
                path: vec![1],
                from: 0,
                to: 2,
            },
        )
        .unwrap();
        assert_eq!(keys(&tree.c[1]), ["x", "y", "z"]);
        let before = tree.clone();
        assert!(
            apply(
                &mut tree,
                &Op::Move {
                    path: vec![1],
                    from: 3,
                    to: 0
                }
            )
            .is_err()
        );
        assert!(
            apply(
                &mut tree,
                &Op::Move {
                    path: vec![1],
                    from: 0,
                    to: 3
                }
            )
            .is_err()
        );
        assert_eq!(tree, before);
    }

    #[test]
    fn replace_a_subtree_or_the_root() {
        let mut tree = list();
        apply(
            &mut tree,
            &Op::Replace {
                path: vec![0],
                node: text("r"),
            },
        )
        .unwrap();
        assert_eq!(tree.c[0], text("r"));
        apply(
            &mut tree,
            &Op::Replace {
                path: vec![],
                node: text("root"),
            },
        )
        .unwrap();
        assert_eq!(tree, text("root"));
    }

    #[test]
    fn a_missing_path_is_refused() {
        let mut tree = list();
        let props = [("text".to_string(), json!("?"))];
        assert_eq!(
            apply(
                &mut tree,
                &Op::Set {
                    path: vec![0, 5],
                    props: props.into()
                }
            ),
            Err(OpError::NoNode { path: vec![0, 5] })
        );
        assert!(
            apply(
                &mut tree,
                &Op::Replace {
                    path: vec![9],
                    node: text("q")
                }
            )
            .is_err()
        );
        assert!(OpError::Root.to_string().contains("root"));
    }

    #[test]
    fn the_spec_patch_applies_in_order() {
        // §6.5's example: each op sees the tree the one before left.
        let mut tree = Node::new("Column")
            .child(
                Node::new("Row")
                    .child(text("a"))
                    .child(text("b"))
                    .child(text("c")),
            )
            .child(
                Node::new("List")
                    .child(text("0"))
                    .child(text("1"))
                    .child(text("2"))
                    .child(text("3")),
            );
        let ops = [
            Op::Set {
                path: vec![0, 2],
                props: [("text".to_string(), json!("main ●3"))].into(),
            },
            Op::Insert {
                path: vec![1],
                index: 4,
                node: text("4"),
            },
            Op::Remove { path: vec![1, 4] },
            Op::Move {
                path: vec![1],
                from: 2,
                to: 0,
            },
            Op::Replace {
                path: vec![0],
                node: text("bar"),
            },
        ];
        for op in &ops {
            apply(&mut tree, op).unwrap();
        }
        assert_eq!(tree.c[0], text("bar"));
        assert_eq!(keys(&tree.c[1]), ["2", "0", "1", "3"]);
    }
}
