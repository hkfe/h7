//! Test helpers: git isolated from the developer's configuration, and
//! throwaway repositories with a bare remote. Not part of the API.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::git::Git;

/// Skips the calling test (with a message) when git cannot run.
#[macro_export]
macro_rules! skip_without_git {
    () => {
        if !$crate::test_support::have_git() {
            eprintln!("skipped: git is not installed");
            return;
        }
    };
}

fn empty_config() -> &'static Path {
    static PATH: OnceLock<PathBuf> = OnceLock::new();
    PATH.get_or_init(|| {
        let path = std::env::temp_dir().join(format!("h7-test-gitconfig-{}", std::process::id()));
        std::fs::write(&path, "").unwrap();
        path
    })
}

/// The environment for every git a test runs, in-process or in a child `h7`:
/// no system or user configuration, a fixed identity, never a prompt.
pub fn git_envs() -> Vec<(&'static str, String)> {
    vec![
        ("GIT_CONFIG_NOSYSTEM", "1".into()),
        ("GIT_CONFIG_GLOBAL", empty_config().display().to_string()),
        ("GIT_AUTHOR_NAME", "h7 test".into()),
        ("GIT_AUTHOR_EMAIL", "test@example.invalid".into()),
        ("GIT_COMMITTER_NAME", "h7 test".into()),
        ("GIT_COMMITTER_EMAIL", "test@example.invalid".into()),
        ("GIT_TERMINAL_PROMPT", "0".into()),
    ]
}

pub fn git() -> Git {
    git_envs()
        .into_iter()
        .fold(Git::from_env(), |git, (key, value)| git.env(key, value))
}

pub fn have_git() -> bool {
    git().version().is_ok()
}

pub fn path_str(path: &Path) -> &str {
    path.to_str().expect("test paths are UTF-8")
}

/// A `file://` URL for a local path (`file:///C:/...` on Windows).
pub fn file_url(path: &Path) -> String {
    let path = path_str(path).replace('\\', "/");
    if path.starts_with('/') {
        format!("file://{path}")
    } else {
        format!("file:///{path}")
    }
}

/// An empty bare repository whose HEAD is `main`. Keep the `TempDir`.
pub fn bare_repo() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let bare = dir.path().join("remote.git");
    git()
        .run(None, ["init", "--quiet", "--bare", path_str(&bare)])
        .unwrap();
    git()
        .run(Some(&bare), ["symbolic-ref", "HEAD", "refs/heads/main"])
        .unwrap();
    (dir, bare)
}

/// A work tree and a bare remote. [`Repo::commit`] commits everything and
/// pushes it to the remote's `main`.
pub struct Repo {
    _dir: tempfile::TempDir,
    work: PathBuf,
    bare: PathBuf,
}

impl Default for Repo {
    fn default() -> Self {
        Self::new()
    }
}

impl Repo {
    pub fn new() -> Self {
        let (dir, bare) = bare_repo();
        let work = dir.path().join("work");
        git()
            .run(None, ["init", "--quiet", path_str(&work)])
            .unwrap();
        git()
            .run(Some(&work), ["symbolic-ref", "HEAD", "refs/heads/main"])
            .unwrap();
        Self {
            _dir: dir,
            work,
            bare,
        }
    }

    pub fn write(&self, rel: &str, text: &str) {
        let path = self.work.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    pub fn remove(&self, rel: &str) {
        std::fs::remove_file(self.work.join(rel)).unwrap();
    }

    /// `git add -A`, then [`Repo::commit_index`].
    pub fn commit(&self, message: &str) -> String {
        git().run(Some(&self.work), ["add", "-A"]).unwrap();
        self.commit_index(message)
    }

    /// Commits the index as it is, pushes to the remote's `main`, returns the commit id.
    pub fn commit_index(&self, message: &str) -> String {
        git()
            .run(
                Some(&self.work),
                ["commit", "--quiet", "--allow-empty", "-m", message],
            )
            .unwrap();
        self.push_branch("main");
        git()
            .run_text(Some(&self.work), ["rev-parse", "HEAD"])
            .unwrap()
    }

    /// Pushes the current commit to the remote branch `branch`.
    pub fn push_branch(&self, branch: &str) {
        let refspec = format!("HEAD:refs/heads/{branch}");
        git()
            .run(
                Some(&self.work),
                [
                    "push",
                    "--quiet",
                    "--force",
                    path_str(&self.bare),
                    refspec.as_str(),
                ],
            )
            .unwrap();
    }

    /// Stages a symbolic-link entry `name` -> `target` without touching the
    /// file system (works on Windows). Commit it with [`Repo::commit_index`].
    pub fn add_symlink_entry(&self, name: &str, target: &str) {
        let blob = self.work.join(".h7-link-target");
        std::fs::write(&blob, target).unwrap();
        let oid = git()
            .run_text(Some(&self.work), ["hash-object", "-w", path_str(&blob)])
            .unwrap();
        std::fs::remove_file(&blob).unwrap();
        let info = format!("120000,{oid},{name}");
        git()
            .run(
                Some(&self.work),
                ["update-index", "--add", "--cacheinfo", info.as_str()],
            )
            .unwrap();
    }
    pub fn url(&self) -> String {
        file_url(&self.bare)
    }

    pub fn bare(&self) -> &Path {
        &self.bare
    }

    pub fn work(&self) -> &Path {
        &self.work
    }
}

/// The folder test registries keep their index in, like the default registry.
pub const REGISTRY_PATH: &str = "h7-plugins";

/// A registry repository: `h7-plugins/registry.toml` and one file per entry,
/// committed and pushed.
pub fn registry_repo(entries: &[crate::index::IndexEntry]) -> Repo {
    let repo = Repo::new();
    repo.write(&format!("{REGISTRY_PATH}/registry.toml"), "format = 1\n");
    for entry in entries {
        repo.write(
            &format!("{REGISTRY_PATH}/plugins/{}.toml", entry.name),
            &toml::to_string(entry).unwrap(),
        );
    }
    repo.commit("registry");
    repo
}

/// A plugin source repository with one plugin in folder `path` (`""` = the
/// root): `init.luau` and, if given, `plugin.toml`. Returns the repo and commit.
pub fn plugin_repo(path: &str, init: &str, manifest: Option<&str>) -> (Repo, String) {
    let repo = Repo::new();
    let at = |name: &str| {
        if path.is_empty() {
            name.to_owned()
        } else {
            format!("{path}/{name}")
        }
    };
    repo.write(&at("init.luau"), init);
    if let Some(manifest) = manifest {
        repo.write(&at("plugin.toml"), manifest);
    }
    repo.write("README.md", "not part of the plugin when path is set\n");
    let commit = repo.commit("plugin");
    (repo, commit)
}

/// An index entry for the plugin at `commit:path`, its checksum computed from git objects.
pub fn entry_for(
    name: &str,
    repo: &Repo,
    path: &str,
    version: &str,
    commit: &str,
    permissions: h7_protocol::plugin::PermissionSet,
) -> crate::index::IndexEntry {
    let tree = crate::tree::Tree::from_git(&git(), repo.bare(), commit, path).unwrap();
    crate::index::IndexEntry {
        name: name.into(),
        description: format!("{name} for tests"),
        source: repo.url(),
        path: path.into(),
        versions: vec![crate::index::IndexVersion {
            version: version.into(),
            commit: commit.into(),
            sha256: tree.checksum(),
            min_h7: "0.1.0".into(),
            permissions,
        }],
    }
}

/// Stands in for `h7_plugin::permissions::read_manifest` (which this crate
/// must not link): a `plugin.toml` containing `exec = ["git"]` asks to run
/// git; any other or none asks for nothing; one containing `broken` fails.
pub fn fake_permissions(dir: &Path) -> Result<h7_protocol::plugin::PermissionSet, String> {
    match std::fs::read_to_string(dir.join("plugin.toml")) {
        Ok(text) if text.contains("broken") => Err("plugin.toml: broken".into()),
        Ok(text) if text.contains("exec = [\"git\"]") => Ok(h7_protocol::plugin::PermissionSet {
            exec: vec!["git".into()],
            ..Default::default()
        }),
        _ => Ok(Default::default()),
    }
}
