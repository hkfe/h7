//! The canonical tool view: what a tool call does, said the same way for
//! every backend, so nothing above the backends reads a CLI's tool names.
//! Ported from 0.5's `h7_backend::ToolView`, so rows read as they did.
//!
//! The backends' mappers turn their CLI's tools into one shared set of
//! names (Claude Code's: `Bash`, `Read`, `Edit`, `mcp__<server>__<tool>`,
//! ...); [`ToolView::of`] says what each of those does. The schema codec
//! stores it with every `thread.tool_call` and `thread.approval_needed`.
//!
//! `command` and `paths` are the input in a form every backend shares
//! (plugin API v3 5.2): hooks and approval rules read them, never a
//! backend's own input field.
//!
//! A plugin tool's verb is its H7 name, `<plugin>.<tool>`, whatever form
//! the agent called it by ([`plugin_tool_name`]), so the transcript and
//! the approval card show the same name on every backend.

use std::path::Path;

use serde_json::Value;

/// The longest target, in characters: a long command is cut in `target`.
/// Rules and hooks read `command`, which keeps it whole.
pub const MAX_TARGET: usize = 500;

/// What a tool does: it picks the colour clients show it in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolView {
    pub kind: ToolKind,
    /// `Run`, `Read`, `Edit`, `Task`, `git:status`, ...
    pub verb: String,
    /// What it works on: a command's first line, a path relative to the
    /// chat's folder, a URL. May be empty.
    pub target: String,
    /// The verb and the target on one line, at most 120 characters.
    pub summary: String,
    /// The whole command line of a `Run` tool, not cut.
    pub command: Option<String>,
    /// The files a `Look`, `Edit` or `Create` tool names, as it named
    /// them (not made relative), not cut.
    pub paths: Vec<String>,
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
                // A plugin tool goes by its H7 name on every backend. The
                // `api` backend already gives that name.
                let h7 = plugin_tool_name(name)
                    .or_else(|| H7_LOOK_TOOLS.contains(&name).then(|| name.to_string()));
                if let Some(h7) = h7 {
                    let kind = if H7_LOOK_TOOLS.contains(&h7.as_str()) {
                        ToolKind::Look
                    } else {
                        ToolKind::Mcp
                    };
                    return ToolView::new(kind, h7, target);
                }
                return match name.strip_prefix("mcp__") {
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
        let mut view = ToolView::new(kind, verb.to_string(), target);
        view.command = (input["command"].as_str())
            .filter(|_| kind == ToolKind::Run)
            .map(str::to_string);
        view.paths = paths(name, input);
        view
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
            command: None,
            paths: Vec::new(),
        }
    }
}

/// H7's own tools that only read: the agent pulling context (plugin API
/// v3 23.3). Each is a `look` tool, so rules and hooks read it as one.
pub const H7_LOOK_TOOLS: [&str; 3] = [
    "h7.context_sources",
    "h7.context_search",
    "h7.context_fetch",
];

/// What an agent puts before each plugin tool's name: H7's MCP server is
/// `h7`, so Claude and Codex call `notes.search` `mcp__h7__notes_search`.
pub const H7_MCP_PREFIX: &str = "mcp__h7__";

/// The H7 name (`<plugin>.<tool>`) of a plugin tool as an agent names it
/// (`mcp__h7__<plugin>_<tool>`, plugin API v3 14.1). A plugin's name has
/// no `_`, so the first `_` ends it. The tool part is a plugin tool's
/// name, `[a-z][a-z0-9_]*`, as a manifest takes it. `None` for any other
/// name.
pub fn plugin_tool_name(name: &str) -> Option<String> {
    let (plugin, tool) = name.strip_prefix(H7_MCP_PREFIX)?.split_once('_')?;
    let plugin_ok = plugin.starts_with(|c: char| c.is_ascii_lowercase())
        && (plugin.bytes()).all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    let tool_ok = tool.starts_with(|c: char| c.is_ascii_lowercase())
        && (tool.bytes()).all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
    (plugin_ok && tool_ok).then(|| format!("{plugin}.{tool}"))
}

/// The files tool `name` names: a file tool's path, a search's folder, a
/// Codex patch's files and where it moves them. Empty for other tools.
fn paths(name: &str, input: &Value) -> Vec<String> {
    let key = match name {
        "Read" | "Write" | "Edit" | "MultiEdit" => "file_path",
        "NotebookEdit" => "notebook_path",
        "Grep" | "Glob" => "path",
        "Patch" => return patch_paths(input),
        _ => return Vec::new(),
    };
    let path = field(input, key);
    if path.is_empty() {
        Vec::new()
    } else {
        vec![path]
    }
}

/// Every file a Codex patch names: each `changes[].path`, and each file it
/// moves one to.
fn patch_paths(input: &Value) -> Vec<String> {
    let mut out = Vec::new();
    for change in input["changes"].as_array().into_iter().flatten() {
        if let Some(p) = change["path"].as_str() {
            out.push(p.to_string());
        }
        moved_to(&change["kind"], &mut out);
    }
    out
}

fn moved_to(kind: &Value, out: &mut Vec<String>) {
    match kind {
        Value::Object(map) => {
            for (key, value) in map {
                if key == "move_path" || key == "movePath" {
                    if let Some(to) = value.as_str() {
                        out.push(to.to_string());
                    }
                } else {
                    moved_to(value, out);
                }
            }
        }
        Value::Array(items) => items.iter().for_each(|i| moved_to(i, out)),
        _ => {}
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
