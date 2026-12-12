//! Test helper for the Codex backend: a scripted stand-in for `codex app-server`.
//!
//! `fake_codex app-server [--version V] [--fail initialize|thread-start]
//! [--exit-delay-ms N] [-c KEY=VALUE]...`
//! - `--version V`: the version in the `initialize` user agent (default 0.162.1).
//! - `--fail initialize`: answer `initialize` with an error.
//! - `--fail thread-start`: answer `thread/start` with an error ("not signed in").
//! - `--exit-delay-ms N`: at end of input, wait N ms before exiting 0.
//! - `-c KEY=VALUE`: accepted and echoed as `overrides` in the `initialize` result.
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
//! - `late`: a tool use completed without having started.
//! - `warn`: warning, configuration warning, failed MCP server, retried error.
//! - `slow`: one delta, then waits for `turn/interrupt`.
//! - `fail`: an error and a failed turn (`unauthorized`).
//! - `elicit`: an unsupported elicitation request; the answer tells how it was replied to.
//! - anything else: the answer `echo: <text>`.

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
    Interrupt,
}

struct State {
    config: Config,
    initialized: bool,
    thread: Option<()>,
    cwd: String,
    sandbox: Value,
    approval_policy: Value,
    turns: u64,
    items: u64,
    requests: u64,
    tokens: (u64, u64),
    /// The turn in flight (its number) and what it waits for.
    turn: Option<(u64, Option<Pending>)>,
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
            turns: 0,
            items: 0,
            requests: 0,
            tokens: (0, 0),
            turn: None,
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
            Pending::Elicit { request_id } => (*request_id, None),
            Pending::Interrupt => return Err(format!("unexpected response {id}")),
        };
        if *id != json!(request_id) {
            return Err(format!("response {id} answers no request"));
        }
        self.turn = Some((self.turns, None));
        let mut out = vec![
            json!({"method": "serverRequest/resolved", "params": {"threadId": THREAD, "requestId": request_id}}),
        ];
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
            state.start_turn(id, &text)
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
    let mut state = State::new(config);
    let mut out = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let line = line.unwrap();
        if line.trim().is_empty() {
            continue;
        }
        match step(&mut state, &line) {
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
