// Security track, item warden-replay-coded, part B: replay and
// confusion attacks on `Warden::check` (Plan 4 Task 11) and
// `Warden::check_envelope` (Task 12), every refusal audited with its exact
// code and never the token bytes or reference value.
//
// Written against the Task 10, 11 and 12 Interfaces before those tasks
// landed, so the whole file is compiled out with `cfg(any())`. When
// `server/warden/src/warden.rs` and `envelope.rs` are on core-0.6: delete
// the `cfg` line below, add the `allow` back as an inner attribute, fix
// any interface drift, and run it on the devbox.
#![cfg(any())]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use bytes::Bytes;
use h7_identity::{KeyKind, Keypair, Keyring, Level, Limits, Tools, TrustedIssuers, mint};
use h7_kernel::{Address, Envelope, Grant, Kind, MsgId};
use h7_warden::{
    Action, Admitted, AuditEntry, Classify, Decision, GrantSeen, MemoryAudit, MemoryBudgets,
    Origin, PathAccess, Paths, Refusal, Request, StaticWorkspaces, Warden, WardenConfig,
};

const NOW_MS: u64 = 500_000;
const EXPIRES_S: u64 = 1_000;
const THREAD: &str = "h7://you/laptop/thread/1";
const OTHER_THREAD: &str = "h7://you/laptop/thread/2";
const FILES: &str = "h7://you/laptop/svc/files";
const REMOTE_THREAD: &str = "h7://you/desk/thread/9";

struct Fx {
    warden: Arc<Warden>,
    audit: Arc<MemoryAudit>,
    issuer: Keypair,
    desk: Keypair,
    attic: Keypair,
    _home: tempfile::TempDir,
}

fn fx() -> Fx {
    let home = tempfile::tempdir().unwrap();
    let issuer = Keypair::from_seed(KeyKind::Node, &[1; 32]);
    let desk = Keypair::from_seed(KeyKind::Node, &[2; 32]);
    let attic = Keypair::from_seed(KeyKind::Node, &[4; 32]);
    let mut issuers = TrustedIssuers::new();
    issuers.trust(issuer.public());
    let mut keyring = Keyring::open(home.path()).unwrap();
    keyring.add(desk.public(), KeyKind::Node, "desk").unwrap();
    keyring.add(attic.public(), KeyKind::Node, "attic").unwrap();
    let audit = Arc::new(MemoryAudit::new(256));
    let warden = Arc::new(Warden::new(
        issuers,
        keyring,
        Arc::new(StaticWorkspaces::new()),
        Arc::new(MemoryBudgets::new()),
        audit.clone(),
        WardenConfig::default(),
    ));
    Fx {
        warden,
        audit,
        issuer,
        desk,
        attic,
        _home: home,
    }
}

fn limits() -> Limits {
    Limits {
        owner: "you".into(),
        tools: Tools::only(["Read"]),
        workspace: None,
        token_budget: None,
        wall_budget_ms: None,
        concurrency: None,
        isolation: Level::I0,
        expires_at: EXPIRES_S,
    }
}

fn token_bytes(f: &Fx, l: &Limits) -> Bytes {
    Bytes::from(mint(&f.issuer, l).unwrap().into_bytes())
}

fn token(f: &Fx, l: &Limits) -> Grant {
    Grant::Token(token_bytes(f, l))
}

fn reference(g: &Grant) -> (Grant, u64) {
    match g {
        Grant::Token(b) => {
            let r = h7_identity::grant_ref(b);
            (Grant::Ref(r), r)
        }
        _ => panic!("not a token"),
    }
}

fn a(s: &str) -> Address {
    s.parse().unwrap()
}

fn remote(f: &Fx, link: u64) -> Origin {
    Origin::Remote {
        link,
        peer: f.desk.public(),
    }
}

fn req_check(
    f: &Fx,
    id: MsgId,
    origin: Origin,
    from: &str,
    to: &str,
    grant: &Grant,
    action: &Action,
    now_ms: u64,
) -> Result<Admitted, Refusal> {
    let (from, to) = (a(from), a(to));
    let req = Request {
        kind: Kind::Call,
        msg_id: id,
        from: &from,
        to: &to,
        origin,
        grant,
        action,
    };
    f.warden.check(&req, now_ms)
}

fn call(f: &Fx, origin: Origin, from: &str, grant: &Grant) -> Result<Admitted, Refusal> {
    req_check(
        f,
        MsgId::generate(),
        origin,
        from,
        FILES,
        grant,
        &Action::Call,
        NOW_MS,
    )
}

/// The last audit entry must be this refusal, and no audit entry may hold
/// the token bytes or the reference value in any rendering.
fn assert_audited(f: &Fx, want: &Refusal, secrets: &[&[u8]], refs: &[u64]) {
    let last = f.audit.last().expect("every check is audited");
    assert_eq!(
        last.decision,
        Decision::Refused { code: want.code() },
        "audited code"
    );
    assert_no_secrets(&f.audit.entries(), secrets, refs);
}

fn assert_no_secrets(entries: &[AuditEntry], secrets: &[&[u8]], refs: &[u64]) {
    for e in entries {
        let shown = format!("{e:?}");
        for s in secrets {
            let hex: String = s.iter().map(|b| format!("{b:02x}")).collect();
            assert!(
                !shown.contains(&hex[..32.min(hex.len())]),
                "token hex in audit: {shown}"
            );
            let lossy = String::from_utf8_lossy(s);
            assert!(
                lossy.len() < 16 || !shown.contains(lossy.as_ref()),
                "token bytes in audit"
            );
        }
        for r in refs {
            for form in [r.to_string(), format!("{r:x}"), format!("{r:016x}")] {
                assert!(!shown.contains(&form), "ref value {form} in audit: {shown}");
            }
        }
    }
}

// ---------------------------------------------------------------------
// Rule 3: a Grant::Ref only works for the sender and link that sent the
// token
// ---------------------------------------------------------------------

#[test]
fn a_ref_sent_on_another_link_is_unknown() {
    let f = fx();
    let g = token(&f, &limits());
    let (r, rv) = reference(&g);
    call(&f, remote(&f, 1), REMOTE_THREAD, &g).unwrap();
    call(&f, remote(&f, 1), REMOTE_THREAD, &r).unwrap();
    let err = call(&f, remote(&f, 2), REMOTE_THREAD, &r).unwrap_err();
    assert_eq!(err, Refusal::GrantUnknownRef);
    assert_eq!(err.code(), "h7/grant_unknown_ref");
    let Grant::Token(bytes) = &g else {
        unreachable!()
    };
    assert_audited(&f, &err, &[bytes], &[rv]);
    assert_eq!(f.audit.last().unwrap().grant, GrantSeen::Ref);
}

#[test]
fn a_ref_sent_by_another_sender_on_the_same_link_is_unknown() {
    let f = fx();
    let g = token(&f, &limits());
    let (r, rv) = reference(&g);
    call(&f, remote(&f, 1), REMOTE_THREAD, &g).unwrap();
    let err = call(&f, remote(&f, 1), "h7://you/desk/thread/10", &r).unwrap_err();
    assert_eq!(err, Refusal::GrantUnknownRef);
    assert_audited(&f, &err, &[], &[rv]);
    // Local senders too.
    call(&f, Origin::Local, THREAD, &g).unwrap();
    assert_eq!(
        call(&f, Origin::Local, OTHER_THREAD, &r).unwrap_err(),
        Refusal::GrantUnknownRef
    );
}

#[test]
fn a_ref_after_link_closed_is_unknown() {
    let f = fx();
    let g = token(&f, &limits());
    let (r, rv) = reference(&g);
    call(&f, remote(&f, 1), REMOTE_THREAD, &g).unwrap();
    f.warden.link_closed(1);
    let err = call(&f, remote(&f, 1), REMOTE_THREAD, &r).unwrap_err();
    assert_eq!(err, Refusal::GrantUnknownRef);
    assert_audited(&f, &err, &[], &[rv]);
    // A reconnect resends the token and the ref works again.
    call(&f, remote(&f, 3), REMOTE_THREAD, &g).unwrap();
    call(&f, remote(&f, 3), REMOTE_THREAD, &r).unwrap();
}

#[test]
fn a_ref_before_any_token_is_unknown() {
    let f = fx();
    let g = token(&f, &limits());
    let (r, rv) = reference(&g);
    for origin in [Origin::Local, remote(&f, 1)] {
        let from = if origin == Origin::Local {
            THREAD
        } else {
            REMOTE_THREAD
        };
        let err = call(&f, origin, from, &r).unwrap_err();
        assert_eq!(err, Refusal::GrantUnknownRef);
        assert_audited(&f, &err, &[], &[rv]);
    }
    // A guessed ref value is no better.
    for guess in [0, 1, u64::MAX, rv ^ 1] {
        assert_eq!(
            call(&f, Origin::Local, THREAD, &Grant::Ref(guess)).unwrap_err(),
            Refusal::GrantUnknownRef
        );
    }
}

// ---------------------------------------------------------------------
// Rule 1: a token replayed on another link by another node
// ---------------------------------------------------------------------

#[test]
fn a_token_replayed_by_another_node_is_a_sender_mismatch() {
    let f = fx();
    let g = token(&f, &limits());
    call(&f, remote(&f, 1), REMOTE_THREAD, &g).unwrap();
    // attic captured desk's envelope and replays it on its own link,
    // still claiming to be desk.
    let attic_link = Origin::Remote {
        link: 2,
        peer: f.attic.public(),
    };
    let err = call(&f, attic_link, REMOTE_THREAD, &g).unwrap_err();
    assert_eq!(err, Refusal::GrantSenderMismatch("desk".into()));
    assert_eq!(err.code(), "h7/grant_sender_mismatch");
    let Grant::Token(bytes) = &g else {
        unreachable!()
    };
    assert_audited(&f, &err, &[bytes], &[]);
    // The ref is refused the same way: binding runs before the cache.
    let (r, _) = reference(&g);
    assert!(matches!(
        call(&f, attic_link, REMOTE_THREAD, &r),
        Err(Refusal::GrantSenderMismatch(_))
    ));
    // An unknown node key is refused too.
    let stranger = Origin::Remote {
        link: 5,
        peer: Keypair::from_seed(KeyKind::Node, &[9; 32]).public(),
    };
    assert!(matches!(
        call(&f, stranger, REMOTE_THREAD, &g),
        Err(Refusal::GrantSenderMismatch(_))
    ));
}

#[test]
fn a_client_key_cannot_act_as_a_node() {
    let f = fx();
    let g = token(&f, &limits());
    let client = Origin::Remote {
        link: 6,
        peer: Keypair::from_seed(KeyKind::Client, &[2; 32]).public(),
    };
    assert!(matches!(
        call(&f, client, REMOTE_THREAD, &g),
        Err(Refusal::GrantSenderMismatch(_))
    ));
}

// ---------------------------------------------------------------------
// Rule 3: expiry is re-checked on every envelope, cached or not
// ---------------------------------------------------------------------

#[test]
fn a_cached_grant_past_its_expiry_is_refused_on_every_envelope() {
    let f = fx();
    let g = token(&f, &limits());
    let (r, rv) = reference(&g);
    call(&f, Origin::Local, THREAD, &g).unwrap();
    let edge = EXPIRES_S * 1000;
    for (grant, label) in [(&g, "token"), (&r, "ref")] {
        for now in [edge + 1_000, edge + 60_000, u64::MAX] {
            let err = req_check(
                &f,
                MsgId::generate(),
                Origin::Local,
                THREAD,
                FILES,
                grant,
                &Action::Call,
                now,
            )
            .unwrap_err();
            assert_eq!(err, Refusal::GrantExpired, "{label} at {now}");
            assert_audited(&f, &err, &[], &[rv]);
        }
    }
    // Time going back does not revive a refusal into a cached pass for a
    // different sender: the ref is still bound.
    assert_eq!(
        call(&f, Origin::Local, OTHER_THREAD, &r).unwrap_err(),
        Refusal::GrantUnknownRef
    );
}

// ---------------------------------------------------------------------
// Rule 2 and decision 8: spawns are charged once per MsgId
// ---------------------------------------------------------------------

fn spawn_limits(children: u32) -> Limits {
    let mut l = limits();
    l.concurrency = Some(children);
    l
}

fn spawn(f: &Fx, id: MsgId, g: &Grant) -> Result<Admitted, Refusal> {
    req_check(
        f,
        id,
        Origin::Local,
        THREAD,
        FILES,
        g,
        &Action::Spawn,
        NOW_MS,
    )
}

#[test]
fn a_retried_spawn_is_charged_once_and_returns_the_same_admitted() {
    let f = fx();
    let g = token(&f, &spawn_limits(1));
    let id = MsgId::generate();
    let first = spawn(&f, id, &g).unwrap();
    for _ in 0..5 {
        let again = spawn(&f, id, &g).unwrap();
        assert_eq!(again.msg_id, first.msg_id);
        assert_eq!(again.charge, first.charge);
        assert_eq!(again.taint, first.taint);
        assert_eq!(again.paths, first.paths);
    }
    // Only one slot was taken: a fresh id is over the limit.
    let err = spawn(&f, MsgId::generate(), &g).unwrap_err();
    assert_eq!(err, Refusal::Concurrency(1));
    assert_eq!(err.code(), "h7/budget_concurrency");
    assert_audited(&f, &err, &[], &[]);
}

#[test]
fn a_new_msg_id_with_the_same_grant_is_charged_again() {
    let f = fx();
    let g = token(&f, &spawn_limits(2));
    spawn(&f, MsgId::generate(), &g).unwrap();
    spawn(&f, MsgId::generate(), &g).unwrap();
    let err = spawn(&f, MsgId::generate(), &g).unwrap_err();
    assert_eq!(err, Refusal::Concurrency(2));
}

#[test]
fn release_returns_the_slot_once() {
    let f = fx();
    let g = token(&f, &spawn_limits(1));
    let first = spawn(&f, MsgId::generate(), &g).unwrap();
    f.warden.release(&first);
    let second = spawn(&f, MsgId::generate(), &g).unwrap();
    assert!(matches!(
        spawn(&f, MsgId::generate(), &g),
        Err(Refusal::Concurrency(1))
    ));
    // Releasing the first again must not free the second's slot.
    f.warden.release(&first);
    assert!(
        matches!(
            spawn(&f, MsgId::generate(), &g),
            Err(Refusal::Concurrency(1))
        ),
        "a double release frees a slot it does not own"
    );
    f.warden.release(&second);
    spawn(&f, MsgId::generate(), &g).unwrap();
}

#[test]
fn a_refused_spawn_is_not_remembered_as_admitted() {
    let f = fx();
    let g = token(&f, &spawn_limits(1));
    spawn(&f, MsgId::generate(), &g).unwrap();
    let id = MsgId::generate();
    assert!(spawn(&f, id, &g).is_err());
    // The retry of a refused spawn is checked again, not replayed as Ok.
    assert!(spawn(&f, id, &g).is_err());
}

#[test]
fn a_spawn_id_replayed_by_another_sender_is_not_a_free_pass() {
    let f = fx();
    let g = token(&f, &spawn_limits(1));
    let id = MsgId::generate();
    spawn(&f, id, &g).unwrap();
    // Another thread reuses the id with no grant: it must not get the
    // first sender's Admitted back.
    let err = req_check(
        &f,
        id,
        Origin::Local,
        OTHER_THREAD,
        FILES,
        &Grant::None,
        &Action::Spawn,
        NOW_MS,
    );
    assert!(err.is_err(), "spawn memory must be keyed by sender too");
}

// ---------------------------------------------------------------------
// Rules 4, 5, 7: owner, isolation, tools, paths
// ---------------------------------------------------------------------

#[test]
fn a_grant_for_another_owner_is_refused() {
    let f = fx();
    let g = token(&f, &limits());
    let err = req_check(
        &f,
        MsgId::generate(),
        Origin::Local,
        THREAD,
        "h7://mallory/laptop/svc/files",
        &g,
        &Action::Call,
        NOW_MS,
    )
    .unwrap_err();
    assert_eq!(err, Refusal::GrantOwnerMismatch("you".into()));
    assert_eq!(err.code(), "h7/grant_owner_mismatch");
    assert_audited(&f, &err, &[], &[]);
}

#[test]
fn i3_and_i4_are_refused_never_weakened() {
    let f = fx();
    for level in [Level::I3, Level::I4] {
        let mut l = limits();
        l.isolation = level;
        let err = call(&f, Origin::Local, THREAD, &token(&f, &l)).unwrap_err();
        assert_eq!(err, Refusal::IsolationUnavailable(level.to_string()));
        assert_eq!(err.code(), "h7/isolation_unavailable");
        assert_audited(&f, &err, &[], &[]);
    }
}

#[test]
fn a_tool_outside_the_grant_is_refused_at_i0_and_i1() {
    let f = fx();
    for level in [Level::I0, Level::I1] {
        let mut l = limits();
        l.isolation = level;
        let g = token(&f, &l);
        let bash = Action::Tool {
            name: "Bash".into(),
            paths: Paths::None,
            web: false,
        };
        let err = req_check(
            &f,
            MsgId::generate(),
            Origin::Local,
            THREAD,
            FILES,
            &g,
            &bash,
            NOW_MS,
        )
        .unwrap_err();
        assert_eq!(err, Refusal::ToolNotGranted("Bash".into()), "{level}");
        assert_eq!(err.code(), "h7/tool_not_granted");
        assert_audited(&f, &err, &[], &[]);
    }
}

#[test]
fn unknown_paths_are_refused_at_i1() {
    let f = fx();
    let mut l = limits();
    l.isolation = Level::I1;
    l.tools = Tools::All;
    let g = token(&f, &l);
    let shell = Action::Tool {
        name: "Bash".into(),
        paths: Paths::Unknown,
        web: false,
    };
    let err = req_check(
        &f,
        MsgId::generate(),
        Origin::Local,
        THREAD,
        FILES,
        &g,
        &shell,
        NOW_MS,
    )
    .unwrap_err();
    assert_eq!(err, Refusal::ToolPathsUnknown("Bash".into()));
    assert_eq!(err.code(), "h7/tool_paths_unknown");
    assert_audited(&f, &err, &[], &[]);
    // And a listed path with no workspace in the grant.
    let read = Action::Tool {
        name: "Read".into(),
        paths: Paths::Listed(vec![PathAccess::read("a")]),
        web: false,
    };
    let err = req_check(
        &f,
        MsgId::generate(),
        Origin::Local,
        THREAD,
        FILES,
        &g,
        &read,
        NOW_MS,
    )
    .unwrap_err();
    assert_eq!(err.code(), "h7/no_workspace");
}

#[test]
fn a_missing_or_broken_grant_is_coded() {
    let f = fx();
    let err = call(&f, Origin::Local, THREAD, &Grant::None).unwrap_err();
    assert_eq!(err.code(), "h7/grant_missing");
    assert_audited(&f, &err, &[], &[]);
    let junk = vec![0xA5u8; 200];
    let err = call(
        &f,
        Origin::Local,
        THREAD,
        &Grant::Token(Bytes::from(junk.clone())),
    )
    .unwrap_err();
    assert_eq!(err.code(), "h7/grant_invalid");
    assert_audited(&f, &err, &[&junk], &[]);
    let stranger = Keypair::from_seed(KeyKind::Node, &[9; 32]);
    let t = Bytes::from(mint(&stranger, &limits()).unwrap().into_bytes());
    let err = call(&f, Origin::Local, THREAD, &Grant::Token(t.clone())).unwrap_err();
    assert_eq!(err.code(), "h7/grant_untrusted");
    assert_audited(&f, &err, &[&t], &[]);
}

// ---------------------------------------------------------------------
// Task 12 kind table: follow-ups need a cause this Warden admitted
// ---------------------------------------------------------------------

struct AllCalls;

impl Classify<Bytes> for AllCalls {
    fn action(&self, _env: &Envelope<Bytes>) -> Action {
        Action::Call
    }
}

fn env(kind: Kind, from: &str, to: &str) -> Envelope<Bytes> {
    Envelope::new(kind, a(from), a(to), Bytes::new())
}

fn send(f: &Fx, e: Envelope<Bytes>) -> Result<Option<Admitted>, Refusal> {
    f.warden
        .check_envelope(e, Origin::Local, &AllCalls, NOW_MS)
        .map(|c| c.into_parts().1)
}

fn open(f: &Fx, kind: Kind) -> MsgId {
    let e = env(kind, THREAD, FILES).with_grant(token(&f, &limits()));
    let id = e.id;
    send(f, e).unwrap().expect("an opener carries Admitted");
    id
}

fn refused_unknown_cause(f: &Fx, e: Envelope<Bytes>, case: &str) {
    let err = send(f, e).expect_err(case);
    assert_eq!(err, Refusal::UnknownCause, "{case}");
    assert_eq!(err.code(), "h7/unknown_cause");
    assert_audited(f, &err, &[], &[]);
}

#[test]
fn a_follow_up_with_an_unknown_cause_is_refused() {
    let f = fx();
    let never = MsgId::generate();
    for kind in [
        Kind::Reply,
        Kind::StreamChunk,
        Kind::StreamClose,
        Kind::Cancel,
        Kind::Event,
    ] {
        refused_unknown_cause(&f, env(kind, FILES, THREAD).caused_by(never), "unknown");
        refused_unknown_cause(&f, env(kind, FILES, THREAD), "no cause");
    }
}

#[test]
fn a_follow_up_to_a_closed_cause_is_refused() {
    let f = fx();
    let c = open(&f, Kind::Call);
    send(&f, env(Kind::Reply, FILES, THREAD).caused_by(c)).unwrap();
    for kind in [Kind::Reply, Kind::Cancel, Kind::StreamChunk] {
        refused_unknown_cause(&f, env(kind, FILES, THREAD).caused_by(c), "after reply");
    }
    let s = open(&f, Kind::StreamOpen);
    send(&f, env(Kind::StreamClose, FILES, THREAD).caused_by(s)).unwrap();
    for kind in [
        Kind::StreamChunk,
        Kind::Event,
        Kind::StreamClose,
        Kind::Cancel,
    ] {
        refused_unknown_cause(&f, env(kind, FILES, THREAD).caused_by(s), "after close");
    }
    let c = open(&f, Kind::Call);
    send(&f, env(Kind::Cancel, THREAD, FILES).caused_by(c)).unwrap();
    refused_unknown_cause(
        &f,
        env(Kind::Reply, FILES, THREAD).caused_by(c),
        "after cancel",
    );
}

#[test]
fn a_follow_up_in_the_wrong_direction_is_refused() {
    let f = fx();
    let c = open(&f, Kind::Call);
    refused_unknown_cause(
        &f,
        env(Kind::Reply, THREAD, FILES).caused_by(c),
        "reply by caller",
    );
    refused_unknown_cause(
        &f,
        env(Kind::Cancel, FILES, THREAD).caused_by(c),
        "cancel by callee",
    );
    let s = open(&f, Kind::StreamOpen);
    refused_unknown_cause(
        &f,
        env(Kind::Event, THREAD, FILES).caused_by(s),
        "event by subscriber",
    );
    refused_unknown_cause(
        &f,
        env(Kind::Reply, FILES, THREAD).caused_by(s),
        "reply to a stream",
    );
    // A chunk on a plain call is not a stream.
    refused_unknown_cause(
        &f,
        env(Kind::StreamChunk, FILES, THREAD).caused_by(c),
        "chunk on a call",
    );
}

#[test]
fn a_follow_up_from_a_third_actor_is_refused() {
    let f = fx();
    let c = open(&f, Kind::Call);
    let s = open(&f, Kind::StreamOpen);
    let third = "h7://you/laptop/svc/exec";
    for (kind, cause) in [
        (Kind::Reply, c),
        (Kind::Cancel, c),
        (Kind::StreamChunk, s),
        (Kind::StreamClose, s),
        (Kind::Event, s),
    ] {
        refused_unknown_cause(
            &f,
            env(kind, third, THREAD).caused_by(cause),
            "third to caller",
        );
        refused_unknown_cause(
            &f,
            env(kind, OTHER_THREAD, FILES).caused_by(cause),
            "third to callee",
        );
        refused_unknown_cause(
            &f,
            env(kind, FILES, OTHER_THREAD).caused_by(cause),
            "callee to third",
        );
    }
    // The real reply still goes through after all that.
    send(&f, env(Kind::Reply, FILES, THREAD).caused_by(c)).unwrap();
}

#[test]
fn ack_and_busy_are_link_control() {
    let f = fx();
    for kind in [Kind::Ack, Kind::Busy] {
        let e = env(kind, THREAD, FILES).with_grant(token(&f, &limits()));
        let err = send(&f, e).unwrap_err();
        assert_eq!(err, Refusal::LinkControl);
        assert_eq!(err.code(), "h7/link_control");
        assert_audited(&f, &err, &[], &[]);
    }
}

#[test]
fn a_remote_follow_up_is_bound_to_its_link() {
    let f = fx();
    let c = open(&f, Kind::Call);
    // attic forges files' reply on its own link.
    let attic = Origin::Remote {
        link: 9,
        peer: f.attic.public(),
    };
    let forged = env(Kind::Reply, FILES, THREAD).caused_by(c);
    let err = f
        .warden
        .check_envelope(forged, attic, &AllCalls, NOW_MS)
        .unwrap_err();
    assert!(matches!(err, Refusal::GrantSenderMismatch(_)));
    assert_audited(&f, &err, &[], &[]);
}
