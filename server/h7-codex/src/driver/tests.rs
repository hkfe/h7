use std::collections::{BTreeMap, VecDeque};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::Duration;

use h7_backend::{Approval, Driver, Event, Image, Launch};
use serde_json::{Value, json};

use crate::CodexDriver;

const WAIT: Duration = Duration::from_secs(5);

// Each end has a timeout so a missing reply fails the test instead of hanging it.
struct Reader(Receiver<Vec<u8>>, VecDeque<u8>);
struct Writer(Sender<Vec<u8>>);

fn pipe() -> (Reader, Writer) {
    let (tx, rx) = mpsc::channel();
    (Reader(rx, VecDeque::new()), Writer(tx))
}

impl Read for Reader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.1.is_empty() && !buf.is_empty() {
            match self.0.recv_timeout(WAIT) {
                Ok(bytes) => self.1 = bytes.into(),
                Err(RecvTimeoutError::Disconnected) => return Ok(0),
                Err(RecvTimeoutError::Timeout) => return Err(io::ErrorKind::TimedOut.into()),
            }
        }
        self.1.read(buf)
    }
}

impl Write for Writer {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if !buf.is_empty() {
            self.0
                .send(buf.to_vec())
                .map_err(|_| io::ErrorKind::BrokenPipe)?;
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct Server {
    input: BufReader<Reader>,
    output: Writer,
}

fn start(launch: &Launch) -> (CodexDriver, Receiver<Event>, Server) {
    let (reader, output) = pipe();
    let (input, writer) = pipe();
    let (driver, events) = CodexDriver::over(reader, writer, launch, None).unwrap();
    (
        driver,
        events,
        Server {
            input: BufReader::new(input),
            output,
        },
    )
}

impl Server {
    fn send(&mut self, message: Value) {
        writeln!(self.output, "{message}").unwrap();
    }

    fn read(&mut self) -> Value {
        let mut line = String::new();
        self.input.read_line(&mut line).unwrap();
        assert!(line.ends_with('\n'));
        let message: Value = serde_json::from_str(&line).unwrap();
        assert!(message.get("jsonrpc").is_none(), "{message}");
        message
    }

    fn request(&mut self, method: &str) -> Value {
        let message = self.read();
        assert_eq!(message["method"], method);
        assert!(message["id"].is_number());
        message
    }

    fn initialize(&mut self) {
        let init = self.request("initialize");
        assert_eq!(
            init["params"]["clientInfo"],
            json!({
                "name":"h7", "title":"H7", "version":env!("CARGO_PKG_VERSION")
            })
        );
        assert_eq!(
            init["params"]["capabilities"]["experimentalApi"],
            json!(true)
        );
        self.send(json!({"id":init["id"], "result":{
            "codexHome":"/home/test", "platformFamily":"unix", "platformOs":"linux", "userAgent":"fake"
        }}));
        let ready = self.read();
        assert_eq!(ready["method"], "initialized");
        assert!(ready.get("id").is_none());
    }

    fn opened(&mut self, request: &Value) {
        let (approval, sandbox) = match request["params"]["sandbox"].as_str() {
            Some("danger-full-access") => ("never", "dangerFullAccess"),
            Some("read-only") => ("on-request", "readOnly"),
            _ => ("on-request", "workspaceWrite"),
        };
        self.send(json!({"id":request["id"], "result":{
            "thread":{"id":"th", "sessionId":"session", "cwd":"/work", "modelProvider":"openai",
                "cliVersion":"0.178.0", "createdAt":0, "updatedAt":0, "ephemeral":false,
                "preview":"", "projectId":null, "source":"appServer", "status":{"type":"idle"}, "turns":[]},
            "model":"current", "modelProvider":"openai", "cwd":"/work", "approvalPolicy":approval,
            "approvalsReviewer":"user", "sandbox":{"type":sandbox}
        }}));
    }

    fn turn(&mut self) -> Value {
        let request = self.request("turn/start");
        assert_eq!(request["params"]["threadId"], "th");
        let turn = json!({"id":"t1", "status":"inProgress", "items":[]});
        self.send(json!({"id":request["id"], "result":{"turn":turn}}));
        self.send(json!({"method":"turn/started", "params":{"threadId":"th", "turn":turn}}));
        request
    }
}

fn next(events: &Receiver<Event>) -> Event {
    events.recv_timeout(WAIT).unwrap()
}

#[test]
fn queued_message_then_approvals_interrupt_and_eof() {
    let (mut driver, events, mut server) = start(&Launch {
        cwd: "/work".into(),
        model: Some("alias".into()),
        effort: Some("high".into()),
        ..Launch::default()
    });
    // Nothing has answered initialize yet.
    let image = Image {
        media_type: "image/png".into(),
        data: "AQI=".into(),
    };
    driver.send("look", &[image]).unwrap();
    let app = thread::spawn(move || {
        server.initialize();
        let open = server.request("thread/start");
        assert_eq!(open["params"]["cwd"], "/work");
        assert_eq!(open["params"]["model"], "alias");
        assert_eq!(open["params"]["approvalPolicy"], "on-request");
        assert_eq!(open["params"]["sandbox"], "workspace-write");
        server.opened(&open);
        let turn = server.turn();
        assert_eq!(turn["params"]["effort"], "high");
        assert_eq!(
            turn["params"]["input"],
            json!([
                {"type":"text", "text":"look"}, {"type":"image", "url":"data:image/png;base64,AQI="}
            ])
        );

        server.send(
            json!({"id":42, "method":"item/commandExecution/requestApproval", "params":{
                "threadId":"th", "turnId":"t1", "itemId":"shell", "startedAtMs":1,
                "command":"ls", "cwd":"/work", "reason":"List files"
            }}),
        );
        assert_eq!(
            server.read(),
            json!({"id":42, "result":{"decision":"accept"}})
        );
        // A resolution after H7's reply must not withdraw the next approval.
        server.send(
            json!({"method":"serverRequest/resolved", "params":{"threadId":"th", "requestId":42}}),
        );
        server.send(
            json!({"id":"edit", "method":"item/fileChange/requestApproval", "params":{
                "threadId":"th", "turnId":"t1", "itemId":"patch", "startedAtMs":2
            }}),
        );
        assert_eq!(
            server.read(),
            json!({"id":"edit", "result":{"decision":"decline"}})
        );
        let interrupt = server.request("turn/interrupt");
        assert_eq!(interrupt["params"], json!({"threadId":"th", "turnId":"t1"}));
        server.send(json!({"id":interrupt["id"], "result":{}}));
    });

    assert_eq!(
        next(&events),
        Event::Started {
            session_id: "th".into(),
            model: "current".into(),
            cwd: "/work".into(),
            permission_mode: "default".into(),
            tools: vec![],
            mcp_servers: vec![],
            slash_commands: vec![]
        }
    );
    for (id, decision) in [
        ("codex-42", Approval::Allow),
        ("codex-edit", Approval::Deny("no".into())),
    ] {
        let Event::ApprovalNeeded {
            request_id, input, ..
        } = next(&events)
        else {
            panic!("expected approval {id}");
        };
        assert_eq!(request_id, id);
        driver.approve(id, &input, decision, None).unwrap();
        assert_eq!(
            driver
                .approve(id, &input, Approval::Allow, None)
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound
        );
    }
    driver.interrupt().unwrap();
    app.join().unwrap();
    assert_eq!(
        next(&events),
        Event::Ended {
            reason: "codex exited".into()
        }
    );
    assert_eq!(
        events.recv_timeout(WAIT),
        Err(RecvTimeoutError::Disconnected)
    );
}

#[test]
fn resume_with_turn_overrides_permissions_and_questions() {
    let (mut driver, events, mut server) = start(&Launch {
        resume: Some("th".into()),
        ..Launch::default()
    });
    server.initialize();
    let resume = server.request("thread/resume");
    assert_eq!(resume["params"]["threadId"], "th");
    server.opened(&resume);
    assert!(matches!(next(&events), Event::Started { session_id, .. } if session_id == "th"));
    driver.interrupt().unwrap(); // idle
    driver.set_model("new").unwrap();
    driver.set_mode("plan").unwrap();
    assert_eq!(
        next(&events),
        Event::ModelChanged {
            model: "new".into()
        }
    );
    assert_eq!(
        next(&events),
        Event::ModeChanged {
            mode: "plan".into()
        }
    );
    driver.send("plan", &[]).unwrap();
    let turn = server.turn();
    assert_eq!(turn["params"]["model"], "new");
    assert_eq!(turn["params"]["approvalPolicy"], "on-request");
    assert_eq!(turn["params"]["sandboxPolicy"]["type"], "readOnly");

    let permissions = json!({"network":{"enabled":true}});
    for (id, decision, granted) in [
        (7, Approval::Allow, permissions.clone()),
        (8, Approval::Deny("no".into()), json!({})),
    ] {
        server.send(
            json!({"id":id, "method":"item/permissions/requestApproval", "params":{
                "threadId":"th", "turnId":"t1", "itemId":"perm", "startedAtMs":3,
                "cwd":"/work", "permissions":permissions
            }}),
        );
        let Event::ApprovalNeeded {
            request_id, input, ..
        } = next(&events)
        else {
            panic!("expected permissions approval");
        };
        driver.approve(&request_id, &input, decision, None).unwrap();
        let response = server.read();
        assert_eq!(response["id"], id);
        assert_eq!(response["result"]["permissions"], granted);
    }
    server.send(
        json!({"id":"ask", "method":"item/tool/requestUserInput", "params":{
            "threadId":"th", "turnId":"t1", "itemId":"q", "isBlocking":true,
            "questions":[{"id":"path", "header":"Folder", "question":"Where?"},
                         {"id":"name", "header":"File", "question":"Which?"}]
        }}),
    );
    let Event::Question {
        request_id, input, ..
    } = next(&events)
    else {
        panic!("expected question");
    };
    let answers = BTreeMap::from([
        ("Which?".into(), "lib.rs".into()),
        ("Where?".into(), "src".into()),
    ]);
    driver.answer(&request_id, &input, &answers).unwrap();
    assert_eq!(
        server.read(),
        json!({"id":"ask", "result":{"answers":{
            "path":{"answers":["src"]}, "name":{"answers":["lib.rs"]}
        }}})
    );

    server.send(json!({"id":9, "method":"item/tool/call", "params":{
        "threadId":"th", "turnId":"t1", "callId":"other", "tool":"other", "arguments":{}
    }}));
    let error = server.read();
    assert_eq!(error["id"], 9);
    assert_eq!(error["error"]["code"], -32601);
    assert!(matches!(next(&events), Event::Notice { .. }));
}

#[test]
fn startup_failure_reports_the_error_and_ends_the_session() {
    let (_driver, events, mut server) = start(&Launch::default());
    server.initialize();
    let open = server.request("thread/start");
    server.send(json!({"id":open["id"], "error":{"code":-32001, "message":"cannot start"}}));
    assert!(matches!(next(&events), Event::Notice { text } if text.contains("cannot start")));
    assert!(matches!(next(&events), Event::Ended { .. }));
}

#[test]
fn a_server_request_can_arrive_while_opening_the_thread() {
    let (_driver, events, mut server) = start(&Launch::default());
    server.initialize();
    let open = server.request("thread/start");
    server.send(json!({"id":"a", "method":"attestation/generate", "params":{}}));
    let reply = server.read();
    assert_eq!(reply["id"], "a");
    assert_eq!(reply["error"]["code"], -32601);
    assert!(matches!(next(&events), Event::Notice { .. }));
    server.opened(&open);
    assert!(matches!(next(&events), Event::Started { .. }));
}

#[test]
fn a_rejected_turn_cannot_undo_a_switch_out_of_bypass() {
    let (mut driver, events, mut server) = start(&Launch {
        mode: Some("bypassPermissions".into()),
        ..Launch::default()
    });
    server.initialize();
    let open = server.request("thread/start");
    assert_eq!(open["params"]["approvalPolicy"], "never");
    assert_eq!(open["params"]["sandbox"], "danger-full-access");
    server.opened(&open);
    assert!(matches!(next(&events), Event::Started { .. }));
    driver.set_mode("plan").unwrap();
    assert!(matches!(next(&events), Event::ModeChanged { .. }));
    driver.send("first", &[]).unwrap();
    let first = server.request("turn/start");
    server.send(json!({"id":first["id"], "error":{"code":-32602, "message":"invalid params"}}));
    assert!(matches!(next(&events), Event::Notice { .. }));
    assert!(matches!(
        next(&events),
        Event::TurnEnded { is_error: true, .. }
    ));
    driver.send("retry", &[]).unwrap();
    for request in [first, server.turn()] {
        assert_eq!(request["params"]["approvalPolicy"], "on-request");
        assert_eq!(request["params"]["sandboxPolicy"]["type"], "readOnly");
    }
}

#[test]
fn stop_and_drop_close_stdin_even_while_waiting_for_initialize() {
    for stop in [true, false] {
        let (driver, _events, mut server) = start(&Launch::default());
        server.request("initialize");
        if stop {
            assert!(!Box::new(driver).stop_within(Duration::ZERO));
        } else {
            drop(driver);
        }
        assert_eq!(server.input.read_line(&mut String::new()).unwrap(), 0);
    }
}
