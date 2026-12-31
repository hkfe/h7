//! The secrets service (spec 8): secrets go in, never out. No call returns
//! a value. Values are read only to redact text, through the vault's
//! injection seam, and are held in zeroed buffers while they are.
//!
//! The file is `<home>/secrets.toml`, in the Warden's own vault format
//! (`Vault::to_toml`, spec 3), with the plugins' own secrets in
//! `[plugins.<name>]` tables beside it, as 0.5 kept them ([`plugins`]:
//! read only to put one in a plugin's own request header). It is written with
//! `h7_store::atomic::write`, whose temp file is owner-only (0600 on
//! Unix) before a byte is written, so no one else ever reads it.

mod plugins;
mod redact;

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use h7_services_api::errors::SecretsError;
use h7_services_api::pb::secrets as s;
use h7_services_api::rt;
use h7_services_api::secrets::{self, SecretsService};
use h7_services_host::{CallCtx, Hosted};
use h7_warden::{MAX_VAULT_BYTES, SecretName, SecretSink, SecretValue, Vault, VaultError};
use plugins::{PluginSecrets, Unusable};
use tokio::sync::Mutex;
use zeroize::Zeroizing;

pub use redact::{MIN_REDACT, hide_with, redact_with};

/// The secrets service over one vault file.
pub struct Secrets {
    file: PathBuf,
    /// Orders this service's read-modify-writes of the file (the host runs
    /// many calls at once). Not shared with any other system: one secrets
    /// service per node serves `secrets.toml`. Readers take no lock: the
    /// atomic rename shows them the old file or the new one.
    write: Arc<Mutex<()>>,
}

impl Secrets {
    /// The service over `file`, normally `<home>/secrets.toml`. A missing
    /// file is an empty vault; it is made on the first `set`.
    pub fn new(file: PathBuf) -> Secrets {
        Secrets {
            file,
            write: Arc::new(Mutex::new(())),
        }
    }

    async fn blocking<T: Send + 'static>(
        &self,
        f: impl FnOnce(PathBuf) -> Result<T, SecretsError> + Send + 'static,
    ) -> Result<T, SecretsError> {
        let file = self.file.clone();
        tokio::task::spawn_blocking(move || f(file))
            .await
            .map_err(failed)?
    }
}

fn failed(why: impl ToString) -> SecretsError {
    SecretsError::SecretsFailed {
        why: why.to_string(),
    }
}

/// A Warden vault error with its `h7/vault_*` code in front, since the
/// Warden's messages carry no code. Its messages never quote a value.
fn vault_failed(e: VaultError) -> SecretsError {
    failed(format!("{}: {e}", e.code()))
}

fn name(n: &str) -> Result<SecretName, SecretsError> {
    SecretName::new(n).map_err(|_| SecretsError::SecretsBadName { name: n.to_owned() })
}

/// Collects injected values into zeroed strings. No `Debug`: it holds values.
struct Collect(Vec<(String, Zeroizing<String>)>);

impl SecretSink for Collect {
    fn put_secret(&mut self, key: &str, value: &str) {
        self.0
            .push((key.to_owned(), Zeroizing::new(value.to_owned())));
    }
}

/// The vault in `file`; a missing file is an empty vault. Errors carry the
/// Warden's `h7/vault_*` code and never a value.
fn load(file: &Path) -> Result<Vault, SecretsError> {
    Vault::load(file).map_err(vault_failed)
}

/// Every stored value, by name, in name order.
fn values(file: &Path) -> Result<Vec<(String, Zeroizing<String>)>, SecretsError> {
    let vault = load(file)?;
    let wanted: Vec<(&str, &SecretName)> = vault.names().map(|n| (n.as_str(), n)).collect();
    let mut sink = Collect(Vec::new());
    vault.inject(&wanted, &mut sink).map_err(vault_failed)?;
    Ok(sink.0)
}

/// What a rewrite keeps: the vault and the plugins' tables.
struct Whole {
    vault: Vault,
    plugins: PluginSecrets,
}

/// The file's `[plugins.<name>]` tables. Call after `load`, so a file
/// others can read is refused before its bytes are read here.
fn plugin_tables(file: &Path) -> Result<PluginSecrets, SecretsError> {
    let Some(bytes) = plugins::read_bytes(file, MAX_VAULT_BYTES).map_err(|e| failed(e.kind()))?
    else {
        return Ok(PluginSecrets::default());
    };
    plugins::parse(&bytes).map_err(|u| match u {
        Unusable::Foreign => failed(plugins::FOREIGN),
        Unusable::Unreadable(why) => failed(format!("secrets.toml is {why}")),
    })
}

/// `load` and the plugin tables, refusing a file that holds entries a
/// rewrite would drop.
fn load_for_write(file: &Path) -> Result<Whole, SecretsError> {
    let vault = load(file)?;
    let plugins = plugin_tables(file)?;
    Ok(Whole { vault, plugins })
}

/// Writes the vault in the Warden's format and the plugin tables after
/// it, then syncs the folder so the rename survives a crash.
fn save(file: &Path, whole: &Whole) -> Result<(), SecretsError> {
    let dir = file.parent().filter(|d| !d.as_os_str().is_empty());
    if let Some(dir) = dir {
        std::fs::create_dir_all(dir).map_err(|e| failed(e.kind()))?;
    }
    {
        let vault = whole.vault.to_toml();
        let plugins = whole.plugins.to_toml();
        let mut text = Zeroizing::new(String::with_capacity(vault.len() + plugins.len()));
        text.push_str(&vault);
        text.push_str(&plugins);
        h7_store::atomic::write(file, text.as_bytes()).map_err(|e| failed(e.kind()))?;
    }
    if let Some(dir) = dir {
        h7_store::atomic::sync_dir(dir).map_err(|e| failed(e.kind()))?;
    }
    Ok(())
}

/// A plugin name or a setting key as `set_plugin` takes it: 1 to 40 of
/// a-z, 0-9, `-` and `_`, a letter first (the plugin name and setting key
/// rules together).
fn plugin_part(n: &str) -> bool {
    let b = n.as_bytes();
    matches!(b.first(), Some(c) if c.is_ascii_lowercase())
        && b.len() <= 40
        && b.iter()
            .all(|&c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-' || c == b'_')
}

/// The value of plugin `plugin`'s secret setting `key` in `file`
/// (`<home>/secrets.toml`), if set to a non-empty string. Only the net
/// service calls this, to put the value in a request header of that same
/// plugin; the value is never returned by any call. A file others can
/// read is refused (the Warden's rule), before its bytes are read.
pub fn plugin_value(
    file: &Path,
    plugin: &str,
    key: &str,
) -> Result<Option<Zeroizing<String>>, SecretsError> {
    load(file)?;
    let tables = plugin_tables_lenient(file)?;
    Ok(tables.get(plugin, key).cloned())
}

/// The keys of `plugin` that have a value in `file`, in order. Names only.
pub fn plugin_keys(file: &Path, plugin: &str) -> Result<Vec<String>, SecretsError> {
    load(file)?;
    Ok(plugin_tables_lenient(file)?.keys(plugin))
}

/// Every value in `file` (`<home>/secrets.toml`), the vault's and each
/// plugin's, in zeroed buffers: what a plugin's log hides
/// ([`hide_with`]). Named `<name>` and `plugins.<plugin>.<key>`; a missing
/// file has none. The caller drops them as soon as the text is hidden.
pub fn known_values(file: &Path) -> Result<Vec<(String, Zeroizing<String>)>, SecretsError> {
    let mut out = values(file)?;
    for (plugin, keys) in plugin_tables_lenient(file)?.0 {
        for (key, value) in keys {
            if !value.is_empty() {
                out.push((format!("plugins.{plugin}.{key}"), value));
            }
        }
    }
    Ok(out)
}

/// The plugin tables for reading: a file that also holds something a
/// rewrite would drop still gives its plugin tables (reading drops
/// nothing). Only an unreadable file fails.
fn plugin_tables_lenient(file: &Path) -> Result<PluginSecrets, SecretsError> {
    let Some(bytes) = plugins::read_bytes(file, MAX_VAULT_BYTES).map_err(|e| failed(e.kind()))?
    else {
        return Ok(PluginSecrets::default());
    };
    match plugins::parse(&bytes) {
        Ok(p) => Ok(p),
        Err(Unusable::Unreadable(why)) => Err(failed(format!("secrets.toml is {why}"))),
        Err(Unusable::Foreign) => Ok(plugins::parse_plugins_only(&bytes)),
    }
}

/// Adds the 0.5 plugin secrets of `from` (a 0.5 `secrets.toml`, read
/// as is) to `file` (`<home>/secrets.toml`): each `[plugins.<name>]` value
/// `file` does not have yet. A value `file` has already is kept. Returns
/// the plugins that got a value (names only; no value is ever shown). Run
/// before the secrets service starts (the 0.5 import): it takes no lock.
pub fn add_plugin_secrets(file: &Path, from: &Path) -> Result<Vec<String>, SecretsError> {
    let Some(bytes) = plugins::read_bytes(from, MAX_VAULT_BYTES).map_err(|e| failed(e.kind()))?
    else {
        return Ok(Vec::new());
    };
    let old = plugins::parse_plugins_only(&bytes);
    drop(bytes);
    if old.plugins().is_empty() {
        return Ok(Vec::new());
    }
    let mut whole = load_for_write(file)?;
    let mut added = Vec::new();
    for (plugin, keys) in old.0 {
        let mine = whole.plugins.0.entry(plugin.clone()).or_default();
        let mut any = false;
        for (key, value) in keys {
            if value.is_empty() {
                continue;
            }
            if mine.get(&key).is_none_or(|v| v.is_empty()) {
                mine.insert(key, value);
                any = true;
            }
        }
        if any {
            added.push(plugin);
        }
    }
    if !added.is_empty() {
        save(file, &whole)?;
    }
    Ok(added)
}

/// The value of a server environment variable, for `redact`'s
/// `extra_names`. Names that cannot be variables are skipped.
fn env_value(name: &str) -> Option<Zeroizing<String>> {
    if name.is_empty() || name.contains(['=', '\0']) {
        return None;
    }
    let value = std::env::var_os(OsStr::new(name))?;
    value.into_string().ok().map(Zeroizing::new)
}

impl SecretsService<CallCtx> for Secrets {
    fn set<'a>(
        &'a self,
        _ctx: &'a CallCtx,
        req: s::SetRequest,
    ) -> rt::BoxFuture<'a, Result<s::SetReply, SecretsError>> {
        Box::pin(async move {
            let s::SetRequest { name: raw, value } = req;
            // Moved into its zeroed home first, so every path below,
            // errors included, wipes it.
            let value = SecretValue::new(value);
            let n = name(&raw)?;
            let _guard = self.write.lock().await;
            self.blocking(move |file| {
                let mut whole = load_for_write(&file)?;
                whole.vault.insert(n, value);
                save(&file, &whole)
            })
            .await?;
            Ok(s::SetReply {})
        })
    }

    fn set_plugin<'a>(
        &'a self,
        _ctx: &'a CallCtx,
        req: s::SetPluginRequest,
    ) -> rt::BoxFuture<'a, Result<s::SetPluginReply, SecretsError>> {
        Box::pin(async move {
            let s::SetPluginRequest { plugin, key, value } = req;
            // Into its zeroed home first, so every path below wipes it.
            let value = Zeroizing::new(value);
            for n in [&plugin, &key] {
                if !plugin_part(n) {
                    return Err(SecretsError::SecretsBadName { name: n.clone() });
                }
            }
            let _guard = self.write.lock().await;
            self.blocking(move |file| {
                let mut whole = load_for_write(&file)?;
                let keys = whole.plugins.0.entry(plugin.clone()).or_default();
                if value.is_empty() {
                    keys.remove(&key);
                } else {
                    keys.insert(key, value);
                }
                if whole.plugins.0.get(&plugin).is_some_and(|k| k.is_empty()) {
                    whole.plugins.0.remove(&plugin);
                }
                save(&file, &whole)
            })
            .await?;
            Ok(s::SetPluginReply {})
        })
    }

    fn remove<'a>(
        &'a self,
        _ctx: &'a CallCtx,
        req: s::RemoveRequest,
    ) -> rt::BoxFuture<'a, Result<s::RemoveReply, SecretsError>> {
        Box::pin(async move {
            let n = name(&req.name)?;
            let _guard = self.write.lock().await;
            let removed = self
                .blocking(move |file| {
                    let mut whole = load_for_write(&file)?;
                    let removed = whole.vault.remove(&n);
                    if removed {
                        save(&file, &whole)?;
                    }
                    Ok(removed)
                })
                .await?;
            Ok(s::RemoveReply { removed })
        })
    }

    fn names<'a>(
        &'a self,
        _ctx: &'a CallCtx,
        _req: s::NamesRequest,
    ) -> rt::BoxFuture<'a, Result<s::NamesReply, SecretsError>> {
        Box::pin(async move {
            let names = self
                .blocking(|file| {
                    Ok(load(&file)?
                        .names()
                        .map(|n| n.as_str().to_owned())
                        .collect())
                })
                .await?;
            Ok(s::NamesReply { names })
        })
    }

    fn names_in<'a>(
        &'a self,
        _ctx: &'a CallCtx,
        req: s::NamesInRequest,
    ) -> rt::BoxFuture<'a, Result<s::NamesInReply, SecretsError>> {
        Box::pin(async move {
            let vals = self.blocking(|file| values(&file)).await?;
            Ok(s::NamesInReply {
                names: redact::names_in(&req.text, &vals),
            })
        })
    }

    fn redact<'a>(
        &'a self,
        _ctx: &'a CallCtx,
        req: s::RedactRequest,
    ) -> rt::BoxFuture<'a, Result<s::RedactReply, SecretsError>> {
        Box::pin(async move {
            let mut vals = self.blocking(|file| values(&file)).await?;
            for env in &req.extra_names {
                if let Some(v) = env_value(env) {
                    vals.push((env.clone(), v));
                }
            }
            Ok(s::RedactReply {
                text: redact_with(&req.text, &vals),
            })
        })
    }
}

impl Hosted for Secrets {
    fn key(&self) -> &'static str {
        "secrets"
    }

    fn dispatch<'a>(
        &'a self,
        ctx: &'a CallCtx,
        method: &str,
        args: &[u8],
    ) -> Result<rt::Dispatched<'a>, rt::ServiceError> {
        secrets::dispatch(self, ctx, method, args)
    }
}
