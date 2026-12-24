#![allow(clippy::unwrap_used)]

use std::fs;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use super::*;
use crate::git::layout::plain;
use crate::git::testing::{commit, fsmonitor_marker, repo, sh};
use crate::services::{BAD_ARGUMENT, SCOPE_DENIED, Thread};

const READ: &[&str] = &["read"];
const WRITE: &[&str] = &["write"];

/// A host whose threads are in `folders` (changeable), with no folder in
/// `trusted.json`: only the threads' repositories are trusted.
fn host(folders: &[&Path]) -> (GitHost, Arc<Mutex<Vec<PathBuf>>>) {
    host_trusting(folders, Arc::new(|_: &Path| false))
}

/// A host whose threads are in `folders`, trusting what `trust` takes.
fn host_trusting(folders: &[&Path], trust: Trust) -> (GitHost, Arc<Mutex<Vec<PathBuf>>>) {
    let live = Arc::new(Mutex::new(
        folders.iter().map(|f| f.to_path_buf()).collect::<Vec<_>>(),
    ));
    let seen = Arc::clone(&live);
    let threads: Threads = Arc::new(move || {
        (seen.lock().unwrap().iter())
            .map(|folder| Thread {
                folder: folder.clone(),
                env: Vec::new(),
                ..Thread::default()
            })
            .collect()
    });
    let git = Git::from_env();
    assert!(git.available(), "these tests need git on PATH");
    (GitHost::new(git, threads, trust), live)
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
    // A repository no thread is in: nil to read and watch, refused to
    // list.
    assert_eq!(host.status(&me(), READ, &text(&other)).unwrap(), None);
    assert_eq!(
        *host.watch(&me(), READ, &text(&other)).unwrap().borrow(),
        None
    );
    let err = host.worktrees(&me(), READ, &text(&other)).unwrap_err();
    assert_eq!(err.code, DENIED);
    assert!(
        err.message
            .contains("no repository or folder of your threads")
    );
    // A folder in no repository, in a thread's folder: nothing to see.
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
    let at = temp.path().join("r.worktrees").join("old");
    let old = host
        .add_worktree(&me(), WRITE, &folder, "old", &text(&at))
        .unwrap();
    assert_eq!(old.branch.as_deref(), Some("old"));
    assert_eq!(host.worktrees(&me(), READ, &folder).unwrap().len(), 3);

    for bad in ["-b", "", "a..b", "@{-1}", "has space"] {
        let err = host
            .add_worktree(&me(), WRITE, &folder, bad, "../r.worktrees/z")
            .unwrap_err();
        assert_eq!(err.code, DENIED, "{bad:?}");
    }
    assert!(!temp.path().join("r.worktrees/z").exists());
    // git's own refusal: the branch is checked out already.
    let err = host
        .add_worktree(&me(), WRITE, &folder, "main", "../r.worktrees/y")
        .unwrap_err();
    assert_eq!(err.code, FAILED);
}

#[test]
fn a_new_worktree_of_a_repository_the_user_trusts_is_trusted() {
    let temp = tempfile::tempdir().unwrap();
    let dir = repo(temp.path(), "r");
    let main = layout::key(&dir);
    let user: Trust = Arc::new(move |p: &Path| layout::key(p) == main);
    let kept = Arc::new(Mutex::new(Vec::<String>::new()));
    let keep: KeepTrust = {
        let kept = Arc::clone(&kept);
        Arc::new(move |p: &Path| {
            kept.lock().unwrap().push(layout::key(p));
            Ok(())
        })
    };
    let (host, _) = host_trusting(&[&dir], user);
    let host = host.keeping_trust(keep);
    let new = host
        .add_worktree(&me(), WRITE, &text(&dir), "feat/x", "../r.worktrees/feat-x")
        .unwrap();
    assert_eq!(*kept.lock().unwrap(), [layout::key(&new.path)]);
    // A worktree made from inside that one: its main worktree is trusted.
    let inner = text(&new.path);
    let next = host
        .add_worktree(&me(), WRITE, &inner, "feat/y", "../feat-y")
        .unwrap();
    assert_eq!(kept.lock().unwrap().last(), Some(&layout::key(&next.path)));
}

#[test]
fn trust_from_a_thread_alone_does_not_carry_to_a_new_worktree() {
    let temp = tempfile::tempdir().unwrap();
    let dir = repo(temp.path(), "r");
    let kept = Arc::new(Mutex::new(Vec::<PathBuf>::new()));
    let keep: KeepTrust = {
        let kept = Arc::clone(&kept);
        Arc::new(move |p: &Path| {
            kept.lock().unwrap().push(p.to_path_buf());
            Ok(())
        })
    };
    // The thread's folder lets git run here, but the user trusted nothing.
    let (host, _) = host(&[&dir]);
    let host = host.keeping_trust(keep);
    host.add_worktree(&me(), WRITE, &text(&dir), "feat/x", "../r.worktrees/feat-x")
        .unwrap();
    assert!(kept.lock().unwrap().is_empty());
}

#[test]
fn a_worktree_goes_only_in_the_repository_or_beside_it() {
    let temp = tempfile::tempdir().unwrap();
    let dir = repo(temp.path(), "r");
    let (h, _) = host(&[&dir]);
    let folder = text(&dir);

    let inside = h
        .add_worktree(&me(), WRITE, &folder, "in", ".worktrees/in")
        .unwrap();
    assert_eq!(inside.branch.as_deref(), Some("in"));
    let away = text(&temp.path().join("away"));
    let up = format!("..{0}..{0}away", std::path::MAIN_SEPARATOR);
    let sneaky = "../r.worktrees/../away";
    for bad in [away.as_str(), up.as_str(), sneaky] {
        let err = h
            .add_worktree(&me(), WRITE, &folder, "out", bad)
            .unwrap_err();
        assert_eq!(err.code, DENIED, "{bad:?}");
    }
    assert!(!temp.path().join("away").exists());
    // A thread's folder elsewhere is fine.
    let (host, _) = host(&[&dir, &temp.path().join("t")]);
    let t = text(&temp.path().join("t").join("wt"));
    host.add_worktree(&me(), WRITE, &folder, "t", &t).unwrap();
}

#[test]
fn a_worktree_never_goes_in_a_git_folder() {
    let temp = tempfile::tempdir().unwrap();
    let dir = repo(temp.path(), "r");
    // A thread folder that is another repository's root: its .git is
    // inside the thread's folder.
    let other = repo(temp.path(), "o");
    let (h, _) = host(&[&dir, &other]);
    let folder = text(&dir);
    let nested = text(&other.join(".git").join("hooks"));
    let mut bad = vec![".git/hooks".to_string(), ".git/x".to_string(), nested];
    if cfg!(any(windows, target_os = "macos")) {
        bad.push(text(&other.join(".GIT").join("y")));
    }
    for (i, bad) in bad.iter().enumerate() {
        let err = h
            .add_worktree(&me(), WRITE, &folder, &format!("g{i}"), bad)
            .unwrap_err();
        assert_eq!(err.code, DENIED, "{bad:?}");
    }
    assert!(!dir.join(".git").join("hooks").join("a.txt").exists());
    assert!(!dir.join(".git").join("x").exists());
    assert!(!other.join(".git").join("hooks").join("a.txt").exists());
    assert!(!other.join(".git").join("y").exists());
}

#[test]
fn a_worktree_never_goes_in_the_hooks_folder() {
    let temp = tempfile::tempdir().unwrap();
    let dir = repo(temp.path(), "r");
    let hooks = dir.join(".githooks");
    sh(&dir, &["config", "core.hooksPath", &text(&hooks)]);
    let (h, _) = host(&[&dir]);
    let folder = text(&dir);
    for (i, bad) in [".githooks", ".githooks/x"].iter().enumerate() {
        let err = h
            .add_worktree(&me(), WRITE, &folder, &format!("h{i}"), bad)
            .unwrap_err();
        assert_eq!(err.code, DENIED, "{bad:?}");
    }
    assert!(!hooks.exists());
    h.add_worktree(&me(), WRITE, &folder, "ok", ".worktrees/ok")
        .unwrap();
}

#[test]
fn a_worktree_never_goes_in_a_bare_repository() {
    let temp = tempfile::tempdir().unwrap();
    let dir = repo(temp.path(), "r");
    let t = temp.path().join("t");
    fs::create_dir_all(&t).unwrap();
    // No template: the bare repository has no hooks folder yet, and a
    // push to it would run the branch's pre-receive.
    sh(&t, &["init", "-q", "--bare", "--template=", "remote.git"]);
    let (h, _) = host(&[&dir, &t]);
    let hooks = t.join("remote.git").join("hooks");
    let err = h
        .add_worktree(&me(), WRITE, &text(&dir), "evil", &text(&hooks))
        .unwrap_err();
    assert_eq!(err.code, DENIED);
    assert!(!hooks.exists());
}

#[test]
fn a_worktree_never_goes_in_another_repository() {
    let temp = tempfile::tempdir().unwrap();
    let dir = repo(temp.path(), "r");
    // Another thread's repository, whose hooks folder is in its worktree.
    let other = repo(temp.path(), "t2");
    sh(&other, &["config", "core.hooksPath", ".githooks"]);
    let (h, _) = host(&[&dir, &other]);
    let hooks = other.join(".githooks");
    let err = h
        .add_worktree(&me(), WRITE, &text(&dir), "evil", &text(&hooks))
        .unwrap_err();
    assert_eq!(err.code, DENIED);
    assert!(!hooks.exists());
}

/// A link to the folder `to` at `at`; false where links are not allowed
/// (Windows without developer mode).
fn link(to: &Path, at: &Path) -> bool {
    #[cfg(windows)]
    let made = std::os::windows::fs::symlink_dir(to, at);
    #[cfg(not(windows))]
    let made = std::os::unix::fs::symlink(to, at);
    made.is_ok()
}

#[test]
fn a_missing_folder_does_not_lead_out_of_the_threads() {
    let temp = tempfile::tempdir().unwrap();
    let mine = repo(temp.path(), "mine");
    let other = repo(temp.path(), "other");
    let (host, _) = host(&[&mine]);

    // `..` and a missing leaf: the other repository.
    let up = text(&mine.join("..").join("other").join("missing"));
    assert_eq!(host.status(&me(), WRITE, &up).unwrap(), None);
    for method in ["worktrees", "fetch", "delete"] {
        let err = match method {
            "worktrees" => host.worktrees(&me(), WRITE, &up).map(|_| ()),
            "fetch" => host.fetch(&me(), WRITE, &up, None).map(|_| ()),
            _ => (host.delete_branch(&me(), WRITE, &up, "main", Some(true))).map(|_| ()),
        };
        assert_eq!(err.unwrap_err().code, DENIED, "{method}");
    }
    // A link in the thread's folder and a missing leaf.
    if link(&other, &mine.join("link")) {
        let through = text(&mine.join("link").join("missing"));
        assert_eq!(host.status(&me(), READ, &through).unwrap(), None);
        let err = host
            .add_worktree(&me(), WRITE, &through, "x", "../x")
            .unwrap_err();
        assert_eq!(err.code, DENIED);
    } else {
        eprintln!("skipped the link case: links are not allowed here");
    }
    // Its own folders, written with `..`, still pass.
    let own = text(&mine.join("src").join("..").join("missing"));
    assert!(host.status(&me(), READ, &own).unwrap().is_some());
}

#[test]
fn remove_a_worktree_only_when_clean() {
    let temp = tempfile::tempdir().unwrap();
    let dir = repo(temp.path(), "r");
    let (host, _) = host(&[&dir]);
    let folder = text(&dir);
    let at = temp.path().join("r.worktrees").join("wt");
    host.add_worktree(&me(), WRITE, &folder, "wt", &text(&at))
        .unwrap();

    let err = host
        .remove_worktree(&me(), WRITE, &folder, &folder)
        .unwrap_err();
    assert_eq!(err.code, DENIED, "the main worktree");
    let elsewhere = text(&temp.path().join("nowhere"));
    let err = host
        .remove_worktree(&me(), WRITE, &folder, &elsewhere)
        .unwrap_err();
    assert_eq!(err.code, DENIED);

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

#[cfg(windows)]
#[test]
fn remove_worktree_refuses_a_network_share() {
    let temp = tempfile::tempdir().unwrap();
    let dir = repo(temp.path(), "r");
    let (host, _) = host(&[&dir]);
    let share = r"\\nohost.invalid\share\wt";
    let err = host
        .remove_worktree(&me(), WRITE, &text(&dir), share)
        .unwrap_err();
    assert_eq!(err.code, BAD_ARGUMENT);
    assert!(
        err.message.contains("not a local folder"),
        "{}",
        err.message
    );
}

#[test]
fn remove_a_gone_worktree_and_only_that_one() {
    let temp = tempfile::tempdir().unwrap();
    let dir = repo(temp.path(), "r");
    let (host, _) = host(&[&dir]);
    let folder = text(&dir);
    let wt = |name: &str| temp.path().join("r.worktrees").join(name);
    for name in ["a", "b", "locked"] {
        host.add_worktree(&me(), WRITE, &folder, name, &text(&wt(name)))
            .unwrap();
    }
    sh(&dir, &["worktree", "lock", &text(&wt("locked"))]);
    for name in ["a", "b", "locked"] {
        fs::remove_dir_all(wt(name)).unwrap();
    }

    assert!(
        host.remove_worktree(&me(), WRITE, &folder, &text(&wt("a")))
            .unwrap()
    );
    let mut left: Vec<String> = (host.worktrees(&me(), READ, &folder).unwrap().iter())
        .filter_map(|w| w.branch.clone())
        .collect();
    left.sort();
    assert_eq!(left, ["b", "locked", "main"], "b keeps its record");
    let err = host
        .remove_worktree(&me(), WRITE, &folder, &text(&wt("locked")))
        .unwrap_err();
    assert_eq!(err.code, FAILED);
    assert_eq!(host.worktrees(&me(), READ, &folder).unwrap().len(), 3);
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
    assert_eq!(err.code, DENIED);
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
    assert_eq!(err.code, DENIED);
    let err = host
        .fetch(&me(), WRITE, &folder, Some("--all"))
        .unwrap_err();
    assert_eq!(err.code, DENIED);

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
                ..Thread::default()
            }]
        })
    };
    let host = GitHost::new(Git::new(None), threads, Arc::new(|_: &Path| true));
    let folder = text(&dir);
    assert_eq!(host.status(&me(), READ, &folder).unwrap(), None);
    assert_eq!(*host.watch(&me(), READ, &folder).unwrap().borrow(), None);
    let err = host.worktrees(&me(), READ, &folder).unwrap_err();
    assert_eq!(err.code, UNAVAILABLE);
    let err = host.fetch(&me(), WRITE, &folder, None).unwrap_err();
    assert_eq!(err.code, UNAVAILABLE);
    assert!(host.git().health().is_some());
}

/// Waits up to 10 s for `value` to pass `ok`.
fn wait_for(
    value: &watch::Receiver<Option<GitStatus>>,
    what: &str,
    ok: impl Fn(&GitStatus) -> bool,
) {
    let until = Instant::now() + Duration::from_secs(10);
    while !value.borrow().as_ref().is_some_and(&ok) {
        assert!(Instant::now() < until, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn an_untrusted_repository_runs_no_git() {
    let temp = tempfile::tempdir().unwrap();
    // A repository only inside a thread's folder: not trusted for that.
    let thread = plain(temp.path()).join("t");
    let dir = repo(&thread, "r");
    let marker = fsmonitor_marker(&dir);
    let trusted = Arc::new(AtomicBool::new(false));
    let seen = Arc::clone(&trusted);
    let trust: Trust = Arc::new(move |_: &Path| seen.load(Ordering::SeqCst));
    let (host, _) = host_trusting(&[&thread], trust);
    let folder = text(&dir);

    // Nil to read and to watch, even after a turn end.
    assert_eq!(host.status(&me(), WRITE, &folder).unwrap(), None);
    let value = host.watch(&me(), READ, &folder).unwrap();
    host.git().turn_ended(&dir);
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(*value.borrow(), None);
    // The rest is refused.
    let refused = [
        host.worktrees(&me(), WRITE, &folder).map(|_| ()),
        (host.add_worktree(&me(), WRITE, &folder, "x", "../x")).map(|_| ()),
        (host.remove_worktree(&me(), WRITE, &folder, "../x")).map(|_| ()),
        (host.delete_branch(&me(), WRITE, &folder, "x", None)).map(|_| ()),
        host.fetch(&me(), WRITE, &folder, None).map(|_| ()),
    ];
    for err in refused {
        let err = err.unwrap_err();
        assert_eq!(err.code, DENIED);
        assert!(
            err.message.contains("not a trusted folder"),
            "{}",
            err.message
        );
    }
    assert!(!marker.exists(), "git ran in an untrusted repository");

    // Trusted: read, with core.fsmonitor still off.
    trusted.store(true, Ordering::SeqCst);
    assert!(host.status(&me(), READ, &folder).unwrap().is_some());
    host.git().turn_ended(&dir);
    wait_for(&value, "the trusted repository", |_| true);
    assert_eq!(host.worktrees(&me(), READ, &folder).unwrap().len(), 1);
    assert!(!marker.exists(), "git ran core.fsmonitor");
}

#[test]
fn trust_follows_the_threads_and_trusted_json() {
    let temp = tempfile::tempdir().unwrap();
    let root = plain(temp.path());
    fs::create_dir_all(root.join("h7")).unwrap();
    // The real rule: an exact folder in trusted.json under H7's folder.
    let core = Arc::new(
        h7_core::Core::new(
            root.join("h7"),
            root.join("claude"),
            Arc::new(crate::backends::Drivers),
        )
        .unwrap(),
    );
    let rule = Arc::clone(&core);
    let trust: Trust = Arc::new(move |dir: &Path| rule.folder_trusted(dir));
    let mine = repo(&root, "mine");
    let linked = root.join("mine-wt");
    sh(
        &mine,
        &["worktree", "add", "-q", "-b", "wt", &text(&linked)],
    );
    let linked = plain(&linked);
    let nested = repo(&mine.join("src").join("vendor"), "n");
    let (host, _) = host_trusting(&[&mine.join("src")], trust);

    // A thread's folder in a subfolder: its repository, from the root, a
    // subfolder or a linked worktree.
    assert!(host.status(&me(), READ, &text(&mine)).unwrap().is_some());
    let sub = text(&mine.join("src"));
    assert!(host.status(&me(), READ, &sub).unwrap().is_some());
    assert_eq!(host.worktrees(&me(), READ, &sub).unwrap().len(), 2);
    assert!(host.status(&me(), READ, &text(&linked)).unwrap().is_some());

    // A repository only inside a thread's folder: not until trusted.
    assert_eq!(host.status(&me(), READ, &text(&nested)).unwrap(), None);
    let err = host.worktrees(&me(), READ, &text(&nested)).unwrap_err();
    assert_eq!(err.code, DENIED);
    core.trust_folder(&nested).unwrap();
    assert!(host.status(&me(), READ, &text(&nested)).unwrap().is_some());
}

#[test]
fn a_folder_in_no_repository_must_be_in_a_threads() {
    let temp = tempfile::tempdir().unwrap();
    let mine = plain(temp.path()).join("mine");
    let elsewhere = plain(temp.path()).join("elsewhere");
    fs::create_dir_all(&mine).unwrap();
    fs::create_dir_all(&elsewhere).unwrap();
    let (host, _) = host(&[&mine]);

    // Elsewhere: a repository made there later would be no thread's, so
    // nil for good.
    let away = host.watch(&me(), READ, &text(&elsewhere)).unwrap();
    assert_eq!(*away.borrow(), None);
    assert!(away.has_changed().is_err(), "a value that never changes");
    assert_eq!(host.status(&me(), READ, &text(&elsewhere)).unwrap(), None);
    // A missing scope is still refused.
    let err = host.watch(&me(), &[], &text(&elsewhere)).unwrap_err();
    assert_eq!(err.code, SCOPE_DENIED);

    // In a thread's folder: watched until a repository is made there.
    let value = host.watch(&me(), READ, &text(&mine)).unwrap();
    sh(&mine, &["init", "-q", "-b", "main"]);
    host.git().turn_ended(&mine);
    wait_for(&value, "the new repository", |s| s.root == mine);
}

#[test]
fn add_a_worktree_from_a_revision() {
    let temp = tempfile::tempdir().unwrap();
    let origin = repo(temp.path(), "origin");
    let clone = temp.path().join("clone");
    sh(temp.path(), &["clone", "-q", &text(&origin), &text(&clone)]);
    let clone = plain(&clone);
    // Local main has a commit origin/main does not.
    commit(&clone, "local.txt", "unpushed\n");
    let (host, _) = host(&[&clone]);
    let folder = text(&clone);
    let places = Places::default();
    let add = |branch: &str, path: &str, from: Option<&str>| {
        host.add_worktree_from(&me(), WRITE, &folder, branch, path, from, &places)
    };

    let tree = add("agent", "../clone.worktrees/agent", Some("origin/main")).unwrap();
    assert_eq!(tree.branch.as_deref(), Some("agent"));
    assert_eq!(tree.head, sh(&origin, &["rev-parse", "HEAD"]));
    assert!(!temp.path().join("clone.worktrees/agent/local.txt").exists());
    // No from: HEAD, with the local commit.
    let head = add("here", "../clone.worktrees/here", None).unwrap();
    assert_eq!(head.head, sh(&clone, &["rev-parse", "HEAD"]));

    // from with a branch that exists.
    let err = add("agent", "../clone.worktrees/again", Some("origin/main")).unwrap_err();
    assert_eq!(err.code, BRANCH_EXISTS);
    assert!(!temp.path().join("clone.worktrees/again").exists());
    // Not a revision, or one that could pass for an option.
    for bad in ["nope", "-h", "--orphan", "", "origin/main:a.txt"] {
        let err = add("z", "../clone.worktrees/z", Some(bad)).unwrap_err();
        assert_eq!(err.code, DENIED, "{bad:?}");
    }
    assert!(!temp.path().join("clone.worktrees/z").exists());
}

#[test]
fn worktrees_carry_their_status() {
    let temp = tempfile::tempdir().unwrap();
    let origin = repo(temp.path(), "origin");
    let clone = temp.path().join("clone");
    sh(temp.path(), &["clone", "-q", &text(&origin), &text(&clone)]);
    let clone = plain(&clone);
    let (host, _) = host(&[&clone]);
    let folder = text(&clone);
    // A sibling no thread is in, tracking origin/main, one commit ahead
    // and with two changed files.
    let at = temp.path().join("clone.worktrees").join("side");
    host.add_worktree(&me(), WRITE, &folder, "side", &text(&at))
        .unwrap();
    sh(&at, &["branch", "-q", "--set-upstream-to", "origin/main"]);
    commit(&at, "s.txt", "s\n");
    fs::write(at.join("a.txt"), "edited\n").unwrap();
    fs::write(at.join("new.txt"), "new\n").unwrap();

    let list = host.worktrees(&me(), READ, &folder).unwrap();
    let main = list.iter().find(|w| w.main).unwrap();
    assert_eq!(main.dirty, Some(false));
    assert_eq!(main.changed, Some(0));
    assert_eq!(main.upstream.as_deref(), Some("origin/main"));
    let side = list.iter().find(|w| !w.main).unwrap();
    assert_eq!(side.changed, Some(2));
    assert_eq!(side.dirty, Some(true));
    assert_eq!(side.upstream.as_deref(), Some("origin/main"));
    assert_eq!((side.ahead, side.behind), (Some(1), Some(0)));

    // A new worktree has its status too; a gone one has none.
    let new = text(&temp.path().join("clone.worktrees").join("new"));
    let tree = host
        .add_worktree(&me(), WRITE, &folder, "new", &new)
        .unwrap();
    assert_eq!(tree.dirty, Some(false));
    fs::remove_dir_all(&new).unwrap();
    let list = host.worktrees(&me(), READ, &folder).unwrap();
    let gone = list
        .iter()
        .find(|w| w.branch.as_deref() == Some("new"))
        .unwrap();
    assert!(gone.prunable);
    assert_eq!((gone.dirty, gone.changed, gone.ahead), (None, None, None));
}

/// A user home with an H7 home in it, and a plugin's `$data` there.
fn places(root: &Path) -> Places {
    let user = root.join("user");
    let h7 = user.join(".h7");
    let data = h7.join("plugin-data").join("p").join("files");
    fs::create_dir_all(&data).unwrap();
    Places {
        data: Some(plain(&data)),
        dir: None,
        user_home: Some(plain(&user)),
        h7_home: Some(plain(&h7)),
    }
}

#[test]
fn worktree_roots_include_data_and_the_dir_setting() {
    let temp = tempfile::tempdir().unwrap();
    let root = plain(temp.path());
    let dir = repo(&root, "r");
    let (host, _) = host(&[&dir]);
    let folder = text(&dir);
    let mut places = places(&root);
    let add = |places: &Places, branch: &str, path: &str| {
        host.add_worktree_from(&me(), WRITE, &folder, branch, path, None, places)
    };

    // $data.
    let data = places.data.clone().unwrap();
    let in_data = text(&data.join("wt"));
    add(&places, "d", &in_data).unwrap();
    // Without a dir setting, a folder elsewhere is refused.
    let wts = root.join("trees");
    let in_dir = text(&wts.join("r").join("x"));
    assert_eq!(add(&places, "x", &in_dir).unwrap_err().code, DENIED);
    // With it, absolute or relative to the main repository.
    places.dir = Some(text(&wts));
    add(&places, "x", &in_dir).unwrap();
    places.dir = Some("../rel".into());
    add(&places, "y", &text(&root.join("rel").join("y"))).unwrap();
    // Never the user's home or a folder holding it.
    for home in [places.user_home.clone().unwrap(), root.clone()] {
        places.dir = Some(text(&home));
        let at = text(&home.join("z"));
        assert_eq!(add(&places, "z", &at).unwrap_err().code, DENIED, "{at}");
    }
    // RemoveWorktree takes the same roots.
    places.dir = Some(text(&wts));
    assert!(
        host.remove_worktree_in(&me(), WRITE, &folder, &in_dir, &places)
            .unwrap()
    );
    assert!(
        host.remove_worktree_in(&me(), WRITE, &folder, &in_data, &places)
            .unwrap()
    );
}

#[test]
fn a_worktree_never_goes_where_fs_write_refuses() {
    let temp = tempfile::tempdir().unwrap();
    let root = plain(temp.path());
    let places = places(&root);
    let user = places.user_home.clone().unwrap();
    // A repository in the user's home, and a thread at the home itself.
    let dir = repo(&user, "r");
    let (host, _) = host(&[&dir, &user]);
    let folder = text(&dir);
    let h7 = places.h7_home.clone().unwrap();
    let bad = [
        text(&dir.join(".claude")),
        text(&dir.join(".claude").join("x")),
        text(&dir.join("sub").join(".CODEX")),
        text(&dir.join(".mcp.json")),
        text(&user.join(".claude").join("x")),
        text(&user.join(".gemini")),
        text(&h7.join("plugins").join("x")),
        text(&h7.join("plugin-data").join("other").join("files").join("x")),
    ];
    for (i, at) in bad.iter().enumerate() {
        let err = host
            .add_worktree_from(&me(), WRITE, &folder, &format!("b{i}"), at, None, &places)
            .unwrap_err();
        assert_eq!(err.code, DENIED, "{at}");
        assert!(!Path::new(at).join("a.txt").exists(), "{at}");
    }
    // Its own $data, under the H7 home, is fine; so is a plain folder.
    let own = text(&places.data.clone().unwrap().join("wt"));
    host.add_worktree_from(&me(), WRITE, &folder, "own", &own, None, &places)
        .unwrap();
    host.add_worktree_from(&me(), WRITE, &folder, "ok", ".worktrees/ok", None, &places)
        .unwrap();
}

#[test]
fn a_thread_below_a_protected_folder_places_worktrees_in_it() {
    let temp = tempfile::tempdir().unwrap();
    let dir = repo(temp.path(), "r");
    let thread = dir.join(".claude").join("worktrees").join("t");
    fs::create_dir_all(&thread).unwrap();
    let (host, _) = host(&[&dir, &thread]);
    let at = text(&thread.join("wt"));
    host.add_worktree(&me(), WRITE, &text(&dir), "t", &at)
        .unwrap();
}

#[test]
fn remove_worktree_keeps_one_outside_the_roots() {
    let temp = tempfile::tempdir().unwrap();
    let dir = repo(temp.path(), "r");
    // Made by hand, away from the repository, with an ignored file.
    let away = temp.path().join("hotfix");
    sh(
        &dir,
        &["worktree", "add", "-q", "-b", "hotfix", &text(&away)],
    );
    fs::write(away.join(".gitignore"), ".env\n").unwrap();
    sh(&away, &["add", ".gitignore"]);
    sh(&away, &["commit", "-q", "-m", "ignore"]);
    fs::write(away.join(".env"), "SECRET=1\n").unwrap();
    let (host, _) = host(&[&dir]);
    let err = host
        .remove_worktree(&me(), WRITE, &text(&dir), &text(&away))
        .unwrap_err();
    assert_eq!(err.code, DENIED);
    assert!(err.message.contains("worktree roots"), "{}", err.message);
    assert!(away.join(".env").is_file(), "kept");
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
