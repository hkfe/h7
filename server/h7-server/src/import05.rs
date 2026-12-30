//! The 0.5 import (spec 13, first start of 0.6.0). `boot` moves a 0.5
//! home's files into `<home>/backup-0.5-<secs>`; this reads that backup and
//! writes what 0.6 can use: each kept thread as a new thread log (written
//! whole by `LogStore::import_thread`, so its hash chain is the store's
//! own), the kept rules and the settings 0.6 reads the same way. The
//! backup is only read, never changed or removed.
//!
//! It runs once per backup: after a run, `<home>/imports/0.5-<backup>.json`
//! records what it did, and the next start skips that backup. A crash
//! before the record is written runs it again, and the threads already
//! written are found (`NotEmpty`) and skipped, so nothing is written twice.
//! One thread that fails is reported with its code and the others go on;
//! the run ends in a coded notice (`h7/import05_done` or
//! `h7/import05_partial`), never silently. The mapping, item by item, is
//! in `docs/contributing/import-0.5.md`.

pub mod old;
pub mod settings;
pub mod thread;

use std::path::{Path, PathBuf};

use h7_kernel::Address;
use h7_kernel::notice::Notice;
use h7_store::StoreError;
use h7_store::store::Store;
use serde::{Deserialize, Serialize};

use crate::boot::BACKUP_PREFIX;
use old::Unreadable;
use settings::Carried;

/// Why one item of a backup could not be carried.
#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    #[error("{name} is not a transcript file name")]
    SnapshotName { name: String },
    #[error("{name}: {source}")]
    SnapshotRead {
        name: String,
        source: std::io::Error,
    },
    #[error("{name}: {source}")]
    SnapshotJson {
        name: String,
        source: serde_json::Error,
    },
    #[error("the agent's chat file: {0}")]
    ChatFile(#[source] std::io::Error),
    #[error("the agent's own file for chat {chat} was not found")]
    ChatMissing { chat: String },
    #[error("config.toml: {0}")]
    Config(#[from] toml::de::Error),
    #[error("a record only a live turn has")]
    LiveOnly,
    #[error("a record could not be encoded: {0}")]
    Encode(#[from] h7_backend_runtime::codec::CodecError),
    #[error("the thread could not be created: {0}")]
    Create(#[from] h7_threads::error::ThreadError),
}

impl ImportError {
    /// The code a report gives this failure.
    pub fn code(&self) -> &'static str {
        match self {
            ImportError::SnapshotName { .. }
            | ImportError::SnapshotRead { .. }
            | ImportError::SnapshotJson { .. }
            | ImportError::ChatFile(_)
            | ImportError::ChatMissing { .. } => codes::TRANSCRIPT,
            _ => codes::PARTIAL,
        }
    }
}

/// Where the records of past runs go, in the home.
pub const MARKERS: &str = "imports";
/// Every imported thread's id starts with this.
pub const ID_PREFIX: &str = "v05-";

/// The import's codes, each in `h7_errors::BUILTIN`.
pub mod codes {
    /// A run carried everything it found.
    pub const DONE: &str = h7_errors::codes::IMPORT05_DONE.as_str();
    pub const DONE_NEXT: &str =
        "nothing to do: the 0.5 threads are listed with the others; the backup folder stays";
    /// A run could not carry some items; the notice names them.
    pub const PARTIAL: &str = h7_errors::codes::IMPORT05_PARTIAL.as_str();
    pub const PARTIAL_NEXT: &str = "the items named stay in the backup folder; run h7-server import-0.5 <backup folder> to try them again";
    /// A thread's 0.5 transcript could not be read.
    pub const TRANSCRIPT: &str = h7_errors::codes::IMPORT05_TRANSCRIPT.as_str();
    pub const TRANSCRIPT_NEXT: &str = "the thread works and its agent still has the chat; the backup folder keeps what H7 0.5 wrote";
    /// Messages queued in 0.5 were not sent.
    pub const QUEUED: &str = h7_errors::codes::IMPORT05_QUEUED.as_str();
    pub const QUEUED_NEXT: &str = "send them again if they are still needed";
    /// The last 0.5 turn was cut short.
    pub const INTERRUPTED: &str = h7_errors::codes::IMPORT05_INTERRUPTED.as_str();
    pub const INTERRUPTED_NEXT: &str = "ask the agent to go on, or check what it changed";
    /// A 0.5 warning or notice carried into the thread.
    pub const NOTICE: &str = h7_errors::codes::IMPORT05_NOTICE.as_str();
    pub const NOTICE_NEXT: &str = "read it; it is what H7 0.5 last said about this thread";
}

/// One item the run could not carry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failed {
    /// What it was: a file, a thread (`thread <0.5 id>`).
    pub item: String,
    /// The error code of the cause.
    pub code: String,
    pub why: String,
}

/// What one run did; written as the run's record.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Report {
    /// The backup folder's name.
    pub backup: String,
    pub finished_ms: u64,
    /// Threads written by this run.
    pub threads: u64,
    /// Threads an earlier run wrote already.
    pub already: u64,
    /// Entries written by this run.
    pub entries: u64,
    /// Session rules 0.6 does not keep, left out.
    pub rules_dropped: u64,
    /// Settings carried: `threads/rules.json`, `config.toml`, plugin
    /// `settings.toml` files.
    pub carried: Vec<String>,
    /// What stays only in the backup, and why (lines for the person).
    pub left: Vec<String>,
    pub failed: Vec<Failed>,
}

impl Report {
    /// The run's result: its code, what it did and failed, and the next step.
    pub fn summary(&self) -> (&'static str, String, &'static str) {
        let mut detail = format!(
            "H7 0.5 import from {}: {} thread(s) imported, {} already there",
            self.backup, self.threads, self.already
        );
        for c in &self.carried {
            detail.push_str(&format!("; {c}"));
        }
        for l in &self.left {
            detail.push_str(&format!("; {l}"));
        }
        if self.failed.is_empty() {
            return (codes::DONE, detail, codes::DONE_NEXT);
        }
        detail.push_str(&format!("; {} item(s) not imported:", self.failed.len()));
        for f in &self.failed {
            detail.push_str(&format!(" {} ({}: {});", f.item, f.code, f.why));
        }
        (codes::PARTIAL, detail, codes::PARTIAL_NEXT)
    }

    /// The coded notice that ends a run, about `node`.
    pub fn notice(&self, node: &Address) -> Notice {
        let (code, detail, next) = self.summary();
        Notice::new(code, node.clone(), detail, next)
    }
}

/// `<home>/imports/0.5-<backup folder name>.json`.
pub fn marker(home: &Path, backup: &Path) -> PathBuf {
    let name = backup
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    home.join(MARKERS).join(format!("0.5-{name}.json"))
}

/// The backup folders in `home` no run has finished, oldest first.
pub fn pending(home: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    let entries = match std::fs::read_dir(home) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(BACKUP_PREFIX)
            && entry.path().is_dir()
            && !marker(home, &entry.path()).try_exists()?
        {
            out.push(entry.path());
        }
    }
    // `backup-0.5-<secs>[-n]`: by time, then suffix.
    out.sort_by_key(|p| {
        let name = p
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let rest = name.trim_start_matches(BACKUP_PREFIX).to_string();
        let mut parts = rest
            .split('-')
            .map(|s| s.parse::<u64>().unwrap_or(u64::MAX));
        (
            parts.next().unwrap_or(u64::MAX),
            parts.next().unwrap_or(0),
            name,
        )
    });
    Ok(out)
}

/// What a run writes into.
pub struct Target<'a> {
    pub home: &'a Path,
    pub store: &'a Store,
    /// `h7://<owner>/<node>`.
    pub node: &'a Address,
    /// The limits of a new top-level thread here.
    pub limits: &'a h7_identity::Limits,
    /// The agent CLI's own chat folder, if known.
    pub claude_dir: Option<&'a Path>,
    pub now_ms: u64,
}

fn failed(item: String, code: &str, why: impl ToString) -> Failed {
    Failed {
        item,
        code: code.to_string(),
        why: why.to_string(),
    }
}

fn unreadable(u: Unreadable) -> Failed {
    failed(u.item, codes::PARTIAL, u.why)
}

/// Imports `backup` into `target`. Never fails as a whole: what it cannot
/// carry is in the report. Rebuilds the thread index from the logs once at
/// the end (a log written just before a crash may lack its index row).
pub async fn import(target: &Target<'_>, backup: &Path) -> Report {
    let mut report = Report {
        backup: backup
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        ..Report::default()
    };

    let (threads, bad) = old::read_threads(backup);
    report.failed.extend(bad.into_iter().map(unreadable));
    let (chats, bad) = old::read_chats(backup);
    report.failed.extend(bad.into_iter().map(unreadable));

    let ctx = thread::Ctx {
        backup,
        claude_dir: target.claude_dir,
        limits: target.limits,
        now_ms: target.now_ms,
    };
    for old in &threads {
        let label = format!(
            "thread {}",
            old.id.clone().unwrap_or_else(|| old.chat_id.clone())
        );
        let id = thread::thread_id(target.node, old);
        let me = match target.node.child("thread", &id) {
            Ok(me) => me,
            Err(e) => {
                report.failed.push(failed(label, codes::PARTIAL, e));
                continue;
            }
        };
        let built = match thread::build(&me, old, chats.get(&old.chat_id), &ctx) {
            Ok(b) => b,
            Err(why) => {
                report.failed.push(failed(label, why.code(), why));
                continue;
            }
        };
        let n = built.entries.len() as u64;
        match target.store.logs().import_thread(&me, built.entries).await {
            Ok(_) => {
                report.threads += 1;
                report.entries += n;
                report.rules_dropped += built.rules_dropped as u64;
            }
            Err(StoreError::NotEmpty { .. }) => report.already += 1,
            Err(e) => report.failed.push(failed(label, e.code().as_str(), e)),
        }
    }
    if report.threads > 0
        && let Err(e) = target.store.rebuild_index().await
    {
        report
            .failed
            .push(failed("the thread index".into(), e.code().as_str(), e));
    }

    match settings::carry_rules(backup, target.home) {
        Ok(Carried::Written(what)) => report
            .carried
            .push(format!("{what} into threads/rules.json")),
        Ok(Carried::Kept) => report
            .left
            .push("rules.json: the 0.6 threads/rules.json was kept".into()),
        Ok(Carried::Nothing) => {}
        Err(u) => report.failed.push(unreadable(u)),
    }
    match settings::carry_config(backup, target.home) {
        Ok(Carried::Written(what)) => report.carried.push(format!("{what} into config.toml")),
        Ok(Carried::Kept) => report
            .left
            .push("config.toml: the 0.6 config.toml was kept".into()),
        Ok(Carried::Nothing) => {}
        Err(u) => report.failed.push(unreadable(u)),
    }
    match settings::carry_plugin_settings(backup, target.home) {
        Ok(p) => {
            if !p.written.is_empty() {
                report.carried.push(format!(
                    "plugin settings into plugins/<name>/settings.toml: {}",
                    p.written.join(", ")
                ));
            }
            if !p.kept.is_empty() {
                report.left.push(format!(
                    "plugin settings already set in 0.6 were kept: {}",
                    p.kept.join(", ")
                ));
            }
            report.failed.extend(p.failed.into_iter().map(unreadable));
        }
        Err(u) => report.failed.push(unreadable(u)),
    }
    if report.rules_dropped > 0 {
        report.left.push(format!(
            "{} session rule(s) 0.6 does not keep",
            report.rules_dropped
        ));
    }
    let plugins = old::plugins(backup);
    if !plugins.is_empty() {
        report.left.push(format!(
            "0.5 plugins (install their 0.6 versions from the registry): {}",
            plugins.join(", ")
        ));
    }
    // Plugin secrets join the 0.6 secrets.toml as they were (names only in
    // the report; a value is never shown or logged).
    match h7_svc_secrets::add_plugin_secrets(
        &target.home.join(old::SECRETS),
        &backup.join(old::SECRETS),
    ) {
        Ok(added) if !added.is_empty() => report.carried.push(format!(
            "plugin secrets into secrets.toml: {}",
            added.join(", ")
        )),
        Ok(_) => {}
        Err(e) => report
            .failed
            .push(failed(old::SECRETS.into(), codes::PARTIAL, e)),
    }
    report.finished_ms = target.now_ms;
    report
}

/// Records the run in `<home>/imports/`, so the next start skips `backup`.
pub fn write_marker(home: &Path, backup: &Path, report: &Report) -> std::io::Result<()> {
    let path = marker(home, backup);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let bytes = serde_json::to_vec_pretty(report).map_err(std::io::Error::other)?;
    h7_store::atomic::write(&path, &bytes)
}

/// The agent CLI's own chat folder: `CLAUDE_CONFIG_DIR`, else `.claude` in
/// the user's home.
pub fn claude_dir() -> Option<PathBuf> {
    // h7-lint: allow(agent-name) where the CLI keeps the chats it stores itself
    if let Some(dir) = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    std::env::home_dir().map(|h| h.join(".claude"))
}

/// Unix ms now.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// Every pending backup of `target.home`, each recorded once it is done.
/// A record that cannot be written is one more failure in its report (the
/// next start runs that backup again and skips what is there).
pub async fn run_pending(target: &Target<'_>) -> Result<Vec<Report>, std::io::Error> {
    let mut reports = Vec::new();
    for backup in pending(target.home)? {
        let mut report = import(target, &backup).await;
        if let Err(e) = write_marker(target.home, &backup, &report) {
            report.failed.push(failed(
                format!("the record {}", marker(target.home, &backup).display()),
                codes::PARTIAL,
                e,
            ));
        }
        reports.push(report);
    }
    Ok(reports)
}

/// `h7-server import-0.5 <backup folder> [--home <dir>]`: imports one
/// backup again (a finished run's record does not stop it; threads already
/// imported are skipped) and records the run. The server must be stopped:
/// the store's home lock is taken, as by `serve`.
pub fn cli(home: Option<&Path>, backup: &Path) -> Result<Report, crate::error::ServerError> {
    use crate::error::ServerError;
    let home = crate::boot::resolve_home(home);
    let booted = crate::boot::boot(&home, false)?;
    let backup = if backup.is_relative() && !backup.exists() {
        home.join(backup)
    } else {
        backup.to_path_buf()
    };
    if !backup.is_dir() {
        return Err(ServerError::Usage(format!(
            "{} is not a folder; give a backup-0.5-<time> folder of the home",
            backup.display()
        )));
    }
    let limits_cfg = booted.config.limits();
    let cfg =
        h7_store::StoreConfig::new(&home).with_sync_window_ms(u64::from(limits_cfg.sync_window_ms));
    let store = Store::open(cfg).map_err(crate::node::store_error)?;
    let name = crate::node::NodeName::load_or_create(&home)?;
    let node = name.address()?;
    let now = now_ms();
    let limits =
        h7_threads::grants::root_limits(&name.owner, None, booted.config.isolation(), now / 1000)
            .map_err(|e| ServerError::start("the thread limits", e))?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| ServerError::start("the runtime", e))?;
    let claude = claude_dir();
    let report = runtime.block_on(async {
        let target = Target {
            home: &home,
            store: &store,
            node: &node,
            limits: &limits,
            claude_dir: claude.as_deref(),
            now_ms: now,
        };
        let mut report = import(&target, &backup).await;
        if let Err(e) = write_marker(&home, &backup, &report) {
            report.failed.push(failed(
                format!("the record {}", marker(&home, &backup).display()),
                codes::PARTIAL,
                e,
            ));
        }
        if let Err(e) = store.close().await {
            tracing::warn!(code = %e.code(), "the store did not close cleanly: {e}");
        }
        report
    });
    Ok(report)
}
