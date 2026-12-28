#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::process::Command;

use h7_identity::Level;
use h7_services_api::pb::git as g;
use h7_services_host::Hosted;
use h7_services_host::testing::{TestEnv, collect, unary};
use h7_svc_git::{Git, parse_status, parse_worktrees, redact};
use prost::Message;

#[test]
fn parses_porcelain_v2_status() {
    let text = "# branch.oid 1234\n# branch.head main\n# branch.upstream origin/main\n# branch.ab +2 -1\n1 M. N... 100644 100644 100644 a b src/a.rs\n1 .M N... 100644 100644 100644 a b src/b.rs\n2 RM N... 100644 100644 100644 a b R100 c.rs\td.rs\nu UU N... 1 2 3 4 a b c e.rs\n? new.txt\n";
    let s = parse_status(text);
    assert_eq!(s.branch.as_deref(), Some("main"));
    assert_eq!((s.ahead, s.behind), (2, 1));
    assert_eq!(
        (s.staged, s.unstaged, s.untracked, s.conflicted),
        (2, 2, 1, 1)
    );
    assert!(!s.detached);
    let d = parse_status("# branch.oid 1234\n# branch.head (detached)\n");
    assert!(d.detached && d.branch.is_none());
    // A repository with no commit yet still names its branch.
    let initial = parse_status("# branch.oid (initial)\n# branch.head main\n? a.txt\n");
    assert_eq!(
        (initial.branch.as_deref(), initial.untracked),
        (Some("main"), 1)
    );
    // Ignored files (`!`) count as nothing.
    assert_eq!(parse_status("! target/\n"), g::GitStatus::default());
}

#[test]
fn parses_worktree_list() {
    let text = "worktree /r/main\nHEAD abc\nbranch refs/heads/main\n\nworktree /r/wt\nHEAD def\ndetached\nlocked\n\nworktree /r/old\nHEAD 123\nbranch refs/heads/old\nlocked moved to a usb disk\nprunable gitdir file points to non-existent location\n\nworktree /r/bare\nbare\n";
    let w = parse_worktrees(text);
    assert_eq!(w.len(), 4);
    assert_eq!(
        (
            w[0].path.as_str(),
            w[0].branch.as_deref(),
            w[0].head.as_deref()
        ),
        ("/r/main", Some("main"), Some("abc"))
    );
    assert!(w[1].branch.is_none() && w[1].locked && !w[1].bare);
    assert_eq!((w[2].branch.as_deref(), w[2].locked), (Some("old"), true));
    assert!(w[3].bare && w[3].head.is_none());
    assert!(parse_worktrees("").is_empty());
}

#[test]
fn redacts_credentials_in_urls() {
    assert_eq!(
        redact("fatal: unable to access 'https://u:tok@host/x.git/': 403"),
        "fatal: unable to access 'https://***@host/x.git/': 403"
    );
    assert_eq!(
        redact("https://ghp_secret@github.com"),
        "https://***@github.com"
    );
    assert_eq!(
        redact("from https://a:b@h1/x to http://c@h2/y"),
        "from https://***@h1/x to http://***@h2/y"
    );
    assert_eq!(redact("https://u:p@ss@host/x"), "https://***@host/x");
    for plain in [
        "git@github.com:o/r.git",
        "https://github.com/o/r",
        "no url here",
        "",
        "a://",
    ] {
        assert_eq!(redact(plain), plain);
    }
}

/// `root` without Windows' `\\?\` prefix, which git need not accept.
fn git_here(root: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .arg("-C")
        .arg(root)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .status()
        .unwrap()
        .success();
    assert!(ok, "git {args:?}");
}

fn have_git() -> bool {
    let found = Command::new("git")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    if !found {
        eprintln!("git is not installed; skipped");
    }
    found
}

/// A repository at the workspace root with branch `main`.
fn repo(env: &TestEnv, commit: bool) {
    let root = env.dir.path().join("proj");
    git_here(&root, &["init", "-q", "-b", "main"]);
    if commit {
        git_here(&root, &["commit", "-q", "--allow-empty", "-m", "one"]);
    }
}

async fn call<R: Message + Default>(
    svc: &Git,
    ctx: &h7_services_host::CallCtx,
    method: &str,
    args: impl Message,
) -> Result<R, h7_services_api::rt::ServiceError> {
    let bytes = unary(svc.dispatch(ctx, method, &args.encode_to_vec())).await?;
    Ok(R::decode(bytes.as_slice()).unwrap())
}

#[tokio::test]
async fn status_of_a_real_repository() {
    if !have_git() {
        return;
    }
    let env = TestEnv::new();
    repo(&env, false);
    std::fs::write(env.root().join("a.txt"), "x").unwrap();
    let svc = Git;
    let ctx = env.i1(&["git:read"]);
    let r: g::StatusReply = call(
        &svc,
        &ctx,
        "status",
        g::StatusRequest { folder: ".".into() },
    )
    .await
    .unwrap();
    let s = r.status.unwrap();
    assert_eq!((s.branch.as_deref(), s.untracked), (Some("main"), 1));
    let outside = g::StatusRequest {
        folder: "..".into(),
    }
    .encode_to_vec();
    assert_eq!(
        unary(svc.dispatch(&ctx, "status", &outside))
            .await
            .unwrap_err()
            .code,
        "h7/path_outside_workspace"
    );
}

#[tokio::test]
async fn status_outside_a_repository_is_none() {
    if !have_git() {
        return;
    }
    let env = TestEnv::new();
    let svc = Git;
    let ctx = env.i1(&["git:read"]);
    let r: g::StatusReply = call(
        &svc,
        &ctx,
        "status",
        g::StatusRequest { folder: ".".into() },
    )
    .await
    .unwrap();
    assert!(r.status.is_none());
}

#[tokio::test]
async fn worktrees_outside_a_repository_is_not_a_repo() {
    if !have_git() {
        return;
    }
    let env = TestEnv::new();
    let ctx = env.i1(&["git:read"]);
    let err = call::<g::WorktreesReply>(
        &Git,
        &ctx,
        "worktrees",
        g::WorktreesRequest { folder: ".".into() },
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, "h7/git_not_repo");
}

/// A workspace that is a subfolder of another repository: the folder
/// above the workspace is a repository with branch `outer`.
fn outer_repo(env: &TestEnv) {
    let outer = env.dir.path();
    git_here(outer, &["init", "-q", "-b", "main"]);
    git_here(outer, &["commit", "-q", "--allow-empty", "-m", "one"]);
    git_here(outer, &["branch", "outer"]);
}

fn outer_branches(env: &TestEnv) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(env.dir.path())
        .args(["branch", "--list", "outer"])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// A call from plugin `notes` at I1, granted `subdir` of the workspace.
fn plugin(env: &TestEnv, tools: &[&str], subdir: &str) -> h7_services_host::CallCtx {
    let mut limits = env.limits(Level::I1, tools, false);
    if let Some(ws) = limits.workspace.as_mut() {
        ws.subdir = subdir
            .split('/')
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect();
    }
    env.ctx("plugin/notes", limits)
}

async fn branch_at(ctx: &h7_services_host::CallCtx, folder: &str) -> Option<String> {
    let r: g::StatusReply = call(
        &Git,
        ctx,
        "status",
        g::StatusRequest {
            folder: folder.into(),
        },
    )
    .await
    .unwrap();
    r.status.and_then(|s| s.branch)
}

#[tokio::test]
async fn a_user_thread_in_a_repository_subfolder_sees_the_repository() {
    if !have_git() {
        return;
    }
    let env = TestEnv::new();
    outer_repo(&env);
    let ctx = env.i1(&["git:read"]);
    assert_eq!(branch_at(&ctx, ".").await.as_deref(), Some("main"));
}

#[tokio::test]
async fn a_plugin_does_not_see_a_repository_above_its_workspace() {
    if !have_git() {
        return;
    }
    let env = TestEnv::new();
    outer_repo(&env);
    let ctx = plugin(&env, &["git:read"], "");
    assert_eq!(branch_at(&ctx, ".").await, None);
}

#[tokio::test]
async fn a_plugin_granted_a_subfolder_does_not_see_the_workspace_repository() {
    if !have_git() {
        return;
    }
    let env = TestEnv::new();
    repo(&env, false);
    std::fs::create_dir_all(env.root().join("sub")).unwrap();
    let ctx = plugin(&env, &["git:read"], "sub");
    assert_eq!(branch_at(&ctx, ".").await, None);
}

#[tokio::test]
async fn a_plugin_finds_a_repository_inside_its_workspace_from_a_subfolder() {
    if !have_git() {
        return;
    }
    let env = TestEnv::new();
    outer_repo(&env);
    repo(&env, false);
    std::fs::create_dir_all(env.root().join("sub")).unwrap();
    let ctx = plugin(&env, &["git:read"], "");
    assert_eq!(branch_at(&ctx, "sub").await.as_deref(), Some("main"));
}

#[tokio::test]
async fn worktrees_above_a_plugin_workspace_are_not_a_repo() {
    if !have_git() {
        return;
    }
    let env = TestEnv::new();
    outer_repo(&env);
    let ctx = plugin(&env, &["git:read"], "");
    let err = call::<g::WorktreesReply>(
        &Git,
        &ctx,
        "worktrees",
        g::WorktreesRequest { folder: ".".into() },
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, "h7/git_not_repo");
}

#[tokio::test]
async fn a_plugin_delete_branch_leaves_a_repository_above_its_workspace_alone() {
    if !have_git() {
        return;
    }
    let env = TestEnv::new();
    outer_repo(&env);
    let ctx = plugin(&env, &["git:write"], "");
    let _ = call::<g::DeleteBranchReply>(
        &Git,
        &ctx,
        "delete_branch",
        g::DeleteBranchRequest {
            folder: ".".into(),
            branch: "outer".into(),
            force: true,
        },
    )
    .await;
    assert!(outer_branches(&env).contains("outer"));
}

#[tokio::test]
async fn watch_is_a_stream_and_fetch_reads_the_web() {
    let svc = Git;
    assert!(svc.web("fetch") && !svc.web("status"));
    let env = TestEnv::new();
    let ctx = env.i1(&["git:read"]);
    let args = g::WatchRequest {
        folder: "..".into(),
        interval_ms: Some(250),
    }
    .encode_to_vec();
    assert_eq!(
        collect(svc.dispatch(&ctx, "watch", &args))
            .await
            .unwrap_err()
            .code,
        "h7/path_outside_workspace"
    );
}

#[tokio::test]
async fn watch_sends_the_first_status_then_each_change() {
    use futures_util::StreamExt;
    if !have_git() {
        return;
    }
    let env = TestEnv::new();
    repo(&env, false);
    let svc = Git;
    let ctx = env.i1(&["git:read"]);
    let args = g::WatchRequest {
        folder: ".".into(),
        interval_ms: Some(10),
    }
    .encode_to_vec();
    let Ok(h7_services_api::rt::Dispatched::Stream(mut items)) = svc.dispatch(&ctx, "watch", &args)
    else {
        panic!("watch is a stream");
    };
    let first = g::WatchReply::decode(items.next().await.unwrap().unwrap().as_slice()).unwrap();
    assert_eq!(first.status.unwrap().untracked, 0);
    std::fs::write(env.root().join("b.txt"), "x").unwrap();
    let next = tokio::time::timeout(std::time::Duration::from_secs(20), items.next())
        .await
        .unwrap();
    let next = g::WatchReply::decode(next.unwrap().unwrap().as_slice()).unwrap();
    assert_eq!(next.status.unwrap().untracked, 1);
}

#[tokio::test]
async fn adds_lists_and_removes_a_worktree() {
    if !have_git() {
        return;
    }
    let env = TestEnv::new();
    repo(&env, true);
    let svc = Git;
    let ctx = env.i0(&["git:read", "git:write"]);
    let add = g::AddWorktreeRequest {
        folder: ".".into(),
        branch: "feat".into(),
        path: "wt".into(),
        from: Some("main".into()),
    };
    let added: g::AddWorktreeReply = call(&svc, &ctx, "add_worktree", add).await.unwrap();
    let tree = added.worktree.unwrap();
    assert_eq!(tree.branch.as_deref(), Some("feat"));
    assert!(tree.head.is_some());
    assert!(env.root().join("wt").is_dir());

    let list: g::WorktreesReply = call(
        &svc,
        &ctx,
        "worktrees",
        g::WorktreesRequest { folder: ".".into() },
    )
    .await
    .unwrap();
    assert_eq!(list.worktrees.len(), 2);

    // A worktree inside a git folder could put files in .git/hooks.
    let into_git = g::AddWorktreeRequest {
        folder: ".".into(),
        branch: "x".into(),
        path: ".git/x".into(),
        from: None,
    };
    assert_eq!(
        call::<g::AddWorktreeReply>(&svc, &ctx, "add_worktree", into_git)
            .await
            .unwrap_err()
            .code,
        "h7/bad_argument"
    );
    // A revision that is an option.
    let option = g::AddWorktreeRequest {
        folder: ".".into(),
        branch: "y".into(),
        path: "wt2".into(),
        from: Some("--orphan".into()),
    };
    assert_eq!(
        call::<g::AddWorktreeReply>(&svc, &ctx, "add_worktree", option)
            .await
            .unwrap_err()
            .code,
        "h7/bad_argument"
    );
    // A branch that already exists: the schema says a new branch.
    let again = g::AddWorktreeRequest {
        folder: ".".into(),
        branch: "feat".into(),
        path: "wt3".into(),
        from: None,
    };
    assert_eq!(
        call::<g::AddWorktreeReply>(&svc, &ctx, "add_worktree", again)
            .await
            .unwrap_err()
            .code,
        "h7/git_failed"
    );

    let remove = g::RemoveWorktreeRequest {
        folder: ".".into(),
        path: "wt".into(),
    };
    let removed: g::RemoveWorktreeReply =
        call(&svc, &ctx, "remove_worktree", remove).await.unwrap();
    assert!(removed.removed);
    assert!(!env.root().join("wt").exists());
    let pruned: g::PruneWorktreesReply = call(
        &svc,
        &ctx,
        "prune_worktrees",
        g::PruneWorktreesRequest { folder: ".".into() },
    )
    .await
    .unwrap();
    assert!(pruned.pruned);

    let delete = |branch: &str| g::DeleteBranchRequest {
        folder: ".".into(),
        branch: branch.into(),
        force: false,
    };
    let deleted: g::DeleteBranchReply = call(&svc, &ctx, "delete_branch", delete("feat"))
        .await
        .unwrap();
    assert!(deleted.deleted);
    // Gone already: false, not an error (0.5 kept this).
    let again: g::DeleteBranchReply = call(&svc, &ctx, "delete_branch", delete("feat"))
        .await
        .unwrap();
    assert!(!again.deleted);
    for bad in ["", "-D", "a..b", "a b", "x@{1}", "a~1"] {
        let err = call::<g::DeleteBranchReply>(&svc, &ctx, "delete_branch", delete(bad))
            .await
            .unwrap_err();
        assert_eq!(err.code, "h7/bad_argument", "{bad:?}");
    }
}

#[tokio::test]
async fn fetch_takes_only_a_named_remote() {
    if !have_git() {
        return;
    }
    let env = TestEnv::new();
    repo(&env, true);
    let svc = Git;
    let ctx = env.i0(&["git:write"]);
    // A URL is not a remote: it would fetch from anywhere with the user's credential helpers.
    for remote in ["https://example.invalid/r.git", "--upload-pack=x", "origin"] {
        let req = g::FetchRequest {
            folder: ".".into(),
            remote: Some(remote.into()),
        };
        assert_eq!(
            call::<g::FetchReply>(&svc, &ctx, "fetch", req)
                .await
                .unwrap_err()
                .code,
            "h7/bad_argument",
            "{remote}"
        );
    }
    // No remotes at all: fetching all of them is nothing to do.
    let all: g::FetchReply = call(
        &svc,
        &ctx,
        "fetch",
        g::FetchRequest {
            folder: ".".into(),
            remote: None,
        },
    )
    .await
    .unwrap();
    assert!(all.fetched);

    // A remote the repository names is fetched.
    let up = env.dir.path().join("up");
    std::fs::create_dir_all(&up).unwrap();
    git_here(&up, &["init", "-q", "-b", "main"]);
    git_here(&up, &["commit", "-q", "--allow-empty", "-m", "up"]);
    let up_url = up.to_string_lossy().replace('\\', "/");
    git_here(&env.root(), &["remote", "add", "up", &up_url]);
    let named: g::FetchReply = call(
        &svc,
        &ctx,
        "fetch",
        g::FetchRequest {
            folder: ".".into(),
            remote: Some("up".into()),
        },
    )
    .await
    .unwrap();
    assert!(named.fetched);
    git_here(
        &env.root(),
        &["rev-parse", "--verify", "--quiet", "refs/remotes/up/main"],
    );
}

/// `path` as a POSIX shell word, for hook and filter commands (git runs
/// them with `sh`, Git for Windows' too).
fn sh_path(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\\', "/"))
}

/// A marker-writing hook named `name` in `root`'s own hooks folder.
fn hook(root: &Path, name: &str, marker: &Path) {
    let file = root.join(".git").join("hooks").join(name);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, format!("#!/bin/sh\ntouch {}\n", sh_path(marker))).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

#[tokio::test]
async fn no_hook_runs() {
    if !have_git() {
        return;
    }
    let env = TestEnv::new();
    repo(&env, true);
    let marker = env.dir.path().join("hook-ran");
    for name in ["post-checkout", "reference-transaction", "pre-auto-gc"] {
        hook(&env.root(), name, &marker);
    }
    // The hook works when git is run plainly, so its absence below means
    // the service turned it off.
    git_here(&env.root(), &["branch", "probe"]);
    assert!(marker.exists(), "the test hook did not run under plain git");
    std::fs::remove_file(&marker).unwrap();

    let svc = Git;
    let ctx = env.i0(&["git:read", "git:write"]);
    let add = g::AddWorktreeRequest {
        folder: ".".into(),
        branch: "feat".into(),
        path: "wt".into(),
        from: None,
    };
    call::<g::AddWorktreeReply>(&svc, &ctx, "add_worktree", add)
        .await
        .unwrap();
    let remove = g::RemoveWorktreeRequest {
        folder: ".".into(),
        path: "wt".into(),
    };
    call::<g::RemoveWorktreeReply>(&svc, &ctx, "remove_worktree", remove)
        .await
        .unwrap();
    let delete = g::DeleteBranchRequest {
        folder: ".".into(),
        branch: "feat".into(),
        force: true,
    };
    let deleted: g::DeleteBranchReply = call(&svc, &ctx, "delete_branch", delete).await.unwrap();
    assert!(deleted.deleted);
    assert!(!marker.exists(), "a repository hook ran");
}

/// The I1 attack: no `.git` part anywhere, only plain files an I1 caller
/// may write. `sub` is laid out as a bare repository whose config points
/// its work tree at `wt` and sets a clean filter; `status` in `sub` would
/// refresh the index and run the filter. git must refuse `sub` instead.
#[tokio::test]
async fn a_bare_repository_laid_out_by_the_caller_runs_nothing() {
    if !have_git() {
        return;
    }
    let env = TestEnv::new();
    let root = env.root();
    let marker = env.dir.path().join("filter-ran");
    let git_dir = |args: &[&str]| {
        let mut all = vec!["--git-dir=sub", "--work-tree=wt"];
        all.extend_from_slice(args);
        git_here(&root, &all);
    };
    git_here(&root, &["init", "-q", "--bare", "sub"]);
    std::fs::create_dir_all(root.join("wt")).unwrap();
    std::fs::write(root.join("wt").join("a.txt"), "one").unwrap();
    std::fs::write(root.join("wt").join(".gitattributes"), "* filter=x\n").unwrap();
    git_dir(&["add", "a.txt", ".gitattributes"]);
    git_dir(&["config", "core.bare", "false"]);
    git_dir(&["config", "core.worktree", "../wt"]);
    git_dir(&[
        "config",
        "filter.x.clean",
        &format!("touch {} && cat", sh_path(&marker)),
    ]);
    std::fs::write(root.join("wt").join("a.txt"), "two").unwrap();
    assert!(!marker.exists());

    let svc = Git;
    let ctx = env.i1(&["git:read"]);
    let r: g::StatusReply = call(
        &svc,
        &ctx,
        "status",
        g::StatusRequest {
            folder: "sub".into(),
        },
    )
    .await
    .unwrap();
    assert!(r.status.is_none(), "{r:?}");
    let err = call::<g::WorktreesReply>(
        &svc,
        &ctx,
        "worktrees",
        g::WorktreesRequest {
            folder: "sub".into(),
        },
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, "h7/git_not_repo");
    assert!(!marker.exists(), "the caller's filter driver ran");
}

#[test]
fn paths_name_every_folder_a_call_touches() {
    use h7_warden::{PathAccess, Paths};
    let svc = Git;
    let status = g::StatusRequest {
        folder: "src".into(),
    }
    .encode_to_vec();
    assert_eq!(
        svc.paths("status", &status),
        Paths::Listed(vec![PathAccess::read("src")])
    );
    let add = g::AddWorktreeRequest {
        folder: ".".into(),
        branch: "b".into(),
        path: "wt".into(),
        from: None,
    }
    .encode_to_vec();
    assert_eq!(
        svc.paths("add_worktree", &add),
        Paths::Listed(vec![PathAccess::write("."), PathAccess::write("wt")])
    );
    let fetch = g::FetchRequest {
        folder: ".".into(),
        remote: None,
    }
    .encode_to_vec();
    assert_eq!(
        svc.paths("fetch", &fetch),
        Paths::Listed(vec![PathAccess::write(".")])
    );
    assert_eq!(svc.paths("status", &[0xff, 0xff]), Paths::Unknown);
    assert_eq!(svc.paths("nope", &status), Paths::Unknown);
}
