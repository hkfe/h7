//! The I1 folder jail. A path is folded lexically (`.` dropped, `..`
//! popped, never above the top), then its deepest existing ancestor is
//! canonicalized (symlinks resolved) and the missing tail appended. The
//! result must lie under the canonical root. Callers must use the
//! returned path, never the one they were given; a link swapped after the
//! check is the files service's problem (open with no-follow there).
//!
//! An absolute path on another volume (another drive, a UNC share, a
//! device namespace) is refused before anything touches the disk, so a
//! hostile `\\host\share` path never makes Windows contact that host.

use std::ffi::OsString;
use std::fs;
use std::path::{Component, Path, PathBuf, Prefix};

/// Why a path was refused. Paths come from agents, so they render with
/// `{:?}`: control characters and ANSI escapes reach logs escaped.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum JailError {
    #[error("jail root {0:?} is not an existing folder")]
    Root(String),
    #[error("{0:?} is outside the jail")]
    Outside(String),
    #[error("{0:?} is not a usable path")]
    BadPath(String),
}

/// A folder that paths must stay inside. Holds the canonical root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Jail {
    root: PathBuf,
}

impl Jail {
    /// Canonicalizes `root`, which must be an existing folder.
    pub fn new(root: &Path) -> Result<Jail, JailError> {
        let shown = root.display().to_string();
        let canon = fs::canonicalize(root).map_err(|_| JailError::Root(shown.clone()))?;
        if !canon.is_dir() {
            return Err(JailError::Root(shown));
        }
        Ok(Jail { root: canon })
    }

    /// The canonical root.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The real path `path` names, relative paths taken from the root.
    /// `Outside` if it leaves the root by `..`, a symlink or another
    /// volume; `BadPath` for NUL bytes, drive-relative or root-relative
    /// Windows paths, and `/` inside a verbatim component.
    pub fn resolve(&self, path: &Path) -> Result<PathBuf, JailError> {
        let shown = path.display().to_string();
        if path.as_os_str().as_encoded_bytes().contains(&0) {
            return Err(JailError::BadPath(shown));
        }
        let joined = if path.is_absolute() {
            if !same_volume(prefix_of(path), prefix_of(&self.root)) {
                return Err(JailError::Outside(shown));
            }
            path.to_path_buf()
        } else if path
            .components()
            .any(|c| matches!(c, Component::Prefix(_) | Component::RootDir))
        {
            return Err(JailError::BadPath(shown));
        } else {
            self.root.join(path)
        };
        if joined.components().any(|c| match c {
            Component::Normal(part) => part.as_encoded_bytes().contains(&b'/'),
            _ => false,
        }) {
            return Err(JailError::BadPath(shown));
        }
        let lexical = normalize(&joined).ok_or_else(|| JailError::Outside(shown.clone()))?;
        let (existing, rest) =
            split_existing(&lexical).ok_or_else(|| JailError::Outside(shown.clone()))?;
        let real = fs::canonicalize(&existing).map_err(|_| JailError::Outside(shown.clone()))?;
        let full = rest.iter().fold(real, |p, part| p.join(part));
        if full.starts_with(&self.root) {
            Ok(full)
        } else {
            Err(JailError::Outside(shown))
        }
    }

    /// Whether `resolve` accepts `path`.
    pub fn contains(&self, path: &Path) -> bool {
        self.resolve(path).is_ok()
    }
}

fn prefix_of(path: &Path) -> Option<Prefix<'_>> {
    match path.components().next() {
        Some(Component::Prefix(p)) => Some(p.kind()),
        _ => None,
    }
}

/// A volume a path prefix names, in a form that compares equal across
/// the plain and verbatim spellings.
#[derive(PartialEq, Eq)]
enum Volume {
    Local,
    Disk(u8),
    Unc(String, String),
}

fn volume(prefix: Option<Prefix<'_>>) -> Option<Volume> {
    match prefix {
        None => Some(Volume::Local),
        Some(Prefix::Disk(d) | Prefix::VerbatimDisk(d)) => {
            Some(Volume::Disk(d.to_ascii_uppercase()))
        }
        Some(Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share)) => Some(Volume::Unc(
            server.to_string_lossy().to_lowercase(),
            share.to_string_lossy().to_lowercase(),
        )),
        // Device namespaces and bare verbatim prefixes never name the
        // root's volume.
        Some(Prefix::DeviceNS(_) | Prefix::Verbatim(_)) => None,
    }
}

fn same_volume(a: Option<Prefix<'_>>, b: Option<Prefix<'_>>) -> bool {
    match (volume(a), volume(b)) {
        (Some(x), Some(y)) => x == y,
        _ => false,
    }
}

/// Drops `.` and folds `..` without touching the disk. `None` if `..`
/// climbs above the top.
fn normalize(path: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    let mut depth = 0usize;
    for c in path.components() {
        match c {
            Component::Prefix(_) | Component::RootDir => out.push(c.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                depth = depth.checked_sub(1)?;
                out.pop();
            }
            Component::Normal(part) => {
                out.push(part);
                depth += 1;
            }
        }
    }
    Some(out)
}

/// The deepest ancestor of `path` that exists (file, folder or link) and
/// the names below it that do not.
fn split_existing(path: &Path) -> Option<(PathBuf, Vec<OsString>)> {
    let mut existing = path.to_path_buf();
    let mut rest = Vec::new();
    while fs::symlink_metadata(&existing).is_err() {
        rest.push(existing.file_name()?.to_os_string());
        if !existing.pop() {
            return None;
        }
    }
    rest.reverse();
    Some((existing, rest))
}
