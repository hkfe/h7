//! git's machine-readable output.

use h7_services_api::pb::git as g;

/// `git status --porcelain=v2 --branch`. One record per line: the
/// newline form keeps a rename on one line (`orig` after a tab), so no
/// record spans two. `# branch.oid (initial)` (no commit yet) and ignored
/// files (`!`) count as nothing.
pub fn parse_status(text: &str) -> g::GitStatus {
    let mut s = g::GitStatus::default();
    for line in text.lines() {
        if let Some(head) = line.strip_prefix("# branch.head ") {
            if head == "(detached)" {
                s.detached = true;
            } else {
                s.branch = Some(head.to_owned());
            }
        } else if let Some(ab) = line.strip_prefix("# branch.ab ") {
            let mut parts = ab.split_whitespace();
            s.ahead = parts
                .next()
                .and_then(|a| a.trim_start_matches('+').parse().ok())
                .unwrap_or(0);
            s.behind = parts
                .next()
                .and_then(|b| b.trim_start_matches('-').parse().ok())
                .unwrap_or(0);
        } else if line.starts_with("1 ") || line.starts_with("2 ") {
            let xy = line.as_bytes().get(2..4).unwrap_or(b"..");
            if xy.first().is_some_and(|&x| x != b'.') {
                s.staged += 1;
            }
            if xy.get(1).is_some_and(|&y| y != b'.') {
                s.unstaged += 1;
            }
        } else if line.starts_with("u ") {
            s.conflicted += 1;
        } else if line.starts_with("? ") {
            s.untracked += 1;
        }
    }
    s
}

/// `git worktree list --porcelain`: records start at `worktree <path>`.
/// A bare repository is kept (the schema has `bare`); `locked` may carry
/// a reason.
pub fn parse_worktrees(text: &str) -> Vec<g::Worktree> {
    let mut out = Vec::new();
    let mut cur: Option<g::Worktree> = None;
    for line in text.lines() {
        if let Some(path) = line.strip_prefix("worktree ") {
            out.extend(cur.take());
            cur = Some(g::Worktree {
                path: path.to_owned(),
                ..Default::default()
            });
        } else if let Some(w) = cur.as_mut() {
            if let Some(head) = line.strip_prefix("HEAD ") {
                w.head = Some(head.to_owned());
            } else if let Some(branch) = line.strip_prefix("branch ") {
                w.branch = Some(
                    branch
                        .strip_prefix("refs/heads/")
                        .unwrap_or(branch)
                        .to_owned(),
                );
            } else if line == "bare" {
                w.bare = true;
            } else if line == "locked" || line.starts_with("locked ") {
                w.locked = true;
            }
        }
    }
    out.extend(cur);
    out
}
