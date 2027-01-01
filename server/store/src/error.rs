//! Every store failure, typed, with a stable code and a next step (spec 10.2).
//! Plan 11 moves the codes into the error registry and adds `miette`.

use std::path::PathBuf;
use std::time::Duration;

use h7_errors::{Code, codes};

/// The underlying error, kept as a source so miette can show the chain.
pub type Cause = Box<dyn std::error::Error + Send + Sync>;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("hash mismatch at #{seq}")]
    HashMismatch { seq: u64 },
    #[error("#{seq} is past head #{head}")]
    SeqAhead { seq: u64, head: u64 },
    #[error("entries break the chain at #{seq}")]
    BadChain { seq: u64 },
    #[error("corrupt log {} at byte {offset}", path.display())]
    Corrupt { path: PathBuf, offset: u64 },
    #[error("log busy, retry after {retry_after:?}")]
    Busy { retry_after: Duration },
    #[error("entry too large: {size} bytes (max {max})")]
    TooLarge { size: usize, max: usize },
    #[error("{} is in use by another store", path.display())]
    Locked { path: PathBuf },
    #[error("thread {thread} already has entries")]
    NotEmpty { thread: String },
    #[error("blob {hash} is corrupt")]
    BlobCorrupt { hash: String },
    #[error("blob folder {} belongs to {found}", path.display())]
    WorkspaceMismatch { path: PathBuf, found: String },
    #[error("index: {0}")]
    Index(#[source] Cause),
    #[error("search: {0}")]
    Search(#[source] Cause),
    #[error("store task failed: {0}")]
    Task(#[source] Cause),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// A file-system step that cannot go on, carried inside an `io::Error` by
/// the low-level helpers that return `io::Result`.
#[derive(Debug, thiserror::Error)]
pub(crate) enum FsError {
    #[error("blob path {} has no folder", path.display())]
    NoFolder { path: PathBuf },
    #[error("{} is {len} bytes, expected at least {start}", path.display())]
    ShortFile { path: PathBuf, len: u64, start: u64 },
}

impl StoreError {
    /// Stable code, `h7/store_*`.
    pub fn code(&self) -> Code {
        match self {
            Self::HashMismatch { .. } => codes::STORE_HASH_MISMATCH,
            Self::SeqAhead { .. } => codes::STORE_SEQ_AHEAD,
            Self::BadChain { .. } => codes::STORE_BAD_CHAIN,
            Self::Corrupt { .. } => codes::STORE_CORRUPT,
            Self::Busy { .. } => codes::STORE_BUSY,
            Self::TooLarge { .. } => codes::STORE_TOO_LARGE,
            Self::Locked { .. } => codes::STORE_LOCKED,
            Self::NotEmpty { .. } => codes::STORE_NOT_EMPTY,
            Self::BlobCorrupt { .. } => codes::STORE_BLOB_CORRUPT,
            Self::WorkspaceMismatch { .. } => codes::STORE_WORKSPACE_MISMATCH,
            Self::Index(_) => codes::STORE_INDEX,
            Self::Search(_) => codes::STORE_SEARCH,
            Self::Task(_) => codes::STORE_TASK,
            Self::Io(_) => codes::STORE_IO,
        }
    }

    /// What the user (or the calling actor) should do next.
    pub fn next_step(&self) -> &'static str {
        match self {
            Self::HashMismatch { .. } | Self::Corrupt { .. } => {
                "the thread's log was changed outside H7; restore it from the backup"
            }
            Self::SeqAhead { .. } => "catch up from the start: send seq 0 with the zero hash",
            Self::BadChain { .. } => {
                "rebuild the entries: seqs run 1, 2, 3 and each prev_hash is the previous entry's hash"
            }
            Self::Busy { .. } => "retry after the given delay; the disk is slower than the writes",
            Self::TooLarge { .. } => "store the payload as a blob and log its hash",
            Self::Locked { .. } => {
                "stop the other H7 server using this home, or set H7_HOME to another folder"
            }
            Self::NotEmpty { .. } => "import only into a thread that has no entries",
            Self::BlobCorrupt { .. } => {
                "the blob file was changed outside H7; write it again from its source"
            }
            Self::WorkspaceMismatch { .. } => {
                "the blob folder was written for another workspace; move it out of H7_HOME/blobs and restart"
            }
            Self::Index(_) => {
                "the index is derived from the logs; delete store/index.redb and restart to rebuild it"
            }
            Self::Search(_) => "the search index is derived; delete store/search and restart",
            Self::Task(_) => "a store worker stopped; restart the server",
            Self::Io(_) => "check free disk space and permissions for H7_HOME",
        }
    }

    pub fn from_index(e: impl Into<Cause>) -> Self {
        Self::Index(e.into())
    }

    pub fn from_search(e: impl Into<Cause>) -> Self {
        Self::Search(e.into())
    }

    pub fn from_task(e: impl Into<Cause>) -> Self {
        Self::Task(e.into())
    }
}
