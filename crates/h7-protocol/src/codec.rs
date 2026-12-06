//! Line framing: one JSON-RPC message per `\n`-terminated line.

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};

use crate::rpc::Message;

pub const MAX_LINE_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum CodecError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid json: {0}")]
    Parse(#[from] serde_json::Error),
    #[error("line exceeds the maximum length")]
    LineTooLong,
}

/// Serialises `msg` plus a trailing newline into one buffer, writes it with a
/// single `write_all` and flushes.
pub async fn write_message<W: AsyncWrite + Unpin>(w: &mut W, msg: &Message) -> std::io::Result<()> {
    let mut buf = serde_json::to_vec(msg).map_err(std::io::Error::other)?;
    buf.push(b'\n');
    w.write_all(&buf).await?;
    w.flush().await
}

pub struct MessageReader<R> {
    reader: BufReader<R>,
    line: Vec<u8>,
    limit: usize,
    /// True while skipping the rest of a line that exceeded `limit`.
    discarding: bool,
}

impl<R: AsyncRead + Unpin> MessageReader<R> {
    pub fn new(reader: R) -> Self {
        Self::with_limit(reader, MAX_LINE_BYTES)
    }

    pub fn with_limit(reader: R, limit: usize) -> Self {
        Self {
            reader: BufReader::new(reader),
            line: Vec::new(),
            limit,
            discarding: false,
        }
    }

    /// Ok(None) at clean end of stream. After `Parse` or `LineTooLong` the
    /// reader is positioned at the start of the next line and stays usable.
    pub async fn next(&mut self) -> Result<Option<Message>, CodecError> {
        loop {
            let chunk = self.reader.fill_buf().await?;
            let at_eof = chunk.is_empty();
            let newline = chunk.iter().position(|&b| b == b'\n');
            let take = newline.unwrap_or(chunk.len());
            if !self.discarding {
                self.line.extend_from_slice(&chunk[..take]);
                if self.line.len() > self.limit {
                    self.line.clear();
                    self.discarding = true;
                }
            }
            self.reader.consume(newline.map_or(take, |p| p + 1));

            if newline.is_none() && !at_eof {
                continue;
            }
            // A line ended (by newline or end of stream).
            if self.discarding {
                self.discarding = false;
                return Err(CodecError::LineTooLong);
            }
            let line = std::mem::take(&mut self.line);
            if line.trim_ascii().is_empty() {
                if at_eof {
                    return Ok(None);
                }
                continue;
            }
            return Ok(Some(serde_json::from_slice(&line)?));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rpc::{Notification, Request, Response};
    use serde_json::json;
    use tokio::io::{AsyncWriteExt, duplex};

    fn sample() -> Vec<Message> {
        vec![
            Message::Request(Request::new(1, "a", json!({"x": 1}))),
            Message::Response(Response::ok(1, json!("done"))),
            Message::Notification(Notification::new("n", json!(null))),
        ]
    }

    #[tokio::test]
    async fn writes_three_reads_three_then_eof() {
        let (mut w, r) = duplex(4096);
        let mut reader = MessageReader::new(r);
        for m in sample() {
            write_message(&mut w, &m).await.unwrap();
        }
        drop(w);
        for m in sample() {
            assert_eq!(reader.next().await.unwrap(), Some(m));
        }
        assert!(reader.next().await.unwrap().is_none());
    }

    #[tokio::test]
    async fn invalid_json_is_recoverable() {
        let (mut w, r) = duplex(4096);
        let mut reader = MessageReader::new(r);
        w.write_all(b"not json\n").await.unwrap();
        let good = Message::Notification(Notification::new("ok", json!(null)));
        write_message(&mut w, &good).await.unwrap();
        drop(w);
        assert!(matches!(reader.next().await, Err(CodecError::Parse(_))));
        assert_eq!(reader.next().await.unwrap(), Some(good));
    }

    #[tokio::test]
    async fn blank_lines_are_skipped() {
        let (mut w, r) = duplex(4096);
        let mut reader = MessageReader::new(r);
        w.write_all(b"\n\r\n  \n").await.unwrap();
        let msg = Message::Notification(Notification::new("ok", json!(null)));
        write_message(&mut w, &msg).await.unwrap();
        drop(w);
        assert_eq!(reader.next().await.unwrap(), Some(msg));
        assert!(reader.next().await.unwrap().is_none());
    }

    #[tokio::test]
    async fn overlong_line_is_rejected() {
        let (mut w, r) = duplex(4096);
        let mut reader = MessageReader::with_limit(r, 32);
        w.write_all(&[b'a'; 200]).await.unwrap();
        w.write_all(b"\n").await.unwrap();
        drop(w);
        assert!(matches!(reader.next().await, Err(CodecError::LineTooLong)));
    }

    #[tokio::test]
    async fn line_after_overlong_line_reads_correctly() {
        let (mut w, r) = duplex(4096);
        let mut reader = MessageReader::with_limit(r, 64);
        w.write_all(&[b'a'; 200]).await.unwrap();
        w.write_all(b"\n").await.unwrap();
        let msg = Message::Notification(Notification::new("ok", json!(null)));
        write_message(&mut w, &msg).await.unwrap();
        drop(w);
        assert!(matches!(reader.next().await, Err(CodecError::LineTooLong)));
        assert_eq!(reader.next().await.unwrap(), Some(msg));
    }
}
