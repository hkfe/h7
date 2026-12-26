#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Plan 1B Task 12: letters for another node go to the remote link, after a
//! busy probe and the gate; local letters stay local.

mod common;

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use bytes::Bytes;
use common::*;
use h7_kernel::gate::Gate;
use h7_kernel::remote::{LinkError, RemoteLink};
use h7_kernel::{Address, Body, Envelope, Kernel, KernelConfig, Kind, Letter, SendError};

/// How `FakeLink::send` fails.
const OK: u8 = 0;
const REFUSE: u8 = 1;
const NO_ROUTE: u8 = 2;
const STOPPED: u8 = 3;

#[derive(Default)]
struct FakeLink {
    full: AtomicBool,
    /// What `busy` answers when `full` (7 ms when unset).
    busy_for: Mutex<Option<Duration>>,
    fail: AtomicU8,
    sent: Mutex<Vec<Letter>>,
    /// The gate's count at each `send`, to pin that the gate ran first.
    gate: OnceLock<Arc<Count>>,
    seen_at_send: Mutex<Vec<u64>>,
    sends: AtomicU64,
    stops: AtomicU64,
}

impl RemoteLink for FakeLink {
    fn busy(&self, _to: &Address) -> Option<Duration> {
        self.full.load(Ordering::SeqCst).then(|| {
            self.busy_for
                .lock()
                .unwrap()
                .unwrap_or(Duration::from_millis(7))
        })
    }

    fn send(&self, letter: Letter) -> Result<(), LinkError> {
        self.sends.fetch_add(1, Ordering::SeqCst);
        if let Some(gate) = self.gate.get() {
            self.seen_at_send
                .lock()
                .unwrap()
                .push(gate.seen.load(Ordering::SeqCst));
        }
        match self.fail.load(Ordering::SeqCst) {
            REFUSE => {
                return Err(LinkError::Refused {
                    code: "h7/test_encode",
                    message: "no codec".into(),
                });
            }
            NO_ROUTE => return Err(LinkError::NoRoute { to: letter.to }),
            STOPPED => return Err(LinkError::Stopped),
            OK => {}
            other => panic!("unknown failure mode {other}"),
        }
        self.sent.lock().unwrap().push(letter);
        Ok(())
    }

    fn stop(&self) {
        self.stops.fetch_add(1, Ordering::SeqCst);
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
    kernel_at("h7://t/n")
}

fn kernel_at(local: &str) -> (Kernel, Arc<FakeLink>, Arc<Count>) {
    let (link, gate) = (Arc::new(FakeLink::default()), Arc::new(Count::default()));
    let _ = link.gate.set(gate.clone());
    let cfg = KernelConfig::new(Arc::new(MemStore::new()), gate.clone())
        .with_remote(a(local), link.clone());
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
    assert_eq!(
        *link.seen_at_send.lock().unwrap(),
        vec![1],
        "the gate ran before the link's send"
    );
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
    link.fail.store(REFUSE, Ordering::SeqCst);
    let err = k.router().send(wire_letter(far())).unwrap_err();
    assert!(matches!(
        err,
        SendError::Refused {
            code: "h7/test_encode",
            ..
        }
    ));
    assert_eq!(
        k.stats().undelivered,
        1,
        "a checked letter the link drops is counted"
    );
}

#[tokio::test]
async fn link_no_route_and_stopped_map_one_to_one() {
    let (k, link, _) = kernel();
    link.fail.store(NO_ROUTE, Ordering::SeqCst);
    let err = k.router().send(wire_letter(far())).unwrap_err();
    assert!(
        matches!(&err, SendError::NoRoute { to } if *to == far()),
        "{err:?}"
    );
    link.fail.store(STOPPED, Ordering::SeqCst);
    let err = k.router().send(wire_letter(far())).unwrap_err();
    assert!(matches!(err, SendError::Stopped), "{err:?}");
    assert_eq!(k.stats().undelivered, 2);
    assert!(link.sent.lock().unwrap().is_empty());
}

#[tokio::test]
async fn link_busy_is_clamped_like_local_busy() {
    let (k, link, gate) = kernel();
    link.full.store(true, Ordering::SeqCst);
    for (given, want) in [
        (Duration::ZERO, Duration::from_millis(1)),
        (Duration::from_secs(60), Duration::from_secs(5)),
    ] {
        *link.busy_for.lock().unwrap() = Some(given);
        let Err(SendError::Busy { retry_after, .. }) = k.router().send(wire_letter(far())) else {
            panic!("expected busy");
        };
        assert_eq!(retry_after, want, "link said {given:?}");
    }
    assert_eq!(gate.seen.load(Ordering::SeqCst), 0);
    assert_eq!(k.stats().undelivered, 0, "busy letters were never checked");
}

#[tokio::test]
async fn a_dropped_kernel_answers_stopped_without_the_link() {
    let (k, link, gate) = kernel();
    let router = k.router();
    drop(k);
    assert_eq!(
        link.stops.load(Ordering::SeqCst),
        1,
        "the link is told to stop"
    );
    let err = router.send(wire_letter(far())).unwrap_err();
    assert!(matches!(err, SendError::Stopped), "{err:?}");
    assert_eq!(
        link.sends.load(Ordering::SeqCst),
        0,
        "the link is untouched"
    );
    assert_eq!(gate.seen.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn with_remote_takes_the_node_of_a_longer_address() {
    let (k, link, _) = kernel_at("h7://t/n/thread/9");
    assert_eq!(append_ok(&k, &thread(1), "here").await, 1);
    assert!(
        link.sent.lock().unwrap().is_empty(),
        "h7://t/n/... is local"
    );
    k.router().send(wire_letter(far())).unwrap();
    assert_eq!(link.sent.lock().unwrap().len(), 1);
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
