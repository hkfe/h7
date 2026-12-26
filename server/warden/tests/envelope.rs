#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use bytes::Bytes;
use h7_identity::{KeyKind, Keypair, Keyring, Level, Limits, Tools, TrustedIssuers, mint};
use h7_kernel::{Address, Envelope, Grant, Kind};
use h7_warden::{
    Action, Classify, Decision, GrantSeen, MemoryAudit, MemoryBudgets, Origin, Paths, Refusal,
    StaticWorkspaces, Warden, WardenConfig, WardenGate,
};

const NOW_MS: u64 = 500_000;

struct ByPayload;

impl Classify<Bytes> for ByPayload {
    fn action(&self, env: &Envelope<Bytes>) -> Action {
        match &env.payload[..] {
            b"spawn" => Action::Spawn,
            b"bash" => Action::Tool {
                name: "Bash".into(),
                paths: Paths::Unknown,
                web: false,
            },
            _ => Action::Call,
        }
    }
}

struct Fx {
    warden: Arc<Warden>,
    audit: Arc<MemoryAudit>,
    grant: Grant,
    node: Keypair,
    _home: tempfile::TempDir,
}

fn fx() -> Fx {
    fx_with(WardenConfig::default())
}

fn fx_with(config: WardenConfig) -> Fx {
    let home = tempfile::tempdir().unwrap();
    let issuer = Keypair::from_seed(KeyKind::Node, &[1; 32]);
    let node = Keypair::from_seed(KeyKind::Node, &[2; 32]);
    let mut issuers = TrustedIssuers::new();
    issuers.trust(issuer.public());
    let mut keyring = Keyring::open(home.path()).unwrap();
    keyring.add(node.public(), KeyKind::Node, "desk").unwrap();
    keyring
        .add(
            Keypair::from_seed(KeyKind::Client, &[3; 32]).public(),
            KeyKind::Client,
            "tui-1",
        )
        .unwrap();
    let audit = Arc::new(MemoryAudit::new(64));
    let warden = Arc::new(Warden::new(
        issuers,
        keyring,
        Arc::new(StaticWorkspaces::new()),
        Arc::new(MemoryBudgets::new()),
        audit.clone(),
        config,
    ));
    let limits = Limits {
        owner: "you".into(),
        tools: Tools::only(["Read"]),
        workspace: None,
        token_budget: None,
        wall_budget_ms: None,
        concurrency: None,
        isolation: Level::I0,
        expires_at: 1_000,
    };
    let grant = Grant::Token(Bytes::from(mint(&issuer, &limits).unwrap().into_bytes()));
    Fx {
        warden,
        audit,
        grant,
        node,
        _home: home,
    }
}

fn a(s: &str) -> Address {
    s.parse().unwrap()
}

fn thread() -> Address {
    a("h7://you/laptop/thread/1")
}

fn files() -> Address {
    a("h7://you/laptop/svc/files")
}

fn env(kind: Kind, from: Address, to: Address, payload: &'static str) -> Envelope<Bytes> {
    Envelope::new(kind, from, to, Bytes::from_static(payload.as_bytes()))
}

fn check(f: &Fx, e: Envelope<Bytes>) -> Result<Option<h7_warden::Admitted>, Refusal> {
    f.warden
        .check_envelope(e, Origin::Local, &ByPayload, NOW_MS)
        .map(|c| c.into_parts().1)
}

fn call(f: &Fx, kind: Kind) -> Envelope<Bytes> {
    env(kind, thread(), files(), "").with_grant(f.grant.clone())
}

#[test]
fn a_call_is_admitted_and_its_reply_goes_back_once() {
    let f = fx();
    let c = call(&f, Kind::Call);
    let id = c.id;
    assert!(check(&f, c).unwrap().is_some());
    let wrong_way = env(Kind::Reply, thread(), files(), "").caused_by(id);
    assert_eq!(check(&f, wrong_way).unwrap_err(), Refusal::UnknownCause);
    let reply = env(Kind::Reply, files(), thread(), "").caused_by(id);
    assert!(
        check(&f, reply).unwrap().is_none(),
        "follow-ups carry no Admitted"
    );
    let second = env(Kind::Reply, files(), thread(), "").caused_by(id);
    assert_eq!(
        check(&f, second).unwrap_err(),
        Refusal::UnknownCause,
        "a call is answered once"
    );
    assert_eq!(
        check(&f, env(Kind::Reply, files(), thread(), "")).unwrap_err(),
        Refusal::UnknownCause
    );
}

#[test]
fn the_classifier_decides_the_action() {
    let f = fx();
    let bash = env(Kind::Call, thread(), files(), "bash").with_grant(f.grant.clone());
    assert_eq!(
        check(&f, bash).unwrap_err(),
        Refusal::ToolNotGranted("Bash".into())
    );
    let no_grant = env(Kind::Call, thread(), files(), "");
    assert_eq!(check(&f, no_grant).unwrap_err(), Refusal::GrantMissing);
}

#[test]
fn streams_carry_chunks_both_ways_and_events_until_closed() {
    let f = fx();
    let open = call(&f, Kind::StreamOpen);
    let id = open.id;
    assert!(check(&f, open).unwrap().is_some());
    check(
        &f,
        env(Kind::StreamChunk, thread(), files(), "").caused_by(id),
    )
    .unwrap();
    check(
        &f,
        env(Kind::StreamChunk, files(), thread(), "").caused_by(id),
    )
    .unwrap();
    check(&f, env(Kind::Event, files(), thread(), "").caused_by(id)).unwrap();
    assert_eq!(
        check(&f, env(Kind::Event, thread(), files(), "").caused_by(id)).unwrap_err(),
        Refusal::UnknownCause
    );
    let stranger = a("h7://you/laptop/thread/2");
    assert_eq!(
        check(
            &f,
            env(Kind::StreamChunk, stranger, files(), "").caused_by(id)
        )
        .unwrap_err(),
        Refusal::UnknownCause
    );
    assert_eq!(
        check(&f, env(Kind::Reply, files(), thread(), "").caused_by(id)).unwrap_err(),
        Refusal::UnknownCause,
        "a stream is not answered with a reply"
    );
    check(
        &f,
        env(Kind::StreamClose, files(), thread(), "").caused_by(id),
    )
    .unwrap();
    assert_eq!(
        check(
            &f,
            env(Kind::StreamChunk, thread(), files(), "").caused_by(id)
        )
        .unwrap_err(),
        Refusal::UnknownCause
    );
    assert_eq!(
        check(&f, env(Kind::Event, files(), thread(), "").caused_by(id)).unwrap_err(),
        Refusal::UnknownCause
    );
}

#[test]
fn chunks_and_events_need_a_stream() {
    let f = fx();
    let c = call(&f, Kind::Call);
    let id = c.id;
    check(&f, c).unwrap();
    for kind in [Kind::StreamChunk, Kind::StreamClose, Kind::Event] {
        assert_eq!(
            check(&f, env(kind, files(), thread(), "").caused_by(id)).unwrap_err(),
            Refusal::UnknownCause,
            "{kind:?} on a plain call"
        );
    }
    check(&f, env(Kind::Reply, files(), thread(), "").caused_by(id)).unwrap();
}

#[test]
fn only_the_caller_can_cancel() {
    let f = fx();
    let c = call(&f, Kind::Call);
    let id = c.id;
    check(&f, c).unwrap();
    assert_eq!(
        check(&f, env(Kind::Cancel, files(), thread(), "").caused_by(id)).unwrap_err(),
        Refusal::UnknownCause
    );
    check(&f, env(Kind::Cancel, thread(), files(), "").caused_by(id)).unwrap();
    assert_eq!(
        check(&f, env(Kind::Reply, files(), thread(), "").caused_by(id)).unwrap_err(),
        Refusal::UnknownCause
    );
}

#[test]
fn a_stream_can_be_cancelled_by_its_opener() {
    let f = fx();
    let open = call(&f, Kind::StreamOpen);
    let id = open.id;
    check(&f, open).unwrap();
    check(&f, env(Kind::Cancel, thread(), files(), "").caused_by(id)).unwrap();
    assert_eq!(
        check(&f, env(Kind::Event, files(), thread(), "").caused_by(id)).unwrap_err(),
        Refusal::UnknownCause
    );
}

#[test]
fn ack_and_busy_never_reach_the_warden() {
    let f = fx();
    for kind in [Kind::Ack, Kind::Busy] {
        assert_eq!(
            check(&f, env(kind, thread(), files(), "")).unwrap_err(),
            Refusal::LinkControl
        );
        assert_eq!(
            f.audit.last().unwrap().decision,
            Decision::Refused {
                code: "h7/link_control"
            }
        );
    }
}

#[test]
fn remote_follow_ups_are_bound_to_their_link() {
    let f = fx();
    let c = call(&f, Kind::Call);
    let id = c.id;
    check(&f, c).unwrap();
    let link = Origin::Remote {
        link: 7,
        peer: f.node.public(),
    };
    let forged = env(Kind::Cancel, thread(), files(), "").caused_by(id);
    let err = f
        .warden
        .check_envelope(forged, link, &ByPayload, NOW_MS)
        .unwrap_err();
    assert_eq!(err, Refusal::GrantSenderMismatch("laptop".into()));
}

#[test]
fn a_remote_reply_from_the_bound_node_is_admitted() {
    let f = fx();
    let desk = a("h7://you/desk/svc/files");
    let c = env(Kind::Call, thread(), desk.clone(), "").with_grant(f.grant.clone());
    let id = c.id;
    check(&f, c).unwrap();
    let link = Origin::Remote {
        link: 7,
        peer: f.node.public(),
    };
    let reply = env(Kind::Reply, desk, thread(), "").caused_by(id);
    let checked = f
        .warden
        .check_envelope(reply, link, &ByPayload, NOW_MS)
        .unwrap();
    assert!(checked.admitted().is_none());
    assert_eq!(checked.envelope().cause, Some(id));
}

#[test]
fn only_known_node_keys_are_admitted_as_peers() {
    let f = fx();
    f.warden.admit_peer(&f.node.public()).unwrap();
    let client = Keypair::from_seed(KeyKind::Client, &[3; 32]).public();
    assert!(matches!(
        f.warden.admit_peer(&client),
        Err(Refusal::GrantSenderMismatch(_))
    ));
    let stranger = Keypair::from_seed(KeyKind::Node, &[9; 32]).public();
    let err = f.warden.admit_peer(&stranger).unwrap_err();
    assert_eq!(
        err,
        Refusal::GrantSenderMismatch(stranger.fingerprint().to_string()),
        "the refusal names the fingerprint, never the key bytes"
    );
}

#[test]
fn the_gate_admits_or_returns_a_code() {
    let f = fx();
    let gate = WardenGate::new(f.warden.clone(), Arc::new(ByPayload)).with_clock(|| NOW_MS);
    let ok = gate.admit(call(&f, Kind::Call), None).unwrap();
    assert_eq!(ok.from, thread());
    let (code, message) = gate
        .admit(env(Kind::Call, thread(), files(), ""), None)
        .unwrap_err();
    assert_eq!(code, "h7/grant_missing");
    assert!(!message.is_empty());
    let remote = Some((1, f.node.public().to_bytes()));
    let (code, _) = gate.admit(call(&f, Kind::Call), remote).unwrap_err();
    assert_eq!(code, "h7/grant_sender_mismatch");
}

#[test]
fn the_gate_is_send_and_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<WardenGate<Bytes>>();
}

#[test]
fn a_reused_id_cannot_steal_another_pairs_call() {
    let f = fx();
    let c = call(&f, Kind::Call);
    let id = c.id;
    check(&f, c).unwrap();
    let other = a("h7://you/laptop/thread/2");
    let mut copy = env(Kind::Call, other.clone(), files(), "").with_grant(f.grant.clone());
    copy.id = id;
    check(&f, copy).unwrap();
    check(&f, env(Kind::Reply, files(), thread(), "").caused_by(id)).unwrap();
    check(&f, env(Kind::Reply, files(), other, "").caused_by(id)).unwrap();
}

#[test]
fn a_busy_retry_of_a_closing_envelope_is_admitted_again() {
    let f = fx();
    let c = call(&f, Kind::Call);
    let id = c.id;
    check(&f, c).unwrap();
    let reply = env(Kind::Reply, files(), thread(), "").caused_by(id);
    let reply_id = reply.id;
    check(&f, reply.clone()).unwrap();
    check(&f, reply).unwrap();
    assert_eq!(
        check(&f, env(Kind::Reply, files(), thread(), "").caused_by(id)).unwrap_err(),
        Refusal::UnknownCause,
        "a different reply to the same call is refused"
    );
    let mut as_cancel = env(Kind::Cancel, thread(), files(), "").caused_by(id);
    as_cancel.id = reply_id;
    assert_eq!(check(&f, as_cancel).unwrap_err(), Refusal::UnknownCause);
}

#[test]
fn a_busy_subscription_survives_newer_calls() {
    let f = fx_with(WardenConfig {
        open_calls: 4,
        ..WardenConfig::default()
    });
    let open = call(&f, Kind::StreamOpen);
    let id = open.id;
    check(&f, open).unwrap();
    for _ in 0..8 {
        check(&f, call(&f, Kind::Call)).unwrap();
        check(&f, env(Kind::Event, files(), thread(), "").caused_by(id)).unwrap();
    }
}

#[test]
fn abandoned_calls_age_out() {
    let f = fx_with(WardenConfig {
        open_calls: 4,
        ..WardenConfig::default()
    });
    let c = call(&f, Kind::Call);
    let id = c.id;
    check(&f, c).unwrap();
    for _ in 0..4 {
        check(&f, call(&f, Kind::Call)).unwrap();
    }
    assert_eq!(
        check(&f, env(Kind::Reply, files(), thread(), "").caused_by(id)).unwrap_err(),
        Refusal::UnknownCause
    );
}

#[test]
fn follow_ups_are_audited() {
    let f = fx();
    let c = call(&f, Kind::Call);
    let id = c.id;
    check(&f, c).unwrap();
    let reply = env(Kind::Reply, files(), thread(), "").caused_by(id);
    let reply_id = reply.id;
    check(&f, reply).unwrap();
    let last = f.audit.last().unwrap();
    assert_eq!(last.kind, "reply");
    assert_eq!(last.msg_id, reply_id.to_bytes());
    assert_eq!(last.decision, Decision::Admitted);
    assert_eq!(last.issuer, None);
    assert_eq!(last.grant, GrantSeen::None);
    let stray = env(Kind::Reply, files(), thread(), "").caused_by(id);
    check(&f, stray).unwrap_err();
    assert_eq!(
        f.audit.last().unwrap().decision,
        Decision::Refused {
            code: "h7/unknown_cause"
        }
    );
    assert_eq!(f.audit.entries().len(), 3);
}

#[test]
fn a_refused_call_opens_nothing() {
    let f = fx();
    let c = env(Kind::Call, thread(), files(), "");
    let id = c.id;
    check(&f, c).unwrap_err();
    assert_eq!(
        check(&f, env(Kind::Reply, files(), thread(), "").caused_by(id)).unwrap_err(),
        Refusal::UnknownCause
    );
}

fn answer(f: &Fx) {
    let c = call(f, Kind::Call);
    let id = c.id;
    check(f, c).unwrap();
    check(f, env(Kind::Reply, files(), thread(), "").caused_by(id)).unwrap();
}

fn small() -> WardenConfig {
    WardenConfig {
        open_calls: 4,
        closed_memory: 4,
        ..WardenConfig::default()
    }
}

#[test]
fn a_long_call_survives_answered_calls() {
    let f = fx_with(small());
    let c = call(&f, Kind::Call);
    let id = c.id;
    check(&f, c).unwrap();
    for _ in 0..16 {
        answer(&f);
    }
    check(&f, env(Kind::Reply, files(), thread(), "").caused_by(id)).unwrap();
}

#[test]
fn a_quiet_subscription_survives_answered_calls() {
    let f = fx_with(small());
    let open = call(&f, Kind::StreamOpen);
    let id = open.id;
    check(&f, open).unwrap();
    for _ in 0..16 {
        answer(&f);
    }
    check(&f, env(Kind::Event, files(), thread(), "").caused_by(id)).unwrap();
}

#[test]
fn a_busy_retry_is_admitted_after_the_live_entry_is_gone() {
    let f = fx_with(small());
    let c = call(&f, Kind::Call);
    let id = c.id;
    check(&f, c).unwrap();
    let reply = env(Kind::Reply, files(), thread(), "").caused_by(id);
    check(&f, reply.clone()).unwrap();
    for _ in 0..8 {
        check(&f, call(&f, Kind::Call)).unwrap();
    }
    check(&f, reply).unwrap();
}

#[test]
fn closers_are_remembered_up_to_closed_memory() {
    let f = fx_with(WardenConfig {
        closed_memory: 1,
        ..WardenConfig::default()
    });
    let c = call(&f, Kind::Call);
    let id = c.id;
    check(&f, c).unwrap();
    let reply = env(Kind::Reply, files(), thread(), "").caused_by(id);
    check(&f, reply.clone()).unwrap();
    answer(&f);
    assert_eq!(check(&f, reply).unwrap_err(), Refusal::UnknownCause);
}

#[test]
fn a_resent_call_does_not_reopen_an_answered_call() {
    let f = fx();
    let c = call(&f, Kind::Call);
    let id = c.id;
    check(&f, c.clone()).unwrap();
    let reply = env(Kind::Reply, files(), thread(), "").caused_by(id);
    check(&f, reply.clone()).unwrap();
    assert!(
        check(&f, c).unwrap().is_some(),
        "the resend is still admitted"
    );
    assert_eq!(
        check(&f, env(Kind::Reply, files(), thread(), "").caused_by(id)).unwrap_err(),
        Refusal::UnknownCause,
        "a call is answered once, even after a resend"
    );
    check(&f, reply).unwrap();
}

#[test]
fn the_gate_refuses_a_malformed_remote_key_without_echoing_it() {
    let f = fx();
    let gate = WardenGate::new(f.warden.clone(), Arc::new(ByPayload)).with_clock(|| NOW_MS);
    let mut weak = [0u8; 32];
    weak[0] = 1;
    let (code, message) = gate
        .admit(call(&f, Kind::Call), Some((1, weak)))
        .unwrap_err();
    assert_eq!(code, "h7/grant_sender_mismatch");
    let hex: String = weak.iter().map(|b| format!("{b:02x}")).collect();
    assert!(!message.contains(&hex), "{message}");
}
