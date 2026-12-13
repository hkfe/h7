#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::{HashMap, VecDeque};
use std::time::Duration;

use h7_protocol::PROTOCOL_VERSION;
use h7_protocol::codec::{MessageReader, write_message};
use h7_protocol::event::{AgentEvent, OutputStream, SessionState, ToolKind};
use h7_protocol::methods::{
    ClientInfo, ClientKind, Empty, HelloParams, HelloResult, ServerStatusResult,
    SessionCreateResult, SessionEventParams, SessionInfo, SessionListResult, SessionLiveParams,
    SessionSendResult, SessionStateParams, SessionSubscribeResult, capability, method,
};
use h7_protocol::rpc::{Message, Notification, Outcome, Request, Response, code};
use h7_protocol::test_support::TempHome;
use h7_protocol::transport::{Stream, connect};
use h7_protocol::tunnel::{
    AcceptPolicy, TunnelActivity, TunnelInboxResult, TunnelPolicyResult, TunnelRecentResult,
    TunnelSendResult, TunnelThreadResult, Via,
};
use h7_server::backend::fake::STUBBORN_DELAY;
use h7_server::{ServerConfig, run};
use serde_json::{Value, json};
use tokio::io::{ReadHalf, WriteHalf};
use tokio::task::JoinHandle;

type ServerTask = JoinHandle<anyhow::Result<()>>;

fn start() -> ServerTask {
    tokio::spawn(run(ServerConfig {
        enable_fake_backend: false,
        handle_signals: false,
        take_start_lock: true,
        ..Default::default()
    }))
}

fn start_fake() -> ServerTask {
    tokio::spawn(run(ServerConfig {
        enable_fake_backend: true,
        handle_signals: false,
        take_start_lock: true,
        ..Default::default()
    }))
}

/// How long a test waits for something the server should deliver.
const WAIT: Duration = Duration::from_secs(5);

/// Retries `connect` until the freshly spawned server has bound.
async fn connect_retry() -> Stream {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        match connect().await {
            Ok(stream) => return stream,
            Err(e) if tokio::time::Instant::now() >= deadline => panic!("connect failed: {e}"),
            Err(_) => tokio::time::sleep(Duration::from_millis(10)).await,
        }
    }
}

struct Conn {
    reader: MessageReader<ReadHalf<Stream>>,
    writer: WriteHalf<Stream>,
    next_id: u64,
    /// Notifications that arrived while waiting for a response.
    inbox: VecDeque<Notification>,
    /// Responses that arrived while waiting for another one, by id.
    responses: HashMap<u64, Response>,
}

impl Conn {
    async fn open() -> Conn {
        let (r, w) = tokio::io::split(connect_retry().await);
        Conn {
            reader: MessageReader::new(r),
            writer: w,
            next_id: 1,
            inbox: VecDeque::new(),
            responses: HashMap::new(),
        }
    }

    async fn request(&mut self, method: &str, params: Value) -> Response {
        let id = self.start(method, params).await;
        self.response(id).await
    }

    /// Sends a request without waiting for its response; returns its id.
    async fn start(&mut self, method: &str, params: Value) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        let msg = Message::Request(Request::new(id, method, params));
        write_message(&mut self.writer, &msg).await.unwrap();
        id
    }

    /// The response to request `id`, keeping other responses and
    /// notifications that arrive first.
    async fn response(&mut self, id: u64) -> Response {
        if let Some(resp) = self.responses.remove(&id) {
            return resp;
        }
        loop {
            match self.reader.next().await.unwrap() {
                Some(Message::Response(resp)) if resp.id == id => return resp,
                Some(Message::Response(resp)) => {
                    self.responses.insert(resp.id, resp);
                }
                Some(Message::Notification(n)) => self.inbox.push_back(n),
                other => panic!("expected a response, got {other:?}"),
            }
        }
    }

    /// The next notification, queued or still to arrive.
    async fn notification(&mut self) -> Notification {
        if let Some(n) = self.inbox.pop_front() {
            return n;
        }
        match tokio::time::timeout(WAIT, self.reader.next())
            .await
            .expect("timed out waiting for a notification")
            .unwrap()
        {
            Some(Message::Notification(n)) => n,
            other => panic!("expected a notification, got {other:?}"),
        }
    }

    async fn create(&mut self, prompt: Option<&str>) -> String {
        let params = json!({"backend": "fake", "cwd": std::env::temp_dir(), "prompt": prompt});
        let result: SessionCreateResult = ok(self.request(method::SESSION_CREATE, params).await);
        result.session_id
    }

    async fn subscribe(&mut self, id: &str, from_seq: u64) -> SessionSubscribeResult {
        let params = json!({"session_id": id, "from_seq": from_seq});
        ok(self.request(method::SESSION_SUBSCRIBE, params).await)
    }

    async fn send_text(&mut self, id: &str, text: &str) -> u64 {
        let params = json!({"session_id": id, "text": text});
        let result: SessionSendResult = ok(self.request(method::SESSION_SEND, params).await);
        result.turn.expect("session.send must return the turn")
    }

    /// Collects events and states until `done` accepts the stream so far.
    async fn collect_until(
        &mut self,
        done: impl Fn(&[(u64, AgentEvent)], &[SessionState]) -> bool,
    ) -> (Vec<(u64, AgentEvent)>, Vec<SessionState>) {
        let mut events = Vec::new();
        let mut states = Vec::new();
        while !done(&events, &states) {
            let n = self.notification().await;
            match n.method.as_str() {
                method::SESSION_EVENT => {
                    let p: SessionEventParams = serde_json::from_value(n.params).unwrap();
                    events.push((p.seq, p.event));
                }
                method::SESSION_STATE => {
                    let p: SessionStateParams = serde_json::from_value(n.params).unwrap();
                    states.push(p.state);
                }
                other => panic!("unexpected notification {other}"),
            }
        }
        (events, states)
    }

    async fn shutdown(mut self) {
        let _: Empty = ok(self.request(method::SERVER_SHUTDOWN, json!({})).await);
    }

    async fn hello_with(&mut self, protocol_version: u32) -> Response {
        self.hello_caps(protocol_version, vec![]).await
    }

    async fn hello_caps(&mut self, protocol_version: u32, capabilities: Vec<String>) -> Response {
        let params = HelloParams {
            protocol_version,
            client: ClientInfo {
                name: "test".into(),
                version: "0".into(),
                kind: ClientKind::Other,
                pid: std::process::id(),
                cwd: std::env::current_dir().unwrap(),
            },
            capabilities,
        };
        self.request(method::HELLO, serde_json::to_value(params).unwrap())
            .await
    }

    async fn hello(&mut self) -> HelloResult {
        ok(self.hello_with(PROTOCOL_VERSION).await)
    }

    async fn status(&mut self) -> ServerStatusResult {
        ok(self.request(method::SERVER_STATUS, json!({})).await)
    }
}

fn ok<T: serde::de::DeserializeOwned>(resp: Response) -> T {
    match resp.outcome {
        Outcome::Ok(v) => serde_json::from_value(v).unwrap(),
        Outcome::Err(e) => panic!("unexpected error: {e}"),
    }
}

fn err_code(resp: Response) -> i32 {
    match resp.outcome {
        Outcome::Err(e) => e.code,
        Outcome::Ok(v) => panic!("unexpected success: {v}"),
    }
}

async fn stop(server: ServerTask) {
    tokio::time::timeout(Duration::from_secs(10), server)
        .await
        .expect("run must finish")
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn hello_then_status() {
    let _home = TempHome::new();
    let server = start();
    let mut c = Conn::open().await;
    let hello = c.hello().await;
    assert_eq!(hello.protocol_version, 1);
    assert_eq!(hello.client_id, 1);

    let status = c.status().await;
    assert_eq!(status.clients, 1);
    assert_eq!(status.sessions, 0);
    assert_eq!(status.pid, std::process::id());
    assert_eq!(status.protocol_version, 1);

    let _: Empty = ok(c.request(method::SERVER_SHUTDOWN, json!({})).await);
    stop(server).await;
}

#[tokio::test]
async fn request_before_hello_is_rejected() {
    let _home = TempHome::new();
    let server = start();
    let mut c = Conn::open().await;
    let resp = c.request(method::SERVER_STATUS, json!({})).await;
    assert_eq!(err_code(resp), code::NOT_INITIALIZED);
    assert!(c.reader.next().await.unwrap().is_none(), "stream must end");

    let mut c2 = Conn::open().await;
    c2.hello().await;
    let _: Empty = ok(c2.request(method::SERVER_SHUTDOWN, json!({})).await);
    stop(server).await;
}

#[tokio::test]
async fn version_mismatch() {
    let _home = TempHome::new();
    let server = start();
    let mut c = Conn::open().await;
    let resp = c.hello_with(999).await;
    match resp.outcome {
        Outcome::Err(e) => {
            assert_eq!(e.code, code::VERSION_MISMATCH);
            assert!(e.message.contains("999") && e.message.contains('1'), "{e}");
            assert!(e.message.contains("h7 server restart"), "{e}");
        }
        Outcome::Ok(v) => panic!("unexpected success: {v}"),
    }

    let mut c2 = Conn::open().await;
    c2.hello().await;
    let _: Empty = ok(c2.request(method::SERVER_SHUTDOWN, json!({})).await);
    stop(server).await;
}

#[tokio::test]
async fn unknown_method() {
    let _home = TempHome::new();
    let server = start();
    let mut c = Conn::open().await;
    c.hello().await;
    let resp = c.request("nope.nope", json!({})).await;
    assert_eq!(err_code(resp), code::METHOD_NOT_FOUND);
    // The connection stays usable.
    assert_eq!(c.status().await.clients, 1);

    let _: Empty = ok(c.request(method::SERVER_SHUTDOWN, json!({})).await);
    stop(server).await;
}

#[tokio::test]
async fn parse_error_keeps_connection_open() {
    use tokio::io::AsyncWriteExt;
    let _home = TempHome::new();
    let server = start();
    let mut c = Conn::open().await;
    c.hello().await;
    c.writer.write_all(b"this is not json\n").await.unwrap();
    match c.reader.next().await.unwrap() {
        Some(Message::Response(resp)) => {
            assert_eq!(resp.id, 0);
            assert_eq!(err_code(resp), code::PARSE_ERROR);
        }
        other => panic!("expected a parse error response, got {other:?}"),
    }
    assert_eq!(c.status().await.clients, 1);

    let _: Empty = ok(c.request(method::SERVER_SHUTDOWN, json!({})).await);
    stop(server).await;
}

#[tokio::test]
async fn two_clients_get_distinct_ids() {
    let _home = TempHome::new();
    let server = start();
    let mut a = Conn::open().await;
    assert_eq!(a.hello().await.client_id, 1);
    let mut b = Conn::open().await;
    assert_eq!(b.hello().await.client_id, 2);
    assert_eq!(a.status().await.clients, 2);

    drop(a);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let clients = b.status().await.clients;
        if clients == 1 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "client count stuck at {clients}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let _: Empty = ok(b.request(method::SERVER_SHUTDOWN, json!({})).await);
    stop(server).await;
}

#[tokio::test]
async fn second_hello_is_rejected() {
    let _home = TempHome::new();
    let server = start();
    let mut c = Conn::open().await;
    let first = c.hello().await;

    let resp = c.hello_with(PROTOCOL_VERSION).await;
    match resp.outcome {
        Outcome::Err(e) => {
            assert_eq!(e.code, code::INVALID_REQUEST);
            assert_eq!(e.message, "already initialized");
        }
        Outcome::Ok(v) => panic!("unexpected success: {v}"),
    }
    // The connection stays open and keeps its original client id.
    assert_eq!(c.status().await.clients, 1);
    assert_eq!(first.client_id, 1);

    let _: Empty = ok(c.request(method::SERVER_SHUTDOWN, json!({})).await);
    stop(server).await;
}

#[tokio::test]
async fn many_short_connections_do_not_disturb_the_server() {
    let _home = TempHome::new();
    let server = start();
    for _ in 0..50 {
        let mut c = Conn::open().await;
        c.hello().await;
        drop(c);
    }

    let mut c = Conn::open().await;
    c.hello().await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let clients = c.status().await.clients;
        if clients == 1 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "client count stuck at {clients}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let _: Empty = ok(c.request(method::SERVER_SHUTDOWN, json!({})).await);
    stop(server).await;
}

#[tokio::test]
async fn shutdown_stops_run() {
    let _home = TempHome::new();
    let server = start();
    let mut c = Conn::open().await;
    c.hello().await;
    let _: Empty = ok(c.request(method::SERVER_SHUTDOWN, json!({})).await);
    stop(server).await;
    assert!(connect().await.is_err(), "server must no longer accept");
}

#[tokio::test]
async fn second_server_refuses_to_start() {
    let _home = TempHome::new();
    let server = start();
    let mut c = Conn::open().await;
    c.hello().await;

    let err = run(ServerConfig {
        enable_fake_backend: false,
        handle_signals: false,
        take_start_lock: true,
        ..Default::default()
    })
    .await
    .expect_err("second server must not start");
    assert!(err.to_string().contains("already running"), "{err}");

    let _: Empty = ok(c.request(method::SERVER_SHUTDOWN, json!({})).await);
    stop(server).await;
}

#[tokio::test]
async fn log_file_records_hello() {
    let home = TempHome::new();
    let server = start();
    let mut c = Conn::open().await;
    c.hello().await;
    let _: Empty = ok(c.request(method::SERVER_SHUTDOWN, json!({})).await);
    stop(server).await;

    let log = std::fs::read_to_string(home.path().join("logs").join("server.log")).unwrap();
    // The hello line, with who said it.
    let pid = format!("pid={}", std::process::id());
    assert!(
        log.lines().any(|line| line.contains(" hello ")
            && line.contains("name=test")
            && line.contains(&pid)),
        "{log}"
    );
}

fn turn_done(events: &[(u64, AgentEvent)], states: &[SessionState]) -> bool {
    states.last() == Some(&SessionState::Idle)
        && events
            .iter()
            .any(|(_, e)| matches!(e, AgentEvent::TurnCompleted { .. }))
}

#[tokio::test]
async fn create_subscribe_receives_all_events() {
    let _home = TempHome::new();
    let server = start_fake();
    let mut c = Conn::open().await;
    c.hello().await;
    let id = c.create(Some("hello")).await;
    c.subscribe(&id, 0).await;
    let (events, states) = c.collect_until(turn_done).await;

    let seqs: Vec<u64> = events.iter().map(|(s, _)| *s).collect();
    assert_eq!(seqs, (1..=7).collect::<Vec<_>>(), "{events:?}");
    assert!(matches!(events[0].1, AgentEvent::SessionStarted { .. }));
    assert_eq!(
        events[1].1,
        AgentEvent::UserMessage {
            text: "hello".into(),
            turn: Some(1),
        }
    );
    assert_eq!(states.last(), Some(&SessionState::Idle));
    c.shutdown().await;
    stop(server).await;
}

#[tokio::test]
async fn subscribe_response_precedes_replay() {
    let _home = TempHome::new();
    let server = start_fake();
    let mut c = Conn::open().await;
    c.hello().await;
    let id = c.create(Some("hello")).await;
    // Wait for the turn to finish so the replay is non-empty at subscribe time.
    let mut probe = Conn::open().await;
    probe.hello().await;
    probe.subscribe(&id, 0).await;
    probe.collect_until(turn_done).await;

    // Read raw: the very first message must be the response, then the replay.
    let request = Message::Request(Request::new(
        99,
        method::SESSION_SUBSCRIBE,
        json!({"session_id": id, "from_seq": 0}),
    ));
    write_message(&mut c.writer, &request).await.unwrap();
    match c.reader.next().await.unwrap() {
        Some(Message::Response(resp)) => {
            assert_eq!(resp.id, 99);
            let result: SessionSubscribeResult = ok(resp);
            assert_eq!(result.last_seq, 7);
        }
        other => panic!("the response must come first, got {other:?}"),
    }
    let (events, _) = c.collect_until(turn_done).await;
    let seqs: Vec<u64> = events.iter().map(|(s, _)| *s).collect();
    assert_eq!(seqs, (1..=7).collect::<Vec<_>>());
    c.shutdown().await;
    stop(server).await;
}

#[tokio::test]
async fn subscribe_from_seq_skips_stored_events() {
    let _home = TempHome::new();
    let server = start_fake();
    let mut c = Conn::open().await;
    c.hello().await;
    let id = c.create(Some("hello")).await;
    c.subscribe(&id, 0).await;
    c.collect_until(turn_done).await;

    let mut d = Conn::open().await;
    d.hello().await;
    let result = d.subscribe(&id, 5).await;
    assert_eq!(result.last_seq, 7);
    let (events, _) = d.collect_until(|events, _| events.len() == 2).await;
    let seqs: Vec<u64> = events.iter().map(|(s, _)| *s).collect();
    assert_eq!(seqs, vec![6, 7]);
    c.shutdown().await;
    stop(server).await;
}

#[tokio::test]
async fn subscribe_past_the_end_reports_the_real_last_seq() {
    let _home = TempHome::new();
    let server = start_fake();
    let mut c = Conn::open().await;
    c.hello().await;
    let id = c.create(Some("hello")).await;
    c.subscribe(&id, 0).await;
    c.collect_until(turn_done).await;

    let mut d = Conn::open().await;
    d.hello().await;
    let result = d.subscribe(&id, 100).await;
    assert_eq!(result.last_seq, 7);
    c.shutdown().await;
    stop(server).await;
}

/// Done once `n` turns have completed and the session is idle again.
fn turns_done(n: usize) -> impl Fn(&[(u64, AgentEvent)], &[SessionState]) -> bool {
    move |events, states| {
        states.last() == Some(&SessionState::Idle)
            && events
                .iter()
                .filter(|(_, e)| matches!(e, AgentEvent::TurnCompleted { .. }))
                .count()
                == n
    }
}

#[tokio::test]
async fn two_subscribers_see_identical_streams() {
    let _home = TempHome::new();
    let server = start_fake();
    let mut a = Conn::open().await;
    a.hello().await;
    let mut b = Conn::open().await;
    b.hello().await;
    let id = a.create(None).await;
    a.subscribe(&id, 0).await;
    b.subscribe(&id, 0).await;

    a.send_text(&id, "one").await;
    a.send_text(&id, "two").await;
    let (a_events, _) = a.collect_until(turns_done(2)).await;
    let (b_events, _) = b.collect_until(turns_done(2)).await;
    assert_eq!(a_events, b_events);
    let seqs: Vec<u64> = a_events.iter().map(|(s, _)| *s).collect();
    assert_eq!(seqs, (1..=a_events.len() as u64).collect::<Vec<_>>());
    a.shutdown().await;
    stop(server).await;
}

#[tokio::test]
async fn subscribe_unknown_session() {
    let _home = TempHome::new();
    let server = start_fake();
    let mut c = Conn::open().await;
    c.hello().await;
    let resp = c
        .request(
            method::SESSION_SUBSCRIBE,
            json!({"session_id": "nope", "from_seq": 0}),
        )
        .await;
    assert_eq!(err_code(resp), code::SESSION_NOT_FOUND);
    c.shutdown().await;
    stop(server).await;
}

#[tokio::test]
async fn create_unknown_backend() {
    let _home = TempHome::new();
    let server = start_fake();
    let mut c = Conn::open().await;
    c.hello().await;
    let resp = c
        .request(
            method::SESSION_CREATE,
            json!({"backend": "nope", "cwd": std::env::temp_dir()}),
        )
        .await;
    match resp.outcome {
        Outcome::Err(e) => {
            assert_eq!(e.code, code::UNKNOWN_BACKEND);
            assert!(e.message.contains("nope"), "{e}");
        }
        Outcome::Ok(v) => panic!("unexpected success: {v}"),
    }
    c.shutdown().await;
    stop(server).await;
}

#[tokio::test]
async fn create_with_bad_params() {
    let _home = TempHome::new();
    let server = start_fake();
    let mut c = Conn::open().await;
    c.hello().await;
    let resp = c
        .request(method::SESSION_CREATE, json!({"backend": 7}))
        .await;
    assert_eq!(err_code(resp), code::INVALID_PARAMS);
    let resp = c.request(method::SESSION_SEND, json!({})).await;
    assert_eq!(err_code(resp), code::INVALID_PARAMS);
    c.shutdown().await;
    stop(server).await;
}

#[tokio::test]
async fn list_reports_sessions() {
    let _home = TempHome::new();
    let server = start_fake();
    let mut c = Conn::open().await;
    c.hello().await;
    let first = c.create(None).await;
    let second = c.create(Some("hi")).await;
    let list: SessionListResult = ok(c.request(method::SESSION_LIST, json!({})).await);
    let ids: Vec<&str> = list.sessions.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, vec![first.as_str(), second.as_str()]);
    assert!(list.sessions.iter().all(|s| s.backend == "fake"));
    c.shutdown().await;
    stop(server).await;
}

#[tokio::test]
async fn interrupt_slow_turn() {
    let _home = TempHome::new();
    let server = start_fake();
    let mut c = Conn::open().await;
    c.hello().await;
    let id = c.create(None).await;
    c.subscribe(&id, 0).await;
    c.send_text(&id, "slow").await;
    // The first chunk proves the turn is under way before we interrupt it.
    c.collect_until(|events, _| {
        events
            .iter()
            .any(|(_, e)| matches!(e, AgentEvent::AssistantText { partial: true, .. }))
    })
    .await;
    let params = json!({"session_id": id});
    let _: Empty = ok(c.request(method::SESSION_INTERRUPT, params).await);
    let (events, _) = c
        .collect_until(|events, _| {
            events
                .iter()
                .any(|(_, e)| matches!(e, AgentEvent::TurnCompleted { .. }))
        })
        .await;
    assert!(
        matches!(
            events.last(),
            Some((_, AgentEvent::TurnCompleted { is_error: true, .. }))
        ),
        "{events:?}"
    );
    c.shutdown().await;
    stop(server).await;
}

#[tokio::test]
async fn close_exits_session() {
    let _home = TempHome::new();
    let server = start_fake();
    let mut c = Conn::open().await;
    c.hello().await;
    let id = c.create(None).await;
    c.subscribe(&id, 0).await;
    let _: Empty = ok(c
        .request(method::SESSION_CLOSE, json!({"session_id": id}))
        .await);
    let (events, states) = c
        .collect_until(|events, states| {
            states.last() == Some(&SessionState::Exited)
                && events
                    .iter()
                    .any(|(_, e)| matches!(e, AgentEvent::SessionExited { .. }))
        })
        .await;
    assert!(
        matches!(
            events.last(),
            Some((_, AgentEvent::SessionExited { code: Some(0) }))
        ),
        "{events:?}"
    );
    assert_eq!(states.last(), Some(&SessionState::Exited));
    c.shutdown().await;
    stop(server).await;
}

#[tokio::test]
async fn disconnect_does_not_kill_session() {
    let _home = TempHome::new();
    let server = start_fake();
    let mut a = Conn::open().await;
    a.hello().await;
    let id = a.create(Some("first")).await;
    a.subscribe(&id, 0).await;
    drop(a);

    let mut b = Conn::open().await;
    b.hello().await;
    let list: SessionListResult = ok(b.request(method::SESSION_LIST, json!({})).await);
    let info: &SessionInfo = list.sessions.first().expect("session survives");
    assert_eq!(info.id, id);
    assert_ne!(info.state, SessionState::Exited);
    b.send_text(&id, "second").await;
    b.subscribe(&id, 0).await;
    let (events, _) = b.collect_until(turns_done(2)).await;
    assert!(
        events.iter().any(|(_, e)| matches!(
            e,
            AgentEvent::AssistantText { text, partial: false } if text == "echo: second"
        )),
        "{events:?}"
    );
    b.shutdown().await;
    stop(server).await;
}

#[tokio::test]
async fn backend_crash_mid_turn() {
    let _home = TempHome::new();
    let server = start_fake();
    let mut c = Conn::open().await;
    c.hello().await;
    let id = c.create(None).await;
    c.subscribe(&id, 0).await;
    c.send_text(&id, "crash").await;
    let (events, states) = c
        .collect_until(|events, states| {
            states.last() == Some(&SessionState::Exited)
                && events
                    .iter()
                    .any(|(_, e)| matches!(e, AgentEvent::SessionExited { .. }))
        })
        .await;
    let tail: Vec<&AgentEvent> = events.iter().rev().take(3).rev().map(|(_, e)| e).collect();
    assert!(
        matches!(tail[0], AgentEvent::BackendError { .. }),
        "{events:?}"
    );
    // The turn the crash interrupted ends before the session does.
    assert_eq!(
        *tail[1],
        AgentEvent::TurnCompleted {
            is_error: true,
            result: Some("session exited".into()),
            turn: Some(1),
        }
    );
    assert_eq!(*tail[2], AgentEvent::SessionExited { code: Some(1) });
    assert_eq!(states.last(), Some(&SessionState::Exited));
    let list: SessionListResult = ok(c.request(method::SESSION_LIST, json!({})).await);
    assert_eq!(list.sessions[0].state, SessionState::Exited);

    // The server is unaffected: it still answers and still runs new sessions.
    assert_eq!(c.status().await.sessions, 1);
    let fresh = c.create(Some("hi")).await;
    assert_ne!(fresh, id);
    c.subscribe(&fresh, 0).await;
    let (events, _) = c.collect_until(turn_done).await;
    assert!(
        events.iter().any(|(_, e)| matches!(
            e,
            AgentEvent::AssistantText { text, partial: false } if text == "echo: hi"
        )),
        "{events:?}"
    );
    c.shutdown().await;
    stop(server).await;
}

#[tokio::test]
async fn slow_client_does_not_block_others() {
    let _home = TempHome::new();
    let server = start_fake();
    let mut a = Conn::open().await;
    a.hello().await;
    let id = a.create(None).await;
    a.subscribe(&id, 0).await;
    // A never reads again from here on.

    let mut b = Conn::open().await;
    b.hello().await;
    b.subscribe(&id, 0).await;
    // Big echoes fill A's socket buffers and then its outbound queue: eight
    // notifications per turn, four of them carrying the 64 KiB text.
    const FILL: usize = 60;
    let big = "x".repeat(64 * 1024);
    for _ in 0..FILL {
        b.send_text(&id, &big).await;
    }
    tokio::time::timeout(Duration::from_secs(30), b.collect_until(turns_done(FILL)))
        .await
        .expect("B fell behind while A was stalled");

    let two_turns = async {
        b.send_text(&id, "one").await;
        b.send_text(&id, "two").await;
        b.collect_until(turns_done(2)).await
    };
    let (events, _) = tokio::time::timeout(WAIT, two_turns)
        .await
        .expect("B did not get two turns within 5 s");
    let replies: Vec<&str> = events
        .iter()
        .filter_map(|(_, e)| match e {
            AgentEvent::AssistantText {
                text,
                partial: false,
            } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(replies, vec!["echo: one", "echo: two"]);

    // A's queue has been full since the fill: it is disconnected after 5 s.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let clients = b.status().await.clients;
        if clients == 1 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the stalled client was never disconnected ({clients} clients)"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    b.shutdown().await;
    stop(server).await;
    drop(a);
}

#[tokio::test]
async fn disconnected_subscriber_does_not_stall_shutdown() {
    let _home = TempHome::new();
    let server = start_fake();
    let mut a = Conn::open().await;
    a.hello().await;
    let id = a.create(None).await;
    a.subscribe(&id, 0).await;
    drop(a);

    let mut b = Conn::open().await;
    b.hello().await;
    // The dropped client leaves the registry. (That its forwarder then lets go
    // of it is checked by `forwarder_releases_the_client_when_it_disconnects`
    // in handlers.rs: this test would pass either way.)
    let deadline = tokio::time::Instant::now() + WAIT;
    while b.status().await.clients != 1 {
        assert!(tokio::time::Instant::now() < deadline, "client never left");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    b.shutdown().await;
    stop(server).await;
}

#[tokio::test]
async fn hello_advertises_turns_approvals_and_unsubscribe() {
    let _home = TempHome::new();
    let server = start();
    let mut c = Conn::open().await;
    let hello = c.hello().await;
    for name in [
        capability::TURNS,
        capability::APPROVALS,
        capability::UNSUBSCRIBE,
    ] {
        assert!(
            hello.capabilities.iter().any(|c| c == name),
            "{name} missing from {:?}",
            hello.capabilities
        );
    }
    c.shutdown().await;
    stop(server).await;
}

fn is_partial(text: &'static str) -> impl Fn(&[(u64, AgentEvent)], &[SessionState]) -> bool {
    move |events, _| {
        events.iter().any(
            |(_, e)| matches!(e, AgentEvent::AssistantText { text: t, partial: true } if t == text),
        )
    }
}

/// A `session.close` that waits for a slow backend must not hold up the
/// connection's other requests.
#[tokio::test]
async fn a_slow_close_does_not_block_the_connection() {
    let _home = TempHome::new();
    let server = start_fake();
    let mut c = Conn::open().await;
    c.hello().await;
    // After `stubborn`, the fake takes 2 s to obey `Shutdown`.
    let stubborn = c.create(Some("stubborn")).await;
    c.subscribe(&stubborn, 0).await;
    c.collect_until(turn_done).await;
    let slow = c.create(Some("slow")).await;
    c.subscribe(&slow, 0).await;
    c.collect_until(is_partial("slow")).await;

    // Checked by order, not by time, so a slow machine cannot fail it: the
    // close cannot be answered before the backend exits, `STUBBORN_DELAY`
    // after the close asks it to.
    let asked = tokio::time::Instant::now();
    let close = c
        .start(method::SESSION_CLOSE, json!({"session_id": stubborn}))
        .await;
    let status = tokio::time::timeout(WAIT, c.status())
        .await
        .expect("no answer to server.status");
    assert!(
        !c.responses.contains_key(&close),
        "server.status waited for session.close"
    );
    assert_eq!(status.sessions, 2);
    let _: Empty = ok(c
        .request(method::SESSION_INTERRUPT, json!({"session_id": slow}))
        .await);
    let (events, _) = c
        .collect_until(|events, _| {
            events
                .iter()
                .any(|(_, e)| matches!(e, AgentEvent::TurnCompleted { .. }))
        })
        .await;
    assert!(
        matches!(
            events.last(),
            Some((_, AgentEvent::TurnCompleted { is_error: true, .. }))
        ),
        "the interrupt was not delivered: {events:?}"
    );

    let _: Empty = ok(c.response(close).await);
    assert!(
        asked.elapsed() >= STUBBORN_DELAY,
        "session.close answered before the backend could have exited"
    );
    c.shutdown().await;
    stop(server).await;
}

/// A `session.close` whose client disconnects before the answer still closes
/// the session.
#[tokio::test]
async fn a_close_completes_after_its_client_leaves() {
    let _home = TempHome::new();
    let server = start_fake();
    let mut c = Conn::open().await;
    c.hello().await;
    let id = c.create(Some("stubborn")).await;
    c.subscribe(&id, 0).await;
    c.collect_until(turn_done).await;
    c.start(method::SESSION_CLOSE, json!({"session_id": id}))
        .await;
    // Long enough for the server to read the request before the hang-up.
    tokio::time::sleep(Duration::from_millis(200)).await;
    drop(c);

    let mut d = Conn::open().await;
    d.hello().await;
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let list: SessionListResult = ok(d.request(method::SESSION_LIST, json!({})).await);
        if list.sessions[0].state == SessionState::Exited {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the session was never closed"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    d.shutdown().await;
    stop(server).await;
}

#[tokio::test]
async fn create_during_shutdown_is_refused() {
    let _home = TempHome::new();
    let server = start_fake();
    let mut c = Conn::open().await;
    c.hello().await;
    // Closing it takes 2 s: the shutdown stays in progress that long.
    let id = c.create(Some("stubborn")).await;
    c.subscribe(&id, 0).await;
    c.collect_until(turn_done).await;
    let shutdown = c.start(method::SERVER_SHUTDOWN, json!({})).await;
    tokio::time::sleep(Duration::from_millis(200)).await;

    let resp = c
        .request(
            method::SESSION_CREATE,
            json!({"backend": "fake", "cwd": std::env::temp_dir(), "prompt": "hi"}),
        )
        .await;
    assert_eq!(err_code(resp), code::SHUTTING_DOWN);
    let list: SessionListResult = ok(c.request(method::SESSION_LIST, json!({})).await);
    let ids: Vec<&str> = list.sessions.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, vec![id.as_str()]);

    let _: Empty = ok(c.response(shutdown).await);
    stop(server).await;
}

/// The seqs of the `session.event` notifications in `notifications`.
fn event_seqs<'a>(notifications: impl IntoIterator<Item = &'a Notification>) -> Vec<u64> {
    notifications
        .into_iter()
        .filter(|n| n.method == method::SESSION_EVENT)
        .map(|n| {
            serde_json::from_value::<SessionEventParams>(n.params.clone())
                .unwrap()
                .seq
        })
        .collect()
}

/// Lets anything still in flight arrive, then flushes it into the inbox
/// with a round trip.
async fn settle(c: &mut Conn) {
    tokio::time::sleep(Duration::from_millis(300)).await;
    c.status().await;
}

#[tokio::test]
async fn subscribing_twice_delivers_each_event_once() {
    let _home = TempHome::new();
    let server = start_fake();
    let mut c = Conn::open().await;
    c.hello().await;
    let id = c.create(None).await;
    // `SessionStarted` (seq 1) is recorded at creation, so neither
    // subscription replays anything: every event after it is live.
    c.subscribe(&id, 1).await;
    c.subscribe(&id, 1).await;
    c.send_text(&id, "hi").await;
    let (events, _) = c.collect_until(turn_done).await;
    settle(&mut c).await;

    let mut seqs: Vec<u64> = events.iter().map(|(s, _)| *s).collect();
    seqs.extend(event_seqs(&c.inbox));
    assert_eq!(seqs, (2..=7).collect::<Vec<_>>());

    // A later subscription from further back replaces the first one: it
    // replays from its own point, once, and nothing else arrives.
    c.inbox.clear();
    c.subscribe(&id, 0).await;
    settle(&mut c).await;
    assert_eq!(event_seqs(&c.inbox), (1..=7).collect::<Vec<_>>());
    c.shutdown().await;
    stop(server).await;
}

#[tokio::test]
async fn unsubscribe_stops_only_that_clients_stream() {
    let _home = TempHome::new();
    let server = start_fake();
    let mut a = Conn::open().await;
    a.hello().await;
    let mut b = Conn::open().await;
    b.hello().await;
    let id = a.create(None).await;
    a.subscribe(&id, 0).await;
    b.subscribe(&id, 0).await;

    let _: Empty = ok(a
        .request(method::SESSION_UNSUBSCRIBE, json!({"session_id": id}))
        .await);
    // Whatever arrived before the response is not the test's concern.
    a.inbox.clear();
    b.send_text(&id, "hi").await;
    let (events, _) = b.collect_until(turn_done).await;
    assert!(
        events
            .iter()
            .any(|(_, e)| matches!(e, AgentEvent::TurnCompleted { .. })),
        "{events:?}"
    );
    settle(&mut a).await;
    assert!(
        a.inbox.iter().all(|n| n.method != method::SESSION_EVENT),
        "events after unsubscribe: {:?}",
        a.inbox
    );

    // Unsubscribing again, or from a session never subscribed to, succeeds.
    let _: Empty = ok(a
        .request(method::SESSION_UNSUBSCRIBE, json!({"session_id": id}))
        .await);
    let _: Empty = ok(a
        .request(method::SESSION_UNSUBSCRIBE, json!({"session_id": "nope"}))
        .await);
    a.shutdown().await;
    stop(server).await;
}

/// Over a real connection: the prompt's turn comes back from `session.create`,
/// a send during a slow turn is queued and answered in its own turn, and the
/// session list shows the queue and the model.
#[tokio::test]
async fn sends_are_queued_and_answered_in_turn() {
    let _home = TempHome::new();
    let server = start_fake();
    let mut c = Conn::open().await;
    c.hello().await;
    let params = json!({"backend": "fake", "cwd": std::env::temp_dir(), "prompt": "slow"});
    let created: SessionCreateResult = ok(c.request(method::SESSION_CREATE, params).await);
    assert_eq!(created.turn, Some(1));
    let id = created.session_id;
    let none: SessionCreateResult = ok(c
        .request(
            method::SESSION_CREATE,
            json!({"backend": "fake", "cwd": std::env::temp_dir()}),
        )
        .await);
    assert_eq!(none.turn, None);

    assert_eq!(c.send_text(&id, "hi").await, 2);
    let list: SessionListResult = ok(c.request(method::SESSION_LIST, json!({})).await);
    let info = &list.sessions[0];
    assert_eq!(info.state, SessionState::Running);
    assert_eq!(info.queued, 1);
    assert_eq!(info.model.as_deref(), Some("fake-1"));

    c.subscribe(&id, 0).await;
    let (events, _) = c.collect_until(turns_done(2)).await;
    let ends: Vec<_> = events
        .iter()
        .filter_map(|(_, e)| match e {
            AgentEvent::TurnCompleted { result, turn, .. } => Some((turn.unwrap(), result.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        ends,
        vec![
            (1, Some("echo: slow".to_string())),
            (2, Some("echo: hi".to_string()))
        ]
    );
    let list: SessionListResult = ok(c.request(method::SESSION_LIST, json!({})).await);
    assert_eq!(list.sessions[0].queued, 0);
    c.shutdown().await;
    stop(server).await;
}

fn approval_requested() -> AgentEvent {
    AgentEvent::ApprovalRequested {
        id: "a1".into(),
        tool: "shell".into(),
        kind: ToolKind::Shell,
        input: json!({"command": "echo hi"}),
    }
}

fn approve_params(id: &str, approved: bool) -> Value {
    json!({"session_id": id, "approval_id": "a1", "approved": approved})
}

/// Both subscribers see the request; B's answer wins; both see one
/// resolution, then the turn's text; A's late answer is refused.
#[tokio::test]
async fn the_first_answer_to_an_approval_wins() {
    let _home = TempHome::new();
    let server = start_fake();
    let mut a = Conn::open().await;
    a.hello().await;
    let mut b = Conn::open().await;
    b.hello().await;
    let id = a.create(None).await;
    a.subscribe(&id, 0).await;
    b.subscribe(&id, 0).await;
    a.send_text(&id, "approve").await;

    let asked = |events: &[(u64, AgentEvent)], _: &[SessionState]| {
        events.iter().any(|(_, e)| *e == approval_requested())
    };
    let (a_asked, _) = a.collect_until(asked).await;
    let (b_asked, _) = b.collect_until(asked).await;
    assert_eq!(a_asked, b_asked);
    let list: SessionListResult = ok(a.request(method::SESSION_LIST, json!({})).await);
    assert_eq!(list.sessions[0].pending_approvals, 1);

    let _: Empty = ok(b
        .request(method::SESSION_APPROVE, approve_params(&id, true))
        .await);
    let late = a
        .request(method::SESSION_APPROVE, approve_params(&id, false))
        .await;
    assert_eq!(err_code(late), code::APPROVAL_NOT_PENDING);

    let (a_rest, _) = a.collect_until(turns_done(1)).await;
    let (b_rest, _) = b.collect_until(turns_done(1)).await;
    assert_eq!(a_rest, b_rest);
    let rest: Vec<AgentEvent> = a_rest.into_iter().map(|(_, e)| e).collect();
    assert_eq!(
        rest,
        vec![
            AgentEvent::ApprovalResolved {
                id: "a1".into(),
                approved: true,
            },
            AgentEvent::AssistantText {
                text: "approved".into(),
                partial: false,
            },
            AgentEvent::TurnCompleted {
                is_error: false,
                result: Some("approved".into()),
                turn: Some(1),
            },
        ]
    );
    let list: SessionListResult = ok(a.request(method::SESSION_LIST, json!({})).await);
    assert_eq!(list.sessions[0].pending_approvals, 0);

    let unknown = a
        .request(
            method::SESSION_APPROVE,
            json!({"session_id": "nope", "approval_id": "a1", "approved": true}),
        )
        .await;
    assert_eq!(err_code(unknown), code::SESSION_NOT_FOUND);
    a.shutdown().await;
    stop(server).await;
}

/// SplitMix64 with a fixed seed: a stress test must do the same thing on
/// every run.
struct Rng(u64);

impl Rng {
    fn below(&mut self, bound: u64) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        (z ^ (z >> 31)) % bound
    }
}

/// Panics unless `seqs` is exactly 1, 2, ..., `last`.
fn assert_every_seq_once(seqs: &[u64], last: u64, who: &str) {
    let wrong = seqs
        .iter()
        .zip(1u64..)
        .find(|(seq, expected)| *seq != expected);
    if let Some((seq, expected)) = wrong {
        panic!("{who}: seq {seq} where {expected} belongs");
    }
    assert_eq!(seqs.len() as u64, last, "{who}: wrong number of events");
}

/// Eight clients subscribe at scattered points of the first half of one long
/// turn, which then waits for an approval until all of them are subscribed.
/// Whatever part of the turn each finds already recorded and whatever part it
/// sees live, it ends with every event exactly once and in order. The turn
/// cannot end before the last one subscribed, so none can miss the middle.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn subscribers_attaching_mid_turn_see_every_event_once_in_order() {
    const SUBSCRIBERS: u64 = 8;
    const TEXTS: u64 = 2000;
    const LIMIT: Duration = Duration::from_secs(20);

    let _home = TempHome::new();
    let server = start_fake();
    // Follows the turn from its start and lets each subscriber go when the
    // turn has reached that subscriber's point.
    let mut pilot = Conn::open().await;
    pilot.hello().await;
    let id = pilot.create(None).await;
    pilot.subscribe(&id, 0).await;

    let mut rng = Rng(0x00c0_ffee);
    // The turn holds after this many texts.
    let half = TEXTS / 2;
    let slot = half / SUBSCRIBERS;
    let (subscribed_tx, mut subscribed_rx) = tokio::sync::mpsc::unbounded_channel::<()>();
    let mut waiting = Vec::new();
    let mut subscribers = Vec::new();
    for index in 0..SUBSCRIBERS {
        // One point in each eighth of the first half of the turn.
        let attach_at = index * slot + 1 + rng.below(slot);
        let (go, gone) = tokio::sync::oneshot::channel::<()>();
        // Connected before the turn: its point is when it subscribes.
        let mut conn = Conn::open().await;
        conn.hello().await;
        let id = id.clone();
        let subscribed_tx = subscribed_tx.clone();
        subscribers.push(tokio::spawn(async move {
            gone.await.unwrap();
            let subscribed = conn.subscribe(&id, 0).await;
            subscribed_tx.send(()).unwrap();
            let (events, _) = conn.collect_until(turns_done(1)).await;
            let seqs: Vec<u64> = events.iter().map(|(seq, _)| *seq).collect();
            (subscribed.last_seq, seqs)
        }));
        waiting.push((attach_at, Some(go)));
    }
    drop(subscribed_tx);

    pilot.send_text(&id, &format!("hold {TEXTS}")).await;
    let mut seen = Vec::new();
    let following = async {
        let mut held = false;
        loop {
            let n = pilot.notification().await;
            if n.method != method::SESSION_EVENT {
                continue;
            }
            let p: SessionEventParams = serde_json::from_value(n.params).unwrap();
            seen.push(p.seq);
            let at_the_hold = matches!(p.event, AgentEvent::ApprovalRequested { .. });
            for (attach_at, go) in &mut waiting {
                if (p.seq >= *attach_at || at_the_hold)
                    && let Some(go) = go.take()
                {
                    go.send(()).unwrap();
                }
            }
            if at_the_hold && !held {
                held = true;
                // Nobody can have seen the end of the turn: it is waiting.
                for _ in 0..SUBSCRIBERS {
                    subscribed_rx.recv().await.expect("a subscriber is gone");
                }
                let _: Empty = ok(pilot
                    .request(method::SESSION_APPROVE, approve_params(&id, true))
                    .await);
            }
            if matches!(p.event, AgentEvent::TurnCompleted { .. }) {
                break;
            }
        }
    };
    tokio::time::timeout(LIMIT, following)
        .await
        .expect("the turn did not end in time");
    let last = *seen.last().unwrap();
    assert!(last >= TEXTS, "{last}");
    assert_every_seq_once(&seen, last, "the subscriber from the start");

    let mut attached = Vec::new();
    for subscriber in subscribers {
        let (found, seqs) = tokio::time::timeout(LIMIT, subscriber)
            .await
            .expect("a subscriber did not finish in time")
            .unwrap();
        assert_every_seq_once(
            &seqs,
            last,
            &format!("the subscriber that found {found} events"),
        );
        attached.push(found);
    }
    // What the test is about: every one of them subscribed mid-turn, and
    // some of them with part of the turn already behind them.
    assert!(
        attached.iter().all(|found| *found < last),
        "somebody subscribed after the turn: they found {attached:?} of {last} events"
    );
    assert!(
        attached.iter().any(|found| *found > 2),
        "nobody found part of the turn recorded: {attached:?}"
    );

    pilot.shutdown().await;
    stop(server).await;
}

/// The client decides what is a command; the server never reinterprets text.
#[tokio::test]
async fn text_starting_with_a_slash_reaches_the_backend_verbatim() {
    let _home = TempHome::new();
    let server = start_fake();
    let mut c = Conn::open().await;
    c.hello().await;
    let id = c.create(None).await;
    c.subscribe(&id, 0).await;
    for text in ["/usr/bin is missing", "//notes", "/model"] {
        c.send_text(&id, text).await;
    }
    let (events, _) = c.collect_until(turns_done(3)).await;
    let ends: Vec<_> = events
        .iter()
        .filter_map(|(_, e)| match e {
            AgentEvent::TurnCompleted { result, .. } => result.clone(),
            _ => None,
        })
        .collect();
    assert_eq!(
        ends,
        ["echo: /usr/bin is missing", "echo: //notes", "echo: /model"]
    );
    c.shutdown().await;
    stop(server).await;
}

#[tokio::test]
async fn builtin_commands_work_without_plugins() {
    let _home = TempHome::new();
    let server = start_fake();
    let mut c = Conn::open().await;
    let hello = c.hello().await;
    for name in ["commands", "completion"] {
        assert!(hello.capabilities.iter().any(|c| c == name), "{name}");
    }
    for name in ["plugins", "plugin_approvals", "config"] {
        assert!(!hello.capabilities.iter().any(|c| c == name), "{name}");
    }
    let id = c.create(None).await;

    let list: h7_protocol::plugin::CommandListResult =
        ok(c.request(method::COMMAND_LIST, json!({})).await);
    let names: Vec<_> = list
        .commands
        .iter()
        .map(|c| (c.name.as_str(), c.plugin.as_str()))
        .collect();
    assert_eq!(
        names,
        [("model", "h7"), ("permissions", "h7"), ("retry", "h7")]
    );
    assert!(list.keys.is_empty());

    let run = |name: &str, args: &str| json!({"session_id": id, "name": name, "args": args});
    let _: Empty = ok(c.request(method::COMMAND_RUN, run("model", "fake-2")).await);
    let sessions: SessionListResult = ok(c.request(method::SESSION_LIST, json!({})).await);
    assert_eq!(sessions.sessions[0].model.as_deref(), Some("fake-2"));

    let done: h7_protocol::plugin::CommandCompleteResult = ok(c
        .request(method::COMMAND_COMPLETE, run("permissions", "p"))
        .await);
    assert_eq!(done.candidates, ["plan"]);

    let resp = c.request(method::COMMAND_RUN, run("nope", "")).await;
    let Outcome::Err(e) = resp.outcome else {
        panic!("expected an error")
    };
    assert_eq!(e.code, code::UNKNOWN_COMMAND);
    assert_eq!(e.message, "unknown command: /nope");
    let resp = c.request(method::COMMAND_RUN, run("model", "x y")).await;
    let Outcome::Err(e) = resp.outcome else {
        panic!("expected an error")
    };
    assert_eq!(e.code, code::INVALID_PARAMS);
    assert_eq!(e.message, "usage: /model [model] (unexpected: y)");
    c.shutdown().await;
    stop(server).await;
}

#[tokio::test]
async fn m10_methods_are_unknown_until_their_modules_answer() {
    let _home = TempHome::new();
    let server = start();
    let mut c = Conn::open().await;
    let hello = c.hello().await;
    for name in [
        capability::INPUT_HOOKS,
        capability::PLUGIN_LOGS,
        capability::PLUGIN_DEV,
    ] {
        assert!(!hello.capabilities.iter().any(|c| c == name), "{name}");
    }
    for name in [
        method::MENTION_COMPLETE,
        method::PLUGIN_LOGS,
        method::PLUGIN_DEV,
    ] {
        let resp = c.request(name, json!({})).await;
        assert_eq!(err_code(resp), code::METHOD_NOT_FOUND, "{name}");
    }

    let _: Empty = ok(c.request(method::SERVER_SHUTDOWN, json!({})).await);
    stop(server).await;
}

/// A scripted turn that leaves tool call `t1` open with live output.
const OPEN_TOOL: &str = r#"script [{"type":"tool_call","id":"t1","name":"Bash","kind":"shell","input":{}},{"type":"tool_progress","id":"t1","chunk":"hi\n","stream":"stdout"}]"#;

#[tokio::test]
async fn live_events_reach_only_clients_that_ask_for_them() {
    let _home = TempHome::new();
    let server = start_fake();
    let mut live = Conn::open().await;
    let hello: HelloResult = ok(live
        .hello_caps(PROTOCOL_VERSION, vec![capability::LIVE_EVENTS.into()])
        .await);
    assert!(
        hello
            .capabilities
            .iter()
            .any(|c| c == capability::LIVE_EVENTS)
    );
    let mut plain = Conn::open().await;
    plain.hello().await;
    let id = live.create(None).await;
    live.subscribe(&id, 0).await;
    plain.subscribe(&id, 0).await;
    live.send_text(&id, OPEN_TOOL).await;
    // The plain client's stream has no `session.live` (collect_until refuses unknown ones).
    plain.collect_until(turn_done).await;
    let mut got = None;
    while got.is_none() {
        let n = live.notification().await;
        if n.method == method::SESSION_LIVE {
            let p: SessionLiveParams = serde_json::from_value(n.params).unwrap();
            assert_eq!(p.session_id, id);
            got = Some(p.event);
        }
    }
    let progress = AgentEvent::ToolProgress {
        id: "t1".into(),
        chunk: "hi\n".into(),
        stream: OutputStream::Stdout,
        elapsed_ms: None,
    };
    assert_eq!(got, Some(progress.clone()));
    // A late subscriber gets the open call's tail, if it knows live events.
    let mut late = Conn::open().await;
    let _: HelloResult = ok(late
        .hello_caps(PROTOCOL_VERSION, vec![capability::LIVE_EVENTS.into()])
        .await);
    assert_eq!(late.subscribe(&id, 0).await.live, [progress]);
    let mut old = Conn::open().await;
    old.hello().await;
    assert!(old.subscribe(&id, 0).await.live.is_empty());
    live.shutdown().await;
    stop(server).await;
}

/// A window speaks as the user over `tunnel.*`, and hears every movement
/// through `tunnel.activity`.
#[tokio::test]
async fn a_window_sends_reads_and_sets_policy_over_the_tunnel_methods() {
    let _home = TempHome::new();
    let server = start_fake();
    let mut c = Conn::open().await;
    let params = HelloParams {
        protocol_version: PROTOCOL_VERSION,
        client: ClientInfo {
            name: "test".into(),
            version: "0".into(),
            kind: ClientKind::Other,
            pid: std::process::id(),
            cwd: std::env::current_dir().unwrap(),
        },
        capabilities: vec![capability::TUNNEL.into()],
    };
    let hello: HelloResult = ok(c
        .request(method::HELLO, serde_json::to_value(params).unwrap())
        .await);
    assert!(hello.capabilities.iter().any(|c| c == capability::TUNNEL));
    let id = c.create(None).await;

    let sent: TunnelSendResult = ok(c
        .request(
            method::TUNNEL_SEND,
            json!({"to": id, "body": "ping", "subject": "hi"}),
        )
        .await);
    assert_eq!(sent.via, Via::Turn);
    let activity = c.notification().await;
    assert_eq!(activity.method, method::TUNNEL_ACTIVITY);
    let activity: TunnelActivity = serde_json::from_value(activity.params).unwrap();
    assert_eq!(
        (activity.id.as_str(), activity.from.as_str()),
        (sent.id.as_str(), "user")
    );

    let recent: TunnelRecentResult = ok(c.request(method::TUNNEL_RECENT, json!({})).await);
    let mine = recent
        .messages
        .iter()
        .find(|m| m.envelope.id == sent.id)
        .expect("the message is in tunnel.recent");
    assert_eq!(
        (mine.envelope.hop, mine.envelope.body.as_str()),
        (0, "ping")
    );
    let thread: TunnelThreadResult = ok(c
        .request(
            method::TUNNEL_THREAD,
            json!({"correlation": sent.correlation}),
        )
        .await);
    assert!(thread.messages.iter().any(|e| e.id == sent.id));

    let note: TunnelSendResult = ok(c
        .request(
            method::TUNNEL_SEND,
            json!({"to": id, "body": "for later", "deliver": "inbox"}),
        )
        .await);
    assert_eq!(note.via, Via::Inbox);
    let inbox: TunnelInboxResult = ok(c
        .request(
            method::TUNNEL_INBOX,
            json!({"address": format!("session:{id}"), "mark_read": false}),
        )
        .await);
    assert_eq!(inbox.messages.len(), 1);
    assert_eq!(inbox.messages[0].envelope.body, "for later");
    assert!(!inbox.messages[0].read);

    let policy: TunnelPolicyResult = ok(c
        .request(method::TUNNEL_POLICY, json!({"session_id": id}))
        .await);
    assert_eq!(policy.accept, AcceptPolicy::Open);
    let policy: TunnelPolicyResult = ok(c
        .request(
            method::TUNNEL_POLICY,
            json!({"session_id": id, "accept": "closed"}),
        )
        .await);
    assert_eq!(policy.accept, AcceptPolicy::Closed);
    let refused = c
        .request(method::TUNNEL_SEND, json!({"to": id, "body": "again"}))
        .await;
    assert_eq!(err_code(refused), code::TUNNEL_REFUSED);
    let missing = c
        .request(method::TUNNEL_SEND, json!({"to": "nope", "body": "x"}))
        .await;
    assert_eq!(err_code(missing), code::SESSION_NOT_FOUND);
    let bad = c
        .request(
            method::TUNNEL_SEND,
            json!({"to": id, "body": "x", "deliver": "fax"}),
        )
        .await;
    assert_eq!(err_code(bad), code::INVALID_PARAMS);
    c.shutdown().await;
    stop(server).await;
}
