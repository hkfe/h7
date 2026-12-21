//! Clipboard: copy, and with scope `read` read, through a window.
//!
//! The window does the work: H7 sends it `clipboard.copy` or
//! `clipboard.read` (capability `clipboard`) and waits for its
//! `clipboard.reply`. The window copies through the terminal (OSC 52) and
//! the system's clipboard, so a copy works over SSH too. A window that is
//! gone, lacks the capability or does not answer in time makes a copy
//! `false` and a read `nil`: never an error.
//!
//! Stand-in until Windows lands (M4.5): [`Windows`] is what the hub will
//! give, the focused window and a way to send one a message.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use h7_lua::error::H7Error;
use h7_protocol::ServerMessage;
use tokio::sync::oneshot;

use super::{Caller, SCOPE_DENIED, bad_argument, error};

/// The most text one copy takes, in bytes.
pub const MAX_COPY: usize = 1024 * 1024;
/// The most text a read hands back, in bytes; more is cut.
pub const MAX_READ: usize = 1024 * 1024;
/// How long a window has to answer.
pub const ANSWER_TIME: Duration = Duration::from_secs(5);

/// The open windows, as the hub knows them.
pub trait Windows: Send + Sync {
    /// The window the user last typed in, if any is open.
    fn focused(&self) -> Option<u64>;
    /// Sends `message` to window `win`. False if it is not open or was not
    /// granted capability `clipboard`.
    fn send(&self, win: u64, message: ServerMessage) -> bool;
}

/// What a window answered.
#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    pub ok: bool,
    pub text: Option<String>,
}

struct Waiting {
    window: u64,
    tx: oneshot::Sender<Reply>,
}

/// The requests sent and not yet answered, by `req`, for every host and
/// connection: a reply comes in on its window's connection.
fn waiting() -> &'static Mutex<HashMap<u64, Waiting>> {
    static WAITING: OnceLock<Mutex<HashMap<u64, Waiting>>> = OnceLock::new();
    WAITING.get_or_init(Mutex::default)
}

fn next_req() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// A window's `clipboard.reply`. False when `req` is not a request sent
/// to that window and still waiting: one window cannot answer for another.
pub fn answer(window: u64, req: u64, reply: Reply) -> bool {
    let mut waiting = waiting().lock().unwrap_or_else(|e| e.into_inner());
    match waiting.get(&req) {
        Some(w) if w.window == window => {}
        _ => return false,
    }
    let Some(w) = waiting.remove(&req) else {
        return false;
    };
    // The caller may have stopped waiting; the answer is then not needed.
    let _ = w.tx.send(reply);
    true
}

/// Drops request `req` when its caller stops waiting, answered or not.
struct Forget(u64);

impl Drop for Forget {
    fn drop(&mut self) {
        let mut waiting = waiting().lock().unwrap_or_else(|e| e.into_inner());
        waiting.remove(&self.0);
    }
}

/// The Clipboard host.
#[derive(Clone)]
pub struct ClipboardHost {
    windows: Arc<dyn Windows>,
    answer_time: Duration,
}

impl ClipboardHost {
    pub fn new(windows: Arc<dyn Windows>) -> ClipboardHost {
        ClipboardHost {
            windows,
            answer_time: ANSWER_TIME,
        }
    }

    /// The same host, waiting `time` for each answer.
    pub fn with_answer_time(mut self, time: Duration) -> ClipboardHost {
        self.answer_time = time;
        self
    }

    /// `Clipboard:Copy(text, win)`: true once window `win` (by default the
    /// focused one) copied `text`.
    pub async fn copy(
        &self,
        caller: &Caller,
        text: &str,
        win: Option<u64>,
    ) -> Result<bool, H7Error> {
        if text.len() > MAX_COPY {
            return Err(bad_argument(format!(
                "{} copied {} bytes; Clipboard:Copy takes at most {MAX_COPY}",
                caller.plugin,
                text.len()
            )));
        }
        let Some(win) = win.or_else(|| self.windows.focused()) else {
            return Ok(false);
        };
        let reply = self
            .ask(win, |req| ServerMessage::ClipboardCopy {
                req,
                text: text.to_string(),
            })
            .await;
        Ok(reply.is_some_and(|r| r.ok))
    }

    /// `Clipboard:Read(win)`: the text on the clipboard of window `win`,
    /// or `None` when it has none or cannot read it. Needs scope `read`,
    /// and only works while a key or command the user pressed in window
    /// `win` runs (`invoked_in`, the window it was pressed in): a plugin
    /// cannot read a clipboard on its own, nor another window's (maybe
    /// another machine's, over SSH).
    pub async fn read(
        &self,
        caller: &Caller,
        scope_read: bool,
        invoked_in: Option<u64>,
        win: u64,
    ) -> Result<Option<String>, H7Error> {
        if !scope_read {
            return Err(error(
                SCOPE_DENIED,
                format!(
                    "{} may not read the clipboard: add read to [services] clipboard in plugin.toml",
                    caller.plugin
                ),
            ));
        }
        let Some(invoked_in) = invoked_in else {
            return Err(error(
                SCOPE_DENIED,
                format!(
                    "{} may read the clipboard only while a key or command the user pressed runs",
                    caller.plugin
                ),
            ));
        };
        if invoked_in != win {
            return Err(error(
                SCOPE_DENIED,
                format!(
                    "{} may read only the clipboard of window {invoked_in}, where the user pressed the key, not window {win}'s",
                    caller.plugin
                ),
            ));
        }
        let reply = self
            .ask(win, |req| ServerMessage::ClipboardRead { req })
            .await;
        Ok(reply.filter(|r| r.ok).and_then(|r| r.text).map(|mut text| {
            cut(&mut text, MAX_READ);
            text
        }))
    }

    /// Sends window `win` the request `message(req)` and waits for its
    /// answer: `None` if it was not sent or not answered in time.
    async fn ask(&self, win: u64, message: impl FnOnce(u64) -> ServerMessage) -> Option<Reply> {
        let req = next_req();
        let (tx, rx) = oneshot::channel();
        {
            let mut waiting = waiting().lock().unwrap_or_else(|e| e.into_inner());
            waiting.insert(req, Waiting { window: win, tx });
        }
        let _forget = Forget(req);
        if !self.windows.send(win, message(req)) {
            return None;
        }
        tokio::time::timeout(self.answer_time, rx).await.ok()?.ok()
    }
}

/// `text` cut to at most `max` bytes, on a character boundary.
fn cut(text: &mut String, max: usize) {
    if text.len() <= max {
        return;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::services::BAD_ARGUMENT;

    /// Windows 1 and 2 are open; 2 has no `clipboard`. Window 1 answers
    /// what `answers` says, or nothing.
    struct Fake {
        focused: Option<u64>,
        answers: Option<Reply>,
        sent: Mutex<Vec<(u64, ServerMessage)>>,
    }

    impl Fake {
        fn new(focused: Option<u64>, answers: Option<Reply>) -> Arc<Fake> {
            Arc::new(Fake {
                focused,
                answers,
                sent: Mutex::default(),
            })
        }
    }

    impl Windows for Fake {
        fn focused(&self) -> Option<u64> {
            self.focused
        }

        fn send(&self, win: u64, message: ServerMessage) -> bool {
            if win != 1 {
                return false;
            }
            let req = match &message {
                ServerMessage::ClipboardCopy { req, .. } | ServerMessage::ClipboardRead { req } => {
                    *req
                }
                other => panic!("not a clipboard request: {other:?}"),
            };
            self.sent.lock().unwrap().push((win, message));
            if let Some(reply) = self.answers.clone() {
                // Answered on another thread, as a connection would.
                std::thread::spawn(move || assert!(answer(1, req, reply)));
            }
            true
        }
    }

    fn ok(text: Option<&str>) -> Option<Reply> {
        Some(Reply {
            ok: true,
            text: text.map(str::to_string),
        })
    }

    fn host(fake: &Arc<Fake>) -> ClipboardHost {
        ClipboardHost::new(fake.clone()).with_answer_time(Duration::from_millis(300))
    }

    #[tokio::test]
    async fn copy_goes_to_the_focused_window_and_waits_for_its_answer() {
        let fake = Fake::new(Some(1), ok(None));
        let copied = host(&fake).copy(&Caller::new("p"), "hi", None).await;
        assert!(copied.unwrap());
        let sent = fake.sent.lock().unwrap();
        assert!(
            matches!(&sent[..], [(1, ServerMessage::ClipboardCopy { text, .. })] if text == "hi"),
            "{sent:?}"
        );
    }

    #[tokio::test]
    async fn copy_is_false_without_a_window_that_can() {
        let caller = Caller::new("p");
        let none = Fake::new(None, ok(None));
        assert!(!host(&none).copy(&caller, "hi", None).await.unwrap());
        // Window 2 is open but was not granted `clipboard`.
        assert!(!host(&none).copy(&caller, "hi", Some(2)).await.unwrap());
        let refused = Fake::new(
            Some(1),
            Some(Reply {
                ok: false,
                text: None,
            }),
        );
        assert!(!host(&refused).copy(&caller, "hi", None).await.unwrap());
        // Silent: the answer time passes.
        let silent = Fake::new(Some(1), None);
        assert!(!host(&silent).copy(&caller, "hi", None).await.unwrap());
    }

    #[tokio::test]
    async fn copy_refuses_too_much_text() {
        let fake = Fake::new(Some(1), ok(None));
        let big = "x".repeat(MAX_COPY + 1);
        let err = host(&fake)
            .copy(&Caller::new("p"), &big, None)
            .await
            .unwrap_err();
        assert_eq!(err.code, BAD_ARGUMENT);
        assert!(fake.sent.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn read_needs_the_scope_and_a_user_invocation() {
        let fake = Fake::new(Some(1), ok(Some("pasted")));
        let host = host(&fake);
        let caller = Caller::new("p");
        let err = host.read(&caller, false, Some(1), 1).await.unwrap_err();
        assert_eq!(err.code, SCOPE_DENIED);
        assert!(
            err.message.contains("[services] clipboard"),
            "{}",
            err.message
        );
        let err = host.read(&caller, true, None, 1).await.unwrap_err();
        assert_eq!(err.code, SCOPE_DENIED);
        assert!(fake.sent.lock().unwrap().is_empty());
        let text = host.read(&caller, true, Some(1), 1).await.unwrap();
        assert_eq!(text.as_deref(), Some("pasted"));
    }

    #[tokio::test]
    async fn read_is_nil_when_the_window_cannot() {
        let caller = Caller::new("p");
        let refused = Fake::new(
            Some(1),
            Some(Reply {
                ok: false,
                text: Some("x".into()),
            }),
        );
        assert_eq!(
            host(&refused)
                .read(&caller, true, Some(1), 1)
                .await
                .unwrap(),
            None
        );
        let gone = Fake::new(Some(1), ok(Some("x")));
        assert_eq!(
            host(&gone).read(&caller, true, Some(2), 2).await.unwrap(),
            None
        );
    }

    #[tokio::test]
    async fn read_only_the_window_the_key_was_pressed_in() {
        let fake = Fake::new(Some(1), ok(Some("pasted")));
        let caller = Caller::new("p");
        // The key was pressed in window 2; window 1 is not asked.
        let err = host(&fake)
            .read(&caller, true, Some(2), 1)
            .await
            .unwrap_err();
        assert_eq!(err.code, SCOPE_DENIED);
        assert!(err.message.contains("window 2"), "{}", err.message);
        assert!(fake.sent.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn an_answer_after_the_answer_time_is_refused() {
        let silent = Fake::new(Some(1), None);
        let caller = Caller::new("p");
        let text = host(&silent).read(&caller, true, Some(1), 1).await.unwrap();
        assert_eq!(text, None);
        let req = match &silent.sent.lock().unwrap()[..] {
            [(1, ServerMessage::ClipboardRead { req })] => *req,
            sent => panic!("{sent:?}"),
        };
        let late = Reply {
            ok: true,
            text: Some("late".into()),
        };
        assert!(!answer(1, req, late), "the request was forgotten");
    }

    #[test]
    fn a_window_answers_only_its_own_requests_once() {
        let (tx, mut rx) = oneshot::channel();
        let req = next_req();
        waiting()
            .lock()
            .unwrap()
            .insert(req, Waiting { window: 7, tx });
        let reply = Reply {
            ok: true,
            text: None,
        };
        assert!(!answer(8, req, reply.clone()), "another window");
        assert!(answer(7, req, reply.clone()));
        assert!(!answer(7, req, reply.clone()), "twice");
        assert_eq!(rx.try_recv().unwrap(), reply);
        assert!(!answer(7, next_req(), reply), "never sent");
    }

    #[test]
    fn cut_keeps_whole_characters() {
        let mut text = "aé".to_string();
        cut(&mut text, 2);
        assert_eq!(text, "a");
        let mut short = "abc".to_string();
        cut(&mut short, 10);
        assert_eq!(short, "abc");
    }
}
