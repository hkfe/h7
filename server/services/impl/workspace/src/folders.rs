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
use std::path::{Component, Path, PathBuf, Prefix};

/// The longest name [`derive_name`] gives (a workspace segment's limit).
const MAX_NAME: usize = h7_kernel::MAX_SEGMENT;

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

/// The git dir a folder's `.git` names, as a path (not yet checked):
/// the folder itself, a link's target, or a `gitdir:` file's first line.
/// `None` when `.git` is none of those.
fn named_git_dir(folder: &Path, dot_git: &Path) -> Option<PathBuf> {
    let meta = fs::symlink_metadata(dot_git).ok()?;
    if meta.file_type().is_symlink() {
        let to = fs::read_link(dot_git).ok()?;
        return Some(lexical_join(folder, &to));
    }
    if meta.is_dir() {
        return Some(dot_git.to_path_buf());
    }
    if meta.is_file() {
        let text = fs::read_to_string(dot_git).ok()?;
        let named = text.lines().next()?.strip_prefix("gitdir:")?.trim();
        return Some(lexical_join(folder, Path::new(named)));
    }
    None
}

/// Whether `git_dir` is a git dir: a local folder holding a `HEAD` file.
fn is_git_dir(git_dir: &Path) -> bool {
    local(git_dir) && git_dir.is_dir() && git_dir.join("HEAD").is_file()
}

/// The branch a git dir's `HEAD` names; `None` when detached.
fn branch_of(git_dir: &Path) -> Option<String> {
    let head = fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let branch = head.trim().strip_prefix("ref: refs/heads/")?;
    (!branch.is_empty()).then(|| branch.to_owned())
}

/// The repository containing `dir` and its branch, from `.git` and
/// `HEAD` alone. A folder is a repository root when its `.git` is a git
/// dir, or a `gitdir:` file (or link) naming one. With a `jail` the walk
/// stops at its root, and a git dir outside the jail is never read: that
/// folder counts as a repository root with no branch.
pub fn repo_facts(dir: &Path, jail: Option<&Path>) -> RepoFacts {
    if !local(dir) || jail.is_some_and(|j| !inside(dir, j)) {
        return RepoFacts::default();
    }
    for folder in walk(dir, jail) {
        let dot_git = folder.join(".git");
        let Some(named) = named_git_dir(folder, &dot_git) else {
            continue;
        };
        if let Some(jail) = jail {
            // Named outside the jail: never looked at.
            if !inside(&named, jail) {
                return RepoFacts {
                    root: Some(folder.to_path_buf()),
                    branch: None,
                };
            }
            match fs::canonicalize(&named) {
                Ok(resolved) if inside(&resolved, jail) => {}
                // A link inside that leads out.
                Ok(_) => {
                    return RepoFacts {
                        root: Some(folder.to_path_buf()),
                        branch: None,
                    };
                }
                // Names nothing: not a repository, as at I0.
                Err(_) => continue,
            }
        }
        if !is_git_dir(&named) {
            continue;
        }
        return RepoFacts {
            root: Some(folder.to_path_buf()),
            branch: branch_of(&named),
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
