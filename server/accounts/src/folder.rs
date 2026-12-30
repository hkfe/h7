//! Login folders. An account is its folder: the provider's program keeps
//! the login and the chats there.
//!
//! The marker says that a folder is an account's. "The folder exists" is
//! not enough: when a disk is not connected its empty mount point does
//! exist, and the provider's program would fill it.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::file::FILE;
use crate::id::AccountId;
use crate::{AccountsError, Gone};

/// The file in a login folder that holds the account's id.
pub const MARKER: &str = ".h7-account";

/// The folder in `H7_HOME` where H7 makes login folders.
pub const FOLDERS: &str = "accounts";

/// Folders a chosen login folder must have nothing to do with. The caller
/// knows them; the registered folders and the recorded main ones are
/// checked without being named here.
#[derive(Clone, Copy, Debug, Default)]
pub struct Around<'a> {
    /// The folders of H7's workspaces.
    pub workspaces: &'a [PathBuf],
    /// The providers' own default folders (where they keep a login when no
    /// variable names a folder).
    pub defaults: &'a [PathBuf],
}

/// Whether both are one folder on disk: another spelling, another case or a
/// link does not make it a second one. Two missing folders are compared by
/// spelling.
pub(crate) fn same(a: &Path, b: &Path) -> bool {
    a == b || same_file::is_same_file(a, b).unwrap_or(false)
}

/// Whether `inner` is `outer` or lies somewhere below it, by the folders on
/// disk.
pub(crate) fn within(inner: &Path, outer: &Path) -> bool {
    // `inner` may go through a link: its real parents count.
    let real = fs::canonicalize(inner).unwrap_or_else(|_| inner.to_owned());
    inner.ancestors().any(|a| a == outer) || real.ancestors().any(|a| same(a, outer))
}

/// `path` absolute and, on Windows, in its plain form: `C:\x`, not
/// `\\?\C:\x`, which not every program can open.
pub(crate) fn plain(path: &Path) -> PathBuf {
    let path = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
    #[cfg(windows)]
    if let Some(Component::Prefix(prefix)) = path.components().next()
        && let std::path::Prefix::VerbatimDisk(disk) = prefix.kind()
    {
        let rest: PathBuf = path.components().skip(1).collect();
        return PathBuf::from(format!("{}:", char::from(disk))).join(rest);
    }
    path
}

fn bad(folder: &Path, why: impl Into<String>) -> AccountsError {
    AccountsError::BadFolder {
        folder: folder.to_owned(),
        why: why.into(),
    }
}

/// A folder somebody chose, as it will be stored: absolute, on a local
/// disk by its spelling, there, and not a link. Says nothing about which
/// folder it is.
pub(crate) fn chosen(folder: &Path) -> Result<PathBuf, AccountsError> {
    if folder.to_str().is_none_or(|t| t.contains('\0')) {
        return Err(bad(folder, "accounts.toml cannot hold this path"));
    }
    if let Some(Component::Prefix(prefix)) = folder.components().next()
        && !matches!(prefix.kind(), std::path::Prefix::Disk(_))
    {
        return Err(bad(folder, "use a folder on a local disk, such as C:\\x"));
    }
    if !folder.is_absolute() {
        return Err(bad(folder, "the path must be absolute"));
    }
    if folder.components().any(|c| c == Component::ParentDir) {
        return Err(bad(folder, "write the path without .."));
    }
    // Without a `/` at the end, which would make a link look like the
    // folder it points to.
    let folder: PathBuf = folder.components().collect();
    match fs::symlink_metadata(&folder) {
        Ok(meta) if meta.is_symlink() => Err(bad(&folder, "it is a link; name the folder itself")),
        Ok(meta) if meta.is_dir() => Ok(folder),
        Ok(_) => Err(bad(&folder, "it is not a folder")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Err(bad(&folder, "it does not exist")),
        Err(e) => Err(bad(
            &folder,
            format!("it cannot be looked at ({})", e.kind()),
        )),
    }
}

/// Refuses a chosen folder that is, holds or lies in a folder that is
/// something else already.
pub(crate) fn apart(folder: &Path, home: &Path, around: &Around) -> Result<(), AccountsError> {
    let ours = home.join(FOLDERS);
    if within(&ours, folder) || within(home, folder) {
        return Err(bad(folder, "it holds H7's own folder"));
    }
    if within(folder, home) && !within(folder, &ours) {
        return Err(bad(folder, "it is inside H7's own folder"));
    }
    if around.workspaces.iter().any(|w| within(folder, w)) {
        return Err(bad(folder, "it is inside a workspace"));
    }
    if around.defaults.iter().any(|d| overlap(folder, d)) {
        return Err(bad(folder, "a provider keeps its usual login there"));
    }
    Ok(())
}

/// Whether one of the two is the other or lies in it.
pub(crate) fn overlap(a: &Path, b: &Path) -> bool {
    within(a, b) || within(b, a)
}

/// The text of the folder's marker, `None` when it has none.
pub(crate) fn marker(folder: &Path) -> io::Result<Option<String>> {
    let path = folder.join(MARKER);
    match fs::symlink_metadata(&path) {
        Ok(meta) if meta.is_file() => {}
        // A pipe would block the read; a link could name another's marker.
        Ok(_) => return Err(io::ErrorKind::InvalidData.into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    }
    let mut bytes = Vec::new();
    File::open(&path)?.take(1024).read_to_end(&mut bytes)?;
    Ok(Some(String::from_utf8_lossy(&bytes).trim().to_owned()))
}

/// Whether `folder` is some account's, also one that no list here names. A
/// marker that is no plain file counts too.
pub(crate) fn marked(folder: &Path) -> bool {
    folder.join(MARKER).symlink_metadata().is_ok()
}

/// Whether `folder` is one that an H7 home other than `here` made and still
/// has.
pub(crate) fn of_another_home(folder: &Path, here: &Path) -> bool {
    let real = fs::canonicalize(folder).unwrap_or_else(|_| folder.to_owned());
    let all = real.parent().filter(|all| all.ends_with(FOLDERS));
    let home = all.and_then(Path::parent);
    home.is_some_and(|home| home.join(FILE).exists() && !same(home, here))
}

/// Whether `folder` is there and is the one of `id`.
pub(crate) fn check(folder: &Path, id: &AccountId) -> Result<(), Gone> {
    // A relative path would be looked up from wherever H7 was started: the
    // list comes from another system, say.
    if !folder.is_absolute() {
        return Err(Gone::Folder);
    }
    match fs::metadata(folder) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => return Err(Gone::Folder),
        Err(e) => {
            return Err(match e.kind() {
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => Gone::Folder,
                other => Gone::Unreadable(other),
            });
        }
    }
    match marker(folder) {
        Ok(Some(found)) if found == id.as_str() => Ok(()),
        Ok(Some(_)) => Err(Gone::OtherAccount),
        Ok(None) => Err(Gone::Marker),
        Err(e) => Err(match e.kind() {
            // Taken away since we looked, or no plain file.
            io::ErrorKind::NotFound | io::ErrorKind::InvalidData => Gone::Marker,
            other => Gone::Unreadable(other),
        }),
    }
}

/// Writes the marker of a folder that has none.
pub(crate) fn mark(folder: &Path, id: &AccountId) -> io::Result<()> {
    let path = folder.join(MARKER);
    let written = private(&path).and_then(|mut file| {
        file.write_all(format!("{id}\n").as_bytes())?;
        file.sync_all()
    });
    match written {
        Ok(()) => {
            let _ = h7_store::atomic::sync_dir(folder);
            Ok(())
        }
        // Somebody else's marker, made since we looked: it stays.
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Err(e),
        Err(e) => {
            let _ = fs::remove_file(&path);
            Err(e)
        }
    }
}

/// Makes `<home>/accounts/<id>`, for its owner only, with its marker. An
/// existing folder is never taken over.
pub(crate) fn make(home: &Path, id: &AccountId) -> io::Result<PathBuf> {
    let all = home.join(FOLDERS);
    private_dirs(&all)?;
    let folder = all.join(id.as_str());
    dir_builder(false).create(&folder)?;
    if let Err(e) = mark(&folder, id) {
        let _ = fs::remove_dir(&folder);
        return Err(e);
    }
    Ok(folder)
}

/// Takes back what [`make`] or [`mark`] did for an account that could not be
/// saved. `made`: H7 made the folder too. A folder somebody put a file into
/// stays.
pub(crate) fn unmake(folder: &Path, made: bool) {
    let _ = fs::remove_file(folder.join(MARKER));
    if made {
        let _ = fs::remove_dir(folder);
    }
}

/// Writes a small file in `folder` and removes it again: a full or
/// read-only disk shows only then.
pub(crate) fn writable(folder: &Path) -> io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let path = folder.join(format!(".h7-write-test-{}-{n}", std::process::id()));
    // Left by a killed H7 with the same process id.
    let _ = fs::remove_file(&path);
    let written = private(&path).and_then(|mut file| {
        file.write_all(b"H7 checks that it can write here.\n")?;
        file.sync_all()
    });
    let _ = fs::remove_file(&path);
    written
}

/// `dir` and its missing parents, for their owner only.
pub(crate) fn private_dirs(dir: &Path) -> io::Result<()> {
    dir_builder(true).create(dir)
}

/// New folders are owner-only on Unix. On Windows they take the rights of
/// the user's profile, where `H7_HOME` normally is.
fn dir_builder(recursive: bool) -> DirBuilder {
    let mut builder = DirBuilder::new();
    builder.recursive(recursive);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder
}

/// A new file for its owner only.
fn private(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}
