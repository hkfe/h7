//! The page's links to the H7 0.6 server. A page cannot open a pipe, so
//! the core opens it and passes ProtoWire envelopes both ways, each one
//! whole (the pipe's length-prefixed frames, sdk/ts/src/frame.ts). The page
//! runs `@h7/client` over them; the core keeps the client key, signs only
//! its link's own handshake, and gates what the page writes (`gate.rs`).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{SystemTime, UNIX_EPOCH};

use tokio::io::{AsyncReadExt, AsyncWriteExt, ReadHalf, WriteHalf};
use tokio::sync::mpsc;

use crate::wire::gate::{self, HANDSHAKE, Verdict};
use crate::wire::identity::Key;
use crate::wire::launch::Pipe;
use crate::wire::pb::{self, kind};

/// The largest envelope either side sends (sdk/ts wire config `maxFrame`).
pub const MAX_FRAME: u64 = 16 * 1024 * 1024;

/// What the handshake transcript starts with (sdk/ts/src/wire/handshake.ts).
const CONTEXT: &[u8] = b"h7 ProtoWire v1 handshake transcript";

/// Where a link's envelopes go in the page.
pub trait Page: Send + Sync + 'static {
    /// One envelope from the server, whole; false when the page is gone.
    fn frame(&self, envelope: &[u8]) -> bool;
    /// The link ended, once, not by the page's own close.
    fn closed(&self, error: Option<String>);
}

enum Out {
    Frame(Vec<u8>),
    End,
}

#[derive(Default)]
struct State {
    /// The handshake's first message of each side, as sent.
    hello: Option<Vec<u8>>,
    welcome: Option<Vec<u8>>,
    signed: bool,
    /// The handshake is over: the gate reads all that follows.
    linked: bool,
    /// Answers the core made to refused envelopes: the page's acks of them
    /// are not the server's business.
    ours: HashSet<Vec<u8>>,
    ended: bool,
}

struct Wire {
    node: String,
    key: Arc<Key>,
    out: mpsc::UnboundedSender<Out>,
    page: Box<dyn Page>,
    state: Mutex<State>,
}

impl Wire {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// An envelope from the server: the welcome is kept for the transcript.
    fn from_server(&self, bytes: &[u8]) -> bool {
        {
            let mut state = self.state();
            if !state.linked
                && state.welcome.is_none()
                && let Ok(env) = pb::envelope(bytes)
                && env.to == HANDSHAKE
            {
                state.welcome = Some(env.payload.to_vec());
            }
        }
        self.page.frame(bytes)
    }

    /// An envelope from the page: the handshake's pass; after it, the gate's.
    fn from_page(&self, bytes: Vec<u8>) -> Result<(), String> {
        let env = pb::envelope(&bytes)
            .map_err(|pb::Bad(why)| format!("the page sent an unreadable envelope: {why}"))?;
        let mut state = self.state();
        if !state.linked {
            if env.to != HANDSHAKE || !matches!(env.kind, kind::CALL | kind::EVENT) {
                return Err("the page wrote before its handshake was over".into());
            }
            if state.hello.is_none() {
                state.hello = Some(env.payload.to_vec());
            } else if state.signed {
                // The proof: the last message of the handshake.
                state.linked = true;
            }
            drop(state);
            let _ = self.out.send(Out::Frame(bytes));
            return Ok(());
        }
        if env.kind == kind::ACK && state.ours.remove(env.cause) {
            return Ok(());
        }
        match gate::check(&self.node, &env) {
            Verdict::Pass => {
                drop(state);
                let _ = self.out.send(Out::Frame(bytes));
            }
            Verdict::Refuse(why) => {
                let answers = refusal(&env, &why);
                for (id, _) in answers.iter().skip(1) {
                    state.ours.insert(id.to_vec());
                }
                drop(state);
                for (_, answer) in answers {
                    self.page.frame(&answer);
                }
            }
        }
        Ok(())
    }

    /// Signs this link's own handshake transcript, once, and nothing else.
    fn sign(&self, msg: &[u8]) -> Result<[u8; 64], String> {
        let mut state = self.state();
        if state.signed || state.linked {
            return Err("this link's handshake is signed already".into());
        }
        let (Some(hello), Some(welcome)) = (&state.hello, &state.welcome) else {
            return Err("nothing to sign yet: the handshake has not begun".into());
        };
        if msg != transcript(hello, welcome).as_slice() {
            return Err("that is not this link's handshake".into());
        }
        state.signed = true;
        Ok(self.key.sign(msg))
    }

    /// Ends the link once; true the first time.
    fn end(&self) -> bool {
        let mut state = self.state();
        if state.ended {
            return false;
        }
        state.ended = true;
        let _ = self.out.send(Out::End);
        true
    }
}

/// The dialer's transcript (`transcript("/dialer", hello, welcome)`).
pub fn transcript(hello: &[u8], welcome: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(CONTEXT.len() + 7 + 16 + hello.len() + welcome.len() + 32);
    out.extend_from_slice(CONTEXT);
    out.extend_from_slice(b"/dialer");
    out.extend_from_slice(&(hello.len() as u64).to_be_bytes());
    out.extend_from_slice(hello);
    out.extend_from_slice(&(welcome.len() as u64).to_be_bytes());
    out.extend_from_slice(welcome);
    out.extend_from_slice(&[0u8; 32]);
    out
}

/// A time-ordered message id, as the SDK makes them (UUIDv7).
fn new_id() -> [u8; 16] {
    let mut id = [0u8; 16];
    let _ = getrandom::fill(&mut id);
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or_default();
    let ms = u64::try_from(ms).unwrap_or(u64::MAX).to_be_bytes();
    id[..6].copy_from_slice(&ms[2..]);
    id[6] = (id[6] & 0x0f) | 0x70;
    id[8] = (id[8] & 0x3f) | 0x80;
    id
}

/// What the page is told of a refused envelope, as the server would tell
/// it: an ack (so the page does not send it again), then for a call its
/// failed reply, for a stream its failed close. Each with its id.
fn refusal(env: &pb::Envelope<'_>, why: &str) -> Vec<([u8; 16], Vec<u8>)> {
    let answer = |kind: u64, payload: &[u8]| {
        let id = new_id();
        let bytes = pb::encode(&pb::Out {
            ver: env.ver,
            kind,
            id: &id,
            from: env.to,
            to: env.from,
            cause: env.id,
            payload,
        });
        (id, bytes)
    };
    let mut out = vec![answer(kind::ACK, &[])];
    let said = format!("refused by the desktop app: {why}");
    match env.kind {
        kind::CALL => out.push(answer(kind::REPLY, &pb::reply_error("h7/denied", &said))),
        kind::STREAM_OPEN => out.push(answer(
            kind::STREAM_CLOSE,
            &pb::stream_close_error("h7/denied", &said),
        )),
        _ => {}
    }
    out
}

/// What `open` gives the page.
pub struct Opened {
    pub link: u32,
    /// `h7://<owner>/<node>`.
    pub node: String,
    /// The client key's public half, hex.
    pub key: String,
}

#[derive(Default)]
pub struct Relay {
    links: Mutex<HashMap<u32, Arc<Wire>>>,
    next: AtomicU32,
}

impl Relay {
    fn links(&self) -> MutexGuard<'_, HashMap<u32, Arc<Wire>>> {
        self.links.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn get(&self, link: u32) -> Option<Arc<Wire>> {
        self.links().get(&link).cloned()
    }

    /// Passes envelopes between `pipe` and `page` until either ends. Call it
    /// inside a Tokio runtime.
    pub fn add(
        self: &Arc<Self>,
        pipe: Pipe,
        node: String,
        key: Arc<Key>,
        page: impl Page,
    ) -> Opened {
        let link = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let (out, rx) = mpsc::unbounded_channel();
        let public = key.public_hex();
        let wire = Arc::new(Wire {
            node: node.clone(),
            key,
            out,
            page: Box::new(page),
            state: Mutex::new(State::default()),
        });
        self.links().insert(link, wire.clone());
        let (read, write) = tokio::io::split(pipe);
        tokio::spawn(write_loop(write, rx));
        tokio::spawn(read_loop(read, wire, Arc::downgrade(self), link));
        Opened {
            link,
            node,
            key: public,
        }
    }

    /// One envelope of the page's; a page that breaks the link's rules
    /// loses it.
    pub fn send(&self, link: u32, envelope: Vec<u8>) {
        let Some(wire) = self.get(link) else { return };
        if let Err(why) = wire.from_page(envelope) {
            self.links().remove(&link);
            if wire.end() {
                wire.page.closed(Some(why));
            }
        }
    }

    /// The signature of `link`'s handshake transcript.
    pub fn sign(&self, link: u32, msg: &[u8]) -> Result<[u8; 64], String> {
        let wire = self.get(link).ok_or("no such link")?;
        wire.sign(msg)
    }

    /// Ends a link the page is done with; it says nothing more.
    pub fn close(&self, link: u32) {
        if let Some(wire) = self.links().remove(&link) {
            wire.end();
        }
    }

    /// Ends every link: the page that had them is gone.
    pub fn close_all(&self) {
        let all: Vec<_> = self.links().drain().map(|(_, wire)| wire).collect();
        for wire in all {
            wire.end();
        }
    }
}

async fn write_loop(mut pipe: WriteHalf<Pipe>, mut rx: mpsc::UnboundedReceiver<Out>) {
    while let Some(out) = rx.recv().await {
        match out {
            Out::Frame(bytes) => {
                if pipe.write_all(&pb::frame(&bytes)).await.is_err() {
                    break;
                }
            }
            // An empty frame ends the link: a Windows pipe cannot half-close.
            Out::End => {
                let _ = pipe.write_all(&[0]).await;
                break;
            }
        }
    }
    let _ = pipe.shutdown().await;
}

async fn read_loop(mut pipe: ReadHalf<Pipe>, wire: Arc<Wire>, relay: Weak<Relay>, link: u32) {
    let why = read_frames(&mut pipe, &wire).await;
    if let Some(relay) = relay.upgrade() {
        relay.links().remove(&link);
    }
    if wire.end() {
        wire.page.closed(why);
    }
}

/// Reads frames until the link ends: `None` when the server ended it.
async fn read_frames(pipe: &mut ReadHalf<Pipe>, wire: &Wire) -> Option<String> {
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        loop {
            let (len, head) = match pb::frame_head(&buf) {
                Ok(Some(found)) => found,
                Ok(None) => break,
                Err(pb::Bad(why)) => return Some(format!("the server sent a bad frame: {why}")),
            };
            if len > MAX_FRAME {
                return Some(format!("the server sent a frame of {len} bytes"));
            }
            // At most MAX_FRAME, so it fits.
            let end = head + len as usize;
            if buf.len() < end {
                break;
            }
            if len == 0 {
                return None;
            }
            let body: Vec<u8> = buf.drain(..end).skip(head).collect();
            if !wire.from_server(&body) {
                return Some("the page is gone".into());
            }
        }
        match pipe.read(&mut chunk).await {
            Ok(0) => return None,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(e) => return Some(format!("the connection to h7-server failed: {e}")),
        }
        if wire.state().ended {
            return None;
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::wire::identity::ensure_key;

    #[derive(Default)]
    struct Seen {
        frames: Mutex<Vec<Vec<u8>>>,
        closed: Mutex<Vec<Option<String>>>,
    }

    struct TestPage(Arc<Seen>);

    impl Page for TestPage {
        fn frame(&self, envelope: &[u8]) -> bool {
            self.0.frames.lock().unwrap().push(envelope.to_vec());
            true
        }
        fn closed(&self, error: Option<String>) {
            self.0.closed.lock().unwrap().push(error);
        }
    }

    const NODE: &str = "h7://ann/box";

    fn env(kind: u64, id: u8, to: &str, cause: &[u8], payload: &[u8]) -> Vec<u8> {
        pb::encode(&pb::Out {
            ver: 1,
            kind,
            id: &[id; 16],
            from: "h7://ann/box/client/desktop",
            to,
            cause,
            payload,
        })
    }

    fn wire(temp: &std::path::Path) -> (Wire, mpsc::UnboundedReceiver<Out>, Arc<Seen>) {
        let (out, rx) = mpsc::unbounded_channel();
        let seen = Arc::new(Seen::default());
        let wire = Wire {
            node: NODE.into(),
            key: Arc::new(ensure_key(temp).unwrap()),
            out,
            page: Box::new(TestPage(seen.clone())),
            state: Mutex::new(State::default()),
        };
        (wire, rx, seen)
    }

    fn sent(rx: &mut mpsc::UnboundedReceiver<Out>) -> usize {
        let mut n = 0;
        while let Ok(Out::Frame(_)) = rx.try_recv() {
            n += 1;
        }
        n
    }

    /// Hello out, welcome in, signed, proof out: the link is up.
    fn handshake(wire: &Wire) {
        wire.from_page(env(kind::CALL, 1, HANDSHAKE, &[], b"hello"))
            .unwrap();
        wire.from_server(&env(kind::CALL, 2, HANDSHAKE, &[], b"welcome"));
        wire.sign(&transcript(b"hello", b"welcome")).unwrap();
        wire.from_page(env(kind::EVENT, 3, HANDSHAKE, &[], b"proof"))
            .unwrap();
    }

    #[test]
    fn only_this_links_transcript_is_signed_and_only_once() {
        let temp = tempfile::tempdir().unwrap();
        let (wire, _rx, _) = wire(temp.path());
        assert!(wire.sign(b"anything").is_err());
        wire.from_page(env(kind::CALL, 1, HANDSHAKE, &[], b"hello"))
            .unwrap();
        wire.from_server(&env(kind::CALL, 2, HANDSHAKE, &[], b"welcome"));
        assert!(wire.sign(b"anything").is_err());
        assert!(wire.sign(&transcript(b"hello", b"other")).is_err());
        assert!(wire.sign(&transcript(b"hello", b"welcome")).is_ok());
        assert!(wire.sign(&transcript(b"hello", b"welcome")).is_err());
    }

    #[test]
    fn nothing_but_the_handshake_passes_before_it_is_over() {
        let temp = tempfile::tempdir().unwrap();
        let (wire, _rx, _) = wire(temp.path());
        let early = env(kind::CALL, 1, &format!("{NODE}/svc/threads"), &[], b"");
        assert!(wire.from_page(early).is_err());
    }

    #[test]
    fn after_the_handshake_the_gate_decides() {
        let temp = tempfile::tempdir().unwrap();
        let (wire, mut rx, seen) = wire(temp.path());
        handshake(&wire);
        assert_eq!(sent(&mut rx), 2);
        // `list` at svc/threads: method = 1.
        let list = [&[0x0a, 4][..], b"list"].concat();
        wire.from_page(env(
            kind::CALL,
            4,
            &format!("{NODE}/svc/threads"),
            &[],
            &list,
        ))
        .unwrap();
        assert_eq!(sent(&mut rx), 1);
        let exec = [&[0x0a, 3][..], b"run"].concat();
        wire.from_page(env(kind::CALL, 5, &format!("{NODE}/svc/exec"), &[], &exec))
            .unwrap();
        assert_eq!(sent(&mut rx), 0);
        // The page hears an ack and a failed reply, both for its call.
        let frames = seen.frames.lock().unwrap().clone();
        let kinds: Vec<_> = frames
            .iter()
            .map(|f| pb::envelope(f).unwrap().kind)
            .collect();
        assert_eq!(&kinds[kinds.len() - 2..], &[kind::ACK, kind::REPLY]);
        let reply = pb::envelope(frames.last().unwrap()).unwrap();
        assert_eq!(reply.cause, &[5; 16]);
        // Its ack of that reply goes nowhere.
        let ack = env(kind::ACK, 6, &format!("{NODE}/svc/exec"), reply.id, &[]);
        wire.from_page(ack).unwrap();
        assert_eq!(sent(&mut rx), 0);
    }

    #[test]
    fn a_link_ends_once() {
        let temp = tempfile::tempdir().unwrap();
        let (wire, mut rx, _) = wire(temp.path());
        assert!(wire.end());
        assert!(!wire.end());
        assert!(matches!(rx.try_recv(), Ok(Out::End)));
    }
}
