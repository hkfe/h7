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
fn dump_stops_at_the_first_bad_frame() {
    let a = sample(12);
    let b = sample(13).with_grant(Grant::None);
    let mut input = Vec::new();
    write_frame(&mut input, &encode(&a)).unwrap();
    write_frame(&mut input, &encode(&b)).unwrap();
    input.push(0); // an empty frame: kind 0
    write_frame(&mut input, &encode(&a)).unwrap();
    let mut out = Vec::new();
    let err = dump(&input[..], &mut out, 1 << 20).unwrap_err();
    assert_eq!(err.code(), "h7/wire_bad_envelope");
    assert_eq!(
        String::from_utf8(out).unwrap(),
        format!("{}\n{}\n", a.to_canonical_json(), b.to_canonical_json())
    );
}

fn frames_of(envs: &[&Envelope]) -> Vec<u8> {
    let mut frames = Vec::new();
    for e in envs {
        write_frame(&mut frames, &encode(e)).unwrap();
    }
    frames
}

/// (case, input, frames written, the error code if it stops early)
type UndumpCase = (&'static str, Vec<u8>, Vec<u8>, Option<&'static str>);

/// `undump` takes LF or CRLF, skips blank and whitespace-only lines, drops
/// a byte order mark on the first line only, and stops at the first bad
/// line with the frames before it already written.
#[test]
fn undump_reads_crlf_blank_space_and_bom_lines_and_stops_at_a_bad_line() {
    let a = sample(8);
    let b = sample(9).with_grant(Grant::Token(Bytes::from_static(b"token")));
    let (ja, jb) = (a.to_canonical_json(), b.to_canonical_json());
    let mut bad_utf8 = format!("{ja}\n").into_bytes();
    bad_utf8.extend(b"{\"ver\":\xff}\n");
    bad_utf8.extend(format!("{jb}\n").as_bytes());
    let rows: [UndumpCase; 5] = [
        (
            "crlf and blank lines",
            format!("{ja}\r\n\r\n{jb}\r\n").into_bytes(),
            frames_of(&[&a, &b]),
            None,
        ),
        (
            "a leading byte order mark",
            format!("\u{feff}{ja}\r\n{jb}\r\n").into_bytes(),
            frames_of(&[&a, &b]),
            None,
        ),
        (
            "a mark, then blank, space, tab and no-break space lines",
            format!("\u{feff}\r\n  \t\r\n{ja}\r\n\n \u{a0}{jb} \n").into_bytes(),
            frames_of(&[&a, &b]),
            None,
        ),
        (
            "a mark after the first line is not a byte order mark",
            format!("\n\u{feff}{ja}\n").into_bytes(),
            Vec::new(),
            Some("h7/wire_bad_envelope"),
        ),
        (
            "bad UTF-8 stops after the lines before it",
            bad_utf8,
            frames_of(&[&a]),
            Some("h7/wire_io"),
        ),
    ];
    for (case, input, want, code) in rows {
        let mut frames = Vec::new();
        let got = undump(&input[..], &mut frames);
        match code {
            None => assert_eq!(got.unwrap(), 2, "{case}"),
            Some(code) => assert_eq!(got.unwrap_err().code(), code, "{case}"),
        }
        assert_eq!(frames, want, "{case}");
    }
}
