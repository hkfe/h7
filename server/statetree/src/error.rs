//! Typed state-tree errors. Plan 11's registry imports `CODES`.

use h7_errors::codes;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TreeError {
    #[error("no node type for {0}")]
    UnknownType(String),
    #[error("node type {ty} has no property {prop}")]
    UnknownProp { ty: String, prop: String },
    #[error("property {ty}.{prop} holds {want}, not {got}")]
    WrongKind {
        ty: String,
        prop: String,
        want: &'static str,
        got: &'static str,
    },
    #[error("two node types use the address kind {0}")]
    DuplicateKind(String),
    #[error("{0} is not an ephemeral node, so only its log may change it")]
    NotEphemeral(String),
    #[error("the state tree checkpoint is damaged: {0}")]
    BadCheckpoint(String),
    #[error("state tree checkpoint version {0} is not known to this build")]
    CheckpointVersion(u32),
    #[error("reading the log failed: {0}")]
    Source(String),
    #[error("the replicator stopped")]
    Stopped,
    #[error("a deriver failed: {0}")]
    Deriver(String),
}

impl TreeError {
    pub const CODES: [&'static str; 10] = [
        codes::TREE_UNKNOWN_TYPE.as_str(),
        codes::TREE_UNKNOWN_PROP.as_str(),
        codes::TREE_WRONG_KIND.as_str(),
        codes::TREE_DUPLICATE_KIND.as_str(),
        codes::TREE_NOT_EPHEMERAL.as_str(),
        codes::TREE_BAD_CHECKPOINT.as_str(),
        codes::TREE_CHECKPOINT_VERSION.as_str(),
        codes::TREE_SOURCE.as_str(),
        codes::TREE_STOPPED.as_str(),
        codes::TREE_DERIVER.as_str(),
    ];

    pub fn code(&self) -> &'static str {
        match self {
            TreeError::UnknownType(_) => Self::CODES[0],
            TreeError::UnknownProp { .. } => Self::CODES[1],
            TreeError::WrongKind { .. } => Self::CODES[2],
            TreeError::DuplicateKind(_) => Self::CODES[3],
            TreeError::NotEphemeral(_) => Self::CODES[4],
            TreeError::BadCheckpoint(_) => Self::CODES[5],
            TreeError::CheckpointVersion(_) => Self::CODES[6],
            TreeError::Source(_) => Self::CODES[7],
            TreeError::Stopped => Self::CODES[8],
            TreeError::Deriver(_) => Self::CODES[9],
        }
    }

    pub fn next_step(&self) -> &'static str {
        match self {
            TreeError::UnknownType(_)
            | TreeError::UnknownProp { .. }
            | TreeError::WrongKind { .. } => {
                "a deriver wrote something the schema does not declare: fix the deriver or server/services/schema/tree.toml"
            }
            TreeError::DuplicateKind(_) => "give every node type in the schema its own path kind",
            TreeError::NotEphemeral(_) => {
                "append an entry to the owner's log; the replicator derives the change"
            }
            TreeError::BadCheckpoint(_) | TreeError::CheckpointVersion(_) => {
                "nothing to do: the tree rebuilds itself from the logs"
            }
            TreeError::Source(_) => "it retries with backoff; check server.log if it keeps failing",
            TreeError::Stopped => "restart the server",
            TreeError::Deriver(_) => {
                "a deriver bug: the entry's changes were skipped; fix the deriver and bump its rules"
            }
        }
    }
}
