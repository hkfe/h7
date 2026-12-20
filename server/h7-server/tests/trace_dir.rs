//! H7_TRACE_DIR: every tap record also goes to a file, for tests and CI.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::Server;

#[tokio::test]
async fn every_record_is_written_to_h7_trace_dir() {
    let traces = tempfile::tempdir().unwrap();
    let dir = traces.path().join("traces");
    let server = Server::start_with(&[("H7_TRACE_DIR", dir.to_str().unwrap())]);
    let mut client = server.client().await;
    client
        .request(json!({"type": "sessions.list"}))
        .await
        .unwrap();
    let file = dir.join(format!("server-{}.jsonl", server.pid()));
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        let records: Vec<Value> = text
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect();
        let asked = records
            .iter()
            .any(|r| r["kind"] == "wire_in" && r["body"]["type"] == "sessions.list");
        let answered = records
            .iter()
            .any(|r| r["kind"] == "wire_out" && r["body"]["type"] == "ok");
        let came = records
            .iter()
            .any(|r| r["kind"] == "life" && r["body"]["event"] == "hello");
        if asked && answered && came {
            // A secret never reaches the file.
            assert!(
                !text.contains(&server_key(&server)),
                "the key is in the trace"
            );
            break;
        }
        assert!(Instant::now() < deadline, "not all in the trace: {text}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn server_key(server: &Server) -> String {
    std::fs::read_to_string(server.home.join("server-key"))
        .unwrap()
        .trim()
        .to_string()
}
