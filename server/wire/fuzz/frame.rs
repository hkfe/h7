//! Checks for h7-wire's framing (`src/frame.rs`): `FrameCodec`,
//! `peek_varint`, `read_frame` and `write_frame`. The cargo-fuzz targets
//! `wire_frame_codec` and `wire_frame_read` (devtools/fuzz) run them on
//! libFuzzer input, and `tests/fuzz_frame_props.rs` runs them under
//! proptest. Inputs are read structure-aware through
//! `arbitrary::Unstructured`: the limit, the chunk splits, the read plan and
//! the stream shape (raw bytes, well-formed frames, a hostile prefix) all
//! come from the input.
//!
//! Every decoder must agree with prost's `decode_length_delimiter` (the
//! reference) on the frames and on how the stream ends. Assumes a 64-bit
//! target, where every u64 length fits in usize.

#![allow(clippy::unwrap_used, clippy::expect_used, dead_code)]

use std::io::{self, Read};

use arbitrary::{Result, Unstructured};
use bytes::{Bytes, BytesMut};
use h7_wire::WireError;
use h7_wire::frame::{FrameCodec, peek_varint, read_frame, write_frame};
use tokio_util::codec::{Decoder, Encoder};

/// Fixed large limits, drawn besides a small one in `0..=SMALL_MAX`: the
/// default `max_frame`, 4 GiB, and limits where `head + len` overflows.
pub const LARGE_MAXES: [usize; 4] = [
    16 * 1024 * 1024,
    u32::MAX as usize,
    usize::MAX >> 1,
    usize::MAX,
];
pub const SMALL_MAX: usize = 64 * 1024;

/// Buffers smaller than this are never counted as growth: a `BytesMut`
/// keeps its original capacity class (up to 64 KiB) when it reallocates.
const CAP_FLOOR: usize = 128 * 1024;

/// How a stream of frames ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// At a frame boundary.
    Clean,
    /// Inside a prefix or a frame body.
    Truncated,
    /// Ten continuation bytes, or a tenth byte above 1.
    BadVarint,
    /// A length over the limit, or one whose `head + len` overflows.
    TooLarge,
    /// The reader failed (injected by `read`).
    Io,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Outcome {
    pub frames: Vec<Vec<u8>>,
    pub end: End,
}

/// Classifies an error the framing returned; anything else is a bug.
pub fn class(e: &WireError) -> End {
    match e {
        WireError::FrameTooLarge { .. } => End::TooLarge,
        WireError::BadVarint => End::BadVarint,
        WireError::Io(io) if io.kind() == io::ErrorKind::UnexpectedEof => End::Truncated,
        // tokio-util's default `decode_eof`: bytes left after the last frame.
        WireError::Io(io)
            if io.kind() == io::ErrorKind::Other
                && io.to_string() == "bytes remaining on stream" =>
        {
            End::Truncated
        }
        WireError::Io(io) if io.kind() == io::ErrorKind::ConnectionReset => End::Io,
        other => panic!("framing returned an unexpected error: {other:?}"),
    }
}

// ---- the reference: prost ------------------------------------------------

/// Splits `stream` with prost's `decode_length_delimiter`.
pub fn reference(stream: &[u8], max: usize) -> Outcome {
    let mut frames = Vec::new();
    let mut rest = stream;
    loop {
        if rest.is_empty() {
            return Outcome {
                frames,
                end: End::Clean,
            };
        }
        let mut body = rest;
        let len = match prost::encoding::decode_length_delimiter(&mut body) {
            Ok(len) => len,
            Err(_) => {
                // prost does not tell a short prefix from a bad one.
                let short = rest.len() < 10 && rest.iter().all(|b| b & 0x80 != 0);
                let end = if short {
                    End::Truncated
                } else {
                    End::BadVarint
                };
                return Outcome { frames, end };
            }
        };
        let head = rest.len() - body.len();
        if len > max || head.checked_add(len).is_none() {
            return Outcome {
                frames,
                end: End::TooLarge,
            };
        }
        if body.len() < len {
            return Outcome {
                frames,
                end: End::Truncated,
            };
        }
        frames.push(body[..len].to_vec());
        rest = &body[len..];
    }
}

// ---- the decoders under test --------------------------------------------

/// Feeds `stream` to a `FrameCodec` in chunks of the given sizes (cycled;
/// 0 counts as 1), draining it after every chunk and checking its buffer
/// growth, then calls `decode_eof`.
pub fn via_codec(stream: &[u8], max: usize, chunks: &[usize]) -> Outcome {
    let mut codec = FrameCodec::new(max);
    let mut src = BytesMut::new();
    let mut frames = Vec::new();
    let mut pos = 0;
    let mut step = 0;
    loop {
        loop {
            let cap_before = src.capacity();
            let len_before = src.len();
            match codec.decode(&mut src) {
                Ok(Some(frame)) => frames.push(frame.to_vec()),
                Ok(None) => {
                    check_growth(&src, cap_before, len_before, pos, max);
                    break;
                }
                Err(e) => {
                    return Outcome {
                        frames,
                        end: class(&e),
                    };
                }
            }
        }
        if pos == stream.len() {
            break;
        }
        let size = chunks
            .get(step % chunks.len().max(1))
            .copied()
            .unwrap_or(usize::MAX);
        let n = size.max(1).min(stream.len() - pos);
        src.extend_from_slice(&stream[pos..pos + n]);
        pos += n;
        step += 1;
    }
    loop {
        match codec.decode_eof(&mut src) {
            Ok(Some(frame)) => frames.push(frame.to_vec()),
            Ok(None) => {
                return Outcome {
                    frames,
                    end: End::Clean,
                };
            }
            Err(e) => {
                return Outcome {
                    frames,
                    end: class(&e),
                };
            }
        }
    }
}

/// After `decode` asked for more bytes: the buffer holds a prefix that is
/// short or announces a frame not yet here. It may have reserved room for
/// that frame (`head + len`) but no more, allowing for `BytesMut`'s own
/// doubling and for the bytes already split off the front (`fed`).
fn check_growth(src: &BytesMut, cap_before: usize, len_before: usize, fed: usize, max: usize) {
    let cap = src.capacity();
    assert_eq!(
        src.len(),
        len_before,
        "decode consumed bytes without a frame"
    );
    if cap <= cap_before {
        return;
    }
    let need = match peek_varint(src) {
        Ok(Some((len, head))) => {
            let len = usize::try_from(len).unwrap();
            assert!(len <= max, "decode waits on a frame over the limit");
            head.checked_add(len).unwrap()
        }
        Ok(None) => src.len(),
        Err(e) => panic!("decode waits on a bad prefix: {e:?}"),
    };
    let bound = need
        .max(cap_before.saturating_mul(2).saturating_add(fed))
        .max(CAP_FLOOR);
    assert!(
        cap <= bound,
        "decode grew its buffer from {cap_before} to {cap} bytes for a {need} byte frame"
    );
}

/// Reads `stream` through `read_frame` until it ends.
pub fn via_read<R: Read>(mut r: R, max: usize) -> Outcome {
    let mut frames = Vec::new();
    loop {
        match read_frame(&mut r, max) {
            Ok(Some(frame)) => frames.push(frame),
            Ok(None) => {
                return Outcome {
                    frames,
                    end: End::Clean,
                };
            }
            Err(e) => {
                return Outcome {
                    frames,
                    end: class(&e),
                };
            }
        }
    }
}

/// A reader that returns short reads and `Interrupted` as its plan says,
/// and fails with `ConnectionReset` from byte `fail_at` on.
pub struct Chunky<'a> {
    data: &'a [u8],
    pos: usize,
    plan: Vec<u8>,
    step: usize,
    interrupted: bool,
    fail_at: Option<usize>,
}

impl<'a> Chunky<'a> {
    pub fn new(data: &'a [u8], plan: Vec<u8>, fail_at: Option<usize>) -> Chunky<'a> {
        Chunky {
            data,
            pos: 0,
            plan,
            step: 0,
            interrupted: false,
            fail_at,
        }
    }
}

impl Read for Chunky<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.fail_at.is_some_and(|at| self.pos >= at) {
            return Err(io::Error::from(io::ErrorKind::ConnectionReset));
        }
        let p = if self.plan.is_empty() {
            u8::MAX
        } else {
            self.plan[self.step % self.plan.len()]
        };
        self.step += 1;
        // Never two interruptions in a row, so every plan makes progress.
        if p == 0 && !self.interrupted {
            self.interrupted = true;
            return Err(io::Error::from(io::ErrorKind::Interrupted));
        }
        self.interrupted = false;
        let limit = self.fail_at.unwrap_or(usize::MAX).min(self.data.len());
        let n = usize::from(p).max(1).min(buf.len()).min(limit - self.pos);
        buf[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

// ---- input shapes ----------------------------------------------------------

/// Encodes `value` as a varint in at least `width` bytes (non-minimal when
/// wider than needed; never over 10 bytes).
pub fn varint(value: u64, width: usize, out: &mut Vec<u8>) {
    let minimal = (1..=10usize)
        .find(|n| *n == 10 || value >> (7 * n) == 0)
        .unwrap_or(10);
    let width = width.clamp(minimal, 10);
    for i in 0..width {
        let group = ((value >> (7 * i)) & 0x7f) as u8;
        out.push(if i + 1 < width { group | 0x80 } else { group });
    }
}

pub fn pick_max(u: &mut Unstructured) -> Result<usize> {
    if u.ratio(1, 4)? {
        Ok(*u.choose(&LARGE_MAXES)?)
    } else {
        u.int_in_range(0..=SMALL_MAX)
    }
}

fn frames(u: &mut Unstructured, max_body: usize) -> Result<Vec<Vec<u8>>> {
    let mut frames = Vec::new();
    while frames.len() < 24 && u.arbitrary::<bool>()? {
        let len = u.int_in_range(0..=max_body)?.min(u.len());
        frames.push(u.bytes(len)?.to_vec());
    }
    Ok(frames)
}

/// A stream: raw bytes, frames with (sometimes non-minimal) prefixes and an
/// optional tail, or one hostile prefix with whatever follows.
pub fn stream(u: &mut Unstructured, max: usize) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    match u.int_in_range(0..=2u8)? {
        0 => out.extend_from_slice(rest(u)?),
        1 => {
            for body in frames(u, 300)? {
                let width = u.int_in_range(0..=10)?;
                varint(body.len() as u64, width, &mut out);
                out.extend_from_slice(&body);
            }
            if u.arbitrary::<bool>()? {
                out.extend_from_slice(rest(u)?);
            }
        }
        _ => {
            let max = max as u64;
            let len = match u.int_in_range(0..=6u8)? {
                0 => max,
                1 => max.saturating_add(1),
                2 => max.saturating_sub(1),
                3 => u64::MAX,
                4 => u64::MAX - u64::from(u.int_in_range(0..=10u8)?),
                5 => u64::from(u.int_in_range(0..=1024u16)?),
                _ => u.arbitrary()?,
            };
            let width = u.int_in_range(0..=10)?;
            varint(len, width, &mut out);
            out.extend_from_slice(rest(u)?);
        }
    }
    Ok(out)
}

/// Everything left in `u`.
fn rest<'a>(u: &mut Unstructured<'a>) -> Result<&'a [u8]> {
    let n = u.len();
    u.bytes(n)
}

fn chunk_sizes(u: &mut Unstructured) -> Result<Vec<usize>> {
    let n = u.int_in_range(0..=8)?;
    (0..n)
        .map(|_| -> Result<usize> {
            Ok(match u.int_in_range(0..=3u8)? {
                0 => 1,
                1 => usize::from(u.int_in_range(1..=16u8)?),
                2 => usize::from(u.arbitrary::<u16>()?),
                _ => usize::MAX,
            })
        })
        .collect()
}

// ---- checks ----------------------------------------------------------------

/// `wire_frame_codec`: the codec, fed in arbitrary chunks, and `read_frame`
/// over a cursor agree with prost; then a round trip through the encoders.
pub fn codec(data: &[u8]) {
    let mut u = Unstructured::new(data);
    let Ok((max, chunks, rt_max, rt_frames)) = (|| -> Result<_> {
        let max = pick_max(&mut u)?;
        let chunks = chunk_sizes(&mut u)?;
        let rt_max = u.int_in_range(0..=320usize)?;
        let rt_frames = frames(&mut u, 400)?;
        Ok((max, chunks, rt_max, rt_frames))
    })() else {
        return;
    };
    round_trip(&rt_frames, rt_max);
    let Ok(stream) = stream(&mut u, max) else {
        return;
    };
    let want = reference(&stream, max);
    assert_eq!(via_codec(&stream, max, &chunks), want, "codec, max {max}");
    assert_eq!(
        via_read(io::Cursor::new(stream.as_slice()), max),
        want,
        "read_frame, max {max}"
    );
}

/// `wire_frame_read`: `read_frame` through a reader with short reads,
/// interruptions and an optional hard failure agrees with prost on the
/// bytes it got.
pub fn read(data: &[u8]) {
    let mut u = Unstructured::new(data);
    let Ok((max, plan, fail, stream)) = (|| -> Result<_> {
        let max = pick_max(&mut u)?;
        let plan: Vec<u8> = (0..u.int_in_range(0..=8usize)?)
            .map(|_| u.arbitrary())
            .collect::<Result<_>>()?;
        let fail = if u.ratio(1, 4)? {
            Some(usize::from(u.arbitrary::<u16>()?))
        } else {
            None
        };
        let stream = stream(&mut u, max)?;
        Ok((max, plan, fail, stream))
    })() else {
        return;
    };
    let want = match fail.filter(|at| *at <= stream.len()) {
        None => reference(&stream, max),
        Some(at) => {
            let mut got = reference(&stream[..at], max);
            if matches!(got.end, End::Clean | End::Truncated) {
                got.end = End::Io;
            }
            got
        }
    };
    let got = via_read(Chunky::new(&stream, plan, fail), max);
    assert_eq!(got, want, "read_frame, max {max}, fail at {fail:?}");
    if fail.is_none() {
        let chunks = [1, 3, 7];
        assert_eq!(via_codec(&stream, max, &chunks), want, "codec, max {max}");
    }
}

/// The encoder and `write_frame` write the same bytes; a frame over the
/// limit fails with `FrameTooLarge` and leaves `dst` as it was; decoding the
/// output gives back exactly the frames that fit.
pub fn round_trip(frames: &[Vec<u8>], max: usize) {
    let mut codec = FrameCodec::new(max);
    let mut dst = BytesMut::from(&b"junk"[..]);
    let mut written = Vec::new();
    let mut kept = Vec::new();
    for frame in frames {
        let before = dst.clone();
        match codec.encode(Bytes::from(frame.clone()), &mut dst) {
            Ok(()) => {
                assert!(
                    frame.len() <= max,
                    "encoded a {} byte frame over {max}",
                    frame.len()
                );
                write_frame(&mut written, frame).unwrap();
                kept.push(frame.clone());
            }
            Err(WireError::FrameTooLarge { len, max: m }) => {
                assert!(frame.len() > max);
                assert_eq!((len, m), (frame.len() as u64, max));
                assert_eq!(dst, before, "a refused frame wrote to dst");
            }
            Err(e) => panic!("encode failed: {e:?}"),
        }
    }
    assert_eq!(&dst[4..], &written[..], "encoder and write_frame differ");
    let want = Outcome {
        frames: kept,
        end: End::Clean,
    };
    assert_eq!(reference(&written, max), want);
    assert_eq!(via_codec(&written, max, &[]), want);
    assert_eq!(via_read(io::Cursor::new(written.as_slice()), max), want);
}
