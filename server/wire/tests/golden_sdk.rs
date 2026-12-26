//! Cross-language golden vectors for the link layer (`link.proto`) and the
//! LEB128 frame prefix.
//!
//! `tests/golden/link/*.json` are shared with the TypeScript SDK
//! (`sdk/ts/test/golden_contract.test.ts`): prost and protobuf-es must
//! produce the same bytes for the same message. Each file is a JSON array
//! of cases sorted by name, `{name, fields, hex}`:
//!
//! - `fields`: the message field by field, proto field names. Bytes are
//!   lowercase hex, 64-bit integers decimal strings, enums their proto
//!   names (`PEER_KIND_NODE`). `HandshakeMsg` is `{"msg": null}` or
//!   `{"msg": {"hello": {...}}}` (one key: the oneof case).
//! - `hex`: the protobuf bytes (for `frames.json`: the varint length and
//!   the body), lowercase hex.
//!
//! Long runs of one byte are written `{RR*N}` (N >= 1024 copies of byte
//! `RR`), so the 16 MiB frame stays small on disk.
//!
//! This test builds every value with `h7_wire` types and checks prost
//! encode == `hex`, decode(`hex`) == value and the fields.
//!
//! These are the shared Rust/TS contract fixtures, the one allowed kind of
//! golden file in H7: they pin the wire contract both languages must meet,
//! not a snapshot of some output. `H7_BLESS=1` rewrites them (sorted, LF,
//! stable order) only when the contract changes on purpose, in a PR that
//! says so.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fmt::Debug;
use std::path::PathBuf;

use bytes::{Bytes, BytesMut};
use h7_wire::WireConfig;
use h7_wire::frame::{FrameCodec, peek_varint, read_frame, write_frame};
use h7_wire::pb::{self, handshake_msg};
use prost::Message;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio_util::codec::{Decoder, Encoder};

// ---------------------------------------------------------------------------
// Golden file plumbing (the same rules as server/kernel/tests/golden_sdk.rs).

/// Shortest run of one byte written as `{RR*N}`.
const RUN_MIN: usize = 1024;

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(char::from(DIGITS[usize::from(b >> 4)]));
        out.push(char::from(DIGITS[usize::from(b & 0x0f)]));
    }
    out
}

fn is_hex_digit(c: u8) -> bool {
    c.is_ascii_digit() || (b'a'..=b'f').contains(&c)
}

/// Writes every run of at least `RUN_MIN` copies of one two-digit hex unit
/// as `{RR*N}`, on byte boundaries of each stretch of hex digits. `expand`
/// undoes it exactly.
fn compress(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = String::with_capacity(b.len().min(1 << 16));
    let mut i = 0;
    let mut start = 0;
    while i < b.len() {
        if is_hex_digit(b[i]) && (i == 0 || !is_hex_digit(b[i - 1])) {
            start = i;
        }
        if (i - start).is_multiple_of(2)
            && i + 1 < b.len()
            && is_hex_digit(b[i])
            && is_hex_digit(b[i + 1])
        {
            let mut k = 1;
            while i + 2 * (k + 1) <= b.len() && b[i + 2 * k] == b[i] && b[i + 2 * k + 1] == b[i + 1]
            {
                k += 1;
            }
            if k >= RUN_MIN {
                out.push('{');
                out.push(char::from(b[i]));
                out.push(char::from(b[i + 1]));
                out.push('*');
                out.push_str(&k.to_string());
                out.push('}');
                i += 2 * k;
                continue;
            }
        }
        out.push(char::from(b[i]));
        i += 1;
    }
    out
}

/// Expands `{RR*N}` runs. Anything else is copied as is.
fn expand(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = String::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'{'
            && let Some((unit, count, used)) = run_at(&b[i..])
        {
            for _ in 0..count {
                out.push_str(unit);
            }
            i += used;
            continue;
        }
        out.push(char::from(b[i]));
        i += 1;
    }
    out
}

/// `{RR*N}` at the start of `b`: the unit, N and the bytes used.
fn run_at(b: &[u8]) -> Option<(&str, usize, usize)> {
    if b.len() < 6 || !is_hex_digit(b[1]) || !is_hex_digit(b[2]) || b[3] != b'*' {
        return None;
    }
    let digits = b[4..].iter().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 || b[4] == b'0' || b.get(4 + digits) != Some(&b'}') {
        return None;
    }
    let count = std::str::from_utf8(&b[4..4 + digits]).ok()?.parse().ok()?;
    let unit = std::str::from_utf8(&b[1..3]).ok()?;
    Some((unit, count, 5 + digits))
}

/// Golden hex (runs allowed) to bytes.
fn unhex(s: &str) -> Vec<u8> {
    let s = expand(s);
    assert!(s.len().is_multiple_of(2), "odd-length hex");
    s.as_bytes()
        .chunks(2)
        .map(|pair| {
            let pair = std::str::from_utf8(pair).unwrap();
            assert!(pair.bytes().all(is_hex_digit), "bad hex {pair:?}");
            u8::from_str_radix(pair, 16).unwrap()
        })
        .collect()
}

/// Asserts equal bytes, naming the first difference rather than printing
/// megabytes.
fn assert_same_bytes(case: &str, what: &str, got: &[u8], want: &[u8]) {
    if got == want {
        return;
    }
    let at = got
        .iter()
        .zip(want)
        .position(|(a, b)| a != b)
        .unwrap_or(got.len().min(want.len()));
    let window = |b: &[u8]| hex(&b[at.min(b.len())..(at + 16).min(b.len())]);
    panic!(
        "{case}: {what} differs at byte {at} (got {} bytes, want {}): got {}.., want {}..",
        got.len(),
        want.len(),
        window(got),
        window(want)
    );
}

fn blessing() -> bool {
    std::env::var("H7_BLESS").is_ok_and(|v| v == "1")
}

fn golden_path(file: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden/link")
        .join(file)
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
struct Case<F> {
    name: String,
    fields: F,
    hex: String,
}

trait Golden: Sized + PartialEq + Debug {
    type Fields: Serialize + DeserializeOwned + PartialEq + Debug;
    fn fields(&self) -> Self::Fields;
    fn encode(&self) -> Vec<u8>;
    /// Asserts that `bytes` decode to `self`.
    fn check_decode(&self, name: &str, bytes: &[u8]);
}

fn check<T: Golden>(file: &str, mut cases: Vec<(String, T)>) {
    cases.sort_by(|a, b| a.0.cmp(&b.0));
    for pair in cases.windows(2) {
        assert_ne!(pair[0].0, pair[1].0, "duplicate case name");
    }
    let expected: Vec<Case<T::Fields>> = cases
        .iter()
        .map(|(name, value)| Case {
            name: name.clone(),
            fields: value.fields(),
            hex: compress(&hex(&value.encode())),
        })
        .collect();
    let text = serde_json::to_string_pretty(&expected).unwrap() + "\n";
    let path = golden_path(file);
    if blessing() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &text).unwrap();
        return;
    }
    let on_disk = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{}: {e}; run with H7_BLESS=1", path.display()));
    let found: Vec<Case<T::Fields>> =
        serde_json::from_str(&on_disk).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    for case in &found {
        let name = case.name.as_str();
        let Some((_, value)) = cases.iter().find(|(n, _)| n == name) else {
            panic!("{file}: case {name} is not built by this test; run with H7_BLESS=1");
        };
        let bytes = unhex(&case.hex);
        assert_same_bytes(name, "encoding", &value.encode(), &bytes);
        value.check_decode(name, &bytes);
        assert_eq!(value.fields(), case.fields, "{name}: fields");
    }
    let names = |v: &[Case<T::Fields>]| v.iter().map(|c| c.name.clone()).collect::<Vec<_>>();
    assert_eq!(
        names(&found),
        names(&expected),
        "{file}: case list; run with H7_BLESS=1"
    );
    assert!(
        on_disk == text,
        "{file}: not in blessed form (order, spacing or LF); run with H7_BLESS=1"
    );
}

fn named<T>(cases: Vec<(&str, T)>) -> Vec<(String, T)> {
    cases.into_iter().map(|(n, v)| (n.to_owned(), v)).collect()
}

/// prost messages: encode, and decode equal to the value.
macro_rules! prost_golden {
    ($ty:ty, $fields:ty, $to_fields:expr) => {
        impl Golden for $ty {
            type Fields = $fields;
            fn fields(&self) -> $fields {
                $to_fields(self)
            }
            fn encode(&self) -> Vec<u8> {
                self.encode_to_vec()
            }
            fn check_decode(&self, name: &str, bytes: &[u8]) {
                assert_eq!(<$ty>::decode(bytes).unwrap(), *self, "{name}: decode(hex)");
            }
        }
    };
}

// ---------------------------------------------------------------------------
// Fields.

fn peer_kind_name(kind: i32) -> String {
    pb::PeerKind::try_from(kind)
        .unwrap()
        .as_str_name()
        .to_owned()
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
struct HelloFields {
    min_ver: u32,
    max_ver: u32,
    node_key: String,
    features: Vec<String>,
    required: Vec<String>,
    nonce: String,
    node: String,
    kind: String,
    addr: String,
}

fn hello_fields(h: &pb::Hello) -> HelloFields {
    HelloFields {
        min_ver: h.min_ver,
        max_ver: h.max_ver,
        node_key: hex(&h.node_key),
        features: h.features.clone(),
        required: h.required.clone(),
        nonce: hex(&h.nonce),
        node: h.node.clone(),
        kind: peer_kind_name(h.kind),
        addr: h.addr.clone(),
    }
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
struct WelcomeFields {
    ver: u32,
    node_key: String,
    features: Vec<String>,
    required: Vec<String>,
    nonce: String,
    node: String,
    kind: String,
    addr: String,
}

fn welcome_fields(w: &pb::Welcome) -> WelcomeFields {
    WelcomeFields {
        ver: w.ver,
        node_key: hex(&w.node_key),
        features: w.features.clone(),
        required: w.required.clone(),
        nonce: hex(&w.nonce),
        node: w.node.clone(),
        kind: peer_kind_name(w.kind),
        addr: w.addr.clone(),
    }
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
struct ProofFields {
    proof: String,
}

fn proof_fields(p: &pb::Proof) -> ProofFields {
    ProofFields {
        proof: compress(&hex(&p.proof)),
    }
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
struct RefusalFields {
    code: String,
    detail: String,
    refuser_lacks: bool,
}

fn refusal_fields(r: &pb::Refusal) -> RefusalFields {
    RefusalFields {
        code: r.code.clone(),
        detail: r.detail.clone(),
        refuser_lacks: r.refuser_lacks,
    }
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum MsgFields {
    Hello(HelloFields),
    Welcome(WelcomeFields),
    Proof(ProofFields),
    Refusal(RefusalFields),
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
struct HandshakeMsgFields {
    msg: Option<MsgFields>,
}

fn handshake_fields(m: &pb::HandshakeMsg) -> HandshakeMsgFields {
    HandshakeMsgFields {
        msg: m.msg.as_ref().map(|msg| match msg {
            handshake_msg::Msg::Hello(h) => MsgFields::Hello(hello_fields(h)),
            handshake_msg::Msg::Welcome(w) => MsgFields::Welcome(welcome_fields(w)),
            handshake_msg::Msg::Proof(p) => MsgFields::Proof(proof_fields(p)),
            handshake_msg::Msg::Refusal(r) => MsgFields::Refusal(refusal_fields(r)),
        }),
    }
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
struct BusyFields {
    retry_after_ms: String,
}

fn busy_fields(b: &pb::Busy) -> BusyFields {
    BusyFields {
        retry_after_ms: b.retry_after_ms.to_string(),
    }
}

prost_golden!(pb::Hello, HelloFields, hello_fields);
prost_golden!(pb::Welcome, WelcomeFields, welcome_fields);
prost_golden!(pb::Proof, ProofFields, proof_fields);
prost_golden!(pb::Refusal, RefusalFields, refusal_fields);
prost_golden!(pb::HandshakeMsg, HandshakeMsgFields, handshake_fields);
prost_golden!(pb::Busy, BusyFields, busy_fields);

// ---------------------------------------------------------------------------
// Values.

fn key(seed: u8) -> Bytes {
    (0..32u8)
        .map(|i| i.wrapping_mul(31).wrapping_add(seed))
        .collect()
}

/// A typical dialer Hello.
fn hello() -> pb::Hello {
    pb::Hello {
        min_ver: 1,
        max_ver: 1,
        node_key: key(1),
        features: vec!["lanes".into(), "credit".into()],
        required: vec!["lanes".into()],
        nonce: key(2),
        node: "h7://you/laptop".into(),
        kind: pb::PeerKind::Node as i32,
        addr: String::new(),
    }
}

fn welcome() -> pb::Welcome {
    pb::Welcome {
        ver: 1,
        node_key: key(3),
        features: vec!["lanes".into(), "credit".into()],
        required: vec![],
        nonce: key(4),
        node: "h7://you/server".into(),
        kind: pb::PeerKind::Node as i32,
        addr: String::new(),
    }
}

/// 300 distinct feature names: the repeated field's count does not show
/// in the bytes, but each entry is its own tag and length.
fn long_features() -> Vec<String> {
    (0..300).map(|i| format!("feature-{i:03}.x_y~z")).collect()
}

/// One 200-byte feature name: a 2-byte length prefix.
fn long_feature_name() -> Vec<String> {
    vec!["f".repeat(200)]
}

fn hello_cases() -> Vec<(String, pb::Hello)> {
    let mut cases = named(vec![
        ("empty", pb::Hello::default()),
        ("typical", hello()),
        (
            "features_empty",
            pb::Hello {
                features: vec![],
                required: vec![],
                ..hello()
            },
        ),
        (
            "features_long_list",
            pb::Hello {
                features: long_features(),
                required: long_features(),
                ..hello()
            },
        ),
        (
            "features_long_name",
            pb::Hello {
                features: long_feature_name(),
                ..hello()
            },
        ),
        (
            "features_empty_string",
            pb::Hello {
                features: vec![String::new()],
                required: vec![String::new()],
                ..hello()
            },
        ),
        (
            "vers_zero",
            pb::Hello {
                min_ver: 0,
                max_ver: 0,
                ..hello()
            },
        ),
        (
            "vers_u32_max",
            pb::Hello {
                min_ver: u32::MAX,
                max_ver: u32::MAX,
                ..hello()
            },
        ),
        (
            "client_with_addr",
            pb::Hello {
                kind: pb::PeerKind::Client as i32,
                addr: "h7://you/laptop/client/tui-1".into(),
                ..hello()
            },
        ),
        (
            "key_and_nonce_empty",
            pb::Hello {
                node_key: Bytes::new(),
                nonce: Bytes::new(),
                ..hello()
            },
        ),
    ]);
    for kind in [
        pb::PeerKind::Unspecified,
        pb::PeerKind::Node,
        pb::PeerKind::Client,
        pb::PeerKind::Agent,
    ] {
        cases.push((
            format!("kind_{}", kind.as_str_name().to_lowercase()),
            pb::Hello {
                kind: kind as i32,
                ..hello()
            },
        ));
    }
    cases
}

fn welcome_cases() -> Vec<(String, pb::Welcome)> {
    let mut cases = named(vec![
        ("empty", pb::Welcome::default()),
        ("typical", welcome()),
        (
            "features_empty",
            pb::Welcome {
                features: vec![],
                required: vec![],
                ..welcome()
            },
        ),
        (
            "features_long_list",
            pb::Welcome {
                features: long_features(),
                required: long_features(),
                ..welcome()
            },
        ),
        (
            "features_long_name",
            pb::Welcome {
                features: long_feature_name(),
                ..welcome()
            },
        ),
        (
            "ver_zero",
            pb::Welcome {
                ver: 0,
                ..welcome()
            },
        ),
        (
            "ver_u32_max",
            pb::Welcome {
                ver: u32::MAX,
                ..welcome()
            },
        ),
        (
            "agent_with_addr",
            pb::Welcome {
                kind: pb::PeerKind::Agent as i32,
                addr: "h7://you/server/agent/a-1".into(),
                ..welcome()
            },
        ),
    ]);
    for kind in [
        pb::PeerKind::Unspecified,
        pb::PeerKind::Node,
        pb::PeerKind::Client,
        pb::PeerKind::Agent,
    ] {
        cases.push((
            format!("kind_{}", kind.as_str_name().to_lowercase()),
            pb::Welcome {
                kind: kind as i32,
                ..welcome()
            },
        ));
    }
    cases
}

fn proof_cases() -> Vec<(String, pb::Proof)> {
    named(vec![
        ("empty", pb::Proof::default()),
        (
            "ed25519_signature",
            pb::Proof {
                proof: (0..64u8).collect(),
            },
        ),
        (
            "one_byte",
            pb::Proof {
                proof: Bytes::from_static(&[0x00]),
            },
        ),
        (
            "long_4096",
            pb::Proof {
                proof: Bytes::from(vec![0xee; 4096]),
            },
        ),
    ])
}

fn refusal() -> pb::Refusal {
    pb::Refusal {
        code: "h7/wire_feature_missing".into(),
        detail: "lanes".into(),
        refuser_lacks: false,
        message: String::new(),
    }
}

fn refusal_cases() -> Vec<(String, pb::Refusal)> {
    named(vec![
        ("empty", pb::Refusal::default()),
        ("feature_missing", refusal()),
        (
            "refuser_lacks",
            pb::Refusal {
                refuser_lacks: true,
                ..refusal()
            },
        ),
        (
            "code_only",
            pb::Refusal {
                code: "h7/wire_version".into(),
                ..pb::Refusal::default()
            },
        ),
        (
            "detail_300_chars",
            pb::Refusal {
                detail: "d-_.~".repeat(60),
                ..refusal()
            },
        ),
    ])
}

fn handshake_cases() -> Vec<(String, pb::HandshakeMsg)> {
    let msg = |m: handshake_msg::Msg| pb::HandshakeMsg { msg: Some(m) };
    named(vec![
        ("none", pb::HandshakeMsg { msg: None }),
        ("hello", msg(handshake_msg::Msg::Hello(hello()))),
        (
            "hello_empty",
            msg(handshake_msg::Msg::Hello(pb::Hello::default())),
        ),
        (
            "hello_long_features",
            msg(handshake_msg::Msg::Hello(pb::Hello {
                features: long_features(),
                ..hello()
            })),
        ),
        ("welcome", msg(handshake_msg::Msg::Welcome(welcome()))),
        (
            "welcome_empty",
            msg(handshake_msg::Msg::Welcome(pb::Welcome::default())),
        ),
        (
            "proof",
            msg(handshake_msg::Msg::Proof(pb::Proof {
                proof: (0..64u8).collect(),
            })),
        ),
        (
            "proof_empty",
            msg(handshake_msg::Msg::Proof(pb::Proof::default())),
        ),
        ("refusal", msg(handshake_msg::Msg::Refusal(refusal()))),
        (
            "refusal_empty",
            msg(handshake_msg::Msg::Refusal(pb::Refusal::default())),
        ),
    ])
}

fn busy_cases() -> Vec<(String, pb::Busy)> {
    named(vec![
        ("retry_0", pb::Busy { retry_after_ms: 0 }),
        ("retry_1", pb::Busy { retry_after_ms: 1 }),
        ("retry_50", pb::Busy { retry_after_ms: 50 }),
        (
            "retry_127",
            pb::Busy {
                retry_after_ms: 127,
            },
        ),
        (
            "retry_128",
            pb::Busy {
                retry_after_ms: 128,
            },
        ),
        (
            "retry_60000",
            pb::Busy {
                retry_after_ms: 60_000,
            },
        ),
        (
            "retry_2p53_plus_1",
            pb::Busy {
                retry_after_ms: (1 << 53) + 1,
            },
        ),
        (
            "retry_u64_max",
            pb::Busy {
                retry_after_ms: u64::MAX,
            },
        ),
    ])
}

// ---------------------------------------------------------------------------
// Frames: a varint length, then the body (`len` copies of `fill`).

#[derive(Debug, PartialEq)]
struct Frame {
    len: usize,
    fill: u8,
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
struct FrameFields {
    len: usize,
    fill: String,
    prefix: String,
}

impl Frame {
    fn body(&self) -> Bytes {
        Bytes::from(vec![self.fill; self.len])
    }
}

fn max_frame() -> usize {
    WireConfig::default().max_frame
}

impl Golden for Frame {
    type Fields = FrameFields;

    fn fields(&self) -> FrameFields {
        let mut prefix = BytesMut::new();
        prost::encoding::encode_varint(self.len as u64, &mut prefix);
        FrameFields {
            len: self.len,
            fill: hex(&[self.fill]),
            prefix: hex(&prefix),
        }
    }

    fn encode(&self) -> Vec<u8> {
        let mut dst = BytesMut::new();
        FrameCodec::new(max_frame())
            .encode(self.body(), &mut dst)
            .unwrap();
        let mut blocking = Vec::new();
        write_frame(&mut blocking, &self.body()).unwrap();
        assert_eq!(
            dst.as_ref(),
            blocking.as_slice(),
            "FrameCodec and write_frame agree"
        );
        dst.to_vec()
    }

    fn check_decode(&self, name: &str, bytes: &[u8]) {
        let (len, head) = peek_varint(bytes).unwrap().unwrap();
        assert_eq!(len, self.len as u64, "{name}: peek_varint length");
        assert_eq!(
            head + self.len,
            bytes.len(),
            "{name}: prefix + body is the frame"
        );
        let mut src = BytesMut::from(bytes);
        let got = FrameCodec::new(max_frame())
            .decode(&mut src)
            .unwrap()
            .unwrap();
        assert_same_bytes(name, "FrameCodec body", &got, &self.body());
        assert!(src.is_empty(), "{name}: FrameCodec left bytes behind");
        let mut reader = bytes;
        let got = read_frame(&mut reader, max_frame()).unwrap().unwrap();
        assert_same_bytes(name, "read_frame body", &got, &self.body());
        assert!(
            read_frame(&mut reader, max_frame()).unwrap().is_none(),
            "{name}: clean end"
        );
    }
}

fn frame_cases() -> Vec<(String, Frame)> {
    [
        0usize,
        1,
        127,
        128,
        300,
        16_383,
        16_384,
        2_097_151,
        2_097_152,
        16 << 20,
    ]
    .into_iter()
    .map(|len| (format!("len_{len:08}"), Frame { len, fill: 0x5a }))
    .collect()
}

#[test]
fn hello_vectors() {
    check("hello.json", hello_cases());
}

#[test]
fn welcome_vectors() {
    check("welcome.json", welcome_cases());
}

#[test]
fn proof_vectors() {
    check("proof.json", proof_cases());
}

#[test]
fn refusal_vectors() {
    check("refusal.json", refusal_cases());
}

#[test]
fn handshake_msg_vectors() {
    check("handshake_msg.json", handshake_cases());
}

#[test]
fn busy_vectors() {
    check("busy.json", busy_cases());
}

#[test]
fn frame_vectors() {
    check("frames.json", frame_cases());
}

/// LEB128 prefixes written out by hand, so blessed vectors cannot drift
/// with prost's varint encoder.
#[test]
fn hand_written_frame_prefixes() {
    for (len, prefix) in [
        (0usize, "00"),
        (1, "01"),
        (127, "7f"),
        (128, "8001"),
        (300, "ac02"),
        (16_383, "ff7f"),
        (16_384, "808001"),
        (2_097_151, "ffff7f"),
        (2_097_152, "80808001"),
        (16 << 20, "80808008"),
    ] {
        assert_eq!(Frame { len, fill: 0 }.fields().prefix, prefix, "len {len}");
    }
    assert_eq!(
        hex(&pb::Busy {
            retry_after_ms: u64::MAX
        }
        .encode_to_vec()),
        "08ffffffffffffffffff01"
    );
    assert_eq!(hex(&pb::HandshakeMsg { msg: None }.encode_to_vec()), "");
    assert_eq!(
        hex(&pb::HandshakeMsg {
            msg: Some(handshake_msg::Msg::Proof(pb::Proof::default()))
        }
        .encode_to_vec()),
        "1a00"
    );
}

#[test]
fn the_largest_frame_is_the_configured_limit() {
    assert_eq!(max_frame(), 16 << 20);
    let mut dst = BytesMut::new();
    let over = FrameCodec::new(max_frame()).encode(Bytes::from(vec![0; max_frame() + 1]), &mut dst);
    assert!(over.is_err());
}
