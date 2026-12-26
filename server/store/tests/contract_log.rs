// server/store/tests/contract_log.rs
//! The thread-log contract, run against the real `LogStore` and the fake.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, Mutex};

use h7_store::StoreError;
use h7_store::kernel::{Address, Hash, MsgId, genesis_hash, hash_entry};
use h7_store::log::{NewEntry, SyncedHead};
use h7_store::testing::{FakeLogs, LogHarness, RealLogs, ThreadLogs, fake_log_store};

fn addr(i: usize) -> Address {
    format!("h7://you/laptop/thread/{i}").parse().unwrap()
}

fn actor() -> Address {
    "h7://you/laptop/user/1".parse().unwrap()
}

fn ne(payload: &str) -> NewEntry {
    NewEntry::new(actor(), "user", payload.as_bytes().to_vec())
}

async fn append_n<L: ThreadLogs>(logs: &L, a: &Address, n: usize) -> Vec<Hash> {
    let mut out = Vec::new();
    for i in 0..n {
        out.push(logs.append(a, ne(&format!("m{i}"))).await.unwrap().hash);
    }
    out
}

fn sorted(mut heads: Vec<SyncedHead>) -> Vec<SyncedHead> {
    heads.sort_by(|x, y| x.address.cmp(&y.address));
    heads
}

async fn append_numbers_from_one_and_chains_hashes_from_genesis<H: LogHarness>() {
    let h = H::open().unwrap();
    let a = addr(1);
    let mut got = Vec::new();
    for i in 1..=3u64 {
        let ap = h.logs().append(&a, ne(&format!("m{i}"))).await.unwrap();
        assert_eq!(ap.seq, i);
        got.push(ap.hash);
    }
    assert_eq!(h.logs().head(&a).await.unwrap(), (3, got[2]));
    h.logs().flush(&a).await.unwrap();
    let entries = h.durable_entries(&a).unwrap();
    let mut prev = genesis_hash(&a);
    for (e, hash) in entries.iter().zip(&got) {
        assert_eq!(e.prev_hash, prev);
        assert_eq!(hash_entry(e), *hash);
        prev = *hash;
    }
    assert_eq!(entries.len(), 3);
}

async fn an_unknown_thread_is_at_seq_zero_and_its_genesis<H: LogHarness>() {
    let h = H::open().unwrap();
    let a = addr(2);
    let genesis = (0, genesis_hash(&a));
    assert_eq!(h.logs().head(&a).await.unwrap(), genesis);
    assert_eq!(h.logs().durable_head(&a).await.unwrap(), genesis);
    assert_eq!(h.logs().verify(&a).await.unwrap(), genesis);
}

async fn flushed_entries_survive_a_reopen_with_every_field<H: LogHarness>() {
    let h = H::open().unwrap();
    let a = addr(3);
    h.logs().append(&a, ne("one")).await.unwrap();
    let agent: Address = "h7://you/laptop/thread/3/agent/2".parse().unwrap();
    let e = NewEntry::new(agent.clone(), "tool_call", &b"two"[..])
        .caused_by(MsgId::from_bytes([9; 16]))
        .with_taint(1);
    let two = h.logs().append(&a, e).await.unwrap();
    h.logs().flush(&a).await.unwrap();
    assert_eq!(h.logs().durable_head(&a).await.unwrap(), (2, two.hash));

    let h = h.reopen().unwrap();
    assert_eq!(h.logs().head(&a).await.unwrap(), (2, two.hash));
    let entries = h.durable_entries(&a).unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(
        (
            &entries[0].actor,
            entries[0].kind.as_str(),
            entries[0].cause,
            entries[0].taint,
            entries[0].payload.as_ref()
        ),
        (&actor(), "user", None, 0, &b"one"[..])
    );
    assert_eq!(
        (
            &entries[1].actor,
            entries[1].kind.as_str(),
            entries[1].cause,
            entries[1].taint,
            entries[1].payload.as_ref()
        ),
        (
            &agent,
            "tool_call",
            Some(MsgId::from_bytes([9; 16])),
            1,
            &b"two"[..]
        )
    );
    assert!(entries.iter().all(|e| e.time_ms > 0));
}

async fn a_reopen_keeps_a_prefix_that_holds_every_flushed_entry<H: LogHarness>() {
    let h = H::open().unwrap();
    let a = addr(4);
    let mut hashes = append_n(h.logs(), &a, 3).await;
    h.logs().flush(&a).await.unwrap();
    hashes.extend(append_n(h.logs(), &a, 2).await);

    let h = h.reopen().unwrap();
    let (seq, hash) = h.logs().head(&a).await.unwrap();
    assert!((3..=5).contains(&seq), "head #{seq} after reopen");
    assert_eq!(hash, hashes[seq as usize - 1]);
    let next = h.logs().append(&a, ne("after")).await.unwrap();
    assert_eq!(next.seq, seq + 1);
    h.logs().flush(&a).await.unwrap();
    assert_eq!(h.durable_entries(&a).unwrap()[seq as usize].prev_hash, hash);
}

async fn verify_agrees_with_head<H: LogHarness>() {
    let h = H::open().unwrap();
    let a = addr(5);
    append_n(h.logs(), &a, 3).await;
    h.logs().flush(&a).await.unwrap();
    append_n(h.logs(), &a, 2).await;
    let head = h.logs().head(&a).await.unwrap();
    assert_eq!(head.0, 5);
    assert_eq!(h.logs().verify(&a).await.unwrap(), head);

    let h = h.reopen().unwrap();
    assert_eq!(
        h.logs().verify(&a).await.unwrap(),
        h.logs().head(&a).await.unwrap()
    );
}

async fn durable_heads_lists_every_thread_with_entries<H: LogHarness>() {
    let h = H::open().unwrap();
    let (a, b) = (addr(6), addr(7));
    let ha = append_n(h.logs(), &a, 2).await;
    let hb = append_n(h.logs(), &b, 1).await;
    // Untouched, and touched without an entry: neither is listed.
    h.logs().head(&addr(8)).await.unwrap();
    h.logs().flush(&addr(9)).await.unwrap();
    let want = sorted(vec![
        SyncedHead {
            address: a.clone(),
            seq: 2,
            hash: ha[1],
        },
        SyncedHead {
            address: b.clone(),
            seq: 1,
            hash: hb[0],
        },
    ]);
    assert_eq!(sorted(h.logs().durable_heads().await.unwrap()), want);
    // It flushed them.
    assert_eq!(h.logs().durable_head(&a).await.unwrap(), (2, ha[1]));

    let h = h.reopen().unwrap();
    assert_eq!(sorted(h.logs().durable_heads().await.unwrap()), want);
}

async fn the_sync_hook_gets_the_new_durable_heads<H: LogHarness>() {
    let h = H::open().unwrap();
    let seen: Arc<Mutex<Vec<SyncedHead>>> = Arc::default();
    let sink = seen.clone();
    h.logs()
        .set_sync_hook(Arc::new(move |heads: &[SyncedHead]| {
            sink.lock().unwrap().extend_from_slice(heads)
        }));
    let (a, b) = (addr(10), addr(11));
    let ha = append_n(h.logs(), &a, 2).await;
    h.logs().flush(&a).await.unwrap();
    let head_a = SyncedHead {
        address: a.clone(),
        seq: 2,
        hash: ha[1],
    };
    assert_eq!(*seen.lock().unwrap(), std::slice::from_ref(&head_a));

    // Nothing new: no call.
    h.logs().flush(&a).await.unwrap();
    assert_eq!(seen.lock().unwrap().len(), 1);

    let hb = append_n(h.logs(), &b, 1).await;
    h.logs().flush_all().await.unwrap();
    let head_b = SyncedHead {
        address: b,
        seq: 1,
        hash: hb[0],
    };
    assert_eq!(*seen.lock().unwrap(), [head_a, head_b]);
}

async fn a_full_tail_is_busy_until_flushed<H: LogHarness>() {
    let h = H::open().unwrap();
    let a = addr(12);
    let big = NewEntry::new(actor(), "user", vec![7u8; h.max_tail()]);
    // The first entry of an empty tail always fits.
    h.logs().append(&a, big).await.unwrap();
    let err = h.logs().append(&a, ne("more")).await.unwrap_err();
    let window = h.sync_window();
    assert!(
        matches!(err, StoreError::Busy { retry_after } if retry_after == window),
        "{err:?}"
    );
    assert_eq!(h.logs().head(&a).await.unwrap().0, 1);
    h.logs().flush(&a).await.unwrap();
    assert_eq!(h.logs().append(&a, ne("more")).await.unwrap().seq, 2);
}

/// An address over 65,535 bytes as text: too long for a log header.
fn huge_address() -> Address {
    let seg = "x".repeat(128);
    let mut s = String::from("h7://you/laptop");
    while s.len() <= usize::from(u16::MAX) {
        s.push_str("/thread/");
        s.push_str(&seg);
    }
    s.parse().unwrap()
}

/// No sync could ever write such a thread, so append refuses it up front
/// and the refused thread leaves nothing behind.
async fn an_address_too_long_for_a_log_header_is_refused<H: LogHarness>() {
    let h = H::open().unwrap();
    let a = huge_address();
    let err = h.logs().append(&a, ne("x")).await.unwrap_err();
    assert!(
        matches!(err, StoreError::TooLarge { max, .. } if max == usize::from(u16::MAX)),
        "{err:?}"
    );
    assert_eq!(h.logs().head(&a).await.unwrap(), (0, genesis_hash(&a)));
    assert!(h.logs().durable_heads().await.unwrap().is_empty());
}

macro_rules! contract {
    ($($name:ident),* $(,)?) => {
        mod real {
            $(
                #[tokio::test]
                async fn $name() {
                    super::$name::<super::RealLogs>().await
                }
            )*
        }
        mod fake {
            $(
                #[tokio::test]
                async fn $name() {
                    super::$name::<super::FakeLogs>().await
                }
            )*
        }
    };
}

contract!(
    append_numbers_from_one_and_chains_hashes_from_genesis,
    an_unknown_thread_is_at_seq_zero_and_its_genesis,
    flushed_entries_survive_a_reopen_with_every_field,
    a_reopen_keeps_a_prefix_that_holds_every_flushed_entry,
    verify_agrees_with_head,
    durable_heads_lists_every_thread_with_entries,
    the_sync_hook_gets_the_new_durable_heads,
    a_full_tail_is_busy_until_flushed,
    an_address_too_long_for_a_log_header_is_refused,
);

/// The fake's own API, which other crates rely on beyond the contract.
mod fake_only {
    use super::*;

    #[tokio::test]
    async fn a_reopen_of_the_fake_keeps_only_flushed_entries() {
        let logs = fake_log_store();
        let a = addr(1);
        let hashes = append_n(&logs, &a, 3).await;
        logs.flush(&a).await.unwrap();
        append_n(&logs, &a, 2).await;
        assert_eq!(logs.entries(&a).len(), 5);
        assert_eq!(logs.durable_entries(&a).len(), 3);

        let logs = logs.reopen();
        assert_eq!(logs.head(&a).await.unwrap(), (3, hashes[2]));
        let seqs: Vec<u64> = logs.entries(&a).iter().map(|e| e.seq).collect();
        assert_eq!(seqs, [1, 2, 3]);
        assert_eq!(logs.durable_entries(&a).len(), 3);
    }
}
