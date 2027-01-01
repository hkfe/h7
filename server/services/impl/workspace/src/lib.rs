//! The workspace service and the node's workspace book (Plan 7 Task 9).
//!
//! [`WorkspaceBook`] is the node's `workspaces.toml`, the Warden's source
//! of workspace roots ([`h7_warden::Workspaces`]); [`Workspace`] is the
//! generated `WorkspaceService` the host runs at `svc/workspace`, over the
//! folder rules in [`folders`]. Nothing here starts a process: a
//! repository and its branch are read from `.git` and `HEAD`.

mod book;
pub mod folders;
mod service;

pub use book::{AddError, BOOK_FILE, WorkspaceBook};
pub use folders::{
    RepoFacts, derive_name, inside, local, plain_name, repo_facts, search_up, settle,
};
pub use service::Workspace;
