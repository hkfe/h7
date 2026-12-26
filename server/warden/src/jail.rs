//! The I1 folder jail. A path is folded lexically (`.` dropped, `..`
//! popped, never above the top), then its deepest existing ancestor is
//! canonicalized (symlinks resolved) and the missing tail appended. The
//! result must lie under the canonical root. Callers must use the
//! returned path, never the one they were given.
//!
//! This is a check, not an open. A link swapped in after the check is the
//! files service's problem, and a no-follow open is not enough there:
//! `O_NOFOLLOW` guards only the last component, so a swapped intermediate
//! folder link still escapes. The files service must open beneath the
//! root (`openat2` with `RESOLVE_BENEATH`, or each component opened with
//! no-follow from a root directory handle).
//!
//! An input spelled as another volume (a UNC share, a device namespace, a
//! bare verbatim prefix) is refused before anything touches the disk, so
//! such a spelling never makes Windows contact that host. This covers the
//! spelling of the input only: a link planted inside the workspace that
//! points at `\\host\share` is still followed when it is resolved.
//! Drive-letter inputs are not short-circuited: a subst or mapped drive
//! can name the root's volume under another letter, so canonicalize
//! decides.

use std::ffi::OsString;
use std::fs;
use std::io::ErrorKind;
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

impl JailError {
    pub fn code(&self) -> &'static str {
        match self {
            JailError::Root(_) => "h7/jail_root",
            JailError::Outside(_) => "h7/path_outside_workspace",
            JailError::BadPath(_) => "h7/jail_bad_path",
        }
    }

    pub fn next_step(&self) -> &'static str {
        "use a path inside the workspace"
    }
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
            if refused_early(prefix_of(path), prefix_of(&self.root)) {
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

/// Whether an absolute input is refused on its prefix alone, before the
/// disk is touched. Drive letters fall through to canonicalize, which is
/// authoritative: `Z:` may be a subst or mapped drive for the root.
fn refused_early(input: Option<Prefix<'_>>, root: Option<Prefix<'_>>) -> bool {
    match input {
        None | Some(Prefix::Disk(_) | Prefix::VerbatimDisk(_)) => false,
        _ => !same_volume(input, root),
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
/// the names below it that do not. `None` if a lookup fails for any
/// reason other than "missing" (permission denied, name too long): an
/// unreadable folder may hide a link, so it fails closed.
fn split_existing(path: &Path) -> Option<(PathBuf, Vec<OsString>)> {
    let mut existing = path.to_path_buf();
    let mut rest = Vec::new();
    loop {
        match fs::symlink_metadata(&existing) {
            Ok(_) => break,
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                rest.push(existing.file_name()?.to_os_string());
                if !existing.pop() {
                    return None;
                }
            }
            Err(_) => return None,
        }
    }
    rest.reverse();
    Some((existing, rest))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    fn os(s: &str) -> &OsStr {
        OsStr::new(s)
    }

    #[test]
    fn plain_and_verbatim_spellings_are_the_same_volume() {
        assert!(same_volume(
            Some(Prefix::Disk(b'C')),
            Some(Prefix::VerbatimDisk(b'c'))
        ));
        assert!(same_volume(
            Some(Prefix::VerbatimUNC(os("s"), os("sh"))),
            Some(Prefix::UNC(os("S"), os("SH")))
        ));
        assert!(same_volume(None, None));
    }

    #[test]
    fn other_volumes_differ() {
        assert!(!same_volume(
            Some(Prefix::UNC(os("host"), os("share"))),
            Some(Prefix::VerbatimDisk(b'C'))
        ));
        assert!(!same_volume(
            Some(Prefix::Disk(b'D')),
            Some(Prefix::VerbatimDisk(b'C'))
        ));
        assert!(!same_volume(
            Some(Prefix::UNC(os("s"), os("a"))),
            Some(Prefix::UNC(os("s"), os("b")))
        ));
    }

    #[test]
    fn device_and_bare_verbatim_prefixes_never_match() {
        let dev = Some(Prefix::DeviceNS(os("NUL")));
        assert!(!same_volume(dev, dev));
        let bare = Some(Prefix::Verbatim(os("x")));
        assert!(!same_volume(bare, bare));
        assert!(!same_volume(dev, Some(Prefix::VerbatimDisk(b'C'))));
    }

    #[test]
    fn non_drive_inputs_on_another_volume_are_refused_early() {
        let root = Some(Prefix::VerbatimDisk(b'C'));
        assert!(refused_early(Some(Prefix::UNC(os("h"), os("s"))), root));
        assert!(refused_early(
            Some(Prefix::VerbatimUNC(os("h"), os("s"))),
            root
        ));
        assert!(refused_early(Some(Prefix::DeviceNS(os("NUL"))), root));
        assert!(refused_early(Some(Prefix::Verbatim(os("x"))), root));
    }

    #[test]
    fn unc_input_on_the_roots_share_is_not_refused_early() {
        let root = Some(Prefix::VerbatimUNC(os("srv"), os("share")));
        assert!(!refused_early(
            Some(Prefix::UNC(os("SRV"), os("Share"))),
            root
        ));
    }

    #[test]
    fn drive_inputs_fall_through_to_canonicalize() {
        // A subst or mapped `Z:` may be the root's volume under another
        // letter, so only canonicalize can say.
        let unc_root = Some(Prefix::VerbatimUNC(os("srv"), os("share")));
        assert!(!refused_early(Some(Prefix::Disk(b'Z')), unc_root));
        let c_root = Some(Prefix::VerbatimDisk(b'C'));
        assert!(!refused_early(Some(Prefix::Disk(b'Z')), c_root));
        assert!(!refused_early(Some(Prefix::VerbatimDisk(b'Z')), c_root));
        assert!(!refused_early(None, None));
    }
}
