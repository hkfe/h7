#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_identity::Level;
use h7_services_api::pb::files as f;
use h7_services_host::Hosted;
use h7_services_host::testing::{TestEnv, unary};
use h7_svc_files::{Files, MAX_READ};
use h7_warden::{Paths, Taint};
use prost::Message;

async fn call<R: Message + Default>(
    svc: &Files,
    ctx: &h7_services_host::CallCtx,
    method: &str,
    req: impl Message,
) -> Result<R, String> {
    unary(svc.dispatch(ctx, method, &req.encode_to_vec()))
        .await
        .map(|b| R::decode(b.as_slice()).unwrap())
        .map_err(|e| e.code)
}

fn write_req(path: &str, content: &[u8], create_dirs: bool) -> f::WriteRequest {
    f::WriteRequest {
        path: path.into(),
        content: content.to_vec(),
        create_dirs,
    }
}

#[tokio::test]
async fn reads_inside_the_workspace() {
    let env = TestEnv::new();
    std::fs::create_dir_all(env.root().join("src")).unwrap();
    std::fs::write(env.root().join("src/a.rs"), "fn main() {}").unwrap();
    let ctx = env.i1(&["files:read"]);
    let svc = Files::default();
    let r: f::ReadTextReply = call(
        &svc,
        &ctx,
        "read_text",
        f::ReadTextRequest {
            path: "src/a.rs".into(),
        },
    )
    .await
    .unwrap();
    assert_eq!(r.text, "fn main() {}");
    let r: f::ReadReply = call(
        &svc,
        &ctx,
        "read",
        f::ReadRequest {
            path: "src/a.rs".into(),
            max_bytes: Some(2),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        (r.content.as_slice(), r.truncated, r.size),
        (&b"fn"[..], true, 12)
    );
    let e: f::ExistsReply = call(
        &svc,
        &ctx,
        "exists",
        f::ExistsRequest { path: "src".into() },
    )
    .await
    .unwrap();
    assert!(e.exists && e.dir);
    let l: f::ListReply = call(&svc, &ctx, "list", f::ListRequest { dir: ".".into() })
        .await
        .unwrap();
    assert_eq!(
        l.entries
            .iter()
            .map(|e| e.name.as_str())
            .collect::<Vec<_>>(),
        ["src"]
    );
    let s: f::StatReply = call(
        &svc,
        &ctx,
        "stat",
        f::StatRequest {
            path: "nope".into(),
        },
    )
    .await
    .unwrap();
    assert!(s.entry.is_none());
    let s: f::StatReply = call(
        &svc,
        &ctx,
        "stat",
        f::StatRequest {
            path: "src/a.rs".into(),
        },
    )
    .await
    .unwrap();
    let entry = s.entry.unwrap();
    assert_eq!(
        (entry.name.as_str(), entry.dir, entry.size),
        ("a.rs", false, 12)
    );
    assert!(entry.modified_ms > 0);
}

#[tokio::test]
async fn the_jail_holds_at_i1() {
    let env = TestEnv::new();
    std::fs::write(env.dir.path().join("secret.txt"), "x").unwrap();
    let svc = Files::default();
    let ctx = env.i1(&["files:read", "files:write"]);
    let outside = env
        .dir
        .path()
        .join("secret.txt")
        .to_string_lossy()
        .into_owned();
    for path in ["../secret.txt", outside.as_str()] {
        let err = call::<f::ReadReply>(
            &svc,
            &ctx,
            "read",
            f::ReadRequest {
                path: path.into(),
                max_bytes: None,
            },
        )
        .await
        .unwrap_err();
        assert_eq!(err, "h7/path_outside_workspace", "{path}");
    }
    let err = call::<f::WriteReply>(&svc, &ctx, "write", write_req("../evil", b"x", false))
        .await
        .unwrap_err();
    assert_eq!(err, "h7/path_outside_workspace");
    assert!(!env.dir.path().join("evil").exists());
    let ro = env.ctx("thread/t1", env.limits(Level::I1, &["*"], true));
    let err = call::<f::WriteReply>(&svc, &ro, "write", write_req("a", b"x", false))
        .await
        .unwrap_err();
    assert_eq!(err, "h7/read_only");
    assert!(!env.root().join("a").exists());
}

#[tokio::test]
async fn writes_and_removes() {
    let env = TestEnv::new();
    let svc = Files::default();
    let ctx = env.i1(&["files:read", "files:write"]);
    let w: f::WriteReply = call(
        &svc,
        &ctx,
        "write",
        write_req("deep/er/b.txt", b"hello", true),
    )
    .await
    .unwrap();
    assert_eq!(w.size, 5);
    assert_eq!(
        std::fs::read_to_string(env.root().join("deep/er/b.txt")).unwrap(),
        "hello"
    );
    let w: f::WriteReply = call(
        &svc,
        &ctx,
        "write",
        write_req("deep/er/b.txt", b"hi", false),
    )
    .await
    .unwrap();
    assert_eq!(w.size, 2);
    assert_eq!(
        std::fs::read_to_string(env.root().join("deep/er/b.txt")).unwrap(),
        "hi"
    );
    let err = call::<f::WriteReply>(&svc, &ctx, "write", write_req("deep", b"x", false))
        .await
        .unwrap_err();
    assert_eq!(err, "h7/files_is_dir");
    let err = call::<f::RemoveReply>(
        &svc,
        &ctx,
        "remove",
        f::RemoveRequest {
            path: "deep".into(),
        },
    )
    .await
    .unwrap_err();
    assert_eq!(err, "h7/files_is_dir");
    let r: f::RemoveReply = call(
        &svc,
        &ctx,
        "remove",
        f::RemoveRequest {
            path: "deep/er/b.txt".into(),
        },
    )
    .await
    .unwrap();
    assert!(r.removed);
    assert!(!env.root().join("deep/er/b.txt").exists());
    let r: f::RemoveReply = call(
        &svc,
        &ctx,
        "remove",
        f::RemoveRequest {
            path: "deep/er/b.txt".into(),
        },
    )
    .await
    .unwrap();
    assert!(!r.removed);
}

#[tokio::test]
async fn coded_failures() {
    let env = TestEnv::new();
    std::fs::write(env.root().join("bin"), [0xff, 0xfe, 0x00]).unwrap();
    let svc = Files::default();
    let ctx = env.i1(&["files:read"]);
    assert_eq!(
        call::<f::ReadReply>(
            &svc,
            &ctx,
            "read",
            f::ReadRequest {
                path: "missing".into(),
                max_bytes: None
            }
        )
        .await
        .unwrap_err(),
        "h7/files_not_found"
    );
    assert_eq!(
        call::<f::ReadTextReply>(
            &svc,
            &ctx,
            "read_text",
            f::ReadTextRequest {
                path: "missing".into()
            }
        )
        .await
        .unwrap_err(),
        "h7/files_not_found"
    );
    assert_eq!(
        call::<f::ReadTextReply>(
            &svc,
            &ctx,
            "read_text",
            f::ReadTextRequest { path: "bin".into() }
        )
        .await
        .unwrap_err(),
        "h7/files_not_text"
    );
    assert_eq!(
        call::<f::ReadReply>(
            &svc,
            &ctx,
            "read",
            f::ReadRequest {
                path: ".".into(),
                max_bytes: None
            }
        )
        .await
        .unwrap_err(),
        "h7/files_is_dir"
    );
    assert_eq!(
        call::<f::ReadTextReply>(
            &svc,
            &ctx,
            "read_text",
            f::ReadTextRequest { path: ".".into() }
        )
        .await
        .unwrap_err(),
        "h7/files_is_dir"
    );
    // The bytes of a binary file still read.
    let r: f::ReadReply = call(
        &svc,
        &ctx,
        "read",
        f::ReadRequest {
            path: "bin".into(),
            max_bytes: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        (r.content, r.truncated, r.size),
        (vec![0xff, 0xfe, 0x00], false, 3)
    );
    let e: f::ExistsReply = call(
        &svc,
        &ctx,
        "exists",
        f::ExistsRequest {
            path: "missing".into(),
        },
    )
    .await
    .unwrap();
    assert!(!e.exists && !e.dir);
}

#[test]
fn the_gate_sees_each_calls_path() {
    let svc = Files::default();
    let read = f::ReadRequest {
        path: "src/a.rs".into(),
        max_bytes: None,
    }
    .encode_to_vec();
    match svc.paths("read", &read) {
        Paths::Listed(list) => assert!(list.len() == 1 && !list[0].write),
        other => panic!("{other:?}"),
    }
    let write = write_req("x", b"", false).encode_to_vec();
    assert!(matches!(svc.paths("write", &write), Paths::Listed(ref l) if l[0].write));
    let remove = f::RemoveRequest { path: "x".into() }.encode_to_vec();
    assert!(matches!(svc.paths("remove", &remove), Paths::Listed(ref l) if l[0].write));
    let list = f::ListRequest { dir: "src".into() }.encode_to_vec();
    assert!(matches!(svc.paths("list", &list), Paths::Listed(ref l) if !l[0].write));
    assert!(matches!(svc.paths("read", &[0xff, 0xff]), Paths::Unknown));
    assert!(matches!(svc.paths("nope", &read), Paths::Unknown));
    assert_eq!(svc.key(), "files");
}

#[tokio::test]
async fn protected_names_are_not_written_at_i1() {
    let env = TestEnv::new();
    std::fs::write(env.root().join(".mcp.json"), "{}").unwrap();
    let svc = Files::default();
    let ctx = env.i1(&["files:read", "files:write"]);
    for path in [
        ".git/config",
        ".git/hooks/pre-commit",
        ".GIT/config",
        ".git./config",
        ".claude/settings.local.json",
        "sub/.claude/settings.json",
        ".mcp.json",
        ".claude.json",
        ".codex/config.toml",
        ".h7/x",
        ".config/git/config",
    ] {
        let err = call::<f::WriteReply>(&svc, &ctx, "write", write_req(path, b"x", true))
            .await
            .unwrap_err();
        assert_eq!(err, "h7/read_only", "write {path}");
        let err =
            call::<f::RemoveReply>(&svc, &ctx, "remove", f::RemoveRequest { path: path.into() })
                .await
                .unwrap_err();
        assert_eq!(err, "h7/read_only", "remove {path}");
    }
    for made in [".git", ".claude", "sub", ".h7", ".config", ".codex"] {
        assert!(!env.root().join(made).exists(), "{made}");
    }
    assert_eq!(
        std::fs::read_to_string(env.root().join(".mcp.json")).unwrap(),
        "{}"
    );
    for path in [".gitignore", "git/x", ".config/x"] {
        call::<f::WriteReply>(&svc, &ctx, "write", write_req(path, b"x", true))
            .await
            .unwrap();
    }
    let r: f::ReadTextReply = call(
        &svc,
        &ctx,
        "read_text",
        f::ReadTextRequest {
            path: ".mcp.json".into(),
        },
    )
    .await
    .unwrap();
    assert_eq!(r.text, "{}");
    let i0 = env.i0(&["files:read", "files:write"]);
    call::<f::WriteReply>(&svc, &i0, "write", write_req(".git/x", b"x", true))
        .await
        .unwrap();
    assert!(env.root().join(".git/x").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn protected_names_are_not_written_through_a_link() {
    let env = TestEnv::new();
    std::fs::create_dir(env.root().join(".claude")).unwrap();
    std::os::unix::fs::symlink(env.root().join(".claude"), env.root().join("cfg")).unwrap();
    let svc = Files::default();
    let ctx = env.i1(&["files:read", "files:write"]);
    let err = call::<f::WriteReply>(
        &svc,
        &ctx,
        "write",
        write_req("cfg/settings.local.json", b"{}", false),
    )
    .await
    .unwrap_err();
    assert_eq!(err, "h7/read_only");
    assert!(!env.root().join(".claude/settings.local.json").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn remove_takes_a_link_not_its_target() {
    let env = TestEnv::new();
    std::fs::write(env.root().join("real.txt"), "keep").unwrap();
    std::fs::create_dir(env.root().join(".git")).unwrap();
    std::fs::write(env.root().join(".git/config"), "keep").unwrap();
    std::os::unix::fs::symlink(env.root().join("real.txt"), env.root().join("link")).unwrap();
    std::os::unix::fs::symlink(env.root().join(".git/config"), env.root().join("cfg")).unwrap();
    let svc = Files::default();
    let ctx = env.i1(&["files:write"]);
    for (link, target) in [("link", "real.txt"), ("cfg", ".git/config")] {
        let r: f::RemoveReply = call(&svc, &ctx, "remove", f::RemoveRequest { path: link.into() })
            .await
            .unwrap();
        assert!(r.removed, "{link}");
        assert!(
            std::fs::symlink_metadata(env.root().join(link)).is_err(),
            "{link}"
        );
        assert_eq!(
            std::fs::read_to_string(env.root().join(target)).unwrap(),
            "keep"
        );
    }
}

#[tokio::test]
async fn read_text_caps_at_max_read() {
    let env = TestEnv::new();
    let cap = usize::try_from(MAX_READ).unwrap();
    std::fs::write(env.root().join("edge"), vec![b'a'; cap]).unwrap();
    let svc = Files::default();
    let ctx = env.i1(&["files:read"]);
    let r: f::ReadTextReply = call(
        &svc,
        &ctx,
        "read_text",
        f::ReadTextRequest {
            path: "edge".into(),
        },
    )
    .await
    .unwrap();
    assert_eq!(r.text.len(), cap);
    drop(r);
    std::fs::write(env.root().join("edge"), vec![b'a'; cap + 1]).unwrap();
    let err = call::<f::ReadTextReply>(
        &svc,
        &ctx,
        "read_text",
        f::ReadTextRequest {
            path: "edge".into(),
        },
    )
    .await
    .unwrap_err();
    assert_eq!(err, "h7/files_too_large");
    for max_bytes in [None, Some(u64::MAX)] {
        let r: f::ReadReply = call(
            &svc,
            &ctx,
            "read",
            f::ReadRequest {
                path: "edge".into(),
                max_bytes,
            },
        )
        .await
        .unwrap();
        assert_eq!(
            (r.content.len(), r.truncated, r.size),
            (cap, true, MAX_READ + 1),
            "{max_bytes:?}"
        );
    }
}

#[tokio::test]
async fn list_gives_names_kinds_and_sizes() {
    let env = TestEnv::new();
    std::fs::write(env.root().join("b.txt"), "hello").unwrap();
    std::fs::create_dir(env.root().join("a")).unwrap();
    std::fs::write(env.root().join("B"), "").unwrap();
    let svc = Files::default();
    let ctx = env.i1(&["files:read"]);
    let l: f::ListReply = call(&svc, &ctx, "list", f::ListRequest { dir: ".".into() })
        .await
        .unwrap();
    let got: Vec<(&str, bool, u64)> = l
        .entries
        .iter()
        .map(|e| (e.name.as_str(), e.dir, e.size))
        .collect();
    assert_eq!(got, [("B", false, 0), ("a", true, 0), ("b.txt", false, 5)]);
    assert_eq!(
        call::<f::ListReply>(
            &svc,
            &ctx,
            "list",
            f::ListRequest {
                dir: "b.txt".into()
            }
        )
        .await
        .unwrap_err(),
        "h7/files_io"
    );
    assert_eq!(
        call::<f::ListReply>(&svc, &ctx, "list", f::ListRequest { dir: "nope".into() })
            .await
            .unwrap_err(),
        "h7/files_not_found"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn list_does_not_follow_links() {
    let env = TestEnv::new();
    std::fs::create_dir(env.root().join("real")).unwrap();
    std::os::unix::fs::symlink(env.root().join("real"), env.root().join("out")).unwrap();
    let svc = Files::default();
    let ctx = env.i1(&["files:read"]);
    let l: f::ListReply = call(&svc, &ctx, "list", f::ListRequest { dir: ".".into() })
        .await
        .unwrap();
    let got: Vec<(&str, bool)> = l.entries.iter().map(|e| (e.name.as_str(), e.dir)).collect();
    assert_eq!(got, [("out", false), ("real", true)]);
}

#[cfg(unix)]
#[tokio::test]
async fn write_keeps_a_replaced_files_mode() {
    use std::os::unix::fs::PermissionsExt;
    let env = TestEnv::new();
    let script = env.root().join("run.sh");
    std::fs::write(&script, "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let svc = Files::default();
    let ctx = env.i1(&["files:write"]);
    call::<f::WriteReply>(
        &svc,
        &ctx,
        "write",
        write_req("run.sh", b"#!/bin/sh\necho hi\n", false),
    )
    .await
    .unwrap();
    assert_eq!(
        std::fs::metadata(&script).unwrap().permissions().mode() & 0o777,
        0o755
    );
    assert_eq!(
        std::fs::read_to_string(&script).unwrap(),
        "#!/bin/sh\necho hi\n"
    );
    call::<f::WriteReply>(&svc, &ctx, "write", write_req("new.txt", b"x", false))
        .await
        .unwrap();
    assert_eq!(
        std::fs::metadata(env.root().join("new.txt"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn read_refuses_a_fifo_without_waiting() {
    let env = TestEnv::new();
    let fifo = env.root().join("pipe");
    let made = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .unwrap();
    assert!(made.success());
    let svc = Files::default();
    let ctx = env.i1(&["files:read"]);
    let wait = std::time::Duration::from_secs(5);
    let err = tokio::time::timeout(
        wait,
        call::<f::ReadReply>(
            &svc,
            &ctx,
            "read",
            f::ReadRequest {
                path: "pipe".into(),
                max_bytes: None,
            },
        ),
    )
    .await
    .unwrap()
    .unwrap_err();
    assert_eq!(err, "h7/files_io");
    let err = tokio::time::timeout(
        wait,
        call::<f::ReadTextReply>(
            &svc,
            &ctx,
            "read_text",
            f::ReadTextRequest {
                path: "pipe".into(),
            },
        ),
    )
    .await
    .unwrap()
    .unwrap_err();
    assert_eq!(err, "h7/files_io");
}

#[tokio::test]
async fn write_without_create_dirs_into_a_missing_folder_is_files_io() {
    let env = TestEnv::new();
    let svc = Files::default();
    let ctx = env.i1(&["files:write"]);
    let err = call::<f::WriteReply>(&svc, &ctx, "write", write_req("a/b/c.txt", b"x", false))
        .await
        .unwrap_err();
    assert_eq!(err, "h7/files_io");
    assert!(!env.root().join("a").exists());
}

#[tokio::test]
async fn i0_outside_path_is_tainted() {
    let env = TestEnv::new();
    let outside = env.dir.path().join("note.txt");
    std::fs::write(&outside, "out").unwrap();
    let svc = Files::default();
    let ctx = env.i0(&["files:read"]);
    assert!(!ctx.taint().contains(Taint::OUTSIDE_WORKSPACE));
    let r: f::ReadTextReply = call(
        &svc,
        &ctx,
        "read_text",
        f::ReadTextRequest {
            path: outside.to_string_lossy().into_owned(),
        },
    )
    .await
    .unwrap();
    assert_eq!(r.text, "out");
    assert!(ctx.taint().contains(Taint::OUTSIDE_WORKSPACE));
}

#[tokio::test]
async fn logins_are_not_read_or_written_and_their_folders_not_changed() {
    use h7_accounts::{AccountsFile, Around, FOLDERS, NewAccount, Provider, Shield};
    use std::path::Path;
    let env = TestEnv::new();
    // A home folder as the workspace: H7's own folder and a login are in it.
    let home = env.root().join("dot-h7");
    std::fs::create_dir(&home).unwrap();
    let file = AccountsFile::new(&home);
    let chosen = env.root().join("chosen");
    std::fs::create_dir(&chosen).unwrap();
    // As a person writes it: the test's folder is a `\\?\` path on Windows.
    let chosen = chosen.to_str().unwrap();
    let chosen = Path::new(chosen.strip_prefix(r"\\?\").unwrap_or(chosen));
    let add = |name, folder| {
        file.add(&NewAccount {
            backend: "claude",
            name,
            folder,
            main: None,
            around: Around::default(),
        })
        .unwrap()
    };
    let work = add("Work", None);
    add("Away", Some(chosen));
    let provider = Provider {
        backend: "claude".into(),
        login_files: vec!["login.json".into()],
        ..Provider::default()
    };
    let svc = Files::guarded(std::sync::Arc::new(Shield::new(&home, vec![provider])));
    let work = format!("dot-h7/{FOLDERS}/{}", work.id);
    for dir in [work.as_str(), "chosen"] {
        std::fs::write(env.root().join(dir).join("login.json"), "MARKER").unwrap();
        std::fs::write(env.root().join(dir).join("other.txt"), "plain").unwrap();
    }
    std::fs::write(env.root().join("free.txt"), "plain").unwrap();
    let tools = &["files:read", "files:write"];
    for ctx in [env.i0(tools), env.i1(tools)] {
        let jailed = ctx.runs_as() >= Level::I1;
        for dir in [work.as_str(), "chosen"] {
            let login = format!("{dir}/login.json");
            for path in [
                login.clone(),
                format!(
                    "{dir}/../{}/login.json",
                    Path::new(dir).file_name().unwrap().to_str().unwrap()
                ),
            ] {
                let read = call::<f::ReadReply>(
                    &svc,
                    &ctx,
                    "read",
                    f::ReadRequest {
                        path: path.clone(),
                        max_bytes: None,
                    },
                )
                .await;
                assert_eq!(read.unwrap_err(), "h7/account_login_protected", "{path}");
                let read = call::<f::ReadTextReply>(
                    &svc,
                    &ctx,
                    "read_text",
                    f::ReadTextRequest { path: path.clone() },
                )
                .await;
                assert_eq!(read.unwrap_err(), "h7/account_login_protected", "{path}");
                let write =
                    call::<f::WriteReply>(&svc, &ctx, "write", write_req(&path, b"x", false)).await;
                assert_eq!(write.unwrap_err(), "h7/account_login_protected", "{path}");
                let remove =
                    call::<f::RemoveReply>(&svc, &ctx, "remove", f::RemoveRequest { path }).await;
                assert_eq!(remove.unwrap_err(), "h7/account_login_protected");
            }
            assert_eq!(std::fs::read(env.root().join(&login)).unwrap(), b"MARKER");
            // Its other files may be read; only a thread with no jail writes them.
            let other = format!("{dir}/other.txt");
            let read = call::<f::ReadTextReply>(
                &svc,
                &ctx,
                "read_text",
                f::ReadTextRequest {
                    path: other.clone(),
                },
            )
            .await;
            assert!(read.is_ok());
            let write =
                call::<f::WriteReply>(&svc, &ctx, "write", write_req(&other, b"x", false)).await;
            assert_eq!(
                write.err().as_deref(),
                jailed.then_some("h7/read_only"),
                "{other}"
            );
        }
        if jailed {
            for path in [
                "dot-h7/accounts.toml",
                "dot-h7/clients.toml",
                "dot-h7/new.txt",
            ] {
                let write =
                    call::<f::WriteReply>(&svc, &ctx, "write", write_req(path, b"x", false)).await;
                assert_eq!(write.unwrap_err(), "h7/read_only", "{path}");
            }
        }
        call::<f::WriteReply>(&svc, &ctx, "write", write_req("free.txt", b"x", false))
            .await
            .unwrap();
    }
}
