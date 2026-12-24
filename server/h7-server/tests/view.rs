//! Protocol 8: `view.*` requests. Without the `view` capability each is
//! refused. A view no plugin mounted is not found. The test plugin's
//! segments (`H7_TEST_SEGMENTS`) are mounted in every window that draws
//! segments, and its decorations (`H7_TEST_DECORATIONS`) on the rows of
//! the thread a window shows.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use h7_protocol::framing::MAX_LINE;
use serde_json::{Value, json};
use support::{Client, Server};

/// A declaration asking `caps`, and saying it draws `Text` in a segment.
fn declaration(caps: &[&str]) -> Value {
    json!({"kind":"qa","name":"h7-qa","version":"0.5.0","caps":caps,
           "instance":"0123456789abcdef",
           "view":{"components":["Text"],"surfaces":["segment"]}})
}

/// `request` with id `id` and its `view` padded so the line is exactly
/// [`MAX_LINE`] bytes: the longest the server reads.
fn longest(request: Value, id: u64) -> String {
    padded(request, id, "view")
}

/// `request` with id `id` and its `field` a string padded so the line is
/// exactly [`MAX_LINE`] bytes.
fn padded(mut request: Value, id: u64, field: &str) -> String {
    request["id"] = json!(id);
    request[field] = json!("");
    let room = MAX_LINE - request.to_string().len();
    request[field] = json!("v".repeat(room));
    let mut line = request.to_string();
    assert_eq!(line.len(), MAX_LINE);
    line.push('\n');
    line
}

#[tokio::test]
async fn a_view_id_at_the_line_limit_still_gets_its_error() {
    let server = Server::start();
    let mut client = Client::connect(&server.endpoint).await;
    client.hello_v8(declaration(&["view"])).await.unwrap();
    // The requests fit a line; an error that repeated the whole id would
    // not, and would never be sent.
    let requests = [
        json!({"type":"view.resync"}),
        json!({"type":"view.event","node":[0],"event":"activate","rev":1}),
    ];
    for (id, request) in (100..).zip(requests) {
        client.send_line(&longest(request, id)).await;
        let error = loop {
            let message = client.next().await.expect("an answer");
            if message["id"] == json!(id) {
                break message;
            }
        };
        assert_eq!(error["code"], "not_found", "{error}");
        assert!(error["message"].as_str().unwrap().len() < 200, "{error}");
    }
    // The connection goes on.
    client
        .request(json!({"type":"sessions.list"}))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_mistyped_field_at_the_line_limit_still_gets_its_error() {
    let server = Server::start();
    let mut client = Client::connect(&server.endpoint).await;
    client.hello_v8(declaration(&["view"])).await.unwrap();
    // `node` is a string, not a path: serde's error repeats it whole, so
    // it is cut, or the error would not fit a line and never be sent.
    let request = json!({"type":"view.event","view":"v","event":"activate","rev":1});
    client.send_line(&padded(request, 200, "node")).await;
    let error = loop {
        let message = client.next().await.expect("an answer");
        if message["id"] == json!(200) {
            break message;
        }
    };
    assert_eq!(error["code"], "bad_request", "{error}");
    assert!(error["message"].as_str().unwrap().len() < 300, "{error}");
    client
        .request(json!({"type":"sessions.list"}))
        .await
        .unwrap();
}

#[tokio::test]
async fn view_size_names_the_window_by_its_conn_and_needs_the_capability() {
    let server = Server::start();
    let mut viewer = Client::connect(&server.endpoint).await;
    let hello = viewer.hello_v8(declaration(&["view"])).await.unwrap();
    // Its window is its connection: sized once after hello_ok, before
    // any mount.
    let window = hello["conn"].as_u64().expect("hello_ok.conn");
    let size = |window: u64| json!({"type":"view.size","window":window,"columns":120,"rows":40});
    assert_eq!(viewer.request(size(window)).await.unwrap(), json!({}));
    let error = viewer.request(size(window + 1000)).await.unwrap_err();
    assert_eq!(error["code"], "not_found", "{error}");

    let mut other = Client::connect(&server.endpoint).await;
    let hello = other.hello_v8(declaration(&[])).await.unwrap();
    let error = other
        .request(size(hello["conn"].as_u64().unwrap()))
        .await
        .unwrap_err();
    assert_eq!(error["code"], "bad_request", "{error}");
}

#[tokio::test]
async fn view_is_granted_only_to_a_client_that_says_what_it_draws() {
    let server = Server::start();
    let mut silent = Client::connect(&server.endpoint).await;
    let mut asked = declaration(&["view", "lanes"]);
    asked.as_object_mut().unwrap().remove("view");
    let hello = silent.hello_v8(asked).await.unwrap();
    assert_eq!(hello["caps"], json!(["lanes"]), "{hello}");
    let error = silent
        .request(json!({"type":"view.resync","view":"v"}))
        .await
        .unwrap_err();
    assert_eq!(error["code"], "bad_request", "{error}");
}

#[tokio::test]
async fn a_view_out_of_its_limits_is_refused_at_hello() {
    let server = Server::start();
    let bad = [
        json!({"surfaces":["seg\u{7}ment"]}),
        json!({"components":["x".repeat(33)]}),
        json!({"surfaces":vec!["segment"; 33]}),
        json!({"components":"Text"}),
    ];
    for view in bad {
        let mut client = Client::connect(&server.endpoint).await;
        let mut asked = declaration(&["view"]);
        asked["view"] = view.clone();
        let error = client.hello_v8(asked).await.unwrap_err();
        assert_eq!(error["code"], "bad_request", "{view}: {error}");
    }
}

/// A server whose test plugin has a `top` segment (order 100) and a
/// `status` one (order 1.5, so 2).
fn with_segments() -> (Server, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("segments.json");
    let text = |s: &str| json!({"t":"Text","p":{"text":s}});
    let segments = json!([
        {"plugin":"test","id":"branch","bar":"top","order":100,"tree":text("main")},
        {"plugin":"test","id":"model","bar":"status","order":1.5,
         "tree":{"t":"Row","c":[text("opus"),text("8%")]}},
    ]);
    std::fs::write(&path, segments.to_string()).unwrap();
    let server = Server::start_with(&[("H7_TEST_SEGMENTS", path.to_str().unwrap())]);
    (server, dir)
}

/// The next `view.*` message, skipping the rest.
async fn next_view(client: &mut Client) -> Value {
    loop {
        let message = client.next().await.expect("a view message");
        if message["type"]
            .as_str()
            .is_some_and(|t| t.starts_with("view."))
        {
            return message;
        }
    }
}

#[tokio::test]
async fn a_view_window_gets_the_test_plugins_segments_mounted() {
    let (server, _dir) = with_segments();
    let mut viewer = Client::connect(&server.endpoint).await;
    let hello = viewer.hello_v8(declaration(&["view"])).await.unwrap();
    let window = hello["conn"].as_u64().unwrap();
    let mut mounts = [next_view(&mut viewer).await, next_view(&mut viewer).await];
    mounts.sort_by_key(|m| m["view"].as_str().unwrap().to_string());
    assert_eq!(mounts[0]["type"], "view.mount");
    assert_eq!(mounts[0]["view"], format!("test/branch#w{window}"));
    assert_eq!(mounts[0]["window"], window);
    assert_eq!(mounts[0]["rev"], 1);
    assert_eq!(
        mounts[0]["surface"],
        json!({"kind":"segment","bar":"top","order":100})
    );
    assert_eq!(mounts[0]["tree"]["p"]["text"], "main");
    assert_eq!(mounts[1]["view"], format!("test/model#w{window}"));
    assert_eq!(
        mounts[1]["surface"],
        json!({"kind":"segment","bar":"status","order":2})
    );

    // A resync: the `ok`, then the same mount again.
    let view = format!("test/model#w{window}");
    let ok = viewer
        .request(json!({"type":"view.resync","view":view}))
        .await
        .unwrap();
    assert_eq!(ok, json!({}));
    assert_eq!(next_view(&mut viewer).await, mounts[1]);

    // An event on a node there is taken; on none, not found.
    let event = |node: Value| json!({"type":"view.event","view":view,"node":node,"event":"activate","rev":1});
    assert_eq!(viewer.request(event(json!([1]))).await.unwrap(), json!({}));
    let error = viewer.request(event(json!([5]))).await.unwrap_err();
    assert_eq!(error["code"], "not_found", "{error}");

    // Another window's view is not this one's.
    let mut other = Client::connect(&server.endpoint).await;
    let hello = other.hello_v8(declaration(&["view"])).await.unwrap();
    assert_ne!(hello["conn"].as_u64().unwrap(), window);
    let error = other
        .request(json!({"type":"view.resync","view":view}))
        .await
        .unwrap_err();
    assert_eq!(error["code"], "not_found", "{error}");
}

#[tokio::test]
async fn a_client_without_view_gets_no_segment_view() {
    let (server, _dir) = with_segments();
    let mut plain = Client::connect(&server.endpoint).await;
    plain.hello_v8(declaration(&[])).await.unwrap();
    // A request answered after hello: any mount would have come first.
    plain
        .request(json!({"type":"sessions.list"}))
        .await
        .unwrap();
    let views: Vec<Value> = (plain.queued().into_iter())
        .filter(|m| m["type"].as_str().is_some_and(|t| t.starts_with("view.")))
        .collect();
    assert!(views.is_empty(), "{views:?}");
}

/// What a `kind` client on `protocol` asking `caps`, which says it draws
/// segments, is sent with the test plugin's segments there: every
/// message queued after hello, by requests 300 ms apart.
async fn sent_to(kind: &str, protocol: u32, caps: &[&str]) -> Vec<Value> {
    let (server, _dir) = with_segments();
    let mut client = Client::connect(&server.endpoint).await;
    client.keep_update_notice();
    let mut asked = declaration(caps);
    asked["kind"] = json!(kind);
    client.hello_at(protocol, asked).await.unwrap();
    for _ in 0..3 {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        client
            .request(json!({"type":"sessions.list"}))
            .await
            .unwrap();
    }
    client.queued()
}

fn notices(sent: &[Value]) -> usize {
    (sent.iter())
        .filter(|m| m["type"] == "ui" && m["ui_id"] == "h7/plugin-ui-update")
        .count()
}

fn views(sent: &[Value]) -> usize {
    (sent.iter())
        .filter(|m| m["type"].as_str().is_some_and(|t| t.starts_with("view.")))
        .count()
}

#[tokio::test]
async fn an_older_window_is_told_once_that_plugin_ui_needs_an_update() {
    // A protocol-7 window, as 0.4.x is: two segments it cannot draw, one
    // notice, and no view message.
    let sent = sent_to("tui", 7, &["view"]).await;
    assert_eq!(notices(&sent), 1, "{sent:?}");
    assert_eq!(views(&sent), 0, "{sent:?}");
    let notice = sent
        .iter()
        .find(|m| m["ui_id"] == "h7/plugin-ui-update")
        .unwrap();
    assert_eq!(notice["piece"]["kind"], "notice", "{notice}");
    assert_eq!(notice["piece"]["level"], "warn", "{notice}");
}

#[tokio::test]
async fn a_newer_window_without_view_and_an_older_client_that_is_no_window_are_not_told() {
    // A protocol-8 window that asks no `view` chose not to draw plugin
    // UI; a protocol-7 qa client has no person to tell.
    for (kind, protocol, caps) in [("tui", 8, &[][..]), ("qa", 7, &["view"][..])] {
        let sent = sent_to(kind, protocol, caps).await;
        assert_eq!(notices(&sent), 0, "{kind} {protocol}: {sent:?}");
        assert_eq!(views(&sent), 0, "{kind} {protocol}: {sent:?}");
    }
}

/// Reads messages until one `done` takes; the ones before it are pushed
/// to `seen`.
async fn read_until(
    client: &mut Client,
    seen: &mut Vec<Value>,
    done: impl Fn(&Value) -> bool,
) -> Value {
    loop {
        let message = client.next().await.expect("a message");
        if done(&message) {
            return message;
        }
        seen.push(message);
    }
}

#[tokio::test]
async fn a_tool_rows_replace_waits_for_its_approval_and_enter_activates_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("decorations.json");
    let text = |s: &str| json!({"t":"Text","p":{"text":s}});
    let decorations = json!([
        {"plugin":"test","id":"card","rows":["tool"],"tool_kinds":["create"],"place":"replace",
         "tree":text("card"),"activated":text("opened")},
        {"plugin":"test","id":"note","rows":["tool"],"place":"below","tree":text("note")},
    ]);
    std::fs::write(&path, decorations.to_string()).unwrap();
    let server = Server::start_with(&[("H7_TEST_DECORATIONS", path.to_str().unwrap())]);
    let chat = server.folder("chat", "approval_allow.jsonl");
    let mut client = Client::connect(&server.endpoint).await;
    let mut declared = declaration(&["view"]);
    declared["view"]["surfaces"] = json!(["decoration", "row"]);
    let hello = client.hello_v8(declared).await.unwrap();
    let window = hello["conn"].as_u64().unwrap();
    let opened = client
        .request(json!({"type":"session.open","cwd":chat}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    client
        .request(json!({"type":"session.send","session_id":id,"text":"create a file"}))
        .await
        .unwrap();
    // The Write row: its replace goes once the approval about it comes,
    // and the note below it stays.
    let card = |m: &Value| {
        m["view"]
            .as_str()
            .is_some_and(|v| v.starts_with(&format!("test/card#w{window}#d:")))
    };
    let mut seen = Vec::new();
    let gone = read_until(&mut client, &mut seen, |m| {
        m["type"] == "view.unmount" && card(m)
    })
    .await;
    let view = gone["view"].as_str().unwrap().to_string();
    let row = view.rsplit_once("#d:").unwrap().1.to_string();
    let note = (seen.iter())
        .find(|m| m["view"] == format!("test/note#w{window}#d:{row}"))
        .expect("the note on the row");
    assert_eq!(
        note["surface"],
        json!({"kind":"decoration","session_id":id,"row":row,"place":"below"})
    );
    let asked = (seen.iter())
        .find(|m| m["event"]["kind"] == "approval_needed")
        .expect("the approval before the replace went")["event"]
        .clone();
    assert_eq!(asked["tool_use_id"], json!(row));
    client
        .request(json!({"type":"session.approve","session_id":id,
                        "request_id":asked["request_id"],"decision":"allow"}))
        .await
        .unwrap();
    // Answered: the replace comes back.
    let mounted = read_until(&mut client, &mut seen, |m| {
        m["type"] == "view.mount" && card(m)
    })
    .await;
    assert_eq!(mounted["surface"]["place"], "replace");
    assert_eq!(mounted["tree"]["p"]["text"], "card");
    // Enter on it in transcript mode: OnActivate runs, and it draws again.
    let event = json!({"type":"view.event","view":view,"node":[],"event":"activate","rev":1});
    assert_eq!(client.request(event).await.unwrap(), json!({}));
    let patch = read_until(&mut client, &mut seen, |m| {
        m["type"] == "view.patch" && card(m)
    })
    .await;
    assert_eq!(patch["ops"][0]["node"]["p"]["text"], "opened");
}
