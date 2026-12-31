#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_services_api::registry;
use h7_services_api::rt::{self, Isolation, Workspace};

fn method(key: &str, name: &str) -> &'static rt::MethodInfo {
    registry::method(key, name).unwrap_or_else(|| panic!("{key}.{name} missing"))
}

#[test]
fn capability_calls_need_their_tool_grant() {
    for (key, call, tool) in [
        ("files", "read", "files:read"),
        ("files", "read_text", "files:read"),
        ("files", "exists", "files:read"),
        ("files", "list", "files:read"),
        ("files", "stat", "files:read"),
        ("files", "write", "files:write"),
        ("files", "remove", "files:write"),
        ("workspace", "inside", "workspace:read"),
        ("workspace", "list", "workspace:read"),
        ("git", "status", "git:read"),
        ("git", "add_worktree", "git:write"),
        ("git", "remove_worktree", "git:write"),
        ("git", "prune_worktrees", "git:write"),
        ("git", "delete_branch", "git:write"),
        ("git", "fetch", "git:remote"),
        ("exec", "run", "exec:run"),
        ("exec", "has", "exec:run"),
        ("net", "request", "net:request"),
    ] {
        assert_eq!(method(key, call).requires.tool, tool, "{key}.{call}");
    }
}

#[test]
fn capability_calls_name_their_workspace_access() {
    for (key, call, workspace) in [
        ("files", "read", Workspace::Read),
        ("files", "read_text", Workspace::Read),
        ("files", "exists", Workspace::Read),
        ("files", "list", Workspace::Read),
        ("files", "stat", Workspace::Read),
        ("files", "write", Workspace::Write),
        ("files", "remove", Workspace::Write),
        ("workspace", "describe", Workspace::Read),
        ("workspace", "inside", Workspace::None),
        ("git", "add_worktree", Workspace::Write),
        ("git", "remove_worktree", Workspace::Write),
        ("git", "prune_worktrees", Workspace::Write),
        ("git", "delete_branch", Workspace::Write),
        ("git", "fetch", Workspace::Write),
        ("exec", "run", Workspace::Write),
        ("net", "request", Workspace::None),
    ] {
        assert_eq!(
            method(key, call).requires.workspace,
            workspace,
            "{key}.{call}"
        );
    }
}

#[test]
fn capability_calls_need_their_isolation_level() {
    for (key, call, isolation, why) in [
        (
            "workspace",
            "open",
            Isolation::I0,
            "it names any folder as a workspace",
        ),
        (
            "workspace",
            "list",
            Isolation::I0,
            "every workspace root lies outside an I1 folder jail",
        ),
        // add_worktree checks files out (smudge filters); fetch runs
        // credential helpers and ssh. The repository's config can name any
        // program.
        (
            "git",
            "add_worktree",
            Isolation::I0,
            "it runs programs the repository's config names",
        ),
        (
            "git",
            "fetch",
            Isolation::I0,
            "it runs programs the repository's config names",
        ),
        (
            "exec",
            "run",
            Isolation::I0,
            "a program escapes the I1 folder jail",
        ),
        (
            "exec",
            "has",
            Isolation::I0,
            "an I1 caller can never run a program, so it has no reason to probe PATH",
        ),
        (
            "net",
            "request",
            Isolation::I4,
            "every isolation level may make a request",
        ),
    ] {
        assert_eq!(
            method(key, call).requires.isolation,
            isolation,
            "{key}.{call}: {why}"
        );
    }
}

#[test]
fn git_watch_is_a_stream() {
    assert!(method("git", "watch").stream);
}

#[test]
fn declared_errors_are_registered_with_a_plain_next_step() {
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
}
