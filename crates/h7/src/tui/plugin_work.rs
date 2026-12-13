//! What `/plugins` does off the UI thread: reads the local catalog
//! (`plugins.lock`, the cached registry indexes, the plugin folders) and runs
//! its ops. Files are placed with the same library code as `h7 plugin
//! install|update|remove` and `h7 registry update` (`h7-profile`), on a
//! blocking thread; the server is then asked to load, reload, enable,
//! disable or approve, as the CLI does. Only the server writes approvals.

use std::sync::Arc;

use h7_client::{Client, ClientError};
use h7_profile::git::Git;
use h7_profile::index::{Wanted, best_version, resolve};
use h7_profile::install::{Installer, UpdateOutcome};
use h7_profile::layout::Layout;
use h7_profile::lock::Lockfile;
use h7_profile::registry::{self, RegistriesFile};
use h7_profile::version::h7_version;
use h7_protocol::methods::method;
use h7_protocol::plugin::{
    PermissionSet, PluginApproveParams, PluginInfo, PluginListResult, PluginNameParams,
    PluginReloadParams, PluginState,
};
use h7_protocol::rpc::code;

use super::plugins::{
    Available, Catalog, LocalManifest, LockedPlugin, PluginOp, PluginOutcome, state_word,
};
use crate::cmd::install::{check_removable, load_indexes, read_permissions, update_one};

/// Reads the catalog of `layout`. Never fetches.
pub fn catalog(layout: &Layout) -> Result<Catalog, String> {
    let text = |e: anyhow::Error| format!("{e:#}");
    let lock = Lockfile::load(&layout.lock_file()).map_err(|e| text(e.into()))?;
    let indexes = load_indexes(layout).map_err(text)?;
    let registries = RegistriesFile::load(&layout.registries_file())
        .map_err(|e| text(e.into()))?
        .registries
        .len();
    let mut catalog = Catalog {
        locked: lock
            .plugins
            .iter()
            .map(|(name, l)| {
                (
                    name.clone(),
                    LockedPlugin {
                        version: l.version.clone(),
                        registry: l.registry.clone(),
                        source: l.source.clone(),
                    },
                )
            })
            .collect(),
        unfetched: indexes.unfetched,
        registries,
        ..Catalog::default()
    };
    for (registry, index) in &indexes.indexes {
        for entry in &index.entries {
            let latest = best_version(entry, h7_version());
            catalog.available.push(Available {
                registry: registry.clone(),
                name: entry.name.clone(),
                description: entry.description.clone(),
                source: entry.source.clone(),
                latest: latest.map(|v| v.version.clone()),
                permissions: latest.map(|v| v.permissions.clone()).unwrap_or_default(),
            });
        }
    }
    catalog
        .available
        .sort_by(|a, b| (&a.name, &a.registry).cmp(&(&b.name, &b.registry)));
    if let Ok(dirs) = std::fs::read_dir(layout.plugins_dir()) {
        for dir in dirs.flatten() {
            let path = dir.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()).map(str::to_owned) else {
                continue;
            };
            // A folder whose plugin.toml does not read shows what the server says.
            if let Ok(Some(manifest)) = h7_plugin::permissions::read_manifest(&path) {
                catalog.manifests.insert(
                    name,
                    LocalManifest {
                        description: manifest.description,
                        version: manifest.version.map(|v| v.to_string()),
                        permissions: manifest.permissions,
                    },
                );
            }
        }
    }
    Ok(catalog)
}

/// The catalog of this machine's `H7_HOME`, read on a blocking thread.
pub async fn load_catalog() -> Result<Catalog, String> {
    tokio::task::spawn_blocking(|| catalog(&Layout::current()))
        .await
        .unwrap_or_else(|e| Err(format!("reading the plugin catalog failed: {e}")))
}

/// Runs `op` against the server (and this machine's files). Never fails:
/// what went wrong is the outcome's error.
pub async fn run(client: Arc<Client>, op: PluginOp) -> PluginOutcome {
    run_in(client, op, Layout::current()).await
}

async fn run_in(client: Arc<Client>, op: PluginOp, layout: Layout) -> PluginOutcome {
    let done = |result: Result<String, String>| PluginOutcome {
        result,
        approve: None,
    };
    match op {
        PluginOp::Approve { name, permissions } => {
            let params = PluginApproveParams {
                name: name.clone(),
                permissions,
                approved: true,
            };
            match request::<_, PluginInfo>(&client, method::PLUGIN_APPROVE, params).await {
                Ok(info) => activated(&format!("approved {name}"), info),
                Err(e) => done(Err(e)),
            }
        }
        PluginOp::Enable(name) => {
            let what = format!("enabled {name}");
            match request::<_, PluginInfo>(
                &client,
                method::PLUGIN_ENABLE,
                PluginNameParams { name },
            )
            .await
            {
                Ok(info) => activated(&what, info),
                Err(e) => done(Err(e)),
            }
        }
        PluginOp::Disable(name) => done(
            request::<_, PluginInfo>(&client, method::PLUGIN_DISABLE, PluginNameParams { name })
                .await
                .map(|info| format!("disabled {}", info.name)),
        ),
        PluginOp::Install { registry, name } => {
            let placed = blocking(move || {
                let indexes = load_indexes(&layout)?.indexes;
                let wanted = Wanted {
                    registry: Some(registry),
                    name,
                    version: None,
                };
                let resolved = resolve(&indexes, &wanted, h7_version())?;
                let git = Git::from_env();
                Ok(Installer::new(&layout, &git, &read_permissions).install(&resolved)?)
            })
            .await;
            let placed = match placed {
                Ok(placed) => placed,
                Err(e) => return done(Err(e)),
            };
            let what = format!("installed {} {}", placed.name, placed.version);
            let params = PluginNameParams {
                name: placed.name.clone(),
            };
            match request::<_, PluginInfo>(&client, method::PLUGIN_ENABLE, params).await {
                Ok(info) => activated(&what, info),
                Err(e) => done(Err(format!("{what}, but the server did not load it: {e}"))),
            }
        }
        PluginOp::Update(name) => {
            let outcome = blocking({
                let name = name.clone();
                move || {
                    let lock = Lockfile::load(&layout.lock_file())?;
                    let indexes = load_indexes(&layout)?.indexes;
                    let wanted = Wanted {
                        registry: None,
                        name,
                        version: None,
                    };
                    update_one(&layout, &Git::from_env(), &indexes, &lock, wanted, false)
                }
            })
            .await;
            let (from, placed, changed) = match outcome {
                Ok(UpdateOutcome::UpToDate { version }) => {
                    return done(Ok(format!("{name} is up to date ({version})")));
                }
                Ok(UpdateOutcome::Updated {
                    from,
                    placed,
                    permissions_changed,
                }) => (from, placed, permissions_changed),
                Err(e) => return done(Err(e)),
            };
            let mut what = format!("updated {name} {from} -> {}", placed.version);
            if changed {
                what.push_str(", it asks for new permissions");
            }
            let params = PluginReloadParams {
                name: Some(name.clone()),
                force: true,
            };
            match request::<_, PluginListResult>(&client, method::PLUGIN_RELOAD, params).await {
                Ok(list) => match list.plugins.into_iter().find(|p| p.name == name) {
                    Some(info) => activated(&what, info),
                    None => done(Ok(what)),
                },
                Err(e) => done(Err(format!(
                    "{what}, but the server did not reload it: {e}"
                ))),
            }
        }
        PluginOp::Remove(name) => {
            let check = blocking({
                let layout = layout.clone();
                let name = name.clone();
                move || check_removable(&layout, &name)
            })
            .await;
            if let Err(e) = check {
                return done(Err(e));
            }
            // Stop it and forget its approval first, so nothing of it runs once its files go.
            let params = PluginApproveParams {
                name: name.clone(),
                permissions: PermissionSet::default(),
                approved: false,
            };
            match request::<_, PluginInfo>(&client, method::PLUGIN_APPROVE, params).await {
                Ok(_) => {}
                Err(e) if e.starts_with(NOT_FOUND) => {}
                Err(e) => return done(Err(e)),
            }
            let removed = blocking({
                let name = name.clone();
                move || {
                    let git = Git::from_env();
                    Ok(Installer::new(&layout, &git, &read_permissions).remove(&name)?)
                }
            })
            .await;
            let removed = match removed {
                Ok(removed) => removed,
                Err(e) => return done(Err(e)),
            };
            let params = PluginReloadParams {
                name: Some(name.clone()),
                force: true,
            };
            match request::<_, PluginListResult>(&client, method::PLUGIN_RELOAD, params).await {
                Ok(_) => {}
                Err(e) if e.starts_with(NOT_FOUND) => {}
                Err(e) => return done(Err(format!("removed {name}, but: {e}"))),
            }
            done(Ok(format!(
                "removed {name} {}; its data stays in plugin-data/{name}",
                removed.version
            )))
        }
        PluginOp::RefreshRegistries => done(
            blocking(move || {
                let file = RegistriesFile::load(&layout.registries_file())?;
                if file.registries.is_empty() {
                    anyhow::bail!("no registries: `h7 registry add <name> <url>` adds one");
                }
                let git = Git::from_env();
                let mut parts = Vec::new();
                let mut failed = Vec::new();
                for spec in &file.registries {
                    match registry::update(&layout, &git, spec) {
                        Ok(cached) => parts.push(format!(
                            "{}: {} plugins",
                            spec.name,
                            cached.index.entries.len()
                        )),
                        Err(e) => failed.push(format!("{}: {e}", spec.name)),
                    }
                }
                if !failed.is_empty() {
                    parts.extend(failed);
                    anyhow::bail!("{}", parts.join("; "));
                }
                Ok(format!("fetched {}", parts.join("; ")))
            })
            .await,
        ),
    }
}

/// The start of the error text for a plugin the server does not know.
const NOT_FOUND: &str = "no plugin named";

/// One request; an error is its text.
async fn request<P: serde::Serialize, R: serde::de::DeserializeOwned>(
    client: &Client,
    method: &str,
    params: P,
) -> Result<R, String> {
    client.request(method, params).await.map_err(|e| match e {
        ClientError::Rpc(e) if e.code == code::PLUGIN_NOT_FOUND => {
            format!("{NOT_FOUND} {}", e.message)
        }
        ClientError::Rpc(e) if e.code == code::METHOD_NOT_FOUND => {
            "the server runs without plugins (H7_DISABLE_PLUGINS=1?)".to_owned()
        }
        ClientError::Rpc(e) => e.message,
        other => other.to_string(),
    })
}

/// File work on a blocking thread; an error is its text.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> anyhow::Result<T> + Send + 'static,
) -> Result<T, String> {
    match tokio::task::spawn_blocking(work).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(e)) => Err(format!("{e:#}")),
        Err(e) => Err(format!("the work stopped: {e}")),
    }
}

/// After a plugin was approved, loaded, reloaded or enabled: `what (state)`
/// (`what` names it), an error when it failed to load, and the approve
/// question when it waits for one.
fn activated(what: &str, info: PluginInfo) -> PluginOutcome {
    let approve = match (info.state, &info.permissions) {
        (PluginState::NeedsApproval, Some(asked)) => Some((info.name.clone(), asked.clone())),
        _ => None,
    };
    let result = if matches!(info.state, PluginState::Failed | PluginState::Blocked) {
        Err(format!(
            "{what}, but it {}: {}",
            state_word(info.state),
            info.detail.as_deref().unwrap_or("did not load")
        ))
    } else {
        Ok(format!("{what} ({})", state_word(info.state)))
    };
    PluginOutcome { result, approve }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn an_empty_home_has_an_empty_catalog() {
        let home = tempfile::tempdir().unwrap();
        let catalog = catalog(&Layout::at(home.path())).unwrap();
        assert!(catalog.available.is_empty() && catalog.locked.is_empty());
    }

    #[test]
    fn a_plugin_waiting_for_approval_opens_the_question() {
        let info = PluginInfo {
            name: "g".into(),
            state: PluginState::NeedsApproval,
            detail: None,
            commands: Vec::new(),
            tools: Vec::new(),
            status: false,
            permissions: Some(PermissionSet {
                exec: vec!["git".into()],
                ..Default::default()
            }),
            tasks: Vec::new(),
            in_flight: 0,
            reload_pending: false,
        };
        let outcome = activated("installed g 1.0.0", info.clone());
        assert_eq!(
            outcome.result,
            Ok("installed g 1.0.0 (needs approval)".into())
        );
        assert_eq!(outcome.approve.unwrap().0, "g");
        let mut failed = info;
        failed.state = PluginState::Failed;
        failed.detail = Some("oops".into());
        assert_eq!(
            activated("enabled g", failed).result,
            Err("enabled g, but it failed: oops".into())
        );
    }
}
