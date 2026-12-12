//! Profiles, registries and plugin installs for the `h7` CLI.
//!
//! Every git operation runs the system `git` executable ([`git::Git`]); no git
//! library is linked. The server never links this crate: only the CLI fetches.

pub mod fsutil;
pub mod git;
pub mod index;
pub mod install;
pub mod layout;
pub mod lock;
pub mod profile;
pub mod registry;
pub mod starter;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
pub mod tree;
pub mod version;
