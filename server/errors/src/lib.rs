//! H7's coded errors (spec 10.2): every error has a code (`h7/<name>`), a
//! message, a cause and a next step, built on `thiserror` + `miette`, and
//! renders the same way everywhere.

mod code;
mod error;
// `gen` is a reserved word in edition 2024.
#[path = "gen/mod.rs"]
mod generated;
pub mod once;
mod problem;
mod registry;
mod render;

pub use code::{Code, CodeError, PluginCode, PluginCodeError};
pub use error::{Coded, H7Error, PluginKeys};
pub use problem::{Caller, FROM_SERVER, Problem, current_code, fixer_for, legacy_code};
// One constant per code (`codes::WIRE_BUSY`), and one per renamed old name
// (`codes::legacy::LIMITED`), generated from the schema.
pub use generated::codes;
// The classification values and rules, from the crate the generator also
// uses (error codes spec 7.3).
pub use h7_errors_model::{
    Class, ErrorDecl, Fixer, HoleError, Link, Retry, RuleError, Severity, Show, Word, rules,
};
pub use registry::{
    BUILTIN, ErrorSpec, INTERNAL, REGISTRY_INVALID, RENAMED, RETIRED, Registry, RegistryError,
    Renamed, Retired, fill, global, install, renamed, retired,
};
pub use render::{H7Handler, install_hook, render_diagnostic, render_parts};
