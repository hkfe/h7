#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Plan 1B Task 1: letters, errors, the store trait, the gate seam and notices.

use std::time::Duration;

use bytes::Bytes;
use h7_errors::codes;
use h7_kernel::error::{ActorFault, KernelError, SendError};
use h7_kernel::gate::Gate;
use h7_kernel::letter::{Body, Letter};
use h7_kernel::notice::{Notice, NoticeSink, TracingNotices};
use h7_kernel::store::{ActorStore, BoxFuture, NewEntry, StoreFault};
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

/// Compile-time facts about the kernel's seams: errors cross threads, the
/// store, gate and notice sink work as trait objects, store futures are
/// `Send`, and the default sink is a sink. It fails by not compiling.
#[test]
fn the_kernel_seams_are_thread_safe_trait_objects() {
    fn error<E: std::error::Error + Send + Sync + 'static>() {}
    error::<SendError>();
    error::<KernelError>();
    error::<ActorFault>();
    error::<StoreFault>();
    fn objects(_: Option<&dyn ActorStore>, _: Option<&dyn Gate<Body>>, _: Option<&dyn NoticeSink>) {
    }
    objects(None, None, None);
    fn send<T: Send>() {}
    send::<BoxFuture<'static, Result<ChainHead, StoreFault>>>();
    fn sink<S: NoticeSink>() {}
    sink::<TracingNotices>();
}

/// A kernel notice takes its next step from its code's spec (error codes
/// spec 7.5), and each kernel code has one of its own.
#[test]
fn an_actor_notice_takes_next_from_its_spec() {
    let kernel: Vec<_> = h7_errors::global()
        .iter()
        .filter(|s| s.area == "kernel")
        .collect();
    assert!(!kernel.is_empty(), "the h7/actor_* codes have specs");
    for spec in kernel {
        let n = Notice::kernel(spec.code, a("h7://t/n/thread/1"), "held");
        assert_eq!(n.code, spec.code.as_str());
        assert_eq!(n.next, spec.next, "{}", spec.code);
        assert!(!n.next.is_empty(), "{} has no next step", spec.code);
    }
    let cold = Notice::kernel(codes::ACTOR_COLD, a("h7://t/n/thread/1"), "held");
    assert_eq!(
        cold.next,
        "messages to it answer busy until the hold ends; h7 log shows the cause"
    );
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
