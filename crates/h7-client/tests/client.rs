#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use h7_client::{Client, ClientError, ConnectOptions};
use h7_protocol::methods::{ClientKind, Empty, ServerStatusResult, method};
use h7_protocol::rpc::code;
use h7_protocol::test_support::TempHome;
use h7_server::{ServerConfig, run};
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

fn options() -> ConnectOptions {
    ConnectOptions {
        autostart: false,
        kind: ClientKind::Other,
        capabilities: vec![],
    }
}

/// Retries `connect` until the freshly spawned in-process server has bound.
async fn connect_retry() -> Client {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        match Client::connect(options()).await {
            Ok(client) => return client,
            Err(e) if tokio::time::Instant::now() >= deadline => panic!("connect failed: {e}"),
            Err(_) => tokio::time::sleep(Duration::from_millis(10)).await,
        }
    }
}

/// `future`, failing the test if it takes more than 10 s.
async fn within<F: Future>(future: F) -> F::Output {
    tokio::time::timeout(Duration::from_secs(10), future)
        .await
        .expect("timed out")
}

async fn shutdown(client: &Client, server: ServerTask) {
    let _: Empty = within(client.request(method::SERVER_SHUTDOWN, Empty {}))
        .await
        .unwrap();
    within(server).await.unwrap().unwrap();
}

#[tokio::test]
async fn request_roundtrip() {
    let _home = TempHome::new();
    let server = start();
    let client = connect_retry().await;
    assert_eq!(client.hello().client_id, 1);
    let status: ServerStatusResult = within(client.request(method::SERVER_STATUS, Empty {}))
        .await
        .unwrap();
    assert_eq!(status.pid, std::process::id());
    assert_eq!(status.clients, 1);
    shutdown(&client, server).await;
}

#[tokio::test]
async fn not_running() {
    let _home = TempHome::new();
    match within(Client::connect(options())).await {
        Err(ClientError::NotRunning) => {}
        other => panic!("expected NotRunning, got {:?}", other.map(|_| ())),
    }
}

#[tokio::test]
async fn rpc_error_is_surfaced() {
    let _home = TempHome::new();
    let server = start();
    let client = connect_retry().await;
    let err = within(client.request::<_, Empty>("nope.nope", Empty {}))
        .await
        .unwrap_err();
    match err {
        ClientError::Rpc(e) => assert_eq!(e.code, code::METHOD_NOT_FOUND),
        other => panic!("expected Rpc, got {other:?}"),
    }
    shutdown(&client, server).await;
}

#[tokio::test]
async fn concurrent_requests() {
    let _home = TempHome::new();
    let server = start();
    let client = std::sync::Arc::new(connect_retry().await);
    let mut tasks = tokio::task::JoinSet::new();
    for _ in 0..10 {
        let client = client.clone();
        tasks.spawn(async move {
            client
                .request::<_, ServerStatusResult>(method::SERVER_STATUS, Empty {})
                .await
        });
    }
    let mut done = 0;
    while let Some(joined) = within(tasks.join_next()).await {
        assert_eq!(joined.unwrap().unwrap().clients, 1);
        done += 1;
    }
    assert_eq!(done, 10);
    shutdown(&client, server).await;
}
