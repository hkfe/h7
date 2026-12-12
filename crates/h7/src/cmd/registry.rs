//! `h7 registry`: the git repositories of plugin index files.

use std::process::ExitCode;

use h7_profile::git::Git;
use h7_profile::layout::Layout;
use h7_profile::registry::{self, RegistriesFile, RegistrySpec};

use crate::render::printable;

#[derive(Debug, clap::Subcommand)]
pub enum RegistryCommand {
    /// Add a registry (a git URL, optionally a folder and a branch) and fetch its index.
    Add {
        name: String,
        url: String,
        /// Folder of the index inside the repository.
        #[arg(long, default_value = "")]
        path: String,
        /// Branch to fetch; the remote's default branch when omitted.
        #[arg(long)]
        branch: Option<String>,
    },
    /// Remove a registry and its cached index (installed plugins stay).
    Remove { name: String },
    /// List registries and when each index was fetched.
    List,
    /// Fetch the index of one registry, or of every registry.
    Update { name: Option<String> },
    /// Print an index entry for a plugin at a commit (for registry maintainers).
    Entry {
        name: String,
        /// The plugin's git repository.
        source: String,
        /// Full commit id.
        commit: String,
        #[arg(long)]
        version: String,
        /// Folder of the plugin inside the repository.
        #[arg(long, default_value = "")]
        path: String,
        #[arg(long, default_value = env!("CARGO_PKG_VERSION"))]
        min_h7: String,
        /// Defaults to plugin.toml's [plugin] description.
        #[arg(long)]
        description: Option<String>,
    },
}

pub fn age_text(secs: u64) -> String {
    match secs {
        0..60 => "just now".to_owned(),
        60..3600 => format!("{} minutes ago", secs / 60),
        3600..86400 => format!("{} hours ago", secs / 3600),
        _ => format!("{} days ago", secs / 86400),
    }
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn report(name: &str, cached: &registry::CachedIndex) {
    println!(
        "{}: {} plugins at {}",
        printable(name),
        cached.index.entries.len(),
        &cached.fetched.commit[..cached.fetched.commit.len().min(12)]
    );
    for problem in &cached.index.problems {
        eprintln!("  skipped {}", printable(problem));
    }
}

pub fn run(command: RegistryCommand) -> anyhow::Result<ExitCode> {
    let layout = Layout::current();
    let git = Git::from_env();
    match command {
        RegistryCommand::Add {
            name,
            url,
            path,
            branch,
        } => {
            let spec = RegistrySpec {
                name: name.clone(),
                url,
                path,
                branch,
            };
            let cached = registry::add(&layout, &git, spec)?;
            report(&name, &cached);
        }
        RegistryCommand::Remove { name } => {
            registry::remove(&layout, &name)?;
            println!("removed registry {}", printable(&name));
        }
        RegistryCommand::List => {
            let file = RegistriesFile::load(&layout.registries_file())?;
            if file.registries.is_empty() {
                println!("no registries (`h7 registry add <name> <url>` adds one)");
            }
            for spec in &file.registries {
                let mut line = format!("{}  {}", printable(&spec.name), printable(&spec.url));
                if !spec.path.is_empty() {
                    line.push_str(&format!("  path {}", printable(&spec.path)));
                }
                if let Some(branch) = &spec.branch {
                    line.push_str(&format!("  branch {}", printable(branch)));
                }
                match registry::load(&layout, spec) {
                    Ok(Some(cached)) => line.push_str(&format!(
                        "  fetched {} ({} plugins)",
                        age_text(now().saturating_sub(cached.fetched.fetched_at)),
                        cached.index.entries.len()
                    )),
                    Ok(None) => line.push_str("  never fetched"),
                    Err(error) => line.push_str(&format!("  cache unreadable: {error}")),
                }
                println!("{line}");
            }
        }
        RegistryCommand::Update { name } => {
            let file = RegistriesFile::load(&layout.registries_file())?;
            let specs: Vec<&RegistrySpec> = match &name {
                Some(name) => vec![
                    file.get(name)
                        .ok_or_else(|| registry::RegistryError::NotFound(name.clone()))?,
                ],
                None => file.registries.iter().collect(),
            };
            let mut failed = false;
            for spec in specs {
                match registry::update(&layout, &git, spec) {
                    Ok(cached) => report(&spec.name, &cached),
                    Err(error) => {
                        failed = true;
                        eprintln!(
                            "h7: {}: {}",
                            printable(&spec.name),
                            printable(&error.to_string())
                        );
                    }
                }
            }
            if failed {
                return Ok(ExitCode::FAILURE);
            }
        }
        RegistryCommand::Entry {
            name,
            source,
            commit,
            version,
            path,
            min_h7,
            description,
        } => {
            let tree = h7_profile::install::fetch_tree(&layout, &git, &source, &path, &commit)?;
            let staging = tempfile_dir(&layout)?;
            let dir = staging.join(&name);
            tree.write_to(&dir)?;
            let manifest =
                h7_plugin::permissions::read_manifest(&dir).map_err(anyhow::Error::msg)?;
            let _ = h7_profile::fsutil::remove_tree(&staging);
            let entry = h7_profile::index::IndexEntry {
                description: description
                    .or_else(|| manifest.as_ref().and_then(|m| m.description.clone()))
                    .unwrap_or_default(),
                name: name.clone(),
                source,
                path,
                versions: vec![h7_profile::index::IndexVersion {
                    version,
                    commit,
                    sha256: tree.checksum(),
                    min_h7,
                    permissions: manifest.map(|m| m.permissions).unwrap_or_default(),
                }],
            };
            h7_profile::index::validate_entry(&entry, &name).map_err(anyhow::Error::msg)?;
            print!("{}", toml::to_string(&entry)?);
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// A scratch folder in the machine-only cache.
fn tempfile_dir(layout: &Layout) -> anyhow::Result<std::path::PathBuf> {
    let dir = layout.cache_dir().join(format!(
        "entry-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis())
    ));
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ages_read_naturally() {
        assert_eq!(age_text(30), "just now");
        assert_eq!(age_text(120), "2 minutes ago");
        assert_eq!(age_text(3 * 3600), "3 hours ago");
        assert_eq!(age_text(9 * 86400), "9 days ago");
    }
}
