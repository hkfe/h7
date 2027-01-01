//! The I1 folder jail. A path is folded lexically (`.` dropped, `..`
//! popped, never above the top), then its deepest existing ancestor is
//! canonicalized (symlinks resolved) and the missing tail appended. The
//! result must lie under the canonical root. Callers must use the
//! returned path, never the one they were given.
//!
//! The jail is a check, not an open; the files service must open beneath
//! the root. Two escapes follow from that, by design, and no test here
//! asserts that they succeed:
//!
//! - A hard link inside the root to a file outside it is accepted. A hard
//!   link is the same inode under another name, and the jail checks names.
//! - A folder swapped for a link to outside after the check makes the
//!   returned path escape when it is opened later. A no-follow open is not
//!   enough: `O_NOFOLLOW` guards only the last component, so a swapped
//!   intermediate folder link still escapes.
//!
//! So the files service must open beneath the root (`openat2` with
//! `RESOLVE_BENEATH`, or each component opened with no-follow from a root
//! directory handle).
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

use h7_errors::codes;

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
    /// The stable `h7/` code for this refusal.
    pub fn code(&self) -> &'static str {
        match self {
            JailError::Root(_) => codes::JAIL_ROOT.as_str(),
            JailError::Outside(_) => codes::PATH_OUTSIDE_WORKSPACE.as_str(),
            JailError::BadPath(_) => codes::BAD_PATH.as_str(),
        }
    }

    /// What the user can do next: the registry's `next` text, word for word.
    pub fn next_step(&self) -> &'static str {
        match self {
            JailError::Root(_) => "check that the workspace folder exists and is a folder",
            JailError::Outside(_) => "use a path inside the workspace",
            JailError::BadPath(_) => "use a plain path inside the workspace",
        }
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
    //! The early refusal is a security rule that `resolve` cannot show on
    //! a CI runner: a late refusal (after a lookup that contacts the host)
    //! gives the same `Outside` outcome. These pure functions return the
    //! decision itself, so the rule is checked here.

    use super::*;
    use std::ffi::OsStr;

    type Row<'a> = (&'a str, Option<Prefix<'a>>, Option<Prefix<'a>>, bool);

    fn os(s: &str) -> &OsStr {
        OsStr::new(s)
    }

    #[test]
    fn volumes_compare_equal_across_spellings() {
        let dev = Some(Prefix::DeviceNS(os("NUL")));
        let bare = Some(Prefix::Verbatim(os("x")));
        #[rustfmt::skip]
        let rows: &[Row<'_>] = &[
            ("plain and verbatim disk, any case", Some(Prefix::Disk(b'C')), Some(Prefix::VerbatimDisk(b'c')), true),
            ("plain and verbatim UNC, any case", Some(Prefix::VerbatimUNC(os("s"), os("sh"))), Some(Prefix::UNC(os("S"), os("SH"))), true),
            ("no prefix on both sides", None, None, true),
            ("UNC and disk", Some(Prefix::UNC(os("host"), os("share"))), Some(Prefix::VerbatimDisk(b'C')), false),
            ("two disk letters", Some(Prefix::Disk(b'D')), Some(Prefix::VerbatimDisk(b'C')), false),
            ("two shares on one server", Some(Prefix::UNC(os("s"), os("a"))), Some(Prefix::UNC(os("s"), os("b"))), false),
            ("device namespace and itself", dev, dev, false),
            ("bare verbatim and itself", bare, bare, false),
            ("device namespace and disk", dev, Some(Prefix::VerbatimDisk(b'C')), false),
        ];
        let failed: Vec<&str> = rows
            .iter()
            .filter(|(_, a, b, want)| same_volume(*a, *b) != *want)
            .map(|(name, ..)| *name)
            .collect();
        assert!(failed.is_empty(), "rows failed: {failed:?}");
    }

    #[test]
    fn prefixes_refused_before_any_lookup() {
        let c_root = Some(Prefix::VerbatimDisk(b'C'));
        let unc_root = Some(Prefix::VerbatimUNC(os("srv"), os("share")));
        #[rustfmt::skip]
        let rows: &[Row<'_>] = &[
            // Another volume: refused on the spelling, the host is never contacted.
            ("UNC input, disk root", Some(Prefix::UNC(os("h"), os("s"))), c_root, true),
            ("verbatim UNC input, disk root", Some(Prefix::VerbatimUNC(os("h"), os("s"))), c_root, true),
            ("device namespace input, disk root", Some(Prefix::DeviceNS(os("NUL"))), c_root, true),
            ("bare verbatim input, disk root", Some(Prefix::Verbatim(os("x"))), c_root, true),
            ("UNC input on another share of the root's server", Some(Prefix::UNC(os("srv"), os("other"))), unc_root, true),
            // The root's own share: not refused, canonicalize decides.
            ("UNC input on the root's share", Some(Prefix::UNC(os("SRV"), os("Share"))), unc_root, false),
            // Drive letters: a subst or mapped drive may be the root's
            // volume under another letter, so canonicalize decides.
            ("drive input, UNC root", Some(Prefix::Disk(b'Z')), unc_root, false),
            ("drive input, disk root", Some(Prefix::Disk(b'Z')), c_root, false),
            ("verbatim drive input, disk root", Some(Prefix::VerbatimDisk(b'Z')), c_root, false),
            ("no prefix", None, None, false),
        ];
        let failed: Vec<&str> = rows
            .iter()
            .filter(|(_, input, root, want)| refused_early(*input, *root) != *want)
            .map(|(name, ..)| *name)
            .collect();
        assert!(failed.is_empty(), "rows failed: {failed:?}");
    }
}
