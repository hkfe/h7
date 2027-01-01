//! The Claude Code backend as the contract sees it.

use h7_backend_contract::{
    Backend, BackendManifest, Lines, ManifestError, ModelList, ParserOptions, StreamParser,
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

    /// Adds a plugin's model list to its models (the backend's own entries
    /// win), and returns the ids it already listed.
    pub fn add_models(&mut self, list: &ModelList) -> Result<Vec<String>, ManifestError> {
        self.manifest.add_models(list)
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
