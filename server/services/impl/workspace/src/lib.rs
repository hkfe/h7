//! The workspace service and the node's workspace book (Plan 7 Task 9).
//!
//! This crate holds the parts that stand on merged crates alone: the
//! workspace book ([`WorkspaceBook`], the Warden's source of workspace
//! roots) and the folder rules the service answers with ([`folders`]).
//! Nothing here starts a process: a repository and its branch are read
//! from `.git` and `HEAD`. The generated `WorkspaceService` impl and the
//! host wiring land on top once `h7-services-api` and `h7-services-host`
//! are on core-0.6.

mod book;
pub mod folders;

pub use book::{AddError, BOOK_FILE, WorkspaceBook};
pub use folders::{
    RepoFacts, derive_name, inside, local, plain_name, repo_facts, search_up, settle,
};
