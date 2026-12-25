//! `h7://<owner>/<node>/<kind>/<id>[/<kind>/<id>...]` addresses.

use std::fmt;
use std::str::FromStr;

const SCHEME: &str = "h7://";

/// Where a thing lives: an owner, a node, and a path of `(kind, id)`
/// pairs below the node. An empty path names the node itself.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Address {
    pub owner: String,
    pub node: String,
    pub path: Vec<(String, String)>,
}

#[derive(Debug, thiserror::Error)]
pub enum AddressError {
    #[error("bad scheme")]
    Scheme,
    #[error("odd path")]
    OddPath,
    #[error("empty segment")]
    Empty,
}

impl FromStr for Address {
    type Err = AddressError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let rest = s.strip_prefix(SCHEME).ok_or(AddressError::Scheme)?;
        let segments: Vec<&str> = rest.split('/').collect();
        if segments.len() < 2 || segments.iter().any(|seg| seg.is_empty()) {
            return Err(AddressError::Empty);
        }
        let (head, path) = segments.split_at(2);
        if path.len() % 2 != 0 {
            return Err(AddressError::OddPath);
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

impl Address {
    /// This address with one more `(kind, id)` pair.
    pub fn child(&self, kind: &str, id: &str) -> Address {
        let mut child = self.clone();
        child.path.push((kind.to_owned(), id.to_owned()));
        child
    }

    /// This address without its last pair; `None` for a node address.
    pub fn parent(&self) -> Option<Address> {
        let mut parent = self.clone();
        parent.path.pop()?;
        Some(parent)
    }

    /// The path below the node as flat segments: kind, id, kind, id...
    fn segments(&self) -> impl Iterator<Item = &str> {
        self.path
            .iter()
            .flat_map(|(kind, id)| [kind.as_str(), id.as_str()])
    }
}

/// Matches `addr`'s path (below owner/node) against a `/`-separated
/// pattern. A literal matches the same segment, `*` matches any one
/// segment, and `**` matches zero or more segments. So `thread/42/**` is
/// thread 42 and everything under it, `thread/*/agent/7` is agent 7 of any
/// thread, and `**` is everything on the node.
pub fn matches(pattern: &str, addr: &Address) -> bool {
    let pattern: Vec<&str> = if pattern.is_empty() {
        Vec::new()
    } else {
        pattern.split('/').collect()
    };
    let segments: Vec<&str> = addr.segments().collect();
    glob(&pattern, &segments)
}

fn glob(pattern: &[&str], segments: &[&str]) -> bool {
    match pattern.split_first() {
        None => segments.is_empty(),
        Some((&"**", rest)) => (0..=segments.len()).any(|skip| glob(rest, &segments[skip..])),
        Some((&token, rest)) => match segments.split_first() {
            Some((&seg, tail)) => (token == "*" || token == seg) && glob(rest, tail),
            None => false,
        },
    }
}
