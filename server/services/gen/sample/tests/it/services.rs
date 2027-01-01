#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::future::poll_fn;
use std::pin::Pin;
use std::task::{Context, Poll};

use futures_core::Stream;
use h7_services_gen_sample::errors::SampleError;
use h7_services_gen_sample::sample::{self, SampleRemotes, SampleService};
use h7_services_gen_sample::{pb, registry, rt};
use prost::Message;

struct Ctx {
    caller: String,
}

struct Impl;

struct Items(std::vec::IntoIter<pb::sample::WatchReply>);

impl Stream for Items {
    type Item = Result<pb::sample::WatchReply, SampleError>;

    fn poll_next(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Poll::Ready(self.0.next().map(Ok))
    }
}

impl SampleService<Ctx> for Impl {
    fn get<'a>(
        &'a self,
        ctx: &'a Ctx,
        req: pb::sample::GetRequest,
    ) -> rt::BoxFuture<'a, Result<pb::sample::GetReply, SampleError>> {
        Box::pin(async move {
            if req.id == "missing" {
                return Err(SampleError::SampleMissing { id: req.id });
            }
            Ok(pb::sample::GetReply {
                item: Some(pb::sample::Item {
                    id: req.id,
                    note: Some(ctx.caller.clone()),
                    ..Default::default()
                }),
            })
        })
    }

    fn rename<'a>(
        &'a self,
        _ctx: &'a Ctx,
        _req: pb::sample::RenameRequest,
    ) -> rt::BoxFuture<'a, Result<pb::sample::RenameReply, SampleError>> {
        Box::pin(async { Err(SampleError::Conflict) })
    }

    fn set_key<'a>(
        &'a self,
        _ctx: &'a Ctx,
        _req: pb::sample::SetKeyRequest,
    ) -> rt::BoxFuture<'a, Result<pb::sample::SetKeyReply, SampleError>> {
        Box::pin(async { Ok(pb::sample::SetKeyReply {}) })
    }

    fn watch<'a>(
        &'a self,
        _ctx: &'a Ctx,
        req: pb::sample::WatchRequest,
    ) -> rt::BoxStream<'a, Result<pb::sample::WatchReply, SampleError>> {
        let prefix = req.prefix.unwrap_or_default();
        let items: Vec<_> = ["a", "b"]
            .iter()
            .map(|id| pb::sample::WatchReply {
                item: Some(pb::sample::Item {
                    id: format!("{prefix}{id}"),
                    ..Default::default()
                }),
            })
            .collect();
        Box::pin(Items(items.into_iter()))
    }
}

impl SampleRemotes<Ctx> for Impl {
    fn measure<'a>(
        &'a self,
        _ctx: &'a Ctx,
        args: pb::sample::MeasureRemote,
    ) -> rt::BoxFuture<'a, Result<pb::sample::MeasureRemoteReply, rt::ServiceError>> {
        Box::pin(async move {
            Ok(pb::sample::MeasureRemoteReply {
                width: args.text.len() as u32,
            })
        })
    }

    fn ping<'a>(&'a self, _ctx: &'a Ctx, _args: pb::sample::PingRemote) -> rt::BoxFuture<'a, ()> {
        Box::pin(async {})
    }

    fn typing<'a>(
        &'a self,
        _ctx: &'a Ctx,
        _args: pb::sample::TypingRemote,
    ) -> rt::BoxFuture<'a, ()> {
        Box::pin(async {})
    }
}

fn ctx() -> Ctx {
    Ctx {
        caller: "h7://you/laptop/client/tui-1".to_string(),
    }
}

async fn unary(method: &str, payload: &[u8]) -> Result<Vec<u8>, rt::ServiceError> {
    let c = ctx();
    match sample::dispatch(&Impl, &c, method, payload)? {
        rt::Dispatched::Unary(f) => f.await,
        rt::Dispatched::Stream(_) | rt::Dispatched::OneWay(_) => panic!("{method} is not unary"),
    }
}

#[tokio::test]
async fn get_round_trips_through_dispatch() {
    let reply = unary(
        "get",
        &pb::sample::GetRequest { id: "a".into() }.encode_to_vec(),
    )
    .await
    .unwrap();
    let item = pb::sample::GetReply::decode(&reply[..])
        .unwrap()
        .item
        .unwrap();
    assert_eq!(item.id, "a");
    assert_eq!(item.note.as_deref(), Some("h7://you/laptop/client/tui-1"));
}

#[tokio::test]
async fn typed_errors_travel_with_code_message_next_and_details() {
    let e = unary(
        "get",
        &pb::sample::GetRequest {
            id: "missing".into(),
        }
        .encode_to_vec(),
    )
    .await
    .unwrap_err();
    assert_eq!(
        (e.code.as_str(), e.message.as_str(), e.next.as_str()),
        (
            "h7/sample_missing",
            "no item missing",
            "list items with Sample:Watch"
        )
    );
    assert_eq!(
        pb::sample::SampleMissingDetails::decode(&e.details[..])
            .unwrap()
            .id,
        "missing"
    );
    assert_eq!(e.fields, [("id".to_string(), "missing".to_string())]);
    // The field values do not travel on their own.
    let wire: pb::common::ServiceError = e.clone().into();
    let sent = rt::ServiceError {
        fields: Vec::new(),
        ..e
    };
    assert_eq!(rt::ServiceError::from(wire), sent);
    assert_eq!(unary("rename", &[]).await.unwrap_err().code, "h7/conflict");
}

#[tokio::test]
async fn unknown_methods_and_bad_payloads_are_coded() {
    assert_eq!(
        unary("nope", &[]).await.unwrap_err().code,
        "h7/unknown_method"
    );
    assert_eq!(
        unary("get", &[0xff, 0xff, 0xff]).await.unwrap_err().code,
        "h7/bad_request"
    );
}

#[tokio::test]
async fn streams_encode_each_reply() {
    let c = ctx();
    let req = pb::sample::WatchRequest {
        prefix: Some("x".into()),
    }
    .encode_to_vec();
    let rt::Dispatched::Stream(mut s) = sample::dispatch(&Impl, &c, "watch", &req).unwrap() else {
        panic!("watch is a stream");
    };
    let mut ids = Vec::new();
    while let Some(item) = poll_fn(|cx| s.as_mut().poll_next(cx)).await {
        ids.push(
            pb::sample::WatchReply::decode(&item.unwrap()[..])
                .unwrap()
                .item
                .unwrap()
                .id,
        );
    }
    assert_eq!(ids, ["xa", "xb"]);
}

#[test]
fn miette_reports_the_code() {
    let e = SampleError::SampleMissing { id: "a".into() };
    assert_eq!(
        miette::Diagnostic::code(&e).unwrap().to_string(),
        "h7/sample_missing"
    );
    assert_eq!(e.code(), "h7/sample_missing");
    assert_eq!(e.to_string(), "no item a");
    let caused = e.with_cause("the store has no row a");
    assert_eq!(caused.code(), "h7/sample_missing");
    let wire = rt::ServiceError::from(caused);
    assert_eq!(
        (wire.cause.as_str(), wire.message.as_str()),
        ("the store has no row a", "no item a")
    );
}

#[tokio::test]
async fn remotes_dispatch_and_frame() {
    let c = ctx();
    let args = pb::sample::MeasureRemote {
        text: "hello".into(),
    }
    .encode_to_vec();
    let rt::Dispatched::Unary(f) = sample::dispatch_remote(&Impl, &c, "measure", &args).unwrap()
    else {
        panic!("measure answers");
    };
    assert_eq!(
        pb::sample::MeasureRemoteReply::decode(&f.await.unwrap()[..])
            .unwrap()
            .width,
        5
    );
    let typing = pb::sample::TypingRemote {
        thread: "h7://you/laptop/thread/1".into(),
    }
    .encode_to_vec();
    let rt::Dispatched::OneWay(f) = sample::dispatch_remote(&Impl, &c, "typing", &typing).unwrap()
    else {
        panic!("typing is one-way");
    };
    f.await;
    assert!(
        matches!(sample::dispatch_remote(&Impl, &c, "flash", &[]), Err(e) if e.code == "h7/unknown_method")
    );
    let event = sample::send_flash(&pb::sample::FlashRemote {
        thread: "h7://you/laptop/thread/1".into(),
    });
    assert_eq!(
        event.name,
        Some(pb::common::event::Name::Remote("flash".into()))
    );
    assert_eq!(
        pb::sample::FlashRemote::decode(&event.body[..])
            .unwrap()
            .thread,
        "h7://you/laptop/thread/1"
    );
}

#[test]
fn framing_payloads_round_trip() {
    let call = pb::common::Call {
        target: Some(pb::common::call::Target::Method("get".into())),
        args: vec![1, 2],
    };
    assert_eq!(
        pb::common::Call::decode(&call.encode_to_vec()[..]).unwrap(),
        call
    );
    let ok = rt::reply(Ok(vec![7]));
    assert_eq!(ok.result, Some(pb::common::reply::Result::Ok(vec![7])));
    let err = rt::reply(Err(rt::ServiceError::unknown_method("sample", "nope")));
    let Some(pb::common::reply::Result::Error(e)) =
        pb::common::Reply::decode(&err.encode_to_vec()[..])
            .unwrap()
            .result
    else {
        panic!("an error reply");
    };
    assert_eq!(e.code, "h7/unknown_method");
    assert!(rt::stream_close(None).error.is_none());
    assert!(pb::DESCRIPTORS.windows(13).any(|w| w == b"h7.svc.sample"));
}

#[test]
fn the_registry_is_the_permission_list() {
    let rename = registry::method("sample", "rename").unwrap();
    assert_eq!(
        rename.requires,
        rt::Requires {
            tool: "sample:write",
            workspace: rt::Workspace::Write,
            tokens: false,
            wall_clock: false,
            spawns: false,
            isolation: rt::Isolation::I4
        }
    );
    let set_key = registry::method("sample", "set_key").unwrap();
    assert!(set_key.vault && set_key.requires.isolation < rt::Isolation::I2);
    assert_eq!(registry::METHODS.len(), 4);
    assert!(registry::method("sample", "nope").is_none());
    assert_eq!(
        registry::SECRET_FIELDS,
        &[("h7.svc.sample.SetKeyRequest", "key")]
    );
    assert_eq!(
        registry::event("sample", "key_rotated").unwrap().log_kind,
        None
    );
    assert_eq!(
        registry::event_by_log_kind("sample.renamed").unwrap().event,
        "renamed"
    );
    let renamed = registry::kind("sample.renamed").unwrap();
    assert_eq!(
        (renamed.message, renamed.summary),
        (
            "h7.svc.sample.RenamedEvent",
            "An item was renamed: {id}, {title}"
        )
    );
    assert_eq!(registry::KINDS.len(), 1);
    assert!(registry::kind("sample.key_rotated").is_none());
    assert!(registry::error("h7/busy").is_some());
    assert!(registry::error("h7/bad_argument").is_some());
    let typing = registry::remote("sample", "typing").unwrap();
    assert_eq!(
        (typing.kind, typing.rate, typing.coalesce),
        (
            rt::RemoteKind::Unreliable,
            rt::Rate {
                count: 20,
                per: rt::Per::Second
            },
            Some(rt::Coalesce::Latest)
        )
    );
    assert_eq!(
        registry::NODES.iter().filter(|n| n.view.is_some()).count(),
        2
    );
}

#[test]
fn debug_never_prints_a_secret() {
    let req = pb::sample::SetKeyRequest {
        key: "s3cr3t".into(),
    };
    let shown = format!("{req:?}");
    assert!(!shown.contains("s3cr3t"), "{shown}");
    assert!(
        shown.contains("SetKeyRequest") && shown.contains("<redacted>"),
        "{shown}"
    );
    let get = pb::sample::GetRequest {
        id: "visible".into(),
    };
    assert!(format!("{get:?}").contains("visible"));
}
