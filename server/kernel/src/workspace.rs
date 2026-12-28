//! Workspace handles: `ws://<owner>/<node>/<name>[@<rev>]` (spec section
//! 14). No rev means the latest. An opaque handle: what a workspace holds
//! and how it is isolated belong to the files service and the Warden.

use std::fmt;
use std::str::FromStr;

use crate::address::check_segment;

pub const WS_SCHEME: &str = "ws://";

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct WorkspaceRef {
    owner: String,
    node: String,
    name: String,
    rev: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WorkspaceError {
    #[error("a workspace handle starts with ws://")]
    Scheme,
    #[error("a workspace handle is ws://owner/node/name[@rev]")]
    Shape,
    #[error("bad workspace segment {0:?}: use 1 to 128 of A-Z a-z 0-9 - _ . ~, not . or ..")]
    Segment(String),
}

fn check(seg: &str) -> Result<(), WorkspaceError> {
    check_segment(seg).map_err(|_| WorkspaceError::Segment(seg.to_owned()))
}

impl WorkspaceRef {
    pub fn new(
        owner: &str,
        node: &str,
        name: &str,
        rev: Option<&str>,
    ) -> Result<WorkspaceRef, WorkspaceError> {
        for seg in [owner, node, name].into_iter().chain(rev) {
            check(seg)?;
        }
        Ok(WorkspaceRef {
            owner: owner.to_owned(),
            node: node.to_owned(),
            name: name.to_owned(),
            rev: rev.map(str::to_owned),
        })
    }

    pub fn owner(&self) -> &str {
        &self.owner
    }

    pub fn node(&self) -> &str {
        &self.node
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn rev(&self) -> Option<&str> {
        self.rev.as_deref()
    }

    /// The same workspace at `rev`.
    pub fn at_rev(&self, rev: &str) -> Result<WorkspaceRef, WorkspaceError> {
        check(rev)?;
        Ok(WorkspaceRef {
            rev: Some(rev.to_owned()),
            ..self.clone()
        })
    }

    /// The same workspace, latest revision.
    pub fn latest(&self) -> WorkspaceRef {
        WorkspaceRef {
            rev: None,
            ..self.clone()
        }
    }
}

impl FromStr for WorkspaceRef {
    type Err = WorkspaceError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let rest = s.strip_prefix(WS_SCHEME).ok_or(WorkspaceError::Scheme)?;
        let parts: Vec<&str> = rest.split('/').collect();
        let [owner, node, last] = parts[..] else {
            return Err(WorkspaceError::Shape);
        };
        match last.split_once('@') {
            Some((name, rev)) => WorkspaceRef::new(owner, node, name, Some(rev)),
            None => WorkspaceRef::new(owner, node, last, None),
        }
    }
}

impl fmt::Display for WorkspaceRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{WS_SCHEME}{}/{}/{}", self.owner, self.node, self.name)?;
        if let Some(rev) = &self.rev {
            write!(f, "@{rev}")?;
        }
        Ok(())
    }
}

crate::text::serde_via_str!(WorkspaceRef);
