//! The config service: the effective `[limits]` and `[isolation]` with
//! where each value came from, and each plugin's settings file.
//!
//! The configuration is loaded once at server start (Plan 11a) and handed
//! in as an `Arc`; an edited `config.toml` shows after a restart. A
//! plugin's settings are `<home>/plugins/<name>/settings.toml`, a file the
//! user owns. A save writes it atomically only when the caller's `rev` is
//! still the file's, then appends `config.plugin_settings_saved` to the
//! service's own log, so watchers (Plan 10's plugin host) learn of it.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use h7_config::Source;
use h7_kernel::Hash;
use h7_services_api::config::{self, ConfigService};
use h7_services_api::errors::ConfigError;
use h7_services_api::pb::config as c;
use h7_services_api::rt;
use h7_services_host::own_log::append_event;
use h7_services_host::{CallCtx, Hosted, denied, internal};
use h7_store::Store;
use tokio::sync::Mutex;

/// The keys `get` reports an origin for, in reply order.
pub const KEYS: &[&str] = &[
    "limits.hot_memory_mb",
    "limits.warm_threads",
    "limits.mailbox",
    "limits.helper_queue",
    "limits.helper_timeout_s",
    "limits.plugin_agents",
    "limits.sync_window_ms",
    "limits.log_size_mb",
    "limits.log_files",
    "isolation.default",
    "isolation.swarm_workers",
    "isolation.max",
];

/// The revision of a settings file's bytes: empty for no bytes (no file),
/// else their blake3 as 64 lowercase hex digits.
pub fn rev_of(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    Hash::of(bytes).to_string()
}

/// A short, stable token for the default layer; other layers as Plan 11a
/// names them (a file path, `environment variable H7_LIMITS_MAILBOX`).
fn source_text(source: &Source) -> String {
    match source {
        Source::Default => "default".to_owned(),
        other => other.to_string(),
    }
}

/// Windows device names: a folder by one of these names cannot be made.
const DEVICES: &[&str] = &["con", "prn", "aux", "nul"];

/// The 0.5 plugin name rule (`h7_manifest`'s `shaped_name`): a-z first,
/// then a-z, 0-9 and `-`, at most 40, and not a Windows device name.
fn valid_plugin(name: &str) -> bool {
    let b = name.as_bytes();
    let shaped = matches!(b.first(), Some(c) if c.is_ascii_lowercase())
        && b.len() <= 40
        && b.iter()
            .all(|&c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-');
    let device = DEVICES.contains(&name)
        || (b.len() == 4
            && (name.starts_with("com") || name.starts_with("lpt"))
            && b[3].is_ascii_digit());
    shaped && !device
}

fn bad(why: impl Into<String>) -> ConfigError {
    ConfigError::ConfigBadSettings { why: why.into() }
}

pub struct Configuration {
    config: Arc<h7_config::Config>,
    home: PathBuf,
    store: Arc<Store>,
    /// One save at a time, from its rev check to its log entry: two saves
    /// on the same rev must not both pass the check (one would be lost),
    /// and the log keeps the file's write order. It guards only this
    /// service's own file writes; saves are rare and human-paced.
    write: Mutex<()>,
}

impl Configuration {
    pub fn new(config: Arc<h7_config::Config>, home: PathBuf, store: Arc<Store>) -> Configuration {
        Configuration {
            config,
            home,
            store,
            write: Mutex::new(()),
        }
    }

    fn settings_file(&self, plugin: &str) -> Result<PathBuf, ConfigError> {
        if !valid_plugin(plugin) {
            return Err(bad(format!("{plugin:?} is not a plugin name")));
        }
        Ok(self.home.join("plugins").join(plugin).join("settings.toml"))
    }

    /// The file's text and rev; a missing file is empty, with rev `""`.
    async fn current(&self, file: &Path) -> Result<(String, String), ConfigError> {
        let bytes = match tokio::fs::read(file).await {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => {
                return Err(ConfigError::Other(internal(format!(
                    "{}: {e}",
                    file.display()
                ))));
            }
        };
        let rev = rev_of(&bytes);
        let text = String::from_utf8(bytes)
            .map_err(|_| bad(format!("{} is not UTF-8", file.display())))?;
        Ok((text, rev))
    }
}

impl ConfigService<CallCtx> for Configuration {
    fn get<'a>(
        &'a self,
        _ctx: &'a CallCtx,
        _req: c::GetRequest,
    ) -> rt::BoxFuture<'a, Result<c::GetReply, ConfigError>> {
        Box::pin(async move {
            let l = self.config.limits();
            let i = self.config.isolation();
            Ok(c::GetReply {
                limits: Some(c::LimitsInfo {
                    hot_memory_mb: l.hot_memory_mb,
                    warm_threads: l.warm_threads,
                    mailbox: l.mailbox,
                    helper_queue: l.helper_queue,
                    helper_timeout_s: l.helper_timeout_s,
                    plugin_agents: l.plugin_agents,
                    sync_window_ms: l.sync_window_ms,
                    log_size_mb: l.log_size_mb,
                    log_files: l.log_files,
                }),
                isolation: Some(c::IsolationInfo {
                    default: i.default.to_string(),
                    swarm_workers: i.swarm_workers.to_string(),
                    max: i.max.to_string(),
                }),
                origins: KEYS
                    .iter()
                    .map(|k| c::KeyOrigin {
                        key: (*k).to_owned(),
                        source: source_text(&self.config.origin(k)),
                    })
                    .collect(),
            })
        })
    }

    fn plugin_settings<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: c::PluginSettingsRequest,
    ) -> rt::BoxFuture<'a, Result<c::PluginSettingsReply, ConfigError>> {
        Box::pin(async move {
            let file = self.settings_file(&req.plugin)?;
            // The schema: a caller below I0 reads only its own plugin's.
            if ctx.runs_as().level() > 0 && ctx.plugin_name() != Some(req.plugin.as_str()) {
                return Err(ConfigError::Other(denied(format!(
                    "{} may read only its own plugin's settings, not those of {}",
                    ctx.caller(),
                    req.plugin
                ))));
            }
            let (values_toml, rev) = self.current(&file).await?;
            Ok(c::PluginSettingsReply { values_toml, rev })
        })
    }

    fn save_plugin_settings<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: c::SavePluginSettingsRequest,
    ) -> rt::BoxFuture<'a, Result<c::SavePluginSettingsReply, ConfigError>> {
        Box::pin(async move {
            let file = self.settings_file(&req.plugin)?;
            let _one_writer = self.write.lock().await;
            // Stale is checked first, as in 0.5.
            let (_, rev) = self.current(&file).await?;
            if rev != req.rev {
                return Err(ConfigError::ConfigStale { plugin: req.plugin });
            }
            req.values_toml
                .parse::<toml::Table>()
                .map_err(|e| bad(e.to_string()))?;
            let bytes = req.values_toml.into_bytes();
            let rev = rev_of(&bytes);
            let at = file.clone();
            tokio::task::spawn_blocking(move || -> std::io::Result<()> {
                let dir = at.parent().map(PathBuf::from).unwrap_or_default();
                std::fs::create_dir_all(&dir)?;
                h7_store::atomic::write(&at, &bytes)?;
                h7_store::atomic::sync_dir(&dir)
            })
            .await
            .map_err(|e| ConfigError::Other(internal(format!("saving {}: {e}", file.display()))))?
            .map_err(|e| ConfigError::Other(internal(format!("{}: {e}", file.display()))))?;
            let ev = c::PluginSettingsSavedEvent {
                plugin: req.plugin,
                rev: rev.clone(),
            };
            append_event(
                &self.store,
                ctx.service(),
                ctx.caller(),
                "config.plugin_settings_saved",
                &ev,
                Some(ctx.msg_id()),
                ctx.taint().bits(),
            )
            .await
            .map_err(ConfigError::Other)?;
            Ok(c::SavePluginSettingsReply { rev })
        })
    }
}

impl Hosted for Configuration {
    fn key(&self) -> &'static str {
        "config"
    }

    fn dispatch<'a>(
        &'a self,
        ctx: &'a CallCtx,
        method: &str,
        args: &[u8],
    ) -> Result<rt::Dispatched<'a>, rt::ServiceError> {
        config::dispatch(self, ctx, method, args)
    }
}
