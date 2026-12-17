//! An approval too large to send whole: its input is cut for the card,
//! it can be allowed (Claude gets the whole input) or denied, not edited.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;

use serde_json::{Value, json};
use support::Server;

/// The approval fixture, asking to write `content`.
fn asking_to_write(dir: &std::path::Path, content: &str) {
    let script = fs::read_to_string(dir.join("fake-claude.jsonl")).unwrap();
    let lines: Vec<String> = script
        .lines()
        .map(|line| {
            let mut value: Value = serde_json::from_str(line).unwrap();
            if value["type"] == "control_request" {
                value["request"]["input"]["content"] = json!(content);
            }
            value.to_string()
        })
        .collect();
    fs::write(dir.join("fake-claude.jsonl"), lines.join("\n")).unwrap();
}

#[tokio::test]
async fn a_cut_approval_cannot_be_edited_and_allowing_sends_the_whole_input() {
    let server = Server::start();
    let dir = server.folder("cut", "approval_allow.jsonl");
    let content = "w".repeat(9 * 1024 * 1024);
    asking_to_write(&dir, &content);
    let mut client = server.client().await;
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    client
        .request(json!({"type":"session.send","session_id":id,"text":"write it"}))
        .await
        .unwrap();
    let events = client.events_until("approval_needed").await;
    let approval = events.last().unwrap()["event"].clone();
    assert_eq!(approval["cut"], true);
    let shown = approval["input"]["content"].as_str().unwrap();
    assert!(shown.ends_with("more bytes cut]"));
    assert!(shown.len() < 1024 * 1024);

    // Editing would hand Claude the cut text: refused, and it stays open.
    let error = client
        .request(json!({"type":"session.approve","session_id":id,
                        "request_id":approval["request_id"],"decision":"allow",
                        "input":approval["input"]}))
        .await
        .unwrap_err();
    assert_eq!(error["code"], "bad_request");
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("cannot be edited"),
        "{error}"
    );

    client
        .request(json!({"type":"session.approve","session_id":id,
                        "request_id":approval["request_id"],"decision":"allow"}))
        .await
        .unwrap();
    client.events_until("turn_ended").await;
    let log = fs::read_to_string(dir.join("fake-claude.log")).unwrap();
    let answer: Value = (log.lines())
        .filter(|l| l.starts_with('{'))
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .find(|l| l["type"] == "control_response")
        .unwrap();
    let sent = &answer["response"]["response"]["updatedInput"]["content"];
    assert_eq!(sent.as_str().map(str::len), Some(content.len()));
}
