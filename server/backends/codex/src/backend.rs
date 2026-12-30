//! The Codex backend as the contract sees it.

use h7_backend_contract::{
    Backend, BackendManifest, Lines, ManifestError, ParserOptions, StreamParser,
};

use crate::CodexParser;

/// This backend's `backend.toml`.
pub const MANIFEST: &str = include_str!("../backend.toml");

/// Codex's `backend.toml` and a parser for its app-server output.
#[derive(Debug)]
pub struct CodexBackend {
    manifest: BackendManifest,
}

impl CodexBackend {
    /// Loads [`MANIFEST`]; fails only if it does not validate.
    pub fn new() -> Result<CodexBackend, ManifestError> {
        Ok(CodexBackend {
            manifest: BackendManifest::parse(MANIFEST)?,
        })
    }
}

impl Backend for CodexBackend {
    fn manifest(&self) -> &BackendManifest {
        &self.manifest
    }

    /// `options.now_ms` is unused: Codex stamps its own times
    /// (`startedAtMs`, `durationMs`), so the parser reads no clock.
    fn parser(&self, options: &ParserOptions) -> Option<Box<dyn StreamParser>> {
        let mut parser = CodexParser::new(options.session_id.clone(), options.context_tokens);
        if let Some(seed) = &self.manifest.seed {
            parser.set_windows(seed.windows.clone());
        }
        Some(Box::new(Lines::new(parser)))
    }
}
