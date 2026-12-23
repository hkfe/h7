//! What git prints, read into the values of `apis/git`: `git status
//! --porcelain=v2 --branch -z` and `git worktree list --porcelain -z`.

use std::path::PathBuf;

/// `apis/git` `GitStatus`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GitStatus {
    /// The repository root (a worktree's own).
    pub root: PathBuf,
    /// None when detached.
    pub branch: Option<String>,
    /// The commit, full; empty before the first commit.
    pub head: String,
    pub detached: bool,
    pub upstream: Option<String>,
    pub ahead: u64,
    pub behind: u64,
    pub staged: u64,
    pub unstaged: u64,
    pub untracked: u64,
    pub conflicted: u64,
    /// Files with any change, each counted once.
    pub changed: u64,
    pub dirty: bool,
    /// `rebase`, `merge`, `cherry-pick` or `bisect`.
    pub operation: Option<&'static str>,
    /// The main repository's root, for a linked worktree.
    pub main_root: Option<PathBuf>,
    /// origin's URL, without any user or password.
    pub remote: Option<String>,
}

/// The output of `git status --porcelain=v2 --branch -z`. `root`,
/// `operation`, `main_root` and `remote` are left for the caller.
pub fn parse_status(out: &str) -> GitStatus {
    let mut status = GitStatus::default();
    let mut records = out.split('\0');
    while let Some(record) = records.next() {
        if let Some(header) = record.strip_prefix("# ") {
            branch_header(&mut status, header);
            continue;
        }
        let mut kind = record.splitn(3, ' ');
        match (kind.next(), kind.next()) {
            (Some("1"), Some(xy)) => {
                changed(&mut status, xy);
                status.changed += 1;
            }
            (Some("2"), Some(xy)) => {
                changed(&mut status, xy);
                status.changed += 1;
                // A rename or copy: its source path is the next record.
                records.next();
            }
            (Some("u"), Some(_)) => {
                status.conflicted += 1;
                status.changed += 1;
            }
            (Some("?"), Some(_)) => {
                status.untracked += 1;
                status.changed += 1;
            }
            _ => {}
        }
    }
    status.dirty = status.changed > 0;
    status
}

fn branch_header(status: &mut GitStatus, header: &str) {
    let Some((key, value)) = header.split_once(' ') else {
        return;
    };
    match key {
        "branch.oid" if value != "(initial)" => status.head = value.to_string(),
        "branch.head" if value == "(detached)" => status.detached = true,
        "branch.head" => status.branch = Some(value.to_string()),
        "branch.upstream" => status.upstream = Some(value.to_string()),
        "branch.ab" => {
            for part in value.split(' ') {
                if let Some(n) = part.strip_prefix('+') {
                    status.ahead = n.parse().unwrap_or(0);
                } else if let Some(n) = part.strip_prefix('-') {
                    status.behind = n.parse().unwrap_or(0);
                }
            }
        }
        _ => {}
    }
}

/// An ordinary or renamed entry's `XY`: X is the index, Y the worktree.
fn changed(status: &mut GitStatus, xy: &str) {
    let mut xy = xy.chars();
    if xy.next().is_some_and(|x| x != '.') {
        status.staged += 1;
    }
    if xy.next().is_some_and(|y| y != '.') {
        status.unstaged += 1;
    }
}

/// `apis/git` `Worktree`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Worktree {
    pub path: PathBuf,
    /// The short name (`main`), None when detached.
    pub branch: Option<String>,
    pub head: String,
    pub main: bool,
    pub locked: bool,
    pub prunable: bool,
    /// Its status, as [`GitStatus`] has it, once read
    /// ([`super::Git::fill_status`]); None when prunable or unread.
    pub changed: Option<u64>,
    pub dirty: Option<bool>,
    pub upstream: Option<String>,
    pub ahead: Option<u64>,
    pub behind: Option<u64>,
}

/// The output of `git worktree list --porcelain -z`: the main worktree
/// first. A bare main repository is left out (it has no files to show),
/// and then no worktree is the main one.
pub fn parse_worktrees(out: &str) -> Vec<Worktree> {
    let mut list = Vec::new();
    let mut lines = out.split('\0').peekable();
    let mut first = true;
    while lines.peek().is_some() {
        let mut tree = Worktree::default();
        let mut bare = false;
        let mut any = false;
        // One record: its lines up to an empty one.
        for line in lines.by_ref().take_while(|l| !l.is_empty()) {
            any = true;
            let (key, value) = line.split_once(' ').unwrap_or((line, ""));
            match key {
                "worktree" => tree.path = native(value),
                "HEAD" => tree.head = value.to_string(),
                "branch" => {
                    let short = value.strip_prefix("refs/heads/").unwrap_or(value);
                    tree.branch = Some(short.to_string());
                }
                "bare" => bare = true,
                "locked" => tree.locked = true,
                "prunable" => tree.prunable = true,
                _ => {}
            }
        }
        if !any {
            continue;
        }
        if !bare {
            tree.main = first;
            list.push(tree);
        }
        first = false;
    }
    list
}

/// A path as git prints it (forward slashes, also on Windows), in the
/// platform's own form.
pub fn native(path: &str) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(path.replace('/', "\\"))
    } else {
        PathBuf::from(path)
    }
}

/// A remote's URL without its user and password: `https://u:p@host/x`
/// becomes `https://host/x`, `git@host:x` becomes `host:x`. A token in a
/// URL must never reach a plugin.
pub fn scrub_remote(url: &str) -> String {
    let url = url.trim();
    if let Some((scheme, rest)) = url.split_once("://") {
        let (authority, path) = match rest.find('/') {
            Some(i) => rest.split_at(i),
            None => (rest, ""),
        };
        let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
        return format!("{scheme}://{host}{path}");
    }
    // scp-like `user@host:path`, but not a Windows path (`C:\x`).
    match (url.find('@'), url.find(':')) {
        (Some(at), Some(colon)) if at < colon => url[at + 1..].to_string(),
        _ => url.to_string(),
    }
}
