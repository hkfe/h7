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

/// The installer's entries in a home (tools/h7up/core.py, install.py) and
/// what a 0.6 client may write before the server's first start (its key,
/// `identity/`): a 0.5 home's backup never moves them.
pub const KEPT: [&str; 7] = [
    "versions",
    "current",
    "bin",
    "install.json",
    "update.lock",
    "src",
    "identity",
];

/// Entries kept by prefix: h7up's self-test folders and earlier backups.
pub const KEPT_PREFIXES: [&str; 2] = [".self-test-", BACKUP_PREFIX];

/// `<home>/backup-0.5-<unix seconds>`: where a 0.5 home's files go.
pub const BACKUP_PREFIX: &str = "backup-0.5-";

/// Whether `home` holds files only a 0.5 server writes.
pub fn is_old_home(home: &Path) -> Result<bool, ServerError> {
    for marker in OLD_HOME_MARKERS {
        // try_exists: an unreadable home is a start error, not a fresh one.
        let found = home
            .join(marker)
            .try_exists()
            .map_err(|e| ServerError::start("the home folder", e))?;
        if found {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Readies a home for 0.6 (spec 13, first start of 0.6.0): a home a 0.5
/// server wrote has its 0.5 files moved into a backup folder (never
/// deleted), so the two never mix. Returns that folder when it made one.
/// `serve` then imports the backup (`crate::import05`).
pub fn check_home(home: &Path) -> Result<Option<PathBuf>, ServerError> {
    if !is_old_home(home)? {
        return Ok(None);
    }
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default();
    back_up_old_home(home, secs).map(Some)
}

/// Moves every entry of `home` except [`KEPT`] and [`KEPT_PREFIXES`] into
/// a new `<home>/backup-0.5-<secs>` (a suffix when that exists), by rename.
/// On a failure what was moved stays in the backup and the error names it.
pub fn back_up_old_home(home: &Path, secs: u64) -> Result<PathBuf, ServerError> {
    let mut backup = home.join(format!("{BACKUP_PREFIX}{secs}"));
    let mut n = 0u32;
    loop {
        match std::fs::create_dir(&backup) {
            Ok(()) => break,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && n < 1000 => {
                n += 1;
                backup = home.join(format!("{BACKUP_PREFIX}{secs}-{n}"));
            }
            Err(source) => return Err(old_home(home, &backup, source)),
        }
    }
    let entries = std::fs::read_dir(home).map_err(|e| old_home(home, &backup, e))?;
    for entry in entries {
        let entry = entry.map_err(|e| old_home(home, &backup, e))?;
        let name = entry.file_name();
        let text = name.to_string_lossy();
        let kept =
            KEPT.contains(&text.as_ref()) || KEPT_PREFIXES.iter().any(|p| text.starts_with(p));
        if kept {
            continue;
        }
        std::fs::rename(entry.path(), backup.join(&name))
            .map_err(|e| old_home(home, &backup, e))?;
    }
    Ok(backup)
}

fn old_home(home: &Path, backup: &Path, source: std::io::Error) -> ServerError {
    ServerError::OldHome {
        home: home.to_path_buf(),
        backup: backup.to_path_buf(),
        source,
    }
}

/// H7's codes: the built-in ones (this binary's included) and the schema's.
pub fn registry() -> Result<Registry, ServerError> {
    Registry::from_parts(&[BUILTIN, h7_services_api::error_specs::SPECS])
        .map_err(|e| ServerError::start("the error registry", e))
}

/// Checks the home, makes `<home>/logs`, reads config.toml, installs the
/// error registry and, when asked, starts tracing.
pub fn boot(home: &Path, tracing: bool) -> Result<Booted, ServerError> {
    let backup = check_home(home)?;
    // Before config.toml is read: plugin settings live only in their own
    // files (`crate::plugin_settings`).
    let settings_moved = crate::plugin_settings::move_out_of_config(home);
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
    if let Some(at) = &backup {
        tracing::info!(backup = %at.display(), "moved the H7 0.5 files of this home into a backup folder");
    }
    for plugin in &settings_moved.moved {
        tracing::info!(%plugin, "moved the plugin's settings from config.toml to plugins/<name>/settings.toml");
    }
    for why in &settings_moved.left {
        tracing::warn!("{why}");
    }
    Ok(Booted {
        home: home.to_path_buf(),
        config,
        log_dir,
        guard,
    })
}
