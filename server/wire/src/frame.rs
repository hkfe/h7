//! Length-delimited Protobuf framing: an unsigned LEB128 varint length,
//! then the message bytes (prost `encode_length_delimited`, protobuf-es
//! `sizeDelimitedEncode`). Used by the pipe and QUIC transports and by
//! `json::dump`.

use bytes::{Buf, Bytes, BytesMut};
use tokio_util::codec::{Decoder, Encoder};

use crate::WireError;

/// tokio-util codec for varint-length-delimited frames.
#[derive(Clone, Copy, Debug)]
pub struct FrameCodec {
    max: usize,
}

impl FrameCodec {
    pub fn new(max: usize) -> FrameCodec {
        FrameCodec { max }
    }
}

/// Reads a varint length prefix without consuming it: `Ok(None)` when more
/// bytes are needed, `Ok(Some((value, prefix_len)))` when complete.
pub fn peek_varint(buf: &[u8]) -> Result<Option<(u64, usize)>, WireError> {
    let mut value = 0u64;
    for (i, b) in buf.iter().take(10).enumerate() {
        if i == 9 && *b > 1 {
            return Err(WireError::BadVarint); // bits beyond 64
        }
        value |= u64::from(b & 0x7f) << (7 * i);
        if b & 0x80 == 0 {
            return Ok(Some((value, i + 1)));
        }
    }
    if buf.len() >= 10 {
        Err(WireError::BadVarint)
    } else {
        Ok(None)
    }
}

impl Decoder for FrameCodec {
    type Item = Bytes;
    type Error = WireError;

    fn decode(&mut self, src: &mut BytesMut) -> Result<Option<Bytes>, WireError> {
        let Some((len, head)) = peek_varint(src)? else {
            return Ok(None);
        };
        let max = self.max;
        let len = usize::try_from(len)
            .ok()
            .filter(|l| *l <= max)
            .ok_or(WireError::FrameTooLarge { len, max })?;
        let need = head.checked_add(len).ok_or(WireError::FrameTooLarge {
            len: len as u64,
            max,
        })?;
        if src.len() < need {
            src.reserve(need - src.len());
            return Ok(None);
        }
        src.advance(head);
        Ok(Some(src.split_to(len).freeze()))
    }
}

impl Encoder<Bytes> for FrameCodec {
    type Error = WireError;

    fn encode(&mut self, item: Bytes, dst: &mut BytesMut) -> Result<(), WireError> {
        if item.len() > self.max {
            return Err(WireError::FrameTooLarge {
                len: item.len() as u64,
                max: self.max,
            });
        }
        prost::encoding::encode_varint(item.len() as u64, dst);
        dst.extend_from_slice(&item);
        Ok(())
    }
}

/// Blocking read of one frame; `Ok(None)` at a clean end of input. It reads
/// the prefix a byte at a time, so wrap unbuffered readers in `BufReader`
/// (`json::dump` does).
pub fn read_frame<R: std::io::Read>(r: &mut R, max: usize) -> Result<Option<Vec<u8>>, WireError> {
    let mut prefix = Vec::with_capacity(10);
    loop {
        let mut byte = [0u8; 1];
        let n = match r.read(&mut byte) {
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        };
        if n == 0 {
            if prefix.is_empty() {
                return Ok(None);
            }
            return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into());
        }
        prefix.push(byte[0]);
        if let Some((len, _)) = peek_varint(&prefix)? {
            let len = usize::try_from(len)
                .ok()
                .filter(|l| *l <= max)
                .ok_or(WireError::FrameTooLarge { len, max })?;
            let mut frame = vec![0u8; len];
            r.read_exact(&mut frame)?;
            return Ok(Some(frame));
        }
    }
}

/// Blocking write of one frame.
pub fn write_frame<W: std::io::Write>(w: &mut W, frame: &[u8]) -> Result<(), WireError> {
    let mut prefix = BytesMut::with_capacity(10);
    prost::encoding::encode_varint(frame.len() as u64, &mut prefix);
    w.write_all(&prefix)?;
    w.write_all(frame)?;
    Ok(())
}
