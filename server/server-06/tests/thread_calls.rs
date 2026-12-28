#![allow(clippy::expect_used, clippy::unwrap_used)]

//! A paired client's thread calls reach the thread through the Warden. No
//! thread is made here, so each call is answered by the thread itself
//! (`h7/thread_not_created`), not refused on the way.

mod support;

use h7_services_api::pb::common::{Reply, reply::Result as ReplyResult};
use h7_services_api::pb::thread as t;
use prost::Message;
use support::{Client, paired_server, paired_server_with};

async fn code(client: &Client, at: &h7_kernel::Address, method: &str, args: Vec<u8>) -> String {
    let answer = client.call(at, method, args).await;
    match Reply::decode(answer.payload.as_ref()).unwrap().result {
        Some(ReplyResult::Error(e)) => e.code,
        other => panic!("{method} was not refused: {other:?}"),
    }
}

fn calls() -> Vec<(&'static str, Vec<u8>)> {
    let send = t::SendRequest {
        text: "hi".into(),
        images: vec![],
    };
    let steer = t::SteerRequest { text: "hi".into() };
    vec![
        ("send", send.encode_to_vec()),
        ("steer", steer.encode_to_vec()),
        ("interrupt", vec![]),
        ("approve", vec![]),
        ("answer_question", vec![]),
        ("rename", vec![]),
        ("pin", vec![]),
        ("fork", vec![]),
    ]
}

#[tokio::test(flavor = "multi_thread")]
async fn a_paired_clients_thread_calls_reach_the_thread() {
    let (_home, server, client) = paired_server(31).await;
    let at = server.node.child("thread", "t1").unwrap();
    for (method, args) in calls() {
        assert_eq!(
            code(&client, &at, method, args).await,
            "h7/thread_not_created",
            "{method}"
        );
    }
    // Only the threads service makes a thread.
    assert_eq!(
        code(&client, &at, "init", vec![]).await,
        "h7/tool_paths_unknown"
    );
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_paired_without_the_tool_is_refused() {
    let (_home, server, client) = paired_server_with(32, Some("gateway:attach,threads:read")).await;
    let at = server.node.child("thread", "t1").unwrap();
    for (method, args) in calls() {
        assert_eq!(
            code(&client, &at, method, args).await,
            "h7/tool_not_granted",
            "{method}"
        );
    }
    server.stop().await;
}
