//! The generator's errors: schema problems point at a file and a key path.

use std::fmt;

/// One problem in the schema: the file, the dotted key path inside it
/// (`calls.get.args.id`) and what is wrong.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diag {
    pub file: String,
    pub path: String,
    pub message: String,
}

impl Diag {
    pub fn new(
        file: impl Into<String>,
        path: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            file: file.into(),
            path: path.into(),
            message: message.into(),
        }
    }
}

impl fmt::Display for Diag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}: {}", self.file, self.path, self.message)
    }
}

fn render(diags: &[Diag]) -> String {
    diags
        .iter()
        .map(|d| format!("  {d}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The generator's codes, declared in `errors/gen.toml`. They are text,
/// not `h7_errors` constants: the generator writes that crate's generated
/// files, so it never depends on it (error codes spec 7.3). A test checks
/// each against the schema.
pub mod codes {
    pub const IO: &str = "h7/gen_io";
    pub const TOML: &str = "h7/gen_toml";
    pub const SCHEMA: &str = "h7/gen_schema";
    pub const PROTO: &str = "h7/gen_proto";
    pub const RUST: &str = "h7/gen_rust";
    pub const LOCK: &str = "h7/gen_lock";
    pub const STALE: &str = "h7/gen_stale";
    /// Every code above, in order.
    pub const ALL: [&str; 7] = [IO, TOML, SCHEMA, PROTO, RUST, LOCK, STALE];
}

#[derive(Debug, thiserror::Error, miette::Diagnostic)]
pub enum GenError {
    #[error("cannot read or write {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("{file}: {source}")]
    #[diagnostic(help("the format is in server/services/schema/README.md"))]
    Toml {
        file: String,
        #[source]
        source: toml::de::Error,
    },
    #[error("the schema has {} problem(s):\n{}", .0.len(), render(.0))]
    #[diagnostic(help("fix each listed key; the format is in server/services/schema/README.md"))]
    Schema(Vec<Diag>),
    #[error("protobuf: {0}")]
    Proto(String),
    #[error("generated Rust does not parse: {0}")]
    Rust(String),
    #[error("{0}")]
    Lock(String),
    #[error("generated files are stale:\n{}", .0.iter().map(|s| format!("  {s}")).collect::<Vec<_>>().join("\n"))]
    #[diagnostic(help("rerun h7-services-gen without --check and commit the result"))]
    Stale(Vec<String>),
}

impl GenError {
    /// Its code, from [`codes`].
    pub fn code(&self) -> &'static str {
        match self {
            GenError::Io { .. } => codes::IO,
            GenError::Toml { .. } => codes::TOML,
            GenError::Schema(_) => codes::SCHEMA,
            GenError::Proto(_) => codes::PROTO,
            GenError::Rust(_) => codes::RUST,
            GenError::Lock(_) => codes::LOCK,
            GenError::Stale(_) => codes::STALE,
        }
    }
}
