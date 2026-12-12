//! A session's project: the nearest ancestor of its cwd holding `.git` (a
//! directory, or the file of a worktree or submodule), else the cwd itself.
//! Project-scoped memory and the `{project}` path grant are keyed by it.

use std::path::{Path, PathBuf};

pub fn project_root(cwd: &Path) -> PathBuf {
    let Ok(cwd) = std::fs::canonicalize(cwd) else {
        return cwd.to_path_buf();
    };
    cwd.ancestors()
        .find(|dir| dir.join(".git").exists())
        .map_or_else(|| cwd.clone(), Path::to_path_buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_root_is_the_nearest_git_ancestor() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        let deep = repo.join("src").join("deep");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::create_dir(repo.join(".git")).unwrap();
        assert_eq!(project_root(&deep), std::fs::canonicalize(&repo).unwrap());
        assert_eq!(project_root(&repo), std::fs::canonicalize(&repo).unwrap());
    }

    #[test]
    fn a_git_file_counts_too() {
        // Worktrees and submodules have a `.git` file.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".git"), "gitdir: elsewhere").unwrap();
        let sub = dir.path().join("a");
        std::fs::create_dir(&sub).unwrap();
        assert_eq!(
            project_root(&sub),
            std::fs::canonicalize(dir.path()).unwrap()
        );
    }

    #[test]
    fn without_git_the_root_is_the_cwd() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("plain");
        std::fs::create_dir(&cwd).unwrap();
        // The temp dir itself is not inside a repository on CI runners; if it
        // were, the nearest repository would win, which is also right.
        let root = project_root(&cwd);
        let canonical = std::fs::canonicalize(&cwd).unwrap();
        assert!(root == canonical || canonical.starts_with(&root));
    }

    #[test]
    fn a_missing_cwd_is_its_own_root() {
        let missing = PathBuf::from("/no/such/dir/h7-test");
        assert_eq!(project_root(&missing), missing);
    }
}
