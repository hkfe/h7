//! The classification of H7's error codes (error codes spec 6): the plain
//! values every code carries and the rules they follow.
//!
//! It has no dependencies and no generated files, so the generator
//! (`h7-services-gen`) can depend on it without depending on the files it
//! writes (spec 7.3). `h7-errors` re-exports it.

mod class;
pub mod rules;

pub use class::{Class, Fixer, Link, Retry, Severity, Show, Word};
pub use rules::{ErrorDecl, HoleError, RuleError};
