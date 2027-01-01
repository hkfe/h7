//! Framing (`frame`), the envelope codec (`codec`) and the wire error codes.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::{self, Read, Write};
use std::time::Duration;

use bytes::{Bytes, BytesMut};
use futures_util::StreamExt;
use h7_kernel::{Address, Envelope, Grant, Kind, MsgId, PROTOWIRE_VERSION};
use h7_wire::codec::{ack_for, busy_for, busy_retry_after, decode, encode, is_control};
use h7_wire::frame::{FrameCodec, peek_varint, read_frame, write_frame};
use h7_wire::json::{dump, undump};
use h7_wire::transport::{ConnInfo, byte_conn, split_endpoint};
use h7_wire::{Conn, WireConfig, WireError};
use tokio_util::codec::{Decoder, Encoder, Framed};

/// What a reader may allocate for a frame before its bytes arrive.
const RESERVE_AHEAD: usize = 64 * 1024;

fn addr(s: &str) -> Address {
    s.parse().unwrap()
}

fn env(kind: Kind, payload: &'static [u8]) -> Envelope {
    Envelope {
        ver: PROTOWIRE_VERSION,
        kind,
        id: MsgId::generate(),
        from: addr("h7://o/a/thread/1"),
        to: addr("h7://o/b/thread/2"),
        grant: Grant::None,
        cause: None,
        payload: Bytes::from_static(payload),
    }
}

/// A varint length prefix and nothing after it.
fn prefix(len: u64) -> Vec<u8> {
    let mut p = Vec::new();
    prost::encoding::encode_varint(len, &mut p);
    p
}

fn too_large(err: WireError) -> (u64, usize) {
    match err {
        WireError::FrameTooLarge { len, max } => (len, max),
        other => panic!("wanted FrameTooLarge, got {other:?}"),
    }
}

fn is_unexpected_eof(err: &WireError) -> bool {
    matches!(err, WireError::Io(e) if e.kind() == io::ErrorKind::UnexpectedEof)
}

#[derive(Debug, PartialEq)]
enum Peek {
    More,
    Value(u64, usize),
    Bad,
}

#[test]
fn varint_prefix_is_read_whole_or_asks_for_more() {
    let mut over = [0xffu8; 10];
    over[9] = 0x02; // a 10th byte above 1 would overflow u64
    let mut max = [0xffu8; 10];
    max[9] = 0x01;
    let rows: [(&[u8], Peek); 8] = [
        (&[], Peek::More),
        (&[0x05], Peek::Value(5, 1)),
        (&[0xac, 0x02], Peek::Value(300, 2)),
        (&[0xac], Peek::More), // continuation bit set
        (&[0xff; 9], Peek::More),
        (&[0xff; 10], Peek::Bad),
        (&over, Peek::Bad),
        (&max, Peek::Value(u64::MAX, 10)),
    ];
    for (bytes, want) in rows {
        let got = match peek_varint(bytes) {
            Ok(None) => Peek::More,
            Ok(Some((value, len))) => Peek::Value(value, len),
            Err(WireError::BadVarint) => Peek::Bad,
            Err(other) => panic!("{bytes:02x?}: unexpected {other:?}"),
        };
        assert_eq!(got, want, "{bytes:02x?}");
    }
}

#[test]
fn codec_reassembles_split_frames() {
    let mut codec = FrameCodec::new(1024);
    let mut out = BytesMut::new();
    codec
        .encode(Bytes::from_static(b"hello"), &mut out)
        .unwrap();
    codec
        .encode(Bytes::from_static(b"world!"), &mut out)
        .unwrap();
    let all = out.freeze();
    let mut src = BytesMut::new();
    let mut got = Vec::new();
    for b in all.iter() {
        src.extend_from_slice(&[*b]);
        while let Some(frame) = codec.decode(&mut src).unwrap() {
            got.push(frame);
        }
    }
    assert_eq!(
        got,
        vec![Bytes::from_static(b"hello"), Bytes::from_static(b"world!")]
    );
}

/// A frame to encode (its body length) or raw bytes to read.
enum Input {
    Body(usize),
    Raw(&'static [u8]),
}

/// u64::MAX: under an unlimited max, `head + len` overflows usize.
const HUGE_PREFIX: &[u8] = &[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01];

#[test]
fn frame_size_limit_is_inclusive_in_codec_and_read_frame() {
    // (max, input, the refused length; None when the frame passes)
    let rows: [(usize, Input, Option<u64>); 7] = [
        (4, Input::Body(4), None),
        // Bigger than one reservation: the body must arrive whole.
        (1 << 20, Input::Body(RESERVE_AHEAD * 2 + 1), None),
        (4, Input::Body(5), Some(5)),
        (0, Input::Body(0), None),
        (0, Input::Body(1), Some(1)),
        (64, Input::Raw(&[200, 1]), Some(200)),
        (usize::MAX, Input::Raw(HUGE_PREFIX), Some(u64::MAX)),
    ];
    for (max, input, refused) in rows {
        let want = refused.map(|len| (len, max));
        let (stream, body) = match input {
            Input::Body(n) => {
                let body = vec![7u8; n];
                let mut dst = BytesMut::new();
                let encoded = FrameCodec::new(max).encode(Bytes::from(body.clone()), &mut dst);
                assert_eq!(encoded.err().map(too_large), want, "encode {n} under {max}");
                let mut stream = Vec::new();
                write_frame(&mut stream, &body).unwrap();
                (stream, body)
            }
            Input::Raw(bytes) => (bytes.to_vec(), Vec::new()),
        };
        let decoded = FrameCodec::new(max).decode(&mut BytesMut::from(&stream[..]));
        let read = read_frame(&mut &stream[..], max);
        match want {
            None => {
                assert_eq!(decoded.unwrap().as_deref(), Some(&body[..]), "max {max}");
                assert_eq!(read.unwrap().as_deref(), Some(&body[..]), "max {max}");
            }
            Some(want) => {
                assert_eq!(too_large(decoded.unwrap_err()), want, "decode, max {max}");
                assert_eq!(too_large(read.unwrap_err()), want, "read_frame, max {max}");
            }
        }
    }
}

/// Gives its bytes, then end of input, and records the largest buffer a
/// caller handed it: what `read_frame` set aside for one read.
struct AskRecorder<'a> {
    data: &'a [u8],
    max_ask: usize,
}

impl Read for AskRecorder<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.max_ask = self.max_ask.max(buf.len());
        Read::read(&mut self.data, buf)
    }
}

/// A length prefix alone never makes a reader allocate more than 64 KiB
/// ahead of the bytes that arrived, whatever the frame limit.
#[test]
fn a_prefix_alone_reserves_at_most_64_kib() {
    for max in [1024usize, 64 * 1024, 16 * 1024 * 1024] {
        let p = prefix(max as u64);
        let mut src = BytesMut::from(&p[..]);
        assert_eq!(FrameCodec::new(max).decode(&mut src).unwrap(), None);
        // Slack for how `bytes` rounds a reservation; the unbounded
        // reservation this guards against is 16 MiB.
        let bound = 2 * max.min(RESERVE_AHEAD);
        assert!(
            src.capacity() <= bound,
            "reserved {} for a {max} byte frame",
            src.capacity()
        );
        let mut r = AskRecorder {
            data: &p,
            max_ask: 0,
        };
        let err = read_frame(&mut r, max).unwrap_err();
        assert!(is_unexpected_eof(&err), "{err:?}");
        assert!(
            r.max_ask <= RESERVE_AHEAD,
            "read_frame read into {} bytes for a {max} byte frame",
            r.max_ask
        );
    }
}

/// The 4 GiB and larger limits: a prefix claiming (almost) the whole limit
/// is only waited on, never allocated.
#[test]
fn a_prefix_under_a_huge_limit_is_not_allocated() {
    let rows: [(usize, &[u64]); 3] = [
        (u32::MAX as usize, &[u64::from(u32::MAX) - 10]),
        (usize::MAX >> 1, &[u64::from(u32::MAX), 1 << 40]),
        (usize::MAX, &[u64::from(u32::MAX), 1 << 40, u64::MAX >> 2]),
    ];
    for (max, lens) in rows {
        for &len in lens {
            let p = prefix(len);
            let mut src = BytesMut::from(&p[..]);
            assert_eq!(FrameCodec::new(max).decode(&mut src).unwrap(), None);
            assert!(
                src.capacity() <= 2 * RESERVE_AHEAD,
                "reserved {} for a {len} byte frame",
                src.capacity()
            );
            let mut r = AskRecorder {
                data: &p,
                max_ask: 0,
            };
            let err = read_frame(&mut r, max).unwrap_err();
            assert!(is_unexpected_eof(&err), "{err:?}");
            assert!(r.max_ask <= RESERVE_AHEAD, "read into {}", r.max_ask);
        }
    }
}

fn token_env(len: usize) -> Envelope {
    Envelope::new(
        Kind::Call,
        addr("h7://o/a/thread/1"),
        addr("h7://o/b/svc/files"),
        Bytes::new(),
    )
    .with_grant(Grant::Token(Bytes::from(vec![0x5a; len])))
}

#[test]
fn a_grant_token_over_the_frame_limit_is_refused_without_writing() {
    let max = WireConfig::default().max_frame;
    let base = encode(&token_env(0)).len();
    // A 16 MiB token's length varint is 4 bytes; the empty one's is 1.
    let fit = max - base - 3;
    let at_limit = encode(&token_env(fit));
    assert_eq!(at_limit.len(), max);
    let mut dst = BytesMut::from(&b"keep"[..]);
    FrameCodec::new(max).encode(at_limit, &mut dst).unwrap();
    assert_eq!(dst.len(), 4 + 4 + max);

    for len in [fit + 1, max, max + 1] {
        let env = token_env(len);
        let enc = encode(&env);
        assert!(enc.len() > max);
        assert_eq!(decode(&enc).unwrap(), env);
        let mut dst = BytesMut::from(&b"keep"[..]);
        let err = FrameCodec::new(max)
            .encode(enc.clone(), &mut dst)
            .unwrap_err();
        assert_eq!(err.code(), "h7/wire_frame_too_large");
        assert_eq!(too_large(err), (enc.len() as u64, max));
        assert_eq!(&dst[..], b"keep", "a refused frame wrote bytes");
    }
}

#[test]
fn sync_frames_round_trip() {
    let mut buf = Vec::new();
    write_frame(&mut buf, b"one").unwrap();
    write_frame(&mut buf, b"").unwrap();
    write_frame(&mut buf, b"three").unwrap();
    let mut r = &buf[..];
    assert_eq!(read_frame(&mut r, 64).unwrap().unwrap(), b"one");
    assert_eq!(read_frame(&mut r, 64).unwrap().unwrap(), b"");
    assert_eq!(read_frame(&mut r, 64).unwrap().unwrap(), b"three");
    assert_eq!(read_frame(&mut r, 64).unwrap(), None);
    let mut truncated = &buf[..2];
    assert!(matches!(
        read_frame(&mut truncated, 64),
        Err(WireError::Io(_))
    ));
}

/// Fails every other read with `Interrupted`.
struct Flaky<'a> {
    data: &'a [u8],
    interrupt: bool,
}

impl Read for Flaky<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.interrupt = !self.interrupt;
        if self.interrupt {
            return Err(io::ErrorKind::Interrupted.into());
        }
        Read::read(&mut self.data, buf)
    }
}

#[test]
fn read_frame_retries_interrupted_reads() {
    let mut buf = Vec::new();
    write_frame(&mut buf, b"abc").unwrap();
    let mut r = Flaky {
        data: &buf,
        interrupt: false,
    };
    assert_eq!(read_frame(&mut r, 64).unwrap().unwrap(), b"abc");
    assert_eq!(read_frame(&mut r, 64).unwrap(), None);
}

// Moves to h7-kernel (forward compatibility of its decoder) once the
// slim-kernel track guards it there.
#[test]
fn decode_ignores_unknown_fields() {
    let e = env(Kind::Event, b"x");
    let mut bytes = encode(&e).to_vec();
    bytes.extend_from_slice(&[0x98, 0x06, 0x01]); // field 99, varint 1
    assert_eq!(decode(&bytes).unwrap(), e);
}

#[test]
fn ack_and_busy_reply_to_the_sender() {
    let e = env(Kind::Call, b"x");
    let ack = ack_for(&e);
    assert_eq!(ack.kind, Kind::Ack);
    assert_eq!(ack.cause, Some(e.id));
    assert_eq!(
        (ack.from.clone(), ack.to.clone()),
        (e.to.clone(), e.from.clone())
    );
    assert!(ack.payload.is_empty());
    let busy = busy_for(&e, Duration::from_millis(250));
    assert_eq!(busy.kind, Kind::Busy);
    assert_eq!(busy.cause, Some(e.id));
    assert_eq!(busy_retry_after(&busy).unwrap(), Duration::from_millis(250));
    // A retry hint too large for u64 milliseconds saturates, never wraps.
    let busy = busy_for(&e, Duration::MAX);
    assert_eq!(
        busy_retry_after(&busy).unwrap(),
        Duration::from_millis(u64::MAX)
    );
    assert!(is_control(Kind::Ack) && is_control(Kind::Busy) && !is_control(Kind::Call));
}

#[test]
fn endpoints_split_on_the_first_colon() {
    assert_eq!(
        split_endpoint("quic:127.0.0.1:4433").unwrap(),
        ("quic", "127.0.0.1:4433")
    );
    assert_eq!(split_endpoint("mem:a").unwrap(), ("mem", "a"));
}

/// A reader that fails with a non-retryable error.
struct Broken;

impl Read for Broken {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        Err(io::Error::other("disk gone"))
    }
}

/// A writer that refuses everything.
struct Full;

impl Write for Full {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        Err(io::Error::new(io::ErrorKind::StorageFull, "full"))
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn err<T: std::fmt::Debug>(r: Result<T, WireError>) -> WireError {
    r.expect_err("wanted an error")
}

/// `?` on the kernel's decoder, through `From<h7_kernel::DecodeError>`.
fn via_question_mark(bytes: &[u8]) -> Result<Envelope, WireError> {
    Ok(Envelope::decode(bytes)?)
}

#[test]
fn decode_errors_carry_wire_codes() {
    let mut bad_field = encode(&env(Kind::Call, b"x")).to_vec();
    bad_field.extend_from_slice(&[0x10, 0x63]); // field 2 (kind) = 99, last wins
    let mut bad_busy = busy_for(&env(Kind::Call, b"x"), Duration::from_millis(5));
    bad_busy.payload = Bytes::from_static(&[0xff, 0xff, 0xff]);
    let mut one_frame = Vec::new();
    write_frame(&mut one_frame, &encode(&env(Kind::Event, b"x"))).unwrap();
    let one_line = format!("{}\n", env(Kind::Event, b"x").to_canonical_json());

    let rows: [(&str, WireError, &str); 20] = [
        (
            "bad protobuf",
            err(decode(&[0xff, 0xff, 0xff])),
            "h7/wire_bad_frame",
        ),
        (
            "a bad field",
            err(decode(&bad_field)),
            "h7/wire_bad_envelope",
        ),
        (
            "? on bad protobuf",
            err(via_question_mark(&[0xff, 0xff, 0xff])),
            "h7/wire_bad_frame",
        ),
        (
            "? on a bad field",
            err(via_question_mark(&bad_field)),
            "h7/wire_bad_envelope",
        ),
        (
            "busy read from an ack",
            err(busy_retry_after(&ack_for(&env(Kind::Call, b"x")))),
            "h7/wire_protocol",
        ),
        (
            "busy read from an event",
            err(busy_retry_after(&env(Kind::Event, b"x"))),
            "h7/wire_protocol",
        ),
        (
            "busy with a bad payload",
            err(busy_retry_after(&bad_busy)),
            "h7/wire_bad_frame",
        ),
        (
            "bad varint in peek_varint",
            err(peek_varint(&[0xff; 10])),
            "h7/wire_bad_frame",
        ),
        (
            "bad varint in the codec",
            err(FrameCodec::new(1 << 20).decode(&mut BytesMut::from(&[0xffu8; 12][..]))),
            "h7/wire_bad_frame",
        ),
        (
            "bad varint in read_frame",
            err(read_frame(&mut &[0xffu8; 10][..], 1 << 20)),
            "h7/wire_bad_frame",
        ),
        (
            "a frame cut short",
            err(read_frame(&mut &[5u8, 1, 2][..], 64)),
            "h7/wire_io",
        ),
        (
            "endpoint without a colon",
            err(split_endpoint("nocolon")),
            "h7/wire_endpoint",
        ),
        (
            "endpoint without a scheme",
            err(split_endpoint(":4433")),
            "h7/wire_endpoint",
        ),
        (
            "endpoint without an address",
            err(split_endpoint("quic:")),
            "h7/wire_endpoint",
        ),
        (
            "empty endpoint",
            err(split_endpoint("")),
            "h7/wire_endpoint",
        ),
        (
            "dump from a failing reader",
            err(dump(Broken, Vec::new(), 1 << 20)),
            "h7/wire_io",
        ),
        (
            "dump into a full writer",
            err(dump(&one_frame[..], Full, 1 << 20)),
            "h7/wire_io",
        ),
        (
            "undump into a full writer",
            err(undump(one_line.as_bytes(), Full)),
            "h7/wire_io",
        ),
        (
            "undump of non-UTF-8 input",
            err(undump(&b"\xff\xfe\n"[..], Vec::new())),
            "h7/wire_io",
        ),
        (
            "undump of a line that is not json",
            err(undump(&b"not json\n"[..], Vec::new())),
            "h7/wire_bad_envelope",
        ),
    ];
    for (case, err, code) in rows {
        assert_eq!(err.code(), code, "{case}: {err:?}");
    }
}

fn test_info(r: &str) -> ConnInfo {
    ConnInfo {
        transport: "test",
        remote: r.into(),
        tls_peer_key: None,
        channel_binding: None,
    }
}

// The four transport tests below move to the transport contract suite
// (item wire-transport-contract, its pair and duplex rigs) and are deleted
// there.

#[tokio::test]
async fn conn_pair_moves_values_and_closes() {
    let (mut a, mut b) = Conn::pair(4);
    let e = env(Kind::Event, b"v");
    a.tx.send(e.clone()).await.unwrap();
    assert_eq!(b.rx.recv().await.unwrap(), Some(e));
    a.tx.close().await.unwrap();
    assert_eq!(b.rx.recv().await.unwrap(), None);
    assert!(matches!(
        a.tx.send(env(Kind::Event, b"late")).await,
        Err(WireError::Closed)
    ));
}

#[tokio::test]
async fn byte_conn_over_framed_duplex() {
    let (x, y) = tokio::io::duplex(1 << 16);
    let (sx, rx) = Framed::new(x, FrameCodec::new(1 << 20)).split();
    let (sy, ry) = Framed::new(y, FrameCodec::new(1 << 20)).split();
    let mut a = byte_conn(sx, rx, test_info("y"));
    let mut b = byte_conn(sy, ry, test_info("x"));
    let e = env(Kind::StreamChunk, b"bytes");
    a.tx.send(e.clone()).await.unwrap();
    assert_eq!(b.rx.recv().await.unwrap(), Some(e));
    a.tx.close().await.unwrap();
    assert_eq!(b.rx.recv().await.unwrap(), None);
}

#[tokio::test]
async fn byte_conn_send_after_close_is_closed() {
    let (x, _y) = tokio::io::duplex(1 << 16);
    let (sx, rx) = Framed::new(x, FrameCodec::new(1 << 20)).split();
    let mut a = byte_conn(sx, rx, test_info("y"));
    a.tx.close().await.unwrap();
    assert!(matches!(
        a.tx.send(env(Kind::Event, b"late")).await,
        Err(WireError::Closed)
    ));
}

#[tokio::test]
async fn byte_conn_recv_surfaces_an_oversized_frame() {
    let (x, y) = tokio::io::duplex(1 << 16);
    let (sx, rx) = Framed::new(x, FrameCodec::new(1 << 20)).split();
    let (sy, ry) = Framed::new(y, FrameCodec::new(8)).split();
    let mut a = byte_conn(sx, rx, test_info("y"));
    let mut b = byte_conn(sy, ry, test_info("x"));
    a.tx.send(env(Kind::Event, b"more than eight bytes"))
        .await
        .unwrap();
    let err = b.rx.recv().await.unwrap_err();
    assert_eq!(err.code(), "h7/wire_frame_too_large");
}
