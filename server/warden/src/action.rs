//! What an envelope asks to do. The service schema (Plan 5) decides each
//! call's [`Action`] through `Classify` (Task 12); the approval hook
//! (Plan 9) builds `Action::Tool` for tools the agent CLIs run.

use std::path::PathBuf;

/// The kind of actor an address names (its first path kind, or `Agent`
/// for a thread's subagent). Task 11 adds `ActorKind::of(&Address)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ActorKind {
    Client,
    Thread,
    Agent,
    Plugin,
    Service,
    Node,
    Other,
}

/// One path a tool reads or writes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PathAccess {
    pub path: PathBuf,
    pub write: bool,
}

impl PathAccess {
    pub fn read(path: impl Into<PathBuf>) -> PathAccess {
        PathAccess {
            path: path.into(),
            write: false,
        }
    }

    pub fn write(path: impl Into<PathBuf>) -> PathAccess {
        PathAccess {
            path: path.into(),
            write: true,
        }
    }
}

/// The files a tool touches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Paths {
    /// Touches no files (WebSearch, a pure computation).
    None,
    /// Exactly these.
    Listed(Vec<PathAccess>),
    /// Cannot be listed (a shell command). Refused at I1 and stricter.
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// A service call that names no tool, path or child.
    Call,
    /// A tool run: the files it touches, and whether it brings in web
    /// content.
    Tool {
        name: String,
        paths: Paths,
        web: bool,
    },
    /// Starting a child thread (subagent, workflow step) under this grant.
    Spawn,
}
