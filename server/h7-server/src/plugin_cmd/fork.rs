//! `h7-server plugin fork <name> [dir]` (plugin API v3 16.1): copies an
//! installed plugin's build out of `<home>/plugins/<name>` into a folder
//! you change, and records where it came from in `.h7-fork.toml` (name,
//! version, repository).
//!
//! `h7 plugin fork` runs this, then loads the folder as `h7 plugin dev`
//! does (`plugins.dev_add`): the server stops the installed copy while the
//! fork runs, and starts it again when the fork is taken out. The fork is
//! a dev plugin: it gets no secrets, its trust is `dev`, and it holds
//! nothing the person agreed to for the installed copy. The server asks
//! again for each grant it needs, and keeps the answers in memory.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use h7_plugins_host::manifest;
use h7_plugins_host::packages::lockfile;

use super::PluginCmdError;

/// The file a fork records its upstream in. The check and the pack skip
/// it, as they skip other tool files. The server reads it to ask a fork
/// for its grants again.
pub use h7_plugins_host::host::FORK_FILE;

/// What `.h7-fork.toml` holds: the installed build the fork was copied
/// from.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Upstream {
    pub name: String,
    pub version: String,
    /// The manifest's `repository`, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
}

/// A fork that was made: its folder and its upstream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Forked {
    pub dir: PathBuf,
    pub upstream: Upstream,
}

/// Copies the installed plugin `name` of `home` into `target`, which must
/// not exist or be empty, and writes `.h7-fork.toml` there. The version
/// is the lock's, or the manifest's when the lock does not name it.
pub fn fork(home: &Path, name: &str, target: &Path) -> Result<Forked, PluginCmdError> {
    if !manifest::valid_name(name) {
        return Err(PluginCmdError::BadName { name: name.into() });
    }
    let installed = lockfile::plugins_dir(home).join(name);
    if !installed.join("plugin.toml").is_file() {
        return Err(PluginCmdError::NotInstalled { name: name.into() });
    }
    let m = manifest::parse_dir(&installed).map_err(|problems| PluginCmdError::Problems {
        dir: installed.clone(),
        problems: problems.iter().map(ToString::to_string).collect(),
    })?;
    let entry = lockfile::installed(home, name)
        .map_err(|e| PluginCmdError::read(&lockfile::plugins_dir(home).join("lock.json"), e))?;
    let version = entry
        .map(|e| e.version)
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| m.version.to_string());
    free(target)?;
    copy(&installed, target)?;
    let upstream = Upstream {
        name: name.into(),
        version,
        repository: m.repository.clone(),
    };
    let text = toml::to_string(&upstream).map_err(|e| PluginCmdError::Build {
        dir: target.to_path_buf(),
        why: e.to_string(),
    })?;
    let path = target.join(FORK_FILE);
    let text = format!("# Where this fork came from (h7 plugin fork).\n{text}");
    fs::write(&path, text).map_err(|e| PluginCmdError::write(&path, e))?;
    Ok(Forked {
        dir: target.to_path_buf(),
        upstream,
    })
}

/// The upstream a fork's folder records, or `None` when it has no
/// `.h7-fork.toml`.
pub fn upstream(dir: &Path) -> Result<Option<Upstream>, PluginCmdError> {
    let path = dir.join(FORK_FILE);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(PluginCmdError::read(&path, e)),
    };
    toml::from_str(&text)
        .map(Some)
        .map_err(|e| PluginCmdError::read(&path, io::Error::other(e)))
}

/// Refuses a target that is there and is not an empty folder.
fn free(target: &Path) -> Result<(), PluginCmdError> {
    let taken = || PluginCmdError::ForkTarget {
        target: target.to_path_buf(),
    };
    match fs::symlink_metadata(target) {
        Ok(meta) if !meta.is_dir() || meta.file_type().is_symlink() => Err(taken()),
        Ok(_) => {
            let mut list = fs::read_dir(target).map_err(|e| PluginCmdError::read(target, e))?;
            if list.next().is_some() {
                return Err(taken());
            }
            Ok(())
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(PluginCmdError::read(target, e)),
    }
}

/// Copies the folders and files of `from` into `to`. Links are left out:
/// a plugin holds only plain files and folders.
fn copy(from: &Path, to: &Path) -> Result<(), PluginCmdError> {
    fs::create_dir_all(to).map_err(|e| PluginCmdError::write(to, e))?;
    let list = fs::read_dir(from).map_err(|e| PluginCmdError::read(from, e))?;
    for entry in list {
        let entry = entry.map_err(|e| PluginCmdError::read(from, e))?;
        let kind = entry
            .file_type()
            .map_err(|e| PluginCmdError::read(&entry.path(), e))?;
        let at = to.join(entry.file_name());
        if kind.is_dir() {
            copy(&entry.path(), &at)?;
        } else if kind.is_file() {
            fs::copy(entry.path(), &at).map_err(|e| PluginCmdError::write(&at, e))?;
        }
    }
    Ok(())
}
