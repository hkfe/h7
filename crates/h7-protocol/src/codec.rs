//! Line framing: one JSON-RPC message per `\n`-terminated line.

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};

use crate::rpc::Message;

/// The longest line `MessageReader::new` accepts, in bytes, not counting its
/// `\n`. A longer one is skipped whole and reported as `LineTooLong`.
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

    /// A last line that the stream ends without terminating is still a message.
    #[tokio::test]
    async fn a_last_line_without_a_newline_is_read() {
        let (mut w, r) = duplex(4096);
        let mut reader = MessageReader::new(r);
        w.write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"first\"}\n{\"jsonrpc\":\"2.0\",\"method\":\"last\"}")
            .await
            .unwrap();
        drop(w);
        for method in ["first", "last"] {
            let expected = Message::Notification(Notification::new(method, json!(null)));
            assert_eq!(reader.next().await.unwrap(), Some(expected));
        }
        assert!(reader.next().await.unwrap().is_none());
        // And stays at end of stream.
        assert!(reader.next().await.unwrap().is_none());
    }

    #[tokio::test]
    async fn a_crlf_line_is_read() {
        let (mut w, r) = duplex(4096);
        let mut reader = MessageReader::new(r);
        w.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"a\",\"params\":{\"x\":1}}\r\n")
            .await
            .unwrap();
        w.write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"n\"}\r\n")
            .await
            .unwrap();
        drop(w);
        assert_eq!(
            reader.next().await.unwrap(),
            Some(Message::Request(Request::new(1, "a", json!({"x": 1}))))
        );
        assert_eq!(
            reader.next().await.unwrap(),
            Some(Message::Notification(Notification::new("n", json!(null))))
        );
        assert!(reader.next().await.unwrap().is_none());
    }

    /// Hands out its bytes a few at a time, so that every message arrives
    /// over several reads.
    struct Trickle {
        bytes: Vec<u8>,
        at: usize,
        step: usize,
    }

    impl AsyncRead for Trickle {
        fn poll_read(
            mut self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
            buf: &mut tokio::io::ReadBuf<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            let end = (self.at + self.step)
                .min(self.bytes.len())
                .min(self.at + buf.remaining());
            buf.put_slice(&self.bytes[self.at..end]);
            self.at = end;
            std::task::Poll::Ready(Ok(()))
        }
    }

    #[tokio::test]
    async fn a_message_split_across_reads_is_read_whole() {
        let mut bytes = Vec::new();
        for m in sample() {
            write_message(&mut bytes, &m).await.unwrap();
        }
        // Every read size from one byte up to the whole stream, so that reads
        // end inside a line, right before its newline and right after it.
        for step in 1..=bytes.len() {
            let source = Trickle {
                bytes: bytes.clone(),
                at: 0,
                step,
            };
            let mut reader = MessageReader::new(source);
            for m in sample() {
                assert_eq!(reader.next().await.unwrap(), Some(m), "step {step}");
            }
            assert!(reader.next().await.unwrap().is_none(), "step {step}");
        }
    }

    #[tokio::test]
    async fn write_message_appends_exactly_one_newline() {
        let mut out = Vec::new();
        let request = Message::Request(Request::new(7, "m", json!({"text": "a\nb\r\n"})));
        write_message(&mut out, &request).await.unwrap();
        assert_eq!(
            out,
            b"{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"m\",\"params\":{\"text\":\"a\\nb\\r\\n\"}}\n"
        );
        assert_eq!(out.iter().filter(|&&b| b == b'\n').count(), 1);
        assert!(!out.contains(&b'\r'));

        // Two messages are two lines, with nothing between or after them.
        write_message(&mut out, &request).await.unwrap();
        let text = String::from_utf8(out).unwrap();
        let lines: Vec<&str> = text.split('\n').collect();
        assert_eq!(lines.len(), 3, "{text:?}");
        assert_eq!(lines[0], lines[1]);
        assert_eq!(lines[2], "");
    }

    /// `"result": null` is a successful response whose result is null, not a
    /// message without a result.
    #[tokio::test]
    async fn a_null_result_is_a_response() {
        let line = b"{\"jsonrpc\":\"2.0\",\"id\":3,\"result\":null}\n";
        let mut reader = MessageReader::new(&line[..]);
        let expected = Message::Response(Response::ok(3, json!(null)));
        assert_eq!(reader.next().await.unwrap(), Some(expected.clone()));

        let mut out = Vec::new();
        write_message(&mut out, &expected).await.unwrap();
        assert_eq!(out, line);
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
