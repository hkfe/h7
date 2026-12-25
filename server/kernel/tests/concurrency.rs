//! Concurrency checks for the kernel types. The kernel has no `unsafe`, no
//! atomics, no locks and no channels; its only shared-state concern is the
//! per-thread `MsgId` generator (a `thread_local!` `uuid::ContextV7`, which
//! is `Cell` based). These tests pin down what callers on many threads rely
//! on: ids never collide across threads and stay increasing per thread, a
//! generator moved between threads keeps its order, generating inside a
//! thread-local destructor works, and the shared value types are
//! `Send + Sync` and behave the same from any thread. Loop counts shrink
//! under Miri, which runs this file too.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashSet;
use std::sync::{Arc, Barrier, mpsc};
use std::thread;

use bytes::Bytes;
use h7_kernel::{
    AddrPattern, Address, ChainHead, Envelope, Grant, Hash, Kind, LogEntry, MsgId, MsgIdGen,
    WorkspaceRef, entry_hash, genesis_hash, taint, verify_chain,
};

const THREADS: usize = if cfg!(miri) { 4 } else { 64 };
const PER_THREAD: usize = if cfg!(miri) { 50 } else { 5_000 };

fn a(s: &str) -> Address {
    s.parse().unwrap()
}

/// Runs `f(i)` on `THREADS` threads that all start at once.
fn on_threads<T: Send + 'static>(f: impl Fn(usize) -> T + Send + Sync + 'static) -> Vec<T> {
    let f = Arc::new(f);
    let barrier = Arc::new(Barrier::new(THREADS));
    let handles: Vec<_> = (0..THREADS)
        .map(|i| {
            let (f, barrier) = (Arc::clone(&f), Arc::clone(&barrier));
            thread::spawn(move || {
                barrier.wait();
                f(i)
            })
        })
        .collect();
    handles.into_iter().map(|h| h.join().unwrap()).collect()
}

#[test]
fn generated_ids_are_unique_across_threads_and_increasing_within_each() {
    let per_thread = on_threads(|_| {
        (0..PER_THREAD)
            .map(|_| MsgId::generate())
            .collect::<Vec<_>>()
    });
    let mut seen = HashSet::with_capacity(THREADS * PER_THREAD);
    for ids in &per_thread {
        assert!(
            ids.windows(2).all(|w| w[0] < w[1]),
            "one thread's ids must be strictly increasing"
        );
        for id in ids {
            assert!(!id.is_nil());
            assert!(seen.insert(*id), "duplicate id across threads: {id}");
        }
    }
}

#[test]
fn generators_at_the_same_ms_on_many_threads_do_not_collide() {
    // Same frozen clock everywhere: only the random counter seed and tail
    // keep ids apart.
    let per_thread = on_threads(|_| {
        let generator = MsgIdGen::new();
        (0..PER_THREAD)
            .map(|_| generator.next_at(1_735_084_800_000))
            .collect::<Vec<_>>()
    });
    let mut seen = HashSet::with_capacity(THREADS * PER_THREAD);
    for ids in &per_thread {
        assert!(ids.windows(2).all(|w| w[0] < w[1]));
        for id in ids {
            assert!(seen.insert(*id), "duplicate id across generators: {id}");
        }
    }
}

#[test]
fn a_generator_moved_between_threads_stays_increasing() {
    let mut generator = MsgIdGen::new();
    let mut last = MsgId::NIL;
    let hops = if cfg!(miri) { 3 } else { 32 };
    for hop in 0..hops {
        // Alternate a clock that jumps back with the real one.
        let (g, ids) = thread::spawn(move || {
            let ids: Vec<MsgId> = (0..PER_THREAD / 10 + 1)
                .map(|i| {
                    if (hop + i) % 2 == 0 {
                        generator.next_at(1_000)
                    } else {
                        generator.next()
                    }
                })
                .collect();
            (generator, ids)
        })
        .join()
        .unwrap();
        generator = g;
        for id in ids {
            assert!(id > last, "hop {hop}: {id} after {last}");
            last = id;
        }
    }
}

#[test]
fn a_generator_handed_over_a_channel_stays_increasing() {
    let (to_worker, worker_rx) = mpsc::channel::<MsgIdGen>();
    let (to_main, main_rx) = mpsc::channel::<(MsgIdGen, MsgId)>();
    let rounds = if cfg!(miri) { 5 } else { 500 };
    let worker = thread::spawn(move || {
        for generator in worker_rx {
            let id = generator.next();
            if to_main.send((generator, id)).is_err() {
                break;
            }
        }
    });
    let mut generator = MsgIdGen::new();
    let mut last = generator.next();
    for _ in 0..rounds {
        to_worker.send(generator).unwrap();
        let (g, theirs) = main_rx.recv().unwrap();
        assert!(theirs > last);
        let ours = g.next();
        assert!(ours > theirs);
        last = ours;
        generator = g;
    }
    drop(to_worker);
    worker.join().unwrap();
}

struct GeneratesOnDrop(mpsc::Sender<MsgId>);

impl Drop for GeneratesOnDrop {
    fn drop(&mut self) {
        // Runs while the thread's locals are being torn down. The kernel's
        // generator has no destructor, so it is still usable here; a
        // `Drop` on `MsgIdGen` would make this panic and abort.
        let _ = self.0.send(MsgId::generate());
    }
}

thread_local! {
    static ON_EXIT: std::cell::RefCell<Option<GeneratesOnDrop>> =
        const { std::cell::RefCell::new(None) };
}

#[test]
fn generate_works_in_a_thread_local_destructor() {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        // Register ON_EXIT before the generator is first touched: locals
        // are destroyed in reverse order, so a generator with a destructor
        // would already be gone when ON_EXIT's destructor runs.
        ON_EXIT.with(|slot| *slot.borrow_mut() = Some(GeneratesOnDrop(tx.clone())));
        let first = MsgId::generate();
        tx.send(first).unwrap();
    })
    .join()
    .expect("thread exit must not panic");
    let first = rx.recv().unwrap();
    let on_exit = rx.recv().expect("the destructor generated an id");
    assert!(on_exit > first);
}

#[test]
fn shared_value_types_are_send_and_sync() {
    fn send_sync<T: Send + Sync + 'static>() {}
    send_sync::<Address>();
    send_sync::<AddrPattern>();
    send_sync::<WorkspaceRef>();
    send_sync::<MsgId>();
    send_sync::<Hash>();
    send_sync::<Kind>();
    send_sync::<Grant>();
    send_sync::<Envelope>();
    send_sync::<LogEntry>();
    send_sync::<ChainHead>();
    send_sync::<h7_kernel::AddressError>();
    send_sync::<h7_kernel::PatternError>();
    send_sync::<h7_kernel::DecodeError>();
    send_sync::<h7_kernel::ChainError>();
    send_sync::<h7_kernel::MsgIdError>();
    send_sync::<h7_kernel::HashError>();
    send_sync::<h7_kernel::WorkspaceError>();
}

#[test]
fn envelopes_built_on_many_threads_get_unique_ids() {
    let ids = on_threads(|i| {
        let from = a("h7://you/laptop/client/tui-1");
        let to = a(&format!("h7://you/laptop/thread/{i}"));
        (0..PER_THREAD / 10 + 1)
            .map(|_| Envelope::new(Kind::Call, from.clone(), to.clone(), Bytes::new()).id)
            .collect::<Vec<_>>()
    });
    let mut seen = HashSet::new();
    for id in ids.into_iter().flatten() {
        assert!(seen.insert(id), "duplicate envelope id {id}");
    }
}

#[test]
fn shared_values_encode_and_match_the_same_on_every_thread() {
    let thread_addr = a("h7://you/laptop/thread/42");
    let envelope = Arc::new(
        Envelope::new(
            Kind::Event,
            thread_addr.clone(),
            a("h7://you/laptop/svc/files"),
            Bytes::from_static(b"payload"),
        )
        .caused_by(MsgId::from_u128(9))
        .with_grant(Grant::Ref(3)),
    );
    let mut prev = genesis_hash(&thread_addr);
    let stored: Vec<Vec<u8>> = (1..=8)
        .map(|seq| {
            let bytes = LogEntry {
                seq,
                prev_hash: prev,
                time_ms: 1_735_084_800_000 + seq,
                cause: None,
                actor: thread_addr.clone(),
                kind: "user_message".into(),
                taint: taint::CLEAN,
                payload: Bytes::from_static(b"hi"),
            }
            .encode_to_vec();
            prev = entry_hash(&bytes);
            bytes
        })
        .collect();
    let stored = Arc::new(stored);
    let pattern =
        Arc::new(AddrPattern::parse("thread/42/**", &thread_addr.node_address()).unwrap());
    let expected_bytes = envelope.encode_to_vec();
    let expected_head = verify_chain(ChainHead::genesis(&thread_addr), &stored).unwrap();

    let results = on_threads({
        let (envelope, stored, pattern, thread_addr) =
            (envelope, stored, pattern, thread_addr.clone());
        move |i| {
            let bytes = envelope.encode_to_vec();
            assert_eq!(Envelope::decode(&bytes).unwrap(), *envelope);
            let head = verify_chain(ChainHead::genesis(&thread_addr), &stored).unwrap();
            let child = thread_addr.child("agent", &i.to_string()).unwrap();
            assert!(pattern.matches(&child));
            assert!(!pattern.matches(&thread_addr.node_address()));
            (bytes, head)
        }
    });
    for (bytes, head) in results {
        assert_eq!(bytes, expected_bytes);
        assert_eq!(head, expected_head);
    }
}
