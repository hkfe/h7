//! OS actions this window does for plugins (`os.request`). The window, not the server, runs in
//! the user's desktop session and owns the terminal: native notifications and clipboard on a
//! desktop, terminal escapes (OSC 52 / OSC 9) over SSH or without a desktop.
//!
//! The terminal backend does not write escapes itself: they go into an `EscapeQueue`, which the
//! draw loop empties to the terminal after a frame, so they never land inside one. They do not
//! move the cursor or print anything, so writing them between frames leaves the screen as drawn.

use std::fmt;
use std::io::Write;
use std::sync::{Arc, Mutex, PoisonError};

use h7_os::{Multiplexer, Notification, OsBackend, OsError, Session, TerminalOs};
use h7_protocol::os::{OsOp, OsResult, reason};

/// Bytes waiting to be written to the terminal between frames.
#[derive(Clone, Default)]
pub struct EscapeQueue(pub(super) Arc<Mutex<Vec<u8>>>);

impl EscapeQueue {
    /// Everything queued so far; the queue is empty afterwards.
    pub fn take(&self) -> Vec<u8> {
        std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

impl Write for EscapeQueue {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Tries each backend in turn while they answer `Unsupported`; any other answer is final.
pub struct FirstSupported(pub Vec<Arc<dyn OsBackend>>);

impl FirstSupported {
    fn first<T>(&self, call: impl Fn(&dyn OsBackend) -> Result<T, OsError>) -> Result<T, OsError> {
        let mut last = OsError::Unsupported("no backend".into());
        for backend in &self.0 {
            match call(backend.as_ref()) {
                Err(error @ OsError::Unsupported(_)) => last = error,
                other => return other,
            }
        }
        Err(last)
    }
}

impl OsBackend for FirstSupported {
    fn notify(&self, n: &Notification) -> Result<(), OsError> {
        self.first(|b| b.notify(n))
    }

    fn clipboard_get(&self) -> Result<String, OsError> {
        self.first(|b| b.clipboard_get())
    }

    fn clipboard_set(&self, text: &str) -> Result<(), OsError> {
        self.first(|b| b.clipboard_set(text))
    }
}

/// How this window does OS actions. Cloning shares the backend, the queue and the terminal.
#[derive(Clone)]
pub struct OsSide {
    pub backend: Arc<dyn OsBackend>,
    /// Filled by the terminal backend; emptied into `out` by the draw loop.
    pub escapes: EscapeQueue,
    /// The terminal (stdout); a buffer in tests.
    out: Arc<Mutex<Box<dyn Write + Send>>>,
}

impl fmt::Debug for OsSide {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OsSide").finish_non_exhaustive()
    }
}

impl OsSide {
    pub fn new(
        backend: Arc<dyn OsBackend>,
        escapes: EscapeQueue,
        out: Box<dyn Write + Send>,
    ) -> OsSide {
        OsSide {
            backend,
            escapes,
            out: Arc::new(Mutex::new(out)),
        }
    }

    /// Native first on a desktop, then the terminal; the terminal alone over SSH or headless.
    pub fn detect() -> OsSide {
        let escapes = EscapeQueue::default();
        let terminal: Arc<dyn OsBackend> =
            Arc::new(TerminalOs::new(escapes.clone(), Multiplexer::from_env()));
        let backend: Arc<dyn OsBackend> = match h7_os::session() {
            Session::Desktop => Arc::new(FirstSupported(vec![h7_os::native(), terminal])),
            Session::Ssh | Session::Headless => terminal,
        };
        OsSide::new(backend, escapes, Box::new(std::io::stdout()))
    }

    /// Writes what the terminal backend queued. Call it right after a frame is drawn, or when
    /// no frame is drawn. A terminal that cannot be written to fails like a frame that cannot
    /// be drawn. The request was answered `ok` already: an escape has no answer of its own, so
    /// `ok` means it was handed to the terminal, not that the terminal acted on it.
    pub fn flush_escapes(&self) -> std::io::Result<()> {
        let bytes = self.escapes.take();
        if bytes.is_empty() {
            return Ok(());
        }
        let mut out = self.out.lock().unwrap_or_else(PoisonError::into_inner);
        out.write_all(&bytes)?;
        out.flush()
    }
}

/// Does `op` on a blocking thread (native calls block; a notification on Windows takes a
/// moment), and gives the answer for `os.respond`.
pub async fn perform(backend: Arc<dyn OsBackend>, op: OsOp) -> OsResult {
    let done = tokio::task::spawn_blocking(move || match op {
        OsOp::Notify { title, body } => {
            backend.notify(&Notification { title, body }).map(|()| None)
        }
        OsOp::ClipboardGet => backend.clipboard_get().map(Some),
        OsOp::ClipboardSet { text } => backend.clipboard_set(&text).map(|()| None),
    })
    .await;
    match done {
        Ok(Ok(Some(text))) => OsResult::with_text(text),
        Ok(Ok(None)) => OsResult::done(),
        Ok(Err(error)) => OsResult::fail(error.reason()),
        Err(_) => OsResult::fail(reason::FAILED),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use h7_os::{FakeCall, FakeOs, Multiplexer, OsError, TerminalOs};
    use std::io::Write;

    #[tokio::test]
    async fn perform_maps_ops_and_errors() {
        let fake = Arc::new(FakeOs::new());
        fake.set_clipboard("hi");
        let backend: Arc<dyn OsBackend> = fake.clone();
        assert_eq!(
            perform(backend.clone(), OsOp::ClipboardGet).await,
            OsResult::with_text("hi".into())
        );
        let notify = OsOp::Notify {
            title: "T".into(),
            body: "B".into(),
        };
        assert_eq!(perform(backend.clone(), notify).await, OsResult::done());
        fake.fail_with(Some(OsError::Unsupported("x".into())));
        assert_eq!(
            perform(backend, OsOp::ClipboardSet { text: "y".into() }).await,
            OsResult::fail(reason::UNSUPPORTED)
        );
        assert_eq!(fake.calls().len(), 3);
        assert!(matches!(fake.calls()[1], FakeCall::Notify(_)));
    }

    #[test]
    fn the_first_backend_that_supports_a_call_does_it() {
        let native = Arc::new(FakeOs::new());
        native.fail_with(Some(OsError::Unsupported("no notify-send".into())));
        let queue = EscapeQueue::default();
        let terminal: Arc<dyn OsBackend> =
            Arc::new(TerminalOs::new(queue.clone(), Multiplexer::None));
        let chain = FirstSupported(vec![native.clone() as Arc<dyn OsBackend>, terminal]);
        chain
            .notify(&Notification {
                title: "T".into(),
                body: "B".into(),
            })
            .unwrap();
        assert_eq!(queue.take(), b"\x1b]9;T: B\x07");
        assert!(queue.take().is_empty(), "taken once");
        // A failure that is not "unsupported" stops the chain.
        native.fail_with(Some(OsError::Failed("broken".into())));
        assert_eq!(chain.clipboard_set("x").unwrap_err().reason(), "failed");
        assert!(queue.take().is_empty());
    }

    #[test]
    fn the_queue_is_a_writer_and_flushes_to_the_terminal() {
        let mut queue = EscapeQueue::default();
        queue.write_all(b"ab").unwrap();
        queue.write_all(b"c").unwrap();
        let terminal = EscapeQueue::default();
        let side = OsSide::new(
            Arc::new(FakeOs::new()),
            queue.clone(),
            Box::new(terminal.clone()),
        );
        side.flush_escapes().unwrap();
        assert_eq!(terminal.take(), b"abc");
        assert!(queue.take().is_empty());
    }
}
