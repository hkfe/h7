//! The ACP backend as the contract sees it.

use h7_backend_contract::{
    Backend, BackendManifest, Lines, ManifestError, ParserOptions, StreamParser,
};

use crate::AcpParser;

/// This backend's `backend.toml`.
pub const MANIFEST: &str = include_str!("../backend.toml");

/// Any ACP agent: its manifest, and a parser per session.
#[derive(Debug)]
pub struct AcpBackend {
    manifest: BackendManifest,
}

impl AcpBackend {
    /// Reads [`MANIFEST`]; fails only if the shipped file is invalid.
    pub fn new() -> Result<AcpBackend, ManifestError> {
        Ok(AcpBackend {
            manifest: BackendManifest::parse(MANIFEST)?,
        })
    }
}

impl Backend for AcpBackend {
    fn manifest(&self) -> &BackendManifest {
        &self.manifest
    }

    /// A line parser; a resumed session's id filters other sessions' updates.
    fn parser(&self, options: &ParserOptions) -> Option<Box<dyn StreamParser>> {
        Some(Box::new(Lines::new(AcpParser::new(
            options.session_id.clone(),
        ))))
    }
}
