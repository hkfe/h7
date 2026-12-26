//! Boot: the home, config.toml, the error registry and tracing, in that
//! order, before anything else opens (Plan 11a: tracing starts before the
//! tokio runtime).

use std::path::{Path, PathBuf};

use h7_config::Config;
use h7_errors::{BUILTIN, Registry};
use h7_trace::LogRotation;
use h7_trace::setup::{TraceGuard, TraceSettings};

use crate::error::ServerError;

/// Files only a 0.5 server writes in its home.
pub const OLD_HOME_MARKERS: [&str; 2] = ["chats.json", "server.lock"];

pub struct Booted {
    pub home: PathBuf,
    pub config: Config,
    /// `<home>/logs`: server.log and its rotations.
    pub log_dir: PathBuf,
    /// Keeps the log writer alive; `None` when tracing was not asked for.
    pub guard: Option<TraceGuard>,
}

impl std::fmt::Debug for Booted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Booted")
            .field("home", &self.home)
            .field("config", &self.config)
            .field("log_dir", &self.log_dir)
            .field("tracing", &self.guard.is_some())
            .finish()
    }
}

/// The `--home` argument, else `h7_config::h7_home()`.
pub fn resolve_home(arg: Option<&Path>) -> PathBuf {
    arg.map(Path::to_path_buf)
        .unwrap_or_else(h7_config::h7_home)
}

/// Refuses a home a 0.5 server wrote.
pub fn check_home(home: &Path) -> Result<(), ServerError> {
    for marker in OLD_HOME_MARKERS {
        // try_exists: an unreadable home is a start error, not a fresh one.
        let found = home
            .join(marker)
            .try_exists()
            .map_err(|e| ServerError::start("the home folder", e))?;
        if found {
            return Err(ServerError::OldHome {
                home: home.to_path_buf(),
                marker,
            });
        }
    }
    Ok(())
}

/// H7's codes: the built-in ones (this binary's included) and the schema's.
pub fn registry() -> Result<Registry, ServerError> {
    Registry::from_parts(&[BUILTIN, h7_services_api::error_specs::SPECS])
        .map_err(|e| ServerError::start("the error registry", e))
}

/// Checks the home, makes `<home>/logs`, reads config.toml, installs the
/// error registry and, when asked, starts tracing.
pub fn boot(home: &Path, tracing: bool) -> Result<Booted, ServerError> {
    check_home(home)?;
    let log_dir = home.join("logs");
    std::fs::create_dir_all(&log_dir).map_err(|e| ServerError::start("the home folder", e))?;
    let config = Config::load(home).map_err(|e| ServerError::Coded(e.into()))?;
    // A second install in one process (tests) keeps the first registry.
    let _ = h7_errors::install(registry()?);
    let guard = if tracing {
        let limits = config.limits();
        let rotation = LogRotation::from_limits(limits.log_size_mb, limits.log_files);
        let settings = TraceSettings::new(log_dir.clone(), rotation)
            .with_env()
            .map_err(|e| ServerError::Coded(e.into()))?;
        Some(h7_trace::setup::init(&settings).map_err(|e| ServerError::Coded(e.into()))?)
    } else {
        None
    };
    Ok(Booted {
        home: home.to_path_buf(),
        config,
        log_dir,
        guard,
    })
}
