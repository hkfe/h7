//! Approvals through plugin hooks, on a real server: a Luau deny reaches
//! Claude, a hook that removes the "don't ask again" offer removes it from
//! the card, and two windows answering one held request race safely.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::{Client, Server};

/// Writes plugin `name` into the home's scripts with a `/ready-<name>`
/// command, and waits until the server loaded it.
async fn plugin(server: &Server, client: &mut Client, dir: &Path, name: &str, code: &str) {
    let scripts = server.home.join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    let ready = format!("h7.command(\"ready-{name}\", \"\", function() end)\n");
    fs::write(scripts.join(format!("{name}.luau")), ready + code).unwrap();
    let begun = Instant::now();
    loop {
        let run = json!({"type":"command.run","cwd":dir,"name":format!("ready-{name}"),"args":""});
        if client.request(run).await.unwrap()["handled"] == true {
            return;
        }
        assert!(
            begun.elapsed() < Duration::from_secs(10),
            "{name} never loaded"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn open_and_send(client: &mut Client, dir: &Path) -> Value {
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    client
        .request(json!({"type":"session.send","session_id":id,"text":"create a file"}))
        .await
        .unwrap();
    id
}

/// The control responses fake-claude got.
fn responses(dir: &Path) -> Vec<Value> {
    (fs::read_to_string(dir.join("fake-claude.log"))
        .unwrap()
        .lines())
    .filter(|l| l.starts_with('{'))
    .map(|l| serde_json::from_str::<Value>(l).unwrap())
    .filter(|v| v["type"] == "control_response")
    .collect()
}

#[tokio::test]
async fn a_luau_deny_reaches_claude_and_the_user_is_told() {
    let server = Server::start();
    let dir = server.folder("chat", "approval_allow.jsonl");
    let mut client = server.client().await;
    plugin(
        &server,
        &mut client,
        &dir,
        "guard",
        r#"h7.approvals.on_request(function(req)
             return { verdict = "deny", reason = "no writes" }
           end)"#,
    )
    .await;
    open_and_send(&mut client, &dir).await;
    let events = client.events_until("turn_ended").await;
    let kinds: Vec<&str> = (events.iter())
        .filter_map(|e| e["event"]["kind"].as_str())
        .collect();
    assert!(!kinds.contains(&"approval_needed"), "{kinds:?}");
    assert!(
        (events.iter()).any(|e| e["event"]["text"]
            .as_str()
            .is_some_and(|t| t.contains("denied by guard: no writes"))),
        "{events:?}"
    );
    let answer = &responses(&dir)[0]["response"]["response"];
    assert_eq!(answer["behavior"], "deny");
    assert_eq!(answer["message"], "denied by guard: no writes");
}

#[tokio::test]
async fn a_hook_that_removes_the_offer_removes_it_from_the_card() {
    let server = Server::start();
    let dir = server.folder("chat", "approval_allow.jsonl");
    let mut client = server.client().await;
    plugin(
        &server,
        &mut client,
        &dir,
        "careful",
        r#"h7.approvals.on_request(function() return { verdict = "ask", offer = false } end)"#,
    )
    .await;
    let id = open_and_send(&mut client, &dir).await;
    let events = client.events_until("approval_needed").await;
    let approval = events.last().unwrap()["event"].clone();
    assert_eq!(approval["always"], Value::Null, "{approval}");
    // "Don't ask again" is refused; the request stays open for a plain yes.
    let refused = client
        .request(json!({"type":"session.approve","session_id":id,
                        "request_id":approval["request_id"],"decision":"always"}))
        .await;
    assert!(refused.is_err());
    client
        .request(json!({"type":"session.approve","session_id":id,
                        "request_id":approval["request_id"],"decision":"allow"}))
        .await
        .unwrap();
    client.events_until("turn_ended").await;
    assert_eq!(responses(&dir).len(), 1);
}

#[tokio::test]
async fn two_windows_answering_one_held_request_race_safely() {
    let server = Server::start();
    let dir = server.folder("chat", "approval_allow.jsonl");
    let mut a = server.client().await;
    plugin(
        &server,
        &mut a,
        &dir,
        "asker",
        r#"h7.approvals.on_request(function() return { verdict = "ask" } end)"#,
    )
    .await;
    let id = open_and_send(&mut a, &dir).await;
    let mut b = server.client().await;
    b.request(json!({"type":"session.open","session_id":id,"cwd":""}))
        .await
        .unwrap();
    let events = a.events_until("approval_needed").await;
    let request_id = events.last().unwrap()["event"]["request_id"].clone();
    let answer = json!({"type":"session.approve","session_id":id,
                        "request_id":request_id,"decision":"allow"});
    let (first, second) = tokio::join!(a.request(answer.clone()), b.request(answer));
    assert!(first.is_ok() != second.is_ok(), "{first:?} {second:?}");
    a.events_until("turn_ended").await;
    assert_eq!(responses(&dir).len(), 1);
}
