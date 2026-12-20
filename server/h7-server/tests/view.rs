//! Protocol 8: `view.*` requests. No plugin mounts a view yet, so a view
//! named is not found; without the `view` capability each is refused.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use h7_protocol::framing::MAX_LINE;
use serde_json::{Value, json};
use support::{Client, Server};

fn declaration(caps: &[&str]) -> Value {
    json!({"kind":"qa","name":"h7-qa","version":"0.5.0","caps":caps,
           "instance":"0123456789abcdef"})
}

/// `request` with id `id` and its `view` padded so the line is exactly
/// [`MAX_LINE`] bytes: the longest the server reads.
fn longest(mut request: Value, id: u64) -> String {
    request["id"] = json!(id);
    request["view"] = json!("");
    let room = MAX_LINE - request.to_string().len();
    request["view"] = json!("v".repeat(room));
    let mut line = request.to_string();
    assert_eq!(line.len(), MAX_LINE);
    line.push('\n');
    line
}

#[tokio::test]
async fn a_view_id_at_the_line_limit_still_gets_its_error() {
    let server = Server::start();
    let mut client = Client::connect(&server.endpoint).await;
    client.hello_v7(declaration(&["view"])).await.unwrap();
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
async fn view_size_needs_the_capability() {
    let server = Server::start();
    let mut viewer = Client::connect(&server.endpoint).await;
    viewer.hello_v7(declaration(&["view"])).await.unwrap();
    let size = json!({"type":"view.size","window":1,"columns":120,"rows":40});
    assert_eq!(viewer.request(size.clone()).await.unwrap(), json!({}));

    let mut other = Client::connect(&server.endpoint).await;
    other.hello_v7(declaration(&[])).await.unwrap();
    let error = other.request(size).await.unwrap_err();
    assert_eq!(error["code"], "bad_request", "{error}");
}
