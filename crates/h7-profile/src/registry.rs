//! Registries: which ones (`registries.toml`, shareable) and their cached
//! indexes (`<home>/cache/registries/<name>/`, machine-only).
//!
//! A registry is a git URL, an optional folder inside it and an optional
//! branch (absent: the remote's default branch). Fetching is a shallow,
//! blob-filtered clone with a sparse checkout of just that folder, so only
//! the index files are downloaded. Only `update` (and `add`) touch the network.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use h7_protocol::plugin::is_plugin_name;
use serde::{Deserialize, Serialize};

use crate::fsutil::{now_secs, remove_tree, unique_suffix, write_atomic};
use crate::git::{Git, GitError};
use crate::index::{Index, IndexError, read_index, validate_url};
use crate::layout::Layout;
use crate::tree::validate_path;

pub const DEFAULT_REGISTRY_NAME: &str = "default";
/// Private: fetching it needs the user's normal git access to `hkfe/h7`.
pub const DEFAULT_REGISTRY_URL: &str = "https://github.com/hkfe/h7.git";
pub const DEFAULT_REGISTRY_PATH: &str = "h7-plugins";
/// After this, commands that read the cache suggest `h7 registry update`.
pub const STALE_AFTER_SECS: u64 = 7 * 24 * 3600;

const REGISTRIES_HEADER: &str = "\
# Plugin registries for `h7 plugin search` and `h7 plugin install`.
# Managed by `h7 registry add|remove`; safe to edit by hand.

";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegistrySpec {
    pub name: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
}

impl RegistrySpec {
    pub fn default_registry() -> Self {
        Self {
            name: DEFAULT_REGISTRY_NAME.to_owned(),
            url: DEFAULT_REGISTRY_URL.to_owned(),
            path: DEFAULT_REGISTRY_PATH.to_owned(),
            branch: None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegistriesFile {
    #[serde(default, rename = "registry")]
    pub registries: Vec<RegistrySpec>,
}

#[derive(Debug, thiserror::Error)]
pub enum RegistryError {
    #[error("{0:?} is not a valid registry name (lowercase letters, digits, - and _)")]
    BadName(String),
    #[error("a registry named {0} exists")]
    Exists(String),
    #[error("no registry named {0}")]
    NotFound(String),
    #[error("{}: {message}", .path.display())]
    Invalid { path: PathBuf, message: String },
    #[error(transparent)]
    Index(#[from] IndexError),
    #[error(transparent)]
    Git(#[from] GitError),
    #[error("{}: {source}", .path.display())]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
}

fn io_error(path: &Path) -> impl FnOnce(std::io::Error) -> RegistryError + '_ {
    move |source| RegistryError::Io {
        path: path.to_owned(),
        source,
    }
}

impl RegistriesFile {
    /// Missing: the default registry alone. Present: exactly what it lists.
    pub fn load(path: &Path) -> Result<Self, RegistryError> {
        match std::fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text).map_err(|e| RegistryError::Invalid {
                path: path.to_owned(),
                message: e.to_string(),
            }),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self {
                registries: vec![RegistrySpec::default_registry()],
            }),
            Err(source) => Err(RegistryError::Io {
                path: path.to_owned(),
                source,
            }),
        }
    }

    pub fn save(&self, path: &Path) -> Result<(), RegistryError> {
        let body = toml::to_string(self).map_err(|e| RegistryError::Invalid {
            path: path.to_owned(),
            message: e.to_string(),
        })?;
        write_atomic(path, format!("{REGISTRIES_HEADER}{body}").as_bytes()).map_err(io_error(path))
    }

    pub fn get(&self, name: &str) -> Option<&RegistrySpec> {
        self.registries.iter().find(|r| r.name == name)
    }
}

/// What was fetched, kept beside the checkout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fetched {
    pub url: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub branch: Option<String>,
    pub commit: String,
    /// Unix seconds.
    pub fetched_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedIndex {
    pub index: Index,
    pub fetched: Fetched,
}

impl CachedIndex {
    pub fn is_stale(&self, now: u64) -> bool {
        now.saturating_sub(self.fetched.fetched_at) > STALE_AFTER_SECS
    }
}

/// Git for registry and plugin-source fetches: only these transports.
pub fn fetch_git(git: &Git) -> Git {
    git.clone().env("GIT_ALLOW_PROTOCOL", "file:git:ssh:https")
}

fn cache_of(layout: &Layout, name: &str) -> PathBuf {
    layout.cache_dir().join("registries").join(name)
}

fn index_root(checkout: &Path, path: &str) -> PathBuf {
    path.split('/')
        .filter(|part| !part.is_empty())
        .fold(checkout.to_path_buf(), |dir, part| dir.join(part))
}

fn check(spec: &RegistrySpec, file: &Path) -> Result<(), RegistryError> {
    if !is_plugin_name(&spec.name) {
        return Err(RegistryError::BadName(spec.name.clone()));
    }
    let invalid = |message: String| RegistryError::Invalid {
        path: file.to_owned(),
        message,
    };
    validate_url(&spec.url).map_err(invalid)?;
    if !spec.path.is_empty() {
        validate_path(&spec.path).map_err(|e| invalid(format!("path: {e}")))?;
    }
    if let Some(branch) = &spec.branch
        && (branch.is_empty() || branch.starts_with('-') || branch.chars().any(char::is_control))
    {
        return Err(invalid(format!("{branch:?} is not a branch name")));
    }
    Ok(())
}

/// Shallow, blob-filtered clone; sparse to `spec.path`; checked out without
/// line-ending conversion. Returns the commit.
fn fetch_into(git: &Git, spec: &RegistrySpec, dir: &Path) -> Result<String, RegistryError> {
    let mut args: Vec<OsString> = [
        "-c",
        "core.autocrlf=false",
        "clone",
        "--quiet",
        "--depth",
        "1",
        "--filter=blob:none",
        "--no-checkout",
    ]
    .map(OsString::from)
    .into();
    if !spec.path.is_empty() {
        args.push("--sparse".into());
    }
    if let Some(branch) = &spec.branch {
        args.push("--branch".into());
        args.push(branch.into());
    }
    args.push("--".into());
    args.push(spec.url.clone().into());
    args.push(dir.as_os_str().to_owned());
    git.run_visible(None, &args)?;
    if !spec.path.is_empty() {
        git.run(
            Some(dir),
            ["sparse-checkout", "set", "--", spec.path.as_str()],
        )?;
    }
    git.run(
        Some(dir),
        ["-c", "core.autocrlf=false", "checkout", "--quiet"],
    )?;
    Ok(git.run_text(Some(dir), ["rev-parse", "HEAD"])?)
}

/// Fetches `spec` again. The new checkout is made beside the old one and
/// swapped in only once it reads as a registry; on failure the old cache stays.
pub fn update(
    layout: &Layout,
    git: &Git,
    spec: &RegistrySpec,
) -> Result<CachedIndex, RegistryError> {
    check(spec, &layout.registries_file())?;
    let git = fetch_git(git);
    let dir = cache_of(layout, &spec.name);
    std::fs::create_dir_all(&dir).map_err(io_error(&dir))?;
    let fresh = dir.join(format!("checkout.new-{}", unique_suffix()));
    let fetched = fetch_into(&git, spec, &fresh)
        .and_then(|commit| Ok((commit, read_index(&index_root(&fresh, &spec.path))?)));
    let (commit, index) = match fetched {
        Ok(done) => done,
        Err(error) => {
            let _ = remove_tree(&fresh);
            return Err(error);
        }
    };
    let checkout = dir.join("checkout");
    remove_tree(&checkout).map_err(io_error(&checkout))?;
    std::fs::rename(&fresh, &checkout).map_err(io_error(&checkout))?;
    let fetched = Fetched {
        url: spec.url.clone(),
        path: spec.path.clone(),
        branch: spec.branch.clone(),
        commit,
        fetched_at: now_secs(),
    };
    let record = dir.join("fetched.toml");
    let text = toml::to_string(&fetched).map_err(|e| RegistryError::Invalid {
        path: record.clone(),
        message: e.to_string(),
    })?;
    write_atomic(&record, text.as_bytes()).map_err(io_error(&record))?;
    Ok(CachedIndex { index, fetched })
}

/// The cached index of `spec`, or `None` if it was never fetched (or was
/// fetched for another URL, folder or branch). Never touches the network.
pub fn load(layout: &Layout, spec: &RegistrySpec) -> Result<Option<CachedIndex>, RegistryError> {
    let dir = cache_of(layout, &spec.name);
    let record = dir.join("fetched.toml");
    let fetched: Fetched = match std::fs::read_to_string(&record) {
        Ok(text) => toml::from_str(&text).map_err(|e| RegistryError::Invalid {
            path: record.clone(),
            message: e.to_string(),
        })?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(source) => {
            return Err(RegistryError::Io {
                path: record,
                source,
            });
        }
    };
    if fetched.url != spec.url || fetched.path != spec.path || fetched.branch != spec.branch {
        return Ok(None);
    }
    let index = read_index(&index_root(&dir.join("checkout"), &spec.path))?;
    Ok(Some(CachedIndex { index, fetched }))
}

/// Fetches `spec`, then records it. Nothing is recorded if the fetch fails.
pub fn add(layout: &Layout, git: &Git, spec: RegistrySpec) -> Result<CachedIndex, RegistryError> {
    let file_path = layout.registries_file();
    check(&spec, &file_path)?;
    let mut file = RegistriesFile::load(&file_path)?;
    if file.get(&spec.name).is_some() {
        return Err(RegistryError::Exists(spec.name));
    }
    let cached = update(layout, git, &spec)?;
    file.registries.push(spec);
    file.save(&file_path)?;
    Ok(cached)
}

/// Forgets a registry and its cache. Installed plugins keep their lock entries.
pub fn remove(layout: &Layout, name: &str) -> Result<(), RegistryError> {
    let file_path = layout.registries_file();
    let mut file = RegistriesFile::load(&file_path)?;
    let Some(at) = file.registries.iter().position(|r| r.name == name) else {
        return Err(RegistryError::NotFound(name.to_owned()));
    };
    file.registries.remove(at);
    file.save(&file_path)?;
    let dir = cache_of(layout, name);
    remove_tree(&dir).map_err(io_error(&dir))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::index::{IndexEntry, IndexVersion};
    use crate::test_support::{REGISTRY_PATH, Repo, git, registry_repo};

    fn entry(name: &str) -> IndexEntry {
        IndexEntry {
            name: name.into(),
            description: "d".into(),
            source: "https://example.invalid/p.git".into(),
            path: String::new(),
            versions: vec![IndexVersion {
                version: "1.0.0".into(),
                commit: "1".repeat(40),
                sha256: "2".repeat(64),
                min_h7: "0.1.0".into(),
                permissions: Default::default(),
            }],
        }
    }

    fn spec(repo: &Repo) -> RegistrySpec {
        RegistrySpec {
            name: "local".into(),
            url: repo.url(),
            path: REGISTRY_PATH.into(),
            branch: None,
        }
    }

    fn home() -> (tempfile::TempDir, Layout) {
        let dir = tempfile::tempdir().unwrap();
        let layout = Layout::at(dir.path());
        (dir, layout)
    }

    #[test]
    fn a_missing_file_means_the_default_registry_and_an_empty_list_is_kept() {
        let (_dir, layout) = home();
        let path = layout.registries_file();
        let file = RegistriesFile::load(&path).unwrap();
        assert_eq!(file.registries, vec![RegistrySpec::default_registry()]);
        assert_eq!(file.registries[0].url, "https://github.com/hkfe/h7.git");
        assert_eq!(file.registries[0].path, "h7-plugins");
        assert_eq!(
            file.registries[0].branch, None,
            "the remote's default branch"
        );
        RegistriesFile { registries: vec![] }.save(&path).unwrap();
        assert!(RegistriesFile::load(&path).unwrap().registries.is_empty());
    }

    #[test]
    fn update_fetches_only_the_registry_folder_and_reads_offline_after() {
        crate::skip_without_git!();
        let repo = registry_repo(&[entry("hello")]);
        repo.write("src/big.rs", "fn main() {}\n");
        repo.commit("unrelated code beside the registry");
        let (_dir, layout) = home();
        let cached = update(&layout, &git(), &spec(&repo)).unwrap();
        assert_eq!(cached.index.entries.len(), 1);
        assert_eq!(cached.fetched.commit.len(), 40);
        let checkout = layout
            .cache_dir()
            .join("registries")
            .join("local")
            .join("checkout");
        assert!(checkout.join(REGISTRY_PATH).join("registry.toml").is_file());
        assert!(
            !checkout.join("src").exists(),
            "sparse: only the registry folder"
        );
        let other = spec_named("local", "file:///elsewhere.git");
        assert!(
            load(&layout, &other).unwrap().is_none(),
            "another URL is another registry"
        );
    }

    fn spec_named(name: &str, url: &str) -> RegistrySpec {
        RegistrySpec {
            name: name.into(),
            url: url.into(),
            path: REGISTRY_PATH.into(),
            branch: None,
        }
    }

    #[test]
    fn load_reads_the_cache_without_the_remote() {
        crate::skip_without_git!();
        let repo = registry_repo(&[entry("hello")]);
        let (_dir, layout) = home();
        let s = spec(&repo);
        assert!(load(&layout, &s).unwrap().is_none(), "never fetched");
        update(&layout, &git(), &s).unwrap();
        drop(repo);
        let cached = load(&layout, &s).unwrap().unwrap();
        assert_eq!(cached.index.entries[0].name, "hello");
    }

    #[test]
    fn a_pinned_branch_is_fetched() {
        crate::skip_without_git!();
        let repo = registry_repo(&[entry("hello")]);
        repo.write(
            &format!("{REGISTRY_PATH}/plugins/extra.toml"),
            &toml::to_string(&entry("extra")).unwrap(),
        );
        repo.commit("extra on main");
        let (_dir, layout) = home();
        let mut s = spec(&repo);
        s.branch = Some("release".into());
        // `release` is the first commit only.
        crate::test_support::git()
            .run(
                Some(repo.work()),
                [
                    "push",
                    "--quiet",
                    crate::test_support::path_str(repo.bare()),
                    "HEAD~1:refs/heads/release",
                ],
            )
            .unwrap();
        assert_eq!(update(&layout, &git(), &s).unwrap().index.entries.len(), 1);
        s.branch = None;
        assert_eq!(update(&layout, &git(), &s).unwrap().index.entries.len(), 2);
    }

    #[test]
    fn a_failed_update_keeps_the_previous_cache() {
        crate::skip_without_git!();
        let repo = registry_repo(&[entry("hello")]);
        let (_dir, layout) = home();
        let s = spec(&repo);
        update(&layout, &git(), &s).unwrap();
        repo.remove(&format!("{REGISTRY_PATH}/registry.toml"));
        repo.commit("break it");
        assert!(matches!(
            update(&layout, &git(), &s),
            Err(RegistryError::Index(IndexError::NotARegistry(_)))
        ));
        assert_eq!(load(&layout, &s).unwrap().unwrap().index.entries.len(), 1);
        let dir = layout.cache_dir().join("registries").join("local");
        let names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(names.len(), 2, "checkout and fetched.toml only: {names:?}");
    }

    #[test]
    fn add_fetches_first_and_records_only_on_success_remove_forgets() {
        crate::skip_without_git!();
        let repo = registry_repo(&[entry("hello")]);
        let (_dir, layout) = home();
        let bad = spec_named("broken", "file:///no/such/repo.git");
        assert!(add(&layout, &git(), bad).is_err());
        assert!(!layout.registries_file().exists(), "nothing recorded");
        add(&layout, &git(), spec(&repo)).unwrap();
        let names: Vec<_> = RegistriesFile::load(&layout.registries_file())
            .unwrap()
            .registries
            .into_iter()
            .map(|r| r.name)
            .collect();
        assert_eq!(names, ["default", "local"]);
        assert!(matches!(
            add(&layout, &git(), spec(&repo)),
            Err(RegistryError::Exists(_))
        ));
        remove(&layout, "local").unwrap();
        assert!(!layout.cache_dir().join("registries").join("local").exists());
        assert!(matches!(
            remove(&layout, "local"),
            Err(RegistryError::NotFound(_))
        ));
    }

    #[test]
    fn names_paths_and_urls_are_checked_before_any_fetch() {
        let (_dir, layout) = home();
        let git = Git::with_program("h7-no-such-git-program");
        let mut s = spec_named("Bad", "file:///x");
        assert!(matches!(
            add(&layout, &git, s.clone()),
            Err(RegistryError::BadName(_))
        ));
        s.name = "ok".into();
        s.path = "../up".into();
        assert!(matches!(
            add(&layout, &git, s.clone()),
            Err(RegistryError::Invalid { .. })
        ));
        s.path = String::new();
        s.url = "-oops".into();
        assert!(matches!(
            add(&layout, &git, s),
            Err(RegistryError::Invalid { .. })
        ));
    }
}
