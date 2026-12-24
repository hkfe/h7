#![allow(clippy::unwrap_used)]

use std::fs;

use super::*;
use crate::git::layout::plain;
use crate::git::testing::{repo, sh};
use crate::services::BAD_ARGUMENT;

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// A host that trusts the folders named `trusted`.
fn host() -> WorkspaceHost {
    WorkspaceHost::new(Arc::new(|path: &Path| {
        path.file_name().is_some_and(|n| n == "trusted")
    }))
}

#[test]
fn describe_gives_the_repository_and_trust() {
    let temp = tempfile::tempdir().unwrap();
    let main = repo(temp.path(), "main");
    let linked = temp.path().join("linked");
    sh(&main, &["worktree", "add", "-q", "-b", "l", &text(&linked)]);
    let linked = plain(&linked);
    let trusted = main.join("trusted");
    fs::create_dir(&trusted).unwrap();
    let host = host();

    let folder = host.describe(&text(&trusted)).unwrap();
    assert_eq!(folder.path, trusted);
    assert_eq!(folder.key, h7_core::folder_key(&trusted));
    assert_eq!(folder.root.as_ref(), Some(&main));
    assert_eq!(folder.main_root.as_ref(), Some(&main));
    assert!(folder.trusted);
    assert_eq!(folder.threads, 0);

    let folder = host.describe(&text(&linked)).unwrap();
    assert_eq!(folder.root.as_ref(), Some(&linked));
    assert_eq!(folder.main_root.as_ref(), Some(&main));
    assert!(!folder.trusted);

    let outside = temp.path().join("plain");
    fs::create_dir(&outside).unwrap();
    let folder = host.describe(&text(&outside)).unwrap();
    assert_eq!((folder.root, folder.main_root), (None, None));

    let err = host.describe("not/full").unwrap_err();
    assert_eq!(err.code, BAD_ARGUMENT);
}

#[test]
fn keys_compare_folders_written_differently() {
    let temp = tempfile::tempdir().unwrap();
    let dir = plain(temp.path()).join("a");
    fs::create_dir_all(dir.join("b")).unwrap();
    let host = host();

    let dotted = dir.join("b").join("..").join(".");
    assert_eq!(key(&dotted), key(&dir));
    // A folder that does not exist yet.
    let ghost = dir.join("x").join("..").join("y");
    assert_eq!(key(&ghost), key(&dir.join("y")));
    if cfg!(windows) {
        let upper = text(&dir).to_uppercase();
        assert_eq!(key(Path::new(&upper)), key(&dir));
    }

    assert!(host.inside(&text(&dir.join("b")), &text(&dir)).unwrap());
    assert!(host.inside(&text(&dotted), &text(&dir)).unwrap());
    assert!(!host.inside(&text(&dir), &text(&dir.join("b"))).unwrap());
    let sibling = plain(temp.path()).join("ab");
    assert!(!host.inside(&text(&sibling), &text(&dir)).unwrap());
    assert_eq!(
        host.inside("a", &text(&dir)).unwrap_err().code,
        BAD_ARGUMENT
    );
}

#[cfg(windows)]
#[test]
fn a_network_share_is_never_looked_at() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let asked = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&asked);
    let host = WorkspaceHost::new(Arc::new(move |_: &Path| {
        seen.fetch_add(1, Ordering::SeqCst);
        true
    }));
    let share = r"\\nohost.invalid\share\Repo";

    let folder = host.describe(share).unwrap();
    assert_eq!(folder.key, r"\\nohost.invalid\share\repo");
    assert_eq!((folder.root, folder.main_root), (None, None));
    assert!(!folder.trusted);
    assert_eq!(asked.load(Ordering::SeqCst), 0, "trust read the share");

    let verbatim = r"\\?\UNC\nohost.invalid\share\repo";
    assert_eq!(key(Path::new(verbatim)), folder.key);
    let below = r"\\NOHOST.invalid\share\repo\x";
    assert!(host.inside(below, share).unwrap());
    assert!(!host.inside(share, below).unwrap());
}

#[test]
fn find_up_takes_one_plain_name() {
    let temp = tempfile::tempdir().unwrap();
    let main = repo(temp.path(), "main");
    let deep = main.join("src").join("deep");
    fs::create_dir_all(&deep).unwrap();
    fs::write(main.join("src").join("package.json"), "{}").unwrap();
    let host = host();

    let found = host.find_up(&text(&deep), ".git");
    assert_eq!(found, Some(main.join(".git")));
    let found = host.find_up(&text(&deep), "package.json");
    assert_eq!(found, Some(main.join("src").join("package.json")));
    assert_eq!(host.find_up(&text(&deep), "no-such-file"), None);
    // src is not above main/other, though the path names it.
    let beside = main.join("src").join("..").join("other").join("x");
    assert_eq!(host.find_up(&text(&beside), "package.json"), None);
    // Not one plain name, on every system: nil, as the contract says
    // (v1 find_up parity). ".git:x" would be an alternate data stream
    // of .git on Windows; "a\\b" a path there.
    let bad = [
        "", "..", ".", "a/b", "../x", "a\\b", "..\\x", "a:b", ".git:x", "C:", "C:x",
    ];
    for name in bad {
        assert_eq!(host.find_up(&text(&deep), name), None, "{name:?}");
    }
    // A folder that does exist under such a name is still not found.
    if cfg!(unix) {
        fs::create_dir(main.join("a:b")).unwrap();
        fs::write(main.join("back\\slash"), "").unwrap();
        assert_eq!(host.find_up(&text(&deep), "a:b"), None);
        assert_eq!(host.find_up(&text(&deep), "back\\slash"), None);
    }
    // A dir that is not a full path is nil, not an error.
    assert_eq!(host.find_up("src/deep", ".git"), None);
    assert_eq!(host.find_up("", ".git"), None);
}

#[test]
fn folders_follow_the_threads() {
    let temp = tempfile::tempdir().unwrap();
    let one = repo(temp.path(), "one");
    let two = plain(temp.path()).join("two");
    fs::create_dir(&two).unwrap();
    let host = host();
    let folders = host.folders();
    assert!(folders.borrow().is_empty());

    // Two threads in one, written two ways; one in two.
    host.threads(&[one.clone(), one.join("."), two.clone()]);
    let list = folders.borrow().clone();
    assert_eq!(list.len(), 2);
    let first = list.iter().find(|f| f.key == key(&one)).unwrap();
    assert_eq!(first.threads, 2);
    assert_eq!(first.root.as_ref(), Some(&one));
    let second = list.iter().find(|f| f.key == key(&two)).unwrap();
    assert_eq!((second.threads, second.root.clone()), (1, None));
    assert_eq!(host.describe(&text(&one)).unwrap().threads, 2);

    host.threads(std::slice::from_ref(&two));
    let list = folders.borrow().clone();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].key, key(&two));
    assert_eq!(host.describe(&text(&one)).unwrap().threads, 0);
}

#[test]
fn describe_sees_a_new_repository_after_a_while() {
    let temp = tempfile::tempdir().unwrap();
    let dir = plain(temp.path()).join("later");
    fs::create_dir(&dir).unwrap();
    let host = host();
    assert_eq!(host.describe(&text(&dir)).unwrap().root, None);
    sh(&dir, &["init", "-q"]);
    // Cached for now; read again once the facts are stale or forgotten.
    assert_eq!(host.describe(&text(&dir)).unwrap().root, None);
    host.forget();
    assert_eq!(host.describe(&text(&dir)).unwrap().root, Some(dir));
}

#[test]
fn a_thread_at_or_above_the_home_adds_nothing_for_a_tier_without_home() {
    // Fs.d.luau: a thread folder that is the user's home or holds it adds
    // nothing to $workspace for a tier that may not use $home, or a
    // Community plugin could probe ~/.ssh through Describe and FindUp.
    let temp = tempfile::tempdir().unwrap();
    let users = plain(temp.path()).join("Users");
    let home = users.join("me");
    let ssh = home.join(".ssh");
    let project = home.join("project");
    fs::create_dir_all(&ssh).unwrap();
    fs::create_dir_all(&project).unwrap();
    for at in [&home, &users] {
        let folders = vec![at.clone(), project.clone()];
        // A tier that may use $home reaches all of it.
        assert!(in_workspace(&ssh, &folders, &home, true), "{at:?}");
        // One that may not: only what a thread below the home reaches.
        assert!(!in_workspace(&ssh, &folders, &home, false), "{at:?}");
        assert!(!in_workspace(&home, &folders, &home, false), "{at:?}");
        assert!(in_workspace(&project.join("src"), &folders, &home, false));
    }
    // A thread below the home is that folder, for every tier.
    let folders = vec![project.clone()];
    assert!(in_workspace(&project, &folders, &home, false));
    assert!(!in_workspace(&ssh, &folders, &home, true));
    // A folder beside the home is not above it.
    let other = users.join("other");
    fs::create_dir_all(&other).unwrap();
    assert!(in_workspace(
        &other,
        std::slice::from_ref(&other),
        &home,
        false
    ));
}
