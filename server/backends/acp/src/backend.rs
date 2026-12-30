//! The ACP backend as the contract sees it.
//!
//! [`AcpBackend::new`] is any ACP agent: the person names its command.
//! [`AcpBackend::gemini`] and [`AcpBackend::opencode`] are presets with
//! their own ids, as 0.5 offered them built in: the program comes from the
//! preset's `[install]`, and the arguments that start ACP mode are filled
//! in by `CliBackend::prepare` when the start names none.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use h7_backend_contract::{
    Backend, BackendManifest, Lines, ManifestError, ParserOptions, StreamParser,
};
use h7_backend_runtime::SessionStart;
use h7_backend_runtime::launch::help_text;
use h7_backend_runtime::session::BoxFuture;

use crate::AcpParser;

/// This backend's `backend.toml`.
pub const MANIFEST: &str = include_str!("../backend.toml");
/// The Gemini CLI preset's manifest.
pub const GEMINI: &str = include_str!("../presets/gemini.toml");
/// The OpenCode preset's manifest.
pub const OPENCODE: &str = include_str!("../presets/opencode.toml");

/// How long `gemini --help` may take.
const HELP_WAIT: Duration = Duration::from_secs(10);

/// How a preset starts its agent in ACP mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Preset {
    /// Any agent: the start names the arguments.
    None,
    /// The same arguments every time.
    Fixed(&'static [&'static str]),
    /// `--acp`, or `--experimental-acp` where `--help` lists only that.
    Gemini,
}

/// Any ACP agent, or a preset: its manifest, and a parser per session.
#[derive(Debug)]
pub struct AcpBackend {
    manifest: BackendManifest,
    preset: Preset,
    /// The Gemini flag each program's `--help` named, read once per program.
    flags: Arc<Mutex<BTreeMap<PathBuf, &'static str>>>,
}

impl AcpBackend {
    /// Reads [`MANIFEST`]; fails only if the shipped file is invalid.
    pub fn new() -> Result<AcpBackend, ManifestError> {
        AcpBackend::with(MANIFEST, Preset::None)
    }

    /// The Gemini CLI (`gemini --acp`), 0.5's `gemini` backend.
    pub fn gemini() -> Result<AcpBackend, ManifestError> {
        AcpBackend::with(GEMINI, Preset::Gemini)
    }

    /// OpenCode (`opencode acp`), 0.5's `opencode` backend.
    pub fn opencode() -> Result<AcpBackend, ManifestError> {
        AcpBackend::with(OPENCODE, Preset::Fixed(&["acp"]))
    }

    fn with(manifest: &str, preset: Preset) -> Result<AcpBackend, ManifestError> {
        Ok(AcpBackend {
            manifest: BackendManifest::parse(manifest)?,
            preset,
            flags: Arc::new(Mutex::new(BTreeMap::new())),
        })
    }

    /// The start with the preset's ACP arguments when it names none.
    pub(crate) fn fill_args(&self, mut start: SessionStart) -> BoxFuture<'static, SessionStart> {
        if !start.args.is_empty() {
            return Box::pin(std::future::ready(start));
        }
        match self.preset {
            Preset::None => Box::pin(std::future::ready(start)),
            Preset::Fixed(args) => {
                start.args = args.iter().map(|a| (*a).to_owned()).collect();
                Box::pin(std::future::ready(start))
            }
            Preset::Gemini => {
                let program = (start.program.clone()).unwrap_or_else(|| {
                    self.manifest
                        .install
                        .as_ref()
                        .map_or_else(|| PathBuf::from("gemini"), |i| PathBuf::from(&i.program))
                });
                let flags = self.flags.clone();
                Box::pin(async move {
                    let known = flags
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .get(&program)
                        .copied();
                    let flag = match known {
                        Some(flag) => flag,
                        None => {
                            // The temp folder: a folder's own files never run
                            // to answer --help.
                            let help =
                                help_text(&program, &start.env, &std::env::temp_dir(), HELP_WAIT)
                                    .await;
                            match help {
                                Some(help) => {
                                    let flag = gemini_flag(&help);
                                    flags
                                        .lock()
                                        .unwrap_or_else(PoisonError::into_inner)
                                        .insert(program, flag);
                                    flag
                                }
                                // Not read (missing, or slow): the current
                                // flag, and ask again next start.
                                None => gemini_flag(""),
                            }
                        }
                    };
                    start.args = vec![flag.to_owned()];
                    start
                })
            }
        }
    }
}

/// The flag that starts the Gemini CLI in ACP mode, from its `--help`:
/// `--experimental-acp` only when that is listed and `--acp` is not (as
/// 0.5 chose).
pub fn gemini_flag(help: &str) -> &'static str {
    let words: Vec<&str> = help
        .split(|c: char| c.is_whitespace() || c == ',')
        .collect();
    if !words.contains(&"--acp") && words.contains(&"--experimental-acp") {
        "--experimental-acp"
    } else {
        "--acp"
    }
}

impl Backend for AcpBackend {
    fn manifest(&self) -> &BackendManifest {
        &self.manifest
    }

    /// A line parser; a resumed session's id filters other sessions' updates.
    fn parser(&self, options: &ParserOptions) -> Option<Box<dyn StreamParser>> {
        let windows = (self.manifest.seed.as_ref())
            .map(|s| s.windows.clone())
            .unwrap_or_default();
        Some(Box::new(Lines::new(
            AcpParser::new(options.session_id.clone()).with_windows(windows),
        )))
    }
}
