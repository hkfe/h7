#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Criterion benches for content-addressed blobs (`h7_store::blob`).
//!
//! Group `store.blob`: `put/{4096,1048576}` (a new blob: temp write, fsync,
//! rename, folder fsync), `get/{4096,1048576}` (read and hash check) and
//! `put_existing/{4096,1048576}` (a dedupe hit: the blob is there already).
//! Every store lives in a temp dir on the local disk; each new blob is
//! deleted after it is timed, so the disk does not fill up.

use std::hint::black_box;
use std::time::{Duration, Instant};

use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use h7_store::blob::{BlobSpace, BlobStore};

const SIZES: [usize; 2] = [4 << 10, 1 << 20];

fn open() -> (tempfile::TempDir, BlobStore) {
    let dir = tempfile::tempdir().unwrap();
    let space = BlobSpace::Workspace("ws://you/laptop/h7@main".parse().unwrap());
    let store = BlobStore::open(dir.path(), &space).unwrap();
    (dir, store)
}

fn data(size: usize) -> Vec<u8> {
    (0..size).map(|i| (i % 251) as u8).collect()
}

fn blobs(c: &mut Criterion) {
    let (_dir, s) = open();
    let mut g = c.benchmark_group("store.blob");
    for size in SIZES {
        g.throughput(Throughput::Bytes(size as u64));
        let mut bytes = data(size);
        let mut n = 0u64;
        g.bench_function(BenchmarkId::new("put", size), |b| {
            b.iter_custom(|iters| {
                let mut total = Duration::ZERO;
                for _ in 0..iters {
                    // A fresh blob each time: the first 8 bytes are a counter.
                    n += 1;
                    bytes[..8].copy_from_slice(&n.to_le_bytes());
                    let t = Instant::now();
                    let h = s.put(&bytes).unwrap();
                    total += t.elapsed();
                    std::fs::remove_file(s.path_of(&h)).unwrap();
                }
                total
            });
        });

        let kept = s.put(&data(size)).unwrap();
        g.bench_function(BenchmarkId::new("get", size), |b| {
            b.iter(|| black_box(s.get(&kept).unwrap().unwrap()));
        });
        let same = data(size);
        g.bench_function(BenchmarkId::new("put_existing", size), |b| {
            b.iter(|| black_box(s.put(&same).unwrap()));
        });
    }
    g.finish();
}

criterion_group!(benches, blobs);
criterion_main!(benches);
