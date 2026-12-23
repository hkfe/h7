//! Protocol 8: `view.*` requests. No plugin mounts a view yet, so a view
//! named is not found; without the `view` capability each is refused.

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
