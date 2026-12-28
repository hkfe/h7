#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_services_api::pb::{thread as t, threads as th};
use h7_services_host::Hosted;
use h7_services_host::testing::{FakeOutbound, TestEnv, collect, unary};
use h7_store::log::NewEntry;
use h7_svc_threads::Threads;
use h7_svc_workspace::WorkspaceBook;
use prost::Message;

#[tokio::test(flavor = "multi_thread")]
async fn create_resolves_the_folder_and_inits_the_thread() {
    let env = TestEnv::new();
    let svc = Threads::new(env.store()).unwrap();
    let out = FakeOutbound::answering(|_, _, _| Ok(t::InitReply {}.encode_to_vec()));
    let limits = env.limits(h7_identity::Level::I1, &["threads:create"], false);
    let ctx = env.ctx_out("client/tui", limits.clone(), out.clone());
    let req = th::CreateRequest {
        title: Some("hi".into()),
        backend: "claude".into(),
        model: None,
        cwd: ".".into(),
    };
    let r = th::CreateReply::decode(
        unary(svc.dispatch(&ctx, "create", &req.encode_to_vec()))
            .await
            .unwrap()
            .as_slice(),
    )
    .unwrap();
    assert!(r.thread.starts_with("h7://you/laptop/thread/"));
    let calls = out.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(
        (calls[0].0.to_string(), calls[0].1.as_str()),
        (r.thread.clone(), "init")
    );
    let init = t::InitRequest::decode(calls[0].2.as_slice()).unwrap();
    assert_eq!(std::path::Path::new(&init.cwd), env.root());
    assert_eq!(init.workspace.as_deref(), Some("ws://you/laptop/proj"));
    // The caller's limits travel with init; the thread is never looser than the caller.
    assert_eq!(init.creator, env.addr("client/tui").to_string());
    let lent: h7_identity::Limits = serde_json::from_str(&init.creator_limits).unwrap();
    assert_eq!(lent, limits);
    assert_eq!(lent.isolation, h7_identity::Level::I1);
    let bad = th::CreateRequest {
        cwd: "..".into(),
        ..req
    };
    assert_eq!(
        unary(svc.dispatch(&ctx, "create", &bad.encode_to_vec()))
            .await
            .unwrap_err()
            .code,
        "h7/path_outside_workspace"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn lists_and_pages_a_transcript() {
    let env = TestEnv::new();
    let store = env.store();
    let thread = env.addr("thread/abc");
    for text in ["one", "two", "three"] {
        store
            .logs()
            .append(
                &thread,
                NewEntry::new(
                    thread.clone(),
                    "thread.text",
                    t::TextEvent { text: text.into() }.encode_to_vec(),
                ),
            )
            .await
            .unwrap();
    }
    // The index row is written once the tail is durable; flush so list sees it.
    store.logs().flush(&thread).await.unwrap();
    let svc = Threads::new(store.clone()).unwrap();
    let ctx = env.i1(&["threads:read"]);
    let list = th::ListReply::decode(
        unary(
            svc.dispatch(
                &ctx,
                "list",
                &th::ListRequest {
                    prefix: None,
                    limit: 10,
                }
                .encode_to_vec(),
            ),
        )
        .await
        .unwrap()
        .as_slice(),
    )
    .unwrap();
    assert_eq!(list.threads.len(), 1);
    assert_eq!(list.threads[0].head_seq, 3);
    let page = th::TranscriptRequest {
        thread: thread.to_string(),
        after_seq: 0,
        after_hash: None,
        limit: 2,
    };
    let items = collect(svc.dispatch(&ctx, "transcript", &page.encode_to_vec()))
        .await
        .unwrap();
    let entries: Vec<th::TranscriptEntry> = items
        .iter()
        .map(|b| {
            th::TranscriptReply::decode(b.as_slice())
                .unwrap()
                .entry
                .unwrap()
        })
        .collect();
    assert_eq!(entries.iter().map(|e| e.seq).collect::<Vec<_>>(), [1, 2]);
    assert!(entries[0].json.contains("one"));
    let next = th::TranscriptRequest {
        thread: thread.to_string(),
        after_seq: 2,
        after_hash: Some(entries[1].hash.clone()),
        limit: 10,
    };
    let rest = collect(svc.dispatch(&ctx, "transcript", &next.encode_to_vec()))
        .await
        .unwrap();
    assert_eq!(rest.len(), 1);
    let wrong = th::TranscriptRequest {
        thread: thread.to_string(),
        after_seq: 2,
        after_hash: Some(vec![0; 32]),
        limit: 10,
    };
    assert_eq!(
        collect(svc.dispatch(&ctx, "transcript", &wrong.encode_to_vec()))
            .await
            .unwrap_err()
            .code,
        "h7/threads_bad_position"
    );
    let missing = th::GetRequest {
        thread: env.addr("thread/nope").to_string(),
    };
    assert!(
        th::GetReply::decode(
            unary(svc.dispatch(&ctx, "get", &missing.encode_to_vec()))
                .await
                .unwrap()
                .as_slice()
        )
        .unwrap()
        .info
        .is_none()
    );
    let foreign = th::GetRequest {
        thread: "h7://someone/else/thread/1".into(),
    };
    assert_eq!(
        unary(svc.dispatch(&ctx, "get", &foreign.encode_to_vec()))
            .await
            .unwrap_err()
            .code,
        "h7/denied"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn transcript_never_shows_server_only_entries() {
    let env = TestEnv::new();
    let store = env.store();
    let thread = env.addr("thread/hooked");
    let text = |s: &str| {
        NewEntry::new(
            thread.clone(),
            "thread.text",
            t::TextEvent { text: s.into() }.encode_to_vec(),
        )
    };
    store.logs().append(&thread, text("before")).await.unwrap();
    let hook = t::HookEvent {
        event: "PreToolUse".into(),
        input_json: "{\"secret\":1}".into(),
        tool_use_id: None,
    };
    store
        .logs()
        .append(
            &thread,
            NewEntry::new(thread.clone(), "thread.hook", hook.encode_to_vec()),
        )
        .await
        .unwrap();
    store.logs().append(&thread, text("after")).await.unwrap();
    store.logs().flush(&thread).await.unwrap();
    let svc = Threads::new(store.clone()).unwrap();
    let ctx = env.i1(&["threads:read"]);
    let page = th::TranscriptRequest {
        thread: thread.to_string(),
        after_seq: 0,
        after_hash: None,
        limit: 10,
    };
    let items = collect(svc.dispatch(&ctx, "transcript", &page.encode_to_vec()))
        .await
        .unwrap();
    let entries: Vec<th::TranscriptEntry> = items
        .iter()
        .map(|b| {
            th::TranscriptReply::decode(b.as_slice())
                .unwrap()
                .entry
                .unwrap()
        })
        .collect();
    // The hook entry (seq 2) is server-only: clients see seqs 1 and 3 only.
    assert_eq!(entries.iter().map(|e| e.seq).collect::<Vec<_>>(), [1, 3]);
    assert!(entries.iter().all(|e| e.kind != "thread.hook"));
    assert!(entries.iter().all(|e| !e.json.contains("secret")));
}

/// `create` in `cwd` by `caller`, whose grant has no workspace.
async fn create_without_workspace(
    env: &TestEnv,
    svc: &Threads,
    caller: &str,
    cwd: &str,
) -> Result<t::InitRequest, String> {
    let out = FakeOutbound::answering(|_, _, _| Ok(t::InitReply {}.encode_to_vec()));
    let mut limits = env.limits(h7_identity::Level::I1, &["threads:create"], false);
    limits.workspace = None;
    let ctx = env.ctx_out(caller, limits, out.clone());
    let req = th::CreateRequest {
        title: None,
        backend: "claude".into(),
        model: None,
        cwd: cwd.into(),
    };
    match unary(svc.dispatch(&ctx, "create", &req.encode_to_vec())).await {
        Ok(_) => Ok(t::InitRequest::decode(out.calls()[0].2.as_slice()).unwrap()),
        Err(e) => {
            assert!(out.calls().is_empty(), "no thread for a refused folder");
            Err(e.code)
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_picks_a_folder_and_the_thread_is_limited_to_it() {
    let env = TestEnv::new();
    let picked = env.root().join("sub");
    std::fs::create_dir(&picked).unwrap();
    let book = WorkspaceBook::open(&env.home(), "you", "laptop").unwrap();
    let svc = Threads::new(env.store()).unwrap().with_book(book.clone());
    let init = create_without_workspace(&env, &svc, "client/app", picked.to_str().unwrap())
        .await
        .unwrap();
    assert_eq!(std::path::Path::new(&init.cwd), picked);
    let lent: h7_identity::Limits = serde_json::from_str(&init.creator_limits).unwrap();
    let scope = lent.workspace.unwrap();
    assert_eq!(init.workspace, Some(scope.handle.to_string()));
    assert_eq!(book.root(&scope.handle), Some(picked));
    // Only the workspace is added to what the client holds.
    assert_eq!(lent.isolation, h7_identity::Level::I1);
    assert_eq!(lent.tools, h7_identity::Tools::only(["threads:create"]));

    std::fs::write(env.root().join("notes.txt"), "x").unwrap();
    let file = env.root().join("notes.txt");
    let gone = env.root().join("gone");
    for bad in [
        "sub",
        ".",
        "",
        "//host/share",
        file.to_str().unwrap(),
        gone.to_str().unwrap(),
    ] {
        assert_eq!(
            create_without_workspace(&env, &svc, "client/app", bad).await,
            Err("h7/threads_bad_cwd".into()),
            "{bad:?}"
        );
    }
    assert_eq!(book.entries().len(), 1, "a refused folder is not kept");
}

#[tokio::test(flavor = "multi_thread")]
async fn only_a_client_picks_a_folder_without_a_workspace() {
    let env = TestEnv::new();
    let book = WorkspaceBook::open(&env.home(), "you", "laptop").unwrap();
    let svc = Threads::new(env.store()).unwrap().with_book(book.clone());
    for caller in ["plugin/notes", "thread/t1", "plugin/notes/client/x"] {
        assert_eq!(
            create_without_workspace(&env, &svc, caller, env.root().to_str().unwrap()).await,
            Err("h7/no_workspace".into()),
            "{caller}"
        );
    }
    assert!(book.entries().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn create_refuses_a_file_as_folder() {
    let env = TestEnv::new();
    std::fs::write(env.root().join("notes.txt"), "x").unwrap();
    let svc = Threads::new(env.store()).unwrap();
    let out = FakeOutbound::answering(|_, _, _| Ok(t::InitReply {}.encode_to_vec()));
    let ctx = env.ctx_out(
        "client/tui",
        env.limits(h7_identity::Level::I1, &["threads:create"], false),
        out.clone(),
    );
    let req = th::CreateRequest {
        title: None,
        backend: "claude".into(),
        model: None,
        cwd: "notes.txt".into(),
    };
    assert_eq!(
        unary(svc.dispatch(&ctx, "create", &req.encode_to_vec()))
            .await
            .unwrap_err()
            .code,
        "h7/threads_bad_cwd"
    );
    assert!(
        out.calls().is_empty(),
        "no thread is initialised for a bad folder"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn list_honours_prefix_and_refuses_foreign_ones() {
    let env = TestEnv::new();
    let store = env.store();
    let (a, b) = (env.addr("thread/a"), env.addr("thread/b"));
    for thread in [&a, &b] {
        store
            .logs()
            .append(
                thread,
                NewEntry::new(
                    thread.clone(),
                    "thread.text",
                    t::TextEvent { text: "x".into() }.encode_to_vec(),
                ),
            )
            .await
            .unwrap();
        store.logs().flush(thread).await.unwrap();
    }
    let svc = Threads::new(store.clone()).unwrap();
    let ctx = env.i1(&["threads:read"]);
    let list = |req: th::ListRequest| {
        let (svc, ctx) = (&svc, &ctx);
        async move { unary(svc.dispatch(ctx, "list", &req.encode_to_vec())).await }
    };
    let all = th::ListReply::decode(
        list(th::ListRequest {
            prefix: None,
            limit: 0,
        })
        .await
        .unwrap()
        .as_slice(),
    )
    .unwrap();
    assert_eq!(all.threads.len(), 2);
    let one = th::ListReply::decode(
        list(th::ListRequest {
            prefix: None,
            limit: 1,
        })
        .await
        .unwrap()
        .as_slice(),
    )
    .unwrap();
    assert_eq!(one.threads.len(), 1);
    let huge = th::ListReply::decode(
        list(th::ListRequest {
            prefix: None,
            limit: u32::MAX,
        })
        .await
        .unwrap()
        .as_slice(),
    )
    .unwrap();
    assert_eq!(
        huge.threads.len(),
        2,
        "a huge limit is capped, not an error"
    );
    let dir = th::ListReply::decode(
        list(th::ListRequest {
            prefix: Some(env.node.to_string()),
            limit: 0,
        })
        .await
        .unwrap()
        .as_slice(),
    )
    .unwrap();
    assert_eq!(
        dir.threads
            .iter()
            .map(|t| t.address.clone())
            .collect::<Vec<_>>(),
        [a.to_string(), b.to_string()]
    );
    let under_a = th::ListReply::decode(
        list(th::ListRequest {
            prefix: Some(a.to_string()),
            limit: 0,
        })
        .await
        .unwrap()
        .as_slice(),
    )
    .unwrap();
    assert!(
        under_a.threads.is_empty(),
        "a prefix lists only what is below it"
    );
    let foreign = list(th::ListRequest {
        prefix: Some("h7://someone/else".into()),
        limit: 0,
    })
    .await
    .unwrap_err();
    assert_eq!(foreign.code, "h7/denied");
}

/// The `appended` event's position (`from_seq`, `from_hash`: the head before
/// the entry) reads exactly that entry with `limit = seq - from_seq`.
#[tokio::test(flavor = "multi_thread")]
async fn the_position_before_an_entry_reads_exactly_that_entry() {
    let env = TestEnv::new();
    let store = env.store();
    let thread = env.addr("thread/abc");
    let mut from = (0, h7_kernel::genesis_hash(&thread));
    let mut events = Vec::new();
    for kind in ["thread.turn_started", "thread.text", "thread.turn_ended"] {
        let at = store
            .logs()
            .append(
                &thread,
                NewEntry::new(
                    thread.clone(),
                    kind,
                    t::TextEvent { text: "x".into() }.encode_to_vec(),
                ),
            )
            .await
            .unwrap();
        events.push((from, at.seq, kind));
        from = (at.seq, at.hash);
    }
    let svc = Threads::new(store.clone()).unwrap();
    let ctx = env.i1(&["threads:read"]);
    for ((from_seq, from_hash), seq, kind) in events {
        let req = th::TranscriptRequest {
            thread: thread.to_string(),
            after_seq: from_seq,
            after_hash: Some(from_hash.as_bytes().to_vec()),
            limit: u32::try_from(seq - from_seq).unwrap(),
        };
        let items = collect(svc.dispatch(&ctx, "transcript", &req.encode_to_vec()))
            .await
            .unwrap();
        let got: Vec<(u64, String)> = items
            .iter()
            .map(|b| {
                let e = th::TranscriptReply::decode(b.as_slice())
                    .unwrap()
                    .entry
                    .unwrap();
                (e.seq, e.kind)
            })
            .collect();
        assert_eq!(got, [(seq, kind.to_owned())]);
    }
}
