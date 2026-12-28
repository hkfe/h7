//! The few Protobuf messages the core reads and writes itself: the
//! ProtoWire envelope (server/kernel/proto/envelope.proto), a service's
//! `Call`, `Event`, `Reply` and `StreamClose` (h7.svc.common), and the
//! options of `catalog.select` (h7.svc.catalog.SelectRequest). Fields this
//! file does not know are skipped, as Protobuf says.

/// Envelope kinds, by their numbers in envelope.proto.
pub mod kind {
    pub const CALL: u64 = 1;
    pub const REPLY: u64 = 2;
    pub const EVENT: u64 = 3;
    pub const STREAM_OPEN: u64 = 4;
    pub const STREAM_CHUNK: u64 = 5;
    pub const STREAM_CLOSE: u64 = 6;
    pub const ACK: u64 = 7;
    pub const BUSY: u64 = 8;
    pub const CANCEL: u64 = 9;
}

/// Bytes that are not the message they should be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bad(pub &'static str);

/// One field's value, as its wire type gives it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Value<'a> {
    Varint(u64),
    Bytes(&'a [u8]),
    Fixed,
}

fn varint(buf: &[u8], at: &mut usize) -> Result<u64, Bad> {
    let mut value = 0u64;
    for shift in (0..64).step_by(7) {
        let byte = *buf.get(*at).ok_or(Bad("a varint is cut off"))?;
        *at += 1;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
    Err(Bad("a varint is too long"))
}

/// Every field of a message, in the order they come.
pub fn fields(buf: &[u8]) -> Result<Vec<(u64, Value<'_>)>, Bad> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < buf.len() {
        let key = varint(buf, &mut at)?;
        let (field, wire) = (key >> 3, key & 7);
        if field == 0 {
            return Err(Bad("field number 0"));
        }
        let value = match wire {
            0 => Value::Varint(varint(buf, &mut at)?),
            1 | 5 => {
                let size = if wire == 1 { 8 } else { 4 };
                if at + size > buf.len() {
                    return Err(Bad("a fixed field is cut off"));
                }
                at += size;
                Value::Fixed
            }
            2 => {
                let len = usize::try_from(varint(buf, &mut at)?).map_err(|_| Bad("too long"))?;
                let end = at.checked_add(len).ok_or(Bad("too long"))?;
                let bytes = buf.get(at..end).ok_or(Bad("a field is cut off"))?;
                at = end;
                Value::Bytes(bytes)
            }
            _ => return Err(Bad("a wire type Protobuf 3 does not use")),
        };
        out.push((field, value));
    }
    Ok(out)
}

fn text(bytes: &[u8]) -> Result<&str, Bad> {
    std::str::from_utf8(bytes).map_err(|_| Bad("a string that is not UTF-8"))
}

/// An envelope's fields the core looks at.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Envelope<'a> {
    pub ver: u64,
    pub kind: u64,
    pub id: &'a [u8],
    pub from: &'a str,
    pub to: &'a str,
    pub cause: &'a [u8],
    pub payload: &'a [u8],
}

pub fn envelope(buf: &[u8]) -> Result<Envelope<'_>, Bad> {
    let mut env = Envelope::default();
    // The last of a repeated scalar wins, as in Protobuf.
    for (field, value) in fields(buf)? {
        match (field, value) {
            (1, Value::Varint(v)) => env.ver = v,
            (2, Value::Varint(v)) => env.kind = v,
            (3, Value::Bytes(b)) => env.id = b,
            (4, Value::Bytes(b)) => env.from = text(b)?,
            (5, Value::Bytes(b)) => env.to = text(b)?,
            (8, Value::Bytes(b)) => env.cause = b,
            (9, Value::Bytes(b)) => env.payload = b,
            (1..=5 | 8 | 9, _) => return Err(Bad("an envelope field of the wrong type")),
            _ => {}
        }
    }
    if env.id.len() != 16 {
        return Err(Bad("an envelope id is 16 bytes"));
    }
    Ok(env)
}

/// What a `Call` or an `Event` is for: a method (or event name), or a remote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target<'a> {
    Method(&'a str),
    Remote(&'a str),
    None,
}

/// The target of a `Call` (method = 1, remote = 3) or an `Event` (event = 1,
/// remote = 3): the two share their numbers.
pub fn target(payload: &[u8]) -> Result<Target<'_>, Bad> {
    let mut out = Target::None;
    for (field, value) in fields(payload)? {
        match (field, value) {
            (1, Value::Bytes(b)) => out = Target::Method(text(b)?),
            (3, Value::Bytes(b)) => out = Target::Remote(text(b)?),
            (1 | 3, _) => return Err(Bad("a target of the wrong type")),
            _ => {}
        }
    }
    Ok(out)
}

/// The encoded request of a `Call` (args = 2).
pub fn args(payload: &[u8]) -> Result<&[u8], Bad> {
    let mut out: &[u8] = &[];
    for (field, value) in fields(payload)? {
        if let (2, Value::Bytes(b)) = (field, value) {
            out = b;
        }
    }
    Ok(out)
}

/// The last length-delimited field `n` of a message (Protobuf's rule for
/// a repeated scalar or a merged message); empty when absent.
pub fn bytes_at(buf: &[u8], n: u64) -> Result<&[u8], Bad> {
    let mut out: &[u8] = &[];
    for (field, value) in fields(buf)? {
        match (field, value) {
            (f, Value::Bytes(b)) if f == n => out = b,
            (f, _) if f == n => return Err(Bad("a field of the wrong type")),
            _ => {}
        }
    }
    Ok(out)
}

/// String field `n` of a message; empty when absent.
pub fn text_at(buf: &[u8], n: u64) -> Result<&str, Bad> {
    text(bytes_at(buf, n)?)
}

/// Varint field `n` of a message (the last, as Protobuf says); 0 when
/// absent.
pub fn uint_at(buf: &[u8], n: u64) -> Result<u64, Bad> {
    let mut out = 0;
    for (field, value) in fields(buf)? {
        match (field, value) {
            (f, Value::Varint(v)) if f == n => out = v,
            (f, _) if f == n => return Err(Bad("a field of the wrong type")),
            _ => {}
        }
    }
    Ok(out)
}

/// What a server's handshake message says of it: the Welcome's key and
/// node (`HandshakeMsg.welcome` = 2; `Welcome.node_key` = 2, `node` = 6),
/// or the acceptor's Proof (`HandshakeMsg.proof` = 3; `Proof.proof` = 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Handshake<'a> {
    Welcome { key: &'a [u8], node: &'a str },
    Proof(&'a [u8]),
    Other,
}

pub fn handshake(payload: &[u8]) -> Result<Handshake<'_>, Bad> {
    let mut out = Handshake::Other;
    for (field, value) in fields(payload)? {
        match (field, value) {
            (2, Value::Bytes(w)) => {
                out = Handshake::Welcome {
                    key: bytes_at(w, 2)?,
                    node: text_at(w, 6)?,
                }
            }
            (3, Value::Bytes(p)) => out = Handshake::Proof(bytes_at(p, 1)?),
            (1..=4, Value::Bytes(_)) => out = Handshake::Other,
            (1..=4, _) => return Err(Bad("a handshake message of the wrong type")),
            _ => {}
        }
    }
    Ok(out)
}

/// The values of `catalog.select`'s options map (options = 4; each entry
/// has key = 1, value = 2).
pub fn select_values(request: &[u8]) -> Result<Vec<&str>, Bad> {
    let mut out = Vec::new();
    for (field, value) in fields(request)? {
        if field != 4 {
            continue;
        }
        let Value::Bytes(entry) = value else {
            return Err(Bad("an option of the wrong type"));
        };
        for (inner, v) in fields(entry)? {
            if let (2, Value::Bytes(b)) = (inner, v) {
                out.push(text(b)?);
            }
        }
    }
    Ok(out)
}

/// The value `catalog.select` gives option `key`, if it gives one.
pub fn select_option<'a>(request: &'a [u8], key: &str) -> Result<Option<&'a str>, Bad> {
    let mut out = None;
    for (field, value) in fields(request)? {
        if let (4, Value::Bytes(entry)) = (field, value)
            && text_at(entry, 1)? == key
        {
            out = Some(text_at(entry, 2)?);
        }
    }
    Ok(out)
}

fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        // Truncation is the point: the low seven bits.
        out.push((v as u8 & 0x7f) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

pub(crate) fn put_uint(out: &mut Vec<u8>, field: u64, v: u64) {
    if v != 0 {
        put_varint(out, field << 3);
        put_varint(out, v);
    }
}

pub(crate) fn put_bytes(out: &mut Vec<u8>, field: u64, b: &[u8]) {
    if !b.is_empty() {
        put_varint(out, (field << 3) | 2);
        put_varint(out, b.len() as u64);
        out.extend_from_slice(b);
    }
}

/// A frame for the pipe: an unsigned LEB128 length, then the bytes.
pub fn frame(msg: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(msg.len() + 10);
    put_varint(&mut out, msg.len() as u64);
    out.extend_from_slice(msg);
    out
}

/// A frame's length from the start of `buf`: the length and the varint's
/// size, or `None` while the varint is not whole yet.
pub fn frame_head(buf: &[u8]) -> Result<Option<(u64, usize)>, Bad> {
    let mut at = 0;
    match varint(buf, &mut at) {
        Ok(len) => Ok(Some((len, at))),
        Err(_) if buf.len() < 10 && buf.iter().all(|b| b & 0x80 != 0) => Ok(None),
        Err(e) => Err(e),
    }
}

/// `h7.svc.common.ServiceError` with a code and a message.
fn service_error(code: &str, message: &str) -> Vec<u8> {
    let mut out = Vec::new();
    put_bytes(&mut out, 1, code.as_bytes());
    put_bytes(&mut out, 2, message.as_bytes());
    out
}

/// A `Reply` that fails with `code` (error = 2).
pub fn reply_error(code: &str, message: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let err = service_error(code, message);
    put_varint(&mut out, (2 << 3) | 2);
    put_varint(&mut out, err.len() as u64);
    out.extend_from_slice(&err);
    out
}

/// A `StreamClose` that fails with `code` (error = 1).
pub fn stream_close_error(code: &str, message: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let err = service_error(code, message);
    put_varint(&mut out, (1 << 3) | 2);
    put_varint(&mut out, err.len() as u64);
    out.extend_from_slice(&err);
    out
}

/// An envelope to write.
pub struct Out<'a> {
    pub ver: u64,
    pub kind: u64,
    pub id: &'a [u8],
    pub from: &'a str,
    pub to: &'a str,
    pub cause: &'a [u8],
    pub payload: &'a [u8],
}

pub fn encode(env: &Out<'_>) -> Vec<u8> {
    let mut out = Vec::new();
    put_uint(&mut out, 1, env.ver);
    put_uint(&mut out, 2, env.kind);
    put_bytes(&mut out, 3, env.id);
    put_bytes(&mut out, 4, env.from.as_bytes());
    put_bytes(&mut out, 5, env.to.as_bytes());
    put_bytes(&mut out, 8, env.cause);
    put_bytes(&mut out, 9, env.payload);
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    const ID: [u8; 16] = [7; 16];

    fn env(kind: u64, to: &str, payload: &[u8]) -> Vec<u8> {
        encode(&Out {
            ver: 1,
            kind,
            id: &ID,
            from: "h7://o/n/client/desktop",
            to,
            cause: &[],
            payload,
        })
    }

    fn call(target_field: u64, name: &str, args: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        put_bytes(&mut out, target_field, name.as_bytes());
        put_bytes(&mut out, 2, args);
        out
    }

    #[test]
    fn an_envelope_reads_back_as_written() {
        let bytes = env(kind::CALL, "h7://o/n/svc/threads", b"body");
        let read = envelope(&bytes).unwrap();
        assert_eq!(read.ver, 1);
        assert_eq!(read.kind, kind::CALL);
        assert_eq!(read.id, &ID);
        assert_eq!(read.from, "h7://o/n/client/desktop");
        assert_eq!(read.to, "h7://o/n/svc/threads");
        assert_eq!(read.payload, b"body");
    }

    #[test]
    fn a_broken_envelope_is_refused_not_misread() {
        let bytes = env(kind::CALL, "h7://o/n/svc/threads", b"body");
        for cut in 1..bytes.len() {
            // Each prefix either fails or, by chance, is a whole shorter message.
            if let Ok(read) = envelope(&bytes[..cut]) {
                assert_ne!(read.payload, b"body");
            }
        }
        let mut short_id = Vec::new();
        put_bytes(&mut short_id, 3, &[1, 2, 3]);
        assert!(envelope(&short_id).is_err());
        assert!(envelope(&[0x18, 0x80]).is_err());
    }

    #[test]
    fn a_call_names_its_method_or_remote_and_carries_its_args() {
        let method = call(1, "list", b"req");
        assert_eq!(target(&method).unwrap(), Target::Method("list"));
        assert_eq!(args(&method).unwrap(), b"req");
        let remote = call(3, "gateway.answer_prompt", b"");
        assert_eq!(
            target(&remote).unwrap(),
            Target::Remote("gateway.answer_prompt")
        );
        assert_eq!(target(&[]).unwrap(), Target::None);
    }

    #[test]
    fn select_gives_every_option_value() {
        let mut entry = Vec::new();
        put_bytes(&mut entry, 1, b"mode");
        put_bytes(&mut entry, 2, b"plan");
        let mut req = Vec::new();
        put_bytes(&mut req, 1, b"h7://o/n/thread/1");
        put_bytes(&mut req, 4, &entry);
        assert_eq!(select_values(&req).unwrap(), vec!["plan"]);
        assert_eq!(select_option(&req, "mode").unwrap(), Some("plan"));
        assert_eq!(select_option(&req, "effort").unwrap(), None);
    }

    #[test]
    fn frames_carry_their_length() {
        let body = vec![9u8; 300];
        let framed = frame(&body);
        assert_eq!(frame_head(&framed).unwrap(), Some((300, 2)));
        assert_eq!(frame_head(&framed[..1]).unwrap(), None);
        assert_eq!(frame_head(&[]).unwrap(), None);
        assert_eq!(frame(&[]), vec![0]);
    }

    #[test]
    fn a_refusal_reads_as_a_service_error() {
        let reply = reply_error("h7/denied", "no");
        let fields = fields(&reply).unwrap();
        let (2, Value::Bytes(err)) = fields[0] else {
            panic!("{fields:?}")
        };
        assert_eq!(target(err).unwrap(), Target::Method("h7/denied"));
        let close = stream_close_error("h7/denied", "no");
        assert!(matches!(
            super::fields(&close).unwrap()[0],
            (1, Value::Bytes(_))
        ));
    }

    #[test]
    fn a_welcome_and_a_proof_are_read() {
        let mut welcome = Vec::new();
        put_uint(&mut welcome, 1, 1);
        put_bytes(&mut welcome, 2, &[9; 32]);
        put_bytes(&mut welcome, 6, b"h7://o/n");
        let mut msg = Vec::new();
        put_bytes(&mut msg, 2, &welcome);
        assert_eq!(
            handshake(&msg).unwrap(),
            Handshake::Welcome {
                key: &[9; 32],
                node: "h7://o/n"
            }
        );
        let mut proof = Vec::new();
        put_bytes(&mut proof, 1, &[5; 64]);
        let mut msg = Vec::new();
        put_bytes(&mut msg, 3, &proof);
        assert_eq!(handshake(&msg).unwrap(), Handshake::Proof(&[5; 64]));
        let mut refusal = Vec::new();
        put_bytes(&mut refusal, 4, b"\x0a\x01x");
        assert_eq!(handshake(&refusal).unwrap(), Handshake::Other);
    }
}
