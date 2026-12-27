//! The secrets service (spec 8): secrets go in, never out. No call returns
//! a value. Values are read only to redact text, through the vault's
//! injection seam, and are held in zeroed buffers while they are.
//!
//! The file is `<home>/secrets.toml`, in the Warden's own vault format
//! (`Vault::to_toml`, spec 3). It is written with
//! `h7_store::atomic::write`, whose temp file is owner-only (0600 on
//! Unix) before a byte is written, so no one else ever reads it.

mod legacy;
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
use tokio::sync::Mutex;
use zeroize::Zeroizing;

pub use redact::{MIN_REDACT, redact_with};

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

/// `load`, refusing a file that holds entries the vault would drop when
/// rewritten (0.5 plugin secrets). Checked after `load`, so a file others
/// can read is refused before its bytes are read here.
fn load_for_write(file: &Path) -> Result<Vault, SecretsError> {
    let vault = load(file)?;
    if legacy::has_foreign(file, MAX_VAULT_BYTES).map_err(|e| failed(e.kind()))? {
        return Err(failed(legacy::FOREIGN));
    }
    Ok(vault)
}

/// Writes the vault in the Warden's format, then syncs the folder so the
/// rename survives a crash.
fn save(file: &Path, vault: &Vault) -> Result<(), SecretsError> {
    let dir = file.parent().filter(|d| !d.as_os_str().is_empty());
    if let Some(dir) = dir {
        std::fs::create_dir_all(dir).map_err(|e| failed(e.kind()))?;
    }
    {
        let text = vault.to_toml();
        h7_store::atomic::write(file, text.as_bytes()).map_err(|e| failed(e.kind()))?;
    }
    if let Some(dir) = dir {
        h7_store::atomic::sync_dir(dir).map_err(|e| failed(e.kind()))?;
    }
    Ok(())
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
                let mut vault = load_for_write(&file)?;
                vault.insert(n, value);
                save(&file, &vault)
            })
            .await?;
            Ok(s::SetReply {})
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
                    let mut vault = load_for_write(&file)?;
                    let removed = vault.remove(&n);
                    if removed {
                        save(&file, &vault)?;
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
