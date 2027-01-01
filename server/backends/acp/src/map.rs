//! ACP `session/update`s and permission requests to H7 [`Event`]s. Pure:
//! no I/O, so every mapping is tested without an agent.
//!
//! Text and thinking stream as deltas; the finished block (`Text`,
//! `Thinking`) is emitted at every boundary (a tool call, a permission
//! request, the turn's end), so text, tools and text keep their order.

use std::collections::{HashMap, HashSet};

use h7_backend_contract::EventBody as Event;
use h7_backend_contract::{H7_MCP_PREFIX, plugin_tool_name};
use serde_json::{Map, Value, json};

/// The H7 tool name for an ACP tool kind: the shared tool names (Claude
/// Code's), so H7's tool views describe them and rules treat them
/// alike. A delete or a move changes files, so it is an edit. Anything
/// else keeps the agent's title.
pub fn canonical(kind: &str, title: &str) -> String {
    match kind {
        "execute" => "Bash",
        "read" => "Read",
        "edit" | "delete" | "move" => "Edit",
        "search" => "Grep",
        "fetch" => "WebFetch",
        _ if title.is_empty() => "Tool",
        _ => title,
    }
    .to_string()
}

/// The name H7's MCP server goes by in each session it is given to.
const H7_SERVER: &str = "h7";

/// A plugin tool's name as Claude and H7's rules know it,
/// `mcp__h7__<plugin>_<tool>`, when `tool_call` is a call of one of H7's
/// plugin tools. No ACP agent names them so, so each form is read:
///
/// - Gemini names the server and the MCP tool in a permission request's
///   `_meta["gemini-cli"].mcp`. Its tool calls carry only a title such as
///   `notes_search(query: todo)`, which names no server, so they keep it.
/// - OpenCode names them `h7_<plugin>_<tool>`, in `name` and, when the
///   tool has no title of its own, in `title`.
/// - Gemini's own tool name is `mcp_h7_<plugin>_<tool>`, and an agent
///   that follows Claude sends `mcp__h7__<plugin>_<tool>`.
///
/// Only a call of no known kind: a shell command that reads `h7_x` stays
/// a shell command.
pub fn h7_tool(tool_call: &Value) -> Option<String> {
    let kind = tool_call["kind"].as_str().unwrap_or_default();
    if !matches!(kind, "" | "other") {
        return None;
    }
    let mcp = &tool_call["_meta"]["gemini-cli"]["mcp"];
    if mcp["server_name"].as_str() == Some(H7_SERVER) {
        return h7_named(mcp["tool_name"].as_str()?);
    }
    [&tool_call["name"], &tool_call["title"]]
        .into_iter()
        .filter_map(Value::as_str)
        .find_map(|name| {
            let tool = (name.strip_prefix(H7_MCP_PREFIX))
                .or_else(|| name.strip_prefix("mcp_h7_"))
                .or_else(|| name.strip_prefix("h7_"))?;
            h7_named(tool)
        })
}

/// `mcp__h7__<tool>`, when `tool` is `<plugin>_<tool>`.
fn h7_named(tool: &str) -> Option<String> {
    let name = format!("{H7_MCP_PREFIX}{tool}");
    plugin_tool_name(&name).map(|_| name)
}

/// One permission option the agent offered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionOption {
    pub id: String,
    /// `allow_once`, `allow_always`, `reject_once` or `reject_always`.
    pub kind: String,
}

/// The option to answer with: only the `_once` kinds, never the
/// `_always` ones (the agent would remember those; H7's own rules do
/// "always"). `None` if the agent offers no one-time option of that side.
pub fn pick_option(options: &[PermissionOption], allow: bool) -> Option<String> {
    let once = if allow { "allow_once" } else { "reject_once" };
    (options.iter().find(|o| o.kind == once)).map(|o| o.id.clone())
}

/// What one ACP session has streamed so far in the current turn.
#[derive(Debug, Default)]
pub struct Mapper {
    text: String,
    thinking: String,
    thinking_started: bool,
    /// Tool calls that have not finished.
    open_tools: HashSet<String>,
    /// Every tool call's H7 name and input, for a permission request that
    /// names only its id.
    tools: HashMap<String, (String, Value)>,
    /// The latest content of each open tool call: an update that only
    /// finishes it keeps it.
    outputs: HashMap<String, String>,
    plans: u64,
    /// The agent's models, options and commands (`crate::catalog`).
    pub(crate) catalog: crate::catalog::Catalog,
}

/// What a tool's output adds, as `ToolOutput` is: ACP sends the whole
/// content each time, H7 sends what is new. Content that grew is sent as
/// what it grew by; content that changed otherwise is sent whole, on a
/// line of its own.
fn delta(kept: &str, output: String) -> String {
    if let Some(more) = output.strip_prefix(kept) {
        return more.to_owned();
    }
    if kept.ends_with('\n') {
        output
    } else {
        format!("\n{output}")
    }
}

impl Mapper {
    pub fn new() -> Mapper {
        Mapper::default()
    }

    /// The finished text and thinking blocks, if any streamed.
    pub fn flush(&mut self) -> Vec<Event> {
        let mut events = self.flush_thinking();
        events.extend(self.flush_text());
        events
    }

    fn flush_thinking(&mut self) -> Vec<Event> {
        if !self.thinking_started {
            return Vec::new();
        }
        self.thinking_started = false;
        vec![Event::Thinking {
            text: std::mem::take(&mut self.thinking),
        }]
    }

    fn flush_text(&mut self) -> Vec<Event> {
        if self.text.is_empty() {
            return Vec::new();
        }
        vec![Event::Text {
            text: std::mem::take(&mut self.text),
        }]
    }

    /// The events of one `session/update` notification's `update`.
    pub fn update(&mut self, update: &Value) -> Vec<Event> {
        let kind = update["sessionUpdate"].as_str().unwrap_or_default();
        match kind {
            "agent_message_chunk" => {
                let text = content_text(&update["content"]);
                if text.is_empty() {
                    return Vec::new();
                }
                // Thinking that came before ends first.
                let mut events = self.flush_thinking();
                self.text.push_str(&text);
                events.push(Event::TextDelta { text });
                events
            }
            "agent_thought_chunk" => {
                let text = content_text(&update["content"]);
                // Text that came before ends first.
                let mut events = self.flush_text();
                if !self.thinking_started {
                    self.thinking_started = true;
                    events.push(Event::ThinkingStarted);
                }
                if !text.is_empty() {
                    self.thinking.push_str(&text);
                    events.push(Event::ThinkingDelta { text });
                }
                events
            }
            "tool_call" => {
                let mut events = self.flush();
                events.extend(self.tool_call(update));
                events
            }
            "tool_call_update" => self.tool_call_update(update),
            "plan" => {
                let mut events = self.flush();
                events.extend(self.plan(update));
                events
            }
            // The session's mode only: the catalog has no current values.
            "current_mode_update" => match update["currentModeId"].as_str() {
                Some(mode) => vec![Event::ModeChanged { mode: mode.into() }],
                None => Vec::new(),
            },
            "config_option_update" => self.catalog.options_changed(update),
            "available_commands_update" => crate::catalog::commands(update),
            // The user's own message (on load) and the rest.
            _ => Vec::new(),
        }
    }

    fn tool_call(&mut self, update: &Value) -> Vec<Event> {
        let Some(id) = update["toolCallId"].as_str() else {
            return Vec::new();
        };
        let (name, input) = tool_of(update);
        self.open_tools.insert(id.into());
        self.tools.insert(id.into(), (name.clone(), input.clone()));
        let mut events = vec![Event::ToolCall {
            id: id.into(),
            name,
            input,
        }];
        events.extend(self.tool_call_update(update));
        events
    }

    fn tool_call_update(&mut self, update: &Value) -> Vec<Event> {
        let Some(id) = update["toolCallId"].as_str() else {
            return Vec::new();
        };
        // A content list replaces the one before; none keeps it.
        let fresh = update["content"].is_array();
        let output = tool_content(&update["content"]);
        match update["status"].as_str() {
            Some(status @ ("completed" | "failed")) => {
                if !self.open_tools.remove(id) {
                    return Vec::new();
                }
                let kept = self.outputs.remove(id).unwrap_or_default();
                let output = if fresh { output } else { kept };
                vec![Event::ToolResult {
                    id: id.into(),
                    output,
                    is_error: status == "failed",
                }]
            }
            _ if !output.is_empty() && self.open_tools.contains(id) => {
                let kept = self
                    .outputs
                    .insert(id.into(), output.clone())
                    .unwrap_or_default();
                let text = delta(&kept, output);
                if text.is_empty() {
                    return Vec::new();
                }
                vec![Event::ToolOutput {
                    id: id.into(),
                    text,
                }]
            }
            _ => Vec::new(),
        }
    }

    /// A plan is the todo list: shown as Claude Code's `TodoWrite`, which
    /// H7's agents view already folds into todos.
    fn plan(&mut self, update: &Value) -> Vec<Event> {
        let todos: Vec<Value> = (update["entries"].as_array().into_iter().flatten())
            .map(|entry| {
                let content = entry["content"].as_str().unwrap_or_default();
                let status = match entry["status"].as_str() {
                    Some("in_progress") => "in_progress",
                    Some("completed") => "completed",
                    _ => "pending",
                };
                json!({"content": content, "status": status, "activeForm": content})
            })
            .collect();
        self.plans += 1;
        // `h7:` keeps it apart from the agent's own tool call ids.
        let id = format!("h7:plan-{}", self.plans);
        vec![
            Event::ToolCall {
                id: id.clone(),
                name: "TodoWrite".into(),
                input: json!({ "todos": todos }),
            },
            Event::ToolResult {
                id,
                output: String::new(),
                is_error: false,
            },
        ]
    }

    /// Tool calls still open when the turn ends never finish: they end as
    /// errors, so nothing spins forever.
    pub fn end_turn(&mut self, stop_reason: &str) -> Vec<Event> {
        let mut events = self.flush();
        let mut open: Vec<String> = self.open_tools.drain().collect();
        open.sort();
        self.outputs.clear();
        self.tools.clear();
        for id in open {
            events.push(Event::ToolResult {
                id,
                output: format!("not finished ({stop_reason})"),
                is_error: true,
            });
        }
        events
    }
}

/// The text of one content block (`{type: "text", text}`); other blocks
/// are named, not shown.
pub fn content_text(content: &Value) -> String {
    match content["type"].as_str() {
        Some("text") => content["text"].as_str().unwrap_or_default().to_string(),
        Some("resource_link") => content["uri"].as_str().unwrap_or_default().to_string(),
        Some(other) => format!("[{other}]"),
        None => String::new(),
    }
}

/// The text of a tool call's `content` list: text blocks as is, diffs as
/// the file they change.
fn tool_content(content: &Value) -> String {
    let parts: Vec<String> = (content.as_array().into_iter().flatten())
        .filter_map(|item| match item["type"].as_str() {
            Some("content") => Some(content_text(&item["content"])),
            Some("diff") => Some(format!(
                "changed {}",
                item["path"].as_str().unwrap_or("a file")
            )),
            _ => None,
        })
        .filter(|s| !s.is_empty())
        .collect();
    parts.join("\n")
}

impl Mapper {
    /// A permission request's tool call as an approval's tool and input.
    /// A request that names only the call's id gets what the call said.
    pub fn permission_tool(&self, tool_call: &Value) -> (String, Value) {
        let described = tool_call["kind"].is_string() || tool_call["rawInput"].is_object();
        let known = (tool_call["toolCallId"].as_str()).and_then(|id| self.tools.get(id));
        match known {
            Some(known) if !described => known.clone(),
            _ => tool_of(tool_call),
        }
    }
}

/// A tool call, or a permission request's tool call, as H7's tool and
/// input. A plugin tool's input is its arguments alone ([`h7_tool`]), so
/// the endpoint's call of it matches the agent's ask and is not asked
/// again.
fn tool_of(tool_call: &Value) -> (String, Value) {
    let h7 = h7_tool(tool_call);
    let title = tool_call["title"].as_str().unwrap_or_default();
    let mut input = match &tool_call["rawInput"] {
        Value::Object(map) => map.clone(),
        Value::Null => Map::new(),
        other => Map::from_iter([("input".to_string(), other.clone())]),
    };
    if let Some(name) = h7 {
        return (name, Value::Object(input));
    }
    let name = canonical(tool_call["kind"].as_str().unwrap_or_default(), title);
    if !title.is_empty() {
        input
            .entry("title")
            .or_insert_with(|| Value::String(title.into()));
    }
    add_path(&mut input, &name, tool_call);
    (name, Value::Object(input))
}

/// An edit's or a read's location as its `file_path`, when its input has
/// none, so its view (`ToolView.paths`) and rules see the file. A call with
/// more than one location gets none: a rule must not judge it by its first
/// file alone, so it stays asked.
fn add_path(input: &mut Map<String, Value>, name: &str, tool_call: &Value) {
    if name != "Edit" && name != "Read" {
        return;
    }
    let Some([location]) = tool_call["locations"].as_array().map(Vec::as_slice) else {
        return;
    };
    if let Some(path) = location["path"].as_str() {
        (input.entry("file_path")).or_insert_with(|| Value::String(path.into()));
    }
}

/// The options of a permission request.
pub fn permission_options(params: &Value) -> Vec<PermissionOption> {
    (params["options"].as_array().into_iter().flatten())
        .filter_map(|o| {
            Some(PermissionOption {
                id: o["optionId"].as_str()?.into(),
                kind: o["kind"].as_str().unwrap_or_default().into(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(kind: &str, text: &str) -> Value {
        json!({"sessionUpdate": kind, "content": {"type": "text", "text": text}})
    }

    #[test]
    fn text_tools_and_text_keep_their_order() {
        let mut map = Mapper::new();
        let mut seen = Vec::new();
        seen.extend(map.update(&chunk("agent_message_chunk", "Let me ")));
        seen.extend(map.update(&chunk("agent_message_chunk", "look.")));
        seen.extend(map.update(&json!({
            "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "ls -la",
            "kind": "execute", "status": "pending", "rawInput": {"command": "ls -la"}
        })));
        seen.extend(map.update(&json!({
            "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed",
            "content": [{"type": "content", "content": {"type": "text", "text": "a\nb"}}]
        })));
        seen.extend(map.update(&chunk("agent_message_chunk", "Done.")));
        seen.extend(map.end_turn("end_turn"));
        assert_eq!(
            seen,
            [
                Event::TextDelta {
                    text: "Let me ".into()
                },
                Event::TextDelta {
                    text: "look.".into()
                },
                Event::Text {
                    text: "Let me look.".into()
                },
                Event::ToolCall {
                    id: "t1".into(),
                    name: "Bash".into(),
                    input: json!({"command": "ls -la", "title": "ls -la"}),
                },
                Event::ToolResult {
                    id: "t1".into(),
                    output: "a\nb".into(),
                    is_error: false,
                },
                Event::TextDelta {
                    text: "Done.".into()
                },
                Event::Text {
                    text: "Done.".into()
                },
            ]
        );
    }

    #[test]
    fn thinking_starts_once_and_ends_as_a_block() {
        let mut map = Mapper::new();
        let mut seen = map.update(&chunk("agent_thought_chunk", "Hmm"));
        seen.extend(map.update(&chunk("agent_thought_chunk", ", ok")));
        seen.extend(map.flush());
        assert_eq!(
            seen,
            [
                Event::ThinkingStarted,
                Event::ThinkingDelta { text: "Hmm".into() },
                Event::ThinkingDelta {
                    text: ", ok".into()
                },
                Event::Thinking {
                    text: "Hmm, ok".into()
                },
            ]
        );
    }

    #[test]
    fn tool_kinds_get_claude_code_names() {
        assert_eq!(canonical("execute", "x"), "Bash");
        assert_eq!(canonical("read", "x"), "Read");
        assert_eq!(canonical("edit", "x"), "Edit");
        assert_eq!(canonical("delete", "Delete a.rs"), "Edit");
        assert_eq!(canonical("move", "Move a.rs to b.rs"), "Edit");
        assert_eq!(canonical("search", "x"), "Grep");
        assert_eq!(canonical("fetch", "x"), "WebFetch");
        assert_eq!(canonical("think", "Thinking hard"), "Thinking hard");
        assert_eq!(canonical("other", ""), "Tool");
    }

    #[test]
    fn a_delete_is_an_edit_of_its_location() {
        let mut map = Mapper::new();
        let events = map.update(&json!({"sessionUpdate": "tool_call", "toolCallId": "t9",
            "kind": "delete", "title": "Delete old.rs",
            "locations": [{"path": "/w/old.rs"}]}));
        let Some(Event::ToolCall { name, input, .. }) = events.first() else {
            panic!("no tool call: {events:?}");
        };
        assert_eq!(name, "Edit");
        assert_eq!(input["file_path"], "/w/old.rs");
        let (name, input) = tool_of(&json!({"toolCallId": "t8", "kind": "move",
            "title": "Move a.rs", "locations": [{"path": "/w/a.rs"}],
            "rawInput": {"file_path": "/w/kept.rs"}}));
        assert_eq!(name, "Edit");
        assert_eq!(input["file_path"], "/w/kept.rs");
    }

    #[test]
    fn a_read_names_its_location() {
        let (name, input) = tool_of(&json!({"toolCallId": "t7", "kind": "read",
            "title": "Read a.rs", "locations": [{"path": "/w/a.rs"}]}));
        assert_eq!(name, "Read");
        assert_eq!(input["file_path"], "/w/a.rs");
        let view = h7_backend_contract::ToolView::of(&name, &input, std::path::Path::new("/w"));
        assert_eq!(view.paths, ["/w/a.rs"]);
    }

    #[test]
    fn a_call_with_two_locations_names_no_path() {
        for kind in ["read", "edit"] {
            let (_, input) = tool_of(&json!({"toolCallId": "t6", "kind": kind,
                "title": "Two files",
                "locations": [{"path": "/w/a.rs"}, {"path": "/w/secrets/key"}]}));
            assert!(input.get("file_path").is_none(), "{kind}: {input}");
        }
    }

    #[test]
    fn progress_is_tool_output_and_failure_is_an_error_result() {
        let mut map = Mapper::new();
        map.update(
            &json!({"sessionUpdate": "tool_call", "toolCallId": "t2", "kind": "edit",
                           "title": "Edit a.rs", "status": "in_progress"}),
        );
        let progress = map.update(
            &json!({"sessionUpdate": "tool_call_update", "toolCallId": "t2",
            "content": [{"type": "content", "content": {"type": "text", "text": "working"}}]}),
        );
        assert_eq!(
            progress,
            [Event::ToolOutput {
                id: "t2".into(),
                text: "working".into()
            }]
        );
        // Each update sends the whole content: H7 sends what it adds.
        let grown = map.update(
            &json!({"sessionUpdate": "tool_call_update", "toolCallId": "t2",
            "content": [{"type": "content", "content": {"type": "text", "text": "working 50%"}}]}),
        );
        assert_eq!(
            grown,
            [Event::ToolOutput {
                id: "t2".into(),
                text: " 50%".into()
            }]
        );
        let same = map.update(
            &json!({"sessionUpdate": "tool_call_update", "toolCallId": "t2",
            "content": [{"type": "content", "content": {"type": "text", "text": "working 50%"}}]}),
        );
        assert!(same.is_empty());
        // Content that changed otherwise comes whole, on a line of its own.
        let changed = map.update(
            &json!({"sessionUpdate": "tool_call_update", "toolCallId": "t2",
            "content": [{"type": "content", "content": {"type": "text", "text": "done"}}]}),
        );
        assert_eq!(
            changed,
            [Event::ToolOutput {
                id: "t2".into(),
                text: "\ndone".into()
            }]
        );
        let failed = map.update(&json!({"sessionUpdate": "tool_call_update", "toolCallId": "t2",
            "status": "failed", "content": [{"type": "diff", "path": "a.rs", "oldText": "x", "newText": "y"}]}));
        assert_eq!(
            failed,
            [Event::ToolResult {
                id: "t2".into(),
                output: "changed a.rs".into(),
                is_error: true
            }]
        );
        // Finished once only.
        let again = map.update(
            &json!({"sessionUpdate": "tool_call_update", "toolCallId": "t2",
                                       "status": "completed"}),
        );
        assert!(again.is_empty());
    }

    #[test]
    fn a_plan_is_a_todo_list() {
        let mut map = Mapper::new();
        let seen = map.update(&json!({"sessionUpdate": "plan", "entries": [
            {"content": "Read the code", "priority": "high", "status": "completed"},
            {"content": "Fix it", "priority": "medium", "status": "in_progress"},
            {"content": "Test it", "priority": "low", "status": "pending"}
        ]}));
        let Event::ToolCall { name, input, .. } = &seen[0] else {
            panic!("{seen:?}");
        };
        assert_eq!(name, "TodoWrite");
        assert_eq!(input["todos"][1]["status"], "in_progress");
        assert_eq!(input["todos"][2]["content"], "Test it");
        assert!(matches!(seen[1], Event::ToolResult { .. }));
    }

    #[test]
    fn open_tools_end_as_errors_with_the_turn() {
        let mut map = Mapper::new();
        map.update(&json!({"sessionUpdate": "tool_call", "toolCallId": "t3", "kind": "execute"}));
        let seen = map.end_turn("cancelled");
        assert_eq!(
            seen,
            [Event::ToolResult {
                id: "t3".into(),
                output: "not finished (cancelled)".into(),
                is_error: true
            }]
        );
    }

    #[test]
    fn options_pick_once_and_never_allow_always() {
        let options = permission_options(&json!({"options": [
            {"optionId": "a1", "name": "Allow always", "kind": "allow_always"},
            {"optionId": "a0", "name": "Allow", "kind": "allow_once"},
            {"optionId": "r0", "name": "Reject", "kind": "reject_once"}
        ]}));
        assert_eq!(pick_option(&options, true).as_deref(), Some("a0"));
        assert_eq!(pick_option(&options, false).as_deref(), Some("r0"));
        let only_always = permission_options(&json!({"options": [
            {"optionId": "a1", "kind": "allow_always"},
            {"optionId": "r1", "kind": "reject_always"}
        ]}));
        assert_eq!(pick_option(&only_always, true), None);
        assert_eq!(pick_option(&only_always, false), None);
        // Options with no id are dropped; none at all picks nothing.
        let odd = permission_options(&json!({"options": [
            {"optionId": "x"},
            {"optionId": 3, "kind": "allow_once"},
            {"kind": "allow_once"},
            {"optionId": "r", "kind": "reject_once"}
        ]}));
        let ids: Vec<(&str, &str)> = odd
            .iter()
            .map(|o| (o.id.as_str(), o.kind.as_str()))
            .collect();
        assert_eq!(ids, [("x", ""), ("r", "reject_once")]);
        assert_eq!(pick_option(&odd, true), None);
        assert_eq!(pick_option(&odd, false).as_deref(), Some("r"));
        for params in [json!({}), json!({"options": "all"})] {
            assert!(permission_options(&params).is_empty(), "{params}");
        }
    }

    #[test]
    fn a_mode_update_is_a_mode_change() {
        let mut map = Mapper::new();
        assert_eq!(
            map.update(&json!({"sessionUpdate": "current_mode_update", "currentModeId": "yolo"})),
            [Event::ModeChanged {
                mode: "yolo".into()
            }]
        );
    }

    #[test]
    fn a_permission_naming_only_the_call_gets_what_the_call_said() {
        let mut map = Mapper::new();
        map.update(
            &json!({"sessionUpdate": "tool_call", "toolCallId": "t5", "kind": "execute",
                           "title": "rm -rf build", "rawInput": {"command": "rm -rf build"}}),
        );
        let (tool, input) = map.permission_tool(&json!({"toolCallId": "t5"}));
        assert_eq!(tool, "Bash");
        assert_eq!(input["command"], "rm -rf build");
        // A request that describes the call itself is shown as it says.
        let (tool, _) = map.permission_tool(&json!({"toolCallId": "t5", "kind": "edit"}));
        assert_eq!(tool, "Edit");
        // Input that is not an object is kept.
        let (_, input) = map.permission_tool(&json!({"kind": "execute", "rawInput": "ls"}));
        assert_eq!(input["input"], "ls");
    }

    #[test]
    fn a_status_only_completion_keeps_the_last_output() {
        let mut map = Mapper::new();
        map.update(&json!({"sessionUpdate": "tool_call", "toolCallId": "t6", "kind": "execute"}));
        map.update(
            &json!({"sessionUpdate": "tool_call_update", "toolCallId": "t6",
            "content": [{"type": "content", "content": {"type": "text", "text": "built"}}]}),
        );
        let done = map.update(
            &json!({"sessionUpdate": "tool_call_update", "toolCallId": "t6",
                                      "status": "completed"}),
        );
        assert_eq!(
            done,
            [Event::ToolResult {
                id: "t6".into(),
                output: "built".into(),
                is_error: false
            }]
        );
    }

    #[test]
    fn text_and_thinking_end_when_the_other_starts() {
        let mut map = Mapper::new();
        let mut seen = map.update(&chunk("agent_thought_chunk", "plan"));
        seen.extend(map.update(&chunk("agent_message_chunk", "answer")));
        seen.extend(map.update(&chunk("agent_thought_chunk", "more")));
        seen.extend(map.flush());
        assert_eq!(
            seen,
            [
                Event::ThinkingStarted,
                Event::ThinkingDelta {
                    text: "plan".into()
                },
                Event::Thinking {
                    text: "plan".into()
                },
                Event::TextDelta {
                    text: "answer".into()
                },
                Event::Text {
                    text: "answer".into()
                },
                Event::ThinkingStarted,
                Event::ThinkingDelta {
                    text: "more".into()
                },
                Event::Thinking {
                    text: "more".into()
                },
            ]
        );
    }

    #[test]
    fn content_shows_as_text_or_by_its_name() {
        for (content, text) in [
            (json!({"type": "text", "text": "a"}), "a"),
            (json!({"type": "text"}), ""),
            (
                json!({"type": "resource_link", "uri": "file:///a.rs"}),
                "file:///a.rs",
            ),
            (json!({"type": "resource_link"}), ""),
            (json!({"type": "image", "data": "x"}), "[image]"),
            (json!({"type": "audio"}), "[audio]"),
            (json!({"text": "untyped"}), ""),
            (json!("text"), ""),
            (Value::Null, ""),
        ] {
            assert_eq!(content_text(&content), text, "{content}");
        }
        // An image chunk streams as its name.
        let mut map = Mapper::new();
        assert_eq!(
            map.update(
                &json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "image"}})
            ),
            [Event::TextDelta {
                text: "[image]".into()
            }]
        );
    }

    #[test]
    fn tool_content_keeps_text_and_diffs_and_skips_the_rest() {
        let mut map = Mapper::new();
        map.update(&json!({"sessionUpdate": "tool_call", "toolCallId": "t", "kind": "edit"}));
        let done = map.update(
            &json!({"sessionUpdate": "tool_call_update", "toolCallId": "t",
                "status": "completed", "content": [
                {"type": "content", "content": {"type": "text", "text": "one"}},
                {"type": "content", "content": {"type": "text", "text": ""}},
                {"type": "diff"},
                {"type": "terminal", "terminalId": "x"},
                {"type": "content", "content": {"type": "resource_link", "uri": "file:///b"}},
                "junk",
                {"type": "diff", "path": "/w/c.rs"}
            ]}),
        );
        assert_eq!(
            done,
            [Event::ToolResult {
                id: "t".into(),
                output: "one\nchanged a file\nfile:///b\nchanged /w/c.rs".into(),
                is_error: false
            }]
        );
        // A completion with an empty content list replaces what was kept.
        map.update(&json!({"sessionUpdate": "tool_call", "toolCallId": "u", "kind": "read"}));
        map.update(
            &json!({"sessionUpdate": "tool_call_update", "toolCallId": "u", "content": [
            {"type": "content", "content": {"type": "text", "text": "partial"}}]}),
        );
        let done = map.update(
            &json!({"sessionUpdate": "tool_call_update", "toolCallId": "u",
            "status": "failed", "content": []}),
        );
        assert_eq!(
            done,
            [Event::ToolResult {
                id: "u".into(),
                output: String::new(),
                is_error: true
            }]
        );
    }

    #[test]
    fn a_status_h7_does_not_know_is_progress_not_an_end() {
        let mut map = Mapper::new();
        map.update(&json!({"sessionUpdate": "tool_call", "toolCallId": "t", "kind": "execute"}));
        for status in ["pending", "in_progress", "cancelled", "weird"] {
            let events = map.update(
                &json!({"sessionUpdate": "tool_call_update", "toolCallId": "t", "status": status}),
            );
            assert!(events.is_empty(), "{status}: {events:?}");
        }
        // Still open: the turn's end closes it as an error.
        assert_eq!(
            map.end_turn("end_turn"),
            [Event::ToolResult {
                id: "t".into(),
                output: "not finished (end_turn)".into(),
                is_error: true
            }]
        );
    }

    #[test]
    fn a_tool_call_keeps_odd_inputs_and_its_title() {
        for (call, name, input) in [
            (
                json!({"toolCallId": "t", "kind": "think", "rawInput": [1, 2]}),
                "Tool",
                json!({"input": [1, 2]}),
            ),
            // A title already in the input is kept; so is an edit's own path.
            (
                json!({"toolCallId": "e", "kind": "edit", "title": "outer",
                       "rawInput": {"title": "inner", "file_path": "/a"}, "locations": [{"path": "/b"}]}),
                "Edit",
                json!({"title": "inner", "file_path": "/a"}),
            ),
            // An edit with no location gets no path.
            (
                json!({"toolCallId": "f", "kind": "edit", "locations": []}),
                "Edit",
                json!({}),
            ),
        ] {
            let mut map = Mapper::new();
            let mut update = call.clone();
            update["sessionUpdate"] = json!("tool_call");
            let id = call["toolCallId"].as_str().unwrap().to_string();
            assert_eq!(
                map.update(&update),
                [Event::ToolCall {
                    id: id.clone(),
                    name: name.into(),
                    input: input.clone()
                }],
                "{call}"
            );
            // Its permission names only the call: what the call said is used.
            assert_eq!(
                map.permission_tool(&json!({"toolCallId": id})),
                (name.to_string(), input),
                "{call}"
            );
            // After the turn the calls are forgotten.
            map.end_turn("end_turn");
            assert_eq!(
                map.permission_tool(&json!({"toolCallId": id})),
                ("Tool".to_string(), json!({})),
                "{call}"
            );
        }
    }

    #[test]
    fn plan_entries_it_cannot_read_are_empty_pending_todos_with_fresh_ids() {
        let mut map = Mapper::new();
        let first = map.update(&json!({"sessionUpdate": "plan", "entries": [
            {"content": "a", "status": "blocked"},
            {"status": "completed"},
            {"content": 5},
            "junk"
        ]}));
        let Event::ToolCall { id, input, .. } = &first[0] else {
            panic!("{first:?}");
        };
        assert_eq!(id, "h7:plan-1");
        assert_eq!(
            input["todos"],
            json!([
                {"content": "a", "status": "pending", "activeForm": "a"},
                {"content": "", "status": "completed", "activeForm": ""},
                {"content": "", "status": "pending", "activeForm": ""},
                {"content": "", "status": "pending", "activeForm": ""}
            ])
        );
        let second = map.update(&json!({"sessionUpdate": "plan", "entries": "none"}));
        let Event::ToolCall { id, input, .. } = &second[0] else {
            panic!("{second:?}");
        };
        assert_eq!(id, "h7:plan-2");
        assert_eq!(input["todos"], json!([]));
    }

    #[test]
    fn a_plan_ends_streamed_thinking_first_even_an_empty_one() {
        let mut map = Mapper::new();
        map.update(&chunk("agent_thought_chunk", ""));
        let events = map.update(&json!({"sessionUpdate": "plan", "entries": []}));
        assert_eq!(
            events[0],
            Event::Thinking {
                text: String::new()
            }
        );
        assert!(matches!(&events[1], Event::ToolCall { name, .. } if name == "TodoWrite"));
        assert!(map.flush().is_empty());
    }

    #[test]
    fn plugin_tools_go_by_their_h7_name_in_the_forms_agents_send() {
        let h7 = Some("mcp__h7__notes_search".to_string());
        // OpenCode: `h7_<plugin>_<tool>` in `name`, and as the title.
        let opencode = json!({"toolCallId": "c1", "name": "h7_notes_search",
            "title": "h7_notes_search", "kind": "other"});
        assert_eq!(h7_tool(&opencode), h7);
        assert_eq!(h7_tool(&json!({"title": "h7_notes_search"})), h7);
        // Gemini: the server and the MCP tool in the ask's `_meta`.
        let gemini = json!({"toolCallId": "c1", "title": "notes_search(query: todo)",
            "kind": "other",
            "_meta": {"gemini-cli": {"mcp": {"server_name": "h7", "tool_name": "notes_search"}}}});
        assert_eq!(h7_tool(&gemini), h7);
        assert_eq!(h7_tool(&json!({"name": "mcp_h7_notes_search"})), h7);
        assert_eq!(h7_tool(&json!({"title": "mcp__h7__notes_search"})), h7);
        for other in [
            // Gemini's tool call names no server.
            json!({"title": "notes_search(query: todo)", "kind": "other"}),
            // Another server's tools.
            json!({"name": "git_status", "kind": "other"}),
            json!({"kind": "other",
                "_meta": {"gemini-cli": {"mcp": {"server_name": "git", "tool_name": "h7_x_y"}}}}),
            // A known kind, or no `<plugin>_<tool>`.
            json!({"title": "h7_notes_search", "kind": "execute"}),
            json!({"title": "h7_notes"}),
            json!({"title": "h7_notes_search now"}),
        ] {
            assert_eq!(h7_tool(&other), None, "{other}");
        }
    }

    #[test]
    fn a_plugin_tool_call_and_its_ask_carry_its_arguments_alone() {
        let mut map = Mapper::new();
        let events = map.update(&json!({"sessionUpdate": "tool_call", "toolCallId": "c1",
            "name": "h7_notes_search", "title": "h7_notes_search", "kind": "other",
            "status": "pending", "rawInput": {"query": "todo"}}));
        assert_eq!(
            events,
            [Event::ToolCall {
                id: "c1".into(),
                name: "mcp__h7__notes_search".into(),
                input: json!({"query": "todo"}),
            }]
        );
        // OpenCode's ask: the same name and input as the endpoint's call.
        let (tool, input) = map.permission_tool(&json!({"toolCallId": "c1",
            "name": "h7_notes_search", "title": "h7_notes_search", "kind": "other",
            "rawInput": {"query": "todo"}}));
        assert_eq!(tool, "mcp__h7__notes_search");
        assert_eq!(input, json!({"query": "todo"}));
        // An ask that names only the call gets what the call said.
        let (tool, input) = map.permission_tool(&json!({"toolCallId": "c1"}));
        assert_eq!(tool, "mcp__h7__notes_search");
        assert_eq!(input, json!({"query": "todo"}));
        // Gemini's ask names the tool but sends no arguments.
        let (tool, input) = map.permission_tool(&json!({"toolCallId": "c2",
            "title": "notes_search(query: todo)", "kind": "other",
            "_meta": {"gemini-cli": {"mcp": {"server_name": "h7", "tool_name": "notes_search"}}}}));
        assert_eq!(tool, "mcp__h7__notes_search");
        assert_eq!(input, json!({}));
    }
}
