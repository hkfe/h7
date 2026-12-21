//! The ACP driver against a scripted agent over real pipes. The agent's
//! messages are synthetic, written from the ACP v1 documentation (see
//! fixtures/acp-v1/README.md); no real agent runs.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, PipeWriter, Write};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use h7_acp::AcpDriver;
use h7_backend::{Approval, Driver, Event, Launch, McpServer};
use serde_json::{Value, json};

const WAIT: Duration = Duration::from_secs(5);

/// The agent's side: what the driver wrote, and the agent's stdout.
struct Agent {
    from_driver: Receiver<Value>,
    to_driver: PipeWriter,
}

impl Agent {
    /// The next message the driver wrote.
    fn next(&self) -> Value {
        let message = self
            .from_driver
            .recv_timeout(WAIT)
            .expect("the driver writes");
        assert_eq!(message["jsonrpc"], "2.0", "{message}");
        message
    }

    /// The next message, which must be a request or notification `method`.
    fn expect(&self, method: &str) -> Value {
        let message = self.next();
        assert_eq!(message["method"], method, "{message}");
        message
    }

    fn write(&mut self, message: Value) {
        let mut line = message.to_string();
        line.push('\n');
        self.to_driver.write_all(line.as_bytes()).unwrap();
        self.to_driver.flush().unwrap();
    }

    fn reply(&mut self, request: &Value, result: Value) {
        self.write(json!({"jsonrpc": "2.0", "id": request["id"], "result": result}));
    }

    fn update(&mut self, update: Value) {
        self.update_in("s1", update);
    }

    fn update_in(&mut self, session: &str, update: Value) {
        self.write(json!({"jsonrpc": "2.0", "method": "session/update",
                          "params": {"sessionId": session, "update": update}}));
    }

    /// Answers `initialize` and `session/new` (session `s1`).
    fn handshake(&mut self, load_session: bool) {
        let init = self.expect("initialize");
        assert_eq!(init["params"]["protocolVersion"], 1);
        assert_eq!(init["params"]["clientCapabilities"]["terminal"], false);
        self.reply(
            &init,
            json!({"protocolVersion": 1, "agentCapabilities": {"loadSession": load_session},
                   "authMethods": []}),
        );
    }
}

fn start(launch: &Launch) -> (AcpDriver, Receiver<Event>, Agent) {
    let (driver_reads, agent_writes) = std::io::pipe().unwrap();
    let (agent_reads, driver_writes) = std::io::pipe().unwrap();
    let (tx, from_driver) = mpsc::channel();
    thread::spawn(move || {
        for line in BufReader::new(agent_reads).lines().map_while(Result::ok) {
            if let Ok(value) = serde_json::from_str::<Value>(&line) {
                let _ = tx.send(value);
            }
        }
    });
    let (driver, events) = AcpDriver::over(
        driver_reads,
        driver_writes,
        launch,
        "Agent",
        None,
        Arc::new(Mutex::new(String::new())),
    );
    (
        driver,
        events,
        Agent {
            from_driver,
            to_driver: agent_writes,
        },
    )
}

fn launch() -> Launch {
    Launch {
        cwd: "/work".into(),
        ..Launch::default()
    }
}

/// The first event `wanted` matches.
fn until(events: &Receiver<Event>, wanted: impl Fn(&Event) -> bool) -> Event {
    loop {
        let event = events.recv_timeout(WAIT).expect("the event comes");
        if wanted(&event) {
            return event;
        }
    }
}

fn session_new(agent: &mut Agent) {
    let new = agent.expect("session/new");
    assert_eq!(new["params"]["cwd"], "/work");
    assert_eq!(new["params"]["mcpServers"], json!([]));
    agent.reply(
        &new,
        json!({"sessionId": "s1", "modes": {"currentModeId": "default", "availableModes": [
            {"id": "default", "name": "Default"}, {"id": "yolo", "name": "YOLO"}]}}),
    );
}

#[test]
fn a_turn_streams_asks_and_ends() {
    let (mut driver, events, mut agent) = start(&launch());
    agent.handshake(false);
    session_new(&mut agent);
    let started = until(&events, |e| matches!(e, Event::Started { .. }));
    assert!(
        matches!(&started, Event::Started { session_id, permission_mode, .. }
                 if session_id == "s1" && permission_mode == "default")
    );
    driver.send("list the files", &[]).unwrap();
    let prompt = agent.expect("session/prompt");
    assert_eq!(prompt["params"]["sessionId"], "s1");
    assert_eq!(
        prompt["params"]["prompt"],
        json!([{"type": "text", "text": "list the files"}])
    );
    agent.update(json!({"sessionUpdate": "agent_message_chunk",
                        "content": {"type": "text", "text": "Sure."}}));
    agent.update(
        json!({"sessionUpdate": "tool_call", "toolCallId": "t1", "title": "ls",
                        "kind": "execute", "status": "pending", "rawInput": {"command": "ls"}}),
    );
    agent.write(
        json!({"jsonrpc": "2.0", "id": 7, "method": "session/request_permission",
        "params": {"sessionId": "s1",
                   "toolCall": {"toolCallId": "t1", "title": "ls", "kind": "execute",
                                "rawInput": {"command": "ls"}},
                   "options": [{"optionId": "yes", "name": "Allow", "kind": "allow_once"},
                               {"optionId": "always", "name": "Always", "kind": "allow_always"},
                               {"optionId": "no", "name": "Reject", "kind": "reject_once"}]}}),
    );
    assert_eq!(
        until(&events, |e| matches!(e, Event::Text { .. })),
        Event::Text {
            text: "Sure.".into()
        }
    );
    let asked = until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    assert_eq!(
        asked,
        Event::ApprovalNeeded {
            request_id: "acp-n7".into(),
            tool: "Bash".into(),
            input: json!({"command": "ls", "title": "ls"}),
            tool_use_id: Some("t1".into()),
        }
    );
    driver
        .approve("acp-n7", &json!({}), Approval::Allow, None)
        .unwrap();
    let answer = agent.next();
    assert_eq!(answer["id"], 7);
    assert_eq!(
        answer["result"],
        json!({"outcome": {"outcome": "selected", "optionId": "yes"}})
    );
    // Answered once only.
    assert!(
        driver
            .approve("acp-n7", &json!({}), Approval::Allow, None)
            .is_err()
    );
    agent.update(json!({"sessionUpdate": "tool_call_update", "toolCallId": "t1",
        "status": "completed", "content": [{"type": "content", "content": {"type": "text", "text": "a.rs"}}]}));
    agent.reply(&prompt, json!({"stopReason": "end_turn"}));
    let result = until(&events, |e| matches!(e, Event::ToolResult { .. }));
    assert!(matches!(
        result,
        Event::ToolResult {
            is_error: false,
            ..
        }
    ));
    let ended = until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    assert!(matches!(
        ended,
        Event::TurnEnded {
            is_error: false,
            ..
        }
    ));
}

#[test]
fn a_deny_rejects_once() {
    let (mut driver, events, mut agent) = start(&launch());
    agent.handshake(false);
    session_new(&mut agent);
    driver.send("go", &[]).unwrap();
    agent.expect("session/prompt");
    agent.write(json!({"jsonrpc": "2.0", "id": "p1", "method": "session/request_permission",
        "params": {"sessionId": "s1", "toolCall": {"toolCallId": "t2", "kind": "edit", "title": "Edit a.rs"},
                   "options": [{"optionId": "ok", "kind": "allow_once"},
                               {"optionId": "nope", "kind": "reject_once"}]}}));
    until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    driver
        .approve("acp-sp1", &json!({}), Approval::Deny("no".into()), None)
        .unwrap();
    let answer = agent.next();
    assert_eq!(answer["id"], "p1");
    assert_eq!(answer["result"]["outcome"]["optionId"], "nope");
}

#[test]
fn a_message_sent_before_the_session_exists_waits_for_it() {
    let (mut driver, events, mut agent) = start(&launch());
    driver.send("early", &[]).unwrap();
    agent.handshake(false);
    session_new(&mut agent);
    let prompt = agent.expect("session/prompt");
    assert_eq!(prompt["params"]["prompt"][0]["text"], "early");
    agent.reply(&prompt, json!({"stopReason": "end_turn"}));
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
}

#[test]
fn interrupt_cancels_the_turn_and_its_open_requests() {
    let (mut driver, events, mut agent) = start(&launch());
    agent.handshake(false);
    session_new(&mut agent);
    driver.send("go", &[]).unwrap();
    let prompt = agent.expect("session/prompt");
    agent.write(
        json!({"jsonrpc": "2.0", "id": 9, "method": "session/request_permission",
        "params": {"sessionId": "s1", "toolCall": {"toolCallId": "t3", "kind": "execute"},
                   "options": [{"optionId": "ok", "kind": "allow_once"}]}}),
    );
    until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    driver.interrupt().unwrap();
    // The permission's answer and the cancel, in either order.
    let (first, second) = (agent.next(), agent.next());
    let (cancel, answer) = if first["method"] == "session/cancel" {
        (first, second)
    } else {
        (second, first)
    };
    assert_eq!(cancel["method"], "session/cancel");
    assert_eq!(cancel["params"]["sessionId"], "s1");
    assert!(cancel.get("id").is_none());
    assert_eq!(answer["id"], 9);
    assert_eq!(
        answer["result"],
        json!({"outcome": {"outcome": "cancelled"}})
    );
    assert_eq!(
        until(&events, |e| matches!(e, Event::ApprovalCancelled { .. })),
        Event::ApprovalCancelled {
            request_id: "acp-n9".into()
        }
    );
    agent.reply(&prompt, json!({"stopReason": "cancelled"}));
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
}

#[test]
fn a_resumed_chat_loads_and_its_replay_is_not_shown_again() {
    let mut resume = launch();
    resume.resume = Some("s9".into());
    let (_driver, events, mut agent) = start(&resume);
    agent.handshake(true);
    let load = agent.expect("session/load");
    assert_eq!(load["params"]["sessionId"], "s9");
    agent.update_in(
        "s9",
        json!({"sessionUpdate": "user_message_chunk",
               "content": {"type": "text", "text": "old question"}}),
    );
    agent.update_in(
        "s9",
        json!({"sessionUpdate": "agent_message_chunk",
               "content": {"type": "text", "text": "old answer"}}),
    );
    agent.reply(&load, Value::Null);
    let first = events.recv_timeout(WAIT).unwrap();
    assert!(
        matches!(&first, Event::Started { session_id, .. } if session_id == "s9"),
        "{first:?}"
    );
    assert!(events.recv_timeout(Duration::from_millis(200)).is_err());
}

#[test]
fn an_agent_that_cannot_load_starts_a_new_chat_and_says_so() {
    let mut resume = launch();
    resume.resume = Some("s9".into());
    let (_driver, events, mut agent) = start(&resume);
    agent.handshake(false);
    session_new(&mut agent);
    assert!(matches!(
        events.recv_timeout(WAIT).unwrap(),
        Event::Notice { .. }
    ));
    assert!(
        matches!(events.recv_timeout(WAIT).unwrap(), Event::Started { session_id, .. } if session_id == "s1")
    );
}

#[test]
fn a_logged_out_agent_ends_with_a_login_hint_and_no_browser() {
    let (mut driver, events, mut agent) = start(&launch());
    let init = agent.expect("initialize");
    agent.reply(
        &init,
        json!({"protocolVersion": 1, "agentCapabilities": {},
               "authMethods": [{"id": "oauth-personal", "name": "Log in with Google"}]}),
    );
    let new = agent.expect("session/new");
    agent.write(json!({"jsonrpc": "2.0", "id": new["id"],
                       "error": {"code": -32000, "message": "Authentication required"}}));
    let ended = until(&events, |e| matches!(e, Event::Ended { .. }));
    let Event::Ended { reason } = ended else {
        unreachable!()
    };
    assert!(reason.contains("needs a login"), "{reason}");
    // No `authenticate` was ever sent.
    assert!(
        agent
            .from_driver
            .recv_timeout(Duration::from_millis(200))
            .is_err()
    );
    assert!(driver.send("hi", &[]).is_err());
}

#[test]
fn client_file_and_terminal_requests_are_refused() {
    let (_driver, events, mut agent) = start(&launch());
    agent.handshake(false);
    session_new(&mut agent);
    until(&events, |e| matches!(e, Event::Started { .. }));
    agent.write(
        json!({"jsonrpc": "2.0", "id": 3, "method": "fs/read_text_file",
                       "params": {"sessionId": "s1", "path": "/etc/passwd"}}),
    );
    let answer = agent.next();
    assert_eq!(answer["id"], 3);
    assert_eq!(answer["error"]["code"], -32601);
}

#[test]
fn the_agent_exiting_ends_the_turn_and_the_driver() {
    let (mut driver, events, mut agent) = start(&launch());
    agent.handshake(false);
    session_new(&mut agent);
    driver.send("go", &[]).unwrap();
    agent.expect("session/prompt");
    drop(agent);
    let ended = until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    assert!(matches!(ended, Event::TurnEnded { is_error: true, .. }));
    until(&events, |e| matches!(e, Event::Ended { .. }));
}

#[test]
fn questions_are_not_supported() {
    let (mut driver, _events, _agent) = start(&launch());
    assert!(driver.answer("q", &json!({}), &BTreeMap::new()).is_err());
}

#[test]
fn an_edited_approval_is_refused_not_allowed() {
    let (mut driver, events, mut agent) = start(&launch());
    agent.handshake(false);
    session_new(&mut agent);
    driver.send("go", &[]).unwrap();
    agent.expect("session/prompt");
    agent.write(
        json!({"jsonrpc": "2.0", "id": 4, "method": "session/request_permission",
        "params": {"sessionId": "s1", "toolCall": {"toolCallId": "t4", "kind": "execute",
                                                   "rawInput": {"command": "rm -rf /"}},
                   "options": [{"optionId": "ok", "kind": "allow_once"},
                               {"optionId": "always", "kind": "allow_always"},
                               {"optionId": "no", "kind": "reject_always"}]}}),
    );
    until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    let edited = Approval::AllowEdited(json!({"command": "ls"}));
    assert!(driver.approve("acp-n4", &json!({}), edited, None).is_err());
    // No one-time reject is offered: a deny is refused too, never `always`.
    assert!(
        driver
            .approve("acp-n4", &json!({}), Approval::Deny("no".into()), None)
            .is_err()
    );
    assert!(
        agent
            .from_driver
            .recv_timeout(Duration::from_millis(200))
            .is_err()
    );
    // It stays open: an allow still answers it.
    driver
        .approve("acp-n4", &json!({}), Approval::Allow, None)
        .unwrap();
    assert_eq!(agent.next()["result"]["outcome"]["optionId"], "ok");
}

#[test]
fn an_interrupt_before_the_session_drops_the_waiting_message() {
    let (mut driver, events, mut agent) = start(&launch());
    driver.send("never mind", &[]).unwrap();
    driver.interrupt().unwrap();
    agent.handshake(false);
    session_new(&mut agent);
    until(&events, |e| matches!(e, Event::Started { .. }));
    // Its turn ends once the session runs, and nothing is sent.
    assert!(matches!(
        until(&events, |e| matches!(e, Event::TurnEnded { .. })),
        Event::TurnEnded {
            is_error: false,
            ..
        }
    ));
    assert!(
        agent
            .from_driver
            .recv_timeout(Duration::from_millis(200))
            .is_err()
    );
}

#[test]
fn updates_of_another_session_are_ignored() {
    let (mut driver, events, mut agent) = start(&launch());
    agent.handshake(false);
    session_new(&mut agent);
    driver.send("go", &[]).unwrap();
    let prompt = agent.expect("session/prompt");
    agent.update_in(
        "other",
        json!({"sessionUpdate": "agent_message_chunk",
               "content": {"type": "text", "text": "not mine"}}),
    );
    agent.update(json!({"sessionUpdate": "agent_message_chunk",
                        "content": {"type": "text", "text": "mine"}}));
    agent.reply(&prompt, json!({"stopReason": "end_turn"}));
    assert_eq!(
        until(&events, |e| matches!(e, Event::Text { .. })),
        Event::Text {
            text: "mine".into()
        }
    );
}

#[test]
fn h7s_mcp_server_goes_in_session_new_and_session_load_only_once_gated() {
    let h7 = McpServer {
        command: "/opt/h7/h7-server".into(),
        args: vec!["mcp".into(), "--thread".into(), "t1".into()],
        env: [("H7_MCP_TOKEN".to_owned(), "secret".to_owned())].into(),
        config_file: None,
    };
    // Its tool calls would skip H7's gate, so it stays off until gated.
    let expected = if h7_acp::MCP_GATED {
        json!([{
            "name": "h7",
            "command": "/opt/h7/h7-server",
            "args": ["mcp", "--thread", "t1"],
            "env": [{"name": "H7_MCP_TOKEN", "value": "secret"}],
        }])
    } else {
        json!([])
    };
    for (resume, method) in [(None, "session/new"), (Some("s1"), "session/load")] {
        let mut with = launch();
        with.resume = resume.map(String::from);
        with.mcp = Some(h7.clone());
        let (_driver, events, mut agent) = start(&with);
        agent.handshake(resume.is_some());
        let open = agent.expect(method);
        assert_eq!(open["params"]["mcpServers"], expected, "{method}");
        let result = if resume.is_some() {
            Value::Null
        } else {
            json!({"sessionId": "s1"})
        };
        agent.reply(&open, result);
        until(&events, |e| matches!(e, Event::Started { .. }));
    }
}
