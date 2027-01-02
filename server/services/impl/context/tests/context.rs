#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use h7_services_api::errors::ContextError;
use h7_services_api::pb::context as c;
use h7_services_api::pb::intents::AskChoice;
use h7_services_api::rt;
use h7_services_host::testing::{TestEnv, unary};
use h7_services_host::{CallCtx, Hosted};
use h7_svc_context::{Context, MAX_TEXT, Providers};
use prost::Message;

const THREAD: &str = "h7://you/laptop/thread/t1";

/// Two plugins that provide a source each: `jira.tickets` answers, and
/// `slow.docs` times out.
struct Two;

fn source(plugin: &str, name: &str) -> c::ContextSource {
    c::ContextSource {
        id: format!("{plugin}.{name}"),
        plugin: plugin.to_owned(),
        name: name.to_owned(),
        doc: format!("{name} of {plugin}"),
        model_doc: format!("search {name}"),
        kinds: vec!["text".to_owned()],
    }
}

impl Providers for Two {
    fn sources(&self) -> Vec<c::ContextSource> {
        vec![source("slow", "docs"), source("jira", "tickets")]
    }

    fn search<'a>(
        &'a self,
        source: &'a c::ContextSource,
        query: &'a str,
        limit: u32,
        thread: &'a str,
    ) -> rt::BoxFuture<'a, Result<Vec<AskChoice>, ContextError>> {
        Box::pin(async move {
            if source.plugin == "slow" {
                return Err(ContextError::ContextTimeout {
                    name: source.id.clone(),
                    ms: 1_000,
                });
            }
            assert_eq!(thread, THREAD);
            // More than asked: the service holds it to the limit.
            Ok((0..limit + 5)
                .map(|n| AskChoice {
                    id: format!("T-{n}"),
                    label: format!("{query} {n}"),
                    ..AskChoice::default()
                })
                .collect())
        })
    }

    fn fetch<'a>(
        &'a self,
        source: &'a c::ContextSource,
        id: &'a str,
        _thread: &'a str,
    ) -> rt::BoxFuture<'a, Result<c::ContextItem, ContextError>> {
        Box::pin(async move {
            Ok(c::ContextItem {
                source: source.id.clone(),
                id: id.to_owned(),
                kind: "text".to_owned(),
                title: id.to_owned(),
                text: "x".repeat(MAX_TEXT + 10),
                truncated: false,
            })
        })
    }
}

fn service() -> Context {
    let svc = Context::new();
    svc.set(Some(Arc::new(Two)));
    svc
}

fn reader(env: &TestEnv) -> CallCtx {
    env.i0(&["context:read"])
}

async fn call<R: Message + Default>(
    svc: &Context,
    ctx: &CallCtx,
    method: &str,
    req: impl Message,
) -> Result<R, String> {
    unary(svc.dispatch(ctx, method, &req.encode_to_vec()))
        .await
        .map(|b| R::decode(b.as_slice()).unwrap())
        .map_err(|e| e.code)
}

#[tokio::test]
async fn two_providers_are_listed_together_by_id() {
    let env = TestEnv::new();
    let svc = service();
    let r: c::SourcesReply = call(
        &svc,
        &reader(&env),
        "sources",
        c::SourcesRequest {
            thread: THREAD.into(),
        },
    )
    .await
    .unwrap();
    let ids: Vec<&str> = r.sources.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, ["jira.tickets", "slow.docs"]);
    assert_eq!(r.sources[0].model_doc, "search tickets");
}

#[tokio::test]
async fn a_search_is_held_to_its_limit_and_at_most_50() {
    let env = TestEnv::new();
    let svc = service();
    let search = |source: &str, limit: Option<u32>| c::SearchRequest {
        thread: THREAD.into(),
        source: source.into(),
        query: "login".into(),
        limit,
    };
    let r: c::SearchReply = call(&svc, &reader(&env), "search", search("tickets", Some(3)))
        .await
        .unwrap();
    let ids: Vec<&str> = r.choices.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, ["T-0", "T-1", "T-2"]);
    assert_eq!(r.choices[0].label, "login 0");
    let r: c::SearchReply = call(
        &svc,
        &reader(&env),
        "search",
        search("jira.tickets", Some(500)),
    )
    .await
    .unwrap();
    assert_eq!(r.choices.len(), 50);
    let r: c::SearchReply = call(&svc, &reader(&env), "search", search("tickets", None))
        .await
        .unwrap();
    assert_eq!(r.choices.len(), 50);
}

#[tokio::test]
async fn an_unknown_source_and_a_slow_one_fail_with_their_codes() {
    let env = TestEnv::new();
    let svc = service();
    let search = |source: &str| c::SearchRequest {
        thread: THREAD.into(),
        source: source.into(),
        query: String::new(),
        limit: None,
    };
    let err = call::<c::SearchReply>(&svc, &reader(&env), "search", search("nope"))
        .await
        .unwrap_err();
    assert_eq!(err, "h7/context_unknown_source");
    let err = call::<c::SearchReply>(&svc, &reader(&env), "search", search("docs"))
        .await
        .unwrap_err();
    assert_eq!(err, "h7/context_timeout");
}

#[tokio::test]
async fn a_fetched_item_is_cut_at_64_kb() {
    let env = TestEnv::new();
    let svc = service();
    let r: c::FetchReply = call(
        &svc,
        &reader(&env),
        "fetch",
        c::FetchRequest {
            thread: THREAD.into(),
            source: "tickets".into(),
            id: "T-1".into(),
        },
    )
    .await
    .unwrap();
    let item = r.item.unwrap();
    assert_eq!(item.source, "jira.tickets");
    assert_eq!(item.text.len(), MAX_TEXT);
    assert!(item.truncated);
}

#[tokio::test]
async fn a_thread_that_is_not_an_address_is_refused() {
    let env = TestEnv::new();
    let svc = service();
    let err = call::<c::SourcesReply>(
        &svc,
        &reader(&env),
        "sources",
        c::SourcesRequest {
            thread: "not an address".into(),
        },
    )
    .await
    .unwrap_err();
    assert_eq!(err, "h7/bad_argument");
}

#[tokio::test]
async fn with_no_plugin_host_there_are_no_sources() {
    let env = TestEnv::new();
    let svc = Context::new();
    let r: c::SourcesReply = call(
        &svc,
        &reader(&env),
        "sources",
        c::SourcesRequest {
            thread: THREAD.into(),
        },
    )
    .await
    .unwrap();
    assert!(r.sources.is_empty());
    let err = call::<c::SearchReply>(
        &svc,
        &reader(&env),
        "search",
        c::SearchRequest {
            thread: THREAD.into(),
            source: "tickets".into(),
            query: String::new(),
            limit: None,
        },
    )
    .await
    .unwrap_err();
    assert_eq!(err, "h7/context_unknown_source");
}
