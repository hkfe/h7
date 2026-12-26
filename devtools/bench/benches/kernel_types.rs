//! Criterion benches for the Plan 1A kernel types, group `kernel.types`.
//! Ids are `kernel.types/<op>/<parameter>`; the nightly
//! baseline `baselines/kernel_types.json` keys on them.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::hint::black_box;
use std::sync::Barrier;
use std::time::{Duration, Instant};

use bytes::Bytes;
use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use h7_kernel::{AddrPattern, Address, Envelope, Hash, Kind, LogEntry, MsgId, MsgIdGen, taint};

const SHORT: &str = "h7://you/laptop/thread/42";

/// Eight `(kind, id)` pairs below the node.
fn deep() -> String {
    let mut s = String::from("h7://you/laptop");
    for i in 0..8 {
        s.push_str(&format!("/k{i}/id-{i}"));
    }
    s
}

fn addr(s: &str) -> Address {
    s.parse().unwrap()
}

fn address(c: &mut Criterion) {
    let mut g = c.benchmark_group("kernel.types");
    let deep = deep();
    for (name, text) in [("short", SHORT), ("deep8", deep.as_str())] {
        g.bench_with_input(BenchmarkId::new("address_parse", name), text, |b, t| {
            b.iter(|| black_box(t).parse::<Address>().unwrap())
        });
        let a = addr(text);
        g.bench_with_input(BenchmarkId::new("address_display", name), &a, |b, a| {
            b.iter(|| black_box(a).to_string())
        });
    }
    g.finish();
}

fn pattern(c: &mut Criterion) {
    let mut g = c.benchmark_group("kernel.types");
    let deep = deep();
    let target = addr(&deep);
    let short = addr(SHORT);
    let other = addr("h7://you/laptop/thread/43");
    // (case, pattern, hit, miss)
    let cases: [(&str, AddrPattern, &Address, &Address); 3] = [
        ("literal", AddrPattern::exact(&short), &short, &other),
        (
            "one",
            "h7://you/laptop/thread/*".parse().unwrap(),
            &short,
            &target,
        ),
        (
            "many",
            "h7://you/laptop/k0/id-0/**/k7/id-7".parse().unwrap(),
            &target,
            &other,
        ),
    ];
    for (case, pat, hit, miss) in &cases {
        assert!(pat.matches(hit), "{case} hit");
        assert!(!pat.matches(miss), "{case} miss");
        g.bench_with_input(
            BenchmarkId::new("pattern_matches", format!("{case}_hit")),
            hit,
            |b, a| b.iter(|| black_box(pat).matches(black_box(a))),
        );
        g.bench_with_input(
            BenchmarkId::new("pattern_matches", format!("{case}_miss")),
            miss,
            |b, a| b.iter(|| black_box(pat).matches(black_box(a))),
        );
    }
    g.finish();
}

fn msgid(c: &mut Criterion) {
    let mut g = c.benchmark_group("kernel.types");
    let generator = MsgIdGen::new();
    g.bench_function(BenchmarkId::new("msgid_next", "1"), |b| {
        b.iter(|| black_box(&generator).next())
    });
    // `MsgIdGen` is `Send` but not `Sync` (one per actor, no lock), so
    // eight threads cannot share one generator. The contended case is what
    // senders really do: `MsgId::generate` on eight threads at once (one
    // thread-local generator each, the process clock shared). Time per id
    // is wall time over `iters` ids per thread.
    const THREADS: usize = 8;
    g.bench_function(BenchmarkId::new("msgid_next", "8"), |b| {
        b.iter_custom(|iters| {
            let barrier = Barrier::new(THREADS + 1);
            std::thread::scope(|s| {
                for _ in 0..THREADS {
                    s.spawn(|| {
                        barrier.wait();
                        for _ in 0..iters {
                            black_box(MsgId::generate());
                        }
                        barrier.wait();
                    });
                }
                barrier.wait();
                let start = Instant::now();
                barrier.wait();
                start.elapsed()
            })
        })
    });
    g.finish();
}

fn envelope(c: &mut Criterion) {
    let mut g = c.benchmark_group("kernel.types");
    let from = addr("h7://you/laptop/client/tui-1");
    let to = addr(SHORT);
    for size in [64usize, 4096, 256 * 1024] {
        let body = Bytes::from(vec![0xa5u8; size]);
        let env =
            Envelope::new(Kind::Call, from.clone(), to.clone(), body).caused_by(MsgId::generate());
        let wire = env.encode_to_vec();
        assert_eq!(Envelope::decode(&wire).unwrap(), env);
        g.throughput(Throughput::Bytes(size as u64));
        g.bench_with_input(BenchmarkId::new("envelope_encode", size), &env, |b, e| {
            b.iter(|| black_box(e).encode_to_vec())
        });
        g.bench_with_input(BenchmarkId::new("envelope_decode", size), &wire, |b, w| {
            b.iter(|| Envelope::decode(black_box(w)).unwrap())
        });
    }
    g.finish();
}

fn hash(c: &mut Criterion) {
    let mut g = c.benchmark_group("kernel.types");
    let data = vec![0x5au8; 4096];
    g.throughput(Throughput::Bytes(4096));
    g.bench_with_input(BenchmarkId::new("hash_blake3", 4096), &data, |b, d| {
        b.iter(|| Hash::of(black_box(d)))
    });
    g.finish();
}

fn log_entry(c: &mut Criterion) {
    let mut g = c.benchmark_group("kernel.types");
    for size in [64usize, 4096] {
        let entry = LogEntry {
            seq: 7,
            prev_hash: Hash::of(b"prev"),
            time_ms: 1_735_084_800_000,
            cause: Some(MsgId::generate()),
            actor: addr(SHORT),
            kind: "user_message".into(),
            taint: taint::CLEAN,
            payload: Bytes::from(vec![0x42u8; size]),
        };
        let json = entry.to_canonical_json();
        assert_eq!(LogEntry::from_canonical_json(&json).unwrap(), entry);
        g.throughput(Throughput::Bytes(size as u64));
        g.bench_with_input(BenchmarkId::new("log_entry_json", size), &entry, |b, e| {
            b.iter(|| black_box(e).to_canonical_json())
        });
    }
    g.finish();
}

fn config() -> Criterion {
    Criterion::default()
        .warm_up_time(Duration::from_secs(1))
        .measurement_time(Duration::from_secs(3))
        .configure_from_args()
}

criterion_group! {
    name = benches;
    config = config();
    targets = address, pattern, msgid, envelope, hash, log_entry
}
criterion_main!(benches);
