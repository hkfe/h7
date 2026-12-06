#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use h7_protocol::PROTOCOL_VERSION;
use h7_protocol::codec::{MessageReader, write_message};
use h7_protocol::methods::{
    ClientInfo, ClientKind, Empty, HelloParams, HelloResult, ServerStatusResult, method,
};
use h7_protocol::rpc::{Message, Outcome, Request, Response, code};
use h7_protocol::test_support::TempHome;
use h7_protocol::transport::{Stream, connect};
use h7_server::{ServerConfig, run};
use serde_json::{Value, json};
use tokio::io::{ReadHalf, WriteHalf};
use tokio::task::JoinHandle;

type ServerTask = JoinHandle<anyhow::Result<()>>;

fn start() -> ServerTask {
    tokio::spawn(run(ServerConfig {
        enable_fake_backend: false,
    }))
}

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
}

impl Conn {
    async fn open() -> Conn {
        let (r, w) = tokio::io::split(connect_retry().await);
        Conn {
            reader: MessageReader::new(r),
            writer: w,
            next_id: 1,
        }
    }

    async fn request(&mut self, method: &str, params: Value) -> Response {
        let id = self.next_id;
        self.next_id += 1;
        let msg = Message::Request(Request::new(id, method, params));
        write_message(&mut self.writer, &msg).await.unwrap();
        match self.reader.next().await.unwrap() {
            Some(Message::Response(resp)) => {
                assert_eq!(resp.id, id);
                resp
            }
            other => panic!("expected a response, got {other:?}"),
        }
    }

    async fn hello_with(&mut self, protocol_version: u32) -> Response {
        let params = HelloParams {
            protocol_version,
            client: ClientInfo {
                name: "test".into(),
                version: "0".into(),
                kind: ClientKind::Other,
                pid: std::process::id(),
                cwd: std::env::current_dir().unwrap(),
            },
            capabilities: vec![],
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
    tokio::time::timeout(Duration::from_secs(2), server)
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
    let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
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
    let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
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
    assert!(log.contains("hello"), "{log}");
}
