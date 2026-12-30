#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use h7_identity::Level;
use h7_kernel::Address;
use h7_services_api::pb::{search as s, thread as t};
use h7_services_api::{registry, rt};
use h7_services_host::follow::{FollowError, FollowSink, Follower};
use h7_services_host::testing::{TestEnv, unary};
use h7_services_host::{CallCtx, Hosted, check_requires};
use h7_store::frame::StoredEntry;
use h7_store::log::NewEntry;
use h7_store::store::Store;
use h7_svc_search::{MAX_TEXT, Search, SearchSink, text_of};
use prost::Message;

async fn append(store: &Store, thread: &Address, kind: &str, payload: Vec<u8>) {
    store
        .logs()
        .append(thread, NewEntry::new(thread.clone(), kind, payload))
        .await
        .unwrap();
}

async fn said(store: &Store, thread: &Address, text: &str) {
    append(
        store,
        thread,
        "thread.text",
        t::TextEvent {
            text: text.into(),
            origin: None,
        }
        .encode_to_vec(),
    )
    .await;
}

async fn query(svc: &Search, ctx: &CallCtx, req: s::QueryRequest) -> Result<Vec<s::Hit>, String> {
    unary(svc.dispatch(ctx, "query", &req.encode_to_vec()))
        .await
        .map(|b| s::QueryReply::decode(b.as_slice()).unwrap().hits)
        .map_err(|e| e.code)
}

fn find(text: &str, thread: Option<&str>, limit: Option<u32>) -> s::QueryRequest {
    s::QueryRequest {
        text: text.into(),
        thread: thread.map(str::to_string),
        limit,
    }
}

fn setup(env: &TestEnv) -> (Arc<Store>, Arc<Follower>, Search) {
    let store = env.store();
    let follower = Follower::new(
        env.node.clone(),
        store.clone(),
        SearchSink::new(store.clone()),
    );
    let svc = Search::new(store.clone(), follower.clone());
    (store, follower, svc)
}

#[test]
fn only_readable_kinds_have_text() {
    assert_eq!(
        text_of(
            "thread.text",
            &t::TextEvent {
                text: "hello".into(),
                origin: None
            }
            .encode_to_vec()
        )
        .as_deref(),
        Some("hello")
    );
    let long = t::ToolResultEvent {
        id: "1".into(),
        output: "é".repeat(MAX_TEXT),
        is_error: false,
        origin: None,
    }
    .encode_to_vec();
    assert!(text_of("thread.tool_result", &long).unwrap().len() <= MAX_TEXT);
    // 4096 is not a multiple of 3: the cut walks back to a char boundary.
    let euro = t::ToolResultEvent {
        id: "1".into(),
        output: "€".repeat(MAX_TEXT),
        is_error: false,
        origin: None,
    }
    .encode_to_vec();
    assert_eq!(
        text_of("thread.tool_result", &euro).unwrap().len(),
        MAX_TEXT - 1
    );
    assert!(text_of("thread.turn_started", &[]).is_none());
    assert!(text_of("thread.text", &[0xff, 0xff]).is_none());
    assert!(
        text_of(
            "thread.text",
            &t::TextEvent {
                text: " \n\t".into(),
                origin: None
            }
            .encode_to_vec()
        )
        .is_none()
    );
    assert!(
        text_of(
            "thread.created",
            &t::CreatedEvent {
                title: None,
                ..Default::default()
            }
            .encode_to_vec()
        )
        .is_none()
    );
    let titled = t::CreatedEvent {
        title: Some("Parser work".into()),
        ..Default::default()
    }
    .encode_to_vec();
    assert_eq!(
        text_of("thread.created", &titled).as_deref(),
        Some("Parser work")
    );
    assert_eq!(
        text_of(
            "thread.renamed",
            &t::RenamedEvent {
                title: "Lexer".into()
            }
            .encode_to_vec()
        )
        .as_deref(),
        Some("Lexer")
    );
    let asked = t::UserMessageEvent {
        text: "why".into(),
        images: 2,
    }
    .encode_to_vec();
    assert_eq!(
        text_of("thread.user_message", &asked).as_deref(),
        Some("why")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn finds_what_threads_said_and_reindexes() {
    let env = TestEnv::new();
    let (store, follower, svc) = setup(&env);
    let thread = env.addr("thread/t1");
    append(
        &store,
        &thread,
        "thread.user_message",
        t::UserMessageEvent {
            text: "where is the parser".into(),
            images: 0,
        }
        .encode_to_vec(),
    )
    .await;
    said(&store, &thread, "the parser lives in lexer.rs").await;
    follower.appended(&thread);
    follower.step().await.unwrap();
    let ctx = env.i1(&["search:query"]);
    let q = find("parser", None, Some(10));
    let hits = query(&svc, &ctx, q.clone()).await.unwrap();
    assert_eq!(hits.len(), 2);
    assert!(hits.iter().all(|h| h.thread == thread.to_string()));
    let mut seqs: Vec<u64> = hits.iter().map(|h| h.seq).collect();
    seqs.sort_unstable();
    assert_eq!(seqs, [1, 2]);
    let admin = env.i0(&["search:admin", "search:query"]);
    let r = s::ReindexReply::decode(
        unary(svc.dispatch(
            &admin,
            "reindex",
            &s::ReindexRequest { thread: None }.encode_to_vec(),
        ))
        .await
        .unwrap()
        .as_slice(),
    )
    .unwrap();
    assert_eq!(r.threads, 1);
    assert_eq!(follower.position(&thread).unwrap().0, 0, "reindex resets");
    assert_eq!(follower.step().await.unwrap(), 2, "reindex re-feeds");
    let again = query(&svc, &ctx, q).await.unwrap();
    assert_eq!(again.len(), 2, "reindexing does not duplicate");
}

#[tokio::test(flavor = "multi_thread")]
async fn reindex_of_one_thread_is_checked() {
    let env = TestEnv::new();
    let (store, follower, svc) = setup(&env);
    let thread = env.addr("thread/t1");
    said(&store, &thread, "a parser").await;
    follower.appended(&thread);
    follower.step().await.unwrap();
    let admin = env.i0(&["search:admin"]);
    let reindex = |thread: &str| {
        s::ReindexRequest {
            thread: Some(thread.into()),
        }
        .encode_to_vec()
    };
    let r = unary(svc.dispatch(&admin, "reindex", &reindex(&thread.to_string())))
        .await
        .unwrap();
    assert_eq!(s::ReindexReply::decode(r.as_slice()).unwrap().threads, 1);
    assert_eq!(follower.position(&thread).unwrap().0, 0, "reindex resets");
    let code = |r: Result<Vec<u8>, h7_services_api::rt::ServiceError>| r.unwrap_err().code;
    assert_eq!(
        code(unary(svc.dispatch(&admin, "reindex", &reindex("nope"))).await),
        "h7/bad_argument"
    );
    assert_eq!(
        code(unary(svc.dispatch(&admin, "reindex", &reindex("h7://other/box/thread/1"))).await),
        "h7/denied"
    );
    let not_thread = env.addr("svc/approvals").to_string();
    assert_eq!(
        code(unary(svc.dispatch(&admin, "reindex", &reindex(&not_thread))).await),
        "h7/bad_argument"
    );
    assert_eq!(follower.step().await.unwrap(), 1, "reindex re-feeds");
    let ctx = env.i1(&["search:query"]);
    assert_eq!(
        query(&svc, &ctx, find("parser", None, None))
            .await
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn query_is_scoped_to_one_thread_and_its_node() {
    let env = TestEnv::new();
    let (store, follower, svc) = setup(&env);
    let one = env.addr("thread/1");
    let two = env.addr("thread/2");
    for i in 0..25 {
        said(&store, &one, &format!("needle number {i}")).await;
    }
    said(&store, &two, "a needle in thread two").await;
    follower.appended(&one);
    follower.appended(&two);
    follower.step().await.unwrap();
    // Node-wide search is for I0 callers (see `i1_sees_only_its_own_thread`).
    let ctx = env.i0(&["search:query"]);

    let all = query(&svc, &ctx, find("needle", None, None)).await.unwrap();
    assert_eq!(all.len(), 20, "unset limit means 20");
    let zero = query(&svc, &ctx, find("needle", None, Some(0)))
        .await
        .unwrap();
    assert_eq!(zero.len(), 20, "0 means 20");
    let wide = query(&svc, &ctx, find("needle", None, Some(5000)))
        .await
        .unwrap();
    assert_eq!(wide.len(), 26, "every hit, under the cap");
    let three = query(&svc, &ctx, find("needle", None, Some(3)))
        .await
        .unwrap();
    assert_eq!(three.len(), 3);

    let only_two = query(&svc, &ctx, find("needle", Some(&two.to_string()), None))
        .await
        .unwrap();
    assert_eq!(only_two.len(), 1);
    assert_eq!(only_two[0].thread, two.to_string());
    assert_eq!(only_two[0].kind, "thread.text");
    assert!(only_two[0].score > 0.0);
    // Query text cannot widen the thread filter.
    let escape = format!("needle OR thread:\"{one}\"");
    let still_two = query(&svc, &ctx, find(&escape, Some(&two.to_string()), None))
        .await
        .unwrap();
    assert_eq!(still_two.len(), 1);
    assert!(still_two.iter().all(|h| h.thread == two.to_string()));

    assert_eq!(
        query(
            &svc,
            &ctx,
            find("needle", Some("h7://other/box/thread/1"), None)
        )
        .await
        .unwrap_err(),
        "h7/denied"
    );
    assert_eq!(
        query(&svc, &ctx, find("needle", Some("nope"), None))
            .await
            .unwrap_err(),
        "h7/bad_argument"
    );
    assert!(
        query(&svc, &ctx, find("", None, None))
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        query(&svc, &ctx, find("absent", None, None))
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn created_and_renamed_titles_are_found() {
    let env = TestEnv::new();
    let (store, follower, svc) = setup(&env);
    let thread = env.addr("thread/t1");
    let created = t::CreatedEvent {
        title: Some("Tokenizer cleanup".into()),
        backend: "claude".into(),
        ..Default::default()
    };
    append(&store, &thread, "thread.created", created.encode_to_vec()).await;
    append(
        &store,
        &thread,
        "thread.renamed",
        t::RenamedEvent {
            title: "Tokenizer rewrite".into(),
        }
        .encode_to_vec(),
    )
    .await;
    append(
        &store,
        &thread,
        "thread.tool_result",
        t::ToolResultEvent {
            id: "7".into(),
            output: "tokenizer.rs: 3 matches".into(),
            is_error: false,
            origin: None,
        }
        .encode_to_vec(),
    )
    .await;
    follower.appended(&thread);
    follower.step().await.unwrap();
    let ctx = env.i1(&["search:query"]);
    let hits = query(&svc, &ctx, find("tokenizer", None, None))
        .await
        .unwrap();
    let mut kinds: Vec<&str> = hits.iter().map(|h| h.kind.as_str()).collect();
    kinds.sort_unstable();
    assert_eq!(
        kinds,
        ["thread.created", "thread.renamed", "thread.tool_result"]
    );
    let rewrite = query(&svc, &ctx, find("rewrite", None, None))
        .await
        .unwrap();
    assert_eq!((rewrite.len(), rewrite[0].seq), (1, 2));
}

#[tokio::test(flavor = "multi_thread")]
async fn rounds_with_nothing_searchable_still_finish() {
    let env = TestEnv::new();
    let (store, follower, svc) = setup(&env);
    let thread = env.addr("thread/t1");
    append(&store, &thread, "thread.turn_started", Vec::new()).await;
    follower.appended(&thread);
    follower.step().await.unwrap();
    said(&store, &thread, "late parser").await;
    follower.appended(&thread);
    follower.step().await.unwrap();
    let ctx = env.i1(&["search:query"]);
    let hits = query(&svc, &ctx, find("parser", None, None)).await.unwrap();
    assert_eq!((hits.len(), hits[0].seq), (1, 2));
}

#[tokio::test(flavor = "multi_thread")]
async fn reindex_needs_admin_at_i0() {
    let env = TestEnv::new();
    let reindex = registry::method("search", "reindex").unwrap();
    let query = registry::method("search", "query").unwrap();
    let i1 = env.i1(&["search:admin", "search:query"]);
    assert!(
        check_requires(&reindex.requires, i1.limits(), i1.runs_as()).is_err(),
        "reindex is I0 only"
    );
    assert!(check_requires(&query.requires, i1.limits(), i1.runs_as()).is_ok());
    let i0 = env.i0(&["search:query"]);
    assert!(
        check_requires(&reindex.requires, i0.limits(), i0.runs_as()).is_err(),
        "reindex needs search:admin"
    );
    let admin = env.i0(&["search:admin"]);
    assert!(check_requires(&reindex.requires, admin.limits(), admin.runs_as()).is_ok());
    assert!(
        check_requires(&query.requires, admin.limits(), admin.runs_as()).is_err(),
        "query needs search:query"
    );
}

/// Forwards to a [`SearchSink`] under another name, so a second follower
/// re-feeds entries the first already indexed: the at-least-once replay a
/// crash between `done` and the position save causes.
struct Replay(Arc<SearchSink>);

impl FollowSink for Replay {
    fn name(&self) -> &'static str {
        "replay"
    }

    fn entries<'a>(
        &'a self,
        thread: &'a Address,
        entries: &'a [StoredEntry],
    ) -> rt::BoxFuture<'a, Result<(), FollowError>> {
        self.0.entries(thread, entries)
    }

    fn reset<'a>(&'a self, thread: &'a Address) -> rt::BoxFuture<'a, Result<(), FollowError>> {
        self.0.reset(thread)
    }

    fn done<'a>(&'a self) -> rt::BoxFuture<'a, Result<(), FollowError>> {
        self.0.done()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn replayed_rounds_do_not_double_hits() {
    let env = TestEnv::new();
    let (store, follower, svc) = setup(&env);
    let thread = env.addr("thread/t1");
    for i in 0..25 {
        said(&store, &thread, &format!("needle number {i}")).await;
    }
    follower.appended(&thread);
    assert_eq!(follower.step().await.unwrap(), 25);
    let replay = Follower::new(
        env.node.clone(),
        store.clone(),
        Arc::new(Replay(SearchSink::new(store.clone()))),
    );
    replay.appended(&thread);
    assert_eq!(
        replay.step().await.unwrap(),
        25,
        "every entry indexed again"
    );
    let ctx = env.i1(&["search:query"]);
    let seqs = |hits: &[s::Hit]| {
        let mut seqs: Vec<u64> = hits.iter().map(|h| h.seq).collect();
        seqs.sort_unstable();
        seqs
    };
    let all = query(&svc, &ctx, find("needle", None, Some(200)))
        .await
        .unwrap();
    assert_eq!(seqs(&all), (1..=25).collect::<Vec<u64>>());
    let some = query(&svc, &ctx, find("needle", None, None)).await.unwrap();
    let mut distinct = seqs(&some);
    distinct.dedup();
    assert_eq!(distinct.len(), 20, "the limit counts distinct hits");
    let one = query(
        &svc,
        &ctx,
        find("needle", Some(&thread.to_string()), Some(200)),
    )
    .await
    .unwrap();
    assert_eq!(one.len(), 25);
}

#[tokio::test(flavor = "multi_thread")]
async fn i1_sees_only_its_own_thread() {
    let env = TestEnv::new();
    let (store, follower, svc) = setup(&env);
    let own = env.addr("thread/t1");
    let child = env.addr("thread/t1/agent/2");
    let other = env.addr("thread/2");
    said(&store, &own, "a needle here").await;
    said(&store, &child, "a needle in the agent").await;
    for i in 0..30 {
        said(&store, &other, &format!("needle needle needle {i}")).await;
    }
    for t in [&own, &child, &other] {
        follower.appended(t);
    }
    follower.step().await.unwrap();
    let threads = |hits: &[s::Hit]| {
        let mut threads: Vec<String> = hits.iter().map(|h| h.thread.clone()).collect();
        threads.sort_unstable();
        threads
    };
    let mine = [own.to_string(), child.to_string()];

    let i1 = env.i1(&["search:query"]);
    let hits = query(&svc, &i1, find("needle", None, Some(200)))
        .await
        .unwrap();
    assert_eq!(threads(&hits), mine, "no hits from thread/2");
    // Other threads' hits do not use up the limit.
    let two = query(&svc, &i1, find("needle", None, Some(2)))
        .await
        .unwrap();
    assert_eq!(threads(&two), mine);
    assert_eq!(
        query(&svc, &i1, find("needle", Some(&other.to_string()), None))
            .await
            .unwrap_err(),
        "h7/denied"
    );
    let in_child = query(&svc, &i1, find("needle", Some(&child.to_string()), None))
        .await
        .unwrap();
    assert_eq!(threads(&in_child), [child.to_string()]);

    // An agent of thread/t1 searches all of thread/t1.
    let agent = env.ctx(
        "thread/t1/agent/2",
        env.limits(Level::I1, &["search:query"], false),
    );
    let hits = query(&svc, &agent, find("needle", None, Some(200)))
        .await
        .unwrap();
    assert_eq!(threads(&hits), mine);

    let i0 = env.i0(&["search:query"]);
    let hits = query(&svc, &i0, find("needle", None, Some(200)))
        .await
        .unwrap();
    assert_eq!(hits.len(), 32, "I0 searches the whole node");
}
