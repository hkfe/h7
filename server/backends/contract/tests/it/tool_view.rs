//! The canonical tool view (`ToolView::of`): verb, target and kind of each
//! tool the backends name, as 0.5 showed them.

use std::path::Path;

use h7_backend_contract::tool_view::MAX_TARGET;
use h7_backend_contract::{ToolKind, ToolView};
use serde_json::{Value, json};

fn view(name: &str, input: Value) -> ToolView {
    ToolView::of(name, &input, Path::new("/w"))
}

fn said(name: &str, input: Value) -> (ToolKind, String, String) {
    let v = view(name, input);
    (v.kind, v.verb, v.target)
}

#[test]
fn each_tool_says_its_verb_target_and_kind() {
    use ToolKind::*;
    let cases = [
        (
            "Bash",
            json!({"command": "cargo test\n--all"}),
            (Run, "Run", "cargo test …"),
        ),
        ("PowerShell", json!({"command": "dir"}), (Run, "Run", "dir")),
        (
            "Read",
            json!({"file_path": "/w/src/lib.rs"}),
            (Look, "Read", "src/lib.rs"),
        ),
        (
            "Write",
            json!({"file_path": "/w/a.md"}),
            (Create, "Write", "a.md"),
        ),
        (
            "Edit",
            json!({"file_path": "/w/a.rs"}),
            (Edit, "Edit", "a.rs"),
        ),
        (
            "MultiEdit",
            json!({"file_path": "/w/b.rs"}),
            (Edit, "Edit", "b.rs"),
        ),
        (
            "NotebookEdit",
            json!({"notebook_path": "/w/n.ipynb"}),
            (Edit, "Edit", "n.ipynb"),
        ),
        (
            "Grep",
            json!({"pattern": "fn main", "path": "/w/src"}),
            (Look, "Search", "'fn main' in src"),
        ),
        (
            "Grep",
            json!({"pattern": "todo"}),
            (Look, "Search", "'todo'"),
        ),
        (
            "Glob",
            json!({"pattern": "**/*.rs"}),
            (Look, "Search", "**/*.rs"),
        ),
        (
            "WebFetch",
            json!({"url": "https://h7.dev"}),
            (Web, "Fetch", "https://h7.dev"),
        ),
        (
            "WebSearch",
            json!({"query": "h7"}),
            (Web, "Search", "'h7' on the web"),
        ),
        (
            "Task",
            json!({"description": "audit"}),
            (Agent, "Task", "audit"),
        ),
        (
            "Agent",
            json!({"description": "audit"}),
            (Agent, "Task", "audit"),
        ),
        (
            "Skill",
            json!({"skill": "review"}),
            (Agent, "Skill", "review"),
        ),
        (
            "TodoWrite",
            json!({"todos": [{"status": "completed"}, {"status": "pending"}]}),
            (Plan, "Todos", "1/2 done"),
        ),
        ("TodoWrite", json!({}), (Plan, "Todos", "")),
        (
            "AskUserQuestion",
            json!({"questions": [{"question": "Which?"}]}),
            (Plan, "Asked", "Which?"),
        ),
        (
            "mcp__git__status",
            json!({"short": true}),
            (Mcp, "git:status", r#"{"short":true}"#),
        ),
        ("mcp__h7__a__b", json!({}), (Mcp, "h7:a__b", "")),
        // A plugin tool shows its H7 name, as on the `api` backend.
        (
            "mcp__h7__notes_search",
            json!({"query": "x"}),
            (Mcp, "notes.search", r#"{"query":"x"}"#),
        ),
        (
            "mcp__h7__my-notes_search_all",
            json!({}),
            (Mcp, "my-notes.search_all", ""),
        ),
        (
            "mcp__h7__Notes_search",
            json!({}),
            (Mcp, "h7:Notes_search", ""),
        ),
        // H7's context tools only read: each is a look tool, by either
        // name.
        (
            "mcp__h7__h7_context_fetch",
            json!({"source": "git.diff"}),
            (Look, "h7.context_fetch", r#"{"source":"git.diff"}"#),
        ),
        (
            "h7.context_search",
            json!({}),
            (Look, "h7.context_search", ""),
        ),
        (
            "mcp__h7__h7_plugin_new",
            json!({}),
            (Mcp, "h7.plugin_new", ""),
        ),
        ("ExitPlanMode", json!(null), (Other, "ExitPlanMode", "")),
        (
            "Patch",
            json!({"changes": [{"path": "/w/a.md", "kind": {"type": "add"}, "diff": "x"}]}),
            (Create, "Write", "a.md"),
        ),
        (
            "Patch",
            json!({"changes": [
                {"path": "/w/a.rs", "kind": {"type": "update"}, "diff": "-a\n+b"},
                {"path": "/w/b.rs", "kind": {"type": "add"}, "diff": "b"},
                {"path": "/w/c.rs", "kind": {"type": "delete"}},
            ]}),
            (Edit, "Edit", "a.rs +2 more"),
        ),
        ("Patch", json!({"changes": []}), (Edit, "Edit", "")),
        // ACP: input with none of Claude's keys shows its raw input,
        // not the agent's free-text title; with no raw input, the title.
        (
            "Bash",
            json!({"input": "ls", "title": "list everything"}),
            (Run, "Run", "ls"),
        ),
        (
            "Read",
            json!({"input": 1, "title": "Read a.rs"}),
            (Look, "Read", "1"),
        ),
        (
            "Read",
            json!({"title": "Read a.rs"}),
            (Look, "Read", "Read a.rs"),
        ),
        // An ACP search has no pattern or query: not an empty `''`.
        (
            "Grep",
            json!({"input": {"q": "todo"}, "title": "Find todos"}),
            (Look, "Search", r#"{"q":"todo"}"#),
        ),
        (
            "Grep",
            json!({"title": "Find todos"}),
            (Look, "Search", "Find todos"),
        ),
        (
            "WebSearch",
            json!({"title": "Search for h7"}),
            (Web, "Search", "Search for h7"),
        ),
    ];
    for (name, input, (kind, verb, target)) in cases {
        assert_eq!(
            said(name, input),
            (kind, verb.to_string(), target.to_string()),
            "{name}"
        );
    }
}

#[test]
fn the_summary_is_verb_and_target_on_one_line() {
    assert_eq!(view("Bash", json!({"command": "ls"})).summary, "Run ls");
    assert_eq!(view("TodoWrite", json!({})).summary, "Todos");
    // A CRLF command keeps no `\r` in its target.
    let crlf = view("Bash", json!({"command": "a\r\nb"}));
    assert_eq!(crlf.target, "a …");
    let long = "x".repeat(300);
    let summary = view("Bash", json!({ "command": long })).summary;
    assert_eq!(summary.chars().count(), 120);
    assert!(summary.ends_with('…'));
    let asked = view(
        "AskUserQuestion",
        json!({"questions": [{"question": "a\nb"}]}),
    );
    assert_eq!(asked.summary, "Asked a b");
}

#[test]
fn a_long_target_is_cut() {
    let v = view("Bash", json!({ "command": "z".repeat(2000) }));
    assert_eq!(v.target.chars().count(), MAX_TARGET);
    assert!(v.target.ends_with('…'));
}

#[test]
fn an_unknown_tool_shows_its_input_cut() {
    let v = view("Custom", json!({ "text": "y".repeat(200) }));
    assert_eq!(v.target.chars().count(), 100);
    assert!(v.target.ends_with('…'));
}

#[test]
fn a_long_title_verb_is_cut_to_one_line() {
    let v = view(&format!("Delete\n{}", "x".repeat(200)), json!({}));
    assert_eq!(v.verb.chars().count(), 100);
    assert!(!v.verb.contains('\n'));
}

// A sibling folder that starts with the project's name is not inside it:
// its files are shown whole, not as if they were the project's.
#[test]
fn a_path_outside_the_folder_is_shown_whole() {
    let cwd = Path::new(r"C:\work\h7");
    let read = |path: &str| ToolView::of("Read", &json!({ "file_path": path }), cwd).target;
    assert_eq!(read(r"C:\work\h7\src\lib.rs"), r"src\lib.rs");
    assert_eq!(read(r"c:\WORK\h7/src/lib.rs"), "src/lib.rs");
    assert_eq!(
        read(r"C:\work\h7-review\src\lib.rs"),
        r"C:\work\h7-review\src\lib.rs"
    );
    assert_eq!(read(r"C:\work\h7-secrets\.env"), r"C:\work\h7-secrets\.env");
    let root = Path::new("/");
    let at_root = ToolView::of("Read", &json!({ "file_path": "/etc/hosts" }), root).target;
    assert_eq!(at_root, "etc/hosts");
}

#[test]
fn command_and_paths_are_the_same_on_every_backend() {
    // Claude's shell, and Codex's and an ACP agent's, which their mappers
    // name Bash: the whole command, not the first line the target shows.
    for input in [
        json!({"command": "cargo test\n--all"}),
        json!({"command": "cargo test\n--all", "cwd": "/w"}),
        json!({"command": "cargo test\n--all", "title": "cargo test"}),
    ] {
        let v = view("Bash", input);
        assert_eq!(v.command.as_deref(), Some("cargo test\n--all"));
        assert!(v.paths.is_empty());
    }
    // A file as Claude, Codex and an ACP agent name it, as it was named.
    let edits = [
        ("Edit", json!({"file_path": "/w/src/a.rs"})),
        ("Write", json!({"file_path": "/w/src/a.rs"})),
        (
            "Patch",
            json!({"changes": [{"path": "/w/src/a.rs", "kind": {"type": "update", "move_path": "/w/b.rs"}}]}),
        ),
        (
            "Edit",
            json!({"file_path": "/w/src/a.rs", "title": "Edit a.rs"}),
        ),
    ];
    for (name, input) in edits {
        let v = view(name, input);
        assert_eq!(v.paths[0], "/w/src/a.rs", "{name}");
        assert_eq!(v.command, None, "{name}");
    }
    let moved = view(
        "Patch",
        json!({"changes": [{"path": "/w/a.rs", "kind": {"type": "update", "move_path": "/w/b.rs"}}]}),
    );
    assert_eq!(moved.paths, ["/w/a.rs", "/w/b.rs"]);
    assert_eq!(view("Read", json!({"file_path": "a.rs"})).paths, ["a.rs"]);
    assert_eq!(
        view("NotebookEdit", json!({"notebook_path": "/w/n.ipynb"})).paths,
        ["/w/n.ipynb"]
    );
    assert_eq!(
        view("Grep", json!({"pattern": "x", "path": "src"})).paths,
        ["src"]
    );
    assert!(view("Grep", json!({"pattern": "x"})).paths.is_empty());
    // Only a run tool has a command.
    assert_eq!(view("Task", json!({"command": "x"})).command, None);
    assert!(
        view("WebFetch", json!({"url": "https://a"}))
            .paths
            .is_empty()
    );
}

#[test]
fn plugin_tools_read_back_to_their_h7_name() {
    use h7_backend_contract::plugin_tool_name;
    assert_eq!(
        plugin_tool_name("mcp__h7__notes_search").as_deref(),
        Some("notes.search")
    );
    assert_eq!(
        plugin_tool_name("mcp__h7__git_status_short").as_deref(),
        Some("git.status_short")
    );
    for none in [
        "notes.search",
        "mcp__h7__notes",
        "mcp__h7___search",
        "mcp__h7__a__b",
        "mcp__git__status",
        "mcp__h7__Notes_search",
        "mcp__h7__notes_sea.rch",
        "mcp__h7__notes_Search",
        "mcp__h7__notes_sea-rch",
        "mcp__h7__notes_2search",
        "Bash",
    ] {
        assert_eq!(plugin_tool_name(none), None, "{none}");
    }
}
