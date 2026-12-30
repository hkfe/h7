//! H7's coded errors (spec 10.2): every error has a code (`h7/<name>`), a
//! message, a cause and a next step, built on `thiserror` + `miette`, and
//! renders the same way everywhere.

mod code;
mod error;
mod registry;
mod render;

pub use code::{Code, CodeError};
// The classification values and rules, from the crate the generator also
// uses (error codes spec 7.3).
pub use error::{Coded, H7Error};
pub use h7_errors_model::{
    Class, ErrorDecl, Fixer, HoleError, Link, Retry, RuleError, Severity, Show, Word, rules,
};
pub use registry::{
    BUILTIN, ErrorSpec, INTERNAL, REGISTRY_INVALID, Registry, RegistryError, global, install,
};
pub use render::{H7Handler, install_hook, render_diagnostic, render_parts};
