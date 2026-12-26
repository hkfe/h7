#![allow(clippy::unwrap_used, clippy::expect_used)]
//! CPU-only h7-wire hot paths: the envelope codec, varint framing, the
//! per-sender dedupe window and the JSON dump. Groups: `wire.codec`,
//! `wire.frame`, `wire.dedupe`, `wire.json`. Nightly only: the bench job
//! compares each run to the baseline it saved on the same runner.

use std::hint::black_box;
use std::time::Duration;

use bytes::{Bytes, BytesMut};
use criterion::{BatchSize, BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use h7_kernel::{Address, Envelope, Kind, MsgId};
use h7_wire::codec;
use h7_wire::dedupe::DedupeWindow;
use h7_wire::frame::{FrameCodec, peek_varint};
use h7_wire::json;
use tokio_util::codec::{Decoder, Encoder};

/// Body sizes for the codec: a small call, a typical event, a big blob.
const SIZES: [usize; 3] = [64, 4 * 1024, 256 * 1024];
/// Frames per batch in `wire.frame` and `wire.json`.
const BATCH: usize = 1_000;
/// The default `WireConfig::max_frame`.
const MAX_FRAME: usize = 16 * 1024 * 1024;

fn env(body: usize) -> Envelope {
    let from: Address = "h7://o/a/client/tui-1".parse().unwrap();
    let to: Address = "h7://o/b/thread/t-42".parse().unwrap();
    Envelope::new(Kind::Call, from, to, Bytes::from(vec![0x5a; body])).caused_by(MsgId::generate())
}

fn bench_codec(c: &mut Criterion) {
    let mut g = c.benchmark_group("wire.codec");
    let small = env(64);
    g.bench_function("ack_for", |b| b.iter(|| codec::ack_for(black_box(&small))));
    g.bench_function("busy_for", |b| {
        b.iter(|| codec::busy_for(black_box(&small), Duration::from_millis(50)))
    });
    // A 4 KiB envelope cut in half: the payload's length runs past the end.
    let whole = codec::encode(&env(4 * 1024));
    let corrupt = whole.slice(..whole.len() / 2);
    assert!(codec::decode(&corrupt).is_err());
    g.bench_function("decode_corrupt", |b| {
        b.iter(|| codec::decode(black_box(&corrupt)).is_err())
    });
    for size in SIZES {
        let e = env(size);
        let bytes = codec::encode(&e);
        g.throughput(Throughput::Bytes(bytes.len() as u64));
        g.bench_with_input(BenchmarkId::new("encode", size), &e, |b, e| {
            b.iter(|| codec::encode(black_box(e)))
        });
        g.bench_with_input(BenchmarkId::new("decode", size), &bytes, |b, bytes| {
            b.iter(|| codec::decode(black_box(bytes)).unwrap())
        });
    }
    g.finish();
}

fn bench_frame(c: &mut Criterion) {
    let mut g = c.benchmark_group("wire.frame");
    // Prefix lengths 1, 3 and 10 bytes (10 is the longest legal varint).
    for value in [100u64, 256 * 1024, u64::MAX] {
        let mut buf = BytesMut::new();
        prost::encoding::encode_varint(value, &mut buf);
        let len = buf.len();
        g.bench_with_input(BenchmarkId::new("peek_varint", len), &buf, |b, buf| {
            b.iter(|| peek_varint(black_box(buf)).unwrap())
        });
    }
    let frames: Vec<Bytes> = (0..BATCH).map(|_| codec::encode(&env(64))).collect();
    let mut stream = BytesMut::new();
    let mut fc = FrameCodec::new(MAX_FRAME);
    for f in &frames {
        fc.encode(f.clone(), &mut stream).unwrap();
    }
    g.throughput(Throughput::Bytes(stream.len() as u64));
    let total = stream.len();
    g.bench_function(BenchmarkId::new("encode_batch", BATCH), |b| {
        b.iter(|| {
            let mut dst = BytesMut::with_capacity(total);
            let mut fc = FrameCodec::new(MAX_FRAME);
            for f in &frames {
                fc.encode(f.clone(), &mut dst).unwrap();
            }
            dst
        })
    });
    g.bench_function(BenchmarkId::new("decode_batch", BATCH), |b| {
        b.iter_batched(
            || stream.clone(),
            |mut src| {
                let mut fc = FrameCodec::new(MAX_FRAME);
                let mut n = 0;
                while let Some(f) = fc.decode(&mut src).unwrap() {
                    black_box(f);
                    n += 1;
                }
                assert_eq!(n, BATCH);
            },
            BatchSize::LargeInput,
        )
    });
    g.finish();
}

/// Ids remembered per sender in the steady-state benches. Smaller than the
/// default 4,096 so the 1,000-sender window (1M ids) fills in about a second.
const PER_SENDER: usize = 1_024;

fn senders(n: usize) -> Vec<Address> {
    (0..n)
        .map(|i| format!("h7://o/n{i}/thread/t-{i}").parse().unwrap())
        .collect()
}

/// A window holding `PER_SENDER` ids for each of `addrs`; returns it and
/// the next unused id counter.
fn full_window(addrs: &[Address]) -> (DedupeWindow, u128) {
    let mut w = DedupeWindow::new(PER_SENDER, addrs.len());
    let mut next = 1u128;
    for _ in 0..PER_SENDER {
        for a in addrs {
            w.record(a, MsgId::from_u128(next));
            next += 1;
        }
    }
    (w, next)
}

fn bench_dedupe(c: &mut Criterion) {
    let mut g = c.benchmark_group("wire.dedupe");
    for n in [1usize, 1_000] {
        let addrs = senders(n);
        let (mut w, mut next) = full_window(&addrs);
        // The hot path: a new id is looked up and not found.
        let mut i = 0usize;
        g.bench_function(BenchmarkId::new("seen", n), |b| {
            b.iter(|| {
                i = (i + 1) % n;
                w.seen(&addrs[i], MsgId::from_u128(u128::MAX - i as u128))
            })
        });
        g.bench_function(BenchmarkId::new("record", n), |b| {
            b.iter(|| {
                i = (i + 1) % n;
                w.record(&addrs[i], MsgId::from_u128(next));
                next += 1;
            })
        });
        assert_eq!(w.senders(), n);
        assert_eq!(w.remembered(&addrs[0]), PER_SENDER);
    }
    // A new sender at the cap: every record evicts the least recently seen
    // sender (a scan of all of them). Cycling 2x the cap means the next
    // address was always evicted already.
    for cap in [1_000usize, 4_096] {
        let addrs = senders(2 * cap);
        let mut w = DedupeWindow::new(16, cap);
        for a in &addrs[cap..] {
            w.record(a, MsgId::generate());
        }
        let mut i = 0usize;
        let mut next = 1u128;
        g.bench_function(BenchmarkId::new("evict", cap), |b| {
            b.iter(|| {
                w.record(&addrs[i], MsgId::from_u128(next));
                i = (i + 1) % addrs.len();
                next += 1;
            })
        });
        assert_eq!(w.senders(), cap);
    }
    g.finish();
}

fn bench_json(c: &mut Criterion) {
    let mut g = c.benchmark_group("wire.json");
    let mut frames = Vec::new();
    for _ in 0..BATCH {
        h7_wire::frame::write_frame(&mut frames, &codec::encode(&env(64))).unwrap();
    }
    let mut lines = Vec::new();
    assert_eq!(
        json::dump(&frames[..], &mut lines, MAX_FRAME).unwrap(),
        BATCH as u64
    );
    g.throughput(Throughput::Bytes(frames.len() as u64));
    g.bench_function(BenchmarkId::new("dump", BATCH), |b| {
        b.iter(|| {
            let mut out = Vec::with_capacity(lines.len());
            json::dump(black_box(&frames[..]), &mut out, MAX_FRAME).unwrap();
            out
        })
    });
    g.throughput(Throughput::Bytes(lines.len() as u64));
    g.bench_function(BenchmarkId::new("undump", BATCH), |b| {
        b.iter(|| {
            let mut out = Vec::with_capacity(frames.len());
            json::undump(black_box(&lines[..]), &mut out).unwrap();
            out
        })
    });
    g.finish();
}

criterion_group!(benches, bench_codec, bench_frame, bench_dedupe, bench_json);
criterion_main!(benches);
