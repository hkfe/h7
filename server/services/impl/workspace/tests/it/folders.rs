#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};

use h7_svc_workspace::{
    RepoFacts, derive_name, inside, local, plain_name, repo_facts, search_up, settle,
};

/// A relative path, one segment at a time (a `/` pushed onto a Windows
/// `\\?\` path would be taken literally).
fn rel(s: &str) -> PathBuf {
    s.split('/').collect()
}

fn canon(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap()
}

fn mkdir(p: &Path) -> PathBuf {
    std::fs::create_dir_all(p).unwrap();
    canon(p)
}

fn repo(root: &Path, branch: &str) {
    std::fs::create_dir_all(root.join(".git")).unwrap();
    std::fs::write(
        root.join(rel(".git/HEAD")),
        format!("ref: refs/heads/{branch}\n"),
    )
    .unwrap();
}

#[test]
fn lexical_inside() {
    assert!(inside(Path::new("/a/b/c"), Path::new("/a/b")));
    assert!(inside(Path::new("/a/b"), Path::new("/a/b")));
    assert!(inside(Path::new("/a/b/"), Path::new("/a/b")));
    assert!(inside(Path::new("/a/b/../b/c"), Path::new("/a/b")));
    assert!(inside(Path::new("/a/./b/c"), Path::new("/a/b/.")));
    assert!(!inside(Path::new("/a/bc"), Path::new("/a/b")));
    assert!(!inside(Path::new("/a"), Path::new("/a/b")));
    assert!(!inside(Path::new("/a/b/../../x"), Path::new("/a/b")));
    assert!(!inside(Path::new("/a/b/.."), Path::new("/a/b")));
    assert!(inside(Path::new("/x"), Path::new("/")));
}

#[cfg(windows)]
#[test]
fn lexical_inside_on_windows() {
    assert!(inside(
        Path::new(r"C:\Users\Me\proj"),
        Path::new(r"c:\users\me")
    ));
    assert!(inside(
        Path::new(r"\\?\C:\Users\me\proj"),
        Path::new(r"C:\Users\me")
    ));
    assert!(inside(
        Path::new(r"C:\Users\me\proj"),
        Path::new(r"\\?\C:\Users\me")
    ));
    assert!(inside(
        Path::new(r"C:/Users/me/proj"),
        Path::new(r"C:\Users\me")
    ));
    assert!(!inside(
        Path::new(r"D:\Users\me\proj"),
        Path::new(r"C:\Users\me")
    ));
    assert!(inside(
        Path::new(r"\\?\UNC\host\share\x"),
        Path::new(r"\\host\share")
    ));
}

#[test]
fn plain_names() {
    for bad in [
        "", "..", ".", "a/b", "../x", "a\\b", "..\\x", "a:b", ".git:x", "C:", "C:x",
    ] {
        assert!(!plain_name(bad), "{bad:?}");
    }
    for good in [".git", "package.json", "a b", "..x", "x.."] {
        assert!(plain_name(good), "{good:?}");
    }
}

#[test]
fn search_up_finds_the_nearest_and_takes_one_plain_name() {
    let dir = tempfile::tempdir().unwrap();
    let root = mkdir(dir.path());
    let deep = mkdir(&root.join(rel("src/deep")));
    std::fs::write(root.join(rel("src/package.json")), "{}").unwrap();
    std::fs::write(root.join("package.json"), "{}").unwrap();
    assert_eq!(
        search_up(&deep, "package.json", None),
        Some(root.join(rel("src/package.json")))
    );
    assert_eq!(search_up(&deep, "no-such-file", None), None);
    for bad in [
        "", "..", ".", "a/b", "../x", "a\\b", "..\\x", "a:b", ".git:x", "C:", "C:x",
    ] {
        assert_eq!(search_up(&deep, bad, None), None, "{bad:?}");
    }
    #[cfg(unix)]
    {
        std::fs::create_dir_all(root.join("a:b")).unwrap();
        assert_eq!(
            search_up(&deep, "a:b", None),
            None,
            "a real a:b is still not looked for"
        );
    }
}

#[test]
fn search_up_stops_at_the_jail() {
    let dir = tempfile::tempdir().unwrap();
    let base = mkdir(dir.path());
    std::fs::write(base.join("marker"), "x").unwrap();
    let proj = mkdir(&base.join("proj"));
    let deep = mkdir(&proj.join("src"));
    assert_eq!(
        search_up(&deep, "marker", Some(&proj)),
        None,
        "above the jail"
    );
    assert_eq!(search_up(&deep, "marker", None), Some(base.join("marker")));
    std::fs::write(proj.join("marker"), "x").unwrap();
    assert_eq!(
        search_up(&deep, "marker", Some(&proj)),
        Some(proj.join("marker")),
        "the jail root counts"
    );
}

#[cfg(unix)]
#[test]
fn search_up_sees_a_dangling_link() {
    let dir = tempfile::tempdir().unwrap();
    let root = mkdir(dir.path());
    std::os::unix::fs::symlink(root.join("nowhere"), root.join("link")).unwrap();
    assert_eq!(search_up(&root, "link", None), Some(root.join("link")));
}

#[test]
fn settle_does_not_climb_through_dotdot() {
    let dir = tempfile::tempdir().unwrap();
    let root = mkdir(dir.path());
    mkdir(&root.join(rel("main/src")));
    mkdir(&root.join("other"));
    std::fs::write(root.join(rel("main/src/package.json")), "{}").unwrap();
    let asked = root
        .join("main")
        .join("src")
        .join("..")
        .join("..")
        .join("other")
        .join("x");
    let settled = settle(&asked);
    assert_eq!(
        settled,
        root.join("other").join("x"),
        "x does not exist: settled by hand"
    );
    assert_eq!(search_up(&settled, "package.json", None), None);
    let asked = root
        .join("main")
        .join("src")
        .join("..")
        .join("other")
        .join(".")
        .join("x");
    assert_eq!(settle(&asked), root.join("main").join("other").join("x"));
    assert_eq!(
        settle(&root.join("main").join("src")),
        root.join(rel("main/src"))
    );
}

#[cfg(unix)]
#[test]
fn settle_resolves_links_in_the_part_that_exists() {
    let dir = tempfile::tempdir().unwrap();
    let root = mkdir(dir.path());
    mkdir(&root.join(rel("real/a")));
    std::os::unix::fs::symlink(root.join("real"), root.join("link")).unwrap();
    assert_eq!(
        settle(&root.join(rel("link/a/../new"))),
        root.join(rel("real/new"))
    );
}

#[test]
fn repo_facts_reads_head_without_git() {
    let dir = tempfile::tempdir().unwrap();
    let root = mkdir(dir.path());
    repo(&root, "main");
    let deep = mkdir(&root.join(rel("src/deep")));
    let facts = repo_facts(&deep, None);
    assert_eq!(
        facts,
        RepoFacts {
            root: Some(root.clone()),
            branch: Some("main".into())
        }
    );
    assert_eq!(
        repo_facts(&deep, Some(&root)),
        facts,
        "the jail root itself counts"
    );

    std::fs::write(
        root.join(rel(".git/HEAD")),
        "0123456789abcdef0123456789abcdef01234567\n",
    )
    .unwrap();
    assert_eq!(repo_facts(&deep, None).branch, None, "detached");
}

#[test]
fn a_git_folder_without_head_is_not_a_repository() {
    let dir = tempfile::tempdir().unwrap();
    let root = mkdir(dir.path());
    repo(&root, "outer");
    let inner = mkdir(&root.join("inner"));
    mkdir(&inner.join(".git"));
    assert_eq!(repo_facts(&inner, None).root, Some(root.clone()));
    assert_eq!(
        repo_facts(&inner, Some(&inner)),
        RepoFacts::default(),
        "outer is past the jail"
    );
}

#[test]
fn repo_facts_follows_a_linked_worktree() {
    let dir = tempfile::tempdir().unwrap();
    let root = mkdir(dir.path());
    repo(&root, "main");
    let wt = mkdir(&root.join(rel(".git/worktrees/l")));
    std::fs::write(wt.join("HEAD"), "ref: refs/heads/l\n").unwrap();
    let linked = mkdir(&root.join("linked"));
    std::fs::write(linked.join(".git"), format!("gitdir: {}\n", wt.display())).unwrap();
    let facts = repo_facts(&mkdir(&linked.join("src")), Some(&root));
    assert_eq!(
        facts,
        RepoFacts {
            root: Some(linked.clone()),
            branch: Some("l".into())
        }
    );

    // Relative to the folder.
    let rel = mkdir(&root.join("rel"));
    std::fs::write(rel.join(".git"), "gitdir: ../.git/worktrees/l\n").unwrap();
    assert_eq!(repo_facts(&rel, None).branch.as_deref(), Some("l"));

    // A `.git` file naming nothing is skipped: the outer repository counts.
    let broken = mkdir(&root.join("broken"));
    std::fs::write(broken.join(".git"), "gitdir: ./nowhere\n").unwrap();
    assert_eq!(repo_facts(&broken, None).root, Some(root.clone()));
    std::fs::write(broken.join(".git"), "not a gitdir line\n").unwrap();
    assert_eq!(repo_facts(&broken, None).root, Some(root));
}

#[test]
fn a_git_file_pointing_outside_the_jail_is_not_read() {
    let dir = tempfile::tempdir().unwrap();
    let base = mkdir(dir.path());
    let outside = mkdir(&base.join(rel("elsewhere/.git")));
    std::fs::write(outside.join("HEAD"), "ref: refs/heads/secret\n").unwrap();
    let proj = mkdir(&base.join("proj"));
    std::fs::write(
        proj.join(".git"),
        format!("gitdir: {}\n", outside.display()),
    )
    .unwrap();
    let src = mkdir(&proj.join("src"));
    assert_eq!(
        repo_facts(&src, Some(&proj)),
        RepoFacts {
            root: Some(proj.clone()),
            branch: None
        },
        "at I1 the folder is a repository whose branch is not read"
    );
    assert_eq!(
        repo_facts(&src, None).branch.as_deref(),
        Some("secret"),
        "I0 follows it"
    );

    std::fs::write(proj.join(".git"), "gitdir: ../elsewhere/.git\n").unwrap();
    assert_eq!(
        repo_facts(&src, Some(&proj)).branch,
        None,
        "relative, lexically outside"
    );
}

#[cfg(unix)]
#[test]
fn a_git_link_pointing_outside_the_jail_is_not_read() {
    let dir = tempfile::tempdir().unwrap();
    let base = mkdir(dir.path());
    let outside = mkdir(&base.join(rel("elsewhere/.git")));
    std::fs::write(outside.join("HEAD"), "ref: refs/heads/secret\n").unwrap();
    let proj = mkdir(&base.join("proj"));
    std::os::unix::fs::symlink(&outside, proj.join(".git")).unwrap();
    assert_eq!(
        repo_facts(&proj, Some(&proj)),
        RepoFacts {
            root: Some(proj.clone()),
            branch: None
        }
    );
    assert_eq!(repo_facts(&proj, None).branch.as_deref(), Some("secret"));
}

#[test]
fn derived_names_are_valid_segments() {
    assert_eq!(derive_name(Path::new("/x/My Project")), "My-Project");
    assert_eq!(derive_name(Path::new("/x/proj.v2_a~b")), "proj.v2_a~b");
    assert_eq!(derive_name(Path::new("/x/caf\u{e9}")), "caf-");
    assert_eq!(derive_name(Path::new("/")), "workspace");
    assert_eq!(derive_name(Path::new("/x/..")), "workspace");
    let long = format!("/x/{}", "y".repeat(300));
    assert_eq!(derive_name(Path::new(&long)), "y".repeat(128));
    for p in ["/x/My Project", "/", "/x/caf\u{e9}", long.as_str()] {
        let name = derive_name(Path::new(p));
        assert!(
            h7_kernel::WorkspaceRef::new("o", "n", &name, None).is_ok(),
            "{name:?}"
        );
    }
}

#[test]
fn local_paths() {
    assert!(local(Path::new("/a/b")));
    #[cfg(windows)]
    {
        assert!(local(Path::new(r"C:\a")));
        assert!(local(Path::new(r"\\?\C:\a")));
        assert!(!local(Path::new(r"\\host\share\a")));
        assert!(!local(Path::new(r"\\?\UNC\host\share\a")));
        assert!(!local(Path::new(r"\\.\pipe\x")));
        assert!(!local(Path::new(r"C:a")));
        assert_eq!(search_up(Path::new(r"\\host\share\a"), "x", None), None);
        assert_eq!(
            repo_facts(Path::new(r"\\host\share\a"), None),
            RepoFacts::default()
        );
    }
}

#[cfg(unix)]
#[test]
fn a_head_link_pointing_outside_the_jail_is_not_read() {
    let dir = tempfile::tempdir().unwrap();
    let base = mkdir(dir.path());
    let secret = base.join("secret");
    repo(&secret, "secret-branch");
    let proj = mkdir(&base.join("proj"));
    mkdir(&proj.join(".git"));
    std::os::unix::fs::symlink(secret.join(rel(".git/HEAD")), proj.join(rel(".git/HEAD"))).unwrap();
    assert_eq!(
        repo_facts(&proj, Some(&proj)),
        RepoFacts {
            root: Some(proj.clone()),
            branch: None
        },
        "at I1 a HEAD leading out is not read"
    );
    assert_eq!(
        repo_facts(&proj, None).branch.as_deref(),
        Some("secret-branch"),
        "I0 follows it"
    );

    // A HEAD link that stays inside is read.
    std::fs::remove_file(proj.join(rel(".git/HEAD"))).unwrap();
    std::fs::write(proj.join("head-file"), "ref: refs/heads/inner\n").unwrap();
    std::os::unix::fs::symlink(proj.join("head-file"), proj.join(rel(".git/HEAD"))).unwrap();
    assert_eq!(
        repo_facts(&proj, Some(&proj)).branch.as_deref(),
        Some("inner")
    );
}

#[cfg(unix)]
#[test]
fn a_git_file_link_pointing_outside_the_jail_is_not_read() {
    let dir = tempfile::tempdir().unwrap();
    let base = mkdir(dir.path());
    let outside = mkdir(&base.join(rel("elsewhere/.git")));
    std::fs::write(outside.join("HEAD"), "ref: refs/heads/secret\n").unwrap();
    // A `.git` link to a `gitdir:` file outside, naming a git dir inside.
    let proj = mkdir(&base.join("proj"));
    repo(&proj.join("inner"), "inner");
    std::fs::write(
        base.join("gitfile"),
        format!("gitdir: {}\n", proj.join(rel("inner/.git")).display()),
    )
    .unwrap();
    let wt = mkdir(&proj.join("wt"));
    std::os::unix::fs::symlink(base.join("gitfile"), wt.join(".git")).unwrap();
    assert_eq!(
        repo_facts(&wt, Some(&proj)),
        RepoFacts {
            root: Some(wt.clone()),
            branch: None
        },
        "the link leads out: its target is not read"
    );
}

#[test]
fn head_is_read_by_its_first_line_and_bounded() {
    let dir = tempfile::tempdir().unwrap();
    let root = mkdir(dir.path());
    repo(&root, "main");
    let head = root.join(rel(".git/HEAD"));

    std::fs::write(&head, "ref: refs/heads/main\nextra\n").unwrap();
    assert_eq!(
        repo_facts(&root, None).branch.as_deref(),
        Some("main"),
        "the first line only"
    );
    std::fs::write(&head, "ref: refs/heads/main\r\n").unwrap();
    assert_eq!(
        repo_facts(&root, Some(&root)).branch.as_deref(),
        Some("main")
    );

    // A big HEAD: only its start is read.
    let mut big = b"ref: refs/heads/main\n".to_vec();
    big.resize(8 << 20, b'x');
    std::fs::write(&head, &big).unwrap();
    assert_eq!(
        repo_facts(&root, Some(&root)).branch.as_deref(),
        Some("main")
    );

    // A first line past the limit is not git's: no branch, still a repo.
    let long = format!("ref: refs/heads/{}", "y".repeat(5000));
    std::fs::write(&head, long).unwrap();
    assert_eq!(
        repo_facts(&root, None),
        RepoFacts {
            root: Some(root.clone()),
            branch: None
        }
    );

    // Not UTF-8.
    std::fs::write(&head, b"ref: refs/heads/\xff\n").unwrap();
    assert_eq!(repo_facts(&root, None).branch, None);
}

#[test]
fn a_long_git_file_is_not_followed() {
    let dir = tempfile::tempdir().unwrap();
    let root = mkdir(dir.path());
    repo(&root, "outer");
    let wt = mkdir(&root.join(rel(".git/worktrees/l")));
    std::fs::write(wt.join("HEAD"), "ref: refs/heads/l\n").unwrap();
    let linked = mkdir(&root.join("linked"));
    let padded = format!("gitdir: {}{}", wt.display(), " ".repeat(5000));
    std::fs::write(linked.join(".git"), padded).unwrap();
    assert_eq!(
        repo_facts(&linked, None).branch.as_deref(),
        Some("outer"),
        "a `.git` file with no line end within 4 KiB is skipped"
    );
}

#[test]
fn a_dir_outside_the_jail_finds_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let base = mkdir(dir.path());
    repo(&base, "main");
    std::fs::write(base.join("marker"), "x").unwrap();
    let jail = mkdir(&base.join("jail"));
    let other = mkdir(&base.join("other"));
    assert_eq!(repo_facts(&other, Some(&jail)), RepoFacts::default());
    assert_eq!(search_up(&other, "marker", Some(&jail)), None);
    assert_eq!(
        search_up(&other, "marker", None),
        Some(base.join("marker")),
        "I0 finds it"
    );
}
