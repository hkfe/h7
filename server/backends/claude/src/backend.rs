//! The Claude Code backend as the contract sees it.

use h7_backend_contract::{
    Backend, BackendManifest, Lines, ManifestError, ParserOptions, StreamParser,
};

use crate::Parser;
use crate::cost::TurnCosts;

/// This backend's `backend.toml`.
pub const MANIFEST: &str = include_str!("../backend.toml");

/// The `claude` backend: its parsed manifest. Plan 6B starts the CLI.
#[derive(Debug)]
pub struct ClaudeBackend {
    manifest: BackendManifest,
}

impl ClaudeBackend {
    /// Parses the embedded `backend.toml`.
    pub fn new() -> Result<ClaudeBackend, ManifestError> {
        Ok(ClaudeBackend {
            manifest: BackendManifest::parse(MANIFEST)?,
        })
    }
}

impl Backend for ClaudeBackend {
    fn manifest(&self) -> &BackendManifest {
        &self.manifest
    }

    /// The stream-json parser, framed into lines.
    fn parser(&self, options: &ParserOptions) -> Option<Box<dyn StreamParser>> {
        Some(Box::new(Lines::new(TurnCosts::new(Parser::with_options(
            options,
        )))))
    }
}
