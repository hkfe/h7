//! An approval too large to send whole: its input is cut for the card,
//! it can be allowed (Claude gets the whole input) or denied, not edited.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::time::Duration;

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

// The CLI asks about an input other than the call's (Codex revises a
// patch when it asks), too large to send whole: the logged call takes the
// whole input, cut as any call is, so a window that attaches later sees
// what was asked, not the first draft.
#[tokio::test]
async fn a_window_that_attaches_later_sees_the_call_as_a_cut_ask_asked_it() {
    let server = Server::start();
    let dir = server.folder("cut", "approval_allow.jsonl");
    asking_to_write(&dir, &format!("asked{}", "w".repeat(9 * 1024 * 1024)));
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
    let approval = client.events_until("approval_needed").await.last().unwrap()["event"].clone();
    assert_eq!(approval["cut"], true);
    client
        .request(json!({"type":"session.approve","session_id":id,
                        "request_id":approval["request_id"],"decision":"allow"}))
        .await
        .unwrap();
    client.events_until("turn_ended").await;

    let mut later = server.client().await;
    let reply = later
        .request(json!({"type":"session.open","session_id":id,"cwd":""}))
        .await
        .unwrap();
    let call = (reply["transcript"].as_array().unwrap().iter())
        .find(|e| e["kind"] == "tool_call")
        .unwrap();
    let content = call["input"]["content"].as_str().unwrap();
    assert!(
        content.starts_with("asked") && content.ends_with("more bytes cut]"),
        "{}",
        &content[..content.len().min(40)]
    );
}

// The CLI asks again with the same id, now with an input small enough to
// send whole: it can be edited like any other.
#[tokio::test]
async fn a_cut_approval_asked_again_uncut_can_be_edited() {
    let server = Server::start();
    let dir = server.folder("cut", "approval_allow.jsonl");
    asking_to_write(&dir, &"w".repeat(9 * 1024 * 1024));
    // The request again, right after it: its id, a small input.
    let script = fs::read_to_string(dir.join("fake-claude.jsonl")).unwrap();
    let lines: Vec<String> = (script.lines())
        .flat_map(|line| {
            let mut value: Value = serde_json::from_str(line).unwrap();
            if value["type"] != "control_request" {
                return vec![line.to_string()];
            }
            let first = value.to_string();
            value["request"]["input"]["content"] = json!("hi");
            vec![first, value.to_string()]
        })
        .collect();
    fs::write(dir.join("fake-claude.jsonl"), lines.join("\n")).unwrap();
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
    // The cut one first; a client that falls behind may be sent only the
    // one that replaced it.
    let mut approval =
        client.events_until("approval_needed").await.last().unwrap()["event"].clone();
    if approval["cut"] == true {
        approval = client.events_until("approval_needed").await.last().unwrap()["event"].clone();
    }
    assert_eq!(approval["cut"], Value::Null, "{approval}");

    let mut input = approval["input"].clone();
    input["content"] = json!("edited");
    client
        .request(json!({"type":"session.approve","session_id":id,
                        "request_id":approval["request_id"],"decision":"allow",
                        "input":input}))
        .await
        .unwrap();
    let answer = answered(&dir).await;
    assert_eq!(answer["updatedInput"]["content"], "edited", "{answer}");
}

/// The question fixture, its first question `question`.
fn asking(dir: &std::path::Path, question: &str) {
    let script = fs::read_to_string(dir.join("fake-claude.jsonl")).unwrap();
    let lines: Vec<String> = script
        .lines()
        .map(|line| {
            let mut value: Value = serde_json::from_str(line).unwrap();
            if value["type"] == "control_request" {
                value["request"]["input"]["questions"][0]["question"] = json!(question);
            }
            value.to_string()
        })
        .collect();
    fs::write(dir.join("fake-claude.jsonl"), lines.join("\n")).unwrap();
}

/// What H7 answered Claude, once it has.
async fn answered(dir: &std::path::Path) -> Value {
    for _ in 0..500 {
        let log = fs::read_to_string(dir.join("fake-claude.log")).unwrap_or_default();
        let answer = (log.lines())
            .filter(|l| l.starts_with('{'))
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .find(|l| l["type"] == "control_response");
        if let Some(answer) = answer {
            return answer["response"]["response"].clone();
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("no answer");
}

// T4a-8: a question cut to fit was answered under its cut text, a question
// Claude never asked.
#[tokio::test]
async fn a_cut_question_is_answered_under_the_question_claude_asked() {
    let server = Server::start();
    let dir = server.folder("cut", "ask_user_question.jsonl");
    let question = format!("{}?", "why ".repeat(2 * 1024 * 1024));
    asking(&dir, &question);
    let mut client = server.client().await;
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    client
        .request(json!({"type":"session.send","session_id":id,"text":"ask me"}))
        .await
        .unwrap();
    let events = client.events_until("question").await;
    let asked = events.last().unwrap()["event"].clone();
    assert_eq!(asked["cut"], true);
    let shown = asked["questions"][0]["question"].as_str().unwrap();
    assert!(
        shown.ends_with("more bytes cut]"),
        "{}",
        &shown[shown.len() - 40..]
    );
    client
        .request(json!({"type":"session.answer","session_id":id,
                        "request_id":asked["request_id"],
                        "answers":{shown:"A game","Which tools?":"plain JS"}}))
        .await
        .unwrap();
    let answer = answered(&dir).await;
    let answers = &answer["updatedInput"]["answers"];
    assert_eq!(
        answers[question.as_str()],
        "A game",
        "{}",
        answers.to_string().len()
    );
    assert_eq!(answers["Which tools?"], "plain JS");
    assert!(answers.get(shown).is_none());
}

// A question too large even cut is one H7 asks: skipping it tells Claude
// it could not be shown, not an answer to a question it never asked.
#[tokio::test]
async fn a_question_too_large_to_show_is_skipped_with_a_reason() {
    let server = Server::start();
    let dir = server.folder("cut", "ask_user_question.jsonl");
    // Many small strings: cutting each does not make it fit.
    let script = fs::read_to_string(dir.join("fake-claude.jsonl")).unwrap();
    let many: Vec<Value> = (0..200_000)
        .map(|i| json!({"label": format!("option {i}"), "description": "d".repeat(40)}))
        .collect();
    let lines: Vec<String> = (script.lines())
        .map(|line| {
            let mut value: Value = serde_json::from_str(line).unwrap();
            if value["type"] == "control_request" {
                value["request"]["input"]["questions"][0]["options"] = json!(many);
            }
            value.to_string()
        })
        .collect();
    fs::write(dir.join("fake-claude.jsonl"), lines.join("\n")).unwrap();
    let mut client = server.client().await;
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    client
        .request(json!({"type":"session.send","session_id":id,"text":"ask me"}))
        .await
        .unwrap();
    // The server reads and cuts a question of some 13 MB first: a debug
    // build on a Windows runner can take more than the usual 10 s.
    let events = client
        .events_until_within("question", Duration::from_secs(60))
        .await;
    let asked = events.last().unwrap()["event"].clone();
    assert_eq!(asked["cut"], true);
    let shown = asked["questions"][0]["question"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(asked["questions"].as_array().unwrap().len(), 1);
    client
        .request(json!({"type":"session.answer","session_id":id,
                        "request_id":asked["request_id"],
                        "answers":{shown:"Skip it"}}))
        .await
        .unwrap();
    let answer = answered(&dir).await;
    assert_eq!(answer["behavior"], "deny", "{answer}");
    assert!(answer["message"].as_str().unwrap().contains("too large"));
}
