#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Plan 8 Task 16: the client protocol over h7-services-api's framing,
//! the remotes helpers and the Warden classifier.

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use h7_gateway::codec::{
    GatewayClassify, Inbound, MAX_OPEN_MARKS, Open, batch_to_pb, busy_of, close, decode_call,
    decode_open, decode_remote_event, encode, failure, failure_of, item, log_to_pb, mark_from_pb,
    mark_to_pb, pb, remote_event, reply, server_only_kinds, service_error, summary_to_pb,
};
use h7_gateway::kinds::node_types;
use h7_gateway::logsub::LogPage;
use h7_gateway::rate::Rate;
use h7_gateway::remotes::{
    RemoteCtx, RemoteService, RemoteServices, from_client, limits, rate_of, remote_id, to_client,
};
use h7_gateway::treesub::TreeBatch;
use h7_gateway::{GatewayConfig, GatewayError};
use h7_identity::{ALL_LEVELS, Fingerprint, Limits, Tools, VerifiedGrant};
use h7_kernel::{Address, Envelope, Hash, Kind};
use h7_services_api::registry;
use h7_services_api::rt::{self, Coalesce, RemoteKind};
use h7_statetree::Value;
use h7_statetree::image::{Mark, Src};
use h7_statetree::summary::Summary;
use h7_statetree::tree::Change;
use h7_warden::{Action, Classify};
use prost::Message;

use pb::common as c;
use pb::gateway as g;

fn a(s: &str) -> Address {
    s.parse().unwrap()
}

const CLIENT: &str = "h7://you/laptop/client/tui-1";
const GATEWAY: &str = "h7://you/laptop/gateway/main";

fn cfg() -> GatewayConfig {
    GatewayConfig::new(&a("h7://you/laptop")).unwrap()
}

fn method(name: &str, args: impl Message) -> Bytes {
    encode(&c::Call {
        target: Some(c::call::Target::Method(name.into())),
        args: args.encode_to_vec(),
    })
}

fn remote_call(name: &str, args: Vec<u8>) -> Bytes {
    encode(&c::Call {
        target: Some(c::call::Target::Remote(name.into())),
        args,
    })
}

#[test]
fn remotes_come_from_the_generated_registry() {
    let answer = registry::remote("gateway", "answer_prompt").unwrap();
    assert_eq!(
        (answer.kind, answer.requires.tool),
        (RemoteKind::Function, "prompt:answer")
    );
    assert_eq!(
        rate_of(answer),
        Rate {
            count: 20,
            per_secs: 1
        }
    );
    assert!(from_client(answer) && !to_client(answer));
    let presence = registry::remote("gateway", "presence").unwrap();
    assert_eq!(
        (presence.kind, presence.coalesce, presence.requires.tool),
        (
            RemoteKind::Unreliable,
            Some(Coalesce::Latest),
            "gateway:presence"
        )
    );
    assert!(from_client(presence) && !to_client(presence));
    assert_eq!(remote_id(presence), "gateway.presence");
    assert!(
        limits()
            .iter()
            .any(|l| l.remote == "gateway.presence" && l.count == 10 && l.per_secs == 1)
    );
    assert_eq!(limits().len(), registry::REMOTES.len());
    assert!(!server_only_kinds().contains(&"tree.prompt_open"));
    assert!(
        server_only_kinds().iter().all(|k| k.contains('.')),
        "log kinds are <key>.<event>"
    );
}

#[test]
fn opens_decode_with_short_patterns_and_clamped_rates() {
    let me = a(CLIENT);
    let tree = g::TreeRequest {
        pattern: "thread/42/**".into(),
        rules: 3,
        marks: vec![mark_to_pb(
            &a("h7://you/laptop/thread/42"),
            &Mark {
                seq: 5,
                hash: Hash([5; 32]),
            },
        )],
        resume: true,
    };
    match decode_open(&method("tree", tree), &me, &cfg()).unwrap() {
        Open::Tree(t) => {
            assert_eq!(t.pattern.to_string(), "h7://you/laptop/thread/42/**");
            assert_eq!(
                t.marks,
                vec![(
                    a("h7://you/laptop/thread/42"),
                    Mark {
                        seq: 5,
                        hash: Hash([5; 32])
                    }
                )]
            );
            assert!(t.resume);
            assert_eq!(t.rules, 3);
        }
        other => panic!("{other:?}"),
    }
    let fast = method(
        "summary",
        g::SummaryRequest {
            pattern: "**".into(),
            every_ms: 10,
        },
    );
    assert!(
        matches!(decode_open(&fast, &me, &cfg()).unwrap(), Open::Summary { every, .. } if every == Duration::from_millis(100))
    );
    let dflt = method(
        "summary",
        g::SummaryRequest {
            pattern: "**".into(),
            every_ms: 0,
        },
    );
    assert!(
        matches!(decode_open(&dflt, &me, &cfg()).unwrap(), Open::Summary { every, .. } if every == Duration::from_millis(250))
    );
    let log = method(
        "log",
        g::LogRequest {
            thread: "h7://you/laptop/thread/1".into(),
            from: None,
        },
    );
    assert!(matches!(
        decode_open(&log, &me, &cfg()).unwrap(),
        Open::Log { from: None, .. }
    ));
    let from = method(
        "log",
        g::LogRequest {
            thread: "h7://you/laptop/thread/1".into(),
            from: Some(mark_to_pb(
                &a("h7://you/laptop/thread/1"),
                &Mark {
                    seq: 9,
                    hash: Hash([9; 32]),
                },
            )),
        },
    );
    assert!(
        matches!(decode_open(&from, &me, &cfg()).unwrap(), Open::Log { from: Some(m), .. } if m.seq == 9)
    );
    let attach = method(
        "attach",
        g::AttachRequest {
            name: "tui".into(),
            client_version: "0.6.0".into(),
        },
    );
    assert!(
        matches!(decode_open(&attach, &me, &cfg()).unwrap(), Open::Attach(r) if r.name == "tui")
    );
}

#[test]
fn bad_opens_are_bad_requests() {
    let me = a(CLIENT);
    let bad_hash = method(
        "log",
        g::LogRequest {
            thread: "h7://you/laptop/thread/1".into(),
            from: Some(g::Mark {
                thread: "h7://you/laptop/thread/1".into(),
                seq: 1,
                hash: vec![1, 2],
            }),
        },
    );
    let other_thread = method(
        "log",
        g::LogRequest {
            thread: "h7://you/laptop/thread/1".into(),
            from: Some(g::Mark {
                thread: "h7://you/laptop/thread/2".into(),
                seq: 1,
                hash: vec![0; 32],
            }),
        },
    );
    let unknown = method("nope", g::AttachRequest::default());
    let mark = g::Mark {
        thread: "h7://you/laptop/thread/1".into(),
        seq: 1,
        hash: vec![0; 32],
    };
    let too_many_marks = method(
        "tree",
        g::TreeRequest {
            pattern: "thread/1/**".into(),
            marks: vec![mark.clone(); MAX_OPEN_MARKS + 1],
            ..Default::default()
        },
    );
    let most_marks = method(
        "tree",
        g::TreeRequest {
            pattern: "thread/1/**".into(),
            marks: vec![mark; MAX_OPEN_MARKS],
            ..Default::default()
        },
    );
    assert!(matches!(
        decode_open(&most_marks, &me, &cfg()).unwrap(),
        Open::Tree(t) if t.marks.len() == MAX_OPEN_MARKS
    ));
    let a_remote = remote_call("presence", vec![]);
    for b in [
        bad_hash,
        other_thread,
        unknown,
        too_many_marks,
        a_remote,
        Bytes::from_static(&[0xff, 0xff, 0xff]),
    ] {
        assert_eq!(
            decode_open(&b, &me, &cfg()).unwrap_err().code(),
            "h7/gateway_bad_request"
        );
    }
    assert!(
        mark_from_pb(&g::Mark {
            thread: "nope".into(),
            seq: 1,
            hash: vec![0; 32]
        })
        .is_err()
    );
}

#[test]
fn calls_and_events_name_qualified_remotes() {
    match decode_call(&remote_call("answer_prompt", vec![1])).unwrap() {
        Inbound::Remote { info, args } => assert_eq!(
            (info.service, info.remote, args.as_ref()),
            ("gateway", "answer_prompt", &[1u8][..])
        ),
        other => panic!("{other:?}"),
    }
    assert!(matches!(
        decode_call(&remote_call("gateway.answer_prompt", vec![])).unwrap(),
        Inbound::Remote { .. }
    ));
    assert!(
        matches!(decode_call(&method("grant", g::GrantRequest {})).unwrap(), Inbound::Method { method, .. } if method == "grant")
    );
    assert_eq!(
        decode_call(&remote_call("gateway.nope", vec![]))
            .unwrap_err()
            .code(),
        "h7/gateway_unknown_remote"
    );
    let ev = encode(&c::Event {
        name: Some(c::event::Name::Remote("gateway.presence".into())),
        body: vec![7],
    });
    let (info, body) = decode_remote_event(&ev).unwrap();
    assert_eq!((info.remote, body.as_ref()), ("presence", &[7u8][..]));
}

#[test]
fn batches_carry_field_numbers_values_sources_removals_and_marks() {
    let types = node_types().unwrap();
    let t1 = a("h7://you/laptop/thread/1");
    let b = TreeBatch {
        full: true,
        reset_ephemeral: false,
        resets: vec![a("h7://you/laptop/thread/2")],
        changes: vec![
            Change::Set {
                addr: t1.clone(),
                ty: "Thread",
                prop: "tokens",
                value: Value::U64(7),
                ver: 1,
                src: Some(Src {
                    thread: t1.clone(),
                    seq: 3,
                }),
            },
            Change::Set {
                addr: t1.clone(),
                ty: "Thread",
                prop: "title",
                value: Value::Null,
                ver: 2,
                src: None,
            },
            Change::Removed {
                addr: a("h7://you/laptop/thread/1/agent/2"),
                ty: "Agent",
                ver: 3,
                src: None,
            },
        ],
        marks: vec![(
            t1.clone(),
            Mark {
                seq: 3,
                hash: Hash([3; 32]),
            },
        )],
        live: true,
    };
    let p = batch_to_pb(&b, &types);
    assert!(p.full && p.live && !p.reset_ephemeral);
    assert_eq!(p.resets, vec!["h7://you/laptop/thread/2".to_string()]);
    let set = p.deltas[0].set.as_ref().unwrap();
    let tokens_n = types.for_name("Thread").unwrap().prop("tokens").unwrap().n;
    assert_eq!(
        (set.prop, set.src_thread.as_deref(), set.src_seq),
        (tokens_n, Some("h7://you/laptop/thread/1"), 3)
    );
    assert_eq!(set.value.as_ref().unwrap().uint, Some(7));
    assert!(
        p.deltas[1].set.as_ref().unwrap().value.is_none(),
        "null clears"
    );
    assert_eq!(p.deltas[2].removed.as_ref().unwrap().node_type, "Agent");
    assert_eq!(p.marks[0].seq, 3);
    assert_eq!(p.marks[0].hash, vec![3; 32]);
}

#[test]
fn busy_replies_say_how_long_to_wait() {
    let e = GatewayError::Busy {
        retry_after: Duration::from_millis(40),
    };
    let err = service_error(&e);
    assert_eq!(err.code, "h7/busy");
    assert!(!err.next.is_empty());
    assert_eq!(
        busy_of(&err.code, &err.details),
        Some(Duration::from_millis(40))
    );
    assert_eq!(busy_of("h7/gateway_bad_request", &err.details), None);
    let r = reply(Err(&e));
    assert!(matches!(r.result, Some(c::reply::Result::Error(ref x)) if x.code == "h7/busy"));
    let ok = reply(Ok(vec![1, 2]));
    assert!(matches!(ok.result, Some(c::reply::Result::Ok(ref b)) if b == &vec![1u8, 2]));
}

#[test]
fn every_code_a_client_can_see_is_declared_or_built_in() {
    let sent = [
        GatewayError::UnknownRemote("x".into()),
        GatewayError::WrongDirection("x".into()),
        GatewayError::NoHandler("x".into()),
        GatewayError::NotGranted("x".into()),
        GatewayError::Busy {
            retry_after: Duration::from_millis(1),
        },
        GatewayError::TooManySubs(1),
        GatewayError::AlreadyAttached,
        GatewayError::NotAttached,
        GatewayError::PromptAnswered,
        GatewayError::PromptExpired,
        GatewayError::PromptUnknown("x".into()),
        // Decode failures, warden refusals with no code to forward and
        // broken sessions all reach clients too (review I1).
        GatewayError::BadRequest("x".into()),
        GatewayError::Refused {
            code: GatewayError::CODES[14],
            message: "x".into(),
        },
        GatewayError::SessionFailed("x".into()),
    ];
    for e in sent {
        assert!(
            registry::error(e.code()).is_some(),
            "{} is not in the schema",
            e.code()
        );
    }
}

#[test]
fn calls_and_opens_to_the_gateway_are_tool_use() {
    let cl = GatewayClassify::new(a(GATEWAY));
    let env = |kind: Kind, to: &str, payload: Bytes| Envelope::new(kind, a(CLIENT), a(to), payload);
    let answer = env(Kind::Call, GATEWAY, remote_call("answer_prompt", vec![]));
    assert!(matches!(cl.action(&answer), Action::Tool { name, .. } if name == "prompt:answer"));
    let attach = env(
        Kind::StreamOpen,
        GATEWAY,
        method("attach", g::AttachRequest::default()),
    );
    assert!(matches!(cl.action(&attach), Action::Tool { name, .. } if name == "gateway:attach"));
    let tree = env(
        Kind::StreamOpen,
        GATEWAY,
        method("tree", g::TreeRequest::default()),
    );
    assert!(matches!(cl.action(&tree), Action::Tool { name, .. } if name == "gateway:read"));
    // An address within the gateway is the gateway too: the gateway
    // delivers it, so it must not skip the tool check (review C1).
    let below = "h7://you/laptop/gateway/main/session/x";
    let tree_below = env(
        Kind::StreamOpen,
        below,
        method("tree", g::TreeRequest::default()),
    );
    assert!(matches!(cl.action(&tree_below), Action::Tool { name, .. } if name == "gateway:read"));
    let attach_below = env(
        Kind::StreamOpen,
        below,
        method("attach", g::AttachRequest::default()),
    );
    assert!(
        matches!(cl.action(&attach_below), Action::Tool { name, .. } if name == "gateway:attach")
    );
    let answer_below = env(Kind::Call, below, remote_call("answer_prompt", vec![]));
    assert!(
        matches!(cl.action(&answer_below), Action::Tool { name, .. } if name == "prompt:answer")
    );
    // Another node's gateway is not this one.
    assert!(matches!(
        cl.action(&env(
            Kind::StreamOpen,
            "h7://you/desk/gateway/main",
            method("tree", g::TreeRequest::default())
        )),
        Action::Call
    ));
    assert!(matches!(
        cl.action(&env(
            Kind::Call,
            GATEWAY,
            remote_call("gateway.nope", vec![])
        )),
        Action::Call
    ));
    assert!(matches!(
        cl.action(&env(Kind::Call, GATEWAY, Bytes::from_static(&[0xff; 3]))),
        Action::Call
    ));
    assert!(matches!(
        cl.action(&env(
            Kind::Call,
            "h7://you/laptop/svc/files",
            remote_call("answer_prompt", vec![])
        )),
        Action::Call
    ));
    assert!(matches!(
        cl.action(&env(
            Kind::StreamChunk,
            GATEWAY,
            remote_call("answer_prompt", vec![])
        )),
        Action::Call
    ));
}

/// A fake gateway service behind the generated `GatewayRemotes` trait.
struct Fake;

impl h7_services_api::gateway::GatewayRemotes<RemoteCtx> for Fake {
    fn answer_prompt<'a>(
        &'a self,
        _ctx: &'a RemoteCtx,
        args: g::AnswerPromptRemote,
    ) -> rt::BoxFuture<'a, Result<g::AnswerPromptRemoteReply, rt::ServiceError>> {
        Box::pin(async move {
            Ok(g::AnswerPromptRemoteReply {
                won: args.answer == "yes",
            })
        })
    }

    fn presence<'a>(
        &'a self,
        _ctx: &'a RemoteCtx,
        _args: g::PresenceRemote,
    ) -> rt::BoxFuture<'a, ()> {
        Box::pin(async {})
    }
}

impl RemoteService for Fake {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a RemoteCtx,
        remote: &str,
        args: &[u8],
    ) -> Result<rt::Dispatched<'a>, rt::ServiceError> {
        h7_services_api::gateway::dispatch_remote(self, ctx, remote, args)
    }
}

fn ctx() -> RemoteCtx {
    RemoteCtx {
        client: a(CLIENT),
        grant: Arc::new(VerifiedGrant {
            issuer: Fingerprint([0; 32]),
            effective: Limits {
                owner: "you".into(),
                tools: Tools::All,
                workspace: None,
                token_budget: None,
                wall_budget_ms: None,
                concurrency: None,
                isolation: ALL_LEVELS[0],
                expires_at: u64::MAX,
            },
            chain: vec![],
        }),
        cause: None,
    }
}

#[tokio::test]
async fn remote_services_answer_through_the_generated_dispatch() {
    let mut services = RemoteServices::new();
    services.add("gateway", Arc::new(Fake));
    assert!(services.get("nope").is_none());
    let svc = services.get("gateway").unwrap();
    let ctx = ctx();
    let args = g::AnswerPromptRemote {
        prompt: "h7://you/laptop/thread/1/prompt/1".into(),
        answer: "yes".into(),
    }
    .encode_to_vec();
    match svc.dispatch(&ctx, "answer_prompt", &args).unwrap() {
        rt::Dispatched::Unary(fut) => {
            let bytes = fut.await.unwrap();
            assert!(
                g::AnswerPromptRemoteReply::decode(bytes.as_slice())
                    .unwrap()
                    .won
            );
        }
        _ => panic!("a function answers once"),
    }
    let presence = g::PresenceRemote::default().encode_to_vec();
    assert!(matches!(
        svc.dispatch(&ctx, "presence", &presence).unwrap(),
        rt::Dispatched::OneWay(_)
    ));
    match svc.dispatch(&ctx, "nope", &[]) {
        Err(e) => assert_eq!(e.code, "h7/unknown_method"),
        Ok(_) => panic!("no remote nope"),
    }
}

#[test]
fn an_in_stream_refusal_carries_its_problem() {
    let busy = GatewayError::Busy {
        retry_after: Duration::from_millis(40),
    };
    let p = failure(&busy).problem.expect("a failure carries problem");
    assert_eq!(
        (p.code.as_str(), p.from.as_str(), p.retry_after_ms),
        ("h7/busy", "server", Some(40))
    );
    // A renamed code: the old name in `code`, the new in `problem.code`.
    let f = failure_of(rt::ServiceError::new(
        "h7/backend_limited",
        "the plan limit is hit",
        "",
    ));
    assert_eq!(f.code, "h7/limited");
    let p = f.problem.expect("a failure carries problem");
    assert_eq!(
        (p.code.as_str(), p.from.as_str()),
        ("h7/backend_limited", "server")
    );
    assert_eq!(f.next, p.next, "the old next is the envelope's");
}

#[test]
fn stream_frames_wrap_server_events() {
    let mut by_status = std::collections::BTreeMap::new();
    by_status.insert("running".to_string(), 2);
    by_status.insert("done".to_string(), 1);
    let mut by_type = std::collections::BTreeMap::new();
    by_type.insert("Thread".to_string(), 3);
    let s = Summary {
        nodes: 3,
        by_type,
        by_status,
        tokens: 99,
        phases_done: 1,
        phases_total: 4,
    };
    let up = summary_to_pb(&s);
    assert_eq!(
        up.statuses
            .iter()
            .map(|c| (c.name.as_str(), c.count))
            .collect::<Vec<_>>(),
        vec![("done", 1), ("running", 2)]
    );
    assert_eq!(
        (up.types[0].name.as_str(), up.types[0].count),
        ("Thread", 3)
    );
    assert_eq!(
        (up.nodes, up.tokens, up.phases_done, up.phases_total),
        (3, 99, 1, 4)
    );

    let ev = g::ServerEvent {
        summary: Some(up),
        ..Default::default()
    };
    match item(ev.clone()).result {
        Some(c::reply::Result::Ok(bytes)) => {
            assert_eq!(g::ServerEvent::decode(bytes.as_slice()).unwrap(), ev);
        }
        other => panic!("{other:?}"),
    }
    assert!(close(None).error.is_none());
    let busy = GatewayError::Busy {
        retry_after: Duration::from_millis(40),
    };
    assert_eq!(close(Some(&busy)).error.unwrap().code, "h7/busy");
    let f = failure(&busy);
    assert_eq!((f.code.as_str(), f.retry_after_ms), ("h7/busy", 40));
    assert!(!f.next.is_empty());
    assert_eq!(failure(&GatewayError::NotAttached).retry_after_ms, 0);

    let presence = registry::remote("gateway", "presence").unwrap();
    let out = remote_event(presence, vec![4]);
    assert_eq!(
        (out.name, out.body),
        (
            Some(c::event::Name::Remote("gateway.presence".into())),
            vec![4]
        )
    );

    let t1 = a("h7://you/laptop/thread/1");
    let page = LogPage {
        thread: t1.clone(),
        entries: vec![Bytes::from_static(b"one"), Bytes::from_static(b"two")],
        head: Mark {
            seq: 2,
            hash: Hash([2; 32]),
        },
        reset: true,
        live: false,
    };
    let lb = log_to_pb(&page);
    assert_eq!(lb.thread, "h7://you/laptop/thread/1");
    assert_eq!(lb.entries, vec![b"one".to_vec(), b"two".to_vec()]);
    assert_eq!(
        mark_from_pb(&lb.head.unwrap()).unwrap(),
        (
            t1,
            Mark {
                seq: 2,
                hash: Hash([2; 32])
            }
        )
    );
    assert!(lb.reset && !lb.live);
}
