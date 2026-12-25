//! Fuzz checks for the ProtoWire handshake (`src/handshake.rs`, spec 5),
//! shared by the cargo-fuzz targets `wire_handshake_msg`,
//! `wire_handshake_accept` and `wire_handshake_dial`
//! (`devtools/fuzz/fuzz_targets/`) and by the proptest mirror
//! `tests/fuzz_handshake_props.rs`, which also replays the committed
//! corpora and regressions.
//!
//! - `msg`: `pb::HandshakeMsg::decode` on raw bytes, `pick_version` on
//!   arbitrary ranges and `check_features` on arbitrary lists, each
//!   against an independent oracle.
//! - `accept`: `accept_handshake` over `Conn::pair` against a dialer that
//!   plays a script decoded from the input (mutated hellos, garbage and
//!   valid proofs, early refusals, extra envelopes, sleeps, close).
//! - `dial`: the mirror, `dial_handshake` against a scripted acceptor.
//!
//! The scripted peer knows its keys' secrets (`Keypair::from_seed`), so
//! it can sign a correct proof; every check runs on a current-thread
//! runtime with paused time, so timeouts cost nothing. Each check panics
//! on a broken invariant and never on hostile input.

#![allow(dead_code, clippy::expect_used, clippy::unwrap_used)]

use std::cell::Cell;
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use h7_identity::{KeyKind, Keypair, PublicKey};
use h7_kernel::{Address, Envelope, Kind};
use h7_wire::handshake::{
    FEATURES, HANDSHAKE_ADDR, LocalHello, MAX_VER, MIN_VER, Peer, PeerKind, accept_handshake,
    check_features, dial_handshake, pick_version,
};
use h7_wire::pb::{self, handshake_msg::Msg};
use h7_wire::{Conn, Side, WireError};
use prost::Message;
use tokio::time::Instant;

/// The handshake timeout every scripted run uses.
pub const TIMEOUT: Duration = Duration::from_secs(5);
/// Sends this close to the deadline race the timeout; the strict model
/// skips such runs (the generic invariants still hold).
const MARGIN: Duration = Duration::from_millis(3);
/// Most script ops decoded from one input.
pub const MAX_OPS: usize = 24;

// The transcript each proof signs (spec 5). Restated here on purpose: a
// scripted peer that signs this layout and links proves the layout.
const PROOF_CONTEXT: &[u8] = b"h7 ProtoWire v1 handshake transcript";
pub const ACCEPTOR: &[u8] = b"/acceptor";
pub const DIALER: &[u8] = b"/dialer";

pub const DESK: &str = "h7://o/desk";
pub const LAPTOP: &str = "h7://o/laptop";
pub const CLIENT: &str = "h7://o/desk/client/c1";
pub const AGENT: &str = "h7://o/desk/thread/4/agent/a1";
const ELSEWHERE: &str = "h7://o/elsewhere";

const BAD_KEY: &str = "h7/wire_bad_key";
const BAD_FRAME: &str = "h7/wire_bad_frame";
const BAD_PROOF: &str = "h7/wire_bad_proof";
const HANDSHAKE: &str = "h7/wire_handshake";
const VERSION: &str = "h7/wire_version";
const FEATURE: &str = "h7/wire_feature_missing";
const PEER_KEY: &str = "h7/wire_peer_key";
const NOT_ADMITTED: &str = "h7/wire_not_admitted";
const TIMEOUT_CODE: &str = "h7/wire_timeout";
const CLOSED: &str = "h7/wire_closed";

/// Every code a handshake may end with.
pub const CODES: &[&str] = &[
    BAD_FRAME,
    "h7/wire_bad_envelope",
    VERSION,
    FEATURE,
    "h7/wire_refused",
    BAD_PROOF,
    BAD_KEY,
    PEER_KEY,
    HANDSHAKE,
    TIMEOUT_CODE,
    CLOSED,
    NOT_ADMITTED,
    "h7/wire_entropy",
];

/// Names the feature lists draw from: the real ones, unknown ones, the
/// empty name, non-ASCII, near misses.
const VOCAB: &[&str] = &[
    "lane.v1",
    "busy.v1",
    "dedupe.v1",
    "grant_ref.v1",
    "x.req",
    "future.thing",
    "",
    "é",
    "LANE.V1",
    "lane.v1\0",
];

/// Codes a scripted `Refusal` carries.
const REFUSAL_CODES: &[&str] = &[
    FEATURE,
    NOT_ADMITTED,
    BAD_PROOF,
    VERSION,
    HANDSHAKE,
    BAD_KEY,
    "h7/wire_closed",
    "h7/other",
    "",
    "not a code",
];

// ---- input reader --------------------------------------------------------

/// Reads fuzz bytes; past the end every read is zero.
pub struct Src<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Src<'a> {
    pub fn new(data: &'a [u8]) -> Src<'a> {
        Src { data, pos: 0 }
    }

    pub fn is_empty(&self) -> bool {
        self.pos >= self.data.len()
    }

    pub fn u8(&mut self) -> u8 {
        let b = self.data.get(self.pos).copied().unwrap_or(0);
        self.pos = (self.pos + 1).min(self.data.len());
        b
    }

    pub fn u32(&mut self) -> u32 {
        u32::from_le_bytes([self.u8(), self.u8(), self.u8(), self.u8()])
    }

    pub fn take(&mut self, n: usize) -> &'a [u8] {
        let end = self.pos.saturating_add(n).min(self.data.len());
        let s = &self.data[self.pos..end];
        self.pos = end;
        s
    }
}

/// A version, biased to the edges.
fn ver(s: &mut Src) -> u32 {
    match s.u8() % 8 {
        0 => 0,
        1 => 1,
        2 => u32::MAX,
        3 => u32::MAX - 1,
        4 => MAX_VER,
        5 => MAX_VER.saturating_add(1),
        6 => u32::from(s.u8()),
        _ => s.u32(),
    }
}

fn put_ver(out: &mut Vec<u8>, v: u32) {
    out.push(7);
    out.extend_from_slice(&v.to_le_bytes());
}

/// A feature name: mostly from `VOCAB`, else raw (lossy UTF-8) bytes.
fn name(s: &mut Src) -> String {
    let b = s.u8();
    if b < 200 {
        VOCAB[usize::from(b) % VOCAB.len()].to_owned()
    } else {
        let n = usize::from(s.u8());
        String::from_utf8_lossy(s.take(n)).into_owned()
    }
}

fn put_name(out: &mut Vec<u8>, name: &str) {
    let b = name.as_bytes();
    let n = b.len().min(255);
    out.push(255);
    out.push(n as u8);
    out.extend_from_slice(&b[..n]);
}

fn list(s: &mut Src, max: usize) -> Vec<String> {
    let n = usize::from(s.u8()) % (max + 1);
    (0..n).map(|_| name(s)).collect()
}

fn put_list(out: &mut Vec<u8>, names: &[String], max: usize) {
    assert!(names.len() <= max, "at most {max} names");
    out.push(names.len() as u8);
    for n in names {
        put_name(out, n);
    }
}

fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| (*s).to_owned()).collect()
}

fn addr(s: &str) -> Address {
    s.parse().expect("a test address")
}

// ---- (a) to (c): messages, versions, features ---------------------------

/// The `wire_handshake_msg` target: the first byte picks the check.
pub fn msg(data: &[u8]) {
    let Some((&mode, rest)) = data.split_first() else {
        return;
    };
    match mode % 3 {
        0 => decode(rest),
        1 => versions(rest),
        _ => features(rest),
    }
}

/// `pb::HandshakeMsg::decode` on raw bytes: never panics, and whatever
/// it accepts re-encodes to bytes that decode to the same message and
/// encode the same again. A decoded hello or welcome then goes through
/// `pick_version` and `check_features` as the handshake would.
pub fn decode(data: &[u8]) {
    let Ok(m) = pb::HandshakeMsg::decode(data) else {
        return;
    };
    let bytes = m.encode_to_vec();
    let again = pb::HandshakeMsg::decode(bytes.as_slice()).expect("a re-encoded message decodes");
    assert_eq!(again, m, "HandshakeMsg round trip");
    assert_eq!(
        again.encode_to_vec(),
        bytes,
        "HandshakeMsg encoding is stable"
    );
    let ours = strings(FEATURES);
    match &m.msg {
        Some(Msg::Hello(h)) => {
            versions_agree((MIN_VER, MAX_VER), (h.min_ver, h.max_ver));
            features_agree((&ours, &[]), (&h.features, &h.required));
        }
        Some(Msg::Welcome(w)) => {
            features_agree((&ours, &[]), (&w.features, &w.required));
        }
        _ => {}
    }
}

/// `pick_version` on two ranges read from the input.
pub fn versions(data: &[u8]) {
    let mut s = Src::new(data);
    let ours = (ver(&mut s), ver(&mut s));
    let theirs = (ver(&mut s), ver(&mut s));
    versions_agree(ours, theirs);
}

/// True if both ranges are non-empty and overlap.
pub fn meets(a: (u32, u32), b: (u32, u32)) -> bool {
    a.0 <= a.1 && b.0 <= b.1 && a.0 <= b.1 && b.0 <= a.1
}

fn within(r: (u32, u32), v: u32) -> bool {
    (r.0..=r.1).contains(&v)
}

/// `Ok(v)` iff the ranges intersect, and `v` is the highest common
/// value; the error names both ranges as given; the result is symmetric.
pub fn versions_agree(ours: (u32, u32), theirs: (u32, u32)) {
    let got = pick_version(ours, theirs);
    match &got {
        Ok(v) => {
            assert!(
                meets(ours, theirs),
                "{ours:?} and {theirs:?} share no version, got {v}"
            );
            assert!(
                within(ours, *v) && within(theirs, *v),
                "{v} is not in both ranges"
            );
            if let Some(next) = v.checked_add(1) {
                assert!(
                    !within(ours, next) || !within(theirs, next),
                    "{v} is not the highest common version of {ours:?} and {theirs:?}"
                );
            }
        }
        Err(WireError::Version { ours: o, theirs: t }) => {
            assert!(
                !meets(ours, theirs),
                "{ours:?} and {theirs:?} meet but were refused"
            );
            assert_eq!((*o, *t), (ours, theirs), "the error names the ranges given");
        }
        Err(e) => panic!("pick_version gave {e:?}"),
    }
    assert_eq!(
        pick_version(theirs, ours).ok(),
        got.ok(),
        "pick_version is symmetric"
    );
}

/// `check_features` on four lists read from the input.
pub fn features(data: &[u8]) {
    let mut s = Src::new(data);
    let our_offer = if s.u8() < 128 {
        strings(FEATURES)
    } else {
        list(&mut s, 8)
    };
    let our_req = list(&mut s, 4);
    let their_offer = list(&mut s, 8);
    let their_req = list(&mut s, 4);
    features_agree((&our_offer, &our_req), (&their_offer, &their_req));
}

/// The oracle: `Ok(ours ∩ theirs)` unless one side requires a feature the
/// other does not offer; then `Err(side that lacks it)`.
pub fn expect_features(
    ours: (&[String], &[String]),
    theirs: (&[String], &[String]),
) -> Result<BTreeSet<String>, ()> {
    let our_offer: BTreeSet<&String> = ours.0.iter().collect();
    let their_offer: BTreeSet<&String> = theirs.0.iter().collect();
    if ours.1.iter().any(|f| !their_offer.contains(f))
        || theirs.1.iter().any(|f| !our_offer.contains(f))
    {
        return Err(());
    }
    Ok(our_offer
        .intersection(&their_offer)
        .map(|f| (*f).clone())
        .collect())
}

/// Unknown features are ignored, a missing required feature names the
/// side that lacks it, and `Ok` is ours ∩ theirs; the mirror call agrees.
pub fn features_agree(ours: (&[String], &[String]), theirs: (&[String], &[String])) {
    let our_offer: BTreeSet<&String> = ours.0.iter().collect();
    let their_offer: BTreeSet<&String> = theirs.0.iter().collect();
    let got = check_features(ours, theirs);
    match (&got, expect_features(ours, theirs)) {
        (Ok(set), Ok(want)) => assert_eq!(set, &want, "agreed features are ours ∩ theirs"),
        (
            Err(WireError::MissingFeature {
                feature,
                missing_on: Side::Remote,
            }),
            Err(()),
        ) => assert!(
            ours.1.contains(feature) && !their_offer.contains(feature),
            "`{feature}` is not one we require and they lack"
        ),
        (
            Err(WireError::MissingFeature {
                feature,
                missing_on: Side::Local,
            }),
            Err(()),
        ) => assert!(
            theirs.1.contains(feature) && !our_offer.contains(feature),
            "`{feature}` is not one they require and we lack"
        ),
        (got, want) => panic!("check_features gave {got:?}, the oracle {want:?}"),
    }
    match (check_features(theirs, ours), &got) {
        (Ok(a), Ok(b)) => assert_eq!(&a, b, "the agreed set is symmetric"),
        (
            Err(WireError::MissingFeature {
                missing_on: Side::Local | Side::Remote,
                ..
            }),
            Err(_),
        ) => {}
        (a, b) => panic!("mirror check_features gave {a:?}, this side {b:?}"),
    }
}

// ---- scripts --------------------------------------------------------------

/// A hello (dialer script) or welcome (acceptor script), as a base shape
/// plus mutations.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Claim {
    /// Hello: node, client or agent (`% 3`); the welcome's empty or full
    /// `addr` (`/ 3 % 2`).
    pub kind: u8,
    /// Which scripted key it names (`% 2`).
    pub key: u8,
    /// Hello `(min, max)`; a welcome's `ver` is `.0`. `None`: our range.
    pub vers: Option<(u32, u32)>,
    /// `None`: `FEATURES`.
    pub features: Option<Vec<String>>,
    pub required: Vec<String>,
    /// `(mutation, parameter)`, at most two.
    pub muts: Vec<(u8, u8)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Op {
    /// Send a hello or welcome built from the claim.
    Claim(Claim),
    /// Send raw payload bytes (kind `% 9`; to `HANDSHAKE_ADDR` below 200).
    Raw {
        kind: u8,
        payload: Vec<u8>,
    },
    /// A `Proof` with these bytes.
    GarbageProof(Vec<u8>),
    /// A real signature (`% 8`: 0 correct, then a wrong role, key, hello,
    /// binding, sender, envelope kind or destination).
    Proof(u8),
    Refusal {
        code: u8,
        detail: String,
        lacks: bool,
    },
    /// An envelope that is not a handshake message.
    Extra(u8),
    /// Wait up to `10 * (n % 8 + 1)` ms for a message.
    Recv(u8),
    /// Sleep `97 * (n % 64)` ms.
    Sleep(u8),
    Close,
    /// Send the first claim again.
    Replay,
}

/// The side under test and the connection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cfg {
    /// Local features: plain, offers and requires `x.req`, offers it only,
    /// requires `lane.v1` (`% 4`).
    pub local: u8,
    /// Acceptor admits all, none, the first scripted key only (`% 3`).
    pub admit: u8,
    /// The TLS peer key: none, scripted key 0, key 1, a stranger (`% 4`).
    pub tls: u8,
    /// Channel binding: none for 0, else `[b; 32]`.
    pub binding: u8,
    /// Key seeds.
    pub seed: u8,
    /// Dial only: the dialer is a node, a client or an agent (`% 3`).
    pub me: u8,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Script {
    pub cfg: Cfg,
    pub ops: Vec<Op>,
}

fn parse_claim(s: &mut Src) -> Claim {
    let kind = s.u8();
    let key = s.u8();
    let vers = (s.u8() >= 160).then(|| (ver(s), ver(s)));
    let features = (s.u8() >= 154).then(|| list(s, 6));
    let required = if s.u8() >= 180 {
        list(s, 3)
    } else {
        Vec::new()
    };
    let n = (s.u8() % 5).saturating_sub(2);
    let muts = (0..n).map(|_| (s.u8(), s.u8())).collect();
    Claim {
        kind,
        key,
        vers,
        features,
        required,
        muts,
    }
}

fn put_claim(out: &mut Vec<u8>, c: &Claim) {
    out.extend_from_slice(&[c.kind, c.key]);
    match c.vers {
        Some((a, b)) => {
            out.push(255);
            put_ver(out, a);
            put_ver(out, b);
        }
        None => out.push(0),
    }
    match &c.features {
        Some(f) => {
            out.push(255);
            put_list(out, f, 6);
        }
        None => out.push(0),
    }
    if c.required.is_empty() {
        out.push(0);
    } else {
        out.push(255);
        put_list(out, &c.required, 3);
    }
    assert!(c.muts.len() <= 2, "at most two mutations");
    out.push(c.muts.len() as u8 + 2);
    for &(m, p) in &c.muts {
        out.extend_from_slice(&[m, p]);
    }
}

fn parse_op(s: &mut Src) -> Op {
    match s.u8() % 10 {
        0 => Op::Claim(parse_claim(s)),
        1 => {
            let kind = s.u8();
            let n = usize::from(s.u8());
            Op::Raw {
                kind,
                payload: s.take(n).to_vec(),
            }
        }
        2 => {
            let n = usize::from(s.u8());
            Op::GarbageProof(s.take(n).to_vec())
        }
        3 => Op::Proof(s.u8()),
        4 => Op::Refusal {
            code: s.u8(),
            detail: name(s),
            lacks: s.u8() % 2 == 1,
        },
        5 => Op::Extra(s.u8()),
        6 => Op::Recv(s.u8()),
        7 => Op::Sleep(s.u8()),
        8 => Op::Close,
        _ => Op::Replay,
    }
}

fn put_bytes(out: &mut Vec<u8>, b: &[u8]) {
    let n = b.len().min(255);
    out.push(n as u8);
    out.extend_from_slice(&b[..n]);
}

/// Decodes a script; never fails.
pub fn parse(data: &[u8]) -> Script {
    let mut s = Src::new(data);
    let cfg = Cfg {
        local: s.u8(),
        admit: s.u8(),
        tls: s.u8(),
        binding: s.u8(),
        seed: s.u8(),
        me: s.u8(),
    };
    let mut ops = Vec::new();
    while !s.is_empty() && ops.len() < MAX_OPS {
        ops.push(parse_op(&mut s));
    }
    Script { cfg, ops }
}

impl Script {
    /// The bytes `parse` reads back as this script (seeds, regressions).
    pub fn to_bytes(&self) -> Vec<u8> {
        let c = self.cfg;
        let mut out = vec![c.local, c.admit, c.tls, c.binding, c.seed, c.me];
        for op in &self.ops {
            match op {
                Op::Claim(claim) => {
                    out.push(0);
                    put_claim(&mut out, claim);
                }
                Op::Raw { kind, payload } => {
                    out.extend_from_slice(&[1, *kind]);
                    put_bytes(&mut out, payload);
                }
                Op::GarbageProof(b) => {
                    out.push(2);
                    put_bytes(&mut out, b);
                }
                Op::Proof(v) => out.extend_from_slice(&[3, *v]),
                Op::Refusal {
                    code,
                    detail,
                    lacks,
                } => {
                    out.extend_from_slice(&[4, *code]);
                    put_name(&mut out, detail);
                    out.push(u8::from(*lacks));
                }
                Op::Extra(v) => out.extend_from_slice(&[5, *v]),
                Op::Recv(v) => out.extend_from_slice(&[6, *v]),
                Op::Sleep(v) => out.extend_from_slice(&[7, *v]),
                Op::Close => out.push(8),
                Op::Replay => out.push(9),
            }
        }
        out
    }
}

// ---- building messages ------------------------------------------------------

/// The transcript a proof signs: context, role, both messages' exact
/// bytes (length-prefixed) and the channel binding (zeros without one).
pub fn transcript(role: &[u8], hello: &[u8], welcome: &[u8], binding: Option<[u8; 32]>) -> Vec<u8> {
    let mut m = Vec::new();
    m.extend_from_slice(PROOF_CONTEXT);
    m.extend_from_slice(role);
    m.extend_from_slice(&(hello.len() as u64).to_be_bytes());
    m.extend_from_slice(hello);
    m.extend_from_slice(&(welcome.len() as u64).to_be_bytes());
    m.extend_from_slice(welcome);
    m.extend_from_slice(&binding.unwrap_or([0; 32]));
    m
}

fn kind_of(msg: &Msg) -> Kind {
    match msg {
        Msg::Hello(_) => Kind::Call,
        Msg::Welcome(_) => Kind::Reply,
        Msg::Proof(_) | Msg::Refusal(_) => Kind::Event,
    }
}

fn encode(msg: Msg) -> Bytes {
    Bytes::from(pb::HandshakeMsg { msg: Some(msg) }.encode_to_vec())
}

fn envelope(from: &Address, msg: Msg) -> Envelope {
    Envelope::new(
        kind_of(&msg),
        from.clone(),
        addr(HANDSHAKE_ADDR),
        encode(msg),
    )
}

/// The handshake message an envelope carries, if it decodes as one.
pub fn decode_msg(env: &Envelope) -> Option<Msg> {
    pb::HandshakeMsg::decode(env.payload.as_ref()).ok()?.msg
}

fn other_kind(not: Kind, p: u8) -> Kind {
    let others: Vec<Kind> = Kind::ALL.into_iter().filter(|k| *k != not).collect();
    others[usize::from(p) % others.len()]
}

fn wrong_to(p: u8) -> Address {
    addr(["h7://_/_/wire/other", DESK, "h7://_/_/wire/handshake/x/y"][usize::from(p) % 3])
}

fn bad_key_bytes(m: u8, p: u8) -> Bytes {
    if m == 0 {
        let mut n = usize::from(p) % 64;
        if n == 32 {
            n = 33;
        }
        Bytes::from(vec![p; n])
    } else {
        // Small-order points: the identity and a point of order 4.
        let mut k = [0u8; 32];
        if p.is_multiple_of(2) {
            k[0] = 1;
        }
        Bytes::copy_from_slice(&k)
    }
}

fn bad_nonce(p: u8) -> Bytes {
    let mut n = usize::from(p) % 64;
    if n == 32 {
        n = 0;
    }
    Bytes::from(vec![7; n])
}

/// A built claim: the envelope, the codes it must be refused with (empty:
/// a hello or welcome the other side must accept), the key it names.
pub struct Built {
    pub env: Envelope,
    pub fatal: Vec<&'static str>,
    pub key: Option<PublicKey>,
    pub from: Address,
}

fn tls_fatal(tls: Option<[u8; 32]>, key: Option<&PublicKey>, fatal: &mut Vec<&'static str>) {
    if let (Some(t), Some(k)) = (tls, key)
        && t != k.to_bytes()
    {
        fatal.push(PEER_KEY);
    }
}

/// A hello from the scripted dialer to `acc`.
pub fn build_hello(
    c: &Claim,
    keys: &[Keypair; 2],
    acc: &LocalHello,
    tls: Option<[u8; 32]>,
) -> Built {
    let key = keys[usize::from(c.key % 2)].public();
    let kind_sel = c.kind % 3;
    let (kind, node, a) = match kind_sel {
        0 => (
            pb::PeerKind::Node,
            LAPTOP,
            if (c.kind / 3).is_multiple_of(2) {
                ""
            } else {
                LAPTOP
            },
        ),
        1 => (pb::PeerKind::Client, DESK, CLIENT),
        _ => (pb::PeerKind::Agent, DESK, AGENT),
    };
    let (min_ver, max_ver) = c.vers.unwrap_or((MIN_VER, MAX_VER));
    let mut h = pb::Hello {
        min_ver,
        max_ver,
        node_key: Bytes::copy_from_slice(&key.to_bytes()),
        features: c.features.clone().unwrap_or_else(|| strings(FEATURES)),
        required: c.required.clone(),
        nonce: Bytes::from(vec![0x11; 32]),
        node: node.to_owned(),
        kind: kind as i32,
        addr: a.to_owned(),
    };
    let mut env_kind = Kind::Call;
    let mut to = addr(HANDSHAKE_ADDR);
    let mut from_wrong = false;
    let mut key_ok = true;
    let mut fatal = Vec::new();
    for &(m, p) in &c.muts {
        match m % 12 {
            0 | 1 => {
                h.node_key = bad_key_bytes(m % 12, p);
                key_ok = false;
                fatal.push(BAD_KEY);
            }
            2 => {
                h.nonce = bad_nonce(p);
                fatal.push(HANDSHAKE);
            }
            3 => {
                h.kind = [0, 4, -1, i32::MAX, 99][usize::from(p) % 5];
                fatal.push(HANDSHAKE);
            }
            4 => {
                // Not a peer of this acceptor: a node claiming the
                // acceptor's own node, a client or agent of another node.
                match kind_sel {
                    0 => {
                        h.node = DESK.into();
                        h.addr = DESK.into();
                    }
                    1 => {
                        h.node = LAPTOP.into();
                        h.addr = "h7://o/laptop/client/c1".into();
                    }
                    _ => {
                        h.node = LAPTOP.into();
                        h.addr = "h7://o/laptop/agent/a1".into();
                    }
                }
                fatal.push(HANDSHAKE);
            }
            5 => {
                // An address that does not fit the kind.
                h.addr = match kind_sel {
                    0 => "h7://o/laptop/thread/1",
                    1 => ["h7://o/desk/thread/42", "h7://o/desk/client/c1/agent/2"]
                        [usize::from(p) % 2],
                    _ => "h7://o/desk/svc/files",
                }
                .into();
                fatal.push(HANDSHAKE);
            }
            6 => {
                h.node = [
                    "",
                    "laptop",
                    "h7://o/laptop/thread/1",
                    "h7://O!/x",
                    "h7://o",
                ][usize::from(p) % 5]
                    .into();
                fatal.push(HANDSHAKE);
            }
            7 => {
                (h.min_ver, h.max_ver) = [
                    (0, 0),
                    (2, 9),
                    (u32::MAX, u32::MAX),
                    (1, 0),
                    (MAX_VER + 1, u32::MAX),
                ][usize::from(p) % 5];
            }
            8 => h.required.push("x.never".into()),
            9 => {
                to = wrong_to(p);
                fatal.push(HANDSHAKE);
            }
            10 => {
                env_kind = other_kind(Kind::Call, p);
                fatal.push(HANDSHAKE);
            }
            _ => {
                from_wrong = true;
                fatal.push(HANDSHAKE);
            }
        }
    }
    if !meets((MIN_VER, MAX_VER), (h.min_ver, h.max_ver)) {
        fatal.push(VERSION);
    }
    if expect_features((&acc.features, &acc.required), (&h.features, &h.required)).is_err() {
        fatal.push(FEATURE);
    }
    let key = key_ok.then_some(key);
    tls_fatal(tls, key.as_ref(), &mut fatal);
    let claimed = if h.addr.is_empty() { &h.node } else { &h.addr };
    let from = match claimed.parse::<Address>() {
        Ok(a) if !from_wrong => a,
        _ => addr(ELSEWHERE),
    };
    let env = Envelope::new(env_kind, from.clone(), to, encode(Msg::Hello(h)));
    Built {
        env,
        fatal,
        key,
        from,
    }
}

/// A welcome from the scripted acceptor (node `DESK`) to `dialer`.
pub fn build_welcome(
    c: &Claim,
    keys: &[Keypair; 2],
    dialer: &LocalHello,
    tls: Option<[u8; 32]>,
) -> Built {
    let key = keys[usize::from(c.key % 2)].public();
    let mut w = pb::Welcome {
        ver: c.vers.map_or(MAX_VER, |v| v.0),
        node_key: Bytes::copy_from_slice(&key.to_bytes()),
        features: c.features.clone().unwrap_or_else(|| strings(FEATURES)),
        required: c.required.clone(),
        nonce: Bytes::from(vec![0x22; 32]),
        node: DESK.into(),
        kind: pb::PeerKind::Node as i32,
        addr: if (c.kind / 3).is_multiple_of(2) {
            ""
        } else {
            DESK
        }
        .into(),
    };
    let mut env_kind = Kind::Reply;
    let mut to = addr(HANDSHAKE_ADDR);
    let mut from_wrong = false;
    let mut key_ok = true;
    let mut fatal = Vec::new();
    for &(m, p) in &c.muts {
        match m % 12 {
            0 | 1 => {
                w.node_key = bad_key_bytes(m % 12, p);
                key_ok = false;
                fatal.push(BAD_KEY);
            }
            2 => {
                w.nonce = bad_nonce(p);
                fatal.push(HANDSHAKE);
            }
            3 => w.ver = [0, MAX_VER + 1, u32::MAX, 7][usize::from(p) % 4],
            4 => w.required.push("x.never".into()),
            5 => {
                w.kind = [
                    pb::PeerKind::Client as i32,
                    pb::PeerKind::Agent as i32,
                    0,
                    9,
                    -3,
                ][usize::from(p) % 5];
                fatal.push(HANDSHAKE);
            }
            6 => {
                // The dialer's own node for a node, another node for a
                // client or agent.
                let n = if dialer.kind == PeerKind::Node {
                    LAPTOP
                } else {
                    "h7://o/other"
                };
                w.node = n.into();
                w.addr = n.into();
                fatal.push(HANDSHAKE);
            }
            7 => {
                w.addr = "h7://o/desk/thread/1".into();
                fatal.push(HANDSHAKE);
            }
            8 => {
                w.node = ["", "desk", "h7://o/desk/svc/a", "h7://o"][usize::from(p) % 4].into();
                fatal.push(HANDSHAKE);
            }
            9 => {
                to = wrong_to(p);
                fatal.push(HANDSHAKE);
            }
            10 => {
                env_kind = other_kind(Kind::Reply, p);
                fatal.push(HANDSHAKE);
            }
            _ => {
                from_wrong = true;
                fatal.push(HANDSHAKE);
            }
        }
    }
    if !within((MIN_VER, MAX_VER), w.ver) {
        fatal.push(VERSION);
    }
    if expect_features(
        (&dialer.features, &dialer.required),
        (&w.features, &w.required),
    )
    .is_err()
    {
        fatal.push(FEATURE);
    }
    let key = key_ok.then_some(key);
    tls_fatal(tls, key.as_ref(), &mut fatal);
    let claimed = if w.addr.is_empty() { &w.node } else { &w.addr };
    let from = match claimed.parse::<Address>() {
        Ok(a) if !from_wrong => a,
        _ => addr(ELSEWHERE),
    };
    let env = Envelope::new(env_kind, from.clone(), to, encode(Msg::Welcome(w)));
    Built {
        env,
        fatal,
        key,
        from,
    }
}

// ---- the scripted peer --------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    /// The script dials; `accept_handshake` is under test.
    Dialer,
    /// The script accepts; `dial_handshake` is under test.
    Acceptor,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sort {
    Claim,
    Raw,
    GarbageProof,
    Proof,
    Refusal,
    Extra,
    Replay,
    Close,
}

/// One thing the script did to the connection.
pub struct Sent {
    pub at: Instant,
    /// `None` for a close.
    pub env: Option<Envelope>,
    pub sort: Sort,
    /// For a claim: the codes it must be refused with.
    pub fatal: Vec<&'static str>,
}

#[derive(Default)]
pub struct Log {
    pub sent: Vec<Sent>,
    pub got: Vec<Envelope>,
}

struct Scripted<'a> {
    role: Role,
    keys: &'a [Keypair; 2],
    /// The side under test's hello (acceptor's view of `local`).
    local: &'a LocalHello,
    tls: Option<[u8; 32]>,
    binding: Option<[u8; 32]>,
}

async fn pump(conn: &mut Conn, log: &mut Log) {
    for _ in 0..4 {
        tokio::task::yield_now().await;
    }
    while let Ok(Ok(Some(e))) = tokio::time::timeout(Duration::ZERO, conn.rx.recv()).await {
        log.got.push(e);
    }
}

async fn send(conn: &mut Conn, log: &mut Log, env: Envelope, sort: Sort, fatal: Vec<&'static str>) {
    let at = Instant::now();
    if conn.tx.send(env.clone()).await.is_ok() {
        log.sent.push(Sent {
            at,
            env: Some(env),
            sort,
            fatal,
        });
    }
}

/// The first envelope the script sent (what the side under test reads first).
fn first_sent(log: &Log) -> Option<&Envelope> {
    log.sent.first().and_then(|s| s.env.as_ref())
}

impl Scripted<'_> {
    /// The hello and welcome the side under test reads or sends, as far
    /// as the script knows them.
    fn hello_welcome(&self, log: &Log) -> (Bytes, Bytes) {
        let first_got = log
            .got
            .first()
            .map(|e| e.payload.clone())
            .unwrap_or_default();
        let first_sent = first_sent(log)
            .map(|e| e.payload.clone())
            .unwrap_or_default();
        match self.role {
            Role::Dialer => (first_sent, first_got),
            Role::Acceptor => (first_got, first_sent),
        }
    }

    async fn run(&self, conn: &mut Conn, script: &Script, done: &Cell<Option<Instant>>) -> Log {
        let start = Instant::now();
        let mut log = Log::default();
        let mut me = addr(match self.role {
            Role::Dialer => LAPTOP,
            Role::Acceptor => DESK,
        });
        let mut signer = 0usize;
        for op in &script.ops {
            pump(conn, &mut log).await;
            match op {
                Op::Claim(c) => {
                    let b = match self.role {
                        Role::Dialer => build_hello(c, self.keys, self.local, self.tls),
                        Role::Acceptor => build_welcome(c, self.keys, self.local, self.tls),
                    };
                    signer = usize::from(c.key % 2);
                    if self.role == Role::Dialer {
                        me = b.from.clone();
                    }
                    send(conn, &mut log, b.env, Sort::Claim, b.fatal).await;
                }
                Op::Raw { kind, payload } => {
                    let to = if *kind < 200 {
                        addr(HANDSHAKE_ADDR)
                    } else {
                        addr("h7://o/desk/thread/1")
                    };
                    let k = Kind::ALL[usize::from(*kind) % Kind::ALL.len()];
                    let env = Envelope::new(k, me.clone(), to, Bytes::from(payload.clone()));
                    send(conn, &mut log, env, Sort::Raw, Vec::new()).await;
                }
                Op::GarbageProof(b) => {
                    let msg = Msg::Proof(pb::Proof {
                        proof: Bytes::from(b.clone()),
                    });
                    send(
                        conn,
                        &mut log,
                        envelope(&me, msg),
                        Sort::GarbageProof,
                        Vec::new(),
                    )
                    .await;
                }
                Op::Proof(v) => {
                    let (mut hello, welcome) = self.hello_welcome(&log);
                    let (right, wrong) = match self.role {
                        Role::Dialer => (DIALER, ACCEPTOR),
                        Role::Acceptor => (ACCEPTOR, DIALER),
                    };
                    let mut role = right;
                    let mut key = signer;
                    let mut binding = self.binding;
                    match v % 8 {
                        1 => role = wrong,
                        2 => key = 1 - signer,
                        3 => {
                            let mut h = hello.to_vec();
                            match h.last_mut() {
                                Some(b) => *b ^= 1,
                                None => h.push(0),
                            }
                            hello = Bytes::from(h);
                        }
                        4 => {
                            binding = match binding {
                                Some(b) if b == [0xEE; 32] => None,
                                _ => Some([0xEE; 32]),
                            };
                        }
                        _ => {}
                    }
                    let sig = self.keys[key].sign(&transcript(role, &hello, &welcome, binding));
                    let mut env = envelope(
                        &me,
                        Msg::Proof(pb::Proof {
                            proof: Bytes::copy_from_slice(&sig),
                        }),
                    );
                    match v % 8 {
                        5 => env.from = addr(ELSEWHERE),
                        6 => env.kind = Kind::Call,
                        7 => env.to = wrong_to(*v),
                        _ => {}
                    }
                    send(conn, &mut log, env, Sort::Proof, Vec::new()).await;
                }
                Op::Refusal {
                    code,
                    detail,
                    lacks,
                } => {
                    let msg = Msg::Refusal(pb::Refusal {
                        code: REFUSAL_CODES[usize::from(*code) % REFUSAL_CODES.len()].into(),
                        detail: detail.clone(),
                        refuser_lacks: *lacks,
                    });
                    send(
                        conn,
                        &mut log,
                        envelope(&me, msg),
                        Sort::Refusal,
                        Vec::new(),
                    )
                    .await;
                }
                Op::Extra(p) => {
                    let env = if p.is_multiple_of(2) {
                        Envelope::new(
                            Kind::Call,
                            me.clone(),
                            addr("h7://o/desk/thread/1"),
                            Bytes::from_static(b"x"),
                        )
                    } else {
                        Envelope::new(Kind::Busy, me.clone(), addr(HANDSHAKE_ADDR), Bytes::new())
                    };
                    send(conn, &mut log, env, Sort::Extra, Vec::new()).await;
                }
                Op::Recv(n) => {
                    let wait = Duration::from_millis(10 * (u64::from(*n % 8) + 1));
                    if let Ok(Ok(Some(e))) = tokio::time::timeout(wait, conn.rx.recv()).await {
                        log.got.push(e);
                    }
                }
                Op::Sleep(n) => {
                    tokio::time::sleep(Duration::from_millis(97 * u64::from(*n % 64))).await;
                }
                Op::Close => {
                    let at = Instant::now();
                    if conn.tx.close().await.is_ok() {
                        log.sent.push(Sent {
                            at,
                            env: None,
                            sort: Sort::Close,
                            fatal: Vec::new(),
                        });
                    }
                }
                Op::Replay => {
                    let first = log
                        .sent
                        .iter()
                        .find(|s| s.sort == Sort::Claim)
                        .and_then(|s| s.env.clone());
                    if let Some(env) = first {
                        send(conn, &mut log, env, Sort::Replay, Vec::new()).await;
                    }
                }
            }
        }
        // Read until the side under test is done.
        loop {
            pump(conn, &mut log).await;
            if done.get().is_some() {
                break;
            }
            assert!(
                Instant::now() < start + TIMEOUT + Duration::from_secs(60),
                "the handshake did not finish within its timeout"
            );
            match tokio::time::timeout(Duration::from_millis(50), conn.rx.recv()).await {
                Ok(Ok(Some(e))) => log.got.push(e),
                Ok(Ok(None)) => tokio::time::sleep(Duration::from_millis(1)).await,
                _ => {}
            }
        }
        pump(conn, &mut log).await;
        log
    }
}

// ---- running and checking ---------------------------------------------------

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .start_paused(true)
        .build()
        .expect("a current-thread runtime")
}

/// The scripted keys and the side under test's key.
fn keys(seed: u8) -> ([Keypair; 2], Arc<Keypair>) {
    let k = |s: u8| Keypair::from_seed(KeyKind::Node, &[s; 32]);
    (
        [k(seed), k(seed.wrapping_add(1))],
        Arc::new(k(seed.wrapping_add(128))),
    )
}

fn with_features(mut l: LocalHello, sel: u8) -> LocalHello {
    match sel % 4 {
        1 => {
            l.features.push("x.req".into());
            l.required.push("x.req".into());
        }
        2 => l.features.push("x.req".into()),
        3 => l.required.push("lane.v1".into()),
        _ => {}
    }
    l
}

fn tls_key(sel: u8, keys: &[Keypair; 2]) -> Option<[u8; 32]> {
    match sel % 4 {
        0 => None,
        1 => Some(keys[0].public().to_bytes()),
        2 => Some(keys[1].public().to_bytes()),
        _ => Some([0x42; 32]),
    }
}

fn binding(sel: u8) -> Option<[u8; 32]> {
    (sel != 0).then_some([sel; 32])
}

/// True if `env` is a proof from `from`, to the handshake address, that
/// verifies over `t` under `key`.
fn proof_verifies(env: &Envelope, from: &Address, key: &PublicKey, t: &[u8]) -> bool {
    env.to.to_string() == HANDSHAKE_ADDR
        && env.kind == Kind::Event
        && &env.from == from
        && matches!(decode_msg(env), Some(Msg::Proof(p)) if key.verify(t, &p.proof).is_ok())
}

fn pb_kind(k: PeerKind) -> i32 {
    match k {
        PeerKind::Node => pb::PeerKind::Node as i32,
        PeerKind::Client => pb::PeerKind::Client as i32,
        PeerKind::Agent => pb::PeerKind::Agent as i32,
    }
}

fn key_of(bytes: &[u8]) -> Option<PublicKey> {
    PublicKey::from_bytes(bytes.try_into().ok()?).ok()
}

/// What the strict model says the run must end with.
#[derive(Debug)]
enum Want {
    Skip,
    Timeout,
    Closed,
    Ok,
    /// Not `Ok`, any code.
    NotOk,
    /// Ended by the peer's refusal: an error and no refusal back.
    TheirRefusal,
    /// An error with one of these codes.
    Err(Vec<&'static str>),
}

fn check_want(want: &Want, res: &Result<Peer, WireError>, refused_back: bool) {
    match (want, res) {
        (Want::Skip, _) => {}
        (Want::Ok, Ok(_)) => {}
        (Want::Timeout, Err(WireError::Timeout { .. })) => {}
        (Want::Closed, Err(WireError::Closed)) => {}
        (Want::NotOk, Err(_)) => {}
        (Want::TheirRefusal, Err(_)) => assert!(!refused_back, "answered a refusal with a refusal"),
        (Want::Err(codes), Err(e)) if codes.contains(&e.code()) => {}
        (want, res) => panic!("wanted {want:?}, got {res:?}"),
    }
}

/// The sends the side under test saw before its deadline, and whether a
/// send raced the deadline.
fn effective(log: &Log, deadline: Instant) -> (Vec<&Sent>, bool) {
    let racy = log
        .sent
        .iter()
        .any(|s| s.at + MARGIN > deadline && s.at < deadline + MARGIN);
    (log.sent.iter().filter(|s| s.at < deadline).collect(), racy)
}

fn check_common(res: &Result<Peer, WireError>, start: Instant, done: Option<Instant>) {
    let done = done.expect("the side under test finished");
    assert!(
        done <= start + TIMEOUT,
        "the handshake ran past its timeout"
    );
    if let Err(e) = res {
        assert!(CODES.contains(&e.code()), "unexpected code {}", e.code());
        if let WireError::Timeout { after, during } = e {
            assert_eq!(*during, "handshake");
            assert_eq!(*after, TIMEOUT);
            assert!(
                done + MARGIN >= start + TIMEOUT,
                "a timeout before the deadline"
            );
        }
    }
}

/// A refusal the side under test sent: its code is the error it returned.
fn check_refusal(r: &pb::Refusal, res: &Result<Peer, WireError>) {
    let Err(e) = res else {
        panic!("sent a refusal ({}) and linked", r.code)
    };
    assert_eq!(r.code, e.code(), "the refusal carries the error's code");
    assert!(
        !matches!(e, WireError::Closed | WireError::Timeout { .. }),
        "refused on {e:?}"
    );
}

/// Checks the refusal's feature fields against both offers: the refuser
/// lacks a feature the peer requires, or the peer lacks one it requires.
fn check_feature_refusal(
    r: &pb::Refusal,
    refuser: (&[String], &[String]),
    peer: (&[String], &[String]),
) {
    if r.code != FEATURE {
        return;
    }
    let f = &r.detail;
    if r.refuser_lacks {
        assert!(
            peer.1.contains(f) && !refuser.0.contains(f),
            "refuser_lacks, but `{f}` is not one the peer requires and the refuser lacks"
        );
    } else {
        assert!(
            refuser.1.contains(f) && !peer.0.contains(f),
            "`{f}` is not one the refuser requires and the peer lacks"
        );
    }
}

/// The `wire_handshake_accept` target.
pub fn accept(data: &[u8]) {
    let _ = run_accept(&parse(data));
}

/// Runs `accept_handshake` against a dialer playing `script` and checks
/// every invariant; returns the acceptor's result.
pub fn run_accept(script: &Script) -> Result<Peer, WireError> {
    let cfg = script.cfg;
    let (keys, my_key) = keys(cfg.seed);
    let local = with_features(LocalHello::new(addr(DESK), my_key.clone()), cfg.local);
    let tls = tls_key(cfg.tls, &keys);
    let bind = binding(cfg.binding);
    let first = keys[0].public();
    let admit_sel = cfg.admit % 3;
    let admits = move |k: &PublicKey| match admit_sel {
        0 => true,
        1 => false,
        _ => *k == first,
    };
    let admit = |p: &Peer| admits(&p.key);
    runtime().block_on(async {
        let (mut cd, mut ca) = Conn::pair(64);
        ca.info.tls_peer_key = tls;
        ca.info.channel_binding = bind;
        let start = Instant::now();
        let done = Cell::new(None);
        let peer = Scripted {
            role: Role::Dialer,
            keys: &keys,
            local: &local,
            tls,
            binding: bind,
        };
        let acc = async {
            let r = accept_handshake(&mut ca, &local, TIMEOUT, &admit).await;
            done.set(Some(Instant::now()));
            r
        };
        let (res, log) = tokio::join!(acc, peer.run(&mut cd, script, &done));
        check_common(&res, start, done.get());

        // What the acceptor sent: [], [refusal], [welcome, proof] or
        // [welcome, proof, refusal], all from DESK to the handshake address.
        let out: Vec<Msg> = log
            .got
            .iter()
            .map(|e| {
                assert_eq!(
                    e.to.to_string(),
                    HANDSHAKE_ADDR,
                    "acceptor's envelope destination"
                );
                assert_eq!(e.from, addr(DESK), "acceptor's envelope sender");
                let m = decode_msg(e).expect("the acceptor sends handshake messages");
                assert_eq!(e.kind, kind_of(&m), "envelope kind of {m:?}");
                m
            })
            .collect();
        let h0 = first_sent(&log).cloned();
        let hello = h0.as_ref().and_then(|e| match decode_msg(e) {
            Some(Msg::Hello(h)) => Some(h),
            _ => None,
        });
        let refusal = match out.as_slice() {
            [] => None,
            [Msg::Refusal(r)] => Some(r),
            [Msg::Welcome(_), Msg::Proof(_)] => None,
            [Msg::Welcome(_), Msg::Proof(_), Msg::Refusal(r)] => Some(r),
            other => panic!("the acceptor sent {other:?}"),
        };
        if let Some(r) = refusal {
            check_refusal(r, &res);
            if let Some(h) = &hello {
                check_feature_refusal(
                    r,
                    (&local.features, &local.required),
                    (&h.features, &h.required),
                );
            }
        }
        let welcomed = matches!(out.first(), Some(Msg::Welcome(_)));
        if let Some(Msg::Welcome(w)) = out.first() {
            let h0 = h0.as_ref().expect("a welcome answers a hello");
            let h = hello.as_ref().expect("a welcome answers a hello");
            assert!(meets((MIN_VER, MAX_VER), (h.min_ver, h.max_ver)));
            assert_eq!(w.ver, MAX_VER.min(h.max_ver), "the welcome's version");
            assert_eq!(w.node_key.as_ref(), &my_key.public().to_bytes());
            assert_eq!(w.nonce.len(), 32);
            assert_eq!((w.node.as_str(), w.addr.as_str()), (DESK, DESK));
            assert_eq!(w.kind, pb::PeerKind::Node as i32);
            assert_eq!(
                (&w.features, &w.required),
                (&local.features, &local.required)
            );
            let t = transcript(ACCEPTOR, &h0.payload, &log.got[0].payload, bind);
            assert!(
                proof_verifies(&log.got[1], &addr(DESK), &my_key.public(), &t),
                "the acceptor's proof verifies"
            );
        }
        if let Ok(peer) = &res {
            assert!(welcomed && refusal.is_none(), "linked without a welcome");
            let h = hello.as_ref().expect("linked without a hello");
            assert_eq!(
                peer.key.to_bytes().as_slice(),
                h.node_key.as_ref(),
                "peer key"
            );
            assert_eq!(peer.ver, MAX_VER.min(h.max_ver), "peer version");
            let want = expect_features(
                (&local.features, &local.required),
                (&h.features, &h.required),
            );
            assert_eq!(Ok(&peer.features), want.as_ref(), "peer features");
            assert_eq!(pb_kind(peer.kind), h.kind, "peer kind");
            assert_eq!(peer.node.to_string(), h.node);
            let claimed = if h.addr.is_empty() { &h.node } else { &h.addr };
            assert_eq!(&peer.addr.to_string(), claimed);
            assert!(admits(&peer.key), "linked a peer admit refused");
            let proof = log
                .sent
                .get(1)
                .and_then(|s| s.env.as_ref())
                .expect("linked without the dialer's proof");
            let t = transcript(
                DIALER,
                &h0.as_ref().expect("hello").payload,
                &log.got[0].payload,
                bind,
            );
            assert!(
                proof_verifies(proof, &peer.addr, &peer.key, &t),
                "linked on a proof that does not verify"
            );
        }

        // The strict model.
        let (eff, racy) = effective(&log, start + TIMEOUT);
        let want = if racy {
            Want::Skip
        } else {
            match eff.first() {
                None => Want::Timeout,
                Some(s) => match s.sort {
                    Sort::Close => Want::Closed,
                    Sort::Raw => Want::Skip,
                    Sort::Claim if !s.fatal.is_empty() => {
                        assert!(!welcomed, "welcomed a hello it must refuse ({:?})", s.fatal);
                        Want::Err(s.fatal.clone())
                    }
                    Sort::Claim => {
                        let h = hello.as_ref().expect("a clean claim is a hello");
                        let k = key_of(&h.node_key).expect("a clean claim has a valid key");
                        if !admits(&k) {
                            Want::Err(vec![NOT_ADMITTED])
                        } else {
                            assert!(welcomed, "did not welcome a hello it must accept");
                            match eff.get(1) {
                                None => Want::Timeout,
                                Some(s) => match s.sort {
                                    Sort::Close => Want::Closed,
                                    Sort::Raw => Want::NotOk,
                                    Sort::Refusal => Want::TheirRefusal,
                                    Sort::Proof => {
                                        let t = transcript(
                                            DIALER,
                                            &eff[0].env.as_ref().expect("hello").payload,
                                            &log.got[0].payload,
                                            bind,
                                        );
                                        let from: Address = if h.addr.is_empty() {
                                            addr(&h.node)
                                        } else {
                                            addr(&h.addr)
                                        };
                                        let env = s.env.as_ref().expect("a proof envelope");
                                        if proof_verifies(env, &from, &k, &t) {
                                            Want::Ok
                                        } else {
                                            Want::Err(vec![BAD_PROOF, HANDSHAKE])
                                        }
                                    }
                                    Sort::GarbageProof => Want::Err(vec![BAD_PROOF, HANDSHAKE]),
                                    Sort::Claim | Sort::Extra | Sort::Replay => {
                                        Want::Err(vec![HANDSHAKE, BAD_FRAME])
                                    }
                                },
                            }
                        }
                    }
                    _ => {
                        assert!(!welcomed, "welcomed something that is not a hello");
                        Want::Err(vec![HANDSHAKE, BAD_FRAME])
                    }
                },
            }
        };
        check_want(&want, &res, refusal.is_some());
        res
    })
}

/// The `wire_handshake_dial` target.
pub fn dial(data: &[u8]) {
    let _ = run_dial(&parse(data));
}

/// Runs `dial_handshake` against an acceptor playing `script` and checks
/// every invariant; returns the dialer's result.
pub fn run_dial(script: &Script) -> Result<Peer, WireError> {
    let cfg = script.cfg;
    let (keys, my_key) = keys(cfg.seed);
    let local = match cfg.me % 3 {
        0 => LocalHello::new(addr(LAPTOP), my_key.clone()),
        1 => LocalHello::client(addr(CLIENT), my_key.clone()),
        _ => LocalHello {
            kind: PeerKind::Agent,
            addr: addr(AGENT),
            ..LocalHello::new(addr(DESK), my_key.clone())
        },
    };
    let local = with_features(local, cfg.local);
    let tls = tls_key(cfg.tls, &keys);
    let bind = binding(cfg.binding);
    runtime().block_on(async {
        let (mut cd, mut ca) = Conn::pair(64);
        cd.info.tls_peer_key = tls;
        cd.info.channel_binding = bind;
        let start = Instant::now();
        let done = Cell::new(None);
        let peer = Scripted {
            role: Role::Acceptor,
            keys: &keys,
            local: &local,
            tls,
            binding: bind,
        };
        let dialer = async {
            let r = dial_handshake(&mut cd, &local, TIMEOUT).await;
            done.set(Some(Instant::now()));
            r
        };
        let (res, log) = tokio::join!(dialer, peer.run(&mut ca, script, &done));
        check_common(&res, start, done.get());

        // What the dialer sent: [hello], [hello, refusal] or [hello, proof].
        let out: Vec<Msg> = log
            .got
            .iter()
            .map(|e| {
                assert_eq!(
                    e.to.to_string(),
                    HANDSHAKE_ADDR,
                    "dialer's envelope destination"
                );
                assert_eq!(e.from, local.addr, "dialer's envelope sender");
                let m = decode_msg(e).expect("the dialer sends handshake messages");
                assert_eq!(e.kind, kind_of(&m), "envelope kind of {m:?}");
                m
            })
            .collect();
        let Some(Msg::Hello(h)) = out.first() else {
            panic!("the dialer did not start with a hello: {out:?}")
        };
        assert_eq!((h.min_ver, h.max_ver), (MIN_VER, MAX_VER));
        assert_eq!(h.node_key.as_ref(), &my_key.public().to_bytes());
        assert_eq!(h.nonce.len(), 32);
        assert_eq!(
            (&h.features, &h.required),
            (&local.features, &local.required)
        );
        assert_eq!(h.node, local.node.to_string());
        assert_eq!(h.addr, local.addr.to_string());
        let hello_bytes = log.got[0].payload.clone();
        let w0 = first_sent(&log).cloned();
        let welcome = w0.as_ref().and_then(|e| match decode_msg(e) {
            Some(Msg::Welcome(w)) => Some(w),
            _ => None,
        });
        let (refusal, proved) = match &out[1..] {
            [] => (None, false),
            [Msg::Refusal(r)] => (Some(r), false),
            [Msg::Proof(_)] => (None, true),
            other => panic!("the dialer sent {other:?} after its hello"),
        };
        if let Some(r) = refusal {
            check_refusal(r, &res);
            if let Some(w) = &welcome {
                check_feature_refusal(
                    r,
                    (&local.features, &local.required),
                    (&w.features, &w.required),
                );
            }
        }
        assert_eq!(
            proved,
            res.is_ok(),
            "the dialer proves its key iff it links"
        );
        if let Ok(peer) = &res {
            let w = welcome.as_ref().expect("linked without a welcome");
            let w0 = w0.as_ref().expect("welcome");
            assert_eq!(
                peer.key.to_bytes().as_slice(),
                w.node_key.as_ref(),
                "peer key"
            );
            assert_eq!(peer.ver, w.ver, "peer version");
            let want = expect_features(
                (&local.features, &local.required),
                (&w.features, &w.required),
            );
            assert_eq!(Ok(&peer.features), want.as_ref(), "peer features");
            assert_eq!((peer.kind, peer.node.clone()), (PeerKind::Node, addr(DESK)));
            assert_eq!(peer.addr, addr(DESK));
            let t = transcript(ACCEPTOR, &hello_bytes, &w0.payload, bind);
            let proof = log
                .sent
                .get(1)
                .and_then(|s| s.env.as_ref())
                .expect("linked without the acceptor's proof");
            assert!(
                proof_verifies(proof, &peer.addr, &peer.key, &t),
                "linked on a proof that does not verify"
            );
            let t = transcript(DIALER, &hello_bytes, &w0.payload, bind);
            assert!(
                proof_verifies(&log.got[1], &local.addr, &my_key.public(), &t),
                "the dialer's proof verifies"
            );
        }

        let (eff, racy) = effective(&log, start + TIMEOUT);
        let want = if racy {
            Want::Skip
        } else {
            match eff.first() {
                None => Want::Timeout,
                Some(s) => match s.sort {
                    Sort::Close => Want::Closed,
                    Sort::Raw => Want::Skip,
                    Sort::Refusal => Want::TheirRefusal,
                    Sort::Claim if !s.fatal.is_empty() => Want::Err(s.fatal.clone()),
                    Sort::Claim => {
                        let w = welcome.as_ref().expect("a clean claim is a welcome");
                        let k = key_of(&w.node_key).expect("a clean claim has a valid key");
                        match eff.get(1) {
                            None => Want::Timeout,
                            Some(s) => match s.sort {
                                Sort::Close => Want::Closed,
                                Sort::Raw => Want::NotOk,
                                Sort::Refusal => Want::TheirRefusal,
                                Sort::Proof => {
                                    let t = transcript(
                                        ACCEPTOR,
                                        &hello_bytes,
                                        &eff[0].env.as_ref().expect("welcome").payload,
                                        bind,
                                    );
                                    let env = s.env.as_ref().expect("a proof envelope");
                                    if proof_verifies(env, &addr(DESK), &k, &t) {
                                        Want::Ok
                                    } else {
                                        Want::Err(vec![BAD_PROOF, HANDSHAKE])
                                    }
                                }
                                Sort::GarbageProof => Want::Err(vec![BAD_PROOF, HANDSHAKE]),
                                Sort::Claim | Sort::Extra | Sort::Replay => {
                                    Want::Err(vec![HANDSHAKE, BAD_FRAME])
                                }
                            },
                        }
                    }
                    _ => Want::Err(vec![HANDSHAKE, BAD_FRAME]),
                },
            }
        };
        check_want(&want, &res, refusal.is_some());
        res
    })
}
