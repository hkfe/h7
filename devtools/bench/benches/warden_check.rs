#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Warden hot paths: the per-sender grant cache, the I1 folder jail and
//! budget charging down a grant chain. Ids are `warden.<area>/<op>[/<n>]`;
//! the nightly baseline `baselines/warden_check.json` keys on them.

use std::fs;
use std::hint::black_box;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use criterion::{BatchSize, BenchmarkId, Criterion, criterion_group, criterion_main};
use h7_warden::{
    BudgetCaps, BudgetKey, BudgetLevel, Budgets, Charge, Jail, JailError, MemoryBudgets,
    SenderCache,
};

const SENDERS: usize = 1024;
const PER_SENDER: usize = 64;

/// A verified grant stands in as 64 bytes behind an `Arc`, like the real
/// cached value.
type Grant = [u8; 64];

fn sender(i: usize) -> String {
    format!("h7://you/laptop/client/tui-{i}")
}

/// A cache filled to both bounds: every sender slot and every entry.
fn full_cache() -> (SenderCache<String, Grant>, Vec<String>) {
    let cache = SenderCache::new(SENDERS, PER_SENDER);
    let senders: Vec<String> = (0..SENDERS).map(sender).collect();
    for s in &senders {
        for k in 0..PER_SENDER as u64 {
            assert!(cache.insert(s, k, Arc::new([0u8; 64])));
        }
    }
    assert_eq!(cache.len(), SENDERS * PER_SENDER);
    (cache, senders)
}

fn cache(c: &mut Criterion) {
    let (cache, senders) = full_cache();
    let mut g = c.benchmark_group("warden.cache");

    let mut i = 0usize;
    g.bench_function("get_hit", |b| {
        b.iter(|| {
            // Walk senders and keys with coprime strides so the lookups do not
            // all hit the most recently used slot.
            i = i.wrapping_add(1);
            let s = &senders[(i * 7) % SENDERS];
            let k = ((i * 13) % PER_SENDER) as u64;
            black_box(cache.get(s, k)).expect("filled")
        });
    });

    let mut i = 0usize;
    g.bench_function("get_miss", |b| {
        b.iter(|| {
            // A known sender with a reference it never presented.
            i = i.wrapping_add(1);
            let s = &senders[(i * 7) % SENDERS];
            assert!(black_box(cache.get(s, PER_SENDER as u64 + 1)).is_none());
        });
    });

    let stranger = sender(SENDERS + 1);
    g.bench_function("get_miss_sender", |b| {
        b.iter(|| assert!(black_box(cache.get(&stranger, 0)).is_none()));
    });

    // Insert a fresh reference for a known sender: its slot is full, so the
    // least recently used entry goes.
    let mut next = PER_SENDER as u64;
    let mut i = 0usize;
    g.bench_function("insert_evict_entry", |b| {
        b.iter(|| {
            i = i.wrapping_add(1);
            next += 1;
            let s = &senders[(i * 7) % SENDERS];
            assert!(cache.insert(s, next, Arc::new([1u8; 64])));
        });
    });

    // Insert for a sender the cache has never seen: the sender bound is
    // full, so the least recently used sender and its whole slot go.
    let mut fresh = SENDERS * 2;
    g.bench_function("insert_evict_sender", |b| {
        b.iter_batched(
            || {
                fresh += 1;
                sender(fresh)
            },
            |s| assert!(cache.insert(&s, 0, Arc::new([2u8; 64]))),
            BatchSize::SmallInput,
        );
    });
    assert!(cache.len() <= SENDERS * PER_SENDER);
    g.finish();
}

struct JailFx {
    _dir: tempfile::TempDir,
    jail: Jail,
    inside: PathBuf,
    dotdot: PathBuf,
    #[cfg(unix)]
    symlink: PathBuf,
}

fn jail_fx() -> JailFx {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    fs::create_dir_all(ws.join("src/deep/er")).unwrap();
    fs::write(ws.join("src/deep/er/main.rs"), "fn main() {}").unwrap();
    fs::write(dir.path().join("secret.txt"), "x").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(dir.path(), ws.join("src/out")).unwrap();
    let jail = Jail::new(&ws).unwrap();
    let fx = JailFx {
        jail,
        inside: PathBuf::from("src/deep/er/main.rs"),
        dotdot: PathBuf::from("src/deep/../../../secret.txt"),
        #[cfg(unix)]
        symlink: PathBuf::from("src/out/secret.txt"),
        _dir: dir,
    };
    // Each case measures what its name says.
    assert!(fx.jail.resolve(&fx.inside).is_ok());
    assert!(matches!(
        fx.jail.resolve(&fx.dotdot),
        Err(JailError::Outside(_))
    ));
    #[cfg(unix)]
    assert!(matches!(
        fx.jail.resolve(&fx.symlink),
        Err(JailError::Outside(_))
    ));
    fx
}

fn jail(c: &mut Criterion) {
    let fx = jail_fx();
    let mut g = c.benchmark_group("warden.jail");
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut cases: Vec<(&str, &Path)> = vec![("inside", &fx.inside), ("dotdot", &fx.dotdot)];
    #[cfg(unix)]
    cases.push(("symlink", &fx.symlink));
    for (name, path) in cases {
        g.bench_with_input(BenchmarkId::new("resolve", name), path, |b, p| {
            b.iter(|| black_box(fx.jail.resolve(black_box(p))));
        });
        g.bench_with_input(BenchmarkId::new("contains", name), path, |b, p| {
            b.iter(|| black_box(fx.jail.contains(black_box(p))));
        });
    }
    g.finish();
}

const NOW_MS: u64 = 1_000_000;

fn chain(depth: usize) -> Vec<BudgetLevel> {
    (0..depth)
        .map(|i| {
            let mut key = [0u8; 32];
            key[..8].copy_from_slice(&(i as u64).to_le_bytes());
            BudgetLevel {
                key: BudgetKey(key),
                // Caps that are checked at every level but never reached.
                caps: BudgetCaps {
                    tokens: Some(u64::MAX),
                    wall_ms: Some(u64::MAX),
                    children: Some(u32::MAX),
                },
                expires_ms: NOW_MS * 1_000,
            }
        })
        .collect()
}

fn budgets(c: &mut Criterion) {
    let mut g = c.benchmark_group("warden.budgets");
    for depth in [1usize, 4, 16] {
        let levels = chain(depth);
        let budgets = MemoryBudgets::new();
        g.bench_with_input(BenchmarkId::new("admit_use", depth), &levels, |b, l| {
            b.iter(|| budgets.admit(black_box(l), Charge::Use, NOW_MS).unwrap());
        });
        g.bench_with_input(BenchmarkId::new("spawn_done", depth), &levels, |b, l| {
            b.iter(|| {
                budgets
                    .admit(black_box(l), Charge::SpawnChild, NOW_MS)
                    .unwrap();
                budgets.child_done(l);
            });
        });
        g.bench_with_input(BenchmarkId::new("record_tokens", depth), &levels, |b, l| {
            b.iter(|| budgets.record_tokens(black_box(l), 1));
        });
        assert_eq!(budgets.levels(), depth);
        assert_eq!(budgets.children(&levels[0].key), 0);
    }
    g.finish();
}

criterion_group!(benches, cache, jail, budgets);
criterion_main!(benches);
