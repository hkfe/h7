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

#[derive(Debug, thiserror::Error, miette::Diagnostic)]
pub enum GenError {
    #[error("cannot read or write {path}: {source}")]
    #[diagnostic(code(h7::gen::io))]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("{file}: {source}")]
    #[diagnostic(
        code(h7::gen::toml),
        help("the format is in server/services/schema/README.md")
    )]
    Toml {
        file: String,
        #[source]
        source: toml::de::Error,
    },
    #[error("the schema has {} problem(s):\n{}", .0.len(), render(.0))]
    #[diagnostic(
        code(h7::gen::schema),
        help("fix each listed key; the format is in server/services/schema/README.md")
    )]
    Schema(Vec<Diag>),
    #[error("protobuf: {0}")]
    #[diagnostic(code(h7::gen::proto))]
    Proto(String),
    #[error("generated Rust does not parse: {0}")]
    #[diagnostic(code(h7::gen::rust))]
    Rust(String),
    #[error("{0}")]
    #[diagnostic(code(h7::gen::lock))]
    Lock(String),
    #[error("generated files are stale:\n{}", .0.iter().map(|s| format!("  {s}")).collect::<Vec<_>>().join("\n"))]
    #[diagnostic(
        code(h7::gen::stale),
        help("rerun h7-services-gen without --check and commit the result")
    )]
    Stale(Vec<String>),
}
