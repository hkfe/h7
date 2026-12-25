//! Cross-language golden vectors for the ProtoWire envelope and log entry.
//!
//! `tests/golden/protowire/{envelope,log_entry}.json` are shared with the
//! TypeScript SDK (`sdk/ts/test/golden_contract.test.ts`): prost and
//! protobuf-es must produce the same bytes for the same value. Each file is
//! a JSON array of cases sorted by name:
//!
//! - `name`: unique, the sort key.
//! - `canonical_json`: `to_canonical_json()` of the value (`tests/json.rs`).
//! - `fields`: the value field by field, the form the TS test builds from.
//!   Bytes are lowercase hex, 64-bit integers decimal strings, an absent
//!   cause `null`, and the grant `{"kind": "none" | "token" | "ref", ...}`.
//! - `hex`: the protobuf bytes, lowercase hex.
//!
//! Long runs of one byte are written `{RR*N}` (N >= 1024 copies of byte
//! `RR`) in any hex or JSON string, so 1 MiB payloads stay small on disk.
//!
//! This test builds every value with `h7_kernel` types, then checks against
//! the file: prost encode == `hex`, decode(`hex`) == value,
//! `to_canonical_json` == `canonical_json` (and back), and the fields.
//! `H7_BLESS=1` rewrites the files instead (sorted, LF, stable order).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fmt::Debug;
use std::path::PathBuf;

use bytes::Bytes;
use h7_kernel::{
    Address, Envelope, Grant, Hash, Kind, LogEntry, MAX_SEGMENT, MsgId, genesis_hash, taint,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// Golden file plumbing (the same rules as server/wire/tests/golden_sdk.rs).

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
        if b[i] == b'{' {
            if let Some((unit, count, used)) = run_at(&b[i..]) {
                for _ in 0..count {
                    out.push_str(unit);
                }
                i += used;
                continue;
            }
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
        .join("tests/golden/protowire")
        .join(file)
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
struct Case<F> {
    name: String,
    canonical_json: String,
    fields: F,
    hex: String,
}

trait Golden: Sized + PartialEq + Debug {
    type Fields: Serialize + DeserializeOwned + PartialEq + Debug;
    fn fields(&self) -> Self::Fields;
    fn encode(&self) -> Vec<u8>;
    fn decode(bytes: &[u8]) -> Self;
    fn canonical(&self) -> String;
    fn from_canonical(s: &str) -> Self;
}

fn check<T: Golden>(file: &str, mut cases: Vec<(&'static str, T)>) {
    cases.sort_by(|a, b| a.0.cmp(b.0));
    for pair in cases.windows(2) {
        assert_ne!(pair[0].0, pair[1].0, "duplicate case name");
    }
    let expected: Vec<Case<T::Fields>> = cases
        .iter()
        .map(|(name, value)| Case {
            name: (*name).to_owned(),
            canonical_json: compress(&value.canonical()),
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
        let Some((_, value)) = cases.iter().find(|(n, _)| *n == name) else {
            panic!("{file}: case {name} is not built by this test; run with H7_BLESS=1");
        };
        let bytes = unhex(&case.hex);
        assert_same_bytes(name, "prost encoding", &value.encode(), &bytes);
        assert_eq!(T::decode(&bytes), *value, "{name}: decode(hex)");
        let canonical = expand(&case.canonical_json);
        assert_same_bytes(
            name,
            "canonical JSON",
            value.canonical().as_bytes(),
            canonical.as_bytes(),
        );
        assert_eq!(
            T::from_canonical(&canonical),
            *value,
            "{name}: from_canonical_json"
        );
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

// ---------------------------------------------------------------------------
// Values.

fn addr(s: &str) -> Address {
    s.parse().unwrap()
}

/// A `MAX_SEGMENT`-byte segment of every allowed character class.
fn long_segment(tag: char) -> String {
    let pattern = format!("{tag}-_.~aZ09");
    pattern.chars().cycle().take(MAX_SEGMENT).collect()
}

fn id(v: u128) -> MsgId {
    MsgId::from_u128(v)
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum GrantFields {
    None,
    Token {
        token: String,
    },
    Ref {
        #[serde(rename = "ref")]
        reference: String,
    },
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
struct EnvelopeFields {
    ver: u32,
    kind: String,
    id: String,
    from: String,
    to: String,
    grant: GrantFields,
    cause: Option<String>,
    payload: String,
}

impl Golden for Envelope {
    type Fields = EnvelopeFields;

    fn fields(&self) -> EnvelopeFields {
        EnvelopeFields {
            ver: self.ver,
            kind: self.kind.as_str().to_owned(),
            id: hex(&self.id.to_bytes()),
            from: self.from.to_string(),
            to: self.to.to_string(),
            grant: match &self.grant {
                Grant::None => GrantFields::None,
                Grant::Token(token) => GrantFields::Token {
                    token: compress(&hex(token)),
                },
                Grant::Ref(reference) => GrantFields::Ref {
                    reference: reference.to_string(),
                },
            },
            cause: self.cause.map(|c| hex(&c.to_bytes())),
            payload: compress(&hex(&self.payload)),
        }
    }

    fn encode(&self) -> Vec<u8> {
        self.encode_to_vec()
    }

    fn decode(bytes: &[u8]) -> Envelope {
        Envelope::decode(bytes).unwrap()
    }

    fn canonical(&self) -> String {
        self.to_canonical_json()
    }

    fn from_canonical(s: &str) -> Envelope {
        Envelope::from_canonical_json(s).unwrap()
    }
}

/// The vector `sdk/ts/test/envelope.test.ts` hard-codes.
fn base_envelope() -> Envelope {
    Envelope {
        ver: 1,
        kind: Kind::Call,
        id: MsgId::from_bytes(std::array::from_fn(|i| i as u8)),
        from: addr("h7://o/n"),
        to: addr("h7://o/n/svc/x"),
        grant: Grant::None,
        cause: None,
        payload: Bytes::from_static(b"hi"),
    }
}

fn envelope_cases() -> Vec<(&'static str, Envelope)> {
    let base = base_envelope;
    let mut cases = vec![("sdk_unit_vector", base())];
    for kind in Kind::ALL {
        let name: &'static str = match kind {
            Kind::Call => "kind_call",
            Kind::Reply => "kind_reply",
            Kind::Event => "kind_event",
            Kind::StreamOpen => "kind_stream_open",
            Kind::StreamChunk => "kind_stream_chunk",
            Kind::StreamClose => "kind_stream_close",
            Kind::Ack => "kind_ack",
            Kind::Busy => "kind_busy",
            Kind::Cancel => "kind_cancel",
        };
        cases.push((
            name,
            Envelope {
                kind,
                cause: Some(id(0x0193_f5a0_0000_7000_8000_0000_0000_0001)),
                ..base()
            },
        ));
    }
    let grant = |g: Grant| Envelope { grant: g, ..base() };
    cases.extend([
        ("grant_none", grant(Grant::None)),
        (
            "grant_token",
            grant(Grant::Token(Bytes::from_static(&[0x0b, 0x1c, 0x00, 0xff]))),
        ),
        ("grant_token_empty", grant(Grant::Token(Bytes::new()))),
        (
            "grant_token_300_bytes",
            grant(Grant::Token((0..300u32).map(|i| (i * 7) as u8).collect())),
        ),
        ("grant_ref_0", grant(Grant::Ref(0))),
        ("grant_ref_1", grant(Grant::Ref(1))),
        ("grant_ref_127", grant(Grant::Ref(127))),
        ("grant_ref_128", grant(Grant::Ref(128))),
        ("grant_ref_2p32", grant(Grant::Ref(1 << 32))),
        ("grant_ref_2p53_plus_1", grant(Grant::Ref((1 << 53) + 1))),
        ("grant_ref_u64_max_minus_1", grant(Grant::Ref(u64::MAX - 1))),
        ("grant_ref_u64_max", grant(Grant::Ref(u64::MAX))),
    ]);
    cases.extend([
        (
            "cause_absent",
            Envelope {
                cause: None,
                ..base()
            },
        ),
        (
            "cause_present",
            Envelope {
                cause: Some(id(0x0193_f5a0_1234_7abc_8def_0123_4567_89ab)),
                ..base()
            },
        ),
        (
            "cause_nil",
            Envelope {
                cause: Some(MsgId::NIL),
                ..base()
            },
        ),
        (
            "cause_max",
            Envelope {
                cause: Some(id(u128::MAX)),
                ..base()
            },
        ),
        (
            "id_nil",
            Envelope {
                id: MsgId::NIL,
                ..base()
            },
        ),
        (
            "id_max",
            Envelope {
                id: id(u128::MAX),
                ..base()
            },
        ),
        ("ver_0", Envelope { ver: 0, ..base() }),
        ("ver_2", Envelope { ver: 2, ..base() }),
        (
            "ver_u32_max",
            Envelope {
                ver: u32::MAX,
                ..base()
            },
        ),
        (
            "payload_empty",
            Envelope {
                payload: Bytes::new(),
                ..base()
            },
        ),
        (
            "payload_all_byte_values",
            Envelope {
                payload: (0..=255u8).collect(),
                ..base()
            },
        ),
        (
            "payload_1_mib",
            Envelope {
                payload: Bytes::from(vec![0xa5; 1 << 20]),
                ..base()
            },
        ),
        (
            "payload_1_mib_plus_1",
            Envelope {
                payload: Bytes::from(vec![0x00; (1 << 20) + 1]),
                ..base()
            },
        ),
    ]);
    let (o, n, k, i) = (
        long_segment('o'),
        long_segment('n'),
        long_segment('k'),
        long_segment('i'),
    );
    cases.extend([
        (
            "addr_max_segments",
            Envelope {
                from: addr(&format!("h7://{o}/{n}")),
                to: addr(&format!("h7://{o}/{n}/{k}/{i}/{k}/{i}")),
                ..base()
            },
        ),
        (
            "addr_edge_chars",
            Envelope {
                from: addr("h7://-/_/~/.../a.b/x-y_z~"),
                to: addr("h7://~~/--/_._/-.-/A~Z/0_9"),
                ..base()
            },
        ),
        (
            "addr_deep_path",
            Envelope {
                to: addr(&format!(
                    "h7://o/n{}",
                    (0..16).map(|d| format!("/k{d}/i{d}")).collect::<String>()
                )),
                ..base()
            },
        ),
        (
            "addr_nodes_only",
            Envelope {
                from: addr("h7://a/b"),
                to: addr("h7://c/d"),
                ..base()
            },
        ),
    ]);
    cases.push((
        "everything_set",
        Envelope {
            ver: 1,
            kind: Kind::StreamChunk,
            id: id(0x0193_f5a0_0000_7000_8000_0000_0000_00aa),
            from: addr("h7://you/laptop/client/tui-1"),
            to: addr("h7://you/laptop/svc/files"),
            grant: Grant::Token(Bytes::from_static(b"biscuit-bytes")),
            cause: Some(id(0x0193_f5a0_0000_7000_8000_0000_0000_00a9)),
            payload: Bytes::from_static(&[0x0a, 0x03, b'a', b'b', b'c']),
        },
    ));
    cases
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
struct LogEntryFields {
    seq: String,
    prev_hash: String,
    time_ms: String,
    cause: Option<String>,
    actor: String,
    kind: String,
    taint: u32,
    payload: String,
}

impl Golden for LogEntry {
    type Fields = LogEntryFields;

    fn fields(&self) -> LogEntryFields {
        LogEntryFields {
            seq: self.seq.to_string(),
            prev_hash: hex(self.prev_hash.as_bytes()),
            time_ms: self.time_ms.to_string(),
            cause: self.cause.map(|c| hex(&c.to_bytes())),
            actor: self.actor.to_string(),
            kind: self.kind.clone(),
            taint: self.taint,
            payload: compress(&hex(&self.payload)),
        }
    }

    fn encode(&self) -> Vec<u8> {
        self.encode_to_vec()
    }

    fn decode(bytes: &[u8]) -> LogEntry {
        LogEntry::decode(bytes).unwrap()
    }

    fn canonical(&self) -> String {
        self.to_canonical_json()
    }

    fn from_canonical(s: &str) -> LogEntry {
        LogEntry::from_canonical_json(s).unwrap()
    }
}

/// The entry `tests/json.rs` pins.
fn base_entry() -> LogEntry {
    LogEntry {
        seq: 1,
        prev_hash: Hash::ZERO,
        time_ms: 1_735_084_800_000,
        cause: None,
        actor: addr("h7://you/laptop/thread/42"),
        kind: "user_message".into(),
        taint: 0,
        payload: Bytes::from_static(b"hi"),
    }
}

fn log_entry_cases() -> Vec<(&'static str, LogEntry)> {
    let base = base_entry;
    let thread = addr("h7://you/laptop/thread/42");
    let (o, n, k, i) = (
        long_segment('o'),
        long_segment('n'),
        long_segment('k'),
        long_segment('i'),
    );
    vec![
        ("json_rs_vector", base()),
        ("seq_0", LogEntry { seq: 0, ..base() }),
        ("seq_1", LogEntry { seq: 1, ..base() }),
        ("seq_128", LogEntry { seq: 128, ..base() }),
        (
            "seq_2p53_plus_1",
            LogEntry {
                seq: (1 << 53) + 1,
                ..base()
            },
        ),
        (
            "seq_u64_max",
            LogEntry {
                seq: u64::MAX,
                ..base()
            },
        ),
        (
            "time_ms_0",
            LogEntry {
                time_ms: 0,
                ..base()
            },
        ),
        (
            "time_ms_u64_max",
            LogEntry {
                time_ms: u64::MAX,
                ..base()
            },
        ),
        (
            "taint_clean",
            LogEntry {
                taint: taint::CLEAN,
                ..base()
            },
        ),
        (
            "taint_web",
            LogEntry {
                taint: taint::WEB,
                ..base()
            },
        ),
        (
            "taint_all_defined",
            LogEntry {
                taint: taint::WEB | taint::OUTSIDE_WORKSPACE | taint::OTHER_AGENT | taint::PLUGIN,
                ..base()
            },
        ),
        (
            "taint_u32_max",
            LogEntry {
                taint: u32::MAX,
                ..base()
            },
        ),
        (
            "cause_absent",
            LogEntry {
                cause: None,
                ..base()
            },
        ),
        (
            "cause_present",
            LogEntry {
                cause: Some(id(0x0193_f5a0_1234_7abc_8def_0123_4567_89ab)),
                ..base()
            },
        ),
        (
            "cause_nil",
            LogEntry {
                cause: Some(MsgId::NIL),
                ..base()
            },
        ),
        (
            "prev_hash_genesis",
            LogEntry {
                prev_hash: genesis_hash(&thread),
                ..base()
            },
        ),
        (
            "prev_hash_max",
            LogEntry {
                prev_hash: Hash([0xff; 32]),
                ..base()
            },
        ),
        (
            "prev_hash_of_hi",
            LogEntry {
                prev_hash: Hash::of(b"hi"),
                seq: 2,
                ..base()
            },
        ),
        (
            "kind_empty",
            LogEntry {
                kind: String::new(),
                ..base()
            },
        ),
        (
            "kind_200_chars",
            LogEntry {
                kind: "turn_end.".repeat(23).chars().take(200).collect(),
                ..base()
            },
        ),
        (
            "payload_empty",
            LogEntry {
                payload: Bytes::new(),
                ..base()
            },
        ),
        (
            "payload_all_byte_values",
            LogEntry {
                payload: (0..=255u8).collect(),
                ..base()
            },
        ),
        (
            "payload_1_mib",
            LogEntry {
                payload: Bytes::from(vec![0x5a; 1 << 20]),
                ..base()
            },
        ),
        (
            "actor_max_segments",
            LogEntry {
                actor: addr(&format!("h7://{o}/{n}/{k}/{i}")),
                ..base()
            },
        ),
        (
            "actor_edge_chars",
            LogEntry {
                actor: addr("h7://-/_/~/.../a.b/x-y_z~"),
                ..base()
            },
        ),
        (
            "all_limits",
            LogEntry {
                seq: u64::MAX,
                prev_hash: Hash([0xff; 32]),
                time_ms: u64::MAX,
                cause: Some(id(u128::MAX)),
                actor: addr(&format!("h7://{o}/{n}")),
                kind: "k".into(),
                taint: u32::MAX,
                payload: Bytes::from_static(&[0xff]),
            },
        ),
    ]
}

#[test]
fn envelope_vectors() {
    check("envelope.json", envelope_cases());
}

#[test]
fn log_entry_vectors() {
    check("log_entry.json", log_entry_cases());
}

#[test]
fn run_notation_round_trips() {
    for s in [
        String::new(),
        "{".to_owned(),
        "{ab*0}".to_owned(),
        "{ab*01}".to_owned(),
        format!("x{}y", "a5".repeat(RUN_MIN)),
        format!("{}{}", "ab".repeat(RUN_MIN - 1), "cd".repeat(RUN_MIN + 3)),
        format!("4{}", "5a".repeat(3 * RUN_MIN)),
        r#"{"payload_hex":"00"}"#.to_owned(),
    ] {
        assert_eq!(expand(&compress(&s)), s);
    }
    assert_eq!(compress(&"a5".repeat(RUN_MIN)), format!("{{a5*{RUN_MIN}}}"));
    assert_eq!(
        compress(&"a5".repeat(RUN_MIN - 1)),
        "a5".repeat(RUN_MIN - 1)
    );
}

/// The vectors pin the encoding prost produces today; these few bytes are
/// written out by hand so a blessed file cannot drift with prost.
#[test]
fn hand_written_anchors() {
    assert_eq!(
        hex(&base_envelope().encode_to_vec()),
        concat!(
            "0801",
            "1001",
            "1a10000102030405060708090a0b0c0d0e0f",
            "2208",
            "68373a2f2f6f2f6e",
            "2a0e",
            "68373a2f2f6f2f6e2f7376632f78",
            "4a026869"
        )
    );
    let reference = Envelope {
        grant: Grant::Ref(u64::MAX),
        payload: Bytes::new(),
        ..base_envelope()
    };
    assert!(hex(&reference.encode_to_vec()).ends_with("38ffffffffffffffffff01"));
    let empty_token = Envelope {
        grant: Grant::Token(Bytes::new()),
        payload: Bytes::new(),
        ..base_envelope()
    };
    assert!(hex(&empty_token.encode_to_vec()).ends_with("3200"));
    let ver0 = Envelope {
        ver: 0,
        ..base_envelope()
    };
    assert!(hex(&ver0.encode_to_vec()).starts_with("1001"));
}
