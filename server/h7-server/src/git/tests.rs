#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::process::Command;
use std::time::Instant;

use super::layout::{key, plain, resolve};
use super::status::{parse_status, parse_worktrees, scrub_remote};
use super::testing::{commit, fsmonitor_marker, repo, sh};
use super::watch::Schedule;
use super::*;

// What git prints, read without git.

#[test]
fn porcelain_v2_counts_each_kind_of_change() {
    let out = [
        "# branch.oid 1111111111111111111111111111111111111111",
        "# branch.head main",
        "# branch.upstream origin/main",
        "# branch.ab +2 -1",
        "1 M. N... 100644 100644 100644 a b staged.txt",
        "1 .M N... 100644 100644 100644 a b edited.txt",
        "1 MM N... 100644 100644 100644 a b both.txt",
        "2 R. N... 100644 100644 100644 a b R100 new name.txt",
        "old name.txt",
        "u UU N... 100644 100644 100644 100644 a b c conflict.txt",
        "? new.txt",
        "? 1 M. looks like an entry.txt",
        "! ignored.txt",
        "",
    ]
    .join("\0");
    let status = parse_status(&out);
    assert_eq!(status.branch.as_deref(), Some("main"));
    assert_eq!(status.head, "1".repeat(40));
    assert!(!status.detached);
    assert_eq!(status.upstream.as_deref(), Some("origin/main"));
    assert_eq!((status.ahead, status.behind), (2, 1));
    // staged.txt, both.txt and the rename; edited.txt and both.txt.
    assert_eq!((status.staged, status.unstaged), (3, 2));
    assert_eq!((status.untracked, status.conflicted), (2, 1));
    assert!(status.dirty);
}

#[test]
fn porcelain_v2_detached_and_before_the_first_commit() {
    let detached = "# branch.oid abc\0# branch.head (detached)\0";
    let status = parse_status(detached);
    assert!(status.detached);
    assert_eq!(status.branch, None);
    assert_eq!(status.head, "abc");
    assert!(!status.dirty);

    let initial = "# branch.oid (initial)\0# branch.head main\0";
    let status = parse_status(initial);
    assert_eq!(status.head, "");
    assert_eq!(status.branch.as_deref(), Some("main"));
    assert_eq!(status.upstream, None);
}

#[test]
fn worktree_list_main_first_with_flags() {
    let out = [
        "worktree /src/repo",
        "HEAD aaa",
        "branch refs/heads/main",
        "",
        "worktree /src/repo.worktrees/feat-x",
        "HEAD bbb",
        "branch refs/heads/feat/x",
        "locked",
        "",
        "worktree /src/gone",
        "HEAD ccc",
        "detached",
        "prunable gitdir file points to non-existent location",
        "",
        "",
    ]
    .join("\0");
    let list = parse_worktrees(&out);
    assert_eq!(list.len(), 3);
    assert!(list[0].main && !list[1].main && !list[2].main);
    assert_eq!(list[0].path, status::native("/src/repo"));
    assert_eq!(list[1].branch.as_deref(), Some("feat/x"));
    assert!(list[1].locked && !list[1].prunable);
    assert_eq!(list[2].branch, None);
    assert_eq!(list[2].head, "ccc");
    assert!(list[2].prunable);

    let bare = "worktree /srv/repo.git\0bare\0\0worktree /src/w\0HEAD d\0branch refs/heads/w\0\0";
    let list = parse_worktrees(bare);
    assert_eq!(list.len(), 1);
    assert!(!list[0].main, "a bare main repository is not listed");
}

#[test]
fn remotes_lose_users_and_passwords() {
    let cases = [
        (
            "https://github.com/hkfe/h7.git",
            "https://github.com/hkfe/h7.git",
        ),
        (
            "https://user:ghp_secret@github.com/a/b",
            "https://github.com/a/b",
        ),
        ("https://token@github.com/a/b", "https://github.com/a/b"),
        ("ssh://git@host:22/a/b.git", "ssh://host:22/a/b.git"),
        ("git@github.com:a/b.git", "github.com:a/b.git"),
        ("/srv/git/repo.git", "/srv/git/repo.git"),
        (r"C:\repos\x", r"C:\repos\x"),
        ("https://host/path@v2", "https://host/path@v2"),
    ];
    for (url, want) in cases {
        assert_eq!(scrub_remote(url), want, "{url}");
    }
}

// The watcher's schedule, with a made-up clock.

#[test]
fn a_change_is_debounced_and_the_poll_is_the_fallback() {
    let poll = Duration::from_secs(30);
    let debounce = Duration::from_millis(300);
    let t0 = Instant::now();
    let mut s = Schedule::default();
    assert!(s.due(t0, poll), "never ran: due at once");
    s.ran(t0);
    assert!(!s.due(t0 + Duration::from_secs(1), poll));

    // A change at 1 s, another at 1.2 s: one run, 300 ms after the first.
    s.want(t0 + Duration::from_secs(1) + debounce);
    s.want(t0 + Duration::from_millis(1200) + debounce);
    assert!(!s.due(t0 + Duration::from_millis(1299), poll));
    assert!(s.due(t0 + Duration::from_millis(1300), poll));
    s.ran(t0 + Duration::from_millis(1300));
    assert!(!s.due(t0 + Duration::from_millis(1600), poll));

    // Nothing asked: the poll, 30 s after the last run.
    assert!(!s.due(t0 + Duration::from_millis(31_299), poll));
    assert!(s.due(t0 + Duration::from_millis(31_300), poll));
}

// Against temporary repositories, with the real git.

/// git, trusting every repository.
fn git() -> Git {
    let git = Git::from_env().trusting(Arc::new(|_: &Path| true));
    assert!(git.available(), "these tests need git on PATH");
    git
}

/// Waits up to 10 s for `value` to pass `ok`.
fn wait_for(
    value: &live::Receiver<Option<GitStatus>>,
    what: &str,
    ok: impl Fn(&GitStatus) -> bool,
) -> GitStatus {
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(status) = value.borrow().clone().filter(|s| ok(s)) {
            return status;
        }
        assert!(Instant::now() < until, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn status_of_a_clean_then_changed_repository() {
    let temp = tempfile::tempdir().unwrap();
    let dir = repo(temp.path(), "r");
    let git = git();

    let clean = git.status(&dir.join(".")).unwrap().unwrap();
    assert_eq!(clean.root, dir);
    assert_eq!(clean.branch.as_deref(), Some("main"));
    assert_eq!(clean.head, sh(&dir, &["rev-parse", "HEAD"]));
    assert!(!clean.dirty && !clean.detached);
    assert_eq!((clean.operation, clean.main_root.clone()), (None, None));
    assert_eq!(clean.remote, None);

    fs::create_dir(dir.join("sub")).unwrap();
    fs::write(dir.join("a.txt"), "changed\n").unwrap();
    fs::write(dir.join("b.txt"), "b\n").unwrap();
    sh(&dir, &["add", "b.txt"]);
    fs::write(dir.join("sub").join("new.txt"), "new\n").unwrap();
    sh(
        &dir,
        &[
            "remote",
            "add",
            "origin",
            "https://me:hunter2@example.com/r.git",
        ],
    );

    // From a folder below the root.
    let changed = git.status(&dir.join("sub")).unwrap().unwrap();
    assert_eq!(changed.root, dir);
    assert_eq!(
        (changed.staged, changed.unstaged, changed.untracked),
        (1, 1, 1)
    );
    assert!(changed.dirty);
    assert_eq!(changed.remote.as_deref(), Some("https://example.com/r.git"));
}

#[test]
fn ahead_and_behind_follow_the_upstream() {
    let temp = tempfile::tempdir().unwrap();
    let origin = repo(temp.path(), "origin");
    let clone = temp.path().join("clone");
    sh(
        temp.path(),
        &[
            "clone",
            "-q",
            origin.to_str().unwrap(),
            clone.to_str().unwrap(),
        ],
    );
    commit(&origin, "o.txt", "o\n");
    commit(&clone, "c1.txt", "1\n");
    commit(&clone, "c2.txt", "2\n");
    sh(&clone, &["fetch", "-q"]);

    let status = git().status(&clone).unwrap().unwrap();
    assert_eq!(status.upstream.as_deref(), Some("origin/main"));
    assert_eq!((status.ahead, status.behind), (2, 1));
    assert!(!status.dirty);
}

#[test]
fn detached_head_and_a_merge_in_progress() {
    let temp = tempfile::tempdir().unwrap();
    let dir = repo(temp.path(), "r");
    let git = git();

    let head = sh(&dir, &["rev-parse", "HEAD"]);
    sh(&dir, &["checkout", "-q", "--detach"]);
    let status = git.status(&dir).unwrap().unwrap();
    assert!(status.detached);
    assert_eq!((status.branch, status.head), (None, head));

    sh(&dir, &["checkout", "-q", "main"]);
    sh(&dir, &["checkout", "-q", "-b", "side"]);
    commit(&dir, "a.txt", "side\n");
    sh(&dir, &["checkout", "-q", "main"]);
    commit(&dir, "a.txt", "main\n");
    let merge = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(["merge", "-q", "side"])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(!merge.status.success(), "the merge conflicts");

    let status = git.status(&dir).unwrap().unwrap();
    assert_eq!(status.operation, Some("merge"));
    assert_eq!(status.conflicted, 1);
    assert!(status.dirty);
}

#[test]
fn a_missing_folder_is_found_where_it_would_really_be() {
    let temp = tempfile::tempdir().unwrap();
    let mine = repo(temp.path(), "mine");
    let other = repo(temp.path(), "other");
    let up = mine.join("..").join("other").join("missing");
    assert_eq!(resolve(&up), other.join("missing"));
    assert_eq!(Layout::find(&up).unwrap().main_root, other);
    let deep = mine
        .join("gone")
        .join("..")
        .join("..")
        .join("other")
        .join("x");
    assert_eq!(resolve(&deep), other.join("x"));
    assert_eq!(resolve(&mine.join(".").join("a.txt")), mine.join("a.txt"));
    assert_eq!(key(&up), h7_core::folder_key(&other.join("missing")));
}

#[test]
fn a_linked_worktree_knows_its_main_repository() {
    let temp = tempfile::tempdir().unwrap();
    let main = repo(temp.path(), "main");
    let linked = temp.path().join("linked");
    sh(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat",
            linked.to_str().unwrap(),
        ],
    );
    let linked = plain(&linked);
    let git = git();

    let layout = Layout::find(&linked).unwrap();
    assert_eq!(layout.root, linked);
    assert_eq!(layout.main_root, main);
    assert_eq!(layout.common_dir, plain(&main.join(".git")));
    assert_eq!(Layout::find(&main).unwrap().main_root, main);

    let status = git.status(&linked).unwrap().unwrap();
    assert_eq!(status.branch.as_deref(), Some("feat"));
    assert_eq!(status.main_root, Some(main.clone()));

    let list = git.worktrees(&linked).unwrap();
    assert_eq!(list.len(), 2);
    assert!(list[0].main);
    assert_eq!(
        h7_core::folder_key(&list[0].path),
        h7_core::folder_key(&main)
    );
    assert_eq!(
        h7_core::folder_key(&list[1].path),
        h7_core::folder_key(&linked)
    );
    assert_eq!(list[1].branch.as_deref(), Some("feat"));
}

#[test]
fn outside_a_repository_or_without_git_there_is_no_status() {
    let temp = tempfile::tempdir().unwrap();
    let dir = repo(temp.path(), "r");
    let outside = temp.path().join("plain");
    fs::create_dir(&outside).unwrap();

    let git = git();
    assert_eq!(git.status(&outside).unwrap(), None);
    let waiting = git.watch(&outside);
    assert_eq!(*waiting.borrow(), None);
    assert_eq!(git.watched(), 1, "it waits for a repository");
    assert_eq!(git.health(), None);

    let missing = Git::new(None);
    assert_eq!(missing.status(&dir).unwrap(), None);
    assert_eq!(*missing.watch(&dir).borrow(), None);
    assert!(missing.health().unwrap().contains("git was not found"));
}

fn fast() -> Timing {
    Timing {
        tick: Duration::from_millis(20),
        debounce: Duration::from_millis(50),
        // Long: only changes and turns may wake the watcher here.
        poll: Duration::from_secs(3600),
    }
}

#[test]
fn the_watcher_follows_git_changes_and_turn_ends() {
    let temp = tempfile::tempdir().unwrap();
    let dir = repo(temp.path(), "r");
    let git = git().with_timing(fast());

    let value = git.watch(&dir);
    let first = wait_for(&value, "the first value", |_| true);
    assert_eq!(first.branch.as_deref(), Some("main"));

    // Two plugins watching one repository share one watcher.
    let again = git.watch(&dir.join("."));
    assert_eq!(git.watched(), 1);

    // A branch switch (HEAD) and a commit (refs, index) are seen alone.
    sh(&dir, &["checkout", "-q", "-b", "feat"]);
    wait_for(&value, "the new branch", |s| {
        s.branch.as_deref() == Some("feat")
    });
    commit(&dir, "b.txt", "b\n");
    let head = sh(&dir, &["rev-parse", "HEAD"]);
    wait_for(&again, "the new commit", |s| s.head == head);
    // Every run the commit's writes asked for has ended.
    let layout = Layout::find(&dir).unwrap();
    let until = Instant::now() + Duration::from_secs(10);
    while !git.lock().settled(&layout) {
        assert!(Instant::now() < until, "the watcher does not settle");
        std::thread::sleep(Duration::from_millis(20));
    }

    // An edit to a file is not: the turn ending shows it.
    fs::write(dir.join("a.txt"), "edited\n").unwrap();
    std::thread::sleep(Duration::from_millis(200));
    assert!(git.lock().settled(&layout), "the edit started a run");
    assert!(!value.borrow().as_ref().unwrap().dirty);
    git.turn_ended(&dir);
    wait_for(&value, "the edit after the turn", |s| s.unstaged == 1);
}

#[test]
fn the_watcher_sees_a_push_to_the_upstream() {
    a_push_is_seen(&[]);
}

#[test]
fn the_watcher_sees_a_push_in_a_reftable_repository() {
    // A ref update there rewrites only reftable/tables.list.
    a_push_is_seen(&["--ref-format=reftable"]);
}

fn a_push_is_seen(format: &[&str]) {
    let temp = tempfile::tempdir().unwrap();
    let origin = repo(temp.path(), "origin");
    let bare = temp.path().join("origin.git");
    let clone = temp.path().join("clone");
    let (origin_text, bare_text) = (origin.to_str().unwrap(), bare.to_str().unwrap());
    sh(
        temp.path(),
        &["clone", "-q", "--bare", origin_text, bare_text],
    );
    let mut args = vec!["clone", "-q"];
    args.extend_from_slice(format);
    args.extend([bare_text, clone.to_str().unwrap()]);
    sh(temp.path(), &args);
    let clone = plain(&clone);
    if !format.is_empty() {
        assert!(clone.join(".git/reftable/tables.list").is_file());
    }
    let git = git().with_timing(fast());

    let value = git.watch(&clone);
    commit(&clone, "c.txt", "c\n");
    wait_for(&value, "the commit ahead", |s| s.ahead == 1);
    // A push writes only refs/remotes/origin/main: no HEAD, index or
    // branch change, and the poll is an hour away.
    sh(&clone, &["push", "-q", "origin", "main"]);
    wait_for(&value, "the push", |s| s.ahead == 0);
}

#[test]
fn a_folder_watched_before_it_is_a_repository_follows_one_made_there() {
    let temp = tempfile::tempdir().unwrap();
    let git = git().with_timing(fast());
    let made = plain(temp.path()).join("made");
    fs::create_dir(&made).unwrap();
    let value = git.watch(&made);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(*value.borrow(), None);

    sh(&made, &["init", "-q", "-b", "main"]);
    // The poll is an hour away: the turn ending there finds it.
    git.turn_ended(&made);
    let first = wait_for(&value, "the new repository", |_| true);
    assert_eq!(first.root, made);
    // Watched from then on: a commit shows without a turn end.
    commit(&made, "a.txt", "a\n");
    let head = sh(&made, &["rev-parse", "HEAD"]);
    wait_for(&value, "the first commit", |s| s.head == head);

    // Without a turn end, the poll finds one too.
    let polled = self::git().with_timing(Timing {
        poll: Duration::from_millis(200),
        ..fast()
    });
    let later = plain(temp.path()).join("later");
    fs::create_dir(&later).unwrap();
    let value = polled.watch(&later);
    sh(&later, &["init", "-q", "-b", "main"]);
    wait_for(&value, "the repository at the poll", |s| s.root == later);
}

#[test]
fn a_new_watcher_runs_once_when_the_branch_has_an_upstream() {
    let temp = tempfile::tempdir().unwrap();
    let origin = repo(temp.path(), "origin");
    let clone = temp.path().join("clone");
    let (origin_text, clone_text) = (origin.to_str().unwrap(), clone.to_str().unwrap());
    sh(temp.path(), &["clone", "-q", origin_text, clone_text]);
    let clone = plain(&clone);
    let git = git().with_timing(fast());

    let value = git.watch(&clone);
    wait_for(&value, "the first value", |s| s.upstream.is_some());
    let layout = Layout::find(&clone).unwrap();
    let until = Instant::now() + Duration::from_secs(10);
    while !git.lock().settled(&layout) {
        assert!(Instant::now() < until, "the watcher does not settle");
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(git.lock().runs(&layout), 1, "git status ran again");
}

#[test]
fn an_older_read_does_not_overwrite_a_newer_one() {
    let temp = tempfile::tempdir().unwrap();
    let dir = repo(temp.path(), "r");
    let layout = Layout::find(&dir).unwrap();
    let mut watchers = watch::Watchers::default();
    let key = watch::key_of(&dir, Some(&layout));
    let found = (layout.clone(), layout.fingerprint(None));
    let (value, _) = watchers.watch(key, dir.clone(), Some(found));
    let clean = GitStatus::default();
    let dirty = GitStatus {
        dirty: true,
        ..GitStatus::default()
    };

    // A watcher run starts, then a Status read starts and publishes first.
    let (older, newer) = (watchers.start_read(), watchers.start_read());
    watchers.publish(&layout, newer, Some(dirty.clone()));
    watchers.publish(&layout, older, Some(clean.clone()));
    assert_eq!(*value.borrow(), Some(dirty));
    // A later read still publishes.
    let later = watchers.start_read();
    watchers.publish(&layout, later, Some(clean.clone()));
    assert_eq!(*value.borrow(), Some(clean));
}

#[test]
fn a_watcher_stops_when_no_one_holds_its_value() {
    let temp = tempfile::tempdir().unwrap();
    let one = repo(temp.path(), "one");
    let two = repo(temp.path(), "two");
    let git = git().with_timing(fast());

    let a = git.watch(&one);
    let b = git.watch(&two);
    assert_eq!(git.watched(), 2);
    wait_for(&a, "one", |_| true);
    drop(a);
    let until = Instant::now() + Duration::from_secs(10);
    while git.watched() > 1 {
        assert!(Instant::now() < until, "the unwatched repository stays");
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(b);
    while git.watched() > 0 || git.lock().ticking {
        assert!(Instant::now() < until, "the thread does not end");
        std::thread::sleep(Duration::from_millis(20));
    }
    // Watching again starts it again.
    let c = git.watch(&one);
    wait_for(&c, "one again", |s| s.root == one);
}

#[test]
fn reading_the_status_leaves_the_index_alone() {
    let temp = tempfile::tempdir().unwrap();
    let dir = repo(temp.path(), "r");
    // A stale stat in the index: a plain `git status` would rewrite it.
    fs::write(dir.join("a.txt"), "a\n").unwrap();
    let layout = Layout::find(&dir).unwrap();
    let before = layout.fingerprint(None);
    std::thread::sleep(Duration::from_millis(50));
    git().status(&dir).unwrap().unwrap();
    assert_eq!(layout.fingerprint(None), before);
}

#[test]
fn git_runs_no_program_the_repository_names() {
    let temp = tempfile::tempdir().unwrap();
    let dir = repo(temp.path(), "r");
    let marker = fsmonitor_marker(&dir);
    let layout = Layout::find(&dir).unwrap();

    // Trusted: read with core.fsmonitor off.
    assert!(git().status(&dir).unwrap().is_some());
    assert!(!marker.exists(), "status ran core.fsmonitor");

    // Untrusted (the default): no status, and the watcher runs no git.
    let untrusted = Git::from_env().with_timing(fast());
    assert!(!untrusted.trusted(&layout));
    assert_eq!(untrusted.status(&dir).unwrap(), None);
    let value = untrusted.watch(&dir);
    let ran = |n: usize| {
        let until = Instant::now() + Duration::from_secs(10);
        while untrusted.lock().runs(&layout) < n {
            assert!(Instant::now() < until, "the watcher did not run");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    ran(1);
    untrusted.turn_ended(&dir);
    ran(2);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(*value.borrow(), None);
    assert!(!marker.exists(), "the watcher ran git");
}

#[test]
fn the_fingerprint_stats_only_refs_inside_the_repository() {
    let temp = tempfile::tempdir().unwrap();
    let dir = repo(temp.path(), "r");
    let layout = Layout::find(&dir).unwrap();
    let common = &layout.common_dir;
    let base = layout.files(b"").len();

    // A branch is followed.
    let files = layout.files(b"ref: refs/heads/main\n");
    assert_eq!(files.last(), Some(&common.join("refs/heads/main")));
    // HEAD naming a share, a drive, a path out of the repository or no ref
    // adds nothing: H7 never stats it.
    for head in [
        r"ref: \\host\share\x",
        "ref: //host/share/x",
        r"ref: C:\outside",
        "ref: /outside",
        "ref: ../../outside",
        "ref: refs/../../outside",
        "ref: HEAD",
    ] {
        assert_eq!(layout.files(head.as_bytes()).len(), base, "{head}");
    }

    // The upstream's refs: the remote's and a local branch's.
    assert_eq!(
        layout.remote_files(Some("origin/main")),
        [
            common.join("refs/remotes/origin/main"),
            common.join("refs/heads/origin/main")
        ]
    );
    for upstream in [r"\\host\share", "../../outside", r"C:\outside", "/outside"] {
        let files = layout.remote_files(Some(upstream));
        assert!(
            files
                .iter()
                .all(|f| f.starts_with(common) && layout::local(f)),
            "{upstream}: {files:?}"
        );
    }
    assert!(layout.remote_files(Some("../../outside")).is_empty());
}
