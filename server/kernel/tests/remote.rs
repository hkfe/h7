#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Plan 1B Task 12: letters for another node go to the remote link, after a
//! busy probe and the gate; local letters stay local.

mod common;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use common::*;
use h7_kernel::gate::Gate;
use h7_kernel::remote::{LinkError, RemoteLink};
use h7_kernel::{Address, Body, Envelope, Kernel, KernelConfig, Kind, Letter, SendError};

#[derive(Default)]
struct FakeLink {
    full: AtomicBool,
    refuse: AtomicBool,
    sent: Mutex<Vec<Letter>>,
}

impl RemoteLink for FakeLink {
    fn busy(&self, _to: &Address) -> Option<Duration> {
        self.full
            .load(Ordering::SeqCst)
            .then_some(Duration::from_millis(7))
    }

    fn send(&self, letter: Letter) -> Result<(), LinkError> {
        if self.refuse.load(Ordering::SeqCst) {
            return Err(LinkError::Refused {
                code: "h7/test_encode",
                message: "no codec".into(),
            });
        }
        self.sent.lock().unwrap().push(letter);
        Ok(())
    }
}

/// Counts letters; refuses them all when `refuse` is set.
#[derive(Default)]
struct Count {
    seen: AtomicU64,
    refuse: AtomicBool,
}

impl Gate<Body> for Count {
    fn admit(
        &self,
        env: Letter,
        _remote: Option<(u64, [u8; 32])>,
    ) -> Result<Letter, (&'static str, String)> {
        self.seen.fetch_add(1, Ordering::SeqCst);
        if self.refuse.load(Ordering::SeqCst) {
            return Err(("h7/test_refused", "no".into()));
        }
        Ok(env)
    }
}

fn kernel() -> (Kernel, Arc<FakeLink>, Arc<Count>) {
    let (link, gate) = (Arc::new(FakeLink::default()), Arc::new(Count::default()));
    let cfg = KernelConfig::new(Arc::new(MemStore::new()), gate.clone())
        .with_remote(a("h7://t/n"), link.clone());
    let k = Kernel::start(cfg).unwrap();
    register_threads(&k, Arc::new(AtomicU64::new(0)));
    (k, link, gate)
}

fn far() -> Address {
    a("h7://t/other/thread/1")
}

fn wire_letter(to: Address) -> Letter {
    Envelope::new(
        Kind::Call,
        client(),
        to,
        Body::wire(Bytes::from_static(b"pb")),
    )
}

#[tokio::test]
async fn a_letter_for_another_node_goes_to_the_link_after_the_gate() {
    let (k, link, gate) = kernel();
    k.router().send(wire_letter(far())).unwrap();
    assert_eq!(
        gate.seen.load(Ordering::SeqCst),
        1,
        "the sending node's Warden sees it"
    );
    let sent = link.sent.lock().unwrap();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].to, far());
    assert_eq!(
        sent[0].payload.as_wire().unwrap(),
        &Bytes::from_static(b"pb"),
        "the kernel never re-encodes"
    );
    assert_eq!(k.stats().live, 0, "nothing woke locally");
}

#[tokio::test]
async fn another_owner_is_remote_too() {
    let (k, link, _) = kernel();
    k.router()
        .send(wire_letter(a("h7://u/n/thread/1")))
        .unwrap();
    assert_eq!(link.sent.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_full_link_answers_busy_before_the_gate() {
    let (k, link, gate) = kernel();
    link.full.store(true, Ordering::SeqCst);
    let l = wire_letter(far());
    let id = l.id;
    let Err(SendError::Busy {
        retry_after,
        letter,
    }) = k.router().send(l)
    else {
        panic!("expected busy");
    };
    assert_eq!(
        (retry_after, letter.id),
        (Duration::from_millis(7), id),
        "the same letter comes back"
    );
    assert_eq!(
        gate.seen.load(Ordering::SeqCst),
        0,
        "unchecked, so a resend passes the gate once"
    );
    link.full.store(false, Ordering::SeqCst);
    k.router().send(*letter).unwrap();
    assert_eq!(gate.seen.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_refused_letter_never_reaches_the_link() {
    let (k, link, gate) = kernel();
    gate.refuse.store(true, Ordering::SeqCst);
    let err = k.router().send(wire_letter(far())).unwrap_err();
    assert!(matches!(
        err,
        SendError::Refused {
            code: "h7/test_refused",
            ..
        }
    ));
    assert!(link.sent.lock().unwrap().is_empty());
}

#[tokio::test]
async fn link_errors_reach_the_sender() {
    let (k, link, _) = kernel();
    link.refuse.store(true, Ordering::SeqCst);
    let err = k.router().send(wire_letter(far())).unwrap_err();
    assert!(matches!(
        err,
        SendError::Refused {
            code: "h7/test_encode",
            ..
        }
    ));
}

#[tokio::test]
async fn local_addresses_stay_local() {
    let (k, link, _) = kernel();
    assert_eq!(append_ok(&k, &thread(1), "here").await, 1);
    assert!(link.sent.lock().unwrap().is_empty());
}

#[tokio::test]
async fn remote_input_for_another_node_is_not_forwarded() {
    let (k, link, gate) = kernel();
    let err = k
        .router()
        .send_remote(wire_letter(far()), 3, [9; 32])
        .unwrap_err();
    assert!(matches!(err, SendError::NoRoute { .. }));
    assert!(link.sent.lock().unwrap().is_empty());
    assert_eq!(gate.seen.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn without_a_link_other_nodes_have_no_route() {
    let (fx, _) = start(8);
    let err = fx.kernel.router().send(wire_letter(far())).unwrap_err();
    assert!(matches!(err, SendError::NoRoute { .. }));
}
