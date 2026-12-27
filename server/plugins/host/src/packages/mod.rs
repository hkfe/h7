//! Registry-only packages (decision 13): the signed index, verified
//! builds, the lockfile. Install and consent are Task 15.

pub mod fetch;
pub mod index;
pub mod job;
pub mod keys;
pub mod lockfile;
pub mod plugins_lock;
pub mod resolve;
pub mod tarball;

pub use fetch::{Folder, INDEX_URL, SIGNATURE, Source, Web, build_message, verify};
