#![allow(clippy::expect_used, clippy::unwrap_used)]

//! A paired client's calls to a thread at its own address, through the
//! Warden (thread.toml's tools), and a whole conversation over the pipe
//! with a fake backend: create, send, a reply, an approval, a question,
//! an interrupt, close. A message sent while a turn still runs waits in
//! the queue and goes when it ends, so the order the backend hears is
//! the order sent.

use crate::support;

use std::time::Duration;

use h7_kernel::{Address, Kind};
use h7_services_api::pb::common::{Reply, reply::Result as ReplyResult};
use h7_services_api::pb::gateway as g;
use h7_services_api::pb::thread as t;
use h7_services_api::pb::threads as th;
use prost::Message;
use support::engines::fake_chat_factory;
use support::{Client, paired_server, paired_server_on, paired_server_with};

/// How many times a test looks again for what the server does by itself.
const POLLS: usize = 500;

fn outcome(answer: &h7_kernel::Envelope) -> Result<Vec<u8>, String> {
    match Reply::decode(answer.payload.as_ref()).unwrap().result {
        Some(ReplyResult::Ok(bytes)) => Ok(bytes),
        Some(ReplyResult::Error(e)) => Err(e.code),
        None => Err("no result".into()),
    }
}

async fn code(client: &Client, at: &Address, method: &str, args: Vec<u8>) -> String {
    match outcome(&client.call(at, method, args).await) {
        Err(code) => code,
        Ok(_) => panic!("{method} was not refused"),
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
        ("close", vec![]),
        ("swap_backend", vec![]),
        ("account", vec![]),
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
    // Only the threads service makes a thread, and the thread does not
    // serve spawn_agent yet: both are refused on the way.
    for method in ["init", "spawn_agent"] {
        assert_eq!(
            code(&client, &at, method, vec![]).await,
            "h7/tool_paths_unknown",
            "{method}"
        );
    }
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

/// `*` is what a phone pairs with, and it is not the right to choose
/// accounts.
#[tokio::test(flavor = "multi_thread")]
async fn only_a_pairing_that_names_it_moves_a_thread_to_an_account() {
    for (seed, tools, want) in [
        (34, None, "h7/tool_not_granted"),
        (35, Some("*,logs:read"), "h7/tool_not_granted"),
        (36, Some("*,accounts:use"), "h7/thread_not_created"),
    ] {
        let (_home, server, client) = paired_server_with(seed, tools).await;
        let at = server.node.child("thread", "t1").unwrap();
        let got = code(&client, &at, "use_account", vec![]).await;
        assert_eq!(got, want, "{tools:?}");
        server.stop().await;
    }
}

/// The thread's log as a client reads it (`threads.transcript`): each
/// entry's seq, kind and JSON.
pub async fn transcript(
    client: &Client,
    threads: &Address,
    thread: &Address,
) -> Vec<(u64, String, String)> {
    let req = th::TranscriptRequest {
        thread: thread.to_string(),
        after_seq: 0,
        after_hash: None,
        limit: 0,
    };
    let id = client
        .send(Kind::StreamOpen, threads, "transcript", req.encode_to_vec())
        .await;
    for _ in 0..POLLS {
        let answers = client.answers(id);
        if answers.iter().any(|e| e.kind != Kind::StreamChunk) {
            return answers
                .iter()
                .filter(|e| e.kind == Kind::StreamChunk)
                .filter_map(|e| outcome(e).ok())
                .filter_map(|b| th::TranscriptReply::decode(b.as_slice()).unwrap().entry)
                .map(|e| (e.seq, e.kind, e.json))
                .collect();
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the transcript of {thread} did not end");
}

/// Waits until the thread's log has an entry of `kind` whose JSON holds
/// `text`.
pub(crate) async fn until_logged(
    client: &Client,
    threads: &Address,
    thread: &Address,
    kind: &str,
    text: &str,
) {
    for _ in 0..POLLS {
        let got = transcript(client, threads, thread).await;
        if got
            .iter()
            .any(|(_, k, json)| k == kind && json.contains(text))
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let got = transcript(client, threads, thread).await;
    panic!("no {kind} with {text:?} in {got:?}");
}

/// Calls until the thread has the ask open (it opens it a moment after
/// the backend asked): `h7/thread_no_request` until then.
async fn answer_when_asked(client: &Client, thread: &Address, method: &str, args: Vec<u8>) {
    for _ in 0..POLLS {
        match outcome(&client.call(thread, method, args.clone()).await) {
            Ok(_) => return,
            Err(code) if code == "h7/thread_no_request" => {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Err(code) => panic!("{method} was refused: {code}"),
        }
    }
    panic!("{method}: nothing was asked");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_creates_a_thread_and_talks_to_it() {
    let chat = fake_chat_factory("claude");
    let (home, server, client) = paired_server_on(33, vec![chat.clone()]).await;
    let threads = server.node.child("svc", "threads").unwrap();

    // threads.create, as the TUI calls it: init through the threads service.
    let create = th::CreateRequest {
        title: Some("hello".into()),
        backend: "claude".into(),
        model: None,
        cwd: home.path().display().to_string(),
    };
    let made = outcome(
        &client
            .call(&threads, "create", create.encode_to_vec())
            .await,
    )
    .unwrap();
    let thread: Address = th::CreateReply::decode(made.as_slice())
        .unwrap()
        .thread
        .parse()
        .unwrap();
    let send = |text: &str| {
        t::SendRequest {
            text: text.into(),
            images: vec![],
        }
        .encode_to_vec()
    };

    // A message, and the backend's reply in the log.
    let sent = outcome(&client.call(&thread, "send", send("hi")).await).unwrap();
    let sent = t::SendReply::decode(sent.as_slice()).unwrap();
    assert!(sent.seq > 0 && sent.queued.is_none(), "{sent:?}");
    until_logged(&client, &threads, &thread, "thread.text", "echo: hi").await;
    let logged = transcript(&client, &threads, &thread).await;
    let entry = logged.iter().find(|(seq, ..)| *seq == sent.seq).unwrap();
    assert_eq!(entry.1, "thread.user_message", "{logged:?}");
    assert!(entry.2.contains("hi"), "{entry:?}");

    // An approval, answered.
    outcome(&client.call(&thread, "send", send("ask")).await).unwrap();
    let allow = t::ApproveRequest {
        request_id: "r1".into(),
        decision: "allow".into(),
        ..Default::default()
    };
    answer_when_asked(&client, &thread, "approve", allow.encode_to_vec()).await;
    until_logged(&client, &threads, &thread, "thread.approval", "r1").await;

    // A question, answered.
    outcome(&client.call(&thread, "send", send("question")).await).unwrap();
    let answer = t::AnswerQuestionRequest {
        request_id: "q1".into(),
        answers: [("Which?".to_string(), "A".to_string())]
            .into_iter()
            .collect(),
    };
    answer_when_asked(&client, &thread, "answer_question", answer.encode_to_vec()).await;
    until_logged(&client, &threads, &thread, "thread.answer", "q1").await;

    // A long turn, interrupted. A steer goes to the session at once, never
    // behind the queue, so it starts the turn even if the last one has not
    // been read as ended yet.
    let steer = t::SteerRequest {
        text: "wait".into(),
    };
    outcome(&client.call(&thread, "steer", steer.encode_to_vec()).await).unwrap();
    outcome(&client.call(&thread, "interrupt", vec![]).await).unwrap();

    // Closed: the log says so, and the thread stays listed.
    let close = t::CloseRequest {
        reason: Some("done".into()),
    };
    outcome(&client.call(&thread, "close", close.encode_to_vec()).await).unwrap();
    until_logged(&client, &threads, &thread, "thread.closed", "done").await;

    let heard = chat.heard.lock().unwrap().clone();
    assert_eq!(
        heard,
        [
            "user:hi",
            "user:ask",
            "allow:r1",
            "user:question",
            "answer:q1",
            "user:wait",
            "interrupt"
        ]
    );
    server.stop().await;
}

/// The thread's one prompt, once it asked, and what it offers.
async fn asked(client: &Client, threads: &Address, thread: &Address) -> (Address, String) {
    until_logged(client, threads, thread, "tree.prompt_open", "always:").await;
    let logged = transcript(client, threads, thread).await;
    let (.., json) = logged
        .iter()
        .find(|(_, k, _)| k == "tree.prompt_open")
        .unwrap();
    let id = serde_json::from_str::<serde_json::Value>(json).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    (thread.child("prompt", &id).unwrap(), json.clone())
}

/// "Don't ask again for this folder", chosen in a window: the gateway's
/// prompt desk tells the thread, the tool runs, the rule is kept, and the
/// same command is not asked about again.
#[tokio::test(flavor = "multi_thread")]
async fn a_kept_answer_reaches_the_thread_and_is_not_asked_again() {
    let chat = fake_chat_factory("claude");
    let (home, server, client) = paired_server_on(34, vec![chat.clone()]).await;
    let threads = server.node.child("svc", "threads").unwrap();
    let gateway = server.node.child("gateway", "main").unwrap();
    let create = th::CreateRequest {
        title: None,
        backend: "claude".into(),
        model: None,
        cwd: home.path().display().to_string(),
    };
    let made = client
        .call(&threads, "create", create.encode_to_vec())
        .await;
    let made = th::CreateReply::decode(outcome(&made).unwrap().as_slice()).unwrap();
    let thread: Address = made.thread.parse().unwrap();
    let send = t::SendRequest {
        text: "run cargo test".into(),
        images: vec![],
    }
    .encode_to_vec();

    outcome(&client.call(&thread, "send", send.clone()).await).unwrap();
    let (prompt, offer) = asked(&client, &threads, &thread).await;
    assert!(offer.contains("always:folder"), "{offer}");

    let answer = g::AnswerPromptRemote {
        prompt: prompt.to_string(),
        answer: "always:folder".into(),
    }
    .encode_to_vec();
    // The desk hears of the prompt a moment after the log has it.
    for i in 0.. {
        match outcome(
            &client
                .remote(&gateway, "gateway.answer_prompt", answer.clone())
                .await,
        ) {
            Ok(_) => break,
            Err(e) if e == "h7/prompt_unknown" && i < POLLS => {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Err(e) => panic!("answer_prompt was refused: {e}"),
        }
    }
    until_logged(
        &client,
        &threads,
        &thread,
        "tree.prompt_closed",
        "always:folder",
    )
    .await;
    let rules = std::fs::read_to_string(home.path().join("threads/rules.json")).unwrap();
    assert!(rules.contains("cargo"), "{rules}");

    // The same command again: allowed at once, with no second prompt.
    outcome(&client.call(&thread, "send", send).await).unwrap();
    let twice = ["user:run cargo test", "allow:r2"].repeat(2);
    for _ in 0..POLLS {
        if chat.heard.lock().unwrap().len() >= twice.len() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(*chat.heard.lock().unwrap(), twice);
    let logged = transcript(&client, &threads, &thread).await;
    let prompts = logged
        .iter()
        .filter(|(_, k, _)| k == "tree.prompt_open")
        .count();
    assert_eq!(prompts, 1, "{logged:?}");
    server.stop().await;
}
