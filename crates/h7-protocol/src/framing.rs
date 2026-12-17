//! Framing: one JSON object per line (UTF-8, `\n`). Lines over
//! [`MAX_LINE`] bytes are an error: h7-server skips one and answers it
//! with an error, a client closes the connection.

use std::io::{self, BufRead, Read};

use serde::Serialize;

/// The longest line either side accepts, without the `\n`.
pub const MAX_LINE: usize = 16 * 1024 * 1024;

/// A message as one line, with its `\n`.
pub fn encode(message: &impl Serialize) -> String {
    let mut line = serde_json::to_string(message).unwrap_or_else(|_| "{}".into());
    line.push('\n');
    line
}

/// Reads one line without its `\n` (and `\r`). `None` at end of input; an
/// error for a line over [`MAX_LINE`] or one that is not UTF-8.
pub fn read_line(reader: &mut impl BufRead) -> io::Result<Option<String>> {
    let mut bytes = Vec::new();
    let read = reader
        .take(MAX_LINE as u64 + 1)
        .read_until(b'\n', &mut bytes)?;
    if read == 0 {
        return Ok(None);
    }
    if bytes.last() == Some(&b'\n') {
        bytes.pop();
    } else if bytes.len() > MAX_LINE {
        return Err(too_long());
    }
    if bytes.last() == Some(&b'\r') {
        bytes.pop();
    }
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

pub fn too_long() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "line over 16 MiB")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_read_one_by_one_and_a_long_one_is_an_error() {
        let mut input = io::Cursor::new(b"{\"a\":1}\r\n{}\n".to_vec());
        assert_eq!(read_line(&mut input).unwrap().as_deref(), Some("{\"a\":1}"));
        assert_eq!(read_line(&mut input).unwrap().as_deref(), Some("{}"));
        assert_eq!(read_line(&mut input).unwrap(), None);

        let mut long = io::Cursor::new(vec![b'x'; MAX_LINE + 1]);
        assert!(read_line(&mut long).is_err());
        let mut fits = vec![b'x'; MAX_LINE];
        fits.push(b'\n');
        assert!(read_line(&mut io::Cursor::new(fits)).unwrap().is_some());
    }

    #[test]
    fn encode_ends_with_one_newline() {
        assert_eq!(encode(&serde_json::json!({"a": 1})), "{\"a\":1}\n");
    }
}
