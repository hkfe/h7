//! Test helper for the Codex backend: a scripted stand-in for `codex app-server`.
//!
//! `fake_codex app-server [--version V] [--fail initialize|thread-start]
//! [--exit-delay-ms N] [-c KEY=VALUE]...`
//! - `--version V`: the version in the `initialize` user agent (default 0.162.1).
//! - `--fail initialize`: answer `initialize` with an error.
//! - `--fail thread-start`: answer `thread/start` with an error ("not signed in").
//! - `thread/resume` of thread `thread-1` opens it as `thread/start` does (no
//!   `thread/started`); any other thread id gets an error ("no rollout found").
//! - `--exit-delay-ms N`: at end of input, wait N ms before exiting 0.
//! - `--fail model-list`: answer `model/list` with an error.
//! - `-c KEY=VALUE`: accepted and echoed as `overrides` in the `initialize` result.
//!   `mcp_servers.h7.{command,args,env.KEY}` also say how to start H7's bridge
//!   (values are TOML strings and arrays of strings, read as JSON).
//!
//! Any other first argument exits with code 64. A client protocol violation
//! (not a JSON object, a `jsonrpc` member, `thread/start` before `initialized`,
//! `turn/start` before the thread exists or during a turn, `turn/interrupt`
//! naming another turn) prints one line on stderr and exits with code 70.
//!
//! The text of a `turn/start` picks the script:
//! - `approve`: a command approval request; `accept` -> `approved`, `decline` ->
//!   `denied`, `cancel` -> an interrupted turn.
//! - `edit`: the same for a file change.
//! - `read`, `plugin`, `web`: a finished tool use, then the answer.
//! - `plugin [<tool> [<json>]]` with the bridge given (`-c mcp_servers.h7.command=...`):
//!   an `mcpToolCall` item for server `h7` (default `note_add {"text":"from codex"}`).
//!   Unless the approval policy is `never`, Codex asks first, as it does before
//!   an MCP tool call: an `mcpServer/elicitation/request` (`_meta.tool_title`,
//!   `_meta.tool_params`); `decline` -> the answer `denied`, the bridge never
//!   started; `cancel` -> an interrupted turn. On `accept`, or at once under
//!   `never`, the stand-in starts the bridge in the background and makes one MCP
//!   `tools/call`, still reading its input (a `turn/interrupt` meanwhile
//!   interrupts the turn and the call's result is dropped); the answer is
//!   `tool: <the tool's text>`, or `tool failed: <text>` for an error result.
//! - `late`: a tool use completed without having started.
//! - `warn`: warning, configuration warning, failed MCP server, retried error.
//! - `slow`: one delta, then waits for `turn/interrupt`.
//! - `fail`: an error and a failed turn (`unauthorized`).
//! - `elicit`: an unsupported elicitation request; the answer tells how it was replied to.
//! - `settings`: the answer `settings: model=<m> approval=<p> sandbox=<s>`, the
//!   per-turn overrides this `turn/start` carried (`-` for an absent one).
//! - anything else: the answer `echo: <text>`.
//!
//! `model/list` answers two models, `fake-codex-1` and `fake-codex-2`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::{BufRead, Write};
use std::time::Duration;

use serde_json::{Map, Value, json};

const THREAD: &str = "thread-1";
const MODEL: &str = "fake-codex-1";

#[derive(Debug, Default)]
struct Config {
    version: Option<String>,
    fail: Option<String>,
    exit_delay_ms: u64,
    overrides: Vec<String>,
}

fn parse_args(args: &[String]) -> Result<Config, String> {
    if args.first().map(String::as_str) != Some("app-server") {
        return Err("expected `app-server`".into());
    }
    let mut config = Config::default();
    let mut it = args[1..].iter();
    while let Some(arg) = it.next() {
        let mut value = || it.next().cloned().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--version" => config.version = Some(value()?),
            "--fail" => config.fail = Some(value()?),
            "--exit-delay-ms" => {
                config.exit_delay_ms = value()?.parse().map_err(|_| "bad --exit-delay-ms")?;
            }
            "-c" => config.overrides.push(value()?),
            other => return Err(format!("unknown argument {other}")),
        }
    }
    Ok(config)
}

#[derive(Clone, Copy, PartialEq)]
enum ApprovalKind {
    Command,
    File,
}

/// What the stand-in is waiting for from the client.
enum Pending {
    Approval {
        request_id: u64,
        kind: ApprovalKind,
        item: Value,
    },
    Elicit {
        request_id: u64,
    },
    /// Codex's question before a call to H7's bridge.
    Mcp {
        request_id: u64,
        call: BridgeCall,
    },
    /// A call to H7's bridge is running.
    Bridge {
        item: Value,
    },
    Interrupt,
}

/// One `tools/call` to H7's bridge for the turn `turn`.
#[derive(Debug, Clone, PartialEq)]
struct BridgeCall {
    turn: u64,
    tool: String,
    arguments: Value,
    item: Value,
}

/// How to start H7's bridge, from the `-c mcp_servers.h7.*` overrides.
#[derive(Debug, Default, Clone, PartialEq)]
struct Bridge {
    command: String,
    args: Vec<String>,
    env: Vec<(String, String)>,
}

/// The bridge the overrides describe; `None` without a `command`.
fn bridge_from(overrides: &[String]) -> Option<Bridge> {
    let mut bridge = Bridge::default();
    let mut found = false;
    for item in overrides {
        let Some((key, value)) = item.split_once('=') else {
            continue;
        };
        let Some(key) = key.strip_prefix("mcp_servers.h7.") else {
            continue;
        };
        // TOML basic strings, arrays of them and integers are JSON as written here.
        let value: Value = serde_json::from_str(value).ok()?;
        match key {
            "command" => {
                bridge.command = value.as_str()?.to_owned();
                found = true;
            }
            "args" => {
                bridge.args = value
                    .as_array()?
                    .iter()
                    .map(|a| a.as_str().map(str::to_owned))
                    .collect::<Option<_>>()?;
            }
            _ => {
                if let Some(name) = key.strip_prefix("env.") {
                    bridge
                        .env
                        .push((name.to_owned(), value.as_str()?.to_owned()));
                }
            }
        }
    }
    found.then_some(bridge)
}

/// Starts the bridge, makes one `tools/call` and returns the tool's text and
/// whether it was an error result.
fn call_bridge(bridge: &Bridge, tool: &str, arguments: &Value) -> Result<(String, bool), String> {
    use std::process::{Command, Stdio};
    let mut child = Command::new(&bridge.command)
        .args(&bridge.args)
        .envs(bridge.env.iter().cloned())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("cannot start {}: {e}", bridge.command))?;
    {
        let mut stdin = child.stdin.take().unwrap();
        let lines = [
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
                "protocolVersion": "2025-06-18", "capabilities": {},
                "clientInfo": {"name": "fake_codex", "version": "0"}}}),
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
                "params": {"name": tool, "arguments": arguments}}),
        ];
        for line in lines {
            writeln!(stdin, "{line}").map_err(|e| format!("the bridge closed its input: {e}"))?;
        }
        // Dropping stdin ends the bridge's input: it answers what it has and exits.
    }
    let output = child.wait_with_output().map_err(|e| e.to_string())?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let reply = stdout
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find(|v| v["id"] == 2)
        .ok_or_else(|| format!("the bridge made no reply to tools/call: {stdout}"))?;
    if let Some(error) = reply.get("error") {
        return Ok((
            error["message"].as_str().unwrap_or("error").to_owned(),
            true,
        ));
    }
    let text = reply["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    Ok((text, reply["result"]["isError"] == json!(true)))
}

struct State {
    config: Config,
    initialized: bool,
    thread: Option<()>,
    cwd: String,
    sandbox: Value,
    approval_policy: Value,
    /// The overrides the latest `turn/start` carried, as the `settings` script reports them.
    settings: String,
    turns: u64,
    items: u64,
    requests: u64,
    tokens: (u64, u64),
    /// The turn in flight (its number) and what it waits for.
    turn: Option<(u64, Option<Pending>)>,
    /// Bridge calls to start, taken by the main loop.
    jobs: Vec<BridgeCall>,
}

impl State {
    fn new(config: Config) -> Self {
        State {
            config,
            initialized: false,
            thread: None,
            cwd: ".".into(),
            sandbox: Value::Null,
            approval_policy: Value::Null,
            settings: String::new(),
            turns: 0,
            items: 0,
            requests: 0,
            tokens: (0, 0),
            turn: None,
            jobs: Vec::new(),
        }
    }

    fn next_item(&mut self) -> String {
        self.items += 1;
        format!("item-{}", self.items)
    }

    fn next_request(&mut self) -> u64 {
        let id = self.requests;
        self.requests += 1;
        id
    }

    fn turn_id(&self) -> String {
        format!("turn-{}", self.turns)
    }

    /// A notification carrying `threadId` and `turnId` besides `params`.
    fn note(&self, method: &str, params: Value) -> Value {
        let mut params = params;
        let obj = params.as_object_mut().unwrap();
        obj.insert("threadId".into(), json!(THREAD));
        obj.insert("turnId".into(), json!(self.turn_id()));
        json!({"method": method, "params": params})
    }

    fn status(&self, status: Value) -> Value {
        json!({"method": "thread/status/changed", "params": {"threadId": THREAD, "status": status}})
    }

    fn idle(&self) -> Value {
        self.status(json!({"type": "idle"}))
    }

    fn item_event(&self, method: &str, item: Value) -> Value {
        self.note(method, json!({"item": item}))
    }

    fn completed(&mut self, status: &str, items: Vec<Value>, error: Value) -> Vec<Value> {
        self.turn = None;
        vec![
            self.idle(),
            json!({"method": "turn/completed", "params": {
                "threadId": THREAD,
                "turn": {"id": self.turn_id(), "items": items, "status": status, "error": error}
            }}),
        ]
    }

    fn interrupted(&mut self) -> Vec<Value> {
        self.completed("interrupted", vec![], Value::Null)
    }

    /// The agent's answer `text` and the end of the turn.
    fn answer(&mut self, text: &str) -> Vec<Value> {
        let id = self.next_item();
        let mut out = vec![self.item_event(
            "item/started",
            json!({"type": "agentMessage", "id": id, "text": "", "phase": "final_answer"}),
        )];
        let cut = text.char_indices().nth(3).map(|(i, _)| i);
        let parts: Vec<&str> = match cut {
            Some(i) => vec![&text[..i], &text[i..]],
            None => vec![text],
        };
        for part in parts {
            out.push(self.note(
                "item/agentMessage/delta",
                json!({"itemId": id, "delta": part}),
            ));
        }
        let message =
            json!({"type": "agentMessage", "id": id, "text": text, "phase": "final_answer"});
        out.push(self.item_event("item/completed", message.clone()));
        self.tokens.0 += 100;
        self.tokens.1 += 10;
        let usage = |i: u64, o: u64| json!({"totalTokens": i + o, "inputTokens": i, "cachedInputTokens": 0, "outputTokens": o, "reasoningOutputTokens": 0});
        out.push(self.note(
            "thread/tokenUsage/updated",
            json!({"tokenUsage": {"total": usage(self.tokens.0, self.tokens.1), "last": usage(100, 10), "modelContextWindow": 100000}}),
        ));
        out.push(json!({"method": "account/rateLimits/updated", "params": {
            "rateLimits": {"planType": "secret-plan", "credits": {"balance": "secret-balance"}}}}));
        out.extend(self.completed("completed", vec![message], Value::Null));
        out
    }

    fn command_item(
        &mut self,
        command: &str,
        actions: Value,
        done: Option<(&str, Value, Value)>,
    ) -> Value {
        let id = format!("item-{}", self.items);
        let (status, output, code) = done.unwrap_or(("inProgress", Value::Null, Value::Null));
        json!({"type": "commandExecution", "id": id, "command": command, "cwd": self.cwd,
            "status": status, "commandActions": actions, "aggregatedOutput": output, "exitCode": code})
    }

    fn start_turn(&mut self, id: &Value, text: &str) -> Vec<Value> {
        self.turns += 1;
        let turn = self.turn_id();
        self.turn = Some((self.turns, None));
        let mut out = vec![
            json!({"id": id, "result": {"turn": {"id": turn, "items": [], "status": "inProgress", "error": null}}}),
            self.status(json!({"type": "active", "activeFlags": []})),
            json!({"method": "turn/started", "params": {"threadId": THREAD, "turn": {"id": turn, "items": [], "status": "inProgress", "error": null}}}),
        ];
        let user = json!({"type": "userMessage", "id": self.next_item(), "content": [{"type": "text", "text": text}]});
        out.push(self.item_event("item/started", user.clone()));
        out.push(self.item_event("item/completed", user));
        let unknown = json!([{"type": "unknown", "command": "echo hi"}]);
        let bridge = bridge_from(&self.config.overrides);
        let read = json!([{"type": "read", "command": "cat note.txt", "name": "note.txt", "path": "note.txt"}]);
        match text {
            "approve" => {
                out.push(
                    self.status(json!({"type": "active", "activeFlags": ["waitingOnApproval"]})),
                );
                let n = self.next_item();
                let item = self.command_item("echo hi", unknown.clone(), None);
                out.push(self.item_event("item/started", item.clone()));
                let request_id = self.next_request();
                out.push(json!({"method": "item/commandExecution/requestApproval", "id": request_id, "params": {
                    "kind": "command", "threadId": THREAD, "turnId": turn, "itemId": n, "command": "echo hi",
                    "cwd": self.cwd, "commandActions": unknown, "availableDecisions": ["accept", "cancel"]}}));
                self.turn = Some((
                    self.turns,
                    Some(Pending::Approval {
                        request_id,
                        kind: ApprovalKind::Command,
                        item,
                    }),
                ));
            }
            "edit" => {
                let n = self.next_item();
                let item = json!({"type": "fileChange", "id": n, "status": "inProgress",
                    "changes": [{"path": "note.txt", "kind": {"type": "update", "move_path": null}, "diff": "-a\n+b\n"}]});
                out.push(self.item_event("item/started", item.clone()));
                let request_id = self.next_request();
                out.push(json!({"method": "item/fileChange/requestApproval", "id": request_id, "params": {
                    "threadId": THREAD, "turnId": turn, "itemId": n, "startedAtMs": 0, "reason": null}}));
                self.turn = Some((
                    self.turns,
                    Some(Pending::Approval {
                        request_id,
                        kind: ApprovalKind::File,
                        item,
                    }),
                ));
            }
            "read" | "late" => {
                self.next_item();
                let done = self.command_item(
                    "cat note.txt",
                    read,
                    Some(("completed", json!("h7 fixture\n"), json!(0))),
                );
                if text == "read" {
                    let mut started = done.clone();
                    started["status"] = json!("inProgress");
                    started["aggregatedOutput"] = Value::Null;
                    started["exitCode"] = Value::Null;
                    out.push(self.item_event("item/started", started));
                }
                out.push(self.item_event("item/completed", done));
                out.extend(self.answer(if text == "read" { "h7 fixture" } else { "late" }));
            }
            t if bridge.is_some() && (t == "plugin" || t.starts_with("plugin ")) => {
                let rest = t["plugin".len()..].trim();
                let (tool, arguments) = match rest.split_once(char::is_whitespace) {
                    Some((tool, json)) => (
                        tool.to_owned(),
                        serde_json::from_str(json.trim()).unwrap_or(Value::Null),
                    ),
                    None if !rest.is_empty() => (rest.to_owned(), json!({})),
                    None => ("note_add".to_owned(), json!({"text": "from codex"})),
                };
                let n = self.next_item();
                let item = json!({"type": "mcpToolCall", "id": n, "server": "h7", "tool": tool,
                    "arguments": arguments, "status": "inProgress", "result": null, "error": null});
                out.push(self.item_event("item/started", item.clone()));
                let call = BridgeCall {
                    turn: self.turns,
                    tool: tool.clone(),
                    arguments: arguments.clone(),
                    item,
                };
                if self.approval_policy == json!("never") {
                    self.start_bridge(call);
                } else {
                    let request_id = self.next_request();
                    out.push(json!({"method": "mcpServer/elicitation/request", "id": request_id,
                        "params": {"threadId": THREAD, "turnId": turn, "serverName": "h7", "mode": "form",
                            "message": format!("Allow the h7 MCP server to run tool \"{tool}\"?"),
                            "requestedSchema": {"type": "object", "properties": {}},
                            "_meta": {"codex_approval_kind": "mcp_tool_call", "tool_title": tool,
                                "tool_params": arguments}}}));
                    self.turn = Some((self.turns, Some(Pending::Mcp { request_id, call })));
                }
            }
            "plugin" => {
                let n = self.next_item();
                let mut item = json!({"type": "mcpToolCall", "id": n, "server": "h7", "tool": "note_add",
                    "arguments": {"text": "x"}, "status": "inProgress", "result": null, "error": null});
                out.push(self.item_event("item/started", item.clone()));
                item["status"] = json!("completed");
                item["result"] = json!({"content": [{"type": "text", "text": "ok"}]});
                out.push(self.item_event("item/completed", item));
                out.extend(self.answer("noted"));
            }
            "web" => {
                let n = self.next_item();
                let item = json!({"type": "webSearch", "id": n, "query": "h7", "action": null, "results": null});
                out.push(self.item_event("item/started", item.clone()));
                out.push(self.item_event("item/completed", item));
                out.extend(self.answer("searched"));
            }
            "warn" => {
                out.push(json!({"method": "warning", "params": {"message": "slow network", "threadId": THREAD}}));
                out.push(json!({"method": "configWarning", "params": {"summary": "unknown key x", "details": null, "path": null, "range": null}}));
                out.push(json!({"method": "mcpServer/startupStatus/updated", "params": {"threadId": THREAD, "name": "mcp_a", "status": "failed", "error": "spawn failed", "failureReason": null}}));
                out.push(self.note(
                    "error",
                    json!({"willRetry": true, "error": {"message": "overloaded"}}),
                ));
                out.extend(self.answer("warned"));
            }
            "slow" => {
                let n = self.next_item();
                out.push(self.item_event(
                    "item/started",
                    json!({"type": "agentMessage", "id": n, "text": "", "phase": "final_answer"}),
                ));
                out.push(self.note(
                    "item/agentMessage/delta",
                    json!({"itemId": n, "delta": "working"}),
                ));
                self.turn = Some((self.turns, Some(Pending::Interrupt)));
            }
            "fail" => {
                let error =
                    json!({"message": "model unavailable", "codexErrorInfo": "unauthorized"});
                out.push(self.note(
                    "error",
                    json!({"willRetry": false, "error": {"message": "model unavailable"}}),
                ));
                out.extend(self.completed("failed", vec![], error));
            }
            "elicit" => {
                let request_id = self.next_request();
                out.push(
                    json!({"method": "mcpServer/elicitation/request", "id": request_id,
                    "params": {"threadId": THREAD, "message": "continue?"}}),
                );
                self.turn = Some((self.turns, Some(Pending::Elicit { request_id })));
            }
            "settings" => {
                let line = format!("settings: {}", self.settings);
                out.extend(self.answer(&line));
            }
            other => out.extend(self.answer(&format!("echo: {other}"))),
        }
        out
    }

    fn respond(&mut self, id: &Value, msg: &Map<String, Value>) -> Result<Vec<Value>, String> {
        let Some((_, Some(pending))) = self.turn.take() else {
            return Err(format!("unexpected response {id}"));
        };
        let (request_id, kind) = match &pending {
            Pending::Approval {
                request_id, kind, ..
            } => (*request_id, Some(*kind)),
            Pending::Elicit { request_id } | Pending::Mcp { request_id, .. } => (*request_id, None),
            Pending::Bridge { .. } | Pending::Interrupt => {
                return Err(format!("unexpected response {id}"));
            }
        };
        if *id != json!(request_id) {
            return Err(format!("response {id} answers no request"));
        }
        self.turn = Some((self.turns, None));
        let mut out = vec![
            json!({"method": "serverRequest/resolved", "params": {"threadId": THREAD, "requestId": request_id}}),
        ];
        if let Pending::Mcp { call, .. } = pending {
            let action = msg
                .get("result")
                .and_then(|r| r.get("action"))
                .and_then(Value::as_str);
            match action {
                Some("accept") => self.start_bridge(call),
                Some("decline") => {
                    let mut item = call.item;
                    item["status"] = json!("failed");
                    item["error"] = json!({"message": "user rejected MCP tool call"});
                    out.push(self.item_event("item/completed", item));
                    out.extend(self.answer("denied"));
                }
                Some("cancel") => out.extend(self.interrupted()),
                other => return Err(format!("bad elicitation action {other:?}")),
            }
            return Ok(out);
        }
        let (Pending::Approval { item, .. }, Some(kind)) = (&pending, kind) else {
            let text = if msg.contains_key("error") {
                "elicitation: error"
            } else {
                "elicitation: result"
            };
            out.extend(self.answer(text));
            return Ok(out);
        };
        let decision = msg
            .get("result")
            .and_then(|r| r.get("decision"))
            .and_then(Value::as_str);
        let (status, text, output, code) = match decision {
            Some("accept") => ("completed", "approved", json!("hi\n"), json!(0)),
            Some("decline") => ("declined", "denied", Value::Null, Value::Null),
            Some("cancel") => {
                out.extend(self.interrupted());
                return Ok(out);
            }
            other => return Err(format!("bad approval decision {other:?}")),
        };
        let mut item = item.clone();
        item["status"] = json!(status);
        if kind == ApprovalKind::Command {
            item["aggregatedOutput"] = output;
            item["exitCode"] = code;
        }
        out.push(self.item_event("item/completed", item));
        out.extend(self.answer(text));
        Ok(out)
    }
}

impl State {
    /// Queues a bridge call for the main loop; the turn waits for its result.
    fn start_bridge(&mut self, call: BridgeCall) {
        self.turn = Some((
            self.turns,
            Some(Pending::Bridge {
                item: call.item.clone(),
            }),
        ));
        self.jobs.push(call);
    }

    /// The result of a bridge call for turn `turn`: the tool use completes and
    /// the turn ends with the answer. Dropped if that turn is over.
    fn bridge_done(&mut self, turn: u64, result: Result<(String, bool), String>) -> Vec<Value> {
        let item = match &self.turn {
            Some((t, Some(Pending::Bridge { item }))) if *t == turn => item.clone(),
            _ => return Vec::new(),
        };
        self.turn = Some((turn, None));
        let mut item = item;
        let text = match result {
            Ok((text, false)) => {
                item["status"] = json!("completed");
                item["result"] = json!({"content": [{"type": "text", "text": text}]});
                format!("tool: {text}")
            }
            Ok((text, true)) | Err(text) => {
                item["status"] = json!("failed");
                item["error"] = json!({"message": text});
                format!("tool failed: {text}")
            }
        };
        let mut out = vec![self.item_event("item/completed", item)];
        out.extend(self.answer(&text));
        out
    }
}

fn step(state: &mut State, line: &str) -> Result<Vec<String>, String> {
    let value: Value = serde_json::from_str(line).map_err(|e| format!("not JSON: {e}"))?;
    let Value::Object(msg) = &value else {
        return Err(format!("not a JSON object: {line}"));
    };
    if msg.contains_key("jsonrpc") {
        return Err("a line carries a jsonrpc member".into());
    }
    let out = match (msg.get("method").and_then(Value::as_str), msg.get("id")) {
        (None, Some(id)) => state.respond(id, msg)?,
        (None, None) => return Err(format!("neither method nor id: {line}")),
        (Some(method), None) => {
            if method == "initialized" {
                state.initialized = true;
            }
            vec![]
        }
        (Some(method), Some(id)) => request(state, method, id, msg)?,
    };
    Ok(out.iter().map(Value::to_string).collect())
}

fn request(
    state: &mut State,
    method: &str,
    id: &Value,
    msg: &Map<String, Value>,
) -> Result<Vec<Value>, String> {
    let params = msg.get("params").cloned().unwrap_or(Value::Null);
    let error = |code: i64, message: &str| {
        vec![json!({"id": id, "error": {"code": code, "message": message}})]
    };
    Ok(match method {
        "initialize" => {
            if state.config.fail.as_deref() == Some("initialize") {
                return Ok(error(-32000, "initialize refused"));
            }
            let version = state
                .config
                .version
                .clone()
                .unwrap_or_else(|| "0.162.1".into());
            vec![
                json!({"id": id, "result": {"userAgent": format!("h7/{version} (stand-in)"),
                    "codexHome": "REDACTED_PATH", "platformFamily": "test", "platformOs": "test",
                    "overrides": state.config.overrides}}),
                json!({"method": "remoteControl/status/changed", "params": {"status": "disabled",
                    "serverName": "secret-host", "installationId": "secret-installation", "environmentId": null}}),
            ]
        }
        "thread/start" => {
            if !state.initialized {
                return Err("thread/start before initialized".into());
            }
            if state.config.fail.as_deref() == Some("thread-start") {
                return Ok(error(-32000, "not signed in"));
            }
            state.thread = Some(());
            state.cwd = params
                .get("cwd")
                .and_then(Value::as_str)
                .unwrap_or(".")
                .to_string();
            state.sandbox = params.get("sandbox").cloned().unwrap_or(Value::Null);
            state.approval_policy = params.get("approvalPolicy").cloned().unwrap_or(Value::Null);
            let thread = json!({"id": THREAD, "model": MODEL});
            vec![
                json!({"id": id, "result": {"thread": thread, "model": MODEL,
                    "approvalPolicy": state.approval_policy, "sandbox": state.sandbox}}),
                json!({"method": "thread/started", "params": {"thread": thread}}),
            ]
        }
        "thread/resume" => {
            if !state.initialized {
                return Err("thread/resume before initialized".into());
            }
            let wanted = params.get("threadId").and_then(Value::as_str).unwrap_or("");
            if wanted != THREAD {
                return Ok(error(
                    -32600,
                    &format!("no rollout found for thread id {wanted}"),
                ));
            }
            state.thread = Some(());
            state.cwd = params
                .get("cwd")
                .and_then(Value::as_str)
                .unwrap_or(".")
                .to_string();
            state.sandbox = params.get("sandbox").cloned().unwrap_or(Value::Null);
            state.approval_policy = params.get("approvalPolicy").cloned().unwrap_or(Value::Null);
            let model = params.get("model").and_then(Value::as_str).unwrap_or(MODEL);
            vec![
                json!({"id": id, "result": {"thread": {"id": THREAD, "model": model, "turns": []},
                "model": model, "approvalPolicy": state.approval_policy, "sandbox": state.sandbox}}),
            ]
        }
        "turn/start" => {
            if state.thread.is_none() {
                return Err("turn/start before thread/start".into());
            }
            if state.turn.is_some() {
                return Err("turn/start during a turn".into());
            }
            let text = params["input"][0]["text"]
                .as_str()
                .unwrap_or("")
                .to_string();
            let sandbox = params["sandboxPolicy"]["type"].as_str().unwrap_or("-");
            state.settings = format!(
                "model={} approval={} sandbox={sandbox}",
                params["model"].as_str().unwrap_or("-"),
                params["approvalPolicy"].as_str().unwrap_or("-"),
            );
            state.start_turn(id, &text)
        }
        "model/list" => {
            if state.thread.is_none() {
                return Err("model/list before thread/start".into());
            }
            if state.config.fail.as_deref() == Some("model-list") {
                return Ok(error(-32000, "model list unavailable"));
            }
            vec![json!({"id": id, "result": {"data": [
                {"id": "fake-codex-1", "model": "fake-codex-1", "isDefault": true, "hidden": false},
                {"id": "fake-codex-2", "model": "fake-codex-2", "isDefault": false, "hidden": false},
                {"id": "fake-codex-hidden", "model": "fake-codex-hidden", "isDefault": false, "hidden": true},
            ], "nextCursor": null}})]
        }
        "turn/interrupt" => match &state.turn {
            None => error(-32600, "no active turn"),
            Some(_) => {
                if params["turnId"] != json!(state.turn_id()) {
                    return Err(format!("turn/interrupt names {}", params["turnId"]));
                }
                let mut out = vec![json!({"id": id, "result": {}})];
                out.extend(state.interrupted());
                out
            }
        },
        _ => error(-32601, "unknown method"),
    })
}

/// What the main loop of the stand-in reacts to.
enum Input {
    Line(String),
    Eof,
    Bridge {
        turn: u64,
        result: Result<(String, bool), String>,
    },
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let config = match parse_args(&args) {
        Ok(config) => config,
        Err(message) => {
            eprintln!("fake_codex: {message}");
            std::process::exit(64);
        }
    };
    let delay = Duration::from_millis(config.exit_delay_ms);
    let bridge = bridge_from(&config.overrides);
    let mut state = State::new(config);
    let mut out = std::io::stdout().lock();
    // Input lines and bridge results arrive on one channel, so a running
    // bridge call never stops the stand-in from reading its input.
    let (tx, rx) = std::sync::mpsc::channel::<Input>();
    let stdin_tx = tx.clone();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if stdin_tx.send(Input::Line(line)).is_err() {
                return;
            }
        }
        let _ = stdin_tx.send(Input::Eof);
    });
    while let Ok(input) = rx.recv() {
        let result = match input {
            Input::Eof => break,
            Input::Line(line) if line.trim().is_empty() => continue,
            Input::Line(line) => step(&mut state, &line),
            Input::Bridge { turn, result } => Ok(state
                .bridge_done(turn, result)
                .iter()
                .map(Value::to_string)
                .collect()),
        };
        for call in state.jobs.drain(..) {
            let (tx, bridge) = (tx.clone(), bridge.clone());
            std::thread::spawn(move || {
                let result = match &bridge {
                    Some(bridge) => call_bridge(bridge, &call.tool, &call.arguments),
                    None => Err("no bridge".to_owned()),
                };
                let _ = tx.send(Input::Bridge {
                    turn: call.turn,
                    result,
                });
            });
        }
        match result {
            Ok(lines) => {
                for l in lines {
                    writeln!(out, "{l}").unwrap();
                }
                out.flush().unwrap();
            }
            Err(message) => {
                eprintln!("fake_codex: protocol violation: {message}");
                std::process::exit(70);
            }
        }
    }
    std::thread::sleep(delay);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh() -> State {
        State::new(Config::default())
    }

    fn feed(state: &mut State, line: &str) -> Vec<Value> {
        step(state, line)
            .unwrap_or_else(|e| panic!("violation on {line}: {e}"))
            .iter()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    fn methods(lines: &[String]) -> Vec<String> {
        lines
            .iter()
            .map(|l| {
                let v: Value = serde_json::from_str(l).unwrap();
                name_of(&v)
            })
            .collect()
    }

    fn name_of(v: &Value) -> String {
        if let Some(m) = v.get("method").and_then(Value::as_str) {
            m.to_string()
        } else if v.get("error").is_some() {
            "error-response".into()
        } else {
            "response".into()
        }
    }

    fn names(v: &[Value]) -> Vec<String> {
        v.iter().map(name_of).collect()
    }

    fn ready() -> State {
        let mut s = fresh();
        feed(&mut s, r#"{"id":1,"method":"initialize","params":{}}"#);
        feed(&mut s, r#"{"method":"initialized"}"#);
        feed(
            &mut s,
            r#"{"id":2,"method":"thread/start","params":{"cwd":"/w","sandbox":"read-only","approvalPolicy":"never"}}"#,
        );
        s
    }

    fn turn(s: &mut State, id: u64, text: &str) -> Vec<Value> {
        feed(
            s,
            &format!(
                r#"{{"id":{id},"method":"turn/start","params":{{"threadId":"thread-1","input":[{{"type":"text","text":"{text}"}}]}}}}"#
            ),
        )
    }

    fn find<'a>(v: &'a [Value], method: &str) -> &'a Value {
        v.iter()
            .find(|x| x["method"] == method)
            .unwrap_or_else(|| panic!("no {method}"))
    }

    #[test]
    fn model_list_and_settings() {
        let mut s = ready();
        let out = feed(&mut s, r#"{"id":3,"method":"model/list","params":{}}"#);
        let ids: Vec<&str> = out[0]["result"]["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["fake-codex-1", "fake-codex-2", "fake-codex-hidden"]);
        let out = feed(
            &mut s,
            r#"{"id":4,"method":"turn/start","params":{"threadId":"thread-1","model":"m","approvalPolicy":"never","sandboxPolicy":{"type":"readOnly"},"input":[{"type":"text","text":"settings"}]}}"#,
        );
        let done = last_completed(&out);
        assert!(
            done.to_string()
                .contains("settings: model=m approval=never sandbox=readOnly"),
            "{done}"
        );
    }

    #[test]
    fn handshake() {
        let mut s = fresh();
        let out = step(&mut s, r#"{"id":1,"method":"initialize","params":{}}"#).unwrap();
        assert_eq!(methods(&out), ["response", "remoteControl/status/changed"]);
        let v: Value = serde_json::from_str(&out[0]).unwrap();
        assert_eq!(v["result"]["userAgent"], "h7/0.162.1 (stand-in)");
        assert_eq!(v["result"]["overrides"], json!([]));
        assert!(
            step(&mut s, r#"{"method":"initialized"}"#)
                .unwrap()
                .is_empty()
        );
        let out = step(
            &mut s,
            r#"{"id":2,"method":"thread/start","params":{"cwd":"/w","sandbox":"read-only","approvalPolicy":"never"}}"#,
        )
        .unwrap();
        assert_eq!(methods(&out), ["response", "thread/started"]);
        let v: Value = serde_json::from_str(&out[0]).unwrap();
        assert_eq!(v["result"]["thread"]["id"], "thread-1");
        assert_eq!(v["result"]["model"], "fake-codex-1");
        assert_eq!(v["result"]["sandbox"], "read-only");
    }

    #[test]
    fn overrides_and_version() {
        let args: Vec<String> = [
            "app-server",
            "-c",
            "a=1",
            "-c",
            "b=\"x\"",
            "--version",
            "0.135.0",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let mut s = State::new(parse_args(&args).unwrap());
        let out = feed(&mut s, r#"{"id":1,"method":"initialize","params":{}}"#);
        assert_eq!(out[0]["result"]["overrides"], json!(["a=1", "b=\"x\""]));
        assert_eq!(out[0]["result"]["userAgent"], "h7/0.135.0 (stand-in)");
        assert!(parse_args(&["other".to_string()]).is_err());
    }

    #[test]
    fn fail_flags() {
        let args: Vec<String> = ["app-server", "--fail", "initialize"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let mut s = State::new(parse_args(&args).unwrap());
        let out = feed(&mut s, r#"{"id":1,"method":"initialize","params":{}}"#);
        assert_eq!(names(&out), ["error-response"]);
        assert_eq!(out[0]["error"]["message"], "initialize refused");

        let args: Vec<String> = ["app-server", "--fail", "thread-start"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let mut s = State::new(parse_args(&args).unwrap());
        feed(&mut s, r#"{"id":1,"method":"initialize","params":{}}"#);
        feed(&mut s, r#"{"method":"initialized"}"#);
        let out = feed(&mut s, r#"{"id":2,"method":"thread/start","params":{}}"#);
        assert_eq!(names(&out), ["error-response"]);
        assert_eq!(out[0]["error"]["message"], "not signed in");
    }

    #[test]
    fn echo_turns() {
        let mut s = ready();
        let out = turn(&mut s, 3, "hello");
        assert_eq!(
            names(&out),
            [
                "response",
                "thread/status/changed",
                "turn/started",
                "item/started",
                "item/completed",
                "item/started",
                "item/agentMessage/delta",
                "item/agentMessage/delta",
                "item/completed",
                "thread/tokenUsage/updated",
                "account/rateLimits/updated",
                "thread/status/changed",
                "turn/completed",
            ]
        );
        assert_eq!(out[0]["result"]["turn"]["id"], "turn-1");
        assert_eq!(out[6]["params"]["delta"], "ech");
        assert_eq!(out[7]["params"]["delta"], "o: hello");
        let done = &out[12]["params"]["turn"];
        assert_eq!(done["status"], "completed");
        assert_eq!(done["items"].as_array().unwrap().len(), 1);
        assert_eq!(done["items"][0]["text"], "echo: hello");
        let total = &out[9]["params"]["tokenUsage"]["total"];
        assert_eq!(
            (
                total["inputTokens"].as_u64(),
                total["outputTokens"].as_u64()
            ),
            (Some(100), Some(10))
        );
        let out = turn(&mut s, 4, "again");
        assert_eq!(out[0]["result"]["turn"]["id"], "turn-2");
        let total = &find(&out, "thread/tokenUsage/updated")["params"]["tokenUsage"]["total"];
        assert_eq!(
            (
                total["inputTokens"].as_u64(),
                total["outputTokens"].as_u64()
            ),
            (Some(200), Some(20))
        );
    }

    #[test]
    fn approve_flow() {
        let mut s = ready();
        let out = turn(&mut s, 3, "approve");
        let req = out.last().unwrap();
        assert_eq!(req["method"], "item/commandExecution/requestApproval");
        assert_eq!(req["id"], json!(0));
        assert_eq!(req["params"]["command"], "echo hi");
        assert_eq!(req["params"]["commandActions"][0]["type"], "unknown");

        let out = feed(&mut s, r#"{"id":0,"result":{"decision":"accept"}}"#);
        assert_eq!(out[0]["method"], "serverRequest/resolved");
        let done = find(&out, "item/completed");
        assert_eq!(done["params"]["item"]["status"], "completed");
        assert_eq!(done["params"]["item"]["exitCode"], 0);
        assert_eq!(last_completed(&out)["params"]["item"]["text"], "approved");

        // Second approval of the process uses request id 1.
        let out = turn(&mut s, 4, "approve");
        assert_eq!(out.last().unwrap()["id"], json!(1));
        let out = feed(&mut s, r#"{"id":1,"result":{"decision":"decline"}}"#);
        assert_eq!(
            find(&out, "item/completed")["params"]["item"]["status"],
            "declined"
        );
        assert_eq!(last_completed(&out)["params"]["item"]["text"], "denied");

        turn(&mut s, 5, "approve");
        let out = feed(&mut s, r#"{"id":2,"result":{"decision":"cancel"}}"#);
        assert_eq!(
            find(&out, "turn/completed")["params"]["turn"]["status"],
            "interrupted"
        );
    }

    #[test]
    fn edit_flow() {
        let mut s = ready();
        let out = turn(&mut s, 3, "edit");
        let started = out
            .iter()
            .find(|v| v["method"] == "item/started" && v["params"]["item"]["type"] == "fileChange")
            .unwrap();
        assert_eq!(
            started["params"]["item"]["changes"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        let req = out.last().unwrap();
        assert_eq!(req["method"], "item/fileChange/requestApproval");
        assert_eq!(req["params"]["itemId"], started["params"]["item"]["id"]);
        let out = feed(&mut s, r#"{"id":0,"result":{"decision":"accept"}}"#);
        assert_eq!(
            find(&out, "item/completed")["params"]["item"]["status"],
            "completed"
        );
        assert_eq!(last_completed(&out)["params"]["item"]["text"], "approved");
        turn(&mut s, 4, "edit");
        let out = feed(&mut s, r#"{"id":1,"result":{"decision":"decline"}}"#);
        assert_eq!(
            find(&out, "item/completed")["params"]["item"]["status"],
            "declined"
        );
        assert_eq!(last_completed(&out)["params"]["item"]["text"], "denied");
    }

    fn last_completed(v: &[Value]) -> &Value {
        v.iter().rfind(|x| x["method"] == "item/completed").unwrap()
    }

    fn item_methods(out: &[Value], kind: &str) -> Vec<String> {
        out.iter()
            .filter(|v| v["params"]["item"]["type"] == kind)
            .map(name_of)
            .collect()
    }

    #[test]
    fn read_plugin_web_late() {
        let mut s = ready();
        let out = turn(&mut s, 3, "read");
        assert_eq!(
            item_methods(&out, "commandExecution"),
            ["item/started", "item/completed"]
        );
        let c = out
            .iter()
            .find(|v| {
                v["params"]["item"]["type"] == "commandExecution" && v["method"] == "item/completed"
            })
            .unwrap();
        assert_eq!(c["params"]["item"]["commandActions"][0]["type"], "read");
        assert_eq!(c["params"]["item"]["aggregatedOutput"], "h7 fixture\n");
        assert_eq!(
            find(&out, "turn/completed")["params"]["turn"]["items"][0]["text"],
            "h7 fixture"
        );

        let out = turn(&mut s, 4, "plugin");
        assert_eq!(
            item_methods(&out, "mcpToolCall"),
            ["item/started", "item/completed"]
        );
        let c = out
            .iter()
            .find(|v| {
                v["params"]["item"]["type"] == "mcpToolCall" && v["method"] == "item/completed"
            })
            .unwrap();
        assert_eq!(c["params"]["item"]["server"], "h7");
        assert_eq!(c["params"]["item"]["result"]["content"][0]["text"], "ok");
        assert_eq!(
            find(&out, "turn/completed")["params"]["turn"]["items"][0]["text"],
            "noted"
        );

        let out = turn(&mut s, 5, "web");
        assert_eq!(
            item_methods(&out, "webSearch"),
            ["item/started", "item/completed"]
        );
        assert_eq!(
            find(&out, "turn/completed")["params"]["turn"]["items"][0]["text"],
            "searched"
        );

        let out = turn(&mut s, 6, "late");
        assert_eq!(item_methods(&out, "commandExecution"), ["item/completed"]);
        assert_eq!(
            find(&out, "turn/completed")["params"]["turn"]["items"][0]["text"],
            "late"
        );
    }

    #[test]
    fn warn_script() {
        let mut s = ready();
        let out = turn(&mut s, 3, "warn");
        let at = out.iter().position(|v| v["method"] == "warning").unwrap();
        assert_eq!(
            names(&out[at..at + 4]),
            [
                "warning",
                "configWarning",
                "mcpServer/startupStatus/updated",
                "error"
            ]
        );
        assert_eq!(out[at + 3]["params"]["willRetry"], true);
        assert_eq!(
            find(&out, "turn/completed")["params"]["turn"]["items"][0]["text"],
            "warned"
        );
    }

    #[test]
    fn slow_and_interrupt() {
        let mut s = ready();
        let out = turn(&mut s, 3, "slow");
        assert_eq!(out.last().unwrap()["method"], "item/agentMessage/delta");
        assert_eq!(out.last().unwrap()["params"]["delta"], "working");
        assert!(out.iter().all(|v| v["method"] != "turn/completed"));
        let out = feed(
            &mut s,
            r#"{"id":4,"method":"turn/interrupt","params":{"threadId":"thread-1","turnId":"turn-1"}}"#,
        );
        assert_eq!(
            names(&out),
            ["response", "thread/status/changed", "turn/completed"]
        );
        assert_eq!(out[0]["result"], json!({}));
        assert_eq!(out[2]["params"]["turn"]["status"], "interrupted");
        assert_eq!(out[2]["params"]["turn"]["items"], json!([]));
        let out = feed(
            &mut s,
            r#"{"id":5,"method":"turn/interrupt","params":{"threadId":"thread-1","turnId":"turn-1"}}"#,
        );
        assert_eq!(names(&out), ["error-response"]);
    }

    #[test]
    fn fail_turn() {
        let mut s = ready();
        let out = turn(&mut s, 3, "fail");
        let at = out.iter().position(|v| v["method"] == "error").unwrap();
        assert_eq!(out[at]["params"]["willRetry"], false);
        let done = &out.last().unwrap()["params"]["turn"];
        assert_eq!(out.last().unwrap()["method"], "turn/completed");
        assert_eq!(done["status"], "failed");
        assert_eq!(done["error"]["codexErrorInfo"], "unauthorized");
    }

    #[test]
    fn elicit() {
        let mut s = ready();
        let out = turn(&mut s, 3, "elicit");
        let req = out.last().unwrap();
        assert_eq!(req["method"], "mcpServer/elicitation/request");
        assert_eq!(req["id"], json!(0));
        let out = feed(&mut s, r#"{"id":0,"error":{"code":-32601,"message":"no"}}"#);
        assert_eq!(
            find(&out, "turn/completed")["params"]["turn"]["items"][0]["text"],
            "elicitation: error"
        );
        turn(&mut s, 4, "elicit");
        let out = feed(&mut s, r#"{"id":1,"result":{"action":"decline"}}"#);
        assert_eq!(
            find(&out, "turn/completed")["params"]["turn"]["items"][0]["text"],
            "elicitation: result"
        );
    }

    fn bridge_overrides(command: &str) -> Config {
        Config {
            overrides: vec![
                format!("mcp_servers.h7.command={}", json!(command)),
                r#"mcp_servers.h7.args=["mcp-bridge", "x\\y"]"#.into(),
                r#"mcp_servers.h7.env.H7_HOME="/home/h""#.into(),
                r#"mcp_servers.h7.env.H7_SESSION="s1""#.into(),
                "mcp_servers.h7.tool_timeout_sec=130".into(),
                "other=1".into(),
            ],
            ..Config::default()
        }
    }

    #[test]
    fn the_bridge_is_read_from_the_overrides() {
        assert_eq!(bridge_from(&[]), None);
        let config = bridge_overrides("C:\\bin\\h7.exe");
        assert_eq!(
            bridge_from(&config.overrides),
            Some(Bridge {
                command: "C:\\bin\\h7.exe".into(),
                args: vec!["mcp-bridge".into(), "x\\y".into()],
                env: vec![
                    ("H7_HOME".into(), "/home/h".into()),
                    ("H7_SESSION".into(), "s1".into())
                ],
            })
        );
    }

    fn ready_with(config: Config, policy: &str) -> State {
        let mut s = State::new(config);
        feed(&mut s, r#"{"id":1,"method":"initialize","params":{}}"#);
        feed(&mut s, r#"{"method":"initialized"}"#);
        feed(
            &mut s,
            &format!(
                r#"{{"id":2,"method":"thread/start","params":{{"cwd":"/w","sandbox":"read-only","approvalPolicy":"{policy}"}}}}"#
            ),
        );
        s
    }

    fn mcp_done(out: &[Value]) -> &Value {
        out.iter()
            .find(|v| {
                v["method"] == "item/completed" && v["params"]["item"]["type"] == "mcpToolCall"
            })
            .unwrap()
    }

    fn answer_of(out: &[Value]) -> String {
        find(out, "turn/completed")["params"]["turn"]["items"][0]["text"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    #[test]
    fn plugin_with_a_bridge_asks_first_and_a_decline_never_calls_it() {
        let mut s = ready_with(bridge_overrides("/no/such/bridge"), "on-request");
        let out = turn(&mut s, 3, "plugin note_add {\\\"text\\\":\\\"hi\\\"}");
        let req = out.last().unwrap();
        assert_eq!(req["method"], "mcpServer/elicitation/request");
        assert_eq!(req["params"]["serverName"], "h7");
        assert_eq!(req["params"]["_meta"]["tool_title"], "note_add");
        assert_eq!(req["params"]["_meta"]["tool_params"], json!({"text": "hi"}));
        let out = feed(
            &mut s,
            r#"{"id":0,"result":{"action":"decline","content":null}}"#,
        );
        assert_eq!(answer_of(&out), "denied");
        assert_eq!(mcp_done(&out)["params"]["item"]["status"], "failed");
        assert!(s.jobs.is_empty());
    }

    #[test]
    fn plugin_with_a_bridge_accepted_calls_it_and_answers_with_its_text() {
        let mut s = ready_with(bridge_overrides("/no/such/bridge"), "on-request");
        turn(&mut s, 3, "plugin");
        let out = feed(
            &mut s,
            r#"{"id":0,"result":{"action":"accept","content":null}}"#,
        );
        assert_eq!(names(&out), ["serverRequest/resolved"]);
        let jobs: Vec<BridgeCall> = std::mem::take(&mut s.jobs);
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].tool, "note_add");
        assert_eq!(jobs[0].arguments, json!({"text": "from codex"}));
        let out = s.bridge_done(jobs[0].turn, Ok(("saved note 1".into(), false)));
        assert_eq!(answer_of(&out), "tool: saved note 1");
        assert_eq!(mcp_done(&out)["params"]["item"]["status"], "completed");
    }

    #[test]
    fn plugin_with_a_bridge_under_never_calls_it_without_asking() {
        let mut s = ready_with(bridge_overrides("/no/such/bridge"), "never");
        let out = turn(&mut s, 3, "plugin note_add");
        assert!(
            out.iter()
                .all(|v| v["method"] != "mcpServer/elicitation/request")
        );
        let job = s.jobs.pop().unwrap();
        assert_eq!(job.arguments, json!({}));
        let out = s.bridge_done(job.turn, Ok(("not approved".into(), true)));
        assert_eq!(answer_of(&out), "tool failed: not approved");
    }

    #[test]
    fn an_interrupt_during_a_bridge_call_ends_the_turn_and_drops_the_result() {
        let mut s = ready_with(bridge_overrides("/no/such/bridge"), "never");
        turn(&mut s, 3, "plugin");
        let job = s.jobs.pop().unwrap();
        let out = feed(
            &mut s,
            r#"{"id":4,"method":"turn/interrupt","params":{"threadId":"thread-1","turnId":"turn-1"}}"#,
        );
        assert_eq!(
            find(&out, "turn/completed")["params"]["turn"]["status"],
            "interrupted"
        );
        assert!(
            s.bridge_done(job.turn, Ok(("late".into(), false)))
                .is_empty()
        );
        // The session goes on.
        let out = turn(&mut s, 5, "hello");
        assert_eq!(answer_of(&out), "echo: hello");
    }

    #[test]
    fn a_bridge_that_cannot_start_is_a_failed_tool_use() {
        let bridge = bridge_from(&bridge_overrides("/no/such/bridge").overrides).unwrap();
        let error = call_bridge(&bridge, "note_add", &json!({})).unwrap_err();
        assert!(error.starts_with("cannot start /no/such/bridge"), "{error}");
    }

    #[test]
    fn violations() {
        assert!(
            step(
                &mut fresh(),
                r#"{"jsonrpc":"2.0","id":1,"method":"initialize"}"#
            )
            .is_err()
        );
        assert!(step(&mut fresh(), "not json").is_err());
        let mut s = fresh();
        feed(&mut s, r#"{"id":1,"method":"initialize","params":{}}"#);
        assert!(step(&mut s, r#"{"id":2,"method":"thread/start","params":{}}"#).is_err());
        let mut s = fresh();
        feed(&mut s, r#"{"id":1,"method":"initialize","params":{}}"#);
        feed(&mut s, r#"{"method":"initialized"}"#);
        assert!(
            step(
                &mut s,
                r#"{"id":3,"method":"turn/start","params":{"input":[]}}"#
            )
            .is_err()
        );
        let mut s = ready();
        turn(&mut s, 3, "slow");
        assert!(
            step(
                &mut s,
                r#"{"id":4,"method":"turn/start","params":{"threadId":"thread-1","input":[]}}"#
            )
            .is_err()
        );
        assert!(
            step(
                &mut s,
                r#"{"id":5,"method":"turn/interrupt","params":{"threadId":"thread-1","turnId":"turn-9"}}"#
            )
            .is_err()
        );
    }

    #[test]
    fn unknown_request_is_refused() {
        let mut s = ready();
        let out = feed(&mut s, r#"{"id":9,"method":"nope","params":{}}"#);
        assert_eq!(out[0]["error"]["code"], -32601);
    }
}
