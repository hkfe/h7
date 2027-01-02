#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_services_api::pb::{thread as t, threads as th};
use h7_services_host::Hosted;
use h7_services_host::testing::{FakeOutbound, TestEnv, collect, unary};
use h7_store::log::NewEntry;
use h7_svc_threads::{Folders, Summaries, Summary, Threads};
use h7_warden::{PathAccess, Paths};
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
    // A window that may choose accounts does not lend that to a thread.
    let mut owner = limits.clone();
    owner.tools = h7_identity::Tools::from_list(["*", "logs:read", "accounts:use"]);
    let lending = env.ctx_out("client/tui", owner, out.clone());
    unary(svc.dispatch(&lending, "create", &req.encode_to_vec()))
        .await
        .unwrap();
    let init = t::InitRequest::decode(out.calls()[1].2.as_slice()).unwrap();
    let lent: h7_identity::Limits = serde_json::from_str(&init.creator_limits).unwrap();
    assert!(!lent.tools.allows("accounts:use"));
    assert!(lent.tools.allows("logs:read") && lent.tools.allows("Bash"));
    // Nor does this call choose one: it asks for no such right.
    let account = th::CreateRequest {
        backend: "claude.k7fm2q9x".into(),
        ..req.clone()
    };
    let e = unary(svc.dispatch(&lending, "create", &account.encode_to_vec()));
    assert_eq!(e.await.unwrap_err().code, "h7/bad_argument");
    assert_eq!(out.calls().len(), 2);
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
                    t::TextEvent {
                        text: text.into(),
                        origin: None,
                    }
                    .encode_to_vec(),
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
            t::TextEvent {
                text: s.into(),
                origin: None,
            }
            .encode_to_vec(),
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

#[tokio::test(flavor = "multi_thread")]
async fn create_declares_its_folder_to_warden() {
    let env = TestEnv::new();
    let svc = Threads::new(env.store()).unwrap();
    let req = th::CreateRequest {
        title: None,
        backend: "claude".into(),
        model: None,
        cwd: "sub/dir".into(),
    };
    assert_eq!(
        svc.paths("create", &req.encode_to_vec()),
        Paths::Listed(vec![PathAccess::read("sub/dir")])
    );
    assert_eq!(svc.paths("create", b"\xff"), Paths::Unknown);
    assert_eq!(
        svc.paths(
            "list",
            &th::ListRequest {
                prefix: None,
                limit: 0
            }
            .encode_to_vec()
        ),
        Paths::None
    );
    assert_eq!(svc.paths("transcript", &[]), Paths::None);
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
                    t::TextEvent {
                        text: "x".into(),
                        origin: None,
                    }
                    .encode_to_vec(),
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
                    t::TextEvent {
                        text: "x".into(),
                        origin: None,
                    }
                    .encode_to_vec(),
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

/// The summaries of one thread, by address.
struct OneSummary(String);

impl Summaries for OneSummary {
    fn summary(&self, thread: &str) -> Option<Summary> {
        (thread == self.0).then(|| Summary {
            title: Some("Fix the build".into()),
            state: Some(h7_services_api::pb::tree::ThreadState::Waiting as i32),
            cwd: Some("/work".into()),
            pinned: Some(true),
        })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn list_and_get_carry_the_summary_fields() {
    let env = TestEnv::new();
    let store = env.store();
    let (one, two) = (env.addr("thread/one"), env.addr("thread/two"));
    for thread in [&one, &two] {
        store
            .logs()
            .append(
                thread,
                NewEntry::new(
                    thread.clone(),
                    "thread.text",
                    t::TextEvent {
                        text: "hi".into(),
                        origin: None,
                    }
                    .encode_to_vec(),
                ),
            )
            .await
            .unwrap();
        store.logs().flush(thread).await.unwrap();
    }
    let svc = Threads::new(store.clone())
        .unwrap()
        .with_summaries(std::sync::Arc::new(OneSummary(one.to_string())));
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
    let of = |addr: &h7_kernel::Address| {
        list.threads
            .iter()
            .find(|i| i.address == addr.to_string())
            .cloned()
            .unwrap()
    };
    let summed = of(&one);
    assert_eq!(summed.title.as_deref(), Some("Fix the build"));
    assert_eq!(
        summed.state,
        Some(h7_services_api::pb::tree::ThreadState::Waiting as i32)
    );
    assert_eq!(summed.cwd.as_deref(), Some("/work"));
    assert_eq!(summed.pinned, Some(true));
    // A thread with no node yet leaves every summary field unset.
    let bare = of(&two);
    assert_eq!(
        (bare.title, bare.state, bare.cwd, bare.pinned),
        (None, None, None, None)
    );
    let got = th::GetReply::decode(
        unary(
            svc.dispatch(
                &ctx,
                "get",
                &th::GetRequest {
                    thread: one.to_string(),
                }
                .encode_to_vec(),
            ),
        )
        .await
        .unwrap()
        .as_slice(),
    )
    .unwrap();
    assert_eq!(got.info.unwrap().title.as_deref(), Some("Fix the build"));
}

#[derive(Default)]
struct Adopted(std::sync::Mutex<Vec<std::path::PathBuf>>);

impl Folders for Adopted {
    fn adopt(&self, folder: &std::path::Path) {
        self.0.lock().unwrap().push(folder.to_path_buf());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_the_person_starts_names_its_folder_a_workspace() {
    let env = TestEnv::new();
    let adopted = std::sync::Arc::new(Adopted::default());
    let svc = Threads::new(env.store())
        .unwrap()
        .with_folders(adopted.clone());
    let out = FakeOutbound::answering(|_, _, _| Ok(t::InitReply {}.encode_to_vec()));
    let req = th::CreateRequest {
        title: None,
        backend: "claude".into(),
        model: None,
        cwd: env.root().to_string_lossy().into_owned(),
    };
    // A plugin's call carries the workspace its folder is in: nothing to name.
    let plugin = env.ctx_out(
        "plugin/dispatch",
        env.limits(h7_identity::Level::I1, &["threads:create"], false),
        out.clone(),
    );
    unary(svc.dispatch(&plugin, "create", &req.encode_to_vec()))
        .await
        .unwrap();
    assert!(adopted.0.lock().unwrap().is_empty());
    // The person's window has no workspace: its folder becomes one.
    let mut window = env.limits(h7_identity::Level::I0, &["threads:create"], false);
    window.workspace = None;
    let person = env.ctx_out("client/tui", window, out.clone());
    unary(svc.dispatch(&person, "create", &req.encode_to_vec()))
        .await
        .unwrap();
    assert_eq!(
        adopted.0.lock().unwrap().as_slice(),
        [env.root().to_path_buf()]
    );
    assert_eq!(out.calls().len(), 2);
}
