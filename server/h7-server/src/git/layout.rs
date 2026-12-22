//! Where a repository keeps its files, read from the disk without running
//! git: what Workspace's `Describe` needs (cheap, no process) and what the
//! watcher looks at between runs of `git status`.

use std::fs;
use std::path::{Component, Path, PathBuf, Prefix};
use std::time::SystemTime;

/// The repository a folder is in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    /// The worktree's own root: the folder holding `.git`.
    pub root: PathBuf,
    /// Its git folder: `.git`, or for a linked worktree the folder its
    /// `.git` file names (`<main>/.git/worktrees/<name>`).
    pub git_dir: PathBuf,
    /// The folder shared by every worktree (refs, packed-refs, config).
    pub common_dir: PathBuf,
    /// The main worktree's root; `root` itself unless this is a linked
    /// worktree.
    pub main_root: PathBuf,
}

/// A repository operation in progress, as `GitStatus.Operation` names it.
pub fn operation(git_dir: &Path) -> Option<&'static str> {
    if git_dir.join("rebase-merge").is_dir() || git_dir.join("rebase-apply").is_dir() {
        Some("rebase")
    } else if git_dir.join("MERGE_HEAD").is_file() {
        Some("merge")
    } else if git_dir.join("CHERRY_PICK_HEAD").is_file() {
        Some("cherry-pick")
    } else if git_dir.join("BISECT_LOG").is_file() {
        Some("bisect")
    } else {
        None
    }
}

impl Layout {
    /// The repository containing `dir` (or `dir` itself), if any. A folder
    /// on a network share is never looked at (see [`local`]).
    pub fn find(dir: &Path) -> Option<Layout> {
        if !local(dir) {
            return None;
        }
        let dir = resolve(dir);
        for folder in dir.ancestors().filter(|d| !d.as_os_str().is_empty()) {
            let dot_git = folder.join(".git");
            // A `.git` linked to a network share is not followed.
            if fs::read_link(&dot_git).is_ok_and(|to| !local(&to)) {
                continue;
            }
            let git_dir = if dot_git.is_dir() {
                dot_git
            } else if dot_git.is_file() {
                match linked(folder, &dot_git) {
                    Some(git_dir) => git_dir,
                    None => continue,
                }
            } else {
                continue;
            };
            if !git_dir.join("HEAD").is_file() {
                continue;
            }
            let common_dir = common(&git_dir);
            let main_root = match common_dir.file_name() {
                // A linked worktree's common folder is the main one's .git;
                // a submodule's (`.git/modules/x`) is its own.
                Some(name) if name == ".git" && common_dir != git_dir => {
                    common_dir.parent().map(Path::to_path_buf)
                }
                _ => None,
            };
            let root = folder.to_path_buf();
            return Some(Layout {
                main_root: main_root.unwrap_or_else(|| root.clone()),
                root,
                git_dir,
                common_dir,
            });
        }
        None
    }

    /// What changes when git changes the repository: `HEAD`, the index,
    /// the refs it points at (or the reftable stack), its `upstream` (`origin/main`, as the last
    /// status named it) and an operation starting or ending. Cheap (a few
    /// `stat`s and one small read), so it can be taken often. Edits to
    /// tracked files do not show here; the turn-end refresh and the poll
    /// cover those.
    pub fn fingerprint(&self, upstream: Option<&str>) -> Fingerprint {
        let head = fs::read(self.git_dir.join("HEAD")).unwrap_or_default();
        Fingerprint {
            stats: self.files(&head).iter().map(|f| stat(f)).collect(),
            head,
            upstream: upstream.map(str::to_string),
            remote: (self.remote_files(upstream).iter())
                .map(|f| stat(f))
                .collect(),
        }
    }

    /// The files [`Layout::fingerprint`] stats for a `HEAD` reading
    /// `head`.
    pub(super) fn files(&self, head: &[u8]) -> Vec<PathBuf> {
        let mut files: Vec<PathBuf> = vec![
            self.git_dir.join("index"),
            self.git_dir.join("logs").join("HEAD"),
            self.common_dir.join("packed-refs"),
            self.common_dir.join("FETCH_HEAD"),
            self.git_dir.join("MERGE_HEAD"),
            self.git_dir.join("CHERRY_PICK_HEAD"),
            self.git_dir.join("BISECT_LOG"),
            self.git_dir.join("rebase-merge"),
            self.git_dir.join("rebase-apply"),
            // A reftable repository writes every ref update here instead;
            // a linked worktree keeps its own stack for HEAD.
            self.common_dir.join("reftable").join("tables.list"),
            self.git_dir.join("reftable").join("tables.list"),
        ];
        let text = String::from_utf8_lossy(head);
        let branch = text.trim().strip_prefix("ref: ");
        files.extend(branch.and_then(|b| self.ref_file(b)));
        files
    }

    /// The refs [`Layout::fingerprint`] stats for `upstream`: a push or
    /// fetch writes only the remote's loose ref. A local upstream (remote
    /// `.`) is a branch.
    pub(super) fn remote_files(&self, upstream: Option<&str>) -> Vec<PathBuf> {
        let Some(name) = upstream else {
            return Vec::new();
        };
        [format!("refs/remotes/{name}"), format!("refs/heads/{name}")]
            .iter()
            .filter_map(|r| self.ref_file(r))
            .collect()
    }

    /// The loose file of ref `name` (`refs/heads/main`), read from the
    /// repository and so not trusted: only a name under `refs/` made of
    /// plain parts (no root, drive, share or `..`), so the file stays a
    /// local one inside `common_dir`.
    fn ref_file(&self, name: &str) -> Option<PathBuf> {
        let name = Path::new(name);
        let plain = (name.components()).all(|c| matches!(c, Component::Normal(_)));
        let path = self.common_dir.join(name);
        (plain && name.starts_with("refs") && local(&path) && path.starts_with(&self.common_dir))
            .then_some(path)
    }
}

/// See [`Layout::fingerprint`]. Two equal fingerprints mean git has not
/// visibly touched the repository in between.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Fingerprint {
    head: Vec<u8>,
    stats: Vec<Option<(u64, Option<SystemTime>)>>,
    /// The upstream it was taken with, and its refs' stats.
    upstream: Option<String>,
    remote: Vec<Option<(u64, Option<SystemTime>)>>,
}

impl Fingerprint {
    /// The upstream it was taken with.
    pub fn upstream(&self) -> Option<&str> {
        self.upstream.as_deref()
    }

    /// `fresh`'s upstream and its refs, the rest kept: a run that learned
    /// the upstream does not hide a change seen during it.
    pub fn take_upstream(&mut self, fresh: &Fingerprint) {
        self.upstream.clone_from(&fresh.upstream);
        self.remote.clone_from(&fresh.remote);
    }
}

fn stat(path: &Path) -> Option<(u64, Option<SystemTime>)> {
    let meta = fs::metadata(path).ok()?;
    Some((meta.len(), meta.modified().ok()))
}

/// The git folder a linked worktree's (or submodule's) `.git` file names:
/// `gitdir: <path>`, relative to the folder holding it.
fn linked(folder: &Path, dot_git: &Path) -> Option<PathBuf> {
    let text = fs::read_to_string(dot_git).ok()?;
    let named = text.lines().next()?.strip_prefix("gitdir:")?.trim();
    let named = PathBuf::from(named);
    let path = if named.is_absolute() {
        named
    } else {
        folder.join(named)
    };
    (local(&path) && path.is_dir()).then(|| plain(&path))
}

/// The folder shared by every worktree: `commondir` in `git_dir` names it.
fn common(git_dir: &Path) -> PathBuf {
    let named = fs::read_to_string(git_dir.join("commondir")).ok();
    let Some(named) = named
        .map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty())
    else {
        return git_dir.to_path_buf();
    };
    let named = PathBuf::from(named);
    let path = if named.is_absolute() {
        named
    } else {
        git_dir.join(named)
    };
    if local(&path) && path.is_dir() {
        plain(&path)
    } else {
        git_dir.to_path_buf()
    }
}

/// `path` resolved (no `.`, `..` or links) when it exists, without
/// Windows' `\\?\` prefix; else as given.
pub fn plain(path: &Path) -> PathBuf {
    match fs::canonicalize(path) {
        Ok(resolved) => unprefixed(resolved),
        Err(_) => path.to_path_buf(),
    }
}

/// `path` resolved as far as it exists (see [`plain`]), the rest of its
/// parts added by hand: `.` dropped, `..` taking one off. So a folder
/// that does not exist yet, under a `..` or a link, is named where it
/// would really be. A path that is not [`local`] is returned as given.
pub fn resolve(path: &Path) -> PathBuf {
    if !local(path) {
        return path.to_path_buf();
    }
    let mut rest = Vec::new();
    let mut base = path.to_path_buf();
    let mut out = loop {
        if let Ok(resolved) = fs::canonicalize(&base) {
            break unprefixed(resolved);
        }
        let mut parts = base.components();
        match parts.next_back() {
            Some(last @ (Component::Normal(_) | Component::CurDir | Component::ParentDir)) => {
                rest.push(last.as_os_str().to_os_string());
                base = parts.as_path().to_path_buf();
            }
            // Nothing of it exists.
            _ => break base,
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

/// A folder's key: h7-core's `folder_key` of the path [`resolve`]d, so a
/// folder that does not exist yet still compares with the others. A path
/// that is not [`local`] is keyed from its text alone, with no disk access:
/// no `\\?\` prefix, lowercase on Windows.
pub fn key(path: &Path) -> String {
    if local(path) {
        return h7_core::folder_key(&resolve(path));
    }
    let text = path.to_string_lossy();
    let text = match text.strip_prefix(r"\\?\UNC\") {
        Some(rest) => format!(r"\\{rest}"),
        None => text.strip_prefix(r"\\?\").unwrap_or(&text).to_string(),
    };
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text
    }
}

/// A canonical path without Windows' `\\?\` prefix (kept for `UNC`).
fn unprefixed(resolved: PathBuf) -> PathBuf {
    let text = resolved.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
        _ => resolved,
    }
}

/// Whether H7 may look at `path` on its own: on Windows not a network
/// share (`\\host\share`, where opening a file connects to that computer
/// with the user's credentials and can hang), a `\\?\` or `\\.\` device
/// path, or a drive-relative `C:x`. The same rule as `h7.fs.read`.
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
