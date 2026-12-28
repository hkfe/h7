#![allow(clippy::expect_used, clippy::unwrap_used)]

//! A paired client's thread calls reach the thread through the Warden: with
//! no thread made, each is answered by the thread itself
//! (`h7/thread_not_created`), not refused on the way. And a client starts
//! a thread through the threads service.

mod support;

use h7_services_api::pb::common::{Reply, reply::Result as ReplyResult};
use h7_services_api::pb::{thread as t, threads as th};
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

/// `threads.create` in `cwd`: the new thread, or the error's code.
async fn create(
    client: &Client,
    node: &h7_kernel::Address,
    cwd: &str,
) -> Result<h7_kernel::Address, String> {
    let req = th::CreateRequest {
        title: Some("hello".into()),
        backend: "claude".into(),
        model: None,
        cwd: cwd.into(),
    };
    let svc = node.child("svc", "threads").unwrap();
    let answer = client.call(&svc, "create", req.encode_to_vec()).await;
    match Reply::decode(answer.payload.as_ref()).unwrap().result {
        Some(ReplyResult::Ok(b)) => Ok(th::CreateReply::decode(b.as_slice())
            .unwrap()
            .thread
            .parse()
            .unwrap()),
        Some(ReplyResult::Error(e)) => Err(e.code),
        None => panic!("an empty reply"),
    }
}

/// The whole path of a new chat, without a message: no CLI starts.
#[tokio::test(flavor = "multi_thread")]
async fn a_paired_client_starts_a_thread_in_a_folder_it_names() {
    let (home, server, client) = paired_server(33).await;
    let proj = tempfile::tempdir().unwrap();
    let folder = std::fs::canonicalize(proj.path()).unwrap();
    let thread = create(&client, &server.node, folder.to_str().unwrap())
        .await
        .unwrap();
    // The thread is there: it takes a new name.
    let rename = t::RenameRequest {
        title: "renamed".into(),
    };
    let answer = client.call(&thread, "rename", rename.encode_to_vec()).await;
    let answer = Reply::decode(answer.payload.as_ref()).unwrap().result;
    assert!(matches!(answer, Some(ReplyResult::Ok(_))), "{answer:?}");
    // Its folder has a name in the book, and a second thread shares it.
    create(&client, &server.node, folder.to_str().unwrap())
        .await
        .unwrap();
    let book = std::fs::read_to_string(home.path().join("workspaces.toml")).unwrap();
    let book: toml::Table = book.parse().unwrap();
    let names = book["workspaces"].as_table().unwrap();
    assert_eq!(names.len(), 1, "{names:?}");
    assert_eq!(
        create(&client, &server.node, "proj").await,
        Err("h7/threads_bad_cwd".into())
    );
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_paired_without_create_starts_no_thread() {
    let (home, server, client) = paired_server_with(34, Some("gateway:attach,threads:read")).await;
    let proj = tempfile::tempdir().unwrap();
    assert_eq!(
        create(&client, &server.node, proj.path().to_str().unwrap()).await,
        Err("h7/tool_not_granted".into())
    );
    assert!(!home.path().join("workspaces.toml").exists());
    server.stop().await;
}
