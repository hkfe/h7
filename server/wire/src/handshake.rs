//! Link handshake (spec 5): keys, ProtoWire version, feature list.
//! Unknown features are ignored; a missing required feature fails with
//! `h7/wire_feature_missing` on both sides. Each side signs the whole
//! transcript (both messages' exact bytes, its role and the TLS channel
//! binding when there is one), so a key is proven on every transport and a
//! relay can neither edit a field nor move the handshake to another session.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use h7_identity::{Keypair, PublicKey};
use h7_kernel::{Address, Envelope, Kind, PROTOWIRE_VERSION};
use prost::Message;

use crate::pb::{self, handshake_msg::Msg};
use crate::transport::ConnInfo;
use crate::{Conn, Side, WireError};

pub const HANDSHAKE_ADDR: &str = "h7://_/_/wire/handshake";
pub const MIN_VER: u32 = 1;
pub const MAX_VER: u32 = PROTOWIRE_VERSION;
pub const FEATURES: &[&str] = &["lane.v1", "busy.v1", "dedupe.v1", "grant_ref.v1"];
const PROOF_CONTEXT: &[u8] = b"h7 ProtoWire v1 handshake transcript";
const ACCEPTOR: &[u8] = b"/acceptor";
const DIALER: &[u8] = b"/dialer";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PeerKind {
    Node,
    Client,
    Agent,
}

impl PeerKind {
    fn to_pb(self) -> i32 {
        match self {
            PeerKind::Node => pb::PeerKind::Node as i32,
            PeerKind::Client => pb::PeerKind::Client as i32,
            PeerKind::Agent => pb::PeerKind::Agent as i32,
        }
    }

    fn from_pb(v: i32) -> Result<PeerKind, WireError> {
        match pb::PeerKind::try_from(v) {
            Ok(pb::PeerKind::Unspecified | pb::PeerKind::Node) => Ok(PeerKind::Node),
            Ok(pb::PeerKind::Client) => Ok(PeerKind::Client),
            Ok(pb::PeerKind::Agent) => Ok(PeerKind::Agent),
            Err(_) => Err(WireError::Unexpected {
                expected: "a known peer kind",
            }),
        }
    }
}

#[derive(Clone)]
pub struct LocalHello {
    pub kind: PeerKind,
    pub addr: Address,
    pub node: Address,
    pub key: Arc<Keypair>,
    pub features: Vec<String>,
    pub required: Vec<String>,
}

impl LocalHello {
    pub fn new(node: Address, key: Arc<Keypair>) -> LocalHello {
        LocalHello {
            kind: PeerKind::Node,
            addr: node.clone(),
            node,
            key,
            features: FEATURES.iter().map(|f| (*f).to_owned()).collect(),
            required: Vec::new(),
        }
    }

    pub fn client(addr: Address, key: Arc<Keypair>) -> LocalHello {
        let node = addr.node_address();
        LocalHello {
            kind: PeerKind::Client,
            addr,
            ..LocalHello::new(node, key)
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Peer {
    pub kind: PeerKind,
    pub addr: Address,
    pub node: Address,
    pub key: PublicKey,
    pub ver: u32,
    pub features: BTreeSet<String>,
}

impl Peer {
    pub fn speaks_for(&self, addr: &Address) -> bool {
        match self.kind {
            PeerKind::Node => addr.node_address() == self.addr,
            PeerKind::Client | PeerKind::Agent => addr.is_within(&self.addr),
        }
    }
}

pub type Admit<'a> = &'a (dyn Fn(&Peer) -> bool + Send + Sync);

pub fn pick_version(ours: (u32, u32), theirs: (u32, u32)) -> Result<u32, WireError> {
    let lo = ours.0.max(theirs.0);
    let hi = ours.1.min(theirs.1);
    if lo <= hi {
        Ok(hi)
    } else {
        Err(WireError::Version { ours, theirs })
    }
}

pub fn check_features(
    ours: (&[String], &[String]),
    theirs: (&[String], &[String]),
) -> Result<BTreeSet<String>, WireError> {
    let ((our_offer, our_req), (their_offer, their_req)) = (ours, theirs);
    if let Some(f) = our_req.iter().find(|f| !their_offer.contains(f)) {
        return Err(WireError::MissingFeature {
            feature: f.clone(),
            missing_on: Side::Remote,
        });
    }
    if let Some(f) = their_req.iter().find(|f| !our_offer.contains(f)) {
        return Err(WireError::MissingFeature {
            feature: f.clone(),
            missing_on: Side::Local,
        });
    }
    Ok(our_offer
        .iter()
        .filter(|f| their_offer.contains(f))
        .cloned()
        .collect())
}

/// What each proof signs: the role, both messages' exact bytes and the channel binding.
fn transcript(role: &[u8], hello: &[u8], welcome: &[u8], binding: Option<[u8; 32]>) -> Vec<u8> {
    let mut m =
        Vec::with_capacity(PROOF_CONTEXT.len() + role.len() + hello.len() + welcome.len() + 48);
    m.extend_from_slice(PROOF_CONTEXT);
    m.extend_from_slice(role);
    m.extend_from_slice(&(hello.len() as u64).to_be_bytes());
    m.extend_from_slice(hello);
    m.extend_from_slice(&(welcome.len() as u64).to_be_bytes());
    m.extend_from_slice(welcome);
    m.extend_from_slice(&binding.unwrap_or([0; 32]));
    m
}

fn fresh_nonce() -> Result<[u8; 32], WireError> {
    let mut n = [0u8; 32];
    getrandom::fill(&mut n).map_err(|_| WireError::Entropy)?;
    Ok(n)
}

fn parse_key(bytes: &[u8]) -> Result<PublicKey, WireError> {
    let arr: [u8; 32] = bytes.try_into().map_err(|_| WireError::BadKey)?;
    PublicKey::from_bytes(&arr).map_err(|_| WireError::BadKey)
}

fn check_tls(info: &ConnInfo, key: &PublicKey) -> Result<(), WireError> {
    match info.tls_peer_key {
        Some(k) if k != key.to_bytes() => Err(WireError::PeerKeyMismatch),
        _ => Ok(()),
    }
}

fn parse_addr(s: &str) -> Result<Address, WireError> {
    s.parse().map_err(|_| WireError::Unexpected {
        expected: "an h7:// address",
    })
}

/// The kind, node and address a hello or welcome claims, checked for shape:
/// a node's address is its node; a client's or agent's is below its node.
fn claimed(kind: i32, node: &str, addr: &str) -> Result<(PeerKind, Address, Address), WireError> {
    let kind = PeerKind::from_pb(kind)?;
    let node = parse_addr(node)?;
    if !node.is_node() {
        return Err(WireError::Unexpected {
            expected: "a node address",
        });
    }
    let addr = if addr.is_empty() {
        node.clone()
    } else {
        parse_addr(addr)?
    };
    let fits = match kind {
        PeerKind::Node => addr == node,
        PeerKind::Client | PeerKind::Agent => !addr.is_node() && addr.node_address() == node,
    };
    if fits {
        Ok((kind, node, addr))
    } else {
        Err(WireError::Unexpected {
            expected: "an address that fits the peer kind",
        })
    }
}

fn nonce_of(b: &[u8]) -> Result<(), WireError> {
    if b.len() == 32 {
        Ok(())
    } else {
        Err(WireError::Unexpected {
            expected: "a 32-byte nonce",
        })
    }
}

/// Sends one handshake message; returns its exact payload bytes for the transcript.
async fn send_msg(
    conn: &mut Conn,
    from: &Address,
    kind: Kind,
    msg: Msg,
) -> Result<Bytes, WireError> {
    let to = parse_addr(HANDSHAKE_ADDR)?;
    let body = Bytes::from(pb::HandshakeMsg { msg: Some(msg) }.encode_to_vec());
    conn.tx
        .send(Envelope::new(kind, from.clone(), to, body.clone()))
        .await?;
    Ok(body)
}

/// Receives one handshake message and its exact payload bytes.
async fn recv_msg(conn: &mut Conn) -> Result<(Msg, Bytes), WireError> {
    let env = conn.rx.recv().await?.ok_or(WireError::Closed)?;
    if env.to.to_string() != HANDSHAKE_ADDR {
        return Err(WireError::Unexpected {
            expected: "an envelope to the handshake address",
        });
    }
    let msg = pb::HandshakeMsg::decode(env.payload.as_ref())?;
    let msg = msg.msg.ok_or(WireError::Unexpected {
        expected: "a handshake message",
    })?;
    Ok((msg, env.payload))
}

async fn refuse(conn: &mut Conn, from: &Address, err: &WireError) {
    let (detail, refuser_lacks) = match err {
        WireError::MissingFeature {
            feature,
            missing_on,
        } => (feature.clone(), *missing_on == Side::Local),
        WireError::NotAdmitted { node } => (node.clone(), false),
        WireError::Version { ours, .. } => (format!("{}-{}", ours.0, ours.1), false),
        other => (other.to_string(), false),
    };
    let refusal = pb::Refusal {
        code: err.code().to_owned(),
        detail,
        refuser_lacks,
    };
    let _ = send_msg(conn, from, Kind::Event, Msg::Refusal(refusal)).await;
    let _ = conn.tx.close().await;
}

fn from_refusal(r: pb::Refusal) -> WireError {
    match r.code.as_str() {
        "h7/wire_feature_missing" => WireError::MissingFeature {
            feature: r.detail,
            missing_on: if r.refuser_lacks {
                Side::Remote
            } else {
                Side::Local
            },
        },
        "h7/wire_not_admitted" => WireError::NotAdmitted { node: r.detail },
        "h7/wire_bad_proof" => WireError::BadProof,
        "h7/wire_version" => {
            let theirs = r
                .detail
                .split_once('-')
                .and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?)))
                .unwrap_or((0, 0));
            WireError::Version {
                ours: (MIN_VER, MAX_VER),
                theirs,
            }
        }
        _ => WireError::Refused {
            code: r.code,
            detail: r.detail,
        },
    }
}

fn timed_out(timeout: Duration) -> WireError {
    WireError::Timeout {
        after: timeout,
        during: "handshake",
    }
}

pub async fn dial_handshake(
    conn: &mut Conn,
    local: &LocalHello,
    timeout: Duration,
) -> Result<Peer, WireError> {
    tokio::time::timeout(timeout, dial_inner(conn, local))
        .await
        .map_err(|_| timed_out(timeout))?
}

pub async fn accept_handshake(
    conn: &mut Conn,
    local: &LocalHello,
    timeout: Duration,
    admit: Admit<'_>,
) -> Result<Peer, WireError> {
    tokio::time::timeout(timeout, accept_inner(conn, local, admit))
        .await
        .map_err(|_| timed_out(timeout))?
}

fn check_welcome(info: &ConnInfo, local: &LocalHello, w: &pb::Welcome) -> Result<Peer, WireError> {
    let key = parse_key(&w.node_key)?;
    check_tls(info, &key)?;
    if !(MIN_VER..=MAX_VER).contains(&w.ver) {
        return Err(WireError::Version {
            ours: (MIN_VER, MAX_VER),
            theirs: (w.ver, w.ver),
        });
    }
    nonce_of(&w.nonce)?;
    let features = check_features(
        (&local.features, &local.required),
        (&w.features, &w.required),
    )?;
    let (kind, node, addr) = claimed(w.kind, &w.node, &w.addr)?;
    if kind != PeerKind::Node {
        return Err(WireError::Unexpected {
            expected: "a node to accept the link",
        });
    }
    Ok(Peer {
        kind,
        addr,
        node,
        key,
        ver: w.ver,
        features,
    })
}

async fn dial_inner(conn: &mut Conn, local: &LocalHello) -> Result<Peer, WireError> {
    let me = local.key.public();
    let hello = pb::Hello {
        min_ver: MIN_VER,
        max_ver: MAX_VER,
        node_key: Bytes::copy_from_slice(&me.to_bytes()),
        features: local.features.clone(),
        required: local.required.clone(),
        nonce: Bytes::copy_from_slice(&fresh_nonce()?),
        node: local.node.to_string(),
        kind: local.kind.to_pb(),
        addr: local.addr.to_string(),
    };
    let hello_bytes = send_msg(conn, &local.addr, Kind::Call, Msg::Hello(hello)).await?;
    let (welcome, welcome_bytes) = match recv_msg(conn).await? {
        (Msg::Welcome(w), b) => (w, b),
        (Msg::Refusal(r), _) => return Err(from_refusal(r)),
        _ => {
            return Err(WireError::Unexpected {
                expected: "welcome",
            });
        }
    };
    let peer = match check_welcome(&conn.info, local, &welcome) {
        Ok(p) => p,
        Err(e) => {
            refuse(conn, &local.addr, &e).await;
            return Err(e);
        }
    };
    let proof = match recv_msg(conn).await? {
        (Msg::Proof(p), _) => p,
        (Msg::Refusal(r), _) => return Err(from_refusal(r)),
        _ => return Err(WireError::Unexpected { expected: "proof" }),
    };
    let binding = conn.info.channel_binding;
    if peer
        .key
        .verify(
            &transcript(ACCEPTOR, &hello_bytes, &welcome_bytes, binding),
            &proof.proof,
        )
        .is_err()
    {
        refuse(conn, &local.addr, &WireError::BadProof).await;
        return Err(WireError::BadProof);
    }
    let sig = local
        .key
        .sign(&transcript(DIALER, &hello_bytes, &welcome_bytes, binding));
    send_msg(
        conn,
        &local.addr,
        Kind::Event,
        Msg::Proof(pb::Proof {
            proof: Bytes::copy_from_slice(&sig),
        }),
    )
    .await?;
    Ok(peer)
}

fn check_hello(
    info: &ConnInfo,
    local: &LocalHello,
    h: &pb::Hello,
    admit: Admit<'_>,
) -> Result<Peer, WireError> {
    let key = parse_key(&h.node_key)?;
    check_tls(info, &key)?;
    nonce_of(&h.nonce)?;
    let ver = pick_version((MIN_VER, MAX_VER), (h.min_ver, h.max_ver))?;
    let features = check_features(
        (&local.features, &local.required),
        (&h.features, &h.required),
    )?;
    let (kind, node, addr) = claimed(h.kind, &h.node, &h.addr)?;
    if kind != PeerKind::Node && node != local.node {
        return Err(WireError::Unexpected {
            expected: "a client or agent of this node",
        });
    }
    let peer = Peer {
        kind,
        addr,
        node,
        key,
        ver,
        features,
    };
    if admit(&peer) {
        Ok(peer)
    } else {
        Err(WireError::NotAdmitted {
            node: peer.addr.to_string(),
        })
    }
}

async fn accept_inner(
    conn: &mut Conn,
    local: &LocalHello,
    admit: Admit<'_>,
) -> Result<Peer, WireError> {
    let (hello, hello_bytes) = match recv_msg(conn).await? {
        (Msg::Hello(h), b) => (h, b),
        _ => return Err(WireError::Unexpected { expected: "hello" }),
    };
    let peer = match check_hello(&conn.info, local, &hello, admit) {
        Ok(p) => p,
        Err(e) => {
            refuse(conn, &local.addr, &e).await;
            return Err(e);
        }
    };
    let welcome = pb::Welcome {
        ver: peer.ver,
        node_key: Bytes::copy_from_slice(&local.key.public().to_bytes()),
        features: local.features.clone(),
        required: local.required.clone(),
        nonce: Bytes::copy_from_slice(&fresh_nonce()?),
        node: local.node.to_string(),
        kind: local.kind.to_pb(),
        addr: local.addr.to_string(),
    };
    let welcome_bytes = send_msg(conn, &local.addr, Kind::Reply, Msg::Welcome(welcome)).await?;
    let binding = conn.info.channel_binding;
    let sig = local
        .key
        .sign(&transcript(ACCEPTOR, &hello_bytes, &welcome_bytes, binding));
    send_msg(
        conn,
        &local.addr,
        Kind::Event,
        Msg::Proof(pb::Proof {
            proof: Bytes::copy_from_slice(&sig),
        }),
    )
    .await?;
    match recv_msg(conn).await? {
        (Msg::Proof(p), _) => {
            if peer
                .key
                .verify(
                    &transcript(DIALER, &hello_bytes, &welcome_bytes, binding),
                    &p.proof,
                )
                .is_err()
            {
                refuse(conn, &local.addr, &WireError::BadProof).await;
                return Err(WireError::BadProof);
            }
            Ok(peer)
        }
        (Msg::Refusal(r), _) => Err(from_refusal(r)),
        _ => Err(WireError::Unexpected { expected: "proof" }),
    }
}
