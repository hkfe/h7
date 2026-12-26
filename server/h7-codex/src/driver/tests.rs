use std::collections::{BTreeMap, VecDeque};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use h7_backend::{Approval, Backend, Catalog, Driver, Event, Image, Launch, McpServer};
use serde_json::{Value, json};

use crate::{CodexBackend, CodexDriver};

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

/// Stands for a Codex that stops reading its stdin once `stuck` is set:
/// each write then waits until the test ends.
struct Stuck {
    writer: Writer,
    stuck: Arc<AtomicBool>,
    release: Receiver<()>,
}

impl Write for Stuck {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.stuck.load(Ordering::SeqCst) {
            let _ = self.release.recv_timeout(WAIT);
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        self.writer.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn start(launch: &Launch) -> (CodexDriver, Receiver<Event>, Server) {
    let (input, writer) = pipe();
    start_over(launch, input, writer, None)
}

fn start_over(
    launch: &Launch,
    input: Reader,
    writer: impl Write + Send + 'static,
    learn_into: Option<PathBuf>,
) -> (CodexDriver, Receiver<Event>, Server) {
    let (reader, output) = pipe();
    let (driver, events) = CodexDriver::over(reader, writer, launch, None, learn_into).unwrap();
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
        self.send(Self::open_response(request));
    }

    fn open_response(request: &Value) -> Value {
        let (approval, sandbox) = match request["params"]["sandbox"].as_str() {
            Some("danger-full-access") => ("never", json!({"type":"dangerFullAccess"})),
            Some("read-only") => (
                "on-request",
                json!({"type":"readOnly", "networkAccess":false}),
            ),
            _ => (
                "on-request",
                json!({"type":"workspaceWrite", "writableRoots":[], "networkAccess":false,
                    "excludeTmpdirEnvVar":false, "excludeSlashTmp":false}),
            ),
        };
        json!({"id":request["id"], "result":{
            "thread":{"id":"th", "sessionId":"session", "cwd":"/work", "modelProvider":"openai",
                "cliVersion":"0.178.0", "createdAt":0, "updatedAt":0, "ephemeral":false,
                "preview":"", "projectId":null, "source":"appServer", "status":{"type":"idle"}, "turns":[]},
            "model":"current", "modelProvider":"openai", "cwd":"/work", "approvalPolicy":approval,
            "approvalsReviewer":"user", "sandbox":sandbox
        }})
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

fn start_thread() -> (CodexDriver, Receiver<Event>, Server) {
    let (driver, events, mut server) = start(&Launch::default());
    server.initialize();
    let open = server.request("thread/start");
    server.opened(&open);
    assert!(matches!(next(&events), Event::Started { .. }));
    (driver, events, server)
}

#[test]
fn forks_and_untrusted_folders_are_refused_before_spawn() {
    let backend = CodexBackend::new("missing-codex-program");
    let fork = Launch {
        fork: true,
        project_settings: true,
        ..Launch::default()
    };
    let Err(error) = backend.spawn(&fork) else {
        panic!("started a fork");
    };
    assert_eq!(error.kind(), io::ErrorKind::Unsupported);
    assert_eq!(error.to_string(), "Codex threads cannot be forked yet");
    let Err(error) = backend.spawn(&Launch::default()) else {
        panic!("started in an untrusted folder");
    };
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    assert!(error.to_string().contains("trust the folder first"));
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
        assert_eq!(open["params"]["approvalsReviewer"], "user");
        assert_eq!(open["params"]["sandbox"], "read-only");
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
        ("codex-n42", Approval::Allow),
        ("codex-sedit", Approval::Deny("no".into())),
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
        cwd: "/work".into(),
        ..Launch::default()
    });
    server.initialize();
    let resume = server.request("thread/resume");
    assert_eq!(resume["params"]["threadId"], "th");
    assert_eq!(resume["params"]["cwd"], "/work");
    assert_eq!(resume["params"]["approvalPolicy"], "on-request");
    assert_eq!(resume["params"]["approvalsReviewer"], "user");
    assert_eq!(resume["params"]["sandbox"], "read-only");
    assert_eq!(resume["params"]["excludeTurns"], true);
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
fn interrupt_drops_every_message_queued_before_the_thread_exists() {
    let (mut driver, events, mut server) = start(&Launch::default());
    driver.send("one", &[]).unwrap();
    driver.send("two", &[]).unwrap();
    driver.interrupt().unwrap();
    for _ in 0..2 {
        assert_eq!(
            next(&events),
            Event::notice("Interrupted before it was sent.".into())
        );
        assert!(matches!(
            next(&events),
            Event::TurnEnded {
                is_error: false,
                ..
            }
        ));
    }
    driver.send("keep", &[]).unwrap();
    server.initialize();
    let open = server.request("thread/start");
    server.opened(&open);
    assert!(matches!(next(&events), Event::Started { .. }));
    assert_eq!(
        server.turn()["params"]["input"],
        json!([{"type":"text", "text":"keep"}])
    );
}

#[test]
fn interrupt_uses_whichever_turn_id_arrives_first_only_once() {
    for reply_first in [true, false] {
        let (mut driver, events, mut server) = start_thread();
        driver.send("go", &[]).unwrap();
        let start = server.request("turn/start");
        driver.interrupt().unwrap();
        let turn = json!({"id":"t1", "status":"inProgress", "items":[]});
        let reply = json!({"id":start["id"], "result":{"turn":turn}});
        let notice = json!({"method":"turn/started", "params":{"threadId":"th", "turn":turn}});
        let (first, second) = if reply_first {
            (reply, notice)
        } else {
            (notice, reply)
        };
        server.send(first);
        let interrupt = server.request("turn/interrupt");
        assert_eq!(interrupt["params"], json!({"threadId":"th", "turnId":"t1"}));
        server.send(json!({"id":interrupt["id"], "result":{}}));
        server.send(second);
        server.send(json!({"method":"turn/completed", "params":{
            "threadId":"th", "turn":{"id":"t1", "items":[], "status":"interrupted"}
        }}));
        assert!(matches!(
            next(&events),
            Event::TurnEnded {
                is_error: false,
                ..
            }
        ));
        driver.interrupt().unwrap(); // idle
        driver.send("again", &[]).unwrap();
        server.request("turn/start");
    }
}

#[test]
fn a_late_start_reply_cannot_redirect_an_interrupt_for_the_next_turn() {
    let (mut driver, events, mut server) = start_thread();
    driver.send("first", &[]).unwrap();
    let first = server.request("turn/start");
    server.send(json!({"method":"turn/completed", "params":{
        "threadId":"th", "turn":{"id":"t1", "items":[], "status":"completed"}
    }}));
    assert!(matches!(next(&events), Event::TurnEnded { .. }));
    driver.send("second", &[]).unwrap();
    let second = server.request("turn/start");
    driver.interrupt().unwrap();
    for (request, id) in [(first, "t1"), (second, "t2")] {
        server.send(json!({"id":request["id"], "result":{
            "turn":{"id":id, "items":[], "status":"inProgress"}
        }}));
    }
    assert_eq!(
        server.request("turn/interrupt")["params"],
        json!({"threadId":"th", "turnId":"t2"})
    );
}

fn item(server: &mut Server, id: &str, client: Option<&str>) {
    server.send(
        json!({"method":"item/started", "params":{"threadId":"th", "turnId":"t1",
        "item":{"type":"userMessage", "id":id, "clientId":client, "content":[]}}}),
    );
    server.send(
        json!({"method":"item/completed", "params":{"threadId":"th", "turnId":"t1",
        "item":{"type":"userMessage", "id":id, "clientId":client, "content":[]}}}),
    );
}

fn turn_over(server: &mut Server, status: &str) {
    server.send(json!({"method":"turn/completed", "params":{
        "threadId":"th", "turn":{"id":"t1", "items":[], "status":status}
    }}));
}

fn steered(id: &str, taken: bool) -> Event {
    let id = id.into();
    Event::Steered { id, taken }
}

/// Waits until the driver says whether it takes a message mid-turn.
fn wait_steers(driver: &CodexDriver, wanted: bool) {
    let deadline = Instant::now() + WAIT;
    while driver.steers() != wanted {
        assert!(Instant::now() < deadline, "steers() stayed {}", !wanted);
        thread::sleep(Duration::from_millis(2));
    }
}

/// A turn that runs, its own message read.
fn steerable() -> (CodexDriver, Receiver<Event>, Server) {
    let (mut driver, events, mut server) = start_thread();
    assert!(!driver.steers());
    assert!(driver.steer("early", "too early", &[]).is_err());
    driver.send("go", &[]).unwrap();
    server.turn();
    wait_steers(&driver, true);
    item(&mut server, "i1", None);
    (driver, events, server)
}

// A message for the running turn names the turn, and is told once Codex
// reads it: by its id, or, from a Codex that gives none back, in order.
#[test]
fn a_message_goes_into_the_running_turn_and_is_told_once_read() {
    for echoes in [true, false] {
        let (mut driver, events, mut server) = steerable();
        driver.steer("a", "also this", &[]).unwrap();
        let request = server.request("turn/steer");
        assert_eq!(
            request["params"],
            json!({"threadId":"th", "expectedTurnId":"t1", "clientUserMessageId":"a",
                "input":[{"type":"text", "text":"also this"}]})
        );
        server.send(json!({"id":request["id"], "result":{"turnId":"t1"}}));
        item(&mut server, "i2", echoes.then_some("a"));
        assert_eq!(next(&events), steered("a", true));
        turn_over(&mut server, "completed");
        assert!(matches!(next(&events), Event::TurnEnded { .. }));
    }
}

// Stopped, or ended, before Codex read it: the message is H7's again, and
// told so before the turn's end.
#[test]
fn a_message_the_turn_did_not_read_is_given_back() {
    let (mut driver, events, mut server) = steerable();
    driver.steer("a", "also this", &[]).unwrap();
    let request = server.request("turn/steer");
    server.send(json!({"id":request["id"], "result":{"turnId":"t1"}}));
    // The next answer comes after that one is handled.
    driver.interrupt().unwrap();
    let interrupt = server.request("turn/interrupt");
    server.send(json!({"id":interrupt["id"], "error":{"code":-1, "message":"too late"}}));
    assert!(matches!(next(&events), Event::Notice { .. }));
    turn_over(&mut server, "interrupted");
    assert_eq!(next(&events), steered("a", false));
    assert!(matches!(next(&events), Event::TurnEnded { .. }));
    assert!(!driver.steers());
}

// Refused, or answered only after the turn ended: given back with the
// answer. A Codex without the request is not asked again.
#[test]
fn a_refused_message_is_given_back() {
    for (code, again) in [(-32600, true), (-32601, false)] {
        let (mut driver, events, mut server) = steerable();
        driver.steer("a", "also this", &[]).unwrap();
        let request = server.request("turn/steer");
        server.send(json!({"id":request["id"], "error":{"code":code, "message":"no"}}));
        assert_eq!(next(&events), steered("a", false));
        wait_steers(&driver, again);
    }
    let (mut driver, events, mut server) = steerable();
    driver.steer("a", "also this", &[]).unwrap();
    let request = server.request("turn/steer");
    turn_over(&mut server, "completed");
    assert!(matches!(next(&events), Event::TurnEnded { .. }));
    server.send(json!({"id":request["id"], "result":{"turnId":"t1"}}));
    assert_eq!(next(&events), steered("a", false));
}

#[test]
fn notifications_from_another_thread_cannot_replace_or_end_the_active_turn() {
    let (mut driver, events, mut server) = start_thread();
    driver.send("go", &[]).unwrap();
    server.turn();
    server.send(json!({"method":"turn/started", "params":{
        "threadId":"other", "turn":{"id":"foreign", "items":[], "status":"inProgress"}
    }}));
    server.send(json!({"method":"item/agentMessage/delta", "params":{
        "threadId":"other", "turnId":"foreign", "itemId":"m", "delta":"ignore"
    }}));
    server.send(json!({"method":"turn/completed", "params":{
        "threadId":"other", "turn":{"id":"foreign", "items":[], "status":"completed"}
    }}));
    server.send(json!({"method":"item/agentMessage/delta", "params":{
        "threadId":"th", "turnId":"t1", "itemId":"m", "delta":"here"
    }}));
    assert_eq!(
        next(&events),
        Event::TextDelta {
            text: "here".into()
        }
    );
    driver.interrupt().unwrap();
    assert_eq!(
        server.request("turn/interrupt")["params"],
        json!({"threadId":"th", "turnId":"t1"})
    );
}

#[test]
fn approvals_h7_cannot_show_are_declined_without_opening_a_prompt() {
    let (mut driver, events, mut server) = start_thread();
    driver.send("go", &[]).unwrap();
    server.turn();
    let command = "item/commandExecution/requestApproval";
    for (id, method, mut params, what) in [
        (
            1,
            command,
            json!({"command":"ls", "kind":"writeStdin"}),
            "terminal input",
        ),
        (
            2,
            command,
            json!({"command":"ls", "networkApprovalContext":{
                "host":"example.org", "protocol":"https"
            }}),
            "network",
        ),
        (3, command, json!({"command":null}), "no command"),
        (
            4,
            "item/fileChange/requestApproval",
            json!({"grantRoot":"/work"}),
            "directory",
        ),
    ] {
        params["threadId"] = json!("th");
        params["turnId"] = json!("t1");
        params["itemId"] = json!("item");
        params["startedAtMs"] = json!(1);
        server.send(json!({"id":id, "method":method, "params":params}));
        assert_eq!(
            server.read(),
            json!({"id":id, "result":{"decision":"decline"}})
        );
        assert!(matches!(next(&events), Event::Notice { text, .. }
            if text.contains("declined") && text.contains(what) && text.contains("because")));
        assert_eq!(
            driver
                .approve(&format!("codex-n{id}"), &params, Approval::Allow, None)
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound
        );
    }
}

#[test]
fn dismissing_a_question_answers_with_an_empty_map_and_retires_it() {
    let (mut driver, events, mut server) = start_thread();
    driver.send("go", &[]).unwrap();
    server.turn();
    server.send(
        json!({"id":"ask", "method":"item/tool/requestUserInput", "params":{
            "threadId":"th", "turnId":"t1", "itemId":"q", "isBlocking":true,
            "questions":[{"id":"path", "header":"Folder", "question":"Where?"}]
        }}),
    );
    let Event::Question {
        request_id, input, ..
    } = next(&events)
    else {
        panic!("expected question");
    };
    assert_eq!(
        driver
            .approve(&request_id, &input, Approval::Allow, None)
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidInput
    );
    driver
        .approve(&request_id, &input, Approval::Deny("skip".into()), None)
        .unwrap();
    assert_eq!(server.read(), json!({"id":"ask", "result":{"answers":{}}}));
    assert_eq!(
        driver
            .answer(&request_id, &input, &BTreeMap::new())
            .unwrap_err()
            .kind(),
        io::ErrorKind::NotFound
    );
}

#[test]
fn a_different_policy_or_reviewer_ends_the_session_before_sending() {
    for (method, resume) in [("thread/start", None), ("thread/resume", Some("th"))] {
        for (field, actual) in [
            ("approvalPolicy", "never"),
            ("approvalsReviewer", "auto_review"),
        ] {
            let (mut driver, events, mut server) = start(&Launch {
                resume: resume.map(String::from),
                ..Launch::default()
            });
            driver.send("queued", &[]).unwrap();
            server.initialize();
            let open = server.request(method);
            let mut response = Server::open_response(&open);
            response["result"][field] = json!(actual);
            server.send(response);
            assert!(matches!(next(&events), Event::Notice { text, .. }
                if text.contains(field) && text.contains(actual)));
            assert!(matches!(next(&events), Event::Ended { .. }));
            assert_eq!(server.input.read_line(&mut String::new()).unwrap(), 0);
        }
    }
}

/// Opens a thread in `mode`, with `sandbox` as the one Codex reports.
fn open_with_sandbox(
    method: &str,
    mode: &str,
    sandbox: &Value,
) -> (CodexDriver, Receiver<Event>, Server) {
    let (mut driver, events, mut server) = start(&Launch {
        resume: (method == "thread/resume").then(|| "th".into()),
        mode: Some(mode.into()),
        ..Launch::default()
    });
    driver.send("queued", &[]).unwrap();
    server.initialize();
    let open = server.request(method);
    let mut response = Server::open_response(&open);
    response["result"]["sandbox"] = sandbox.clone();
    server.send(response);
    (driver, events, server)
}

#[test]
fn a_missing_or_wider_sandbox_ends_the_session_before_sending() {
    let read_only = json!({"type":"readOnly", "networkAccess":false});
    let read_only_online = json!({"type":"readOnly", "networkAccess":true});
    let workspace =
        json!({"type":"workspaceWrite", "writableRoots":["/home/me"], "networkAccess":false});
    let external = json!({"type":"externalSandbox", "networkAccess":"restricted"});
    let full = json!({"type":"dangerFullAccess"});
    for method in ["thread/start", "thread/resume"] {
        for (mode, sandbox) in [
            ("default", &Value::Null),
            ("default", &json!({})),
            ("default", &json!("read-only")),
            ("default", &workspace),
            ("default", &external),
            ("default", &full),
            ("default", &read_only_online),
            ("plan", &workspace),
            ("plan", &read_only_online),
            ("acceptEdits", &Value::Null),
            ("acceptEdits", &external),
            ("acceptEdits", &full),
            ("acceptEdits", &read_only_online),
            ("bypassPermissions", &Value::Null),
            ("bypassPermissions", &read_only),
        ] {
            let (_driver, events, mut server) = open_with_sandbox(method, mode, sandbox);
            let event = next(&events);
            assert!(
                matches!(&event, Event::Notice { text, .. }
                if text.contains("ending session: expected sandbox")
                    && text.contains(&format!("got {} ", sandbox["type"]))
                    && !text.contains("/home/me")),
                "{method} {mode} {sandbox}: {event:?}"
            );
            assert!(matches!(next(&events), Event::Ended { .. }));
            // Stdin is closed and the queued message was never sent.
            assert_eq!(server.input.read_line(&mut String::new()).unwrap(), 0);
        }
    }
}

#[test]
fn a_sandbox_as_strict_as_the_mode_opens_the_thread() {
    let read_only = json!({"type":"readOnly", "networkAccess":false});
    // The roots and network of a workspace are the user's Codex config.
    let workspace = json!({"type":"workspaceWrite", "writableRoots":["/shared"],
        "networkAccess":true, "excludeTmpdirEnvVar":false, "excludeSlashTmp":false});
    for method in ["thread/start", "thread/resume"] {
        for (mode, sandbox) in [
            ("default", &read_only),
            ("plan", &read_only),
            ("acceptEdits", &workspace),
            // Codex on Windows with its sandbox off, or a managed policy.
            ("acceptEdits", &read_only),
            ("bypassPermissions", &json!({"type":"dangerFullAccess"})),
        ] {
            let (_driver, events, mut server) = open_with_sandbox(method, mode, sandbox);
            let event = next(&events);
            assert!(
                matches!(&event, Event::Started { permission_mode, .. } if permission_mode == mode),
                "{method} {mode} {sandbox}: {event:?}"
            );
            assert_eq!(server.turn()["params"]["input"][0]["text"], "queued");
        }
    }
}

#[test]
fn startup_failure_reports_the_error_and_ends_the_session() {
    let (_driver, events, mut server) = start(&Launch::default());
    server.initialize();
    let open = server.request("thread/start");
    server.send(json!({"id":open["id"], "error":{"code":-32001, "message":"cannot start"}}));
    assert!(matches!(next(&events), Event::Notice { text, .. } if text.contains("cannot start")));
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
    server.send(
        json!({"id":7, "method":"item/commandExecution/requestApproval", "params":{
            "threadId":"th", "turnId":"t1", "itemId":"shell", "startedAtMs":1,
            "command":"ls", "networkApprovalContext":null
        }}),
    );
    assert!(matches!(next(&events), Event::ApprovalNeeded { .. }));
    server.send(
        json!({"method":"serverRequest/resolved", "params":{"threadId":"th", "requestId":7}}),
    );
    assert_eq!(
        next(&events),
        Event::ApprovalCancelled {
            request_id: "codex-n7".into()
        }
    );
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

fn h7_server() -> McpServer {
    McpServer {
        command: "/opt/h7/h7-server".into(),
        args: vec!["mcp".into(), "--thread".into(), "t1".into()],
        env: [("H7_MCP_TOKEN".to_owned(), "secret".to_owned())].into(),
        config_file: None,
    }
}

#[test]
fn h7s_mcp_server_goes_in_the_thread_config_on_start_and_resume_only_once_gated() {
    // Its tool calls would skip H7's gate, so it stays off until gated.
    let h7 = if crate::MCP_GATED {
        json!({"mcp_servers.h7": {
            "command": "/opt/h7/h7-server",
            "args": ["mcp", "--thread", "t1"],
            "env": {"H7_MCP_TOKEN": "secret"},
        }})
    } else {
        Value::Null
    };
    for (resume, method) in [(None, "thread/start"), (Some("th"), "thread/resume")] {
        let (_driver, events, mut server) = start(&Launch {
            resume: resume.map(String::from),
            mcp: Some(h7_server()),
            ..Launch::default()
        });
        server.initialize();
        let open = server.request(method);
        assert_eq!(open["params"]["config"], h7, "{method}");
        server.opened(&open);
        assert!(matches!(next(&events), Event::Started { .. }));
    }
}

#[test]
fn a_launch_without_h7s_server_sends_no_config() {
    let (_driver, events, mut server) = start(&Launch::default());
    server.initialize();
    let open = server.request("thread/start");
    assert!(open["params"].get("config").is_none(), "{open}");
    server.opened(&open);
    assert!(matches!(next(&events), Event::Started { .. }));
}

#[test]
fn each_mode_maps_to_its_approval_policy_and_sandbox() {
    let table = [
        ("default", "on-request", "read-only", "readOnly"),
        (
            "acceptEdits",
            "on-request",
            "workspace-write",
            "workspaceWrite",
        ),
        ("plan", "on-request", "read-only", "readOnly"),
        (
            "bypassPermissions",
            "never",
            "danger-full-access",
            "dangerFullAccess",
        ),
    ];
    for (mode, approval, sandbox, _) in table {
        let (_driver, events, mut server) = start(&Launch {
            mode: Some(mode.into()),
            ..Launch::default()
        });
        server.initialize();
        let open = server.request("thread/start");
        assert_eq!(open["params"]["approvalPolicy"], approval, "{mode}");
        assert_eq!(open["params"]["sandbox"], sandbox, "{mode}");
        server.opened(&open);
        assert!(
            matches!(next(&events), Event::Started { permission_mode, .. }
            if permission_mode == mode)
        );
    }
    let (mut driver, events, mut server) = start_thread();
    for (mode, approval, _, policy) in table {
        driver.set_mode(mode).unwrap();
        assert_eq!(next(&events), Event::ModeChanged { mode: mode.into() });
        driver.send("hi", &[]).unwrap();
        let turn = server.turn();
        assert_eq!(turn["params"]["approvalPolicy"], approval, "{mode}");
        assert_eq!(turn["params"]["sandboxPolicy"]["type"], policy, "{mode}");
        server.send(json!({"method":"turn/completed", "params":{"threadId":"th",
            "turn":{"id":"t1", "status":"completed", "items":[]}}}));
        while !matches!(next(&events), Event::TurnEnded { .. }) {}
    }
}

#[test]
fn auto_is_refused_and_a_launch_in_it_starts_in_default() {
    let (_driver, events, mut server) = start(&Launch {
        mode: Some("auto".into()),
        ..Launch::default()
    });
    assert!(matches!(next(&events), Event::Notice { text, .. }
        if text.contains("no auto mode") && text.contains("default")));
    server.initialize();
    let open = server.request("thread/start");
    assert_eq!(open["params"]["approvalPolicy"], "on-request");
    assert_eq!(open["params"]["sandbox"], "read-only");
    server.opened(&open);
    assert!(
        matches!(next(&events), Event::Started { permission_mode, .. }
        if permission_mode == "default")
    );

    let (mut driver, events, mut server) = start_thread();
    let error = driver.set_mode("auto").unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    assert!(error.to_string().contains("no auto mode"), "{error}");
    server.send(
        json!({"id":7, "method":"item/commandExecution/requestApproval", "params":{
            "threadId":"th", "turnId":"t1", "itemId":"shell", "startedAtMs":1,
            "command":"ls", "networkApprovalContext":null
        }}),
    );
    let Event::ApprovalNeeded {
        request_id, input, ..
    } = next(&events)
    else {
        panic!("expected an approval");
    };
    let error = driver
        .approve(&request_id, &input, Approval::Allow, Some("auto"))
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    // Neither changed the mode, and the approval is still open.
    driver.send("hi", &[]).unwrap();
    let turn = server.request("turn/start");
    assert!(turn["params"].get("approvalPolicy").is_none(), "{turn}");
    driver
        .approve(&request_id, &input, Approval::Allow, None)
        .unwrap();
    assert_eq!(server.read()["result"]["decision"], "accept");
    assert!(events.try_recv().is_err());
}

fn ended(events: &Receiver<Event>) -> String {
    loop {
        if let Event::Ended { reason } = next(events) {
            return reason;
        }
    }
}

#[test]
fn a_codex_that_stops_reading_its_input_is_ended() {
    let (input, writer) = pipe();
    let stuck = Arc::new(AtomicBool::new(false));
    let (_release, release) = mpsc::channel();
    let writer = Stuck {
        writer,
        stuck: Arc::clone(&stuck),
        release,
    };
    let (mut driver, events, mut server) = start_over(&Launch::default(), input, writer, None);
    server.initialize();
    let open = server.request("thread/start");
    server.opened(&open);
    assert!(matches!(next(&events), Event::Started { .. }));
    driver.set_stall_timeout(Duration::from_millis(200));
    // An idle session is not stuck.
    thread::sleep(Duration::from_millis(500));
    assert!(events.try_recv().is_err());
    stuck.store(true, Ordering::SeqCst);
    let sent = Instant::now();
    driver.send("hi", &[]).unwrap();
    assert_eq!(ended(&events), "codex stopped reading its input");
    assert!(sent.elapsed() >= Duration::from_millis(200));
    assert_eq!(
        driver.send("again", &[]).unwrap_err().kind(),
        io::ErrorKind::BrokenPipe
    );
}

#[test]
fn a_codex_that_never_answers_the_handshake_is_ended() {
    for method in ["initialize", "thread/start", "thread/resume"] {
        let (mut driver, events, mut server) = start(&Launch {
            resume: (method == "thread/resume").then(|| "th".into()),
            ..Launch::default()
        });
        driver.set_stall_timeout(Duration::from_millis(100));
        if method == "initialize" {
            server.request("initialize");
        } else {
            server.initialize();
            server.request(method);
        }
        let reason = ended(&events);
        assert!(
            reason.contains(&format!("did not answer {method}")),
            "{reason}"
        );
        // Stdin is closed.
        assert_eq!(server.input.read_line(&mut String::new()).unwrap(), 0);
    }
}

#[test]
fn a_codex_that_never_answers_an_interrupt_is_ended() {
    let (mut driver, events, mut server) = start_thread();
    driver.set_stall_timeout(Duration::from_millis(100));
    driver.send("hi", &[]).unwrap();
    server.turn();
    // Waiting for the turn itself is not a stall.
    thread::sleep(Duration::from_millis(400));
    driver.interrupt().unwrap();
    server.request("turn/interrupt");
    let reason = ended(&events);
    assert!(reason.contains("did not answer turn/interrupt"), "{reason}");
}

/// A started chat that keeps Codex's models for `program`, which must be
/// the test's own: they are kept for the whole process.
fn start_learning(launch: &Launch, program: &str) -> (CodexDriver, Receiver<Event>, Server) {
    let (input, writer) = pipe();
    let (driver, events, mut server) = start_over(launch, input, writer, Some(program.into()));
    server.initialize();
    let open = server.request(if launch.resume.is_some() {
        "thread/resume"
    } else {
        "thread/start"
    });
    server.opened(&open);
    assert!(matches!(next(&events), Event::Started { .. }));
    (driver, events, server)
}

fn catalog(program: &str) -> Catalog {
    CodexBackend::new(program).catalog().unwrap()
}

/// The catalog for `program`, once its models are known.
fn learned(program: &str) -> Catalog {
    let since = Instant::now();
    loop {
        let catalog = catalog(program);
        if !catalog.models.is_empty() {
            return catalog;
        }
        assert!(since.elapsed() < WAIT, "no models were learned");
        thread::sleep(Duration::from_millis(5));
    }
}

/// Sends a message and completes its turn: nothing else may be said.
fn a_turn_completes(driver: &mut CodexDriver, events: &Receiver<Event>, server: &mut Server) {
    driver.send("hi", &[]).unwrap();
    server.turn();
    server.send(json!({"method":"turn/completed", "params":{
        "threadId":"th", "turn":{"id":"t1", "status":"completed", "items":[]}
    }}));
    let event = next(events);
    assert!(
        matches!(
            event,
            Event::TurnEnded {
                is_error: false,
                ..
            }
        ),
        "{event:?}"
    );
}

#[test]
fn the_models_codex_reports_reach_the_catalog() {
    let program = "driver-tests/two-pages";
    let built_in = catalog(program);
    let (mut driver, events, mut server) = start_learning(&Launch::default(), program);
    let first = server.request("model/list");
    server.send(json!({"id":first["id"], "result":{
        "data":[{"id":"a", "model":"gpt-a"}], "nextCursor":"next"
    }}));
    let second = server.request("model/list");
    assert_eq!(second["params"]["cursor"], "next");
    // Half a list is not shown.
    assert_eq!(catalog(program), built_in);
    server.send(json!({"id":second["id"], "result":{
        "data":[{"id":"b", "model":"gpt-b", "isDefault":true}], "nextCursor":null
    }}));
    let catalog = learned(program);
    let ids: Vec<&str> = catalog.models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["gpt-a", "gpt-b"]);
    assert_eq!(catalog.default_model.as_deref(), Some("gpt-b"));
    assert_eq!(catalog.modes, built_in.modes);
    assert_eq!(catalog.efforts, built_in.efforts);
    a_turn_completes(&mut driver, &events, &mut server);

    // A resumed chat asks again, and the newer list wins.
    let resume = Launch {
        resume: Some("th".into()),
        ..Launch::default()
    };
    let (_driver, _events, mut server) = start_learning(&resume, program);
    let request = server.request("model/list");
    server.send(json!({"id":request["id"], "result":{"data":[{"model":"gpt-c"}]}}));
    let since = Instant::now();
    while learned(program).models[0].id != "gpt-c" {
        assert!(since.elapsed() < WAIT, "the newer list was not learned");
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_bad_answer_about_models_leaves_the_chat_working() {
    let program = "driver-tests/bad-answers";
    for answer in [
        json!({"error":{"code":-32601, "message":"unknown method"}}),
        json!({"error":"no"}),
        json!({"result":null}),
        json!({"result":{"data":[{"displayName":"no id"}]}}),
        json!({"result":{"data":{}, "nextCursor":7}}),
    ] {
        let (mut driver, events, mut server) = start_learning(&Launch::default(), program);
        let mut answer = answer;
        answer["id"] = server.request("model/list")["id"].clone();
        server.send(answer);
        a_turn_completes(&mut driver, &events, &mut server);
        assert!(catalog(program).models.is_empty());
        // The next thing said is the end.
        drop(server);
        assert_eq!(
            next(&events),
            Event::Ended {
                reason: "codex exited".into()
            }
        );
    }
}

#[test]
fn a_model_list_that_never_comes_does_not_hold_up_the_chat() {
    let program = "driver-tests/silent";
    let (mut driver, events, mut server) = start_learning(&Launch::default(), program);
    driver.set_stall_timeout(Duration::from_millis(200));
    let request = server.request("model/list");
    a_turn_completes(&mut driver, &events, &mut server);
    // Well past the time any request of the chat's own may take.
    assert_eq!(
        events.recv_timeout(Duration::from_secs(1)),
        Err(RecvTimeoutError::Timeout)
    );
    a_turn_completes(&mut driver, &events, &mut server);
    // Late is still an answer.
    server.send(json!({"id":request["id"], "result":{"data":[{"model":"gpt-late"}]}}));
    assert_eq!(learned(program).models[0].id, "gpt-late");
}

// `/model` lists `default` first, and Codex has no model of that name.
#[test]
fn the_default_model_is_never_sent_by_that_name() {
    let program = "driver-tests/default";
    let default = Launch {
        model: Some("default".into()),
        ..Launch::default()
    };
    let (input, writer) = pipe();
    let (mut driver, events, mut server) =
        start_over(&default, input, writer, Some(program.into()));
    server.initialize();
    let open = server.request("thread/start");
    assert!(open["params"].get("model").is_none(), "{open}");
    server.opened(&open);
    assert!(matches!(next(&events), Event::Started { .. }));
    let request = server.request("model/list");
    // Not known yet: refused, with nothing changed.
    let error = driver.set_model("default").unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    server.send(json!({"id":request["id"], "result":{
        "data":[{"model":"gpt-a"}, {"model":"gpt-b", "isDefault":true}]
    }}));
    learned(program);
    driver.set_model("default").unwrap();
    assert_eq!(
        next(&events),
        Event::ModelChanged {
            model: "gpt-b".into()
        }
    );
    driver.send("hi", &[]).unwrap();
    assert_eq!(server.turn()["params"]["model"], "gpt-b");

    // A thread that slept is resumed with the real name too.
    let resume = Launch {
        resume: Some("th".into()),
        ..default
    };
    let (mut driver, _events, mut server) = start_learning(&resume, program);
    server.request("model/list");
    driver.send("hi", &[]).unwrap();
    assert_eq!(server.turn()["params"]["model"], "gpt-b");
}

// After H7 restarts, a thread set to `default` is resumed before Codex has
// said which model that is.
#[test]
fn a_thread_resumed_on_default_gets_it_once_codex_says_which_it_is() {
    let resume = Launch {
        resume: Some("th".into()),
        model: Some("default".into()),
        ..Launch::default()
    };
    let list = |id: &Value| json!({"id":id, "result":{"data":[{"model":"gpt-a"}, {"model":"gpt-b", "isDefault":true}]}});
    let (mut driver, events, mut server) = start_learning(&resume, "driver-tests/resumed");
    let request = server.request("model/list");
    driver.send("hi", &[]).unwrap();
    assert!(server.turn()["params"].get("model").is_none());
    server.send(list(&request["id"]));
    assert_eq!(
        next(&events),
        Event::ModelChanged {
            model: "gpt-b".into()
        }
    );
    driver.send("hi", &[]).unwrap();
    assert_eq!(server.turn()["params"]["model"], "gpt-b");

    // One picked in the meantime stays.
    let program = "driver-tests/resumed-picked";
    let (mut driver, events, mut server) = start_learning(&resume, program);
    let request = server.request("model/list");
    driver.set_model("gpt-a").unwrap();
    assert!(matches!(next(&events), Event::ModelChanged { model } if model == "gpt-a"));
    server.send(list(&request["id"]));
    learned(program);
    driver.send("hi", &[]).unwrap();
    assert_eq!(server.turn()["params"]["model"], "gpt-a");
}
