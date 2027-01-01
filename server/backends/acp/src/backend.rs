//! The ACP backend as the contract sees it.
//!
//! [`AcpBackend::new`] is any ACP agent: the person names its command.
//! [`AcpBackend::gemini`] and [`AcpBackend::opencode`] are presets with
//! their own ids, as 0.5 offered them built in: the program comes from the
//! preset's `[install]`, and the arguments that start ACP mode are filled
//! in by `CliBackend::prepare` when the start names none.
//! [`AcpBackend::preset`] is a preset a plugin ships as data
//! (`backends/<id>.toml`): its `[install] args` start ACP mode.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use h7_backend_contract::{
    Backend, BackendKind, BackendManifest, Lines, ManifestError, ModelList, ParserOptions,
    StreamParser,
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
#[derive(Debug, Clone, PartialEq, Eq)]
enum Preset {
    /// Any agent: the start names the arguments.
    None,
    /// The same arguments every time: the preset's `[install] args`.
    Fixed(Vec<String>),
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
        AcpBackend::preset(OPENCODE)
    }

    /// A preset as data: a `backend.toml` for an ACP agent whose
    /// `[install]` names the program and the arguments that start ACP
    /// mode (the format a plugin's `backends/<id>.toml` uses).
    pub fn preset(text: &str) -> Result<AcpBackend, ManifestError> {
        AcpBackend::from_preset(BackendManifest::parse_preset(text)?)
    }

    /// [`AcpBackend::preset`] from a manifest already read, checked again.
    pub fn from_preset(manifest: BackendManifest) -> Result<AcpBackend, ManifestError> {
        let args = preset_args(&manifest)?;
        Ok(AcpBackend {
            preset: Preset::Fixed(args),
            manifest,
            flags: Arc::new(Mutex::new(BTreeMap::new())),
        })
    }

    fn with(manifest: &str, preset: Preset) -> Result<AcpBackend, ManifestError> {
        Ok(AcpBackend {
            manifest: BackendManifest::parse(manifest)?,
            preset,
            flags: Arc::new(Mutex::new(BTreeMap::new())),
        })
    }

    /// Adds a plugin's model list to its models (the backend's own entries
    /// win), so the listed models' windows size a moved thread's seed.
    /// Returns the ids it already listed.
    pub fn add_models(&mut self, list: &ModelList) -> Result<Vec<String>, ManifestError> {
        self.manifest.add_models(list)
    }

    /// The start with the preset's ACP arguments when it names none.
    pub(crate) fn fill_args(&self, mut start: SessionStart) -> BoxFuture<'static, SessionStart> {
        if !start.args.is_empty() {
            return Box::pin(std::future::ready(start));
        }
        match &self.preset {
            Preset::None => Box::pin(std::future::ready(start)),
            Preset::Fixed(args) => {
                start.args = args.clone();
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

/// The ACP arguments of a preset manifest, after the preset checks.
fn preset_args(manifest: &BackendManifest) -> Result<Vec<String>, ManifestError> {
    if manifest.backend.kind != BackendKind::Cli
        || manifest.backend.protocol != h7_backend_contract::PRESET_PROTOCOL
        || !manifest.settings.is_empty()
    {
        return Err(ManifestError::BadPreset {
            why: "an ACP preset is a cli of protocol acp with no [settings]".to_owned(),
        });
    }
    match &manifest.install {
        Some(install) => Ok(install.args.clone()),
        None => Err(ManifestError::BadPreset {
            why: "[install] must name the program".to_owned(),
        }),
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
        let windows = self.manifest.windows();
        Some(Box::new(Lines::new(
            AcpParser::new(options.session_id.clone()).with_windows(windows),
        )))
    }
}
