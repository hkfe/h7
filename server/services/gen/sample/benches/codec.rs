#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Generated codecs for the sample schema: prost encode and decode of the
//! smallest message, a nested one and the one with repeated and map
//! fields, plus one unary call through the generated dispatch. Ids are
//! `gen.<area>/<op>/<message>`; baselines live in
//! `devtools/bench/baselines/h7-services-gen-sample.json`.

use std::collections::BTreeMap;
use std::future::Future;
use std::hint::black_box;
use std::pin::Pin;
use std::task::{Context, Poll, Waker};

use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use futures_core::Stream;
use h7_services_gen_sample::errors::SampleError;
use h7_services_gen_sample::sample::{self, SampleService};
use h7_services_gen_sample::{pb, rt};
use prost::Message;

/// The smallest message: one short string.
fn get_request() -> pb::sample::GetRequest {
    pb::sample::GetRequest {
        id: "item-42".into(),
    }
}

/// An `Item` with every scalar field set and a few entries in each
/// repeated and map field, plus nested children.
fn item(children: usize) -> pb::sample::Item {
    pb::sample::Item {
        id: "item-42".into(),
        flag: true,
        small: -7,
        big: 1 << 40,
        count: 12,
        total: 9_000_000_000,
        ratio: 0.625,
        data: vec![0xab; 256],
        owner: "h7://you/laptop/thread/1".into(),
        at: 1_766_620_800_000,
        phase: pb::sample::Phase::Running as i32,
        note: Some("a note about the item".into()),
        tags: (0..8).map(|i| format!("tag-{i}")).collect(),
        labels: (0..8)
            .map(|i| (format!("key-{i}"), format!("value-{i}")))
            .collect::<BTreeMap<_, _>>(),
        blob: Some(pb::other::Blob {
            hash: vec![7; 32],
            size: 4096,
        }),
        children: (0..children).map(|_| item(0)).collect(),
    }
}

/// A nested message: a reply wrapping an `Item`.
fn get_reply() -> pb::sample::GetReply {
    pb::sample::GetReply {
        item: Some(pb::sample::Item {
            id: "item-42".into(),
            note: Some("h7://you/laptop/client/tui-1".into()),
            blob: Some(pb::other::Blob {
                hash: vec![7; 32],
                size: 4096,
            }),
            ..Default::default()
        }),
    }
}

fn codec_case<M: Message + Default + PartialEq + std::fmt::Debug>(
    g: &mut criterion::BenchmarkGroup<'_, criterion::measurement::WallTime>,
    name: &str,
    msg: &M,
) {
    let bytes = msg.encode_to_vec();
    assert_eq!(&M::decode(&bytes[..]).unwrap(), msg, "{name} round trips");
    g.throughput(Throughput::Bytes(bytes.len() as u64));
    g.bench_with_input(BenchmarkId::new("encode", name), msg, |b, m| {
        b.iter(|| black_box(m).encode_to_vec());
    });
    g.bench_with_input(BenchmarkId::new("decode", name), &bytes[..], |b, raw| {
        b.iter(|| M::decode(black_box(raw)).unwrap());
    });
}

fn codec(c: &mut Criterion) {
    let mut g = c.benchmark_group("gen.codec");
    codec_case(&mut g, "get_request", &get_request());
    codec_case(&mut g, "get_reply", &get_reply());
    codec_case(&mut g, "item", &item(4));
    g.finish();
}

struct Ctx;

struct Impl;

struct Empty;

impl Stream for Empty {
    type Item = Result<pb::sample::WatchReply, SampleError>;

    fn poll_next(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Poll::Ready(None)
    }
}

impl SampleService<Ctx> for Impl {
    fn get<'a>(
        &'a self,
        _ctx: &'a Ctx,
        req: pb::sample::GetRequest,
    ) -> rt::BoxFuture<'a, Result<pb::sample::GetReply, SampleError>> {
        Box::pin(async move {
            Ok(pb::sample::GetReply {
                item: Some(pb::sample::Item {
                    id: req.id,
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
        _req: pb::sample::WatchRequest,
    ) -> rt::BoxStream<'a, Result<pb::sample::WatchReply, SampleError>> {
        Box::pin(Empty)
    }
}

/// Polls a future that the in-process impl completes at once; no runtime
/// in the measured loop.
fn ready<T>(mut f: Pin<Box<dyn Future<Output = T> + Send + '_>>) -> T {
    let mut cx = Context::from_waker(Waker::noop());
    match f.as_mut().poll(&mut cx) {
        Poll::Ready(v) => v,
        Poll::Pending => panic!("the in-process impl never waits"),
    }
}

/// Decode the request, run the impl, encode the reply: one `get` through
/// the generated dispatch.
fn call_get(payload: &[u8]) -> Vec<u8> {
    match sample::dispatch(&Impl, &Ctx, "get", payload).unwrap() {
        rt::Dispatched::Unary(f) => ready(f).unwrap(),
        rt::Dispatched::Stream(_) | rt::Dispatched::OneWay(_) => panic!("get is unary"),
    }
}

fn dispatch(c: &mut Criterion) {
    let payload = get_request().encode_to_vec();
    let reply = pb::sample::GetReply::decode(&call_get(&payload)[..]).unwrap();
    assert_eq!(reply.item.unwrap().id, "item-42");
    let mut g = c.benchmark_group("gen.dispatch");
    g.throughput(Throughput::Bytes(payload.len() as u64));
    g.bench_function("unary/get", |b| {
        b.iter(|| call_get(black_box(&payload)));
    });
    g.finish();
}

criterion_group!(benches, codec, dispatch);
criterion_main!(benches);
