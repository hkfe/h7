//! `h7://<owner>/<node>/<kind>/<id>[/<kind>/<id>...]` actor addresses
//! (spec section 4).

use std::fmt;
use std::str::FromStr;

pub const SCHEME: &str = "h7://";

/// Longest owner, node, kind or id segment, in bytes.
pub const MAX_SEGMENT: usize = 128;

/// The reserved path kind: patterns use `node/<n>/...` for a node scope.
pub const NODE_KIND: &str = "node";

/// Where an actor lives: an owner, its home node, and a path of
/// `(kind, id)` pairs below the node. An empty path names the node itself.
/// Every value is valid, so `Display` and `FromStr` round-trip. The fields
/// are private so the representation can change (shared segments) without
/// an API change.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Address {
    owner: String,
    node: String,
    path: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AddressError {
    #[error("an address starts with h7://")]
    Scheme,
    #[error("an address needs an owner and a node")]
    MissingNode,
    #[error("an address path is kind/id pairs")]
    OddPath,
    #[error("the path kind \"node\" is reserved")]
    NodeKind,
    #[error("bad address segment {0:?}: use 1 to 128 of A-Z a-z 0-9 - _ . ~, not . or ..")]
    Segment(String),
}

/// One owner, node, kind or id: 1 to 128 of `A-Z a-z 0-9 - _ . ~`, and
/// not `.` or `..`, so a segment used as a file or store path name
/// cannot traverse.
pub(crate) fn check_segment(seg: &str) -> Result<(), AddressError> {
    let ok = !seg.is_empty()
        && seg != "."
        && seg != ".."
        && seg.len() <= MAX_SEGMENT
        && seg
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.' | b'~'));
    if ok {
        Ok(())
    } else {
        Err(AddressError::Segment(seg.to_owned()))
    }
}

impl Address {
    /// The address of a node.
    pub fn new(owner: &str, node: &str) -> Result<Address, AddressError> {
        check_segment(owner)?;
        check_segment(node)?;
        Ok(Address {
            owner: owner.to_owned(),
            node: node.to_owned(),
            path: Vec::new(),
        })
    }

    /// This address with one more `(kind, id)` pair.
    pub fn child(&self, kind: &str, id: &str) -> Result<Address, AddressError> {
        check_segment(kind)?;
        check_segment(id)?;
        if kind == NODE_KIND {
            return Err(AddressError::NodeKind);
        }
        let mut child = self.clone();
        child.path.push((kind.to_owned(), id.to_owned()));
        Ok(child)
    }

    /// This address without its last pair; `None` for a node address.
    pub fn parent(&self) -> Option<Address> {
        let mut parent = self.clone();
        parent.path.pop()?;
        Some(parent)
    }

    pub fn owner(&self) -> &str {
        &self.owner
    }

    /// The actor's home (origin) node. A subagent keeps its parent's path
    /// wherever it runs; the directory maps an address to where it is now.
    pub fn node(&self) -> &str {
        &self.node
    }

    /// Number of `(kind, id)` pairs below the node.
    pub fn depth(&self) -> usize {
        self.path.len()
    }

    /// The `(kind, id)` pairs below the node, outermost first.
    pub fn pairs(&self) -> impl ExactSizeIterator<Item = (&str, &str)> {
        self.path
            .iter()
            .map(|(kind, id)| (kind.as_str(), id.as_str()))
    }

    /// The path as flat segments: kind, id, kind, id, ...
    pub fn segments(&self) -> impl Iterator<Item = &str> {
        self.path
            .iter()
            .flat_map(|(kind, id)| [kind.as_str(), id.as_str()])
    }

    /// The last pair's kind (`agent` in `.../thread/42/agent/7`).
    pub fn kind(&self) -> Option<&str> {
        self.path.last().map(|(kind, _)| kind.as_str())
    }

    /// The last pair's id (`7` in `.../thread/42/agent/7`).
    pub fn id(&self) -> Option<&str> {
        self.path.last().map(|(_, id)| id.as_str())
    }

    pub fn is_node(&self) -> bool {
        self.path.is_empty()
    }

    /// The node this address lives on.
    pub fn node_address(&self) -> Address {
        Address {
            owner: self.owner.clone(),
            node: self.node.clone(),
            path: Vec::new(),
        }
    }

    /// True if this is `ancestor` or lives below it.
    pub fn is_within(&self, ancestor: &Address) -> bool {
        self.owner == ancestor.owner
            && self.node == ancestor.node
            && self.path.starts_with(&ancestor.path)
    }
}

impl FromStr for Address {
    type Err = AddressError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let rest = s.strip_prefix(SCHEME).ok_or(AddressError::Scheme)?;
        let segs: Vec<&str> = rest.split('/').collect();
        if segs.len() < 2 {
            return Err(AddressError::MissingNode);
        }
        for seg in &segs {
            check_segment(seg)?;
        }
        let (head, path) = segs.split_at(2);
        if !path.len().is_multiple_of(2) {
            return Err(AddressError::OddPath);
        }
        if path.iter().step_by(2).any(|kind| *kind == NODE_KIND) {
            return Err(AddressError::NodeKind);
        }
        Ok(Address {
            owner: head[0].to_owned(),
            node: head[1].to_owned(),
            path: path
                .as_chunks::<2>()
                .0
                .iter()
                .map(|[kind, id]| ((*kind).to_owned(), (*id).to_owned()))
                .collect(),
        })
    }
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{SCHEME}{}/{}", self.owner, self.node)?;
        for (kind, id) in &self.path {
            write!(f, "/{kind}/{id}")?;
        }
        Ok(())
    }
}

crate::text::serde_via_str!(Address);
