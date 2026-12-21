//! Protocol 8: `view.*` requests. Without the `view` capability each is
//! refused. A view no plugin mounted is not found. The test plugin's
//! segments (`H7_TEST_SEGMENTS`) are mounted in every window that draws
//! segments.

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
