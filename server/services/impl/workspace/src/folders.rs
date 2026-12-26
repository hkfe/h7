//! Folder rules the workspace service answers with, read from the disk
//! without running git or any other process. Ported from 0.5
//! (`services/workspace.rs` and `git/layout.rs`): the find-up rules, the
//! repository layout and the full-path `inside`.
//!
//! `jail` is the I1 folder jail's root (canonical): a walk up stops there
//! and nothing past it is read. `None` is I0: the walk goes to the
//! filesystem root.

use std::ffi::OsString;
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf, Prefix};

/// The longest name [`derive_name`] gives (a workspace segment's limit).
const MAX_NAME: usize = h7_kernel::MAX_SEGMENT;

/// The most of a `.git` file or a `HEAD` read: their first line is a few
/// dozen bytes, and a longer one is not git's.
const LINE_LIMIT: u64 = 4096;

/// What a folder's repository looks like.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RepoFacts {
    /// The repository root containing the folder (a linked worktree's own).
    pub root: Option<PathBuf>,
    /// HEAD's branch; `None` when detached, unreadable or past the jail.
    pub branch: Option<String>,
}

/// Whether `name` is one plain name for `find_up`, on every system: not
/// empty, `.` or `..`, and no `/`, `\` or `:` (a path, a drive, or on
/// Windows an alternate data stream: `.git:x`).
pub fn plain_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\\', ':'])
}

/// Whether H7 may look at `path` on its own: on Windows not a network
/// share (`\\host\share`, where opening a file connects to that computer
/// with the user's credentials and can hang), a `\\.\` device path, or a
/// drive-relative `C:x`.
pub fn local(path: &Path) -> bool {
    let mut parts = path.components();
    match parts.next() {
        Some(Component::Prefix(prefix)) => {
            matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
                && matches!(parts.next(), Some(Component::RootDir))
        }
        _ => true,
    }
}

/// `path` with `.` dropped and `..` applied by its text.
fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// `rel` applied to `base` one component at a time (a `\\?\` base takes
/// no `..` or `/` from the system).
fn lexical_join(base: &Path, rel: &Path) -> PathBuf {
    if rel.is_absolute() {
        return lexical(rel);
    }
    let mut out = base.to_path_buf();
    for part in rel.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// A path's text for comparison: lexical, and on Windows without the
/// `\\?\` prefix and in lower case (0.5's folder key).
fn compare_key(path: &Path) -> PathBuf {
    let path = lexical(path);
    if !cfg!(windows) {
        return path;
    }
    let text = path.to_string_lossy();
    let text = match text.strip_prefix(r"\\?\UNC\") {
        Some(rest) => format!(r"\\{rest}"),
        None => text.strip_prefix(r"\\?\").unwrap_or(&text).to_owned(),
    };
    lexical(Path::new(&text.to_lowercase()))
}

/// Whether `a` is `b` or below it, by their text alone (no file access):
/// component-wise, so `/a/bc` is not in `/a/b`.
pub fn inside(a: &Path, b: &Path) -> bool {
    compare_key(a).starts_with(compare_key(b))
}

/// Whether `a` and `b` name the same path by the rules of [`inside`].
pub(crate) fn same(a: &Path, b: &Path) -> bool {
    compare_key(a) == compare_key(b)
}

/// How deep `path` is by the rules of [`inside`].
pub(crate) fn depth(path: &Path) -> usize {
    compare_key(path).components().count()
}

/// `path` resolved as far as it exists (links and `..` in that part
/// settled by the system), the rest with `.` dropped and `..` applied by
/// hand: only the folders really above it, whatever `..` it has. A path
/// not on a local disk is kept as given.
pub fn settle(path: &Path) -> PathBuf {
    if !local(path) {
        return path.to_path_buf();
    }
    let mut rest: Vec<OsString> = Vec::new();
    let mut base = path.to_path_buf();
    let mut out = loop {
        if let Ok(resolved) = fs::canonicalize(&base) {
            break resolved;
        }
        let mut parts = base.components();
        match parts.next_back() {
            Some(last @ (Component::Normal(_) | Component::CurDir | Component::ParentDir)) => {
                rest.push(last.as_os_str().to_os_string());
                base = parts.as_path().to_path_buf();
            }
            // Nothing of it exists.
            _ => break lexical(&base),
        }
    };
    for part in rest.iter().rev() {
        if part == ".." {
            out.pop();
        } else if part != "." {
            out.push(part);
        }
    }
    out
}

/// The folders from `start` up, the nearest first; with a `jail`, only
/// those in it (the walk ends at its root).
fn walk<'a>(start: &'a Path, jail: Option<&'a Path>) -> impl Iterator<Item = &'a Path> {
    start
        .ancestors()
        .filter(|d| !d.as_os_str().is_empty())
        .take_while(move |d| jail.is_none_or(|j| inside(d, j)))
}

/// `dir/name`, else the same in each folder above, the nearest first;
/// an entry counts if it is there at all (a dangling link too). `None`,
/// before any file access, for a `name` that is not [`plain_name`] and
/// for a `dir` not on a local disk. With a `jail`, `dir` must be in it
/// and the walk stops at its root.
pub fn search_up(dir: &Path, name: &str, jail: Option<&Path>) -> Option<PathBuf> {
    if !plain_name(name) || !local(dir) {
        return None;
    }
    if jail.is_some_and(|j| !inside(dir, j)) {
        return None;
    }
    walk(dir, jail)
        .map(|d| d.join(name))
        .find(|candidate| fs::symlink_metadata(candidate).is_ok())
}

/// The first line of the regular file `path` leads to, without its line
/// end, reading at most [`LINE_LIMIT`] bytes; `None` when it is not a
/// file, is not UTF-8 or has no line end within the limit. With a `jail`
/// the file must be in it, through every link: checked before it is
/// opened and again on the opened file (on Unix by its device and inode),
/// so a link swapped in between is not followed out.
fn first_line(path: &Path, jail: Option<&Path>) -> Option<String> {
    let target = match jail {
        Some(jail) => {
            let real = fs::canonicalize(path).ok()?;
            if !inside(&real, jail) {
                return None;
            }
            real
        }
        None => path.to_path_buf(),
    };
    if !fs::metadata(&target).ok()?.is_file() {
        return None;
    }
    let file = fs::File::open(&target).ok()?;
    if let Some(jail) = jail
        && !still_inside(&file, path, jail)
    {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(LINE_LIMIT).read_to_end(&mut bytes).ok()?;
    let line = match bytes.iter().position(|b| *b == b'\n') {
        Some(end) => &bytes[..end],
        // Cut at the limit: not a whole line.
        None if bytes.len() as u64 >= LINE_LIMIT => return None,
        None => &bytes[..],
    };
    let text = std::str::from_utf8(line).ok()?;
    Some(text.strip_suffix('\r').unwrap_or(text).to_owned())
}

/// Whether the opened `file` is still the plain file `path` leads to in
/// the `jail`.
fn still_inside(file: &fs::File, path: &Path, jail: &Path) -> bool {
    let Ok(real) = fs::canonicalize(path) else {
        return false;
    };
    if !inside(&real, jail) {
        return false;
    }
    let Ok(there) = fs::symlink_metadata(&real) else {
        return false;
    };
    if !there.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let Ok(opened) = file.metadata() else {
            return false;
        };
        opened.dev() == there.dev() && opened.ino() == there.ino()
    }
    #[cfg(not(unix))]
    {
        let _ = file;
        true
    }
}

/// The git dir a folder's `.git` names, as a path (not yet checked):
/// the folder itself, a link's target, or a `gitdir:` file's first line.
/// `None` when `.git` is none of those.
fn named_git_dir(folder: &Path, dot_git: &Path, jail: Option<&Path>) -> Option<PathBuf> {
    let meta = fs::symlink_metadata(dot_git).ok()?;
    if meta.file_type().is_symlink() {
        let to = fs::read_link(dot_git).ok()?;
        return Some(lexical_join(folder, &to));
    }
    if meta.is_dir() {
        return Some(dot_git.to_path_buf());
    }
    if meta.is_file() {
        let line = first_line(dot_git, jail)?;
        let named = line.strip_prefix("gitdir:")?.trim();
        return Some(lexical_join(folder, Path::new(named)));
    }
    None
}

/// Whether `git_dir` is a git dir: a local folder holding a `HEAD` file.
/// With a `jail`, a `HEAD` link that leads out of it counts (its target
/// is not looked at further, and the branch is not read).
fn is_git_dir(git_dir: &Path, jail: Option<&Path>) -> bool {
    if !local(git_dir) || !git_dir.is_dir() {
        return false;
    }
    let head = git_dir.join("HEAD");
    match jail {
        None => head.is_file(),
        Some(jail) => match fs::canonicalize(&head) {
            Ok(real) if inside(&real, jail) => real.is_file(),
            Ok(_) => true,
            Err(_) => false,
        },
    }
}

/// The branch a `HEAD` line names; `None` when detached.
fn branch_of(head: &str) -> Option<String> {
    let branch = head.trim().strip_prefix("ref: refs/heads/")?;
    (!branch.is_empty()).then(|| branch.to_owned())
}

/// The repository root `folder` with no branch: its git dir is past the
/// jail.
fn unread(folder: &Path) -> RepoFacts {
    RepoFacts {
        root: Some(folder.to_path_buf()),
        branch: None,
    }
}

/// The repository containing `dir` and its branch, from `.git` and
/// `HEAD` alone (their first line, at most 4 KiB). A folder is a
/// repository root when its `.git` is a git dir, or a `gitdir:` file (or
/// link) naming one. With a `jail` the walk stops at its root, and
/// nothing outside the jail is read: a folder whose git dir or `HEAD`
/// leads out counts as a repository root with no branch.
pub fn repo_facts(dir: &Path, jail: Option<&Path>) -> RepoFacts {
    if !local(dir) || jail.is_some_and(|j| !inside(dir, j)) {
        return RepoFacts::default();
    }
    for folder in walk(dir, jail) {
        let dot_git = folder.join(".git");
        let Some(named) = named_git_dir(folder, &dot_git, jail) else {
            continue;
        };
        let git_dir = match jail {
            None => named,
            Some(jail) => {
                // Named outside the jail: never looked at.
                if !inside(&named, jail) {
                    return unread(folder);
                }
                match fs::canonicalize(&named) {
                    // From here on the resolved path, not the named one.
                    Ok(resolved) if inside(&resolved, jail) => resolved,
                    // A link inside that leads out.
                    Ok(_) => return unread(folder),
                    // Names nothing: not a repository, as at I0.
                    Err(_) => continue,
                }
            }
        };
        if !is_git_dir(&git_dir, jail) {
            continue;
        }
        return RepoFacts {
            root: Some(folder.to_path_buf()),
            branch: first_line(&git_dir.join("HEAD"), jail)
                .as_deref()
                .and_then(branch_of),
        };
    }
    RepoFacts::default()
}

/// A workspace name for a folder: its file name with every character
/// outside `A-Z a-z 0-9 - _ . ~` turned into `-`, cut to 128 bytes;
/// `workspace` when that leaves nothing usable (`/`, `..`).
pub fn derive_name(folder: &Path) -> String {
    let base = match folder.components().next_back() {
        Some(Component::Normal(name)) => name.to_string_lossy().into_owned(),
        _ => String::new(),
    };
    let mut name: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~') {
                c
            } else {
                '-'
            }
        })
        .collect();
    name.truncate(MAX_NAME);
    if name.is_empty() || name == "." || name == ".." {
        "workspace".to_owned()
    } else {
        name
    }
}
