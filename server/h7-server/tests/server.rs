//! h7-server end to end: a real server on a temp home with fake-claude.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;

use serde_json::{Value, json};
use support::{Server, kinds, project_key};

async fn open_new(client: &mut support::Client, cwd: &std::path::Path) -> Value {
    client
        .request(json!({"type":"session.open","cwd":cwd}))
        .await
        .unwrap()
}

#[tokio::test]
async fn the_handshake_checks_the_protocol_and_bad_lines_get_errors() {
    let server = Server::start();
    let mut client = support::Client::connect(&server.endpoint).await;
    let early = client.request(json!({"type":"sessions.list"})).await;
    assert_eq!(early.unwrap_err()["code"], "bad_request");
    let hello = client.hello().await;
    assert_eq!(hello["protocol"], 6);
    assert!(hello["server_version"].is_string());
    // The home's first server.
    assert_eq!(hello["epoch"], 1);

    client.send_line("not json\n").await;
    let error = client.next().await.unwrap();
    assert_eq!(error["code"], "bad_request");
    assert!(error.get("id").is_none());
    let unknown = client.request(json!({"type":"nope"})).await.unwrap_err();
    assert_eq!(unknown["code"], "bad_request");
    assert!(unknown["id"].is_u64());

    let mut other = support::Client::connect(&server.endpoint).await;
    let mismatch = other
        .request(json!({"type":"hello","protocol":99,"client":"t","version":"0"}))
        .await
        .unwrap_err();
    assert_eq!(mismatch["code"], "protocol_mismatch");
    assert!(other.next().await.is_none(), "the connection is closed");

    // A window from before every thread was told to every window is told
    // to update.
    let mut old = support::Client::connect(&server.endpoint).await;
    let mismatch = old
        .request(json!({"type":"hello","protocol":3,"client":"h7-tui","version":"0"}))
        .await
        .unwrap_err();
    assert_eq!(mismatch["code"], "protocol_mismatch");
    let message = mismatch["message"].as_str().unwrap();
    assert!(message.contains("update H7"), "{message}");

    let log = fs::read_to_string(server.home.join("server.log")).unwrap();
    assert!(log.contains("listening on"));
}

#[tokio::test]
async fn a_session_streams_numbered_events_from_claude() {
    let server = Server::start();
    let dir = server.folder("chat", "resume.jsonl");
    let mut client = server.client().await;
    let opened = open_new(&mut client, &dir).await;
    let session = opened["session"].clone();
    let id = session["session_id"].as_str().unwrap().to_string();
    assert_eq!(opened["transcript"], json!([]));
    assert_eq!(session["attached_clients"], 1);
    assert_eq!(session["busy"], false);

    client
        .request(json!({"type":"session.send","session_id":id,"text":"hi"}))
        .await
        .unwrap();
    let events: Vec<Value> = (client.events_until("turn_ended").await.into_iter())
        .filter(|e| e["event"]["kind"] != "session_updated")
        .collect();
    let kinds = kinds(&events);
    assert_eq!(kinds[..2], ["user", "status"]);
    assert!(kinds.contains(&"started".to_string()));
    assert!(kinds.contains(&"text_delta".to_string()));
    assert!(kinds.contains(&"text".to_string()));
    assert_eq!(events[1]["event"]["busy"], true);
    let seqs: Vec<u64> = events.iter().map(|e| e["seq"].as_u64().unwrap()).collect();
    assert_eq!(seqs, (1..=seqs.len() as u64).collect::<Vec<_>>());
    assert!(events.iter().all(|e| e["session_id"] == json!(id)));

    let after = client.events_until("status").await;
    assert_eq!(after[0]["event"]["busy"], false);

    // A client that attaches now gets the transcript without the deltas.
    let mut late = server.client().await;
    let attached = late
        .request(json!({"type":"session.open","session_id":id,"cwd":""}))
        .await
        .unwrap();
    let transcript: Vec<Value> = attached["transcript"].as_array().unwrap().clone();
    let transcript_kinds: Vec<&str> = transcript
        .iter()
        .map(|e| e["kind"].as_str().unwrap())
        .collect();
    assert_eq!(transcript_kinds[0], "user");
    assert!(transcript_kinds.contains(&"text"));
    assert!(!transcript_kinds.contains(&"text_delta"));
    assert!(attached["session"]["chat_id"].is_string());
    assert_eq!(attached["session"]["attached_clients"], 2);
}

#[tokio::test]
async fn initialize_precedes_the_user_message_and_approvals_still_work() {
    let server = Server::start();
    let dir = server.folder("chat", "approval_allow.jsonl");
    let mut client = server.client().await;
    let id = open_new(&mut client, &dir).await["session"]["session_id"].clone();
    client
        .request(json!({"type":"session.send","session_id":id,"text":"write it"}))
        .await
        .unwrap();
    let events = client.events_until("approval_needed").await;
    let approval = &events.last().unwrap()["event"];
    assert_eq!(approval["tool"], "Write");
    client
        .request(json!({"type":"session.approve","session_id":id,
                        "request_id":approval["request_id"],"decision":"allow"}))
        .await
        .unwrap();
    let rest = client.events_until("turn_ended").await;
    assert!(kinds(&rest).contains(&"tool_result".to_string()));
    assert_ne!(rest.last().unwrap()["event"]["is_error"], true);

    let server_log = fs::read_to_string(server.home.join("server.log")).unwrap();
    assert!(
        server_log.contains("claude initialize: success"),
        "{server_log}"
    );
    let log = fs::read_to_string(dir.join("fake-claude.log")).unwrap();
    // Skip argv and stop before any later writes from autotitle.
    let lines: Vec<Value> = log
        .lines()
        .skip(1)
        .take(3)
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines[0]["type"], "control_request");
    assert!(!lines[0]["request_id"].as_str().unwrap().is_empty());
    assert_eq!(
        lines[0]["request"],
        json!({"subtype":"initialize","hooks":null})
    );
    assert_eq!(lines[1]["type"], "user");
    assert_eq!(
        lines[2],
        json!({"type":"control_response","response":{
            "subtype":"success","request_id":approval["request_id"],
            "response":{"behavior":"allow","updatedInput":approval["input"]}
        }})
    );
}

// Item 5: `session.send` passes images on to the CLI as content blocks,
// and says clearly why one cannot go.
#[tokio::test]
async fn images_go_to_claude_as_content_blocks_within_limits() {
    let server = Server::start();
    let dir = server.folder("chat", "text.jsonl");
    let mut client = server.client().await;
    let id = open_new(&mut client, &dir).await["session"]["session_id"].clone();
    let send = |attachments: Value| {
        json!({"type":"session.send","session_id":id,"text":"what is in [Image #1]?",
               "attachments":attachments})
    };
    let image = |media_type: &str, data: String| json!({"kind":"image","media_type":media_type,"data":data});

    // The API's 5 MiB limit is on the base64, so a 4.3 MB image is too big.
    let too_big = "A".repeat(6_000_000);
    let error = client
        .request(send(json!([image("image/png", too_big)])))
        .await
        .unwrap_err();
    assert_eq!(error["code"], "bad_request");
    assert_eq!(
        error["message"],
        "image #1 is 4.3 MB: images can be at most 3.75 MB"
    );
    let error = client
        .request(send(json!([
            image("image/png", "iVBORw0K".into()),
            image("image/bmp", "Qk0=".into())
        ])))
        .await
        .unwrap_err();
    assert_eq!(
        error["message"],
        "image #2 is image/bmp: send PNG, JPEG, GIF or WebP"
    );
    let error = client
        .request(send(json!([image("image/png", "not base64!".into())])))
        .await
        .unwrap_err();
    assert_eq!(error["message"], "image #1 is not base64");
    // More than two `=` of padding is not base64 either.
    for data in ["====", "A===", "AAAAA==="] {
        let error = client
            .request(send(json!([image("image/png", data.into())])))
            .await
            .unwrap_err();
        assert_eq!(error["message"], "image #1 is not base64", "{data}");
    }
    let eleven: Vec<Value> = (0..11)
        .map(|_| image("image/png", "iVBORw0K".into()))
        .collect();
    let error = client.request(send(json!(eleven))).await.unwrap_err();
    assert_eq!(error["message"], "11 images: a message takes at most 10");
    // Nothing was sent for those.
    assert!(!dir.join("fake-claude.log").exists());

    client
        .request(send(json!([image("image/png", "iVBORw0K".into())])))
        .await
        .unwrap();
    let events = client.events_until("turn_ended").await;
    let user = events
        .iter()
        .find(|e| e["event"]["kind"] == "user")
        .unwrap();
    assert_eq!(user["event"]["text"], "what is in [Image #1]?");
    let log = fs::read_to_string(dir.join("fake-claude.log")).unwrap();
    let sent: Value = (log.lines())
        .filter(|l| l.starts_with('{'))
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .find(|l| l["type"] == "user")
        .unwrap();
    assert_eq!(
        sent["message"]["content"],
        json!([
            {"type":"image","source":{"type":"base64","media_type":"image/png","data":"iVBORw0K"}},
            {"type":"text","text":"what is in [Image #1]?"}
        ])
    );
}

#[tokio::test]
async fn dont_ask_again_allows_the_same_command_for_the_rest_of_the_session() {
    let server = Server::start();
    let dir = server.folder("chat", "approval_always.jsonl");
    let mut client = server.client().await;
    let id = open_new(&mut client, &dir).await["session"]["session_id"].clone();
    client
        .request(json!({"type":"session.send","session_id":id,"text":"run the tests"}))
        .await
        .unwrap();
    let events = client.events_until("approval_needed").await;
    let approval = &events.last().unwrap()["event"];
    assert_eq!(approval["input"]["command"], "cargo test a");
    assert_eq!(approval["always"], "cargo test");
    client
        .request(json!({"type":"session.approve","session_id":id,
                        "request_id":approval["request_id"],"decision":"always"}))
        .await
        .unwrap();
    let rest = client.events_until("turn_ended").await;
    assert!(!kinds(&rest).contains(&"approval_needed".to_string()));
    assert_eq!(
        kinds(&rest)
            .iter()
            .filter(|k| k.as_str() == "tool_result")
            .count(),
        2
    );
    let log = fs::read_to_string(dir.join("fake-claude.log")).unwrap();
    assert!(log.contains("req-always-1"));
    assert_eq!(log.matches("\"behavior\":\"allow\"").count(), 2);
}

#[tokio::test]
async fn dont_ask_again_everywhere_keeps_the_rule_in_rules_json() {
    let server = Server::start();
    let dir = server.folder("chat", "approval_always.jsonl");
    let mut client = server.client().await;
    let id = open_new(&mut client, &dir).await["session"]["session_id"].clone();
    client
        .request(json!({"type":"session.send","session_id":id,"text":"run the tests"}))
        .await
        .unwrap();
    let events = client.events_until("approval_needed").await;
    let approval = &events.last().unwrap()["event"];
    assert_eq!(approval["always"], "cargo test");
    assert_eq!(
        approval["always_scopes"],
        json!(["session", "folder", "global"])
    );
    client
        .request(json!({"type":"session.approve","session_id":id,
                        "request_id":approval["request_id"],"decision":"always",
                        "scope":"global"}))
        .await
        .unwrap();
    let rest = client.events_until("turn_ended").await;
    assert!(!kinds(&rest).contains(&"approval_needed".to_string()));
    let kept: Value =
        serde_json::from_str(&fs::read_to_string(server.home.join("rules.json")).unwrap()).unwrap();
    assert_eq!(
        kept["global"],
        json!([{"command": {"tool": "Bash", "words": ["cargo", "test"]}}])
    );
}

// "Don't ask again" covered only calls asked after it: a parallel call
// its rule covers, already waiting, still needed a click.
#[tokio::test]
async fn dont_ask_again_also_allows_the_covered_calls_already_waiting() {
    let server = Server::start();
    let dir = server.folder("chat", "approval_parallel.jsonl");
    let mut client = server.client().await;
    let id = open_new(&mut client, &dir).await["session"]["session_id"].clone();
    client
        .request(json!({"type":"session.send","session_id":id,"text":"run the tests"}))
        .await
        .unwrap();
    let first = client.events_until("approval_needed").await;
    let first = first.last().unwrap()["event"].clone();
    let second = client.events_until("approval_needed").await;
    let second = second.last().unwrap()["event"].clone();
    assert_eq!(first["input"]["command"], "cargo test a");
    assert_eq!(second["input"]["command"], "cargo test b");
    client
        .request(json!({"type":"session.approve","session_id":id,
                        "request_id":first["request_id"],"decision":"always"}))
        .await
        .unwrap();
    let rest = client.events_until("turn_ended").await;
    let resolved: Vec<&Value> = (rest.iter())
        .filter(|e| e["event"]["kind"] == "approval_resolved")
        .map(|e| &e["event"]["request_id"])
        .collect();
    assert!(resolved.contains(&&second["request_id"]), "{resolved:?}");
    let log = fs::read_to_string(dir.join("fake-claude.log")).unwrap();
    assert!(log.contains("req-par-1"));
    assert_eq!(log.matches("\"behavior\":\"allow\"").count(), 2);
}

#[tokio::test]
async fn several_clients_see_one_session_and_a_detached_one_sees_no_more() {
    let server = Server::start();
    let dir = server.folder("chat", "text.jsonl");
    let mut a = server.client().await;
    let mut b = server.client().await;
    let mut c = server.client().await;
    let id = open_new(&mut a, &dir).await["session"]["session_id"].clone();
    let listed = b.request(json!({"type":"sessions.list"})).await.unwrap();
    assert_eq!(listed["sessions"][0]["session_id"], id);
    b.request(json!({"type":"session.open","session_id":id,"cwd":""}))
        .await
        .unwrap();
    c.request(json!({"type":"session.open","session_id":id,"cwd":""}))
        .await
        .unwrap();
    c.request(json!({"type":"session.detach","session_id":id}))
        .await
        .unwrap();

    a.request(json!({"type":"session.send","session_id":id,"text":"hi"}))
        .await
        .unwrap();
    // The same events, and the same records once both were attached (a
    // also heard b and c come and go).
    let since_send = |seen: Vec<Value>| -> Vec<Value> {
        let at = seen
            .iter()
            .position(|e| e["event"]["kind"] == "user")
            .unwrap();
        seen[at..].to_vec()
    };
    let seen_a = since_send(a.events_until("turn_ended").await);
    let seen_b = since_send(b.events_until("turn_ended").await);
    assert_eq!(seen_a, seen_b);

    let listed = c.request(json!({"type":"sessions.list"})).await.unwrap();
    assert_eq!(listed["sessions"][0]["attached_clients"], 2);
    assert!(c.queued().is_empty(), "a detached client gets no events");
}

#[tokio::test]
async fn a_session_keeps_running_when_its_client_goes() {
    let server = Server::start();
    let dir = server.folder("chat", "text.jsonl");
    let mut a = server.client().await;
    let id = open_new(&mut a, &dir).await["session"]["session_id"].clone();
    a.request(json!({"type":"session.send","session_id":id,"text":"hi"}))
        .await
        .unwrap();
    drop(a);

    let mut b = server.client().await;
    let attached = b
        .request(json!({"type":"session.open","session_id":id,"cwd":""}))
        .await
        .unwrap();
    let mut seen: Vec<String> = attached["transcript"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["kind"].as_str().unwrap().to_string())
        .collect();
    if !seen.contains(&"turn_ended".to_string()) {
        seen.extend(kinds(&b.events_until("turn_ended").await));
    }
    assert!(seen.contains(&"text".to_string()));
}

#[tokio::test]
async fn stored_chats_are_listed_and_opened_once() {
    let server = Server::start();
    let dir = server.temp.path().join("old");
    fs::create_dir_all(&dir).unwrap();
    let project = server.claude_dir().join("projects").join(project_key(&dir));
    fs::create_dir_all(&project).unwrap();
    let user = json!({"type":"user","message":{"role":"user","content":"earlier question"},
                      "cwd":dir,"sessionId":"chat-1"});
    let reply = json!({"type":"assistant","message":{"role":"assistant",
                       "content":[{"type":"text","text":"earlier answer"}]}});
    fs::write(project.join("chat-1.jsonl"), format!("{user}\n{reply}\n")).unwrap();

    let mut client = server.client().await;
    let chats = client
        .request(json!({"type":"chats.list","cwd":dir,"scope":"here"}))
        .await
        .unwrap();
    let chat = &chats["chats"][0];
    assert_eq!(chat["id"], "chat-1");
    assert_eq!(chat["title"], "earlier question");
    assert_eq!(chat["pinned"], false);
    assert!(chat["updated_at"].as_u64().unwrap() > 0);

    let opened = client
        .request(json!({"type":"session.open","chat_id":"chat-1","cwd":dir}))
        .await
        .unwrap();
    assert_eq!(
        opened["transcript"],
        json!([{"kind":"user","text":"earlier question"},{"kind":"text","text":"earlier answer"}])
    );
    let again = client
        .request(json!({"type":"session.open","chat_id":"chat-1","cwd":dir}))
        .await
        .unwrap();
    assert_eq!(
        again["session"]["session_id"],
        opened["session"]["session_id"]
    );

    let missing = client
        .request(json!({"type":"session.open","chat_id":"nope","cwd":dir}))
        .await
        .unwrap_err();
    assert_eq!(missing["code"], "not_found");
    // A thread it does not hold, with no chat: a new thread in the folder.
    let new = client
        .request(json!({"type":"session.open","session_id":"s99","cwd":dir}))
        .await
        .unwrap();
    assert_ne!(new["session"]["session_id"], "s99");
    assert_eq!(new["transcript"], json!([]));
}

#[tokio::test]
async fn commands_list_has_the_projects_claude_commands() {
    let server = Server::start();
    let dir = server.temp.path().join("repo");
    fs::create_dir_all(dir.join(".claude/commands")).unwrap();
    fs::write(
        dir.join(".claude/commands/deploy.md"),
        "---\ndescription: Deploy it\n---\nDeploy.\n",
    )
    .unwrap();
    let mut client = server.client().await;
    let listed = client
        .request(json!({"type":"commands.list","cwd":dir}))
        .await
        .unwrap();
    assert!(listed["commands"].as_array().unwrap().contains(&json!(
        {"name":"deploy","description":"Deploy it","source":"project","runs":true}
    )));
}

// The pipe's name can be guessed and, on Windows, taken by another user
// first. A window tells its own server by the proof of the home's key.
#[tokio::test]
async fn hello_proves_the_server_knows_the_homes_key() {
    let server = Server::start();
    let mut client = support::Client::connect(&server.endpoint).await;
    let reply = client
        .request(json!({"type":"hello","protocol":h7_protocol::MIN_PROTOCOL,
            "client":"t","version":"0","nonce":"0123abcd"}))
        .await
        .unwrap();
    let key = fs::read_to_string(server.home.join(h7_protocol::transport::KEY_FILE)).unwrap();
    assert_eq!(key.len(), 64);
    assert_eq!(
        reply["proof"],
        h7_protocol::transport::proof(&key, "0123abcd")
    );
    // A client that sends no nonce gets no proof.
    let mut plain = support::Client::connect(&server.endpoint).await;
    assert!(plain.hello().await.get("proof").is_none());
}

#[tokio::test]
async fn one_server_per_home_and_server_stop_ends_it() {
    let mut server = Server::start();
    let mut client = server.client().await;
    let mut second = server.spawn_again();
    assert!(!support::wait_exit(&mut second).success());

    client.request(json!({"type":"server.stop"})).await.unwrap();
    assert!(server.wait_exit().success());
    let log = fs::read_to_string(server.home.join("server.log")).unwrap();
    assert!(log.contains("another server listens"));
    assert!(log.contains("stopping"));
}

// While the server stopped, another window's request was still served
// against threads being closed: it heard its thread was gone and moved to
// a new chat. Now its connection ends, as for `h7 stop`.
#[tokio::test]
async fn once_the_server_stops_other_windows_are_not_served() {
    let mut server = Server::start();
    let dir = server.folder("chat", "resume.jsonl");
    // Its `claude` takes a while to exit, so the server takes a while to stop.
    fs::write(dir.join("fake-claude.linger"), "700").unwrap();
    let mut a = server.client().await;
    let mut b = server.client().await;
    let opened = open_new(&mut a, &dir).await;
    let id = opened["session"]["session_id"].clone();
    a.request(json!({"type":"session.send","session_id":id,"text":"hi"}))
        .await
        .unwrap();
    a.events_until("turn_ended").await;
    a.request(json!({"type":"server.stop"})).await.unwrap();
    loop {
        let message = b.next().await.expect("closed before it heard");
        if message["type"] == "server_stopping" {
            break;
        }
    }
    let request = json!({"type":"session.open","session_id":id,"cwd":"","id":99});
    b.send_line(&format!("{request}\n")).await;
    while let Some(message) = b.next().await {
        assert_ne!(message["id"], 99, "served while stopping: {message}");
    }
    assert!(server.wait_exit().success());
}

// A server started while the last one still stops (`h7 stop` then `h7`,
// an upgrade) used to bind at once; the last one then removed its socket
// as it left (on Unix), and the next window found nothing. Now it waits
// for the home's lock, and serves once the last one is gone.
#[tokio::test]
async fn a_server_started_while_the_last_one_stops_waits_for_it_then_serves() {
    let mut server = Server::start();
    let dir = server.folder("chat", "resume.jsonl");
    // Its `claude` takes a while to exit, so the server takes a while to stop.
    fs::write(dir.join("fake-claude.linger"), "700").unwrap();
    let mut client = server.client().await;
    let opened = open_new(&mut client, &dir).await;
    let id = opened["session"]["session_id"].clone();
    client
        .request(json!({"type":"session.send","session_id":id,"text":"hi"}))
        .await
        .unwrap();
    client.events_until("turn_ended").await;
    client.request(json!({"type":"server.stop"})).await.unwrap();
    let mut next = support::Reaped(server.spawn_again());
    assert!(server.wait_exit().success());
    // The new server is up, and its pipe is still there once the old one
    // has cleaned up.
    std::thread::sleep(std::time::Duration::from_millis(200));
    let mut again = support::Client::connect(&server.endpoint).await;
    again.hello().await;
    assert!(
        next.0.try_wait().unwrap().is_none(),
        "the new server exited"
    );
    let log = fs::read_to_string(server.home.join("server.log")).unwrap();
    assert!(!log.contains("another server"), "{log}");
}

// An approval answered in one window used to stay open in the others, and
// a window that attached later replayed it as open.
#[tokio::test]
async fn an_answered_approval_leaves_every_window_and_the_transcript() {
    let server = Server::start();
    let dir = server.folder("chat", "approval_allow.jsonl");
    let mut a = server.client().await;
    let mut b = server.client().await;
    let id = open_new(&mut a, &dir).await["session"]["session_id"].clone();
    b.request(json!({"type":"session.open","session_id":id,"cwd":""}))
        .await
        .unwrap();
    a.request(json!({"type":"session.send","session_id":id,"text":"write it"}))
        .await
        .unwrap();
    let asked = a.events_until("approval_needed").await;
    let approval = asked.last().unwrap()["event"].clone();
    b.events_until("approval_needed").await;
    a.request(json!({"type":"session.approve","session_id":id,
                     "request_id":approval["request_id"],"decision":"allow"}))
        .await
        .unwrap();
    let seen = b.events_until("approval_resolved").await;
    assert_eq!(
        seen.last().unwrap()["event"]["request_id"],
        approval["request_id"]
    );
    // Answering it again, from the other window, is refused.
    let again = b
        .request(json!({"type":"session.approve","session_id":id,
                        "request_id":approval["request_id"],"decision":"deny"}))
        .await
        .unwrap_err();
    assert_eq!(again["code"], "not_found");
    a.events_until("turn_ended").await;
    // A window that attaches now does not see it as open.
    let mut c = server.client().await;
    let attached = c
        .request(json!({"type":"session.open","session_id":id,"cwd":""}))
        .await
        .unwrap();
    let transcript: Vec<Value> = attached["transcript"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| json!({"event": e}))
        .collect();
    let kinds = kinds(&transcript);
    assert!(!kinds.contains(&"approval_needed".to_string()), "{kinds:?}");
    assert!(kinds.contains(&"tool_result".to_string()), "{kinds:?}");
    let log = fs::read_to_string(dir.join("fake-claude.log")).unwrap();
    assert_eq!(log.matches("\"behavior\"").count(), 1, "{log}");
}

// If Claude resumes a chat under a new id, the TUI kept the old one, the
// name and pin stayed on the old id, and opening the old id started a
// second session.
#[tokio::test]
async fn a_chat_resumed_under_a_new_id_keeps_its_name_pin_and_session() {
    let server = Server::start();
    let dir = server.folder("chat", "text.jsonl");
    let project = server.claude_dir().join("projects").join(project_key(&dir));
    fs::create_dir_all(&project).unwrap();
    let user = json!({"type":"user","message":{"role":"user","content":"earlier question"},
                      "cwd":dir,"sessionId":"chat-1"});
    fs::write(project.join("chat-1.jsonl"), format!("{user}\n")).unwrap();
    fs::write(
        server.home.join("chats.json"),
        r#"{"chat-1": {"name": "Release prep", "pinned": true}}"#,
    )
    .unwrap();
    let mut client = server.client().await;
    let opened = client
        .request(json!({"type":"session.open","chat_id":"chat-1","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    assert_eq!(opened["session"]["title"], "Release prep");
    client
        .request(json!({"type":"session.send","session_id":id,"text":"hi"}))
        .await
        .unwrap();
    // The fixture's Claude answers under another id.
    let new_id = "4dc73d39-8383-4de2-9a29-ae27cf1d62c5";
    let record = loop {
        let seen = client.events_until("session_updated").await;
        let session = seen.last().unwrap()["event"]["session"].clone();
        if session["chat_id"] == new_id {
            break session;
        }
    };
    assert_eq!(record["aliases"], json!(["chat-1"]));
    assert_eq!(record["title"], "Release prep");
    assert_eq!(record["pinned"], true);
    // chats.json is written a moment after the event: wait for it.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let extras = loop {
        let extras = fs::read_to_string(server.home.join("chats.json")).unwrap_or_default();
        if extras.contains(new_id) || std::time::Instant::now() > deadline {
            break extras;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    };
    assert!(extras.contains(new_id), "{extras}");
    assert!(!extras.contains("chat-1"), "{extras}");
    client.events_until("turn_ended").await;
    // The old id and the new one both find this session.
    for chat in ["chat-1", new_id] {
        let again = client
            .request(json!({"type":"session.open","chat_id":chat,"cwd":dir}))
            .await
            .unwrap();
        assert_eq!(again["session"]["session_id"], id);
    }
}

// The model and mode were set before Claude answered: a refused /model
// still showed the new model, and a name Claude resolves to a full id
// showed the name.
#[tokio::test]
async fn the_model_and_mode_change_only_when_claude_confirms() {
    let server = Server::start();
    let dir = server.folder("chat", "text.jsonl");
    fs::write(
        dir.join("fake-claude.control.json"),
        r#"{"models": {"haiku": "claude-haiku-4-5-20251001"}}"#,
    )
    .unwrap();
    let mut client = server.client().await;
    let id = open_new(&mut client, &dir).await["session"]["session_id"].clone();
    client
        .request(json!({"type":"session.send","session_id":id,"text":"hi"}))
        .await
        .unwrap();
    client.events_until("turn_ended").await;
    let (before, _) = model_now(&mut client, &id).await;

    client
        .request(json!({"type":"session.set_model","session_id":id,"model":"haiku"}))
        .await
        .unwrap();
    // The model Claude resolved the name to, not the name.
    while client.events_until("status").await.last().unwrap()["event"]["model"]
        != "claude-haiku-4-5-20251001"
    {}
    // The record follows the event (it is read once the event is out).
    while client.events_until("session_updated").await.last().unwrap()["event"]["session"]["model"]
        != "claude-haiku-4-5-20251001"
    {}
    assert_eq!(
        model_now(&mut client, &id).await.0,
        "claude-haiku-4-5-20251001"
    );
    assert_ne!(before, "claude-haiku-4-5-20251001");

    fs::write(
        dir.join("fake-claude.control.json"),
        r#"{"refuse": "no such model"}"#,
    )
    .unwrap();
    client
        .request(json!({"type":"session.set_model","session_id":id,"model":"nope"}))
        .await
        .unwrap();
    let seen = client.events_until("notice").await;
    let notice = seen.last().unwrap()["event"]["text"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(notice.contains("no such model"), "{notice}");
    client
        .request(json!({"type":"session.set_mode","session_id":id,"mode":"plan"}))
        .await
        .unwrap();
    client.events_until("notice").await;
    let (model, mode) = model_now(&mut client, &id).await;
    assert_eq!(model, "claude-haiku-4-5-20251001");
    assert_eq!(mode, "default");
}

/// A session's model and mode, from `sessions.list`.
async fn model_now(client: &mut support::Client, id: &Value) -> (Value, Value) {
    let listed = client
        .request(json!({"type":"sessions.list"}))
        .await
        .unwrap();
    let session = (listed["sessions"].as_array().unwrap().iter())
        .find(|s| s["session_id"] == *id)
        .unwrap()
        .clone();
    (session["model"].clone(), session["mode"].clone())
}

// A window that opened the thread it already shows got its whole
// transcript again (many MB for a long chat) and scripts heard a second
// `attached` from a window that never left.
#[tokio::test]
async fn attaching_the_thread_a_window_is_on_sends_no_transcript_again() {
    let server = Server::start();
    let dir = server.folder("chat", "text.jsonl");
    let mut client = server.client().await;
    let opened = open_new(&mut client, &dir).await;
    let id = opened["session"]["session_id"].clone();
    client
        .request(json!({"type":"session.send","session_id":id,"text":"hi"}))
        .await
        .unwrap();
    client.events_until("turn_ended").await;
    let again = client
        .request(json!({"type":"session.open","session_id":id,"cwd":""}))
        .await
        .unwrap();
    assert_eq!(again["transcript"], json!([]));
    assert_eq!(again["session"]["attached_clients"], 1);
    assert!(again["seq"].as_u64().unwrap() > 0);
    // Unless it asks for all of it (it dropped what it had): still one window.
    let full = client
        .request(json!({"type":"session.open","session_id":id,"cwd":"","full":true}))
        .await
        .unwrap();
    assert!(!full["transcript"].as_array().unwrap().is_empty());
    assert_eq!(full["session"]["attached_clients"], 1);
    // Another window still gets all of it.
    let mut other = server.client().await;
    let theirs = other
        .request(json!({"type":"session.open","session_id":id,"cwd":""}))
        .await
        .unwrap();
    assert!(!theirs["transcript"].as_array().unwrap().is_empty());
}

// A client was told of sessions before its hello was answered (or one
// about to be refused for its protocol): news reached it before the
// handshake.
#[tokio::test]
async fn a_client_hears_of_sessions_only_after_its_hello() {
    let server = Server::start();
    let dir = server.folder("chat", "text.jsonl");
    let mut quiet = support::Client::connect(&server.endpoint).await;
    let mut other = server.client().await;
    open_new(&mut other, &dir).await;
    other.news_until(|_| true).await;
    quiet.hello().await;
    let first = quiet.news().await.unwrap();
    assert_eq!(first["full"], true, "{first}");
}

/// 0.4's search plugin kept a full-text index in `<home>/index`. The
/// first 0.5.0 start deletes it with one log line; later starts say
/// nothing (spec 16.3).
#[tokio::test]
async fn the_first_start_deletes_the_old_search_index() {
    let mut server = Server::start();
    let _ = server.client().await;
    let index = server.home.join("index");
    fs::create_dir_all(&index).unwrap();
    for file in ["chats.sqlite", "chats.sqlite-wal", "chats.sqlite-shm"] {
        fs::write(index.join(file), b"old").unwrap();
    }
    server.restart();
    let _ = server.client().await;
    assert!(!index.exists());
    let said = "deleted the chat search index";
    let log = server.home.join("server.log");
    let count = |log: &std::path::Path| fs::read_to_string(log).unwrap().matches(said).count();
    assert_eq!(count(&log), 1);
    server.restart();
    let _ = server.client().await;
    assert_eq!(count(&log), 1);
}

// A killed server's socket can outlive it: a process it was starting holds
// a copy until exec. A client that connected right after a restart reached
// that socket, which nobody accepts on, and heard "the server closed the
// connection" when it closed (the next server, kept waiting by the copy
// of the home's lock, had not bound its own yet). It waits for the next
// server's socket instead.
#[cfg(unix)]
#[tokio::test]
async fn a_client_never_connects_to_the_socket_a_killed_server_left() {
    let dir = tempfile::tempdir().unwrap();
    let endpoint = dir.path().join("h7.sock");
    // The dead server's socket, still open in a process it was starting.
    let left = std::os::unix::net::UnixListener::bind(&endpoint).unwrap();
    left.set_nonblocking(true).unwrap();
    support::left_behind(&endpoint);
    let next = async {
        // The next server replaces the socket file, as Listener::bind does.
        fs::remove_file(&endpoint).unwrap();
        let next = tokio::net::UnixListener::bind(&endpoint).unwrap();
        next.accept().await.unwrap()
    };
    // The client tries first: the left socket is all there is.
    // (Had it connected there, the next server would wait for it in vain.)
    let both = async { tokio::join!(support::Client::connect(&endpoint), next) };
    let met = tokio::time::timeout(std::time::Duration::from_secs(40), both).await;
    let reached_left = left.accept().map(|_| ()).map_err(|e| e.kind());
    assert_eq!(
        reached_left,
        Err(std::io::ErrorKind::WouldBlock),
        "it reached the left socket"
    );
    assert!(met.is_ok(), "the client never reached the next server");
}
