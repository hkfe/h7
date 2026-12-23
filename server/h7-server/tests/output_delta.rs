//! Tool output by capability: a client that declared `output.delta` and a
//! protocol-6 one, on the same thread, each get the tool's output, live
//! and in the transcript, numbered one after another.
//!
//! Claude's output comes as whole lines, so both get the same here; output
//! that ends mid-line (Codex, ACP) is covered in `events.rs`.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;

use serde_json::{Value, json};
use support::{Client, Server};

/// The tool fixture, its tool reporting `outputs` while it runs.
fn with_progress(dir: &std::path::Path, outputs: &[&str]) {
    let script = fs::read_to_string(dir.join("fake-claude.jsonl")).unwrap();
    let mut lines = Vec::new();
    for line in script.lines() {
        lines.push(line.to_string());
        let value: Value = serde_json::from_str(line).unwrap();
        let content = &value["message"]["content"];
        let call = (content.as_array().into_iter().flatten()).find(|c| c["type"] == "tool_use");
        if let (Some("assistant"), Some(call)) = (value["type"].as_str(), call) {
            for output in outputs {
                lines.push(
                    json!({"type":"tool_progress","tool_use_id":call["id"],"output":output})
                        .to_string(),
                );
            }
        }
    }
    fs::write(dir.join("fake-claude.jsonl"), lines.join("\n")).unwrap();
}

fn outputs(events: &[Value]) -> Vec<String> {
    (events.iter())
        .filter(|e| e["event"]["kind"] == "tool_output")
        .map(|e| e["event"]["text"].as_str().unwrap().to_owned())
        .collect()
}

/// The seqs of `events`, which go on from `after`, one after another.
fn assert_numbered(events: &[Value], after: u64) {
    let seqs: Vec<u64> = (events.iter())
        .filter(|e| e["event"]["kind"] != "session_updated")
        .map(|e| e["seq"].as_u64().unwrap())
        .collect();
    assert_eq!(seqs[0], after + 1, "{seqs:?}");
    assert!(seqs.windows(2).all(|w| w[1] == w[0] + 1), "{seqs:?}");
}

#[tokio::test]
async fn clients_with_and_without_output_delta_each_get_the_output() {
    let server = Server::start();
    let dir = server.folder("tool", "tool.jsonl");
    with_progress(&dir, &["working", "done"]);
    let mut delta = Client::connect(&server.endpoint).await;
    let hello = delta
        .hello_v7(json!({"kind":"qa","name":"h7-qa","version":"0.3.0",
                         "caps":["output.delta"],"instance":"0123456789abcdef"}))
        .await
        .unwrap();
    assert_eq!(hello["caps"], json!(["output.delta"]), "{hello}");
    let mut legacy = server.client().await;

    let opened = delta
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    let attached = legacy
        .request(json!({"type":"session.open","session_id":id,"cwd":""}))
        .await
        .unwrap();
    delta
        .request(json!({"type":"session.send","session_id":id,"text":"go"}))
        .await
        .unwrap();

    let live = delta.events_until("turn_ended").await;
    assert_eq!(outputs(&live), ["working\n", "done\n"]);
    assert_numbered(&live, opened["seq"].as_u64().unwrap());
    let old = legacy.events_until("turn_ended").await;
    assert_eq!(outputs(&old), ["working\n", "done\n"]);
    assert_numbered(&old, attached["seq"].as_u64().unwrap());

    // A protocol-6 window that attaches now gets the same in its transcript.
    let mut later = server.client().await;
    let reply = later
        .request(json!({"type":"session.open","session_id":id,"cwd":""}))
        .await
        .unwrap();
    let transcript: Vec<Value> = (reply["transcript"].as_array().unwrap().iter())
        .map(|e| json!({ "event": e }))
        .collect();
    assert_eq!(outputs(&transcript), ["working\n", "done\n"]);
}
