#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};

use h7_kernel::WorkspaceRef;
use h7_services_api::pb::workspace as w;
use h7_services_host::testing::{TestEnv, unary};
use h7_services_host::{CallCtx, Hosted};
use h7_svc_workspace::{AddError, Workspace, WorkspaceBook, inside};
use h7_warden::{PathAccess, Paths, Workspaces};
use prost::Message;

async fn call<R: Message + Default>(
    svc: &Workspace,
    ctx: &CallCtx,
    method: &str,
    req: impl Message,
) -> Result<R, String> {
    unary(svc.dispatch(ctx, method, &req.encode_to_vec()))
        .await
        .map(|b| R::decode(b.as_slice()).unwrap())
        .map_err(|e| e.code)
}

fn repo(root: &Path, branch: &str) {
    std::fs::create_dir_all(root.join(".git")).unwrap();
    std::fs::write(
        root.join(".git/HEAD"),
        format!("ref: refs/heads/{branch}\n"),
    )
    .unwrap();
    std::fs::create_dir_all(root.join("src/deep")).unwrap();
}

fn text(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

fn service(env: &TestEnv) -> Workspace {
    Workspace::new(WorkspaceBook::open(&env.home(), "you", "laptop").unwrap())
}

async fn describe(svc: &Workspace, ctx: &CallCtx, path: &str) -> Option<w::Folder> {
    let r: w::DescribeReply = call(
        svc,
        ctx,
        "describe",
        w::DescribeRequest { path: path.into() },
    )
    .await
    .unwrap();
    r.folder
}

async fn find_up(svc: &Workspace, ctx: &CallCtx, dir: &str, name: &str) -> Option<PathBuf> {
    let r: w::FindUpReply = call(
        svc,
        ctx,
        "find_up",
        w::FindUpRequest {
            dir: dir.into(),
            name: name.into(),
        },
    )
    .await
    .unwrap();
    r.path.map(PathBuf::from)
}

#[tokio::test]
async fn describes_a_folder_without_running_git() {
    let env = TestEnv::new();
    repo(&env.root(), "main");
    let book = WorkspaceBook::open(&env.home(), "you", "laptop").unwrap();
    book.add("proj", env.root()).unwrap();
    let svc = Workspace::new(book);
    let ctx = env.i1(&["workspace:read"]);
    let folder = describe(&svc, &ctx, "src/deep").await.unwrap();
    assert_eq!(folder.name, "deep");
    assert_eq!(folder.branch.as_deref(), Some("main"));
    assert_eq!(Path::new(folder.repo_root.as_deref().unwrap()), env.root());
    assert_eq!(folder.workspace.as_deref(), Some("ws://you/laptop/proj"));
    let found = find_up(&svc, &ctx, "src/deep", ".git").await;
    assert_eq!(found.unwrap(), env.root().join(".git"));
}

#[tokio::test]
async fn find_up_stays_in_the_jail_at_i1() {
    let env = TestEnv::new();
    std::fs::write(env.dir.path().join("marker"), "x").unwrap();
    let svc = service(&env);
    let ctx = env.i1(&["workspace:read"]);
    assert!(
        find_up(&svc, &ctx, ".", "marker").await.is_none(),
        "the marker is above the workspace folder"
    );
    let ctx = env.i0(&["workspace:read"]);
    let found = find_up(&svc, &ctx, &text(&env.root()), "marker").await;
    assert!(found.is_some(), "I0 walks past the workspace folder");
}

#[tokio::test]
async fn open_names_a_folder_and_the_book_persists() {
    let env = TestEnv::new();
    let other = env.dir.path().join("other");
    std::fs::create_dir_all(&other).unwrap();
    let book = WorkspaceBook::open(&env.home(), "you", "laptop").unwrap();
    let svc = Workspace::new(book.clone());
    let ctx = env.i0(&["workspace:open", "workspace:read"]);
    let open = |path: String, name: Option<&str>| w::OpenRequest {
        path,
        name: name.map(str::to_owned),
    };
    let r: w::OpenReply = call(&svc, &ctx, "open", open(text(&other), None))
        .await
        .unwrap();
    let info = r.workspace.unwrap();
    assert_eq!(info.handle, "ws://you/laptop/other");
    assert_eq!(
        Path::new(&info.root),
        std::fs::canonicalize(&other).unwrap()
    );
    let again: w::OpenReply = call(&svc, &ctx, "open", open(text(&other), Some("x")))
        .await
        .unwrap();
    assert_eq!(
        again.workspace.unwrap().name,
        "other",
        "a named folder keeps its name"
    );
    let err = call::<w::OpenReply>(&svc, &ctx, "open", open(text(&env.root()), Some("other")))
        .await
        .unwrap_err();
    assert_eq!(err, "h7/workspace_name_taken");
    let nope = env.dir.path().join("nope");
    let err = call::<w::OpenReply>(&svc, &ctx, "open", open(text(&nope), None))
        .await
        .unwrap_err();
    assert_eq!(err, "h7/workspace_not_a_folder");
    let file = env.dir.path().join("a-file");
    std::fs::write(&file, "x").unwrap();
    let err = call::<w::OpenReply>(&svc, &ctx, "open", open(text(&file), None))
        .await
        .unwrap_err();
    assert_eq!(err, "h7/workspace_not_a_folder");
    let err = call::<w::OpenReply>(&svc, &ctx, "open", open("other".into(), None))
        .await
        .unwrap_err();
    assert_eq!(err, "h7/bad_argument", "a relative path is refused");

    let reopened = WorkspaceBook::open(&env.home(), "you", "laptop").unwrap();
    let handle: WorkspaceRef = "ws://you/laptop/other".parse().unwrap();
    assert_eq!(
        reopened.root(&handle).unwrap(),
        std::fs::canonicalize(&other).unwrap()
    );
    assert!(
        reopened
            .root(&"ws://someone/laptop/other".parse().unwrap())
            .is_none()
    );
    let l: w::ListReply = call(&svc, &ctx, "list", w::ListRequest {}).await.unwrap();
    assert_eq!(l.workspaces.len(), 1);
    assert_eq!(l.workspaces[0].name, "other");
}

#[tokio::test]
async fn open_derives_a_valid_name() {
    let env = TestEnv::new();
    let spaced = env.dir.path().join("My Project");
    std::fs::create_dir_all(&spaced).unwrap();
    let svc = service(&env);
    let ctx = env.i0(&["workspace:open"]);
    let r: w::OpenReply = call(
        &svc,
        &ctx,
        "open",
        w::OpenRequest {
            path: text(&spaced),
            name: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(r.workspace.unwrap().handle, "ws://you/laptop/My-Project");
    let err = call::<w::OpenReply>(
        &svc,
        &ctx,
        "open",
        w::OpenRequest {
            path: text(&env.root()),
            name: Some("bad name".into()),
        },
    )
    .await
    .unwrap_err();
    assert_eq!(err, "h7/bad_argument");
}

#[test]
fn book_rules_and_lexical_inside() {
    let dir = tempfile::tempdir().unwrap();
    let book = WorkspaceBook::open(dir.path(), "you", "laptop").unwrap();
    assert!(matches!(
        book.add("bad name", dir.path().to_path_buf()),
        Err(AddError::BadName(_))
    ));
    assert!(inside(Path::new("/a/b/c"), Path::new("/a/b")));
    assert!(inside(Path::new("/a/b/../b/c"), Path::new("/a/b")));
    assert!(!inside(Path::new("/a/bc"), Path::new("/a/b")));
    assert!(!inside(Path::new("/a/b/../../x"), Path::new("/a/b")));
}

#[test]
fn the_book_is_the_wardens_workspaces() {
    let dir = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(dir.path()).unwrap();
    let book = WorkspaceBook::open(dir.path(), "you", "laptop").unwrap();
    book.add("proj", root.clone()).unwrap();
    let table: &dyn Workspaces = &*book;
    assert_eq!(
        table.root(&"ws://you/laptop/proj".parse().unwrap()),
        Some(root)
    );
    assert_eq!(table.root(&"ws://you/desk/proj".parse().unwrap()), None);
    assert_eq!(table.root(&"ws://you/laptop/nope".parse().unwrap()), None);
}

#[tokio::test]
async fn find_up_takes_one_plain_name() {
    let env = TestEnv::new();
    repo(&env.root(), "main");
    std::fs::write(env.root().join("src/package.json"), "{}").unwrap();
    let svc = service(&env);
    let ctx = env.i1(&["workspace:read"]);
    for name in [
        "", "..", ".", "a/b", "../x", "a\\b", "..\\x", "a:b", ".git:x", "C:", "C:x",
    ] {
        assert!(
            find_up(&svc, &ctx, "src/deep", name).await.is_none(),
            "{name:?} is not one plain name"
        );
    }
    let found = find_up(&svc, &ctx, "src/deep", "package.json").await;
    assert_eq!(found.unwrap(), env.root().join("src").join("package.json"));
    assert!(
        find_up(&svc, &ctx, "src/deep", "no-such-file")
            .await
            .is_none()
    );
}

#[tokio::test]
async fn find_up_does_not_climb_through_dotdot() {
    let env = TestEnv::new();
    // Not canonical: no `\\?\` prefix, whose `..` Windows takes as a name.
    let base = env.dir.path().to_path_buf();
    std::fs::create_dir_all(base.join("main/src")).unwrap();
    std::fs::create_dir_all(base.join("other/x")).unwrap();
    std::fs::write(base.join("main/src/package.json"), "{}").unwrap();
    let svc = service(&env);
    let ctx = env.i0(&["workspace:read"]);
    let dir = base
        .join("main")
        .join("src")
        .join("..")
        .join("other")
        .join("x");
    assert!(
        find_up(&svc, &ctx, &text(&dir), "package.json")
            .await
            .is_none()
    );
}

#[tokio::test]
async fn describe_follows_a_linked_worktree_inside_the_jail() {
    let env = TestEnv::new();
    let root = env.root();
    repo(&root, "main");
    let git_dir = root.join(".git").join("worktrees").join("l");
    std::fs::create_dir_all(&git_dir).unwrap();
    std::fs::write(git_dir.join("HEAD"), "ref: refs/heads/l\n").unwrap();
    std::fs::create_dir_all(root.join("linked")).unwrap();
    std::fs::write(
        root.join("linked").join(".git"),
        format!("gitdir: {}\n", git_dir.display()),
    )
    .unwrap();
    let svc = service(&env);
    let ctx = env.i1(&["workspace:read"]);
    let folder = describe(&svc, &ctx, "linked").await.unwrap();
    assert_eq!(
        Path::new(folder.repo_root.as_deref().unwrap()),
        root.join("linked")
    );
    assert_eq!(folder.branch.as_deref(), Some("l"));
}

#[tokio::test]
async fn a_git_file_pointing_outside_the_jail_is_not_read_at_i1() {
    let env = TestEnv::new();
    let outside = std::fs::canonicalize(env.dir.path())
        .unwrap()
        .join("elsewhere");
    repo(&outside, "secret");
    std::fs::write(
        env.root().join(".git"),
        format!("gitdir: {}\n", outside.join(".git").display()),
    )
    .unwrap();
    let svc = service(&env);
    let ctx = env.i1(&["workspace:read"]);
    let folder = describe(&svc, &ctx, ".").await.unwrap();
    assert_eq!(Path::new(folder.repo_root.as_deref().unwrap()), env.root());
    assert_eq!(folder.branch, None, "the git dir is outside the jail");
    let ctx = env.i0(&["workspace:read"]);
    let folder = describe(&svc, &ctx, &text(&env.root())).await.unwrap();
    assert_eq!(folder.branch.as_deref(), Some("secret"), "I0 follows it");
}

#[tokio::test]
async fn describe_a_file_or_missing_path_is_none() {
    let env = TestEnv::new();
    std::fs::create_dir_all(env.root().join(".git")).unwrap();
    std::fs::write(env.root().join(".git/HEAD"), "0123456789abcdef\n").unwrap();
    std::fs::write(env.root().join("f.txt"), "x").unwrap();
    let svc = service(&env);
    let ctx = env.i1(&["workspace:read"]);
    assert!(describe(&svc, &ctx, "f.txt").await.is_none());
    assert!(describe(&svc, &ctx, "missing").await.is_none());
    let folder = describe(&svc, &ctx, ".").await.unwrap();
    assert!(folder.repo_root.is_some());
    assert_eq!(folder.branch, None, "a detached HEAD has no branch");
    assert_eq!(folder.workspace, None, "the book names no folder");
}

#[tokio::test]
async fn describe_outside_the_jail_is_refused_at_i1() {
    let env = TestEnv::new();
    let svc = service(&env);
    let ctx = env.i1(&["workspace:read"]);
    let err = call::<w::DescribeReply>(
        &svc,
        &ctx,
        "describe",
        w::DescribeRequest {
            path: "../home".into(),
        },
    )
    .await
    .unwrap_err();
    assert_eq!(err, "h7/path_outside_workspace");
}

#[tokio::test]
async fn inside_needs_full_paths() {
    let env = TestEnv::new();
    let svc = service(&env);
    let ctx = env.i1(&["workspace:read"]);
    // By text only: the folder need not exist, and is not canonical.
    let root = env.dir.path().join("proj");
    let ask = |a: String, b: String| w::InsideRequest { a, b };
    let err = call::<w::InsideReply>(&svc, &ctx, "inside", ask("a".into(), text(&root)))
        .await
        .unwrap_err();
    assert_eq!(err, "h7/bad_argument");
    let err = call::<w::InsideReply>(&svc, &ctx, "inside", ask(text(&root), "b".into()))
        .await
        .unwrap_err();
    assert_eq!(err, "h7/bad_argument");
    let r: w::InsideReply = call(
        &svc,
        &ctx,
        "inside",
        ask(text(&root.join("src").join("x")), text(&root)),
    )
    .await
    .unwrap();
    assert!(r.inside);
    let sibling = format!("{}-other", text(&root));
    let r: w::InsideReply = call(&svc, &ctx, "inside", ask(sibling, text(&root)))
        .await
        .unwrap();
    assert!(!r.inside);
    let up = root.join("..").join("x");
    let r: w::InsideReply = call(&svc, &ctx, "inside", ask(text(&up), text(&root)))
        .await
        .unwrap();
    assert!(!r.inside);
}

#[test]
fn paths_hook() {
    let env = TestEnv::new();
    let svc = service(&env);
    let args = w::DescribeRequest { path: "src".into() }.encode_to_vec();
    assert_eq!(
        svc.paths("describe", &args),
        Paths::Listed(vec![PathAccess::read("src")])
    );
    let args = w::FindUpRequest {
        dir: "a".into(),
        name: ".git".into(),
    }
    .encode_to_vec();
    assert_eq!(
        svc.paths("find_up", &args),
        Paths::Listed(vec![PathAccess::read("a")])
    );
    assert_eq!(svc.paths("describe", &[0xff, 0xff, 0xff]), Paths::Unknown);
    for method in ["list", "open", "inside"] {
        assert_eq!(svc.paths(method, &[]), Paths::None);
    }
    assert_eq!(svc.key(), "workspace");
}
