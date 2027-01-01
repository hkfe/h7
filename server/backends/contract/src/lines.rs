//! Bytes from a backend's stdout, cut into lines.

/// One line, without its `\n` or `\r\n`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    /// The line, invalid UTF-8 replaced by U+FFFD.
    Text(String),
    /// A line longer than the limit: dropped, only its length is kept.
    TooLong { len: usize },
}

/// Cuts a byte stream into lines, however it is split. Memory stays under
/// the limit: an oversized line is dropped as it arrives. The limit counts
/// the line without its `\n` or `\r\n`.
#[derive(Debug)]
pub struct LineBuffer {
    buf: Vec<u8>,
    max_line: usize,
    /// The length so far of a line being dropped.
    dropped: Option<usize>,
}

impl LineBuffer {
    /// The default limit: 16 MiB.
    pub const DEFAULT_MAX: usize = 16 * 1024 * 1024;

    pub fn new(max_line: usize) -> LineBuffer {
        LineBuffer {
            buf: Vec::new(),
            max_line,
            dropped: None,
        }
    }

    /// The lines that `bytes` completes.
    pub fn push(&mut self, mut bytes: &[u8]) -> Vec<Line> {
        let mut lines = Vec::new();
        while let Some(at) = bytes.iter().position(|b| *b == b'\n') {
            self.take(&bytes[..at]);
            lines.push(self.end_line());
            bytes = &bytes[at + 1..];
        }
        self.take(bytes);
        lines
    }

    /// The last line when the stream ends without a newline, if any.
    pub fn finish(&mut self) -> Option<Line> {
        if self.buf.is_empty() && self.dropped.is_none() {
            return None;
        }
        Some(self.end_line())
    }

    fn take(&mut self, piece: &[u8]) {
        if let Some(len) = &mut self.dropped {
            *len += piece.len();
            return;
        }
        // One byte over the limit is held: it may be the `\r` of a CRLF.
        if self.buf.len() + piece.len() > self.max_line.saturating_add(1) {
            self.dropped = Some(self.buf.len() + piece.len());
            self.buf = Vec::new();
            return;
        }
        self.buf.extend_from_slice(piece);
    }

    fn end_line(&mut self) -> Line {
        if let Some(len) = self.dropped.take() {
            return Line::TooLong { len };
        }
        let mut bytes = std::mem::take(&mut self.buf);
        if bytes.last() == Some(&b'\r') {
            bytes.pop();
        }
        if bytes.len() > self.max_line {
            return Line::TooLong { len: bytes.len() };
        }
        Line::Text(String::from_utf8_lossy(&bytes).into_owned())
    }
}
