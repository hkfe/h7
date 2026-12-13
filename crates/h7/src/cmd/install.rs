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

/// Every configured registry's cached index, by registry name. Notes on
/// stderr for one never fetched, one older than a week, and skipped entries.
/// Never fetches.
pub fn cached_indexes(layout: &Layout) -> anyhow::Result<Vec<(String, Index)>> {
    let file = RegistriesFile::load(&layout.registries_file())?;
    let mut out = Vec::new();
    for spec in &file.registries {
        match registry::load(layout, spec)? {
            None => eprintln!(
                "note: registry {} has not been fetched; `h7 registry update {}` fetches it",
                printable(&spec.name),
                printable(&spec.name)
            ),
            Some(cached) => {
                if cached.is_stale(now()) {
                    eprintln!(
                        "note: the index of {} is over a week old; `h7 registry update` fetches it again",
                        printable(&spec.name)
                    );
                }
                for problem in &cached.index.problems {
                    eprintln!("note: skipped {}", printable(problem));
                }
                out.push((spec.name.clone(), cached.index));
            }
        }
    }
    Ok(out)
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
    #[allow(dead_code)] // TODO(m9-9): used by `h7 plugin update`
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
#[allow(dead_code)] // TODO(m9-9): used by `h7 plugin remove`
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
