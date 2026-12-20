//! The canonical tool view: what a tool call does, said the same way for
//! every backend, so nothing above the drivers reads a CLI's tool names.
//!
//! The drivers' `map` modules turn their CLI's tools into one shared set
//! of names (Claude Code's: `Bash`, `Read`, `Edit`, `mcp__<server>__<tool>`,
//! ...); [`ToolView::of`] says what each of those does.

use std::path::Path;

use serde::Serialize;
use serde_json::Value;

/// The longest target, in characters: a long command is cut, not carried
/// whole a second time beside the input.
const MAX_TARGET: usize = 500;

/// What a tool does: it picks the colour clients show it in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolKind {
    /// Runs a command.
    Run,
    /// Reads or searches files.
    Look,
    /// Changes a file.
    Edit,
    /// Writes a whole file.
    Create,
    /// Fetches or searches the web.
    Web,
    /// Starts a subagent or a skill.
    Agent,
    /// Keeps the plan: todos, questions.
    Plan,
    /// A tool of an MCP server.
    Mcp,
    /// Any other tool.
    Other,
}

/// One tool call in a few words: `Run cargo test`, `Read src/lib.rs`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ToolView {
    pub kind: ToolKind,
    /// `Run`, `Read`, `Edit`, `Task`, `git:status`, ...
    pub verb: String,
    /// What it works on: a command's first line, a path relative to the
    /// chat's folder, a URL. May be empty.
    pub target: String,
    /// The verb and the target on one line, at most 120 characters.
    pub summary: String,
}

impl ToolView {
    /// The view of tool `name` called with `input`, its paths shown
    /// relative to `cwd` when they are inside it.
    pub fn of(name: &str, input: &Value, cwd: &Path) -> ToolView {
        let path = |key: &str| relative(&field(input, key), cwd);
        let (kind, verb, target) = match name {
            "Bash" | "PowerShell" => (ToolKind::Run, "Run", first_line(&field(input, "command"))),
            "Read" => (ToolKind::Look, "Read", path("file_path")),
            "Write" => (ToolKind::Create, "Write", path("file_path")),
            "Edit" | "MultiEdit" => (ToolKind::Edit, "Edit", path("file_path")),
            "NotebookEdit" => (ToolKind::Edit, "Edit", path("notebook_path")),
            "Grep" => {
                let pattern = field(input, "pattern");
                // No pattern: no target, so the fallback below says more.
                let target = if pattern.is_empty() {
                    String::new()
                } else if field(input, "path").is_empty() {
                    format!("'{pattern}'")
                } else {
                    format!("'{pattern}' in {}", path("path"))
                };
                (ToolKind::Look, "Search", target)
            }
            "Glob" => (ToolKind::Look, "Search", field(input, "pattern")),
            "WebFetch" => (ToolKind::Web, "Fetch", field(input, "url")),
            "WebSearch" => {
                let query = field(input, "query");
                let target = if query.is_empty() {
                    String::new()
                } else {
                    format!("'{query}' on the web")
                };
                (ToolKind::Web, "Search", target)
            }
            "Task" | "Agent" => (ToolKind::Agent, "Task", field(input, "description")),
            "Skill" => (ToolKind::Agent, "Skill", field(input, "skill")),
            "TodoWrite" => (ToolKind::Plan, "Todos", todo_count(input)),
            "Patch" => patch(input, cwd),
            "AskUserQuestion" => {
                let first = &input["questions"][0]["question"];
                let question = first.as_str().unwrap_or_default().to_string();
                (ToolKind::Plan, "Asked", question)
            }
            _ => {
                let target = cut(&first_line(&compact(input)), 100);
                return match name.strip_prefix("mcp__") {
                    // TODO(H7 MCP task): spec 858 names H7's own tools
                    // `<plugin>:<tool>`; this still shows `h7:<plugin>_<tool>`.
                    Some(rest) => {
                        let (server, tool) = rest.split_once("__").unwrap_or((rest, ""));
                        ToolView::new(ToolKind::Mcp, format!("{server}:{tool}"), target)
                    }
                    None => ToolView::new(ToolKind::Other, name.to_string(), target),
                };
            }
        };
        // An ACP agent's input may lack the keys above: its raw input when
        // it sent one that is not an object, else its title.
        let target = match &input["input"] {
            _ if !target.is_empty() => target,
            Value::Null => field(input, "title"),
            Value::String(raw) => first_line(raw),
            raw => first_line(&raw.to_string()),
        };
        ToolView::new(kind, verb.to_string(), target)
    }

    fn new(kind: ToolKind, verb: String, target: String) -> ToolView {
        // An ACP agent's title may be the verb: cut it like a target.
        let verb = cut(&one_line(&verb), 100);
        let target = cut(&target, MAX_TARGET);
        let summary = cut(&one_line(format!("{verb} {target}").trim()), 120);
        ToolView {
            kind,
            verb,
            target,
            summary,
        }
    }
}

/// A Codex patch: `Write` when it only adds files, else `Edit`; its target
/// is the first file, with ` +N more` for the rest.
fn patch(input: &Value, cwd: &Path) -> (ToolKind, &'static str, String) {
    let changes = input["changes"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let added = |change: &Value| {
        let kind = &change["kind"];
        kind["type"] == "add" || kind == "add"
    };
    let (kind, verb) = if !changes.is_empty() && changes.iter().all(added) {
        (ToolKind::Create, "Write")
    } else {
        (ToolKind::Edit, "Edit")
    };
    let mut target = changes
        .first()
        .map(|change| relative(&field(change, "path"), cwd))
        .unwrap_or_default();
    if changes.len() > 1 {
        target.push_str(&format!(" +{} more", changes.len() - 1));
    }
    (kind, verb, target)
}

/// `path` relative to `cwd` when it is inside it; else `path` as it is.
/// Whole folder names only: `C:\work\h7-review` is not inside `C:\work\h7`.
fn relative(path: &str, cwd: &Path) -> String {
    let base = cwd.to_string_lossy();
    let separator = |c: char| c == '\\' || c == '/';
    let inside = path
        .get(..base.len())
        .is_some_and(|start| !base.is_empty() && start.eq_ignore_ascii_case(&base));
    match path.get(base.len()..) {
        Some(rest)
            if inside
                && !rest.is_empty()
                && (rest.starts_with(separator) || base.ends_with(separator)) =>
        {
            rest.trim_start_matches(separator).to_string()
        }
        _ => path.to_string(),
    }
}

fn field(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap_or_default().to_string()
}

/// `2/5 done` for a `TodoWrite` list.
fn todo_count(input: &Value) -> String {
    let Some(todos) = input["todos"].as_array() else {
        return String::new();
    };
    let done = todos.iter().filter(|t| t["status"] == "completed").count();
    format!("{done}/{} done", todos.len())
}

/// Input as JSON, or nothing for none or an empty object.
fn compact(input: &Value) -> String {
    match input {
        Value::Null => String::new(),
        Value::Object(map) if map.is_empty() => String::new(),
        other => other.to_string(),
    }
}

/// The first line, with ` …` when there were more.
fn first_line(text: &str) -> String {
    let mut rows = text.trim().lines();
    let first = rows.next().unwrap_or_default();
    match rows.next() {
        Some(_) => format!("{first} …"),
        None => first.to_string(),
    }
}

/// Line breaks as spaces.
fn one_line(text: &str) -> String {
    text.replace(['\r', '\n'], " ")
}

fn cut(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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

    #[test]
    fn it_reaches_clients_in_snake_case() {
        let v = view("Read", json!({"file_path": "a"}));
        assert_eq!(
            serde_json::to_value(&v).unwrap(),
            json!({"kind": "look", "verb": "Read", "target": "a", "summary": "Read a"})
        );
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
        assert_eq!(relative("/etc/hosts", root), "etc/hosts");
    }
}
