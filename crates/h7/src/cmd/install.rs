//! `h7 plugin search|install|update|remove|sync`: the registry side of plugins.
//! Files first (h7-profile), then the running server is asked to load them;
//! a plugin that asks for permissions waits for the user's approval on this machine.

use std::io::IsTerminal;
use std::path::Path;
use std::process::ExitCode;

use anyhow::Context;
use h7_client::ClientError;
use h7_profile::git::Git;
use h7_profile::index::{Hit, Index, Wanted, resolve, search as search_index};
use h7_profile::install::{Installer, Placed};
use h7_profile::layout::Layout;
use h7_profile::lock::Lockfile;
use h7_profile::registry::{self, RegistriesFile};
use h7_profile::version::h7_version;
use h7_protocol::methods::{capability, method};
use h7_protocol::plugin::{
    PermissionSet, PluginInfo, PluginListResult, PluginNameParams, PluginReloadParams, PluginState,
};
use h7_protocol::rpc::code;

use crate::render::printable;

/// `plugin.toml`'s permissions through the plugin host's own reader.
pub fn read_permissions(dir: &Path) -> Result<PermissionSet, String> {
    h7_plugin::permissions::read_manifest(dir).map(|m| m.map(|m| m.permissions).unwrap_or_default())
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The cached indexes of the configured registries, read without fetching
/// and without printing: what the CLI prints as notes is in here too.
#[derive(Default)]
pub struct Indexes {
    /// By registry name, in the order of `registries.toml`.
    pub indexes: Vec<(String, Index)>,
    /// Registries never fetched.
    pub unfetched: Vec<String>,
    /// Registries whose index is over a week old.
    pub stale: Vec<String>,
}

/// Every configured registry's cached index. Never fetches, never prints.
pub fn load_indexes(layout: &Layout) -> anyhow::Result<Indexes> {
    let file = RegistriesFile::load(&layout.registries_file())?;
    let mut out = Indexes::default();
    for spec in &file.registries {
        match registry::load(layout, spec)? {
            None => out.unfetched.push(spec.name.clone()),
            Some(cached) => {
                if cached.is_stale(now()) {
                    out.stale.push(spec.name.clone());
                }
                out.indexes.push((spec.name.clone(), cached.index));
            }
        }
    }
    Ok(out)
}

/// Every configured registry's cached index, by registry name. Notes on
/// stderr for one never fetched, one older than a week, and skipped entries.
/// Never fetches.
pub fn cached_indexes(layout: &Layout) -> anyhow::Result<Vec<(String, Index)>> {
    let loaded = load_indexes(layout)?;
    for name in &loaded.unfetched {
        eprintln!(
            "note: registry {} has not been fetched; `h7 registry update {}` fetches it",
            printable(name),
            printable(name)
        );
    }
    for name in &loaded.stale {
        eprintln!(
            "note: the index of {} is over a week old; `h7 registry update` fetches it again",
            printable(name)
        );
    }
    for (_, index) in &loaded.indexes {
        for problem in &index.problems {
            eprintln!("note: skipped {}", printable(problem));
        }
    }
    Ok(loaded.indexes)
}

pub fn search_text(hits: &[Hit<'_>], lock: &Lockfile) -> String {
    if hits.is_empty() {
        return "no plugin matches\n".to_owned();
    }
    let mut text = String::new();
    for hit in hits {
        let version = hit
            .latest
            .map_or("(needs a newer h7)".to_owned(), |v| v.version.clone());
        let mut line = format!(
            "{}/{}  {}  {}",
            printable(hit.registry),
            printable(&hit.entry.name),
            printable(&version),
            printable(&hit.entry.description)
        );
        if let Some(installed) = lock.plugins.get(&hit.entry.name) {
            line.push_str(&format!("  [installed {}]", printable(&installed.version)));
        }
        text.push_str(&line);
        text.push('\n');
        if let Some(latest) = hit.latest {
            let asks = latest.permissions.describe();
            if asks.is_empty() {
                text.push_str("    asks for nothing\n");
            } else {
                let asks: Vec<String> = asks.iter().map(|l| printable(l)).collect();
                text.push_str(&format!("    asks to: {}\n", asks.join("; ")));
            }
        }
    }
    text
}

pub fn search(query: &str) -> anyhow::Result<ExitCode> {
    let layout = Layout::current();
    let indexes = cached_indexes(&layout)?;
    let lock = Lockfile::load(&layout.lock_file())?;
    print!(
        "{}",
        search_text(&search_index(&indexes, query, h7_version()), &lock)
    );
    Ok(ExitCode::SUCCESS)
}

pub fn install(plugin: &str) -> anyhow::Result<ExitCode> {
    let layout = Layout::current();
    let wanted: Wanted = plugin.parse().map_err(anyhow::Error::msg)?;
    let indexes = cached_indexes(&layout)?;
    let resolved = resolve(&indexes, &wanted, h7_version())?;
    println!(
        "installing {}/{} {} from {} at {}",
        printable(&resolved.registry),
        printable(&resolved.entry.name),
        printable(&resolved.version.version),
        printable(&resolved.entry.source),
        &resolved.version.commit[..12]
    );
    let git = Git::from_env();
    let placed = Installer::new(&layout, &git, &read_permissions).install(&resolved)?;
    println!(
        "installed {} {} in {}",
        printable(&placed.name),
        printable(&placed.version),
        placed.dir.display()
    );
    activate(&[placed], Activate::Enable)?;
    Ok(ExitCode::SUCCESS)
}

/// How the server should pick up a changed plugin folder.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Activate {
    /// A new folder: `plugin.enable` (also clears an old "disabled").
    Enable,
    /// A replaced folder: `plugin.reload { name }` (keeps a plugin the user disabled off).
    Reload,
}

/// Asks the server to load each placed plugin; a plugin that asks for
/// permissions waits for approval: the M5 prompt on a terminal, otherwise a
/// hint. The files stay in place whatever the server says.
pub fn activate(placed: &[Placed], how: Activate) -> anyhow::Result<()> {
    if placed.is_empty() {
        return Ok(());
    }
    super::runtime()?.block_on(async {
        let client = super::connect(true)
            .await
            .context("cannot reach the H7 server")?;
        if !client.has_capability(capability::PLUGINS) {
            eprintln!("note: the server runs without plugins; they load when plugins are on");
            return Ok(());
        }
        for plugin in placed {
            let name = plugin.name.clone();
            let info: Option<PluginInfo> = match how {
                Activate::Enable => {
                    super::plugin::call(
                        &client,
                        method::PLUGIN_ENABLE,
                        PluginNameParams { name: name.clone() },
                        Some(&name),
                    )
                    .await?
                }
                Activate::Reload => {
                    let list: Option<PluginListResult> = super::plugin::call(
                        &client,
                        method::PLUGIN_RELOAD,
                        PluginReloadParams {
                            name: Some(name.clone()),
                            force: true,
                        },
                        Some(&name),
                    )
                    .await?;
                    list.and_then(|l| l.plugins.into_iter().find(|i| i.name == name))
                }
            };
            let Some(info) = info else { continue };
            match info.state {
                PluginState::Loaded => println!("loaded {}", printable(&name)),
                PluginState::Disabled => println!(
                    "{} is disabled (`h7 plugin enable {}`)",
                    printable(&name),
                    printable(&name)
                ),
                PluginState::NeedsApproval if std::io::stdin().is_terminal() => {
                    let _ = super::plugin::approve(&client, &name, false).await?;
                }
                PluginState::NeedsApproval => println!(
                    "{} asks for permissions on this machine: `h7 plugin approve {}`",
                    printable(&name),
                    printable(&name)
                ),
                PluginState::Failed | PluginState::Blocked => eprintln!(
                    "h7: {}: {}",
                    printable(&name),
                    printable(info.detail.as_deref().unwrap_or("failed to load"))
                ),
                PluginState::Unknown => {}
            }
        }
        Ok(())
    })
}

/// For removals: the server drops a plugin whose folder is gone.
pub fn forget_in_server(names: &[String]) -> anyhow::Result<()> {
    if names.is_empty() {
        return Ok(());
    }
    super::runtime()?.block_on(async {
        let client = super::connect(true)
            .await
            .context("cannot reach the H7 server")?;
        if !client.has_capability(capability::PLUGINS) {
            return Ok(());
        }
        for name in names {
            let params = PluginReloadParams {
                name: Some(name.clone()),
                force: true,
            };
            match client
                .request::<_, PluginListResult>(method::PLUGIN_RELOAD, params)
                .await
            {
                Ok(_) => {}
                Err(ClientError::Rpc(e)) if e.code == code::PLUGIN_NOT_FOUND => {}
                Err(other) => return Err(other.into()),
            }
        }
        Ok(())
    })
}

use h7_profile::install::UpdateOutcome;
use h7_protocol::plugin::PluginApproveParams;

pub fn update(plugin: Option<&str>, force: bool) -> anyhow::Result<ExitCode> {
    let layout = Layout::current();
    let lock = Lockfile::load(&layout.lock_file())?;
    let targets: Vec<Wanted> = match plugin {
        Some(text) => {
            let wanted: Wanted = text.parse().map_err(anyhow::Error::msg)?;
            if !lock.plugins.contains_key(&wanted.name) {
                anyhow::bail!("{} was not installed from a registry", wanted.name);
            }
            vec![wanted]
        }
        None => lock
            .plugins
            .keys()
            .map(|name| Wanted {
                registry: None,
                name: name.clone(),
                version: None,
            })
            .collect(),
    };
    if targets.is_empty() {
        println!("no plugins installed from a registry");
        return Ok(ExitCode::SUCCESS);
    }
    let indexes = cached_indexes(&layout)?;
    let git = Git::from_env();
    let mut changed = Vec::new();
    let mut failed = false;
    for wanted in targets {
        let outcome = update_one(&layout, &git, &indexes, &lock, wanted.clone(), force);
        match outcome {
            Ok(UpdateOutcome::UpToDate { version }) => {
                println!(
                    "{} is up to date ({})",
                    printable(&wanted.name),
                    printable(&version)
                );
            }
            Ok(UpdateOutcome::Updated {
                from,
                placed,
                permissions_changed,
            }) => {
                println!(
                    "{}: {} -> {}",
                    printable(&placed.name),
                    printable(&from),
                    printable(&placed.version)
                );
                if permissions_changed {
                    let asks: Vec<String> = placed
                        .permissions
                        .describe()
                        .iter()
                        .map(|l| printable(l))
                        .collect();
                    let asks = if asks.is_empty() {
                        "nothing".to_owned()
                    } else {
                        asks.join("; ")
                    };
                    println!("  now asks to: {asks}");
                }
                changed.push(placed);
            }
            Err(error) => {
                failed = true;
                eprintln!(
                    "h7: {}: {}",
                    printable(&wanted.name),
                    printable(&format!("{error:#}"))
                );
            }
        }
    }
    activate(&changed, Activate::Reload)?;
    Ok(if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

/// Updates the files of one plugin installed from a registry, from the
/// registry it came from (no server). The caller reloads it.
pub fn update_one(
    layout: &Layout,
    git: &Git,
    indexes: &[(String, Index)],
    lock: &Lockfile,
    mut wanted: Wanted,
    force: bool,
) -> anyhow::Result<UpdateOutcome> {
    let Some(locked) = lock.plugins.get(&wanted.name) else {
        anyhow::bail!("{} was not installed from a registry", wanted.name);
    };
    // Updates look in the registry the plugin came from.
    wanted.registry = Some(locked.registry.clone());
    let resolved = resolve(indexes, &wanted, h7_version())?;
    let installer = Installer::new(layout, git, &read_permissions);
    Ok(installer.update(&wanted.name, &resolved, force)?)
}

/// Refuses a plugin that was not installed from a registry: those are the
/// user's own folders.
pub fn check_removable(layout: &Layout, name: &str) -> anyhow::Result<()> {
    if !Lockfile::load(&layout.lock_file())?
        .plugins
        .contains_key(name)
    {
        anyhow::bail!(
            "{name} was not installed from a registry; a plugin of your own is removed by deleting its folder"
        );
    }
    Ok(())
}

pub fn remove(name: &str) -> anyhow::Result<ExitCode> {
    let layout = Layout::current();
    check_removable(&layout, name)?;
    // Stop it and forget its approval first, so nothing of it runs once its files go.
    super::runtime()?.block_on(async {
        let client = super::connect(true)
            .await
            .context("cannot reach the H7 server")?;
        if client.has_capability(capability::PLUGINS) {
            let params = PluginApproveParams {
                name: name.to_owned(),
                permissions: PermissionSet::default(),
                approved: false,
            };
            let _: Option<PluginInfo> =
                super::plugin::call(&client, method::PLUGIN_APPROVE, params, Some(name)).await?;
        }
        anyhow::Ok(())
    })?;
    let git = Git::from_env();
    let removed = Installer::new(&layout, &git, &read_permissions).remove(name)?;
    forget_in_server(&[name.to_owned()])?;
    println!(
        "removed {} {}; its data stays in {}",
        printable(name),
        printable(&removed.version),
        h7_protocol::paths::plugin_data_dir(name).display()
    );
    Ok(ExitCode::SUCCESS)
}

pub fn sync(force: bool) -> anyhow::Result<ExitCode> {
    let layout = Layout::current();
    let git = Git::from_env();
    let report = Installer::new(&layout, &git, &read_permissions).sync(force)?;
    for placed in &report.installed {
        println!(
            "installed {} {}",
            printable(&placed.name),
            printable(&placed.version)
        );
    }
    for name in &report.removed {
        println!("removed {} (no longer in plugins.lock)", printable(name));
    }
    for name in &report.modified {
        println!(
            "{}: edited by hand, left alone (--force replaces it)",
            printable(name)
        );
    }
    for name in &report.kept {
        println!(
            "{}: no longer in plugins.lock but edited by hand, kept",
            printable(name)
        );
    }
    for (name, error) in &report.failed {
        eprintln!("h7: {}: {}", printable(name), printable(error));
    }
    if report.installed.is_empty() && report.removed.is_empty() && report.failed.is_empty() {
        println!("plugins match plugins.lock");
    }
    activate(&report.installed, Activate::Enable)?;
    forget_in_server(&report.removed)?;
    Ok(if report.failed.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

#[cfg(test)]
mod tests {
    use h7_profile::index::{Hit, IndexEntry, IndexVersion};
    use h7_profile::lock::{Locked, Lockfile};
    use h7_protocol::plugin::PermissionSet;

    use super::*;

    fn entry(name: &str, exec: &[&str]) -> IndexEntry {
        IndexEntry {
            name: name.into(),
            description: format!("{name} does things"),
            source: "https://example.invalid/p.git".into(),
            path: String::new(),
            versions: vec![IndexVersion {
                version: "1.2.0".into(),
                commit: "1".repeat(40),
                sha256: "2".repeat(64),
                min_h7: "0.1.0".into(),
                permissions: PermissionSet {
                    exec: exec.iter().map(|s| (*s).to_owned()).collect(),
                    ..Default::default()
                },
            }],
        }
    }

    #[test]
    fn search_text_shows_permissions_and_installed_versions() {
        let git = entry("git-status", &["git"]);
        let hello = entry("hello", &[]);
        let hits = vec![
            Hit {
                registry: "default",
                entry: &git,
                latest: git.versions.first(),
            },
            Hit {
                registry: "default",
                entry: &hello,
                latest: None,
            },
        ];
        let mut lock = Lockfile::default();
        lock.plugins.insert(
            "git-status".into(),
            Locked {
                version: "1.0.0".into(),
                registry: "default".into(),
                source: git.source.clone(),
                path: String::new(),
                commit: "1".repeat(40),
                sha256: "2".repeat(64),
            },
        );
        assert_eq!(
            search_text(&hits, &lock),
            "default/git-status  1.2.0  git-status does things  [installed 1.0.0]\n    \
             asks to: run git\n\
             default/hello  (needs a newer h7)  hello does things\n"
        );
    }

    #[test]
    fn search_text_for_no_hits() {
        assert_eq!(
            search_text(&[], &Lockfile::default()),
            "no plugin matches\n"
        );
    }

    #[test]
    fn a_plugin_without_permissions_asks_for_nothing() {
        let hello = entry("hello", &[]);
        let hits = vec![Hit {
            registry: "r",
            entry: &hello,
            latest: hello.versions.first(),
        }];
        assert_eq!(
            search_text(&hits, &Lockfile::default()),
            "r/hello  1.2.0  hello does things\n    asks for nothing\n"
        );
    }
}
