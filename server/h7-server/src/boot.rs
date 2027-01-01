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

/// The file that says a home is a 0.6 home. Every start writes it, so a
/// home that ran 0.6 is never taken for a 0.5 home again (a downgrade to
/// 0.5 and back writes 0.5 files beside the 0.6 ones).
pub const HOME_MARKER: &str = "home-0.6.toml";

/// Entries only 0.6 writes: a home with one of them ran 0.6, even one that
/// started before [`HOME_MARKER`] existed.
pub const NEW_HOME_ENTRIES: [&str; 5] =
    [HOME_MARKER, "store", "node.toml", "imports", "clients.toml"];

/// The entries only a 0.5 server writes (`server/h7-server/src/kept.rs`,
/// `server/h7-core/src/home.rs` and the 0.5 plugin host, at 0.5). In a 0.6
/// home only these move into a backup, so the importer reads what 0.5
/// wrote while it ran and no 0.6 file moves. Names 0.6 also uses
/// (`config.toml`, `secrets.toml`, `logs`, `crashes`, `types`) stay.
pub const OLD_ONLY: [&str; 12] = [
    "chats.json",
    "server.lock",
    "threads.json",
    "backend-threads.json",
    "closed-threads.json",
    "rules.json",
    "trusted.json",
    "consent.toml",
    "scripts",
    "plugin-data",
    "tools",
    "server.log",
];

/// 0.5 transcript snapshots: `transcript-<sha256>.json`.
pub const OLD_ONLY_PREFIX: &str = "transcript-";

pub struct Booted {
    pub home: PathBuf,
    pub config: Config,
    /// `<home>/logs`: server.log and its rotations.
    pub log_dir: PathBuf,
    /// Keeps the log writer alive; `None` when tracing was not asked for.
    pub guard: Option<TraceGuard>,
    /// Flipped by the commands service's `stop` call (`h7 stop`).
    pub stop: crate::stop::StopSwitch,
    /// The default plugins the server installs when it starts
    /// (`defaults::EMBEDDED`; a test that wants an empty plugins folder
    /// clears it).
    pub default_plugins: &'static [crate::defaults::Embedded],
    /// The backends threads run on in place of the build's own
    /// (`systems::threads::engines`); `None` for those. Tests set fakes:
    /// no CLI starts.
    pub engines: Option<Vec<std::sync::Arc<dyn h7_threads::host::EngineFactory>>>,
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

/// The installer's entries in a home (packaging/h7up/core.py, install.py) and
/// what a 0.6 client may write before the server's first start (its key,
/// `identity/`): a 0.5 home's backup never moves them.
pub const KEPT: [&str; 8] = [
    "versions",
    "current",
    "bin",
    "install.json",
    "update.lock",
    "src",
    "identity",
    HOME_MARKER,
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

/// Whether `home` ran 0.6: it has [`HOME_MARKER`] or another entry only
/// 0.6 writes ([`NEW_HOME_ENTRIES`]).
pub fn is_new_home(home: &Path) -> Result<bool, ServerError> {
    for entry in NEW_HOME_ENTRIES {
        let found = home
            .join(entry)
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
/// deleted), so the two never mix. A 0.6 home that a 0.5 server ran in
/// since (a downgrade, then this upgrade) moves only [`OLD_ONLY`] entries,
/// never a 0.6 file. Then it writes [`HOME_MARKER`]. Returns the backup
/// folder when it made one. `serve` then imports the backup
/// (`crate::import05`).
pub fn check_home(home: &Path) -> Result<Option<PathBuf>, ServerError> {
    let backup = if is_old_home(home)? {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or_default();
        Some(if is_new_home(home)? {
            back_up_old_only(home, secs)?
        } else {
            back_up_old_home(home, secs)?
        })
    } else {
        None
    };
    mark_home(home)?;
    Ok(backup)
}

/// Writes [`HOME_MARKER`] in `home` (made if missing) unless it is there.
pub fn mark_home(home: &Path) -> Result<(), ServerError> {
    let marker = home.join(HOME_MARKER);
    let there = marker
        .try_exists()
        .map_err(|e| ServerError::start("the home folder", e))?;
    if there {
        return Ok(());
    }
    std::fs::create_dir_all(home).map_err(|e| ServerError::start("the home folder", e))?;
    let text = "# This folder is an H7 0.6 home. H7 writes this file when it starts;\n\
                # it keeps a later start from taking the folder for an H7 0.5 home.\n\
                format = \"0.6\"\n";
    h7_store::atomic::write(&marker, text.as_bytes())
        .map_err(|e| ServerError::start("the home marker", e))
}

/// Moves only the [`OLD_ONLY`] entries of a 0.6 `home` (and
/// [`OLD_ONLY_PREFIX`] files) into a new `<home>/backup-0.5-<secs>`.
pub fn back_up_old_only(home: &Path, secs: u64) -> Result<PathBuf, ServerError> {
    move_into_backup(home, secs, |name| {
        OLD_ONLY.contains(&name) || (name.starts_with(OLD_ONLY_PREFIX) && name.ends_with(".json"))
    })
}

/// Moves every entry of `home` except [`KEPT`] and [`KEPT_PREFIXES`] into
/// a new `<home>/backup-0.5-<secs>` (a suffix when that exists), by rename.
/// On a failure what was moved stays in the backup and the error names it.
pub fn back_up_old_home(home: &Path, secs: u64) -> Result<PathBuf, ServerError> {
    move_into_backup(home, secs, |name| {
        !(KEPT.contains(&name) || KEPT_PREFIXES.iter().any(|p| name.starts_with(p)))
    })
}

/// Makes a new `<home>/backup-0.5-<secs>` (a suffix when that exists) and
/// moves into it, by rename, each entry whose name `moved` takes. A backup
/// folder never moves.
fn move_into_backup(
    home: &Path,
    secs: u64,
    moved: impl Fn(&str) -> bool,
) -> Result<PathBuf, ServerError> {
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
        if text.starts_with(BACKUP_PREFIX) || !moved(text.as_ref()) {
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

/// H7's codes, all generated from the schema into `BUILTIN` (this
/// binary's and the services' included).
pub fn registry() -> Result<Registry, ServerError> {
    Registry::from_parts(&[BUILTIN]).map_err(|e| ServerError::start("the error registry", e))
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
        // server.log goes into bug reports and to paired devices.
        let shield = crate::systems::logins::shield(home);
        let cleaner = h7_trace::setup::Cleaner::new(move |text| shield.for_log(text));
        let settings = settings.with_cleaner(cleaner);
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
    for setting in &settings_moved.ids {
        tracing::info!(%setting, "moved a plugin setting out of config.toml: the catalog lists it by this id");
    }
    for why in &settings_moved.left {
        tracing::warn!("{why}");
    }
    Ok(Booted {
        home: home.to_path_buf(),
        config,
        log_dir,
        guard,
        stop: crate::stop::StopSwitch::new(),
        default_plugins: crate::defaults::EMBEDDED,
        engines: None,
    })
}
