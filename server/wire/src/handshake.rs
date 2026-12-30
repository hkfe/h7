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
use h7_errors::codes;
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
            Ok(pb::PeerKind::Node) => Ok(PeerKind::Node),
            Ok(pb::PeerKind::Client) => Ok(PeerKind::Client),
            Ok(pb::PeerKind::Agent) => Ok(PeerKind::Agent),
            // A missing kind is never read as the most privileged one.
            Ok(pb::PeerKind::Unspecified) | Err(_) => Err(WireError::Unexpected {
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
    /// The features this side offers. A node's welcome sends the whole
    /// list, so capabilities need no wire change: the gateway's client
    /// acceptor appends the generated `CAPABILITIES` (one `<service>.v<n>`
    /// per service) to these, and a client reads them from
    /// `Peer::offered`.
    pub features: Vec<String>,
    pub required: Vec<String>,
    /// The ProtoWire versions this side speaks, `(MIN_VER, MAX_VER)` unless
    /// a test stands in for an older or newer build.
    pub versions: (u32, u32),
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
            versions: (MIN_VER, MAX_VER),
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
    /// The features both sides offer: what the link may use.
    pub features: BTreeSet<String>,
    /// Every feature the peer listed, known here or not. A client reads the
    /// server's capabilities (`<service>.v<n>`) from this and shows only
    /// what is listed.
    pub offered: BTreeSet<String>,
}

impl Peer {
    pub fn speaks_for(&self, addr: &Address) -> bool {
        match self.kind {
            PeerKind::Node => addr.node_address() == self.addr,
            PeerKind::Client | PeerKind::Agent => addr.is_within(&self.addr),
        }
    }
}

/// Decides whether a peer may link.
///
/// The wire layer checks only the shape of what a peer claims: a node's
/// address is its node and never the acceptor's own, a client is
/// `<node>/client/<id>` on the acceptor's node, an agent ends in
/// `/agent/<id>` on it. It cannot know which key owns a node name, so
/// `admit` must bind `Peer::node` and `Peer::addr` to `Peer::key` (node names
/// are petnames for key fingerprints, spec 4 and 8); a kind-and-key check
/// alone lets any admitted key claim another node's name.
///
/// `admit` runs before the dialer has proven it holds `Peer::key`, so it must
/// be pure (no audit entry, no pairing) and is not an authentication event.
pub type Admit<'a> = &'a (dyn Fn(&Peer) -> bool + Send + Sync);

/// The version a node-to-node link runs: the highest both ranges share.
pub fn pick_version(ours: (u32, u32), theirs: (u32, u32)) -> Result<u32, WireError> {
    let lo = ours.0.max(theirs.0);
    let hi = ours.1.min(theirs.1);
    if lo <= hi {
        Ok(hi)
    } else {
        Err(WireError::Version {
            ours,
            theirs,
            client: None,
            said: None,
        })
    }
}

/// The version a client link runs, decided by the node (`ours`). A client
/// must speak exactly the node's newest version: its max equals ours. Any
/// other client is refused, never downgraded, and the error names the side
/// to upgrade. A client range with min above max is a bad hello
/// (`h7/wire_handshake`): it names no version, so neither side is older.
pub fn client_version(ours: (u32, u32), theirs: (u32, u32)) -> Result<u32, WireError> {
    if theirs.0 > theirs.1 {
        return Err(unexpected("a version range with min at most max"));
    }
    if theirs.1 == ours.1 && ours.0 <= ours.1 {
        Ok(ours.1)
    } else {
        Err(WireError::Version {
            ours,
            theirs,
            client: Some(Side::Remote),
            said: None,
        })
    }
}

/// A version refusal's detail: both ranges, the refuser's first.
fn version_detail(ours: (u32, u32), theirs: (u32, u32)) -> String {
    format!(
        "ours={}-{};theirs={}-{}",
        ours.0, ours.1, theirs.0, theirs.1
    )
}

/// A ProtoWire version range, `(min, max)`.
type Range = (u32, u32);

fn parse_range(s: &str) -> Option<Range> {
    let (a, b) = s.split_once('-')?;
    Some((a.parse().ok()?, b.parse().ok()?))
}

/// The sentence a version refusal carries for the refused side
/// (`Refusal.message`): this side's error, told from the peer's side. The
/// refuser writes the wording, so a client shows it as it came and older
/// clients get newer advice without an upgrade.
fn version_message_for_peer(ours: (u32, u32), theirs: (u32, u32), client: Option<Side>) -> String {
    let flip = |s: Side| match s {
        Side::Local => Side::Remote,
        Side::Remote => Side::Local,
    };
    WireError::Version {
        ours: theirs,
        theirs: ours,
        client: client.map(flip),
        said: None,
    }
    .to_string()
}

/// Reads a version refusal's detail as (refuser's range, our range as the
/// refuser saw it). Takes `ours=a-b;theirs=c-d` and the older bare `a-b`
/// (the refuser's range only).
fn parse_version_detail(detail: &str) -> Option<(Range, Option<Range>)> {
    match detail.split_once(';') {
        Some((refuser, us)) => Some((
            parse_range(refuser.strip_prefix("ours=")?)?,
            Some(parse_range(us.strip_prefix("theirs=")?)?),
        )),
        None => Some((parse_range(detail)?, None)),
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
/// a node's address is its node; a client's is `<node>/client/<id>`; an
/// agent's ends in `/agent/<id>` below its node.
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
        PeerKind::Client => {
            addr.node_address() == node && addr.depth() == 1 && addr.kind() == Some("client")
        }
        PeerKind::Agent => addr.node_address() == node && addr.kind() == Some("agent"),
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

fn unexpected(expected: &'static str) -> WireError {
    WireError::Unexpected { expected }
}

/// The envelope kind each handshake message travels as.
fn kind_of(msg: &Msg) -> Kind {
    match msg {
        Msg::Hello(_) => Kind::Call,
        Msg::Welcome(_) => Kind::Reply,
        Msg::Proof(_) | Msg::Refusal(_) => Kind::Event,
    }
}

/// Sends one handshake message; returns its exact payload bytes for the transcript.
async fn send_msg(conn: &mut Conn, from: &Address, msg: Msg) -> Result<Bytes, WireError> {
    let to = parse_addr(HANDSHAKE_ADDR)?;
    let kind = kind_of(&msg);
    let body = Bytes::from(pb::HandshakeMsg { msg: Some(msg) }.encode_to_vec());
    conn.tx
        .send(Envelope::new(kind, from.clone(), to, body.clone()))
        .await?;
    Ok(body)
}

/// Receives one handshake message, its exact payload bytes and its sender.
/// The envelope must be addressed to `HANDSHAKE_ADDR` and carry the kind
/// that message travels as.
async fn recv_msg(conn: &mut Conn) -> Result<(Msg, Bytes, Address), WireError> {
    let env = conn.rx.recv().await?.ok_or(WireError::Closed)?;
    if env.to.to_string() != HANDSHAKE_ADDR {
        return Err(unexpected("an envelope to the handshake address"));
    }
    let msg = pb::HandshakeMsg::decode(env.payload.as_ref())?;
    let msg = msg.msg.ok_or(unexpected("a handshake message"))?;
    if env.kind != kind_of(&msg) {
        return Err(unexpected("the envelope kind of that handshake message"));
    }
    Ok((msg, env.payload, env.from))
}

/// Checks that an envelope comes from the address its sender claimed.
fn sent_by(from: &Address, claimed: &Address) -> Result<(), WireError> {
    if from == claimed {
        Ok(())
    } else {
        Err(unexpected("an envelope from the claimed address"))
    }
}

async fn refuse(conn: &mut Conn, from: &Address, err: &WireError) {
    let (detail, refuser_lacks) = match err {
        WireError::MissingFeature {
            feature,
            missing_on,
        } => (feature.clone(), *missing_on == Side::Local),
        WireError::NotAdmitted { node } => (node.clone(), false),
        WireError::Version { ours, theirs, .. } => (version_detail(*ours, *theirs), false),
        other => (other.to_string(), false),
    };
    let message = match err {
        WireError::Version {
            ours,
            theirs,
            client,
            ..
        } => version_message_for_peer(*ours, *theirs, *client),
        _ => String::new(),
    };
    let refusal = pb::Refusal {
        code: err.code().as_str().to_owned(),
        detail,
        refuser_lacks,
        message,
    };
    let _ = send_msg(conn, from, Msg::Refusal(refusal)).await;
    let _ = conn.tx.close().await;
}

/// Ends the handshake with `err`, telling the peer why with a `Refusal`
/// unless the connection is already gone.
async fn fail<T>(conn: &mut Conn, from: &Address, err: WireError) -> Result<T, WireError> {
    if !matches!(err, WireError::Closed | WireError::Timeout { .. }) {
        refuse(conn, from, &err).await;
    }
    Err(err)
}

/// The most characters of a peer's refusal code kept in errors and logs.
pub const REFUSAL_CODE_MAX: usize = 64;
/// The most characters of a peer's refusal detail or message kept.
pub const REFUSAL_TEXT_MAX: usize = 512;

/// Peer text made safe for errors and logs: control characters (newlines
/// included) become spaces, so a peer cannot forge log lines, and the text
/// is cut to `max` characters, so a peer cannot fill a log with one
/// refusal.
fn peer_text(s: &str, max: usize) -> String {
    let mut out: String = s
        .chars()
        .take(max)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if s.chars().nth(max).is_some() {
        out.push_str("...");
    }
    out
}

/// The error a peer's `Refusal` stands for. `local` is this side's hello
/// and `peer_kind` the refuser's kind, so a version refusal on a client
/// link names the same side to upgrade on both ends.
fn from_refusal(r: pb::Refusal, local: &LocalHello, peer_kind: PeerKind) -> WireError {
    let r = pb::Refusal {
        code: peer_text(&r.code, REFUSAL_CODE_MAX),
        detail: peer_text(&r.detail, REFUSAL_TEXT_MAX),
        message: peer_text(&r.message, REFUSAL_TEXT_MAX),
        ..r
    };
    match r.code.as_str() {
        c if codes::WIRE_FEATURE_MISSING == c => WireError::MissingFeature {
            feature: r.detail,
            missing_on: if r.refuser_lacks {
                Side::Remote
            } else {
                Side::Local
            },
        },
        c if codes::WIRE_NOT_ADMITTED == c => WireError::NotAdmitted { node: r.detail },
        c if codes::WIRE_BAD_PROOF == c => WireError::BadProof,
        c if codes::WIRE_VERSION == c => {
            // A detail without ranges stays a plain refusal: never made-up
            // versions in the message.
            let Some((theirs, ours)) = parse_version_detail(&r.detail) else {
                return WireError::Refused {
                    code: r.code,
                    detail: if r.message.is_empty() {
                        r.detail
                    } else {
                        r.message
                    },
                };
            };
            let client = if local.kind == PeerKind::Client {
                Some(Side::Local)
            } else if peer_kind == PeerKind::Client {
                Some(Side::Remote)
            } else {
                None
            };
            WireError::Version {
                ours: ours.unwrap_or(local.versions),
                theirs,
                client,
                said: (!r.message.is_empty()).then_some(r.message),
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

fn check_welcome(
    info: &ConnInfo,
    local: &LocalHello,
    w: &pb::Welcome,
    from: &Address,
) -> Result<Peer, WireError> {
    let key = parse_key(&w.node_key)?;
    check_tls(info, &key)?;
    // A client runs only on its newest version: a server that picked a
    // lower one (an older server, or one that still negotiates) is a
    // mismatch, refused like any other. Nodes take any version they speak.
    let fits = match local.kind {
        PeerKind::Client => w.ver == local.versions.1,
        PeerKind::Node | PeerKind::Agent => (local.versions.0..=local.versions.1).contains(&w.ver),
    };
    if !fits {
        return Err(WireError::Version {
            ours: local.versions,
            theirs: (w.ver, w.ver),
            client: (local.kind == PeerKind::Client).then_some(Side::Local),
            said: None,
        });
    }
    nonce_of(&w.nonce)?;
    let features = check_features(
        (&local.features, &local.required),
        (&w.features, &w.required),
    )?;
    let (kind, node, addr) = claimed(w.kind, &w.node, &w.addr)?;
    if kind != PeerKind::Node {
        return Err(unexpected("a node to accept the link"));
    }
    match (local.kind, node == local.node) {
        (PeerKind::Node, true) => return Err(unexpected("a node other than this one")),
        (PeerKind::Client | PeerKind::Agent, false) => {
            return Err(unexpected("the node this client or agent belongs to"));
        }
        _ => {}
    }
    sent_by(from, &addr)?;
    Ok(Peer {
        kind,
        addr,
        node,
        key,
        ver: w.ver,
        features,
        offered: w.features.iter().cloned().collect(),
    })
}

async fn dial_inner(conn: &mut Conn, local: &LocalHello) -> Result<Peer, WireError> {
    let me = local.key.public();
    let hello = pb::Hello {
        min_ver: local.versions.0,
        max_ver: local.versions.1,
        node_key: Bytes::copy_from_slice(&me.to_bytes()),
        features: local.features.clone(),
        required: local.required.clone(),
        nonce: Bytes::copy_from_slice(&fresh_nonce()?),
        node: local.node.to_string(),
        kind: local.kind.to_pb(),
        addr: local.addr.to_string(),
    };
    let hello_bytes = send_msg(conn, &local.addr, Msg::Hello(hello)).await?;
    let (welcome, welcome_bytes, from) = match recv_msg(conn).await {
        Ok((Msg::Welcome(w), b, from)) => (w, b, from),
        Ok((Msg::Refusal(r), ..)) => return Err(from_refusal(r, local, PeerKind::Node)),
        Ok(_) => return fail(conn, &local.addr, unexpected("welcome")).await,
        Err(e) => return fail(conn, &local.addr, e).await,
    };
    let peer = match check_welcome(&conn.info, local, &welcome, &from) {
        Ok(p) => p,
        Err(e) => return fail(conn, &local.addr, e).await,
    };
    let proof = match recv_msg(conn).await {
        Ok((Msg::Proof(p), _, from)) if from == peer.addr => p,
        Ok((Msg::Refusal(r), ..)) => return Err(from_refusal(r, local, PeerKind::Node)),
        Ok(_) => return fail(conn, &local.addr, unexpected("proof from the acceptor")).await,
        Err(e) => return fail(conn, &local.addr, e).await,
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
        return fail(conn, &local.addr, WireError::BadProof).await;
    }
    let sig = local
        .key
        .sign(&transcript(DIALER, &hello_bytes, &welcome_bytes, binding));
    send_msg(
        conn,
        &local.addr,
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
    from: &Address,
    admit: Admit<'_>,
) -> Result<Peer, WireError> {
    let key = parse_key(&h.node_key)?;
    check_tls(info, &key)?;
    nonce_of(&h.nonce)?;
    // A client must match this node's version exactly; nodes negotiate.
    // Agents negotiate too: they run under this node, from the same build,
    // so they never lag it the way a separately installed client can.
    let ver = if h.kind == pb::PeerKind::Client as i32 {
        client_version(local.versions, (h.min_ver, h.max_ver))?
    } else {
        pick_version(local.versions, (h.min_ver, h.max_ver))?
    };
    let features = check_features(
        (&local.features, &local.required),
        (&h.features, &h.required),
    )?;
    let (kind, node, addr) = claimed(h.kind, &h.node, &h.addr)?;
    match (kind, node == local.node) {
        (PeerKind::Node, true) => return Err(unexpected("a node other than this one")),
        (PeerKind::Client | PeerKind::Agent, false) => {
            return Err(unexpected("a client or agent of this node"));
        }
        _ => {}
    }
    sent_by(from, &addr)?;
    let peer = Peer {
        kind,
        addr,
        node,
        key,
        ver,
        features,
        offered: h.features.iter().cloned().collect(),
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
    let (hello, hello_bytes, from) = match recv_msg(conn).await {
        Ok((Msg::Hello(h), b, from)) => (h, b, from),
        Ok(_) => return fail(conn, &local.addr, unexpected("hello")).await,
        Err(e) => return fail(conn, &local.addr, e).await,
    };
    let peer = match check_hello(&conn.info, local, &hello, &from, admit) {
        Ok(p) => p,
        Err(e) => return fail(conn, &local.addr, e).await,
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
    let welcome_bytes = send_msg(conn, &local.addr, Msg::Welcome(welcome)).await?;
    let binding = conn.info.channel_binding;
    let sig = local
        .key
        .sign(&transcript(ACCEPTOR, &hello_bytes, &welcome_bytes, binding));
    send_msg(
        conn,
        &local.addr,
        Msg::Proof(pb::Proof {
            proof: Bytes::copy_from_slice(&sig),
        }),
    )
    .await?;
    match recv_msg(conn).await {
        Ok((Msg::Proof(p), _, from)) if from == peer.addr => {
            if peer
                .key
                .verify(
                    &transcript(DIALER, &hello_bytes, &welcome_bytes, binding),
                    &p.proof,
                )
                .is_err()
            {
                return fail(conn, &local.addr, WireError::BadProof).await;
            }
            Ok(peer)
        }
        Ok((Msg::Refusal(r), ..)) => Err(from_refusal(r, local, peer.kind)),
        Ok(_) => fail(conn, &local.addr, unexpected("proof from the dialer")).await,
        Err(e) => fail(conn, &local.addr, e).await,
    }
}
