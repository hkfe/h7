//! Framing: one JSON object per line (UTF-8, `\n`, a `\r` before it is
//! dropped). Lines over [`MAX_LINE`] bytes are an error: h7-server skips
//! one and answers it with an error, a client closes the connection.
//! h7-server's reader is `conn::read_line`.

use serde::Serialize;

/// The longest line either side accepts, without the `\n`.
pub const MAX_LINE: usize = 16 * 1024 * 1024;

/// A message as one line, with its `\n`.
pub fn encode(message: &impl Serialize) -> String {
    let mut line = serde_json::to_string(message).unwrap_or_else(|_| "{}".into());
    line.push('\n');
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_ends_with_one_newline() {
        assert_eq!(encode(&serde_json::json!({"a": 1})), "{\"a\":1}\n");
    }
}
