//! A process-wide tap on what backend processes read and print, for
//! `h7 debug --kind backend`: each line H7 writes to a backend CLI's stdin
//! and each line the CLI prints on stdout or stderr. Off unless the server
//! sets a sink, and then only one atomic load per read or write; lines are
//! split and built only while a sink is set.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, PoisonError, RwLock};

/// The most of one line the tap keeps; the rest is cut.
pub const MAX_LINE: usize = 32 * 1024;

/// Which of a process's streams a line went over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IoStream {
    /// H7 wrote it to the process's stdin.
    In,
    /// The process printed it on stdout.
    Out,
    /// The process printed it on stderr.
    Err,
}

impl IoStream {
    pub fn as_str(self) -> &'static str {
        match self {
            IoStream::In => "in",
            IoStream::Out => "out",
            IoStream::Err => "err",
        }
    }
}

/// One line a backend process read or printed.
#[derive(Clone, Copy, Debug)]
pub struct IoLine<'a> {
    pub pid: Option<u32>,
    /// The program, as it was launched.
    pub program: &'a str,
    pub stream: IoStream,
    /// Without its line ending; at most [`MAX_LINE`] bytes.
    pub line: &'a str,
}

/// Where tapped lines go.
pub type IoSink = Arc<dyn Fn(&IoLine<'_>) + Send + Sync>;

static ON: AtomicBool = AtomicBool::new(false);
static SINK: RwLock<Option<IoSink>> = RwLock::new(None);

/// Sets (or, with `None`, clears) the sink every backend process's lines go
/// to from now on. One per process: the server's debug service sets it
/// while a tap asks for backend lines.
pub fn set_sink(sink: Option<IoSink>) {
    let on = sink.is_some();
    *SINK.write().unwrap_or_else(PoisonError::into_inner) = sink;
    ON.store(on, Ordering::Release);
}

/// Whether a sink is set.
pub fn on() -> bool {
    ON.load(Ordering::Acquire)
}

/// Hands `line` to the sink, if one is set.
pub fn emit(pid: Option<u32>, program: &str, stream: IoStream, line: &str) {
    if !on() {
        return;
    }
    let sink = SINK.read().unwrap_or_else(PoisonError::into_inner).clone();
    if let Some(sink) = sink {
        let line = cut(line.trim_end_matches(['\n', '\r']), MAX_LINE);
        sink(&IoLine {
            pid,
            program,
            stream,
            line,
        });
    }
}

/// Every line of `text`, each handed to the sink.
pub fn emit_text(pid: Option<u32>, program: &str, stream: IoStream, text: &str) {
    if !on() {
        return;
    }
    for line in text.lines().filter(|l| !l.is_empty()) {
        emit(pid, program, stream, line);
    }
}

fn cut(s: &str, max: usize) -> &str {
    let mut end = max.min(s.len());
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Splits what a stream reads into whole lines for the tap: a line that
/// comes in parts is handed over once it ends. A part past [`MAX_LINE`] is
/// handed over as it is, so a stream that never prints a newline cannot
/// grow this without limit.
#[derive(Default)]
pub struct LineSplit {
    partial: Vec<u8>,
}

impl LineSplit {
    /// Hands each line `bytes` ends to the sink. Nothing is kept while no
    /// sink is set.
    pub fn feed(&mut self, pid: Option<u32>, program: &str, stream: IoStream, bytes: &[u8]) {
        if !on() {
            self.partial.clear();
            return;
        }
        let mut rest = bytes;
        while let Some(at) = rest.iter().position(|b| *b == b'\n') {
            self.partial.extend_from_slice(&rest[..at]);
            self.flush(pid, program, stream);
            rest = &rest[at + 1..];
        }
        self.partial.extend_from_slice(rest);
        if self.partial.len() > MAX_LINE {
            self.flush(pid, program, stream);
        }
    }

    /// Hands over what is left (the stream ended without a newline).
    pub fn finish(&mut self, pid: Option<u32>, program: &str, stream: IoStream) {
        if !self.partial.is_empty() {
            self.flush(pid, program, stream);
        }
    }

    fn flush(&mut self, pid: Option<u32>, program: &str, stream: IoStream) {
        let line = String::from_utf8_lossy(&self.partial).into_owned();
        self.partial.clear();
        if !line.trim().is_empty() {
            emit(pid, program, stream, &line);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    /// One test sets the process-wide sink, so nothing else here races it;
    /// other tests' processes may emit too, so only this program's lines count.
    #[test]
    fn lines_reach_the_sink_whole_and_cut_and_none_while_it_is_off() {
        const PROGRAM: &str = "fake_io_tap_program";
        let got: Arc<Mutex<Vec<(IoStream, String)>>> = Arc::default();
        let keep = got.clone();
        let mut split = LineSplit::default();
        split.feed(Some(1), PROGRAM, IoStream::Out, b"before the sink\n");
        set_sink(Some(Arc::new(move |l: &IoLine<'_>| {
            if l.program == PROGRAM {
                keep.lock().unwrap().push((l.stream, l.line.to_string()));
            }
        })));
        split.feed(Some(1), PROGRAM, IoStream::Out, b"{\"type\":\"a\"}\n{\"ty");
        split.feed(Some(1), PROGRAM, IoStream::Out, b"pe\":\"b\"}\r\n\nlast");
        split.finish(Some(1), PROGRAM, IoStream::Out);
        emit(Some(1), PROGRAM, IoStream::In, &"x".repeat(2 * MAX_LINE));
        emit_text(Some(1), PROGRAM, IoStream::Err, "one\ntwo\n");
        set_sink(None);
        emit(Some(1), PROGRAM, IoStream::In, "after the sink");
        let got = got.lock().unwrap().clone();
        let lines: Vec<(IoStream, usize, &str)> = got
            .iter()
            .map(|(s, l)| (*s, l.len(), if l.len() > 20 { "long" } else { l.as_str() }))
            .collect();
        assert_eq!(
            lines,
            [
                (IoStream::Out, 12, "{\"type\":\"a\"}"),
                (IoStream::Out, 12, "{\"type\":\"b\"}"),
                (IoStream::Out, 4, "last"),
                (IoStream::In, MAX_LINE, "long"),
                (IoStream::Err, 3, "one"),
                (IoStream::Err, 3, "two"),
            ]
        );
        assert!(!on());
    }
}
