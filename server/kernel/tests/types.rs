#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Plan 1B Task 1: letters, errors, the store trait, the gate seam and notices.

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use h7_kernel::error::{ActorFault, KernelError, SendError};
use h7_kernel::gate::Gate;
use h7_kernel::letter::{Body, Letter};
use h7_kernel::notice::{Notice, NoticeSink, TracingNotices, codes, next_step};
use h7_kernel::store::{ActorStore, BoxFuture, NewEntry, Since, StoreFault};
use h7_kernel::{Address, ChainHead, Envelope, Kind, MsgId};

fn a(s: &str) -> Address {
    s.parse().unwrap()
}

fn letter(body: Body) -> Letter {
    Envelope::new(
        Kind::Call,
        a("h7://t/n/client/1"),
        a("h7://t/n/thread/1"),
        body,
    )
}

#[test]
fn a_local_body_gives_its_value_back() {
    let body = Body::local(41_u32);
    assert!(body.is::<u32>());
    assert!(!body.is::<String>());
    assert_eq!(body.get::<u32>(), Some(&41));
    assert_eq!(body.get::<String>(), None);
    assert_eq!(
        Body::wire(vec![1]).get::<u32>(),
        None,
        "a wire body holds no local value"
    );
    assert_eq!(body.take::<u32>().unwrap(), 41);
}

#[test]
fn taking_the_wrong_type_returns_the_body() {
    let body = Body::local(String::from("x"));
    let back = body.take::<u32>().unwrap_err();
    assert_eq!(back.take::<String>().unwrap(), "x");
    let wire = Body::wire(Bytes::from_static(b"pb"));
    assert_eq!(wire.as_wire().unwrap(), &Bytes::from_static(b"pb"));
    assert!(
        wire.take::<Bytes>().is_err(),
        "wire bytes are not a local value"
    );
}

#[test]
fn body_debug_never_prints_the_value() {
    assert_eq!(format!("{:?}", Body::wire(vec![1, 2, 3])), "Wire(3 bytes)");
    assert_eq!(format!("{:?}", Body::local(7_u8)), "Local(..)");
}

#[test]
fn busy_hands_the_letter_back() {
    let l = letter(Body::local(()));
    let id = l.id;
    let err = SendError::Busy {
        retry_after: Duration::from_millis(3),
        letter: Box::new(l),
    };
    assert_eq!(err.retry_after(), Some(Duration::from_millis(3)));
    assert!(err.to_string().contains("h7://t/n/thread/1"));
    assert_eq!(err.into_letter().unwrap().id, id);
    let refused = SendError::Refused {
        code: "h7/grant_missing",
        message: "no grant".into(),
    };
    assert_eq!(refused.retry_after(), None);
    assert!(refused.into_letter().is_none());
}

#[test]
fn errors_are_send_and_sync() {
    fn check<E: std::error::Error + Send + Sync + 'static>() {}
    check::<SendError>();
    check::<KernelError>();
    check::<ActorFault>();
    check::<StoreFault>();
}

#[derive(Debug, thiserror::Error)]
#[error("disk on fire")]
struct Fire;

#[test]
fn faults_keep_their_code_and_source() {
    let f = StoreFault::failed("h7/internal", Fire);
    assert_eq!(f.to_string(), "h7/internal: disk on fire");
    let a: ActorFault = f.into();
    assert!(matches!(
        a,
        ActorFault::Store(StoreFault::Failed {
            code: "h7/internal",
            ..
        })
    ));
    let b = ActorFault::failed("h7/internal", Fire);
    assert!(std::error::Error::source(&b).is_some());
    let busy = StoreFault::Busy {
        retry_after: Duration::from_millis(50),
    };
    assert!(busy.to_string().contains("50ms"));
}

#[test]
fn new_entry_builders_set_the_header() {
    let actor = a("h7://t/n/thread/1");
    let cause = MsgId::generate();
    let e = NewEntry::new(actor.clone(), "send", Bytes::from_static(b"hi"))
        .caused_by(cause)
        .with_taint(4);
    assert_eq!(
        (e.actor, e.kind.as_str(), e.cause, e.taint),
        (actor, "send", Some(cause), 4)
    );
    assert_eq!(e.payload, Bytes::from_static(b"hi"));
}

/// The trait is object safe and its futures are Send.
struct Genesis;

impl ActorStore for Genesis {
    fn append<'a>(
        &'a self,
        addr: &'a Address,
        _entry: &'a NewEntry,
    ) -> BoxFuture<'a, Result<ChainHead, StoreFault>> {
        Box::pin(async move {
            Ok(ChainHead {
                seq: 1,
                hash: h7_kernel::genesis_hash(addr),
            })
        })
    }
    fn head<'a>(&'a self, addr: &'a Address) -> BoxFuture<'a, Result<ChainHead, StoreFault>> {
        Box::pin(async move { Ok(ChainHead::genesis(addr)) })
    }
    fn since<'a>(
        &'a self,
        _addr: &'a Address,
        _have: ChainHead,
        _max: usize,
    ) -> BoxFuture<'a, Result<Since, StoreFault>> {
        Box::pin(async {
            Ok(Since::Entries {
                entries: vec![],
                more: false,
            })
        })
    }
    fn flush<'a>(&'a self, _addr: &'a Address) -> BoxFuture<'a, Result<(), StoreFault>> {
        Box::pin(async { Ok(()) })
    }
    fn evict(&self, _addr: &Address) -> bool {
        true
    }
}

#[tokio::test]
async fn the_store_trait_is_object_safe() {
    let store: Arc<dyn ActorStore> = Arc::new(Genesis);
    let t = a("h7://t/n/thread/9");
    assert_eq!(store.head(&t).await.unwrap(), ChainHead::genesis(&t));
    let entry = NewEntry::new(t.clone(), "k", Bytes::new());
    let fut = store.append(&t, &entry);
    fn is_send<T: Send>(_: &T) {}
    is_send(&fut);
    assert_eq!(fut.await.unwrap().seq, 1);
    assert!(store.evict(&t));
}

struct RefuseAll;

impl Gate<Body> for RefuseAll {
    fn admit(
        &self,
        _env: Letter,
        _remote: Option<(u64, [u8; 32])>,
    ) -> Result<Letter, (&'static str, String)> {
        Err(("h7/grant_missing", "no grant".into()))
    }
}

#[test]
fn the_gate_is_object_safe() {
    let gate: Arc<dyn Gate<Body>> = Arc::new(RefuseAll);
    let (code, _) = gate.admit(letter(Body::local(())), None).unwrap_err();
    assert_eq!(code, "h7/grant_missing");
}

#[test]
fn kernel_codes_are_registry_shaped_and_have_next_steps() {
    for code in codes::ALL {
        let rest = code.strip_prefix("h7/").unwrap();
        assert!(
            rest.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'),
            "{code}"
        );
        assert!(!next_step(code).is_empty());
        assert_ne!(
            next_step(code),
            next_step("h7/not_a_kernel_code"),
            "{code} has its own next step"
        );
    }
    let n = Notice::kernel(codes::ACTOR_COLD, a("h7://t/n/thread/1"), "held");
    assert_eq!(n.next, next_step(codes::ACTOR_COLD));
    assert_eq!(n.detail, "held");
}

#[test]
fn the_default_sink_is_a_notice_sink() {
    fn sink<S: NoticeSink>(_: &S) {}
    sink(&TracingNotices);
    let n = Notice::new("h7/internal", a("h7://t/n/thread/1"), "x", "y");
    assert_eq!(
        (n.code, n.detail.as_str(), n.next),
        ("h7/internal", "x", "y")
    );
    // The tracing path runs without a subscriber and never panics.
    TracingNotices.notice(n.clone());
    let dynamic: Arc<dyn NoticeSink> = Arc::new(TracingNotices);
    dynamic.notice(Notice::kernel(
        codes::ACTOR_FAILED,
        a("h7://t/n/thread/1"),
        "wake failed",
    ));
}

#[test]
fn a_new_entry_debug_hides_its_payload() {
    let entry = NewEntry::new(a("h7://t/n/thread/1"), "msg", "secret message text");
    let shown = format!("{entry:?}");
    assert!(!shown.contains("secret"), "{shown}");
    assert!(shown.contains("<19 bytes>"), "{shown}");
    assert!(shown.contains("actor"), "{shown}");
    assert!(shown.contains("\"msg\""), "{shown}");
}
