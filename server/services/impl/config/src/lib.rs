//! The config service: the effective `[limits]` and `[isolation]` with
//! where each value came from, and each plugin's settings file.
//!
//! The configuration is loaded once at server start (Plan 11a) and handed
//! in as an `Arc`; an edited `config.toml` shows after a restart. A
//! plugin's settings are `<home>/plugins/<name>/settings.toml`, a file the
//! user owns. A save writes it atomically only when the caller's `rev` is
//! still the file's, then appends `config.plugin_settings_saved` to the
//! service's own log and sends it to its subscribers, so watchers (Plan
//! 10's plugin host) learn of it.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};

use h7_config::Source;
use h7_kernel::{Address, Hash, MsgId};
use h7_services_api::config::{self, ConfigService};
use h7_services_api::errors::ConfigError;
use h7_services_api::pb::config as c;
use h7_services_api::rt;
use h7_services_host::own_log::{append_and_publish, append_event};
use h7_services_host::{CallCtx, Hosted, Subscriptions, denied, internal};
use h7_store::store::Store;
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
    "limits.process_pool",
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

/// The largest settings file read or saved, in bytes: the whole file goes
/// back in a reply, so a stray huge file must not be loaded.
pub const MAX_SETTINGS: usize = 1 << 20;

/// A TOML error without the source text: `toml`'s `Display` prints the
/// offending line, and settings can hold tokens, so only the message and
/// where it is go into `why` (and so into replies and logs).
fn toml_why(text: &str, e: &toml::de::Error) -> String {
    let Some(span) = e.span() else {
        return e.message().to_owned();
    };
    let head = text.get(..span.start).unwrap_or("");
    let line = head.matches('\n').count() + 1;
    let column = head.rsplit('\n').next().unwrap_or("").chars().count() + 1;
    format!("{} at line {line}, column {column}", e.message())
}

/// A settings file's bytes, at most `MAX_SETTINGS`; a missing file has
/// none. Blocking: call it from `spawn_blocking`.
fn read_capped(file: &Path) -> Result<Vec<u8>, ConfigError> {
    use std::io::Read;
    let opened = match std::fs::File::open(file) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => {
            return Err(ConfigError::Other(internal(format!(
                "{}: {e}",
                file.display()
            ))));
        }
    };
    let mut bytes = Vec::new();
    opened
        .take(MAX_SETTINGS as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| ConfigError::Other(internal(format!("{}: {e}", file.display()))))?;
    if bytes.len() > MAX_SETTINGS {
        return Err(bad(format!(
            "{} is over the {MAX_SETTINGS} byte limit; fix or delete it by hand",
            file.display()
        )));
    }
    Ok(bytes)
}

async fn read_raw(file: &Path) -> Result<Vec<u8>, ConfigError> {
    let at = file.to_path_buf();
    tokio::task::spawn_blocking(move || read_capped(&at))
        .await
        .map_err(|e| ConfigError::Other(internal(format!("reading {}: {e}", file.display()))))?
}

/// Where a plugin's settings live.
struct Spot {
    dir: PathBuf,
    file: PathBuf,
}

/// One save, owned, so it runs to its end on its own task even when the
/// caller's call is aborted (the host aborts a call on `cancel`).
struct Save {
    store: Arc<Store>,
    spot: Spot,
    plugin: String,
    values_toml: String,
    rev: String,
    log: Address,
    actor: Address,
    cause: MsgId,
    taint: u32,
    subs: Weak<Subscriptions>,
}

impl Save {
    async fn run(self) -> Result<c::SavePluginSettingsReply, ConfigError> {
        let Save {
            store,
            spot,
            plugin,
            values_toml,
            rev,
            log,
            actor,
            cause,
            taint,
            subs,
        } = self;
        // Stale is checked first, as in 0.5, on the raw bytes: a file that
        // is not UTF-8 can still be saved over with its rev.
        if rev_of(&read_raw(&spot.file).await?) != rev {
            return Err(ConfigError::ConfigStale { plugin });
        }
        values_toml
            .parse::<toml::Table>()
            .map_err(|e| bad(toml_why(&values_toml, &e)))?;
        let bytes = values_toml.into_bytes();
        let rev = rev_of(&bytes);
        let shown = spot.file.display().to_string();
        tokio::task::spawn_blocking(move || -> std::io::Result<()> {
            std::fs::create_dir_all(&spot.dir)?;
            h7_store::atomic::write(&spot.file, &bytes)?;
            h7_store::atomic::sync_dir(&spot.dir)
        })
        .await
        .map_err(|e| ConfigError::Other(internal(format!("saving {shown}: {e}"))))?
        .map_err(|e| ConfigError::Other(internal(format!("{shown}: {e}"))))?;
        let ev = c::PluginSettingsSavedEvent {
            plugin,
            rev: rev.clone(),
        };
        let kind = "config.plugin_settings_saved";
        match subs.upgrade() {
            Some(subs) => {
                append_and_publish(&store, &subs, &log, &actor, kind, &ev, Some(cause), taint).await
            }
            None => append_event(&store, &log, &actor, kind, &ev, Some(cause), taint).await,
        }
        .map_err(ConfigError::Other)?;
        Ok(c::SavePluginSettingsReply { rev })
    }
}

pub struct Configuration {
    config: Arc<h7_config::Config>,
    home: PathBuf,
    store: Arc<Store>,
    /// One save at a time, from its rev check to its log entry: two saves
    /// on the same rev must not both pass the check (one would be lost),
    /// and the log keeps the file's write order. The guard moves into the
    /// save's own task, so an aborted call still holds it until its write
    /// and event are done. Saves are rare and human-paced.
    write: Arc<Mutex<()>>,
    /// Where `plugin_settings_saved` is sent; none only logs it. Weak:
    /// the bus holds the router, and the Warden's classifier holds this
    /// service, so a strong one would keep the kernel and the store alive.
    subs: Weak<Subscriptions>,
}

impl Configuration {
    pub fn new(config: Arc<h7_config::Config>, home: PathBuf, store: Arc<Store>) -> Configuration {
        Configuration {
            config,
            home,
            store,
            write: Arc::new(Mutex::new(())),
            subs: Weak::new(),
        }
    }

    /// Also sends each `plugin_settings_saved` to the node's subscribers.
    #[must_use]
    pub fn with_subs(mut self, subs: &Arc<Subscriptions>) -> Configuration {
        self.subs = Arc::downgrade(subs);
        self
    }

    fn settings_file(&self, plugin: &str) -> Result<Spot, ConfigError> {
        if !valid_plugin(plugin) {
            return Err(bad(format!("{plugin:?} is not a plugin name")));
        }
        let dir = self.home.join("plugins").join(plugin);
        let file = dir.join("settings.toml");
        Ok(Spot { dir, file })
    }

    /// The file's text and rev; a missing file is empty, with rev `""`.
    async fn current(&self, file: &Path) -> Result<(String, String), ConfigError> {
        let bytes = read_raw(file).await?;
        let rev = rev_of(&bytes);
        let text = String::from_utf8(bytes).map_err(|_| {
            bad(format!(
                "{} is not UTF-8; fix or delete it by hand, or save over it with rev {rev}",
                file.display()
            ))
        })?;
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
                    process_pool: Some(l.process_pool),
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
            let spot = self.settings_file(&req.plugin)?;
            // The schema: a caller below I0 reads only its own plugin's.
            if ctx.runs_as().level() > 0 && ctx.plugin_name() != Some(req.plugin.as_str()) {
                return Err(ConfigError::Other(denied(format!(
                    "{} may read only its own plugin's settings, not those of {}",
                    ctx.caller(),
                    req.plugin
                ))));
            }
            let (values_toml, rev) = self.current(&spot.file).await?;
            Ok(c::PluginSettingsReply { values_toml, rev })
        })
    }

    fn save_plugin_settings<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: c::SavePluginSettingsRequest,
    ) -> rt::BoxFuture<'a, Result<c::SavePluginSettingsReply, ConfigError>> {
        Box::pin(async move {
            let spot = self.settings_file(&req.plugin)?;
            if req.values_toml.len() > MAX_SETTINGS {
                return Err(bad(format!(
                    "the settings are {} bytes, over the {MAX_SETTINGS} byte limit",
                    req.values_toml.len()
                )));
            }
            let one_writer = Arc::clone(&self.write).lock_owned().await;
            let save = Save {
                store: Arc::clone(&self.store),
                spot,
                plugin: req.plugin,
                values_toml: req.values_toml,
                rev: req.rev,
                log: ctx.service().clone(),
                actor: ctx.caller().clone(),
                cause: ctx.msg_id(),
                taint: ctx.taint().bits(),
                subs: self.subs.clone(),
            };
            // Dropping a JoinHandle does not abort its task: the check,
            // write and event happen together or not at all.
            tokio::spawn(async move {
                let _one_writer = one_writer;
                save.run().await
            })
            .await
            .map_err(|e| ConfigError::Other(internal(format!("saving settings: {e}"))))?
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
