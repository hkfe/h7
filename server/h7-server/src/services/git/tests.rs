#![allow(clippy::unwrap_used)]

use std::fs;
use std::sync::{Arc, Mutex};

use super::*;
use crate::git::layout::plain;
use crate::git::testing::{commit, repo, sh};
use crate::services::{BAD_ARGUMENT, Thread};

const READ: &[&str] = &["read"];
const WRITE: &[&str] = &["write"];

/// A host whose threads are in `folders` (changeable).
fn host(folders: &[&Path]) -> (GitHost, Arc<Mutex<Vec<PathBuf>>>) {
    let live = Arc::new(Mutex::new(
        folders.iter().map(|f| f.to_path_buf()).collect::<Vec<_>>(),
    ));
    let seen = Arc::clone(&live);
    let threads: Threads = Arc::new(move || {
        (seen.lock().unwrap().iter())
            .map(|folder| Thread {
                folder: folder.clone(),
                env: Vec::new(),
            })
            .collect()
    });
    let git = Git::from_env();
    assert!(git.available(), "these tests need git on PATH");
    (GitHost::new(git, threads), live)
}

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn me() -> Caller {
    Caller::new("p")
}

#[test]
fn read_and_write_scopes() {
    let temp = tempfile::tempdir().unwrap();
    let dir = repo(temp.path(), "r");
    let (host, _) = host(&[&dir]);
    let folder = text(&dir);

    let err = host.status(&me(), &[], &folder).unwrap_err();
    assert_eq!(err.code, SCOPE_DENIED);
    assert!(
        err.message.contains("add read to [services] git"),
        "{}",
        err.message
    );
    let err = host.fetch(&me(), READ, &folder, None).unwrap_err();
    assert_eq!(err.code, SCOPE_DENIED);
    let err = host
        .delete_branch(&me(), READ, &folder, "x", None)
        .unwrap_err();
    assert_eq!(err.code, SCOPE_DENIED);

    // write implies read.
    let status = host.status(&me(), WRITE, &folder).unwrap().unwrap();
    assert_eq!(status.branch.as_deref(), Some("main"));
    assert_eq!(host.worktrees(&me(), WRITE, &folder).unwrap().len(), 1);
    let value = host.watch(&me(), READ, &folder).unwrap();
    drop(value);
}

#[test]
fn only_the_repositories_and_folders_of_threads() {
    let temp = tempfile::tempdir().unwrap();
    let mine = repo(temp.path(), "mine");
    let other = repo(temp.path(), "other");
    let linked = temp.path().join("mine-wt");
    sh(
        &mine,
        &["worktree", "add", "-q", "-b", "wt", &text(&linked)],
    );
    let linked = plain(&linked);
    let loose = temp.path().join("loose");
    fs::create_dir_all(loose.join("deep")).unwrap();
    let (host, live) = host(&[&mine.join("src"), &loose]);

    // Any worktree of a thread's repository, from any folder in it.
    assert!(host.status(&me(), READ, &text(&mine)).unwrap().is_some());
    assert!(host.status(&me(), READ, &text(&linked)).unwrap().is_some());
    // A repository no thread is in.
    let err = host.status(&me(), READ, &text(&other)).unwrap_err();
    assert_eq!(err.code, SCOPE_DENIED);
    assert!(
        err.message
            .contains("no repository or folder of your threads")
    );
    // A folder in no repository: nothing to see, never refused.
    assert_eq!(
        host.status(&me(), READ, &text(&loose.join("deep")))
            .unwrap(),
        None
    );
    // The thread opened in the other repository.
    live.lock().unwrap().push(other.clone());
    assert!(host.status(&me(), READ, &text(&other)).unwrap().is_some());

    for bad in ["relative/path", ""] {
        let err = host.status(&me(), READ, bad).unwrap_err();
        assert_eq!(err.code, BAD_ARGUMENT, "{bad:?}");
    }
}

#[test]
fn add_a_worktree_on_a_new_or_existing_branch() {
    let temp = tempfile::tempdir().unwrap();
    let dir = repo(temp.path(), "r");
    let (host, _) = host(&[&dir]);
    let folder = text(&dir);

    let new = host
        .add_worktree(&me(), WRITE, &folder, "feat/x", "../r.worktrees/feat-x")
        .unwrap();
    assert_eq!(new.branch.as_deref(), Some("feat/x"));
    assert!(!new.main);
    assert_eq!(new.head, sh(&dir, &["rev-parse", "HEAD"]));
    assert!(temp.path().join("r.worktrees/feat-x/a.txt").is_file());

    sh(&dir, &["branch", "old"]);
    let at = temp.path().join("old-wt");
    let old = host
        .add_worktree(&me(), WRITE, &folder, "old", &text(&at))
        .unwrap();
    assert_eq!(old.branch.as_deref(), Some("old"));
    assert_eq!(host.worktrees(&me(), READ, &folder).unwrap().len(), 3);

    for bad in ["-b", "", "a..b", "@{-1}", "has space"] {
        let err = host
            .add_worktree(&me(), WRITE, &folder, bad, &text(&temp.path().join("z")))
            .unwrap_err();
        assert_eq!(err.code, BAD_ARGUMENT, "{bad:?}");
    }
    assert!(!temp.path().join("z").exists());
    // git's own refusal: the branch is checked out already.
    let err = host
        .add_worktree(&me(), WRITE, &folder, "main", &text(&temp.path().join("y")))
        .unwrap_err();
    assert_eq!(err.code, FAILED);
}

#[test]
fn remove_a_worktree_only_when_clean() {
    let temp = tempfile::tempdir().unwrap();
    let dir = repo(temp.path(), "r");
    let (host, _) = host(&[&dir]);
    let folder = text(&dir);
    let at = temp.path().join("wt");
    host.add_worktree(&me(), WRITE, &folder, "wt", &text(&at))
        .unwrap();

    let err = host
        .remove_worktree(&me(), WRITE, &folder, &folder)
        .unwrap_err();
    assert_eq!(err.code, BAD_ARGUMENT, "the main worktree");
    let elsewhere = text(&temp.path().join("nowhere"));
    let err = host
        .remove_worktree(&me(), WRITE, &folder, &elsewhere)
        .unwrap_err();
    assert_eq!(err.code, BAD_ARGUMENT);

    fs::write(at.join("new.txt"), "untracked\n").unwrap();
    let err = host
        .remove_worktree(&me(), WRITE, &folder, &text(&at))
        .unwrap_err();
    assert_eq!(err.code, DIRTY);
    fs::remove_file(at.join("new.txt")).unwrap();
    fs::write(at.join("a.txt"), "edited\n").unwrap();
    let err = host
        .remove_worktree(&me(), WRITE, &folder, &text(&at))
        .unwrap_err();
    assert_eq!(err.code, DIRTY);
    assert!(at.join("a.txt").is_file(), "kept");

    sh(&at, &["checkout", "-q", "--", "a.txt"]);
    assert!(
        host.remove_worktree(&me(), WRITE, &folder, &text(&at))
            .unwrap()
    );
    assert!(!at.exists());
    assert_eq!(host.worktrees(&me(), READ, &folder).unwrap().len(), 1);
}

#[test]
fn delete_a_branch_keeps_unmerged_work_unless_forced() {
    let temp = tempfile::tempdir().unwrap();
    let dir = repo(temp.path(), "r");
    let (host, _) = host(&[&dir]);
    let folder = text(&dir);

    sh(&dir, &["branch", "merged"]);
    assert!(
        host.delete_branch(&me(), WRITE, &folder, "merged", None)
            .unwrap()
    );
    assert!(
        !host
            .delete_branch(&me(), WRITE, &folder, "merged", None)
            .unwrap()
    );

    sh(&dir, &["checkout", "-q", "-b", "work"]);
    commit(&dir, "w.txt", "w\n");
    sh(&dir, &["checkout", "-q", "main"]);
    let err = host
        .delete_branch(&me(), WRITE, &folder, "work", Some(false))
        .unwrap_err();
    assert_eq!(err.code, UNMERGED);
    assert!(
        host.delete_branch(&me(), WRITE, &folder, "work", Some(true))
            .unwrap()
    );
    let err = host
        .delete_branch(&me(), WRITE, &folder, "-D", None)
        .unwrap_err();
    assert_eq!(err.code, BAD_ARGUMENT);
}

#[test]
fn fetch_updates_what_watchers_see() {
    let temp = tempfile::tempdir().unwrap();
    let origin = repo(temp.path(), "origin");
    let clone = temp.path().join("clone");
    sh(temp.path(), &["clone", "-q", &text(&origin), &text(&clone)]);
    let clone = plain(&clone);
    let (host, _) = host(&[&clone]);
    let folder = text(&clone);
    commit(&origin, "o.txt", "o\n");

    let err = host.fetch(&me(), WRITE, &folder, Some("nope")).unwrap_err();
    assert_eq!(err.code, BAD_ARGUMENT);
    let err = host
        .fetch(&me(), WRITE, &folder, Some("--all"))
        .unwrap_err();
    assert_eq!(err.code, BAD_ARGUMENT);

    assert!(host.fetch(&me(), WRITE, &folder, Some("origin")).unwrap());
    let status = host.status(&me(), READ, &folder).unwrap().unwrap();
    assert_eq!(status.behind, 1);
    commit(&origin, "p.txt", "p\n");
    assert!(host.fetch(&me(), WRITE, &folder, None).unwrap());
    let status = host.status(&me(), READ, &folder).unwrap().unwrap();
    assert_eq!(status.behind, 2);
}

#[test]
fn without_git_reads_are_empty_and_writes_unavailable() {
    let temp = tempfile::tempdir().unwrap();
    let dir = repo(temp.path(), "r");
    let threads: Threads = {
        let dir = dir.clone();
        Arc::new(move || {
            vec![Thread {
                folder: dir.clone(),
                env: Vec::new(),
            }]
        })
    };
    let host = GitHost::new(Git::new(None), threads);
    let folder = text(&dir);
    assert_eq!(host.status(&me(), READ, &folder).unwrap(), None);
    assert_eq!(*host.watch(&me(), READ, &folder).unwrap().borrow(), None);
    let err = host.worktrees(&me(), READ, &folder).unwrap_err();
    assert_eq!(err.code, UNAVAILABLE);
    let err = host.fetch(&me(), WRITE, &folder, None).unwrap_err();
    assert_eq!(err.code, UNAVAILABLE);
    assert!(host.git().health().is_some());
}

#[test]
fn inside_compares_keys_by_whole_parts() {
    let sep = std::path::MAIN_SEPARATOR;
    let k = |s: &str| s.replace('/', &sep.to_string());
    assert!(inside(&k("/a/b"), &k("/a/b")));
    assert!(inside(&k("/a/b/c"), &k("/a/b")));
    assert!(!inside(&k("/a/bc"), &k("/a/b")));
    assert!(!inside(&k("/a"), &k("/a/b")));
    assert!(inside(&k("/a"), &k("/")));
}
