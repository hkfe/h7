#![allow(clippy::unwrap_used, clippy::expect_used)]

use bytes::Bytes;
use h7_kernel::{Address, Envelope, Grant, Kind, MsgId};
use h7_wire::codec::encode;
use h7_wire::frame::write_frame;
use h7_wire::json::{dump, dump_with, undump};

fn sample(n: u8) -> Envelope {
    let from: Address = "h7://o/a/thread/1".parse().unwrap();
    let to: Address = "h7://o/b/svc/files".parse().unwrap();
    Envelope::new(Kind::Call, from, to, Bytes::from(vec![n; 3]))
        .caused_by(MsgId::generate())
        .with_grant(Grant::Ref(u64::from(n)))
}

#[test]
fn dump_writes_one_canonical_line_per_frame() {
    let envs = [sample(1), sample(2)];
    let mut frames = Vec::new();
    for e in &envs {
        write_frame(&mut frames, &encode(e)).unwrap();
    }
    let mut out = Vec::new();
    assert_eq!(dump(&frames[..], &mut out, 1 << 20).unwrap(), 2);
    let text = String::from_utf8(out).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        lines,
        vec![envs[0].to_canonical_json(), envs[1].to_canonical_json()]
    );
}

#[test]
fn undump_then_dump_is_identity() {
    let envs = [sample(3), sample(4), sample(5)];
    let mut json = String::new();
    for e in &envs {
        json.push_str(&e.to_canonical_json());
        json.push_str("\n\n");
    }
    let mut frames = Vec::new();
    assert_eq!(undump(json.as_bytes(), &mut frames).unwrap(), 3);
    let mut out = Vec::new();
    dump(&frames[..], &mut out, 1 << 20).unwrap();
    let back: Vec<Envelope> = String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|l| Envelope::from_canonical_json(l).unwrap())
        .collect();
    assert_eq!(back, envs);
}

#[test]
fn dump_with_uses_the_renderer() {
    let mut frames = Vec::new();
    write_frame(&mut frames, &encode(&sample(6))).unwrap();
    let mut out = Vec::new();
    dump_with(&frames[..], &mut out, 1 << 20, |e| {
        format!("{} {}", e.kind.as_str(), e.to)
    })
    .unwrap();
    assert_eq!(String::from_utf8(out).unwrap(), "call h7://o/b/svc/files\n");
}

#[test]
fn bad_input_gives_coded_errors() {
    let mut frames = Vec::new();
    write_frame(&mut frames, b"\xff\xff not protobuf").unwrap();
    let err = dump(&frames[..], Vec::new(), 1 << 20).unwrap_err();
    assert_eq!(err.code(), "h7/wire_bad_frame");
    let err = undump("{\"ver\":1}\n".as_bytes(), Vec::new()).unwrap_err();
    assert_eq!(err.code(), "h7/wire_bad_envelope");
}

#[test]
fn empty_input_dumps_nothing() {
    let mut out = Vec::new();
    assert_eq!(dump(&b""[..], &mut out, 1 << 20).unwrap(), 0);
    assert!(out.is_empty());
    let mut frames = Vec::new();
    assert_eq!(undump(&b"\n  \r\n"[..], &mut frames).unwrap(), 0);
    assert!(frames.is_empty());
}

#[test]
fn oversized_and_truncated_frames_are_coded() {
    let mut frames = Vec::new();
    write_frame(&mut frames, &encode(&sample(7))).unwrap();
    let err = dump(&frames[..], Vec::new(), 4).unwrap_err();
    assert_eq!(err.code(), "h7/wire_frame_too_large");
    // The prefix promises 10 bytes, only 3 follow.
    let err = dump(&[10u8, 1, 2, 3][..], Vec::new(), 1 << 20).unwrap_err();
    assert_eq!(err.code(), "h7/wire_io");
    // EOF in the middle of the varint length prefix.
    let err = dump(&[0x80u8][..], Vec::new(), 1 << 20).unwrap_err();
    assert_eq!(err.code(), "h7/wire_io");
}

#[test]
fn undump_accepts_crlf_lines() {
    let envs = [sample(8), sample(9)];
    let json = format!(
        "{}\r\n\r\n{}\r\n",
        envs[0].to_canonical_json(),
        envs[1].to_canonical_json()
    );
    let mut frames = Vec::new();
    assert_eq!(undump(json.as_bytes(), &mut frames).unwrap(), 2);
    let mut out = Vec::new();
    assert_eq!(dump(&frames[..], &mut out, 1 << 20).unwrap(), 2);
    let back: Vec<Envelope> = String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|l| Envelope::from_canonical_json(l).unwrap())
        .collect();
    assert_eq!(back, envs);
}

#[test]
fn undump_skips_a_leading_utf8_bom() {
    let envs = [sample(10), sample(11)];
    let json = format!(
        "\u{feff}{}\r\n{}\r\n",
        envs[0].to_canonical_json(),
        envs[1].to_canonical_json()
    );
    let mut frames = Vec::new();
    assert_eq!(undump(json.as_bytes(), &mut frames).unwrap(), 2);
    let mut out = Vec::new();
    dump(&frames[..], &mut out, 1 << 20).unwrap();
    let back: Vec<Envelope> = String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|l| Envelope::from_canonical_json(l).unwrap())
        .collect();
    assert_eq!(back, envs);
    // A BOM after the first line is not a byte order mark: still rejected.
    let json = format!("\n\u{feff}{}\n", envs[0].to_canonical_json());
    let err = undump(json.as_bytes(), Vec::new()).unwrap_err();
    assert_eq!(err.code(), "h7/wire_bad_envelope");
}
