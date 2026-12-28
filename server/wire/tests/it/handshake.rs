#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use h7_identity::{KeyKind, Keypair};
use h7_kernel::{Address, Envelope, Kind};
use h7_wire::handshake::{
    FEATURES, HANDSHAKE_ADDR, LocalHello, MAX_VER, MIN_VER, Peer, PeerKind, REFUSAL_CODE_MAX,
    REFUSAL_TEXT_MAX, accept_handshake, check_features, client_version, dial_handshake,
    pick_version,
};
use h7_wire::pb::{self, handshake_msg::Msg};
use h7_wire::{Conn, Side, WireError};
use prost::Message;

const T: Duration = Duration::from_secs(5);

fn a(s: &str) -> Address {
    s.parse().unwrap()
}

fn key() -> Arc<Keypair> {
    Arc::new(Keypair::generate(KeyKind::Node).unwrap())
}

fn local(node: &str) -> LocalHello {
    LocalHello::new(a(node), key())
}

async fn run(
    d: &LocalHello,
    acc: &LocalHello,
    admit: bool,
) -> (Result<Peer, WireError>, Result<Peer, WireError>) {
    let (mut cd, mut ca) = Conn::pair(8);
    let allow = move |_: &Peer| admit;
    tokio::join!(
        dial_handshake(&mut cd, d, T),
        accept_handshake(&mut ca, acc, T, &allow)
    )
}

fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| (*s).to_owned()).collect()
}

#[tokio::test]
async fn both_sides_learn_each_other() {
    let d = local("h7://o/laptop");
    let acc = local("h7://o/desk");
    let (pd, pa) = run(&d, &acc, true).await;
    let (pd, pa) = (pd.unwrap(), pa.unwrap());
    assert_eq!(
        (pd.kind, pd.addr.clone(), pd.node.clone()),
        (PeerKind::Node, acc.node.clone(), acc.node.clone())
    );
    assert_eq!(pd.key, acc.key.public());
    assert_eq!(pa.node, d.node);
    assert_eq!(pa.key, d.key.public());
    assert_eq!(pd.ver, 1);
    assert_eq!(
        pd.features,
        FEATURES.iter().map(|s| (*s).to_owned()).collect()
    );
    assert!(pa.speaks_for(&a("h7://o/laptop/thread/9")));
    assert!(!pa.speaks_for(&a("h7://o/desk/thread/9")));
}

#[tokio::test]
async fn a_client_proves_its_own_key_and_address() {
    let me = a("h7://o/desk/client/tui-1");
    let c = LocalHello::client(
        me.clone(),
        Arc::new(Keypair::generate(KeyKind::Client).unwrap()),
    );
    let acc = local("h7://o/desk");
    let (pd, pa) = run(&c, &acc, true).await;
    let pa = pa.unwrap();
    assert_eq!(
        (pa.kind, pa.addr.clone(), pa.node.clone()),
        (PeerKind::Client, me, a("h7://o/desk"))
    );
    assert_eq!(pa.key, c.key.public());
    assert!(pa.speaks_for(&a("h7://o/desk/client/tui-1/view/2")));
    assert!(
        !pa.speaks_for(&a("h7://o/desk/thread/1")),
        "a client speaks only for its own address"
    );
    assert_eq!(pd.unwrap().kind, PeerKind::Node);
}

#[tokio::test]
async fn a_client_address_on_another_node_is_refused() {
    let c = LocalHello::client(a("h7://o/laptop/client/tui-1"), key());
    let (pd, pa) = run(&c, &local("h7://o/desk"), true).await;
    assert_eq!(pa.unwrap_err().code(), "h7/wire_handshake");
    assert!(
        matches!(pd.unwrap_err(), WireError::Refused { ref code, .. } if code == "h7/wire_handshake")
    );
}

#[tokio::test]
async fn unknown_features_are_ignored() {
    let mut d = local("h7://o/laptop");
    d.features.push("future.thing".into());
    let acc = local("h7://o/desk");
    let (pd, pa) = run(&d, &acc, true).await;
    assert!(!pd.unwrap().features.contains("future.thing"));
    assert!(!pa.unwrap().features.contains("future.thing"));
}

#[tokio::test]
async fn acceptor_requiring_a_missing_feature_refuses_with_a_code() {
    let d = local("h7://o/laptop");
    let mut acc = local("h7://o/desk");
    acc.features.push("x.required".into());
    acc.required.push("x.required".into());
    let (pd, pa) = run(&d, &acc, true).await;
    let (ed, ea) = (pd.unwrap_err(), pa.unwrap_err());
    assert_eq!(ed.code(), "h7/wire_feature_missing");
    assert_eq!(ea.code(), "h7/wire_feature_missing");
    assert!(
        matches!(ed, WireError::MissingFeature { ref feature, missing_on: Side::Local } if feature == "x.required")
    );
    assert!(matches!(
        ea,
        WireError::MissingFeature {
            missing_on: Side::Remote,
            ..
        }
    ));
}

#[tokio::test]
async fn dialer_requiring_a_missing_feature_refuses_with_a_code() {
    let mut d = local("h7://o/laptop");
    d.features.push("y.required".into());
    d.required.push("y.required".into());
    let acc = local("h7://o/desk");
    let (pd, pa) = run(&d, &acc, true).await;
    assert!(matches!(
        pd.unwrap_err(),
        WireError::MissingFeature {
            missing_on: Side::Remote,
            ..
        }
    ));
    assert!(matches!(
        pa.unwrap_err(),
        WireError::MissingFeature {
            missing_on: Side::Local,
            ..
        }
    ));
}

#[tokio::test]
async fn admission_can_refuse() {
    let (pd, pa) = run(&local("h7://o/laptop"), &local("h7://o/desk"), false).await;
    assert_eq!(pd.unwrap_err().code(), "h7/wire_not_admitted");
    assert_eq!(pa.unwrap_err().code(), "h7/wire_not_admitted");
}

#[tokio::test]
async fn a_tls_key_that_differs_is_refused() {
    let d = local("h7://o/laptop");
    let acc = local("h7://o/desk");
    let (mut cd, mut ca) = Conn::pair(8);
    ca.info.tls_peer_key = Some(
        Keypair::generate(KeyKind::Node)
            .unwrap()
            .public()
            .to_bytes(),
    );
    let allow = |_: &Peer| true;
    let (pd, pa) = tokio::join!(
        dial_handshake(&mut cd, &d, T),
        accept_handshake(&mut ca, &acc, T, &allow)
    );
    assert_eq!(pa.unwrap_err().code(), "h7/wire_peer_key");
    let ed = pd.unwrap_err();
    assert!(matches!(ed, WireError::Refused { ref code, .. } if code == "h7/wire_peer_key"));
}

#[tokio::test]
async fn different_channel_bindings_break_the_proof() {
    // As if the handshake were relayed from one TLS session onto another.
    let d = local("h7://o/laptop");
    let acc = local("h7://o/desk");
    let (mut cd, mut ca) = Conn::pair(8);
    cd.info.channel_binding = Some([1; 32]);
    ca.info.channel_binding = Some([2; 32]);
    let allow = |_: &Peer| true;
    let (pd, pa) = tokio::join!(
        dial_handshake(&mut cd, &d, T),
        accept_handshake(&mut ca, &acc, T, &allow)
    );
    assert_eq!(pd.unwrap_err().code(), "h7/wire_bad_proof");
    assert_eq!(pa.unwrap_err().code(), "h7/wire_bad_proof");
}

/// The envelope kind each handshake message travels as.
fn kind_of(msg: &Msg) -> Kind {
    match msg {
        Msg::Hello(_) => Kind::Call,
        Msg::Welcome(_) => Kind::Reply,
        Msg::Proof(_) | Msg::Refusal(_) => Kind::Event,
    }
}

fn raw_to(kind: Kind, msg: Msg, from: &str, to: &str) -> Envelope {
    let body = pb::HandshakeMsg { msg: Some(msg) }.encode_to_vec();
    Envelope::new(kind, a(from), a(to), Bytes::from(body))
}

fn raw(msg: Msg, from: &str) -> Envelope {
    raw_to(kind_of(&msg), msg, from, HANDSHAKE_ADDR)
}

fn decode(env: &Envelope) -> Msg {
    pb::HandshakeMsg::decode(env.payload.as_ref())
        .unwrap()
        .msg
        .unwrap()
}

#[tokio::test]
async fn a_relay_that_edits_the_hello_breaks_the_proof() {
    let mut d = local("h7://o/laptop");
    d.features.push("x.req".into());
    d.required.push("x.req".into());
    let mut acc = local("h7://o/desk");
    acc.features.push("x.req".into());
    let (mut cd, mut r1) = Conn::pair(8);
    let (mut r2, mut ca) = Conn::pair(8);
    tokio::spawn(async move {
        // Strip the dialer's required features, then pass everything else through.
        let mut hello = r1.rx.recv().await.unwrap().unwrap();
        let Msg::Hello(mut h) = decode(&hello) else {
            panic!("hello")
        };
        h.required.clear();
        hello.payload = Bytes::from(
            pb::HandshakeMsg {
                msg: Some(Msg::Hello(h)),
            }
            .encode_to_vec(),
        );
        r2.tx.send(hello).await.unwrap();
        loop {
            tokio::select! {
                Ok(Some(e)) = r2.rx.recv() => if r1.tx.send(e).await.is_err() { break },
                Ok(Some(e)) = r1.rx.recv() => if r2.tx.send(e).await.is_err() { break },
                else => break,
            }
        }
    });
    let allow = |_: &Peer| true;
    let (pd, pa) = tokio::join!(
        dial_handshake(&mut cd, &d, T),
        accept_handshake(&mut ca, &acc, T, &allow)
    );
    assert_eq!(pd.unwrap_err().code(), "h7/wire_bad_proof");
    assert_eq!(pa.unwrap_err().code(), "h7/wire_bad_proof");
}

#[tokio::test]
async fn a_forged_proof_is_refused() {
    let acc = local("h7://o/desk");
    let claimed = Keypair::generate(KeyKind::Node).unwrap();
    let actual = Keypair::generate(KeyKind::Node).unwrap();
    let (mut cd, mut ca) = Conn::pair(8);
    let allow = |_: &Peer| true;
    let forger = async {
        let hello = pb::Hello {
            min_ver: 1,
            max_ver: 1,
            node_key: Bytes::copy_from_slice(&claimed.public().to_bytes()),
            features: strings(FEATURES),
            nonce: Bytes::from(vec![1u8; 32]),
            node: "h7://o/laptop".into(),
            kind: pb::PeerKind::Node as i32,
            ..Default::default()
        };
        cd.tx
            .send(raw(Msg::Hello(hello), "h7://o/laptop"))
            .await
            .unwrap();
        let Msg::Welcome(w) = decode(&cd.rx.recv().await.unwrap().unwrap()) else {
            panic!("welcome")
        };
        let Msg::Proof(_) = decode(&cd.rx.recv().await.unwrap().unwrap()) else {
            panic!("acceptor proof")
        };
        let sig = actual.sign(&w.nonce);
        cd.tx
            .send(raw(
                Msg::Proof(pb::Proof {
                    proof: Bytes::copy_from_slice(&sig),
                }),
                "h7://o/laptop",
            ))
            .await
            .unwrap();
    };
    let (_, pa) = tokio::join!(forger, accept_handshake(&mut ca, &acc, T, &allow));
    assert_eq!(pa.unwrap_err().code(), "h7/wire_bad_proof");
}

#[tokio::test]
async fn no_common_version_is_refused() {
    let acc = local("h7://o/desk");
    let k = Keypair::generate(KeyKind::Node).unwrap();
    let (mut cd, mut ca) = Conn::pair(8);
    let allow = |_: &Peer| true;
    let old = async {
        let hello = pb::Hello {
            min_ver: 7,
            max_ver: 9,
            node_key: Bytes::copy_from_slice(&k.public().to_bytes()),
            nonce: Bytes::from(vec![2u8; 32]),
            node: "h7://o/laptop".into(),
            kind: pb::PeerKind::Node as i32,
            ..Default::default()
        };
        cd.tx
            .send(raw(Msg::Hello(hello), "h7://o/laptop"))
            .await
            .unwrap();
        decode(&cd.rx.recv().await.unwrap().unwrap())
    };
    let (reply, pa) = tokio::join!(old, accept_handshake(&mut ca, &acc, T, &allow));
    assert_eq!(pa.unwrap_err().code(), "h7/wire_version");
    assert!(matches!(reply, Msg::Refusal(r) if r.code == "h7/wire_version"));
}

#[tokio::test(start_paused = true)]
async fn a_silent_peer_times_out() {
    let acc = local("h7://o/desk");
    let (_cd, mut ca) = Conn::pair(8);
    let allow = |_: &Peer| true;
    let err = accept_handshake(&mut ca, &acc, T, &allow)
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        WireError::Timeout {
            during: "handshake",
            ..
        }
    ));
}

#[test]
fn version_and_feature_rules() {
    assert_eq!(pick_version((1, 3), (2, 5)).unwrap(), 3);
    assert_eq!(
        pick_version((1, 1), (2, 2)).unwrap_err().code(),
        "h7/wire_version"
    );
    let offered = strings(&["a", "b"]);
    let ok = check_features((&offered, &[]), (&strings(&["b", "c"]), &strings(&["b"]))).unwrap();
    assert_eq!(ok.into_iter().collect::<Vec<_>>(), vec!["b".to_owned()]);
    let err = check_features((&offered, &strings(&["z"])), (&offered, &[])).unwrap_err();
    assert!(matches!(
        err,
        WireError::MissingFeature {
            missing_on: Side::Remote,
            ..
        }
    ));
}

fn hand_hello(k: &Keypair, kind: i32, node: &str, addr: &str) -> pb::Hello {
    pb::Hello {
        min_ver: 1,
        max_ver: 1,
        node_key: Bytes::copy_from_slice(&k.public().to_bytes()),
        features: strings(FEATURES),
        nonce: Bytes::from(vec![3u8; 32]),
        node: node.into(),
        kind,
        addr: addr.into(),
        ..Default::default()
    }
}

/// Sends `first` to an admit-all acceptor for `h7://o/desk`; returns what it
/// answered and its result.
async fn first_message(first: Envelope) -> (Msg, Result<Peer, WireError>) {
    let acc = local("h7://o/desk");
    let (mut cd, mut ca) = Conn::pair(8);
    let allow = |_: &Peer| true;
    let peer = async {
        cd.tx.send(first).await.unwrap();
        decode(&cd.rx.recv().await.unwrap().unwrap())
    };
    tokio::join!(peer, accept_handshake(&mut ca, &acc, T, &allow))
}

fn refusal_code(m: &Msg) -> &str {
    match m {
        Msg::Refusal(r) => &r.code,
        _ => panic!("expected a refusal"),
    }
}

/// Runs `d` against a fake acceptor that answers with `welcome` from `from`;
/// returns the dialer's result and what it sent after the welcome.
async fn against_fake_acceptor(
    d: &LocalHello,
    welcome: pb::Welcome,
    from: &str,
) -> (Result<Peer, WireError>, Msg) {
    let (mut cd, mut ca) = Conn::pair(8);
    let fake = async {
        let Msg::Hello(_) = decode(&ca.rx.recv().await.unwrap().unwrap()) else {
            panic!("hello")
        };
        ca.tx.send(raw(Msg::Welcome(welcome), from)).await.unwrap();
        decode(&ca.rx.recv().await.unwrap().unwrap())
    };
    tokio::join!(dial_handshake(&mut cd, d, T), fake)
}

#[tokio::test]
async fn a_refusal_from_the_peer_cannot_forge_or_flood_the_logs() {
    let d = local("h7://o/laptop");
    let (mut cd, mut ca) = Conn::pair(8);
    let refusal = pb::Refusal {
        code: format!("h7/x\nINFO forged{}", "c".repeat(200)),
        detail: format!("line1\r\nline2\u{1b}[31m{}", "d".repeat(1 << 20)),
        ..Default::default()
    };
    let fake = async {
        let Msg::Hello(_) = decode(&ca.rx.recv().await.unwrap().unwrap()) else {
            panic!("hello")
        };
        ca.tx
            .send(raw(Msg::Refusal(refusal), "h7://o/desk"))
            .await
            .unwrap();
    };
    let (pd, ()) = tokio::join!(dial_handshake(&mut cd, &d, T), fake);
    let (code, detail) = match pd {
        Err(WireError::Refused { code, detail }) => (code, detail),
        other => panic!("expected a plain refusal, got {other:?}"),
    };
    for text in [&code, &detail] {
        assert!(!text.chars().any(char::is_control), "{text:?}");
    }
    assert!(code.starts_with("h7/x INFO forged"), "{code:?}");
    assert_eq!(code.chars().count(), REFUSAL_CODE_MAX + 3);
    assert!(detail.starts_with("line1  line2 [31m"), "{detail:?}");
    assert_eq!(detail.chars().count(), REFUSAL_TEXT_MAX + 3);
    assert!(detail.ends_with("..."));
}

fn hand_welcome(k: &Keypair, node: &str) -> pb::Welcome {
    pb::Welcome {
        ver: 1,
        node_key: Bytes::copy_from_slice(&k.public().to_bytes()),
        features: strings(FEATURES),
        nonce: Bytes::from(vec![4u8; 32]),
        node: node.into(),
        kind: pb::PeerKind::Node as i32,
        addr: node.into(),
        ..Default::default()
    }
}

#[tokio::test]
async fn a_remote_node_claiming_the_acceptors_own_node_is_refused() {
    // Another key that names itself after the acceptor would otherwise speak
    // for every local address (its svc, threads, plugins).
    let (pd, pa) = run(&local("h7://o/desk"), &local("h7://o/desk"), true).await;
    assert_eq!(pa.unwrap_err().code(), "h7/wire_handshake");
    assert!(
        matches!(pd.unwrap_err(), WireError::Refused { ref code, .. } if code == "h7/wire_handshake")
    );
}

#[tokio::test]
async fn an_acceptor_claiming_the_dialers_own_node_is_refused() {
    let d = local("h7://o/laptop");
    let k = Keypair::generate(KeyKind::Node).unwrap();
    let (pd, sent) =
        against_fake_acceptor(&d, hand_welcome(&k, "h7://o/laptop"), "h7://o/laptop").await;
    assert_eq!(pd.unwrap_err().code(), "h7/wire_handshake");
    assert_eq!(refusal_code(&sent), "h7/wire_handshake");
}

#[tokio::test]
async fn a_client_refuses_an_acceptor_that_is_not_its_node() {
    let c = LocalHello::client(a("h7://o/desk/client/tui-1"), key());
    let k = Keypair::generate(KeyKind::Node).unwrap();
    let (pd, sent) =
        against_fake_acceptor(&c, hand_welcome(&k, "h7://o/laptop"), "h7://o/laptop").await;
    assert_eq!(pd.unwrap_err().code(), "h7/wire_handshake");
    assert_eq!(refusal_code(&sent), "h7/wire_handshake");
}

#[tokio::test]
async fn a_welcome_from_another_address_is_refused() {
    let d = local("h7://o/laptop");
    let k = Keypair::generate(KeyKind::Node).unwrap();
    let (pd, sent) = against_fake_acceptor(
        &d,
        hand_welcome(&k, "h7://o/desk"),
        "h7://o/desk/svc/warden",
    )
    .await;
    assert_eq!(pd.unwrap_err().code(), "h7/wire_handshake");
    assert_eq!(refusal_code(&sent), "h7/wire_handshake");
}

#[tokio::test]
async fn a_client_may_claim_only_its_own_client_slot() {
    for claim in [
        "h7://o/desk/thread/42",
        "h7://o/desk/svc/files",
        "h7://o/desk/plugin/manager",
        "h7://o/desk/thread/1/client/x",
        "h7://o/desk/client/x/agent/1",
    ] {
        let c = LocalHello::client(a(claim), key());
        let (pd, pa) = run(&c, &local("h7://o/desk"), true).await;
        assert_eq!(pa.unwrap_err().code(), "h7/wire_handshake", "{claim}");
        assert!(
            matches!(pd.unwrap_err(), WireError::Refused { ref code, .. } if code == "h7/wire_handshake"),
            "{claim}"
        );
    }
}

#[tokio::test]
async fn a_client_claiming_a_node_address_is_refused() {
    let k = Keypair::generate(KeyKind::Client).unwrap();
    let h = hand_hello(
        &k,
        pb::PeerKind::Client as i32,
        "h7://o/desk",
        "h7://o/desk",
    );
    let (reply, pa) = first_message(raw(Msg::Hello(h), "h7://o/desk")).await;
    assert_eq!(pa.unwrap_err().code(), "h7/wire_handshake");
    assert_eq!(refusal_code(&reply), "h7/wire_handshake");
}

#[tokio::test]
async fn an_agent_speaks_for_its_own_agent_address() {
    let me = a("h7://o/desk/thread/42/agent/7");
    let ag = LocalHello {
        kind: PeerKind::Agent,
        addr: me.clone(),
        ..LocalHello::new(a("h7://o/desk"), key())
    };
    let (pd, pa) = run(&ag, &local("h7://o/desk"), true).await;
    let pa = pa.unwrap();
    assert_eq!((pa.kind, pa.addr.clone()), (PeerKind::Agent, me));
    assert!(pa.speaks_for(&a("h7://o/desk/thread/42/agent/7/call/1")));
    assert!(!pa.speaks_for(&a("h7://o/desk/thread/42")));
    assert_eq!(pd.unwrap().kind, PeerKind::Node);

    let not_agent = LocalHello {
        kind: PeerKind::Agent,
        addr: a("h7://o/desk/svc/files"),
        ..LocalHello::new(a("h7://o/desk"), key())
    };
    let (_, pa) = run(&not_agent, &local("h7://o/desk"), true).await;
    assert_eq!(pa.unwrap_err().code(), "h7/wire_handshake");
}

#[tokio::test]
async fn an_unspecified_or_unknown_kind_is_refused() {
    let k = Keypair::generate(KeyKind::Node).unwrap();
    for kind in [pb::PeerKind::Unspecified as i32, 99] {
        let h = hand_hello(&k, kind, "h7://o/laptop", "");
        let (reply, pa) = first_message(raw(Msg::Hello(h), "h7://o/laptop")).await;
        assert_eq!(pa.unwrap_err().code(), "h7/wire_handshake", "kind {kind}");
        assert_eq!(refusal_code(&reply), "h7/wire_handshake", "kind {kind}");
    }
}

#[tokio::test]
async fn an_envelope_not_to_the_handshake_address_is_refused() {
    let k = Keypair::generate(KeyKind::Node).unwrap();
    let h = hand_hello(&k, pb::PeerKind::Node as i32, "h7://o/laptop", "");
    let env = raw_to(
        Kind::Call,
        Msg::Hello(h),
        "h7://o/laptop",
        "h7://o/desk/svc/warden",
    );
    let (reply, pa) = first_message(env).await;
    assert_eq!(pa.unwrap_err().code(), "h7/wire_handshake");
    assert_eq!(refusal_code(&reply), "h7/wire_handshake");
}

#[tokio::test]
async fn a_hello_in_the_wrong_envelope_kind_is_refused() {
    let k = Keypair::generate(KeyKind::Node).unwrap();
    let h = hand_hello(&k, pb::PeerKind::Node as i32, "h7://o/laptop", "");
    let env = raw_to(Kind::Event, Msg::Hello(h), "h7://o/laptop", HANDSHAKE_ADDR);
    let (reply, pa) = first_message(env).await;
    assert_eq!(pa.unwrap_err().code(), "h7/wire_handshake");
    assert_eq!(refusal_code(&reply), "h7/wire_handshake");
}

#[tokio::test]
async fn a_hello_from_another_address_is_refused() {
    let k = Keypair::generate(KeyKind::Node).unwrap();
    let h = hand_hello(&k, pb::PeerKind::Node as i32, "h7://o/laptop", "");
    let (reply, pa) = first_message(raw(Msg::Hello(h), "h7://o/desk/svc/warden")).await;
    assert_eq!(pa.unwrap_err().code(), "h7/wire_handshake");
    assert_eq!(refusal_code(&reply), "h7/wire_handshake");
}

#[tokio::test]
async fn a_first_message_that_is_not_a_hello_is_refused() {
    let proof = Msg::Proof(pb::Proof {
        proof: Bytes::from(vec![0u8; 64]),
    });
    let (reply, pa) = first_message(raw(proof, "h7://o/laptop")).await;
    assert_eq!(pa.unwrap_err().code(), "h7/wire_handshake");
    assert_eq!(refusal_code(&reply), "h7/wire_handshake");
}

#[tokio::test]
async fn an_undecodable_first_message_is_refused_with_a_code() {
    // Field 1, length 5, then nothing: a truncated HandshakeMsg.
    let env = Envelope::new(
        Kind::Call,
        a("h7://o/laptop"),
        a(HANDSHAKE_ADDR),
        Bytes::from_static(&[0x0a, 0x05]),
    );
    let (reply, pa) = first_message(env).await;
    assert_eq!(pa.unwrap_err().code(), "h7/wire_bad_frame");
    assert_eq!(refusal_code(&reply), "h7/wire_bad_frame");
}

const UPGRADE_CLIENT: &str = "upgrade this client to the server's H7 version";
const UPGRADE_SERVER: &str = "upgrade the H7 server to this client's version";

#[test]
fn a_client_must_speak_the_servers_newest_version() {
    // (server range, client range, the version, or the code and next step)
    type Want = Result<u32, (&'static str, &'static str)>;
    type Case = ((u32, u32), (u32, u32), Want);
    let cases: &[Case] = &[
        ((2, 2), (2, 2), Ok(2)),
        ((1, 3), (2, 3), Ok(3)),
        ((1, 3), (3, 3), Ok(3)),
        ((2, 2), (1, 1), Err(("h7/wire_version", UPGRADE_CLIENT))),
        ((1, 3), (1, 2), Err(("h7/wire_version", UPGRADE_CLIENT))),
        ((1, 1), (2, 2), Err(("h7/wire_version", UPGRADE_SERVER))),
        ((2, 2), (1, 3), Err(("h7/wire_version", UPGRADE_SERVER))),
        // A range with min above max names no version: a bad hello.
        (
            (3, 3),
            (4, 3),
            Err((
                "h7/wire_handshake",
                "the peer broke the handshake; update it",
            )),
        ),
    ];
    for &(server, client, want) in cases {
        let got = client_version(server, client);
        match (got, want) {
            (Ok(v), Ok(w)) => assert_eq!(v, w, "server {server:?} client {client:?}"),
            (Err(e), Err((code, next))) => {
                assert_eq!(e.code(), code, "server {server:?} client {client:?}");
                assert_eq!(e.next_step(), next, "server {server:?} client {client:?}");
            }
            (got, want) => panic!("server {server:?} client {client:?}: {got:?}, wanted {want:?}"),
        }
    }
}

#[test]
fn a_client_version_error_names_both_versions() {
    let msg = client_version((7, 7), (5, 5)).unwrap_err().to_string();
    assert!(msg.contains('7') && msg.contains('5'), "{msg}");
}

fn client(id: &str) -> LocalHello {
    LocalHello::client(
        a(&format!("h7://o/desk/client/{id}")),
        Arc::new(Keypair::generate(KeyKind::Client).unwrap()),
    )
}

#[tokio::test(start_paused = true)]
async fn a_newer_client_is_refused_and_shown_the_servers_message() {
    let mut c = client("tui-1");
    c.versions = (MIN_VER, MAX_VER + 1);
    let (pd, pa) = run(&c, &local("h7://o/desk"), true).await;
    let (ed, ea) = (pd.unwrap_err(), pa.unwrap_err());
    for e in [&ed, &ea] {
        assert_eq!(e.code(), "h7/wire_version");
        assert_eq!(e.next_step(), UPGRADE_SERVER);
    }
    // The client shows the server's own sentence, not one it built.
    assert!(matches!(
        &ed,
        WireError::Version {
            client: Some(Side::Local),
            said: Some(_),
            ..
        }
    ));
    assert_eq!(ed.to_string(), ea.to_string());
}

#[tokio::test(start_paused = true)]
async fn a_version_refusal_message_is_shown_as_it_came() {
    let (mut cd, mut ca) = Conn::pair(8);
    let fake = async {
        let Msg::Hello(_) = decode(&ca.rx.recv().await.unwrap().unwrap()) else {
            panic!("hello")
        };
        let refusal = pb::Refusal {
            code: "h7/wire_version".into(),
            detail: "ours=9-9;theirs=1-1".into(),
            message: "a newer server wrote this".into(),
            ..Default::default()
        };
        ca.tx
            .send(raw(Msg::Refusal(refusal), "h7://o/desk"))
            .await
            .unwrap();
    };
    let c = client("tui-1");
    let (pd, ()) = tokio::join!(dial_handshake(&mut cd, &c, T), fake);
    let e = pd.unwrap_err();
    assert_eq!(e.code(), "h7/wire_version");
    assert_eq!(e.to_string(), "a newer server wrote this");
    assert_eq!(e.next_step(), UPGRADE_CLIENT);
}

#[tokio::test(start_paused = true)]
async fn a_client_refuses_a_server_that_picks_an_older_version() {
    let mut c = client("tui-1");
    c.versions = (MIN_VER, MAX_VER + 1);
    let k = Keypair::generate(KeyKind::Node).unwrap();
    let welcome = pb::Welcome {
        ver: MAX_VER,
        ..hand_welcome(&k, "h7://o/desk")
    };
    let (pd, sent) = against_fake_acceptor(&c, welcome, "h7://o/desk").await;
    let e = pd.unwrap_err();
    assert_eq!(e.code(), "h7/wire_version");
    assert_eq!(e.next_step(), UPGRADE_SERVER);
    assert_eq!(refusal_code(&sent), "h7/wire_version");
}

#[tokio::test(start_paused = true)]
async fn nodes_with_different_ranges_link_on_the_highest_shared_version() {
    let mut d = local("h7://o/laptop");
    d.versions = (MIN_VER, MAX_VER + 1);
    let (pd, pa) = run(&d, &local("h7://o/desk"), true).await;
    assert_eq!(pd.unwrap().ver, MAX_VER);
    assert_eq!(pa.unwrap().ver, MAX_VER);
}

#[tokio::test(start_paused = true)]
async fn a_client_sees_every_feature_the_server_lists() {
    let mut acc = local("h7://o/desk");
    acc.features.push("thread.v1".into());
    let (pd, pa) = run(&client("tui-1"), &acc, true).await;
    pa.unwrap();
    let server = pd.unwrap();
    assert!(server.offered.contains("thread.v1"));
    assert!(!server.features.contains("thread.v1"));
}
