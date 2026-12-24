#![allow(clippy::unwrap_used, clippy::expect_used)]

//! The shim's side of the link against a stand-in hub on a real local
//! pipe. The stand-in answers with the hub's own [`Bound::answer`], so
//! both ends' encoding is tested together; the real hub is tested end to
//! end through fake-claude (`tests/mcp.rs`).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use super::*;
use crate::listener::Listener;
use crate::mcp::auth::{Grant, Tokens};

/// A thread's tools: `echo` returns its arguments, `slow` waits its `ms`
/// first, `fail` fails, `gone` cannot run.
struct Fake;

impl ToolHost for Fake {
    fn list(&self) -> Result<Vec<Tool>, String> {
        Ok(vec![Tool {
            name: "p_echo".into(),
            description: "Echo".into(),
            input_schema: json!({"type": "object", "properties": {"n": {"type": "integer"}}}),
        }])
    }

    fn call(&self, name: &str, arguments: Value) -> Result<CallOutput, CallError> {
        match name {
            "p_echo" => Ok(CallOutput::Text(arguments.to_string())),
            "p_slow" => {
                let ms = arguments["ms"].as_u64().unwrap_or(0);
                std::thread::sleep(Duration::from_millis(ms));
                Ok(CallOutput::Text(arguments.to_string()))
            }
            "p_fail" => Ok(CallOutput::Error("p: it broke".into())),
            "p_gone" => Err(CallError::Failed("p: the plugin could not load".into())),
            _ => Err(CallError::UnknownTool),
        }
    }
}

/// How the stand-in hub behaves after a good hello.
#[derive(Clone, Copy, PartialEq)]
enum Then {
    Serve,
    Hang,
    Close,
}

struct Stand {
    endpoint: String,
    runtime: tokio::runtime::Runtime,
    _dir: tempfile::TempDir,
}

/// A stand-in hub serving one connection for thread `t1`, whose token is
/// `grant`'s, from `binding`'s launch.
fn stand(tokens: &Tokens, grant: &Grant, then: Then) -> Stand {
    let dir = tempfile::tempdir().unwrap();
    let endpoint: PathBuf = h7_protocol::transport::endpoint(dir.path());
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let mut listener = runtime
        .block_on(async { Listener::bind(&endpoint) })
        .unwrap()
        .unwrap();
    let binding = tokens.bind(grant.token(), "t1").unwrap();
    let tokens = tokens.clone();
    runtime.spawn(async move {
        let stream = listener.accept().await.unwrap();
        let (read, mut write) = tokio::io::split(stream);
        let mut lines = BufReader::new(read).lines();
        let hello = lines.next_line().await.unwrap().unwrap();
        assert!(is_hello(&hello));
        let hello: Hello = serde_json::from_str(&hello).unwrap();
        if tokens.bind(&hello.token, &hello.thread).is_err() {
            let no = json!({HELLO_KEY: VERSION, "ok": false}).to_string() + "\n";
            write.write_all(no.as_bytes()).await.unwrap();
            return;
        }
        let ok = json!({HELLO_KEY: VERSION, "ok": true}).to_string() + "\n";
        write.write_all(ok.as_bytes()).await.unwrap();
        match then {
            Then::Close => return,
            Then::Hang => {
                tokio::time::sleep(Duration::from_secs(3600)).await;
                return;
            }
            Then::Serve => {}
        }
        let bound = Arc::new(Bound {
            binding,
            tools: Fake,
        });
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        tokio::spawn(async move {
            while let Some(line) = rx.recv().await {
                write.write_all(line.as_bytes()).await.unwrap();
            }
        });
        while let Ok(Some(line)) = lines.next_line().await {
            let request: Request = serde_json::from_str(&line).unwrap();
            let (bound, tx) = (Arc::clone(&bound), tx.clone());
            tokio::task::spawn_blocking(move || {
                let answer = bound.answer(request.id, request.op);
                let _ = tx.send(answer.to_string() + "\n");
            });
        }
    });
    Stand {
        endpoint: endpoint.to_string_lossy().into_owned(),
        runtime,
        _dir: dir,
    }
}

#[test]
fn the_shim_lists_and_calls_the_hubs_tools() {
    let tokens = Tokens::new();
    let grant = tokens.issue("t1").unwrap();
    let stand = stand(&tokens, &grant, Then::Serve);
    let hub = HubTools::connect(&stand.endpoint, "t1", grant.token()).unwrap();
    let tools = hub.list().unwrap();
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].name, "p_echo");
    assert_eq!(tools[0].description, "Echo");
    assert_eq!(tools[0].input_schema["properties"]["n"]["type"], "integer");
    assert_eq!(
        hub.call("p_echo", json!({"n": 1})),
        Ok(CallOutput::Text("{\"n\":1}".into()))
    );
    assert_eq!(
        hub.call("p_fail", json!({})),
        Ok(CallOutput::Error("p: it broke".into()))
    );
    assert_eq!(
        hub.call("p_gone", json!({})),
        Err(CallError::Failed("p: the plugin could not load".into()))
    );
    assert_eq!(hub.call("q_none", json!({})), Err(CallError::UnknownTool));
    drop(stand.runtime);
}

#[test]
fn calls_at_once_each_get_their_own_answer_in_any_order() {
    let tokens = Tokens::new();
    let grant = tokens.issue("t1").unwrap();
    let stand = stand(&tokens, &grant, Then::Serve);
    let hub = HubTools::connect(&stand.endpoint, "t1", grant.token()).unwrap();
    // The first calls are the slowest: their answers come last.
    std::thread::scope(|scope| {
        let calls: Vec<_> = (0..16u64)
            .map(|n| {
                let hub = &hub;
                scope.spawn(move || (n, hub.call("p_slow", json!({"ms": (16 - n) * 10, "n": n}))))
            })
            .collect();
        for call in calls {
            let (n, answer) = call.join().unwrap();
            let Ok(CallOutput::Text(text)) = answer else {
                panic!("{answer:?}");
            };
            let echoed: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(echoed["n"], n);
        }
    });
}

#[test]
fn a_call_after_its_launch_ended_is_refused() {
    let tokens = Tokens::new();
    let grant = tokens.issue("t1").unwrap();
    let stand = stand(&tokens, &grant, Then::Serve);
    let hub = HubTools::connect(&stand.endpoint, "t1", grant.token()).unwrap();
    assert!(hub.list().is_ok());
    drop(grant);
    assert_eq!(
        hub.call("p_echo", json!({})),
        Err(CallError::Failed(
            "this launch of the agent has ended".into()
        ))
    );
    assert_eq!(hub.list(), Err("this launch of the agent has ended".into()));
}

#[test]
fn a_token_of_another_thread_or_none_is_refused() {
    let tokens = Tokens::new();
    let grant = tokens.issue("t1").unwrap();
    let other = tokens.issue("t2").unwrap();
    for (thread, token) in [("t1", other.token()), ("t1", "made-up")] {
        let stand = stand(&tokens, &grant, Then::Serve);
        let refused = HubTools::connect(&stand.endpoint, thread, token)
            .err()
            .unwrap();
        assert_eq!(refused.kind(), io::ErrorKind::PermissionDenied);
        // The error never shows the token.
        assert!(!refused.to_string().contains(token));
    }
}

#[test]
fn calls_fail_at_once_when_the_hub_goes() {
    let tokens = Tokens::new();
    let grant = tokens.issue("t1").unwrap();
    let stand = stand(&tokens, &grant, Then::Close);
    let hub = HubTools::connect(&stand.endpoint, "t1", grant.token()).unwrap();
    let started = std::time::Instant::now();
    assert_eq!(
        hub.call("p_echo", json!({})),
        Err(CallError::Failed(GONE.into()))
    );
    assert_eq!(hub.list(), Err(GONE.into()));
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[test]
fn a_hub_that_never_answers_a_call_still_lets_ping_through() {
    // The shim serves other requests meanwhile: a list waits on its own.
    let tokens = Tokens::new();
    let grant = tokens.issue("t1").unwrap();
    let stand = stand(&tokens, &grant, Then::Hang);
    let hub = HubTools::connect(&stand.endpoint, "t1", grant.token()).unwrap();
    let answer = hub.ask(Op::List, Duration::from_millis(200));
    assert_eq!(answer, Err("H7's server did not answer in time".into()));
    // Its waiter is gone: a late answer would be dropped.
    assert!(lock(&hub.waiting).as_ref().unwrap().is_empty());
}

#[test]
fn requests_and_hellos_keep_their_wire_form() {
    let list: Request = serde_json::from_str(r#"{"id":3,"op":"list"}"#).unwrap();
    assert_eq!(
        list,
        Request {
            id: 3,
            op: Op::List
        }
    );
    let call: Request =
        serde_json::from_str(r#"{"id":4,"op":"call","name":"p_x","arguments":{"a":1}}"#).unwrap();
    assert_eq!(
        call,
        Request {
            id: 4,
            op: Op::Call {
                name: "p_x".into(),
                arguments: json!({"a": 1})
            }
        }
    );
    assert!(is_hello(r#"{"h7_mcp":1,"thread":"t","token":"x"}"#));
    for not in [
        r#"{"type":"hello","id":1,"protocol":8}"#,
        r#"{"type":"session.send","text":"h7_mcp"}"#,
        "h7_mcp",
    ] {
        assert!(!is_hello(not), "{not}");
    }
}
