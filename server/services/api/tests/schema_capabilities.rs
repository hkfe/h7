#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_services_api::{pb, registry, rt};

fn method(key: &str, name: &str) -> &'static rt::MethodInfo {
    registry::method(key, name).unwrap_or_else(|| panic!("{key}.{name} missing"))
}

#[test]
fn file_calls_name_their_workspace_access() {
    for read in ["read", "read_text", "exists", "list", "stat"] {
        let m = method("files", read);
        assert_eq!(m.requires.tool, "files:read", "{read}");
        assert!(
            matches!(m.requires.workspace, rt::Workspace::Read),
            "{read}"
        );
    }
    for write in ["write", "remove"] {
        let m = method("files", write);
        assert_eq!(m.requires.tool, "files:write", "{write}");
        assert!(
            matches!(m.requires.workspace, rt::Workspace::Write),
            "{write}"
        );
    }
}

#[test]
fn workspace_open_is_for_trusted_callers_only() {
    let open = method("workspace", "open");
    assert!(matches!(open.requires.isolation, rt::Isolation::I0));
    assert!(matches!(
        method("workspace", "describe").requires.workspace,
        rt::Workspace::Read
    ));
    let inside = method("workspace", "inside");
    assert_eq!(inside.requires.tool, "workspace:read");
    assert!(matches!(inside.requires.workspace, rt::Workspace::None));
    let list = method("workspace", "list");
    assert_eq!(list.requires.tool, "workspace:read");
    assert!(
        matches!(list.requires.isolation, rt::Isolation::I0),
        "every workspace root lies outside an I1 folder jail"
    );
}

#[test]
fn git_reads_watch_and_writes() {
    assert!(method("git", "watch").stream);
    assert_eq!(method("git", "status").requires.tool, "git:read");
    for w in [
        "add_worktree",
        "remove_worktree",
        "prune_worktrees",
        "delete_branch",
        "fetch",
    ] {
        let m = method("git", w);
        assert_eq!(m.requires.tool, "git:write", "{w}");
        assert!(matches!(m.requires.workspace, rt::Workspace::Write), "{w}");
    }
}

#[test]
fn git_calls_that_run_repo_configured_programs_are_trusted_only() {
    // add_worktree checks files out (smudge filters); fetch runs credential
    // helpers and ssh. The repository's config can name any program.
    for w in ["add_worktree", "fetch"] {
        assert!(
            matches!(method("git", w).requires.isolation, rt::Isolation::I0),
            "git.{w} runs programs the repository's config names"
        );
    }
}

#[test]
fn exec_and_net() {
    let run = method("exec", "run");
    assert_eq!(run.requires.tool, "exec:run");
    assert!(matches!(run.requires.workspace, rt::Workspace::Write));
    assert!(
        matches!(run.requires.isolation, rt::Isolation::I0),
        "a program escapes the I1 folder jail"
    );
    let has = method("exec", "has");
    assert_eq!(has.requires.tool, "exec:run");
    assert!(matches!(has.requires.isolation, rt::Isolation::I0));
    let req = method("net", "request");
    assert_eq!(req.requires.tool, "net:request");
    assert!(matches!(req.requires.workspace, rt::Workspace::None));
    assert!(matches!(req.requires.isolation, rt::Isolation::I4));
}

#[test]
fn declared_errors_and_types() {
    for code in [
        "h7/files_not_found",
        "h7/files_is_dir",
        "h7/files_not_text",
        "h7/files_too_large",
        "h7/files_io",
        "h7/workspace_not_a_folder",
        "h7/workspace_name_taken",
        "h7/git_failed",
        "h7/git_not_repo",
        "h7/git_missing",
        "h7/exec_not_allowed",
        "h7/exec_not_found",
        "h7/exec_timed_out",
        "h7/net_host_not_allowed",
        "h7/net_private_address",
        "h7/net_bad_url",
        "h7/net_failed",
    ] {
        let e = registry::error(code).unwrap_or_else(|| panic!("{code} missing"));
        // `next` is shown as written: a brace would reach the user literally.
        assert!(!e.next.contains('{'), "{code} next: {}", e.next);
    }
    let e = pb::files::DirEntry {
        name: "a".into(),
        dir: false,
        size: 1,
        modified_ms: 2,
    };
    assert_eq!(e.size, 1);
    let s = pb::git::GitStatus {
        branch: Some("main".into()),
        ahead: 0,
        behind: 0,
        staged: 0,
        unstaged: 0,
        untracked: 0,
        conflicted: 0,
        detached: false,
    };
    assert!(!s.detached);
    let w = pb::git::Worktree {
        path: "/r".into(),
        branch: None,
        head: None,
        bare: true,
        locked: false,
    };
    assert!(w.head.is_none(), "a bare or unborn worktree has no head");
    let h = pb::net::Header {
        name: "accept".into(),
        value: "*/*".into(),
    };
    assert_eq!(h.name, "accept");
}
