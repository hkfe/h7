#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use bytes::{Bytes, BytesMut};
use futures_util::StreamExt;
use h7_kernel::{Address, Envelope, Grant, Kind, MsgId, PROTOWIRE_VERSION};
use h7_wire::codec::{ack_for, busy_for, busy_retry_after, decode, encode, is_control};
use h7_wire::frame::{FrameCodec, peek_varint, read_frame, write_frame};
use h7_wire::transport::{ConnInfo, byte_conn, split_endpoint};
use h7_wire::{Conn, WireError};
use tokio_util::codec::{Decoder, Encoder, Framed};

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

#[test]
fn varint_peek_handles_partial_and_full() {
    assert_eq!(peek_varint(&[]).unwrap(), None);
    assert_eq!(peek_varint(&[0x05]).unwrap(), Some((5, 1)));
    assert_eq!(peek_varint(&[0xac, 0x02]).unwrap(), Some((300, 2)));
    assert_eq!(
        peek_varint(&[0xac]).unwrap(),
        None,
        "continuation bit set, need more"
    );
    assert!(matches!(
        peek_varint(&[0xff; 10]),
        Err(WireError::BadVarint)
    ));
    let mut over = [0xffu8; 10];
    over[9] = 0x02; // a 10th byte above 1 would overflow u64
    assert!(matches!(peek_varint(&over), Err(WireError::BadVarint)));
    let mut max = [0xffu8; 10];
    max[9] = 0x01;
    assert_eq!(peek_varint(&max).unwrap(), Some((u64::MAX, 10)));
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

#[test]
fn codec_refuses_oversized_frames_both_ways() {
    let mut codec = FrameCodec::new(4);
    let mut out = BytesMut::new();
    let err = codec
        .encode(Bytes::from_static(b"12345"), &mut out)
        .unwrap_err();
    assert_eq!(err.code(), "h7/wire_frame_too_large");
    let mut src = BytesMut::from(&[0x05u8, 1, 2, 3, 4, 5][..]);
    let err = codec.decode(&mut src).unwrap_err();
    assert!(matches!(err, WireError::FrameTooLarge { len: 5, max: 4 }));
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

#[test]
fn envelope_round_trips_through_protobuf() {
    let mut e = env(Kind::Call, b"payload");
    e.cause = Some(MsgId::generate());
    e.grant = Grant::Ref(7);
    let back = decode(&encode(&e)).unwrap();
    assert_eq!(back, e);
}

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
    assert!(is_control(Kind::Ack) && is_control(Kind::Busy) && !is_control(Kind::Call));
}

#[test]
fn endpoints_split_on_the_first_colon() {
    assert_eq!(
        split_endpoint("quic:127.0.0.1:4433").unwrap(),
        ("quic", "127.0.0.1:4433")
    );
    assert_eq!(split_endpoint("mem:a").unwrap(), ("mem", "a"));
    assert_eq!(
        split_endpoint("nocolon").unwrap_err().code(),
        "h7/wire_endpoint"
    );
}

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
    let info = |r: &str| ConnInfo {
        transport: "test",
        remote: r.into(),
        tls_peer_key: None,
        channel_binding: None,
    };
    let (sx, rx) = Framed::new(x, FrameCodec::new(1 << 20)).split();
    let (sy, ry) = Framed::new(y, FrameCodec::new(1 << 20)).split();
    let mut a = byte_conn(sx, rx, info("y"));
    let mut b = byte_conn(sy, ry, info("x"));
    let e = env(Kind::StreamChunk, b"bytes");
    a.tx.send(e.clone()).await.unwrap();
    assert_eq!(b.rx.recv().await.unwrap(), Some(e));
    a.tx.close().await.unwrap();
    assert_eq!(b.rx.recv().await.unwrap(), None);
}
