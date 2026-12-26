//! Fuzz checks for the h7-wire codec, the link-control envelopes and the
//! `h7 wire dump` streams. The cargo-fuzz targets `wire_codec`,
//! `wire_codec_struct`, `wire_dump` and `wire_undump` (devtools/fuzz) call
//! these, and `tests/fuzz_codec_props.rs` runs them under proptest and
//! replays the saved corpora and regressions.
//!
//! The kernel's own envelope decoders are fuzzed by h7-kernel
//! (`kernel_envelope_proto`, `kernel_envelope_json`); these checks cover
//! what h7-wire adds on top: the error mapping, frame limits, control
//! envelopes and the dump/undump stream contracts.
//!
//! The structured checks read their input as a list of choices (`Src`), so
//! every byte string is a valid case and the fuzzer's mutations stay
//! meaningful. A choice past the end of the input reads as zero.

use std::io::{self, BufRead, Write};
use std::time::Duration;

use bytes::{Bytes, BytesMut};
use h7_kernel::{Address, Envelope, Grant, Kind, MsgId};
use h7_wire::frame::{FrameCodec, write_frame};
use h7_wire::{WireConfig, WireError, codec, json};
use prost::Message;
use tokio_util::codec::{Decoder, Encoder};

/// The default frame limit (16 MiB).
pub fn default_max_frame() -> usize {
    WireConfig::default().max_frame
}

/// Codes `codec::decode` may return.
const DECODE_CODES: [&str; 2] = ["h7/wire_bad_frame", "h7/wire_bad_envelope"];

// ---- choices ------------------------------------------------------------

/// Reads choices off the fuzz input; zeros once it runs out.
pub struct Src<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Src<'a> {
    pub fn new(data: &'a [u8]) -> Src<'a> {
        Src { data, pos: 0 }
    }

    pub fn u8(&mut self) -> u8 {
        let b = self.data.get(self.pos).copied().unwrap_or(0);
        self.pos = self.pos.saturating_add(1);
        b
    }

    pub fn bool(&mut self) -> bool {
        self.u8() & 1 == 1
    }

    pub fn u16(&mut self) -> u16 {
        u16::from_le_bytes([self.u8(), self.u8()])
    }

    pub fn u32(&mut self) -> u32 {
        u32::from_le_bytes([self.u8(), self.u8(), self.u8(), self.u8()])
    }

    pub fn u64(&mut self) -> u64 {
        u64::from(self.u32()) | (u64::from(self.u32()) << 32)
    }

    /// Up to `n` input bytes (fewer at the end of the input).
    pub fn take(&mut self, n: usize) -> &'a [u8] {
        let start = self.pos.min(self.data.len());
        let end = start.saturating_add(n).min(self.data.len());
        self.pos = self.pos.saturating_add(n);
        &self.data[start..end]
    }

    /// The input bytes not read yet.
    pub fn rest(&mut self) -> &'a [u8] {
        let start = self.pos.min(self.data.len());
        self.pos = self.data.len();
        &self.data[start..]
    }
}

const SEG_CHARS: &[u8] = b"abcxyzXYZ0189-_.~";

fn segment(s: &mut Src<'_>) -> String {
    let len = match s.u8() {
        0..=239 => usize::from(s.u8() % 8) + 1,
        240..=251 => 120 + usize::from(s.u8() % 9), // up to MAX_SEGMENT
        _ => 1,
    };
    let mut seg: String = (0..len)
        .map(|_| char::from(SEG_CHARS[usize::from(s.u8()) % SEG_CHARS.len()]))
        .collect();
    if seg == "." || seg == ".." {
        seg.insert(0, 'a');
        seg.truncate(h7_kernel::MAX_SEGMENT);
    }
    seg
}

/// A valid address: owner, node and up to three `(kind, id)` pairs.
pub fn address(s: &mut Src<'_>) -> Address {
    let mut addr = Address::new(&segment(s), &segment(s)).expect("generated segments are valid");
    for _ in 0..s.u8() % 4 {
        let mut kind = segment(s);
        if kind == h7_kernel::NODE_KIND {
            kind = "nodes".to_owned();
        }
        addr = addr
            .child(&kind, &segment(s))
            .expect("generated segments are valid");
    }
    addr
}

fn msg_id(s: &mut Src<'_>) -> MsgId {
    match s.u8() % 8 {
        0 => MsgId::NIL,
        1 => MsgId::from_u128(u128::MAX),
        _ => MsgId::from_u128(u128::from(s.u64()) | (u128::from(s.u64()) << 64)),
    }
}

/// The frame limit for one case: small ones keep "over the limit" cheap,
/// the default exercises the 16 MiB edge.
pub fn max_frame(s: &mut Src<'_>) -> usize {
    match s.u8() % 8 {
        0 | 1 => usize::from(s.u8()),
        2 | 3 => 256 + usize::from(s.u16()),
        4 => 4096,
        5 => 64 * 1024,
        6 => 1 << 20,
        _ => default_max_frame(),
    }
}

/// A byte-string length: mostly small, sometimes around the frame limit or
/// between 1 MiB and 16 MiB (and one past it). The big ones are rare, so
/// the fuzzer keeps its speed.
pub fn size(s: &mut Src<'_>, max: usize) -> usize {
    match s.u8() {
        0..=207 => usize::from(s.u8() % 65),
        208..=239 => usize::from(s.u16()),
        240..=251 => max.saturating_sub(usize::from(s.u8() % 96)) + usize::from(s.u8() % 3),
        252 | 253 => (1 << 20) + usize::from(s.u8() % 3) * (5 << 20) / 2,
        _ => (16 << 20) - 1 + usize::from(s.u8() % 3),
    }
}

/// `n` bytes: the first 64 from the input, the rest one repeated byte, so
/// a 16 MiB token costs no input and little time.
pub fn blob(s: &mut Src<'_>, n: usize) -> Bytes {
    let head = s.take(n.min(64));
    let fill = s.u8();
    let mut v = Vec::with_capacity(n);
    v.extend_from_slice(head);
    v.resize(n, fill);
    Bytes::from(v)
}

/// Any envelope: every kind, every grant form, any version, any sizes.
pub fn envelope(s: &mut Src<'_>, max: usize) -> Envelope {
    envelope_capped(s, max, usize::MAX)
}

/// A small envelope (payload and token at most 64 bytes), for streams.
pub fn small_envelope(s: &mut Src<'_>) -> Envelope {
    envelope_capped(s, 64, 64)
}

fn envelope_capped(s: &mut Src<'_>, max: usize, cap: usize) -> Envelope {
    let ver = match s.u8() % 4 {
        0 => 0,
        1 => 1,
        2 => u32::MAX,
        _ => s.u32(),
    };
    let kind = Kind::ALL[usize::from(s.u8()) % Kind::ALL.len()];
    let id = msg_id(s);
    let from = address(s);
    let to = address(s);
    let grant = match s.u8() % 3 {
        0 => Grant::None,
        1 => {
            let n = size(s, max).min(cap);
            Grant::Token(blob(s, n))
        }
        _ => Grant::Ref(match s.u8() % 3 {
            0 => 0,
            1 => u64::MAX,
            _ => s.u64(),
        }),
    };
    let cause = s.bool().then(|| msg_id(s));
    let n = size(s, max).min(cap);
    let payload = blob(s, n);
    Envelope {
        ver,
        kind,
        id,
        from,
        to,
        grant,
        cause,
        payload,
    }
}

fn framed(env: &Envelope) -> Vec<u8> {
    let mut out = Vec::new();
    write_frame(&mut out, &codec::encode(env)).expect("writing to a Vec cannot fail");
    out
}

fn varint(mut v: u64) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let b = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            out.push(b);
            return out;
        }
        out.push(b | 0x80);
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

// ---- (a) codec::decode on raw bytes ---------------------------------------

/// `codec::decode` never panics; an error is a bad frame (bad protobuf) or
/// a bad envelope (bad field), never anything else; an envelope re-encodes
/// to bytes that decode to the same envelope, and encoding is stable.
pub fn codec_raw(data: &[u8]) {
    let proto = h7_kernel::pb::Envelope::decode(data);
    match codec::decode(data) {
        Ok(env) => {
            assert!(proto.is_ok(), "decoded an envelope prost refuses");
            let enc = codec::encode(&env);
            let back = codec::decode(&enc).expect("a re-encoded envelope decodes");
            assert_eq!(back, env, "re-encode changed the envelope");
            assert_eq!(codec::encode(&back), enc, "encoding is not stable");
        }
        Err(e) => {
            assert_decode_error(&e);
            match &e {
                WireError::Decode(_) => assert!(proto.is_err(), "bad frame, but prost decodes it"),
                WireError::Envelope(_) => assert!(proto.is_ok(), "bad envelope, but bad protobuf"),
                _ => unreachable!(),
            }
        }
    }
}

fn assert_decode_error(e: &WireError) {
    let code = e.code();
    assert!(DECODE_CODES.contains(&code), "decode error code {code}");
    match e {
        WireError::Decode(_) => assert_eq!(code, "h7/wire_bad_frame"),
        WireError::Envelope(inner) => {
            assert_eq!(code, "h7/wire_bad_envelope");
            assert!(
                !matches!(inner, h7_kernel::DecodeError::Protobuf(_)),
                "a protobuf error must map to Decode"
            );
        }
        other => panic!("decode returned {other:?}"),
    }
    assert!(!e.to_string().is_empty());
    assert!(!e.next_step().is_empty());
}

// ---- (b) structure-aware round trip, frame limit, Debug ------------------

/// An arbitrary envelope round-trips; `FrameCodec` refuses an encoding over
/// its limit without writing anything; `Debug` never shows token bytes.
/// Then the control-envelope checks on the same envelope.
pub fn codec_struct(data: &[u8]) {
    let mut s = Src::new(data);
    let max = max_frame(&mut s);
    let env = envelope(&mut s, max);
    let enc = codec::encode(&env);
    let back = codec::decode(&enc).expect("an encoded envelope decodes");
    assert_eq!(back, env, "encode/decode changed the envelope");
    frame_limit(&enc, max, &mut s);
    debug_hides_token(&env);
    control(&env, &mut s);
}

/// `FrameCodec::encode` of `enc` under `max`: over the limit is
/// `FrameTooLarge` with `dst` untouched; within it, the frame decodes back
/// and a codec with a smaller limit refuses it.
pub fn frame_limit(enc: &Bytes, max: usize, s: &mut Src<'_>) {
    let before = s.take(4).to_vec();
    let mut dst = BytesMut::from(&before[..]);
    let mut fc = FrameCodec::new(max);
    match fc.encode(enc.clone(), &mut dst) {
        Err(e) => {
            assert!(
                enc.len() > max,
                "refused a {} byte frame under {max}",
                enc.len()
            );
            assert_eq!(e.code(), "h7/wire_frame_too_large");
            match e {
                WireError::FrameTooLarge { len, max: m } => {
                    assert_eq!(len, enc.len() as u64);
                    assert_eq!(m, max);
                }
                other => panic!("oversized frame gave {other:?}"),
            }
            assert_eq!(&dst[..], &before[..], "a refused frame wrote bytes");
        }
        Ok(()) => {
            assert!(
                enc.len() <= max,
                "sent a {} byte frame over {max}",
                enc.len()
            );
            assert_eq!(&dst[..before.len()], &before[..], "encode overwrote dst");
            let mut frame = dst.split_off(before.len());
            let wire = frame.clone();
            let got = fc
                .decode(&mut frame)
                .expect("own frame decodes")
                .expect("own frame is complete");
            assert_eq!(got, *enc);
            assert!(frame.is_empty(), "decode left bytes behind");
            if let Some(smaller) = enc.len().checked_sub(1) {
                let mut again = wire;
                let e = FrameCodec::new(smaller)
                    .decode(&mut again)
                    .expect_err("a frame over the reader's limit is refused");
                assert_eq!(e.code(), "h7/wire_frame_too_large");
            }
        }
    }
}

/// `Debug` of an envelope shows a token's length and fingerprint only.
/// Bytes that also appear elsewhere in the envelope (its id, addresses or
/// payload) are not counted.
pub fn debug_hides_token(env: &Envelope) {
    let Grant::Token(token) = &env.grant else {
        return;
    };
    let mut shown = env.clone();
    shown.payload = shown.payload.slice(..shown.payload.len().min(64));
    let dbg = format!("{shown:?}");
    assert!(
        dbg.contains(&format!("Token({} bytes, blake3 ", token.len())),
        "Debug lost the token summary: {dbg}"
    );
    let mut base = shown.clone();
    base.grant = Grant::None;
    let base = format!("{base:?}");
    let head = &token[..token.len().min(32)];
    if head.len() < 4 {
        return;
    }
    let slice = format!("{head:?}");
    let bytes = format!("{:?}", Bytes::copy_from_slice(head));
    let needles = [
        hex(head),
        slice.trim_end_matches(']').to_owned(),
        bytes.trim_end_matches('"').to_owned(),
    ];
    for needle in needles {
        if !base.contains(&needle) {
            assert!(!dbg.contains(&needle), "Debug printed token bytes: {dbg}");
        }
    }
}

// ---- (c) control envelopes -------------------------------------------------

fn duration(s: &mut Src<'_>) -> Duration {
    match s.u8() % 7 {
        0 => Duration::ZERO,
        1 => Duration::MAX,
        2 => Duration::from_millis(u64::MAX),
        3 => Duration::from_nanos(s.u64()),
        4 => Duration::from_millis(s.u64()),
        5 => Duration::new(s.u64(), s.u32() % 1_000_000_000),
        _ => Duration::from_millis(u64::from(s.u16())),
    }
}

fn assert_reply(env: &Envelope, reply: &Envelope, kind: Kind) {
    assert_eq!(reply.kind, kind);
    assert_eq!(reply.ver, env.ver);
    assert_eq!(reply.from, env.to, "a reply comes from the original target");
    assert_eq!(reply.to, env.from, "a reply goes to the original sender");
    assert_eq!(reply.cause, Some(env.id));
    assert_eq!(reply.grant, Grant::None, "a control reply carries no grant");
    assert!(codec::is_control(reply.kind));
    let back = codec::decode(&codec::encode(reply)).expect("a control envelope decodes");
    assert_eq!(&back, reply);
}

/// `ack_for` and `busy_for` swap the addresses, point `cause` at the
/// envelope and drop its grant; `busy_retry_after` reads back the hint,
/// refuses non-busy kinds and bad protobuf, and never panics.
pub fn control(env: &Envelope, s: &mut Src<'_>) {
    for kind in Kind::ALL {
        assert_eq!(
            codec::is_control(kind),
            matches!(kind, Kind::Ack | Kind::Busy)
        );
    }

    let ack = codec::ack_for(env);
    assert_reply(env, &ack, Kind::Ack);
    assert!(ack.payload.is_empty(), "an ack has no payload");
    let e = codec::busy_retry_after(&ack).expect_err("an ack is not a busy");
    assert_eq!(e.code(), "h7/wire_protocol");

    let d = duration(s);
    let busy = codec::busy_for(env, d);
    assert_reply(env, &busy, Kind::Busy);
    let ms = u64::try_from(d.as_millis()).unwrap_or(u64::MAX);
    let hint = codec::busy_retry_after(&busy).expect("own busy reads back");
    assert_eq!(hint, Duration::from_millis(ms));
    let back = codec::decode(&codec::encode(&busy)).expect("busy decodes");
    assert_eq!(
        codec::busy_retry_after(&back).expect("busy reads back"),
        hint
    );

    // Any kind with any payload.
    let mut other = env.clone();
    other.kind = Kind::ALL[usize::from(s.u8()) % Kind::ALL.len()];
    other.payload = match s.u8() % 3 {
        0 => {
            let n = usize::from(s.u8() % 24);
            Bytes::copy_from_slice(s.take(n))
        }
        1 => {
            let mut v = vec![0x08];
            v.extend(varint(s.u64()));
            let n = usize::from(s.u8() % 8);
            v.extend_from_slice(s.take(n));
            Bytes::from(v)
        }
        _ => Bytes::from(
            h7_wire::pb::Busy {
                retry_after_ms: u64::MAX,
            }
            .encode_to_vec(),
        ),
    };
    let parsed = h7_wire::pb::Busy::decode(other.payload.as_ref());
    match codec::busy_retry_after(&other) {
        Ok(hint) => {
            assert_eq!(
                other.kind,
                Kind::Busy,
                "read a hint from a {:?}",
                other.kind
            );
            let body = parsed.expect("busy_retry_after accepted bad protobuf");
            assert_eq!(hint, Duration::from_millis(body.retry_after_ms));
        }
        Err(e) if other.kind != Kind::Busy => assert_eq!(e.code(), "h7/wire_protocol"),
        Err(e) => {
            assert_eq!(e.code(), "h7/wire_bad_frame");
            assert!(parsed.is_err(), "busy_retry_after refused good protobuf");
        }
    }
}

// ---- (d) dump ----------------------------------------------------------------

/// A writer that takes `limit` bytes, then fails.
pub struct Limited {
    pub buf: Vec<u8>,
    pub limit: usize,
}

impl Write for Limited {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let room = self.limit - self.buf.len();
        if room == 0 && !data.is_empty() {
            // h7-lint: allow(plain-error) a fake failing writer: Write must return io::Error
            return Err(io::Error::other("disk full"));
        }
        let n = data.len().min(room);
        self.buf.extend_from_slice(&data[..n]);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// What `dump` should do with `input`: the frames' canonical lines up to
/// the first bad frame, and that frame's error code (None: clean end).
/// Built from `read_frame` and `codec::decode`, one frame at a time.
pub fn dump_model(input: &[u8], max: usize) -> (String, Option<&'static str>) {
    let mut r = io::Cursor::new(input);
    let mut text = String::new();
    loop {
        match h7_wire::frame::read_frame(&mut r, max) {
            Ok(None) => return (text, None),
            Ok(Some(frame)) => match codec::decode(&frame) {
                Ok(env) => {
                    text.push_str(&env.to_canonical_json());
                    text.push('\n');
                }
                Err(e) => return (text, Some(e.code())),
            },
            Err(e) => return (text, Some(e.code())),
        }
    }
}

/// `dump`'s output for `input`, checked against the model and the line
/// contract: one line per envelope, no `\n` or `\r` inside a line, each
/// line the envelope's canonical JSON.
fn dump_checked(input: &[u8], max: usize) -> (String, Option<&'static str>) {
    let mut out = Vec::new();
    let result = json::dump(input, &mut out, max);
    let text = String::from_utf8(out).expect("dump writes UTF-8");
    let (want, want_err) = dump_model(input, max);
    assert_eq!(text, want, "dump output differs from its frames");
    let lines = text.split_terminator('\n').count();
    match result {
        Ok(n) => {
            assert_eq!(want_err, None, "dump ignored a bad frame");
            assert_eq!(n, lines as u64, "dump count is not its line count");
        }
        Err(e) => {
            assert_eq!(Some(e.code()), want_err, "dump error {e:?}");
            assert!(
                [
                    "h7/wire_bad_frame",
                    "h7/wire_bad_envelope",
                    "h7/wire_frame_too_large",
                    "h7/wire_io"
                ]
                .contains(&e.code())
            );
        }
    }
    if !text.is_empty() {
        assert!(text.ends_with('\n'), "dump's last line has no newline");
    }
    for line in text.split_terminator('\n') {
        assert!(!line.contains('\r'), "a dump line holds a CR");
        let env = Envelope::from_canonical_json(line).expect("a dump line reads back");
        assert_eq!(
            env.to_canonical_json(),
            line,
            "a dump line is not canonical"
        );
    }
    (text, want_err)
}

/// How the structured stream ends.
#[derive(Clone, Copy, Debug)]
enum Tail {
    Clean,
    BadVarint,
    TooLarge,
    CutPrefix,
    CutBody,
    BadProtobuf,
    EmptyFrame,
    BadField,
}

/// `dump` on raw bytes, then on a stream of valid frames that may end in a
/// bad one followed by junk: the output is exactly the lines of the valid
/// frames before the first bad one, and the bad one is an error with its
/// code. Also a writer that fails part way: a `h7/wire_io`, with the bytes
/// it took being a prefix of the full output.
pub fn dump(data: &[u8]) {
    let mut s = Src::new(data);
    let max = 16 + usize::from(s.u16());
    dump_checked(data, max);

    let max = 4096 + usize::from(s.u16());
    let n = usize::from(s.u8() % 8);
    let envs: Vec<Envelope> = (0..n).map(|_| small_envelope(&mut s)).collect();
    let mut input: Vec<u8> = envs.iter().flat_map(framed).collect();
    let tail = [
        Tail::Clean,
        Tail::BadVarint,
        Tail::TooLarge,
        Tail::CutPrefix,
        Tail::CutBody,
        Tail::BadProtobuf,
        Tail::EmptyFrame,
        Tail::BadField,
    ][usize::from(s.u8()) % 8];
    let (code, junk) = match tail {
        Tail::Clean => (None, false),
        Tail::BadVarint => {
            input.extend(std::iter::repeat_n(0x80 | (s.u8() & 0x7f), 9));
            input.push(0x02 | (s.u8() & 0x7c) | (0x80 * u8::from(s.bool())));
            (Some("h7/wire_bad_frame"), true)
        }
        Tail::TooLarge => {
            let over = max as u64 + 1 + u64::from(s.u16());
            input.extend(varint(over.max(if s.bool() { u64::MAX } else { 0 })));
            (Some("h7/wire_frame_too_large"), true)
        }
        Tail::CutPrefix => {
            input.extend(std::iter::repeat_n(
                0x80 | s.u8(),
                1 + usize::from(s.u8() % 9),
            ));
            (Some("h7/wire_io"), false)
        }
        Tail::CutBody => {
            let len = 1 + usize::from(s.u16()) % max;
            input.extend(varint(len as u64));
            let have = usize::from(s.u16()) % len;
            input.extend(std::iter::repeat_n(s.u8(), have));
            (Some("h7/wire_io"), false)
        }
        Tail::BadProtobuf => {
            // Field 1 (`ver`, a varint) with the length-delimited wire type.
            let mut body = vec![0x0a];
            let n = usize::from(s.u8() % 16);
            body.extend_from_slice(s.take(n));
            write_frame(&mut input, &body).expect("Vec write");
            (Some("h7/wire_bad_frame"), true)
        }
        Tail::EmptyFrame => {
            input.push(0); // all defaults: kind 0 is not a kind
            (Some("h7/wire_bad_envelope"), true)
        }
        Tail::BadField => {
            let env = small_envelope(&mut s);
            let mut p = h7_kernel::pb::Envelope::from(&env);
            let n = usize::from(s.u8() % 15);
            p.id = Bytes::copy_from_slice(s.take(n));
            write_frame(&mut input, &p.encode_to_vec()).expect("Vec write");
            (Some("h7/wire_bad_envelope"), true)
        }
    };
    if junk {
        input.extend_from_slice(s.rest());
    }
    let want: String = envs
        .iter()
        .map(|e| format!("{}\n", e.to_canonical_json()))
        .collect();
    let (text, err) = dump_checked(&input, max);
    assert_eq!(text, want, "dump of {tail:?} stream");
    assert_eq!(err, code, "dump error of {tail:?} stream");

    // A writer that fails part way.
    if !want.is_empty() {
        let limit = usize::from(s.u16()) % want.len();
        let mut out = Limited {
            buf: Vec::new(),
            limit,
        };
        let e = json::dump(&input[..], &mut out, max).expect_err("a full writer fails");
        assert_eq!(e.code(), "h7/wire_io");
        assert_eq!(&out.buf[..], &want.as_bytes()[..limit]);
    }
}

// ---- (e) undump --------------------------------------------------------------

/// What `undump` should write for `input`: `BufRead::lines` (LF or CRLF),
/// a BOM dropped from the first line, lines trimmed, blank ones skipped,
/// one frame per envelope line, stopping at the first bad line.
pub fn undump_model(input: &[u8]) -> (Vec<u8>, u64, Option<&'static str>) {
    let mut frames = Vec::new();
    let mut count = 0;
    let mut rest = input;
    let mut first = true;
    while !rest.is_empty() {
        let (mut line, next) = match rest.iter().position(|&b| b == b'\n') {
            Some(i) => (&rest[..i], &rest[i + 1..]),
            None => (rest, &rest[rest.len()..]),
        };
        if next.len() < rest.len() - line.len() {
            // The line ended with LF: a CR before it is part of the ending.
            line = line.strip_suffix(b"\r").unwrap_or(line);
        }
        rest = next;
        let Ok(mut text) = std::str::from_utf8(line) else {
            return (frames, count, Some("h7/wire_io"));
        };
        if first {
            text = text.strip_prefix('\u{feff}').unwrap_or(text);
            first = false;
        }
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        match Envelope::from_canonical_json(text) {
            Ok(env) => {
                frames.extend(framed(&env));
                count += 1;
            }
            Err(_) => return (frames, count, Some("h7/wire_bad_envelope")),
        }
    }
    (frames, count, None)
}

fn undump_checked<R: BufRead>(input: R, raw: &[u8]) -> (Vec<u8>, Option<&'static str>) {
    let mut out = Vec::new();
    let result = json::undump(input, &mut out);
    let (want, want_n, want_err) = undump_model(raw);
    assert_eq!(out, want, "undump frames differ from the model");
    match result {
        Ok(n) => {
            assert_eq!(want_err, None, "undump accepted a bad line");
            assert_eq!(n, want_n);
        }
        Err(e) => assert_eq!(Some(e.code()), want_err, "undump error {e:?}"),
    }
    (out, want_err)
}

fn eol(s: &mut Src<'_>) -> &'static str {
    if s.bool() { "\r\n" } else { "\n" }
}

const SPACES: [&str; 6] = [" ", "\t", "  \t ", "\u{a0}", "\u{3000}", "\x0c"];

/// `undump` on raw bytes never panics and matches the model; then on text
/// built from envelopes with a BOM, CRLF, blank and whitespace lines and
/// maybe one bad line (invalid UTF-8 or not an envelope): the frames are
/// exactly those of the lines before the bad one, `dump` of them gives the
/// canonical lines, and `undump(dump(frames))` gives the frames back byte
/// for byte.
pub fn undump(data: &[u8]) {
    undump_checked(data, data);
    // A reader that hands out one byte at a time.
    undump_checked(io::BufReader::with_capacity(1, data), data);

    let mut s = Src::new(data);
    let n = usize::from(s.u8() % 6);
    let envs: Vec<Envelope> = (0..n).map(|_| small_envelope(&mut s)).collect();
    let bad_at = match s.u8() % 4 {
        0 => Some(usize::from(s.u8()) % (n + 1)),
        _ => None,
    };
    let mut text: Vec<u8> = Vec::new();
    if s.bool() {
        text.extend("\u{feff}".as_bytes());
    }
    for i in 0..=n {
        for _ in 0..s.u8() % 3 {
            if s.bool() {
                text.extend(SPACES[usize::from(s.u8()) % SPACES.len()].as_bytes());
            }
            text.extend(eol(&mut s).as_bytes());
        }
        if bad_at == Some(i) {
            if s.bool() {
                text.extend(b"{\"ver\":1,\xff\xfe}");
            } else {
                text.extend(b"{\"ver\":1}");
            }
            text.extend(eol(&mut s).as_bytes());
        }
        let Some(env) = envs.get(i) else { break };
        if s.bool() {
            text.extend(SPACES[usize::from(s.u8()) % SPACES.len()].as_bytes());
        }
        text.extend(env.to_canonical_json().as_bytes());
        if s.bool() {
            text.extend(SPACES[usize::from(s.u8()) % SPACES.len()].as_bytes());
        }
        if i + 1 < n || s.bool() {
            text.extend(eol(&mut s).as_bytes());
        } else if bad_at.is_some() || !s.u8().is_multiple_of(4) {
            text.push(b'\n');
        }
    }
    let good = bad_at.unwrap_or(n).min(n);
    let want: Vec<u8> = envs[..good].iter().flat_map(framed).collect();
    let (frames, err) = undump_checked(&text[..], &text);
    assert_eq!(frames, want, "undump frames for {} envelopes", envs.len());
    assert_eq!(err.is_some(), bad_at.is_some(), "undump error {err:?}");

    // dump(undump(x)) is the canonical lines of x.
    let mut lines = Vec::new();
    let count = json::dump(&frames[..], &mut lines, default_max_frame()).expect("dump");
    assert_eq!(count, good as u64);
    let canonical: String = envs[..good]
        .iter()
        .map(|e| format!("{}\n", e.to_canonical_json()))
        .collect();
    assert_eq!(String::from_utf8(lines.clone()).expect("UTF-8"), canonical);

    // undump(dump(frames)) is the frames, byte for byte.
    let mut again = Vec::new();
    assert_eq!(
        json::undump(&lines[..], &mut again).expect("undump"),
        good as u64
    );
    assert_eq!(again, frames, "undump(dump(frames)) changed the bytes");
}

/// A check: one fuzz input in, panics on a failure.
pub type Check = fn(&[u8]);

/// Every check by target name (cargo-fuzz target `wire_<name>`).
pub const TARGETS: [(&str, Check); 4] = [
    ("codec", codec_raw),
    ("codec_struct", codec_struct),
    ("dump", dump),
    ("undump", undump),
];
