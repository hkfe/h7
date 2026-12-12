//! Fetching a pinned plugin tree, verifying it, placing it under `plugins/`.
//!
//! Sources are fetched by exact commit into bare repositories under
//! `<home>/cache/sources/` (machine-only), so a commit fetched once installs
//! again offline. Trees are read from objects, verified against the expected
//! checksum, written to a dot-folder (which plugin discovery skips), checked
//! against the expected permissions, then renamed into place.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use h7_protocol::plugin::PermissionSet;
use sha2::{Digest, Sha256};

use crate::fsutil::{remove_tree, unique_suffix};
use crate::git::{Git, GitError};
use crate::index::{Resolved, is_hex, validate_url};
use crate::layout::Layout;
use crate::lock::{LockError, Locked, Lockfile};
use crate::profile::{Drift, plugin_status};
use crate::profile::{ProfileError, write_gitignore};
use crate::registry::fetch_git;
use crate::tree::{MARKER, Tree, TreeError, checksum_dir, hex, validate_path};

/// Reads the permissions a plugin folder asks for (`plugin.toml`); the binary
/// passes `h7_plugin::permissions::read_manifest`.
pub type ReadPermissions<'a> = &'a dyn Fn(&Path) -> Result<PermissionSet, String>;

#[derive(Debug, thiserror::Error)]
pub enum InstallError {
    #[error("{0} is already installed; `h7 plugin update {0}` changes it")]
    Exists(String),
    #[error("plugins/{0} exists and was not installed from a registry; move it away first")]
    LocalPlugin(String),
    #[error("{0} was not installed from a registry (it is not in plugins.lock)")]
    NotInstalled(String),
    #[error("plugins/{0} was changed by hand; --force replaces it")]
    Modified(String),
    #[error(
        "{name}: checksum mismatch: expected {expected}, fetched tree is {actual}; nothing installed"
    )]
    Checksum {
        name: String,
        expected: String,
        actual: String,
    },
    #[error(
        "{name}: plugin.toml asks to [{}] but the index says [{}]; nothing installed",
        .manifest.join("; "),
        .index.join("; ")
    )]
    Permissions {
        name: String,
        index: Vec<String>,
        manifest: Vec<String>,
    },
    #[error("{name}: {message}")]
    Manifest { name: String, message: String },
    #[error("{0}")]
    BadSource(String),
    #[error("commit {commit} is not in {url}")]
    NoCommit { url: String, commit: String },
    #[error(transparent)]
    Tree(#[from] TreeError),
    #[error(transparent)]
    Git(#[from] GitError),
    #[error(transparent)]
    Lock(#[from] LockError),
    #[error(transparent)]
    Profile(#[from] ProfileError),
    #[error("{}: {source}", .path.display())]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
}

fn io_error(path: &Path) -> impl FnOnce(std::io::Error) -> InstallError + '_ {
    move |source| InstallError::Io {
        path: path.to_owned(),
        source,
    }
}

/// The bare repository caching fetches from `url`.
pub fn source_cache(layout: &Layout, url: &str) -> PathBuf {
    let digest = hex(&Sha256::digest(url.as_bytes()));
    layout
        .cache_dir()
        .join("sources")
        .join(format!("{}.git", &digest[..16]))
}

/// The tree of `commit` below `path` in the repository at `url`. Fetches the
/// commit into the source cache unless it is there already.
pub fn fetch_tree(
    layout: &Layout,
    git: &Git,
    url: &str,
    path: &str,
    commit: &str,
) -> Result<Tree, InstallError> {
    validate_url(url).map_err(InstallError::BadSource)?;
    if !is_hex(commit, &[40, 64]) {
        return Err(InstallError::BadSource(format!(
            "{commit:?} is not a full commit id"
        )));
    }
    if !path.is_empty() {
        validate_path(path)?;
    }
    let git = fetch_git(git);
    let repo = source_cache(layout, url);
    if !repo.join("HEAD").is_file() {
        let parent = repo.parent().unwrap_or(layout.home());
        std::fs::create_dir_all(parent).map_err(io_error(parent))?;
        git.run(
            None,
            [
                OsStr::new("init"),
                OsStr::new("--quiet"),
                OsStr::new("--bare"),
                repo.as_os_str(),
            ],
        )?;
    }
    let wanted = format!("{commit}^{{commit}}");
    let have = || {
        git.run(Some(&repo), ["cat-file", "-e", wanted.as_str()])
            .is_ok()
    };
    if !have() {
        let shallow = git.run_visible(
            Some(&repo),
            ["fetch", "--quiet", "--no-tags", "--depth=1", url, commit],
        );
        if shallow.is_err() || !have() {
            // A server that refuses a fetch by commit id: fetch every branch
            // and tag (the whole history), then look again.
            let mut args = vec!["fetch", "--quiet", "--no-tags"];
            if repo.join("shallow").exists() {
                args.push("--unshallow");
            }
            args.extend([
                url,
                "+refs/heads/*:refs/h7/heads/*",
                "+refs/tags/*:refs/h7/tags/*",
            ]);
            git.run_visible(Some(&repo), &args)?;
        }
        if !have() {
            return Err(InstallError::NoCommit {
                url: url.to_owned(),
                commit: commit.to_owned(),
            });
        }
        // A ref keeps the pinned commit from ever being pruned.
        let pin = format!("refs/h7/pinned/{commit}");
        git.run(Some(&repo), ["update-ref", pin.as_str(), commit])?;
    }
    Ok(Tree::from_git(&git, &repo, commit, path)?)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placed {
    pub name: String,
    pub dir: PathBuf,
    pub version: String,
    /// What its `plugin.toml` asks for, normalised.
    pub permissions: PermissionSet,
}

/// Held while plugins are installed, updated, removed or synced.
struct InstallLock {
    _file: std::fs::File,
}

impl InstallLock {
    fn acquire(layout: &Layout) -> Result<Self, InstallError> {
        use fs4::fs_std::FileExt;
        let path = layout.install_lock_file();
        std::fs::create_dir_all(layout.home()).map_err(io_error(layout.home()))?;
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .map_err(io_error(&path))?;
        file.lock_exclusive().map_err(io_error(&path))?;
        Ok(Self { _file: file })
    }
}

pub struct Installer<'a> {
    layout: &'a Layout,
    git: Git,
    read_permissions: ReadPermissions<'a>,
}

impl<'a> Installer<'a> {
    pub fn new(layout: &'a Layout, git: &Git, read_permissions: ReadPermissions<'a>) -> Self {
        Self {
            layout,
            git: git.clone(),
            read_permissions,
        }
    }

    /// Installs `resolved`. The caller then asks the server to load it, which
    /// asks the user to approve its permissions (M5).
    pub fn install(&self, resolved: &Resolved) -> Result<Placed, InstallError> {
        let _lock = InstallLock::acquire(self.layout)?;
        let name = resolved.entry.name.clone();
        let mut lock = Lockfile::load(&self.layout.lock_file())?;
        if self.layout.plugins_dir().join(&name).exists() {
            return Err(if lock.plugins.contains_key(&name) {
                InstallError::Exists(name)
            } else {
                InstallError::LocalPlugin(name)
            });
        }
        let locked = Locked::from_resolved(resolved);
        let placed = self.place(&name, &locked, Some(&resolved.version.permissions), false)?;
        lock.plugins.insert(name, locked);
        self.save_lock(&lock)?;
        Ok(placed)
    }

    /// Fetches and verifies `locked`, then puts it at `plugins/<name>`
    /// (replacing what is there when `replace`). `expected` permissions, when
    /// given, must equal what the tree's `plugin.toml` asks for.
    fn place(
        &self,
        name: &str,
        locked: &Locked,
        expected: Option<&PermissionSet>,
        replace: bool,
    ) -> Result<Placed, InstallError> {
        let tree = fetch_tree(
            self.layout,
            &self.git,
            &locked.source,
            &locked.path,
            &locked.commit,
        )?;
        let actual = tree.checksum();
        if actual != locked.sha256 {
            return Err(InstallError::Checksum {
                name: name.to_owned(),
                expected: locked.sha256.clone(),
                actual,
            });
        }
        let plugins = self.layout.plugins_dir();
        std::fs::create_dir_all(&plugins).map_err(io_error(&plugins))?;
        // A dot-folder: plugin discovery skips it while it is incomplete.
        let staging = plugins.join(format!(".{name}.staging-{}", unique_suffix()));
        let staged = (|| {
            tree.write_to(&staging)?;
            let permissions = (self.read_permissions)(&staging)
                .map_err(|message| InstallError::Manifest {
                    name: name.to_owned(),
                    message,
                })?
                .normalized();
            if let Some(expected) = expected {
                let expected = expected.clone().normalized();
                if expected != permissions {
                    return Err(InstallError::Permissions {
                        name: name.to_owned(),
                        index: expected.describe(),
                        manifest: permissions.describe(),
                    });
                }
            }
            let marker = staging.join(MARKER);
            std::fs::write(&marker, format!("{actual}\n")).map_err(io_error(&marker))?;
            Ok(permissions)
        })();
        let permissions = match staged {
            Ok(permissions) => permissions,
            Err(error) => {
                let _ = remove_tree(&staging);
                return Err(error);
            }
        };
        let target = plugins.join(name);
        if replace && target.exists() {
            let old = plugins.join(format!(".{name}.old-{}", unique_suffix()));
            std::fs::rename(&target, &old).map_err(io_error(&target))?;
            if let Err(source) = std::fs::rename(&staging, &target) {
                let _ = std::fs::rename(&old, &target);
                let _ = remove_tree(&staging);
                return Err(InstallError::Io {
                    path: target,
                    source,
                });
            }
            let _ = remove_tree(&old);
        } else if let Err(source) = std::fs::rename(&staging, &target) {
            let _ = remove_tree(&staging);
            return Err(InstallError::Io {
                path: target,
                source,
            });
        }
        Ok(Placed {
            name: name.to_owned(),
            dir: target,
            version: locked.version.clone(),
            permissions,
        })
    }

    /// Saves the lock and, in a profile, the `.gitignore` block it implies.
    fn save_lock(&self, lock: &Lockfile) -> Result<(), InstallError> {
        lock.save(&self.layout.lock_file())?;
        if self.layout.profile_in_use() {
            let names: Vec<&str> = lock.plugins.keys().map(String::as_str).collect();
            write_gitignore(&self.layout.profile_dir(), &names)?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::large_enum_variant)] // short-lived return value, never stored in bulk
pub enum UpdateOutcome {
    UpToDate {
        version: String,
    },
    Updated {
        from: String,
        placed: Placed,
        /// The new `plugin.toml` asks for something else: the server will ask again.
        permissions_changed: bool,
    },
}

impl Installer<'_> {
    /// Moves installed plugin `name` to `resolved` (newer or older). A folder
    /// edited by hand (checksum differs from the lock) is refused unless `force`.
    pub fn update(
        &self,
        name: &str,
        resolved: &Resolved,
        force: bool,
    ) -> Result<UpdateOutcome, InstallError> {
        let _lock = InstallLock::acquire(self.layout)?;
        let mut lock = Lockfile::load(&self.layout.lock_file())?;
        let Some(current) = lock.plugins.get(name).cloned() else {
            return Err(InstallError::NotInstalled(name.to_owned()));
        };
        let next = Locked::from_resolved(resolved);
        let dir = self.layout.plugins_dir().join(name);
        let present = dir.exists();
        let same_tree = next.commit == current.commit && next.sha256 == current.sha256;
        if same_tree && present {
            return Ok(UpdateOutcome::UpToDate {
                version: current.version,
            });
        }
        if present && !force && checksum_dir(&dir).ok().as_deref() != Some(current.sha256.as_str())
        {
            return Err(InstallError::Modified(name.to_owned()));
        }
        let before = present
            .then(|| {
                (self.read_permissions)(&dir)
                    .ok()
                    .map(PermissionSet::normalized)
            })
            .flatten();
        let placed = self.place(name, &next, Some(&resolved.version.permissions), present)?;
        let permissions_changed = before.as_ref() != Some(&placed.permissions);
        lock.plugins.insert(name.to_owned(), next);
        self.save_lock(&lock)?;
        Ok(UpdateOutcome::Updated {
            from: current.version,
            placed,
            permissions_changed,
        })
    }

    /// Removes an installed plugin's folder and lock entry. A plugin that is
    /// not in the lock is the user's own and is never touched.
    pub fn remove(&self, name: &str) -> Result<Locked, InstallError> {
        let _lock = InstallLock::acquire(self.layout)?;
        let mut lock = Lockfile::load(&self.layout.lock_file())?;
        let Some(locked) = lock.plugins.remove(name) else {
            return Err(InstallError::NotInstalled(name.to_owned()));
        };
        let dir = self.layout.plugins_dir().join(name);
        remove_tree(&dir).map_err(io_error(&dir))?;
        self.save_lock(&lock)?;
        Ok(locked)
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SyncReport {
    /// Fetched and placed (missing, or replaced with --force).
    pub installed: Vec<Placed>,
    /// Installed by h7, gone from the lock, untouched since: deleted.
    pub removed: Vec<String>,
    /// In the lock but edited by hand: left alone (without --force).
    pub modified: Vec<String>,
    /// Installed by h7, gone from the lock, but edited since: kept.
    pub kept: Vec<String>,
    /// Plugin name and why it could not be installed; the others still are.
    pub failed: Vec<(String, String)>,
}

impl Installer<'_> {
    /// Makes `plugins/` match `plugins.lock`. Never touches the user's own
    /// plugins. Verifies every tree it places against the lock's checksum.
    pub fn sync(&self, force: bool) -> Result<SyncReport, InstallError> {
        let _lock = InstallLock::acquire(self.layout)?;
        let lock = Lockfile::load(&self.layout.lock_file())?;
        let mut report = SyncReport::default();
        for status in plugin_status(self.layout)? {
            let name = status.name;
            let dir = self.layout.plugins_dir().join(&name);
            match status.drift {
                Drift::Ok | Drift::Local => {}
                Drift::Modified if !force => report.modified.push(name),
                Drift::Missing | Drift::Modified => {
                    // Missing and Modified only come from names in the lock.
                    let Some(locked) = lock.plugins.get(&name) else {
                        continue;
                    };
                    match self.place(&name, locked, None, dir.exists()) {
                        Ok(placed) => report.installed.push(placed),
                        Err(error) => report.failed.push((name, error.to_string())),
                    }
                }
                Drift::Unlisted => {
                    let marker = std::fs::read_to_string(dir.join(MARKER)).unwrap_or_default();
                    if checksum_dir(&dir).ok().as_deref() == Some(marker.trim()) {
                        remove_tree(&dir).map_err(io_error(&dir))?;
                        report.removed.push(name);
                    } else {
                        report.kept.push(name);
                    }
                }
            }
        }
        // The .gitignore block follows the lock (it may have come from another machine).
        self.save_lock(&lock)?;
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use h7_protocol::plugin::PermissionSet;

    use super::*;
    use crate::index::{IndexEntry, Resolved};
    use crate::profile::{GITIGNORE_BEGIN, init};
    use crate::test_support::{entry_for, fake_permissions, git, plugin_repo};
    use crate::tree::checksum_dir;

    fn home() -> (tempfile::TempDir, Layout) {
        let dir = tempfile::tempdir().unwrap();
        let layout = Layout::at(dir.path());
        (dir, layout)
    }

    fn resolved(entry: IndexEntry) -> Resolved {
        Resolved {
            registry: "local".into(),
            version: entry.versions[0].clone(),
            entry,
        }
    }

    fn git_perms() -> PermissionSet {
        PermissionSet {
            exec: vec!["git".into()],
            ..Default::default()
        }
    }

    #[test]
    fn installs_a_verified_tree_records_it_and_ignores_it_in_the_profile() {
        crate::skip_without_git!();
        let (_dir, layout) = home();
        init(&layout, &git()).unwrap();
        let (repo, commit) = plugin_repo(
            "plugins/hello",
            "return 1\n",
            Some("[permissions]\nexec = [\"git\"]\n"),
        );
        let entry = entry_for(
            "hello",
            &repo,
            "plugins/hello",
            "1.0.0",
            &commit,
            git_perms(),
        );
        let installer = Installer::new(&layout, &git(), &fake_permissions);

        let placed = installer.install(&resolved(entry.clone())).unwrap();

        assert_eq!(placed.dir, layout.plugins_dir().join("hello"));
        assert_eq!(placed.permissions, git_perms());
        assert_eq!(
            std::fs::read_to_string(placed.dir.join("init.luau")).unwrap(),
            "return 1\n"
        );
        assert!(
            !placed.dir.join("README.md").exists(),
            "only the plugin folder"
        );
        let marker = std::fs::read_to_string(placed.dir.join(MARKER)).unwrap();
        assert_eq!(marker.trim(), entry.versions[0].sha256);
        assert_eq!(checksum_dir(&placed.dir).unwrap(), entry.versions[0].sha256);
        let lock = Lockfile::load(&layout.lock_file()).unwrap();
        let l = &lock.plugins["hello"];
        assert_eq!(
            (l.commit.as_str(), l.registry.as_str(), l.path.as_str()),
            (commit.as_str(), "local", "plugins/hello")
        );
        let ignore = std::fs::read_to_string(layout.profile_dir().join(".gitignore")).unwrap();
        assert!(
            ignore.contains(&format!("{GITIGNORE_BEGIN}\n/plugins/hello/\n")),
            "{ignore}"
        );
        // Installing it again is an update's job.
        assert!(matches!(
            installer.install(&resolved(entry)),
            Err(InstallError::Exists(_))
        ));
    }

    #[test]
    fn a_checksum_mismatch_installs_nothing() {
        crate::skip_without_git!();
        let (_dir, layout) = home();
        let (repo, commit) = plugin_repo("", "return 1\n", None);
        let mut entry = entry_for(
            "hello",
            &repo,
            "",
            "1.0.0",
            &commit,
            PermissionSet::default(),
        );
        entry.versions[0].sha256 = "0".repeat(64);
        let error = Installer::new(&layout, &git(), &fake_permissions)
            .install(&resolved(entry))
            .unwrap_err();
        assert!(matches!(error, InstallError::Checksum { .. }), "{error:?}");
        let left: Vec<_> = std::fs::read_dir(layout.plugins_dir())
            .map(|d| d.collect::<Vec<_>>())
            .unwrap_or_default();
        assert!(left.is_empty(), "no folder, no staging left: {left:?}");
        assert!(
            Lockfile::load(&layout.lock_file())
                .unwrap()
                .plugins
                .is_empty()
        );
    }

    #[test]
    fn permissions_must_match_the_index() {
        crate::skip_without_git!();
        let (_dir, layout) = home();
        let (repo, commit) =
            plugin_repo("", "return 1\n", Some("[permissions]\nexec = [\"git\"]\n"));
        // The index hides the exec grant.
        let entry = entry_for(
            "hello",
            &repo,
            "",
            "1.0.0",
            &commit,
            PermissionSet::default(),
        );
        let error = Installer::new(&layout, &git(), &fake_permissions)
            .install(&resolved(entry))
            .unwrap_err();
        let InstallError::Permissions { manifest, .. } = &error else {
            panic!("{error:?}")
        };
        assert_eq!(manifest, &["run git"]);
        assert!(!layout.plugins_dir().join("hello").exists());
    }

    #[test]
    fn a_broken_manifest_or_a_local_plugin_of_the_same_name_is_refused() {
        crate::skip_without_git!();
        let (_dir, layout) = home();
        let (repo, commit) = plugin_repo("", "return 1\n", Some("broken"));
        let entry = entry_for(
            "hello",
            &repo,
            "",
            "1.0.0",
            &commit,
            PermissionSet::default(),
        );
        let installer = Installer::new(&layout, &git(), &fake_permissions);
        assert!(matches!(
            installer.install(&resolved(entry.clone())),
            Err(InstallError::Manifest { .. })
        ));
        std::fs::create_dir_all(layout.plugins_dir().join("hello")).unwrap();
        assert!(matches!(
            installer.install(&resolved(entry)),
            Err(InstallError::LocalPlugin(_))
        ));
    }

    #[test]
    fn a_commit_fetched_once_installs_again_offline() {
        crate::skip_without_git!();
        let (_dir, layout) = home();
        let (repo, commit) = plugin_repo("", "return 1\n", None);
        let entry = entry_for(
            "hello",
            &repo,
            "",
            "1.0.0",
            &commit,
            PermissionSet::default(),
        );
        let installer = Installer::new(&layout, &git(), &fake_permissions);
        installer.install(&resolved(entry.clone())).unwrap();
        std::fs::remove_dir_all(layout.plugins_dir().join("hello")).unwrap();
        std::fs::remove_file(layout.lock_file()).unwrap();
        drop(repo); // the remote is gone
        installer.install(&resolved(entry)).unwrap();
        assert!(
            layout
                .plugins_dir()
                .join("hello")
                .join("init.luau")
                .is_file()
        );
    }

    #[test]
    fn a_missing_commit_and_a_bad_url_are_clear_errors() {
        crate::skip_without_git!();
        let (_dir, layout) = home();
        let (repo, _) = plugin_repo("", "return 1\n", None);
        let missing = "3".repeat(40);
        let error = fetch_tree(&layout, &git(), &repo.url(), "", &missing).unwrap_err();
        assert!(matches!(error, InstallError::NoCommit { .. }), "{error:?}");
        let error = fetch_tree(&layout, &git(), "--upload-pack=x", "", &missing).unwrap_err();
        assert!(matches!(error, InstallError::BadSource(_)), "{error:?}");
        let error = fetch_tree(&layout, &git(), &repo.url(), "", "HEAD").unwrap_err();
        assert!(matches!(error, InstallError::BadSource(_)), "{error:?}");
    }

    use crate::test_support::Repo;

    /// Version 1.0.0 then 1.1.0 of `hello` in one source repo; 1.1.0 asks to run git.
    fn two_versions() -> (Repo, IndexEntry) {
        let repo = Repo::new();
        repo.write("init.luau", "return 1\n");
        let c1 = repo.commit("1.0.0");
        repo.write("init.luau", "return 2\n");
        repo.write("plugin.toml", "[permissions]\nexec = [\"git\"]\n");
        let c2 = repo.commit("1.1.0");
        let mut entry = entry_for("hello", &repo, "", "1.0.0", &c1, PermissionSet::default());
        let newer = entry_for("hello", &repo, "", "1.1.0", &c2, git_perms());
        entry.versions.push(newer.versions[0].clone());
        (repo, entry)
    }

    fn at(entry: &IndexEntry, version: usize) -> Resolved {
        Resolved {
            registry: "local".into(),
            entry: entry.clone(),
            version: entry.versions[version].clone(),
        }
    }

    #[test]
    fn update_replaces_the_tree_and_reports_new_permissions() {
        crate::skip_without_git!();
        let (_dir, layout) = home();
        let (_repo, entry) = two_versions();
        let installer = Installer::new(&layout, &git(), &fake_permissions);
        installer.install(&at(&entry, 0)).unwrap();
        assert_eq!(
            installer.update("hello", &at(&entry, 0), false).unwrap(),
            UpdateOutcome::UpToDate {
                version: "1.0.0".into()
            }
        );
        let UpdateOutcome::Updated {
            from,
            placed,
            permissions_changed,
        } = installer.update("hello", &at(&entry, 1), false).unwrap()
        else {
            panic!("not updated");
        };
        assert_eq!((from.as_str(), placed.version.as_str()), ("1.0.0", "1.1.0"));
        assert!(permissions_changed);
        assert_eq!(
            std::fs::read_to_string(placed.dir.join("init.luau")).unwrap(),
            "return 2\n"
        );
        assert_eq!(
            Lockfile::load(&layout.lock_file()).unwrap().plugins["hello"].version,
            "1.1.0"
        );
        let names: Vec<String> = std::fs::read_dir(layout.plugins_dir())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(names, ["hello"], "no staging or old folder left");
        // Downgrade to a pinned version works the same way.
        assert!(matches!(
            installer.update("hello", &at(&entry, 0), false),
            Ok(UpdateOutcome::Updated { .. })
        ));
    }

    #[test]
    fn update_refuses_a_hand_edited_plugin_without_force() {
        crate::skip_without_git!();
        let (_dir, layout) = home();
        let (_repo, entry) = two_versions();
        let installer = Installer::new(&layout, &git(), &fake_permissions);
        installer.install(&at(&entry, 0)).unwrap();
        std::fs::write(
            layout.plugins_dir().join("hello").join("init.luau"),
            "edited",
        )
        .unwrap();
        assert!(matches!(
            installer.update("hello", &at(&entry, 1), false),
            Err(InstallError::Modified(_))
        ));
        assert!(matches!(
            installer.update("hello", &at(&entry, 1), true),
            Ok(UpdateOutcome::Updated { .. })
        ));
    }

    #[test]
    fn remove_deletes_the_folder_and_the_lock_entry_only_for_installed_plugins() {
        crate::skip_without_git!();
        let (_dir, layout) = home();
        let (_repo, entry) = two_versions();
        let installer = Installer::new(&layout, &git(), &fake_permissions);
        assert!(matches!(
            installer.update("hello", &at(&entry, 0), false),
            Err(InstallError::NotInstalled(_))
        ));
        installer.install(&at(&entry, 0)).unwrap();
        let removed = installer.remove("hello").unwrap();
        assert_eq!(removed.version, "1.0.0");
        assert!(!layout.plugins_dir().join("hello").exists());
        assert!(
            Lockfile::load(&layout.lock_file())
                .unwrap()
                .plugins
                .is_empty()
        );
        std::fs::create_dir_all(layout.plugins_dir().join("mine")).unwrap();
        assert!(matches!(
            installer.remove("mine"),
            Err(InstallError::NotInstalled(_))
        ));
        assert!(
            layout.plugins_dir().join("mine").exists(),
            "the user's own plugin is never touched"
        );
    }

    use crate::profile::{Drift, plugin_status};

    #[test]
    fn sync_installs_missing_removes_unlisted_and_leaves_edits_and_own_plugins() {
        crate::skip_without_git!();
        let (_dir, layout) = home();
        let (r1, c1) = plugin_repo("", "return 1\n", None);
        let (r2, c2) = plugin_repo("", "return 2\n", None);
        let (r3, c3) = plugin_repo("", "return 3\n", None);
        let installer = Installer::new(&layout, &git(), &fake_permissions);
        for (name, repo, commit) in [("a", &r1, &c1), ("b", &r2, &c2), ("c", &r3, &c3)] {
            let entry = entry_for(name, repo, "", "1.0.0", commit, PermissionSet::default());
            installer.install(&resolved(entry)).unwrap();
        }
        std::fs::create_dir_all(layout.plugins_dir().join("mine")).unwrap();
        std::fs::write(layout.plugins_dir().join("mine").join("init.luau"), "").unwrap();
        // a: deleted by hand; b: edited by hand; c: dropped from the lock (as after a pull).
        std::fs::remove_dir_all(layout.plugins_dir().join("a")).unwrap();
        std::fs::write(layout.plugins_dir().join("b").join("init.luau"), "edited").unwrap();
        let mut lock = Lockfile::load(&layout.lock_file()).unwrap();
        lock.plugins.remove("c");
        lock.save(&layout.lock_file()).unwrap();

        let drift: Vec<(String, Drift)> = plugin_status(&layout)
            .unwrap()
            .into_iter()
            .map(|s| (s.name, s.drift))
            .collect();
        assert_eq!(
            drift,
            [
                ("a".to_owned(), Drift::Missing),
                ("b".to_owned(), Drift::Modified),
                ("c".to_owned(), Drift::Unlisted),
                ("mine".to_owned(), Drift::Local),
            ]
        );

        let report = installer.sync(false).unwrap();
        assert_eq!(
            report
                .installed
                .iter()
                .map(|p| p.name.as_str())
                .collect::<Vec<_>>(),
            ["a"]
        );
        assert_eq!(report.removed, ["c"]);
        assert_eq!(report.modified, ["b"]);
        assert!(report.failed.is_empty());
        assert!(layout.plugins_dir().join("a").join(MARKER).is_file());
        assert!(!layout.plugins_dir().join("c").exists());
        assert!(layout.plugins_dir().join("mine").exists());
        assert_eq!(
            std::fs::read_to_string(layout.plugins_dir().join("b").join("init.luau")).unwrap(),
            "edited"
        );

        let forced = installer.sync(true).unwrap();
        assert_eq!(
            forced
                .installed
                .iter()
                .map(|p| p.name.as_str())
                .collect::<Vec<_>>(),
            ["b"]
        );
        assert!(
            plugin_status(&layout)
                .unwrap()
                .iter()
                .all(|s| matches!(s.drift, Drift::Ok | Drift::Local))
        );
    }

    #[test]
    fn sync_keeps_an_unlisted_folder_that_was_edited() {
        crate::skip_without_git!();
        let (_dir, layout) = home();
        let (repo, commit) = plugin_repo("", "return 1\n", None);
        let installer = Installer::new(&layout, &git(), &fake_permissions);
        installer
            .install(&resolved(entry_for(
                "c",
                &repo,
                "",
                "1.0.0",
                &commit,
                PermissionSet::default(),
            )))
            .unwrap();
        std::fs::write(layout.plugins_dir().join("c").join("init.luau"), "mine now").unwrap();
        std::fs::remove_file(layout.lock_file()).unwrap();
        let report = installer.sync(false).unwrap();
        assert_eq!(report.kept, ["c"]);
        assert!(layout.plugins_dir().join("c").exists());
    }
}
