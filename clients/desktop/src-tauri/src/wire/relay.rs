//! The page's links to h7-server. A page cannot open a pipe, so
//! the core opens it and passes ProtoWire envelopes both ways, each one
//! whole (the pipe's length-prefixed frames, sdk/ts/src/frame.ts). The page
//! runs `@h7/client` over them; the core keeps the client key, signs only
//! its link's own handshake, and gates what the page writes (`gate.rs`).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use tokio::io::{AsyncReadExt, AsyncWriteExt, ReadHalf, WriteHalf};
use tokio::sync::mpsc;

use ed25519_dalek::{Signature, VerifyingKey};

use crate::dialogs::{self, Answer, Asker, Nobody, Question};
use crate::wire::gate::{self, HANDSHAKE, Seen, Verdict};
use crate::wire::identity::Key;
use crate::wire::lasting::{self, Said};
use crate::wire::launch::Pipe;
use crate::wire::pb::{self, Target, kind};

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
    /// The server's proof: its signature of the handshake.
    proof: Option<Vec<u8>>,
    signed: bool,
    /// The handshake is over: the gate reads all that follows.
    linked: bool,
    /// Answers the core made to refused envelopes: the page's acks of them
    /// are not the server's business.
    ours: HashSet<Vec<u8>>,
    /// Envelopes the core acked itself while they waited for the user's
    /// yes, then passed on: a busy of the server's for one is the core's to
    /// answer, as the page has forgotten it.
    passed: HashSet<Vec<u8>>,
    /// What the gate keeps of the link.
    seen: Seen,
    ended: bool,
}

struct Wire {
    node: String,
    /// The node's own key, as the home's keyring knows it: the server must
    /// prove it holds it before this app signs anything.
    node_key: [u8; 32],
    key: Arc<Key>,
    /// The system's dialogs, for what waits for the user's yes.
    asker: Asker,
    out: mpsc::UnboundedSender<Out>,
    page: Box<dyn Page>,
    state: Mutex<State>,
}

impl Wire {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// An envelope from the server: its welcome and proof are kept, to
    /// check before the core signs; after the handshake, what it puts in
    /// front of the user.
    fn on_server(&self, bytes: &[u8]) -> bool {
        if let Ok(env) = pb::envelope(bytes) {
            let mut state = self.state();
            if state.linked {
                for thread in state.seen.asks.heard(&env, Instant::now()) {
                    state.seen.said.forget(&thread);
                }
                let passed =
                    matches!(env.kind, kind::ACK | kind::BUSY) && state.passed.remove(env.cause);
                if passed && env.kind == kind::BUSY {
                    // The call's failed reply, as from where it went.
                    let id = new_id();
                    let reply = pb::encode(&pb::Out {
                        ver: env.ver,
                        kind: kind::REPLY,
                        id: &id,
                        from: env.from,
                        to: env.to,
                        cause: env.cause,
                        payload: &denied("h7-server was busy: answer again"),
                    });
                    state.ours.insert(id.to_vec());
                    drop(state);
                    return self.page.frame(&reply);
                }
            } else if env.to == HANDSHAKE {
                if state.welcome.is_none() {
                    state.welcome = Some(env.payload.to_vec());
                } else if state.proof.is_none() {
                    state.proof = Some(env.payload.to_vec());
                }
            }
        }
        self.page.frame(bytes)
    }

    /// An envelope from the page: the handshake's pass; after it, the gate's.
    fn on_page(self: &Arc<Self>, bytes: Vec<u8>) -> Result<(), String> {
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
        let verdict = gate::check(&self.node, &env, &state.seen, Instant::now());
        let (code, said) = match verdict {
            Verdict::Pass => {
                if let Some(thread) = gate::follows(&self.node, &env) {
                    state.seen.threads.insert(thread);
                }
                drop(state);
                let _ = self.out.send(Out::Frame(bytes));
                return Ok(());
            }
            Verdict::Confirm(question) if env.kind == kind::CALL => {
                // Acked now: the dialog may be up longer than the page
                // waits for an ack.
                let (_, ack) = answer_to(&env, kind::ACK, &[]);
                drop(state);
                self.page.frame(&ack);
                self.ask(bytes, question);
                return Ok(());
            }
            Verdict::Refuse(why) => ("h7/denied", format!("refused by the desktop app: {why}")),
            Verdict::Confirm(_) => (
                "h7/denied",
                "refused by the desktop app: it asks only about calls".into(),
            ),
            Verdict::Fail(code, message) => (code, message),
        };
        let answers = refusal(&env, code, &said);
        for (id, _) in answers.iter().skip(1) {
            state.ours.insert(id.to_vec());
        }
        drop(state);
        for (_, answer) in answers {
            self.page.frame(&answer);
        }
        Ok(())
    }

    /// Asks the user about the page's call `bytes`, acked already; it goes on
    /// after a yes.
    fn ask(self: &Arc<Self>, bytes: Vec<u8>, question: Question) {
        let mut turn = match self.asker.turn() {
            Ok(turn) => turn,
            Err(why) => return self.held(&bytes, Err(why)),
        };
        let answer = self.asker.confirm(question.clone());
        let wire = self.clone();
        tauri::async_runtime::spawn(async move {
            // The box stays up if the link ends: only its answer frees the
            // next one.
            let said = dialogs::said(&mut turn, answer.await.unwrap_or(Answer::No));
            drop(turn);
            wire.held(&bytes, said.map(|()| question).map_err(String::from));
        });
    }

    /// What became of a call that waited for the user's yes to a question.
    /// A yes is checked again: the ask may be gone by now, or another.
    fn held(&self, bytes: &[u8], said: Result<Question, String>) {
        let Ok(env) = pb::envelope(bytes) else { return };
        let mut state = self.state();
        if state.ended {
            return;
        }
        let checked =
            said.and_then(
                |yes| match gate::check(&self.node, &env, &state.seen, Instant::now()) {
                    Verdict::Pass => Ok(()),
                    Verdict::Confirm(asked) if lasting::holds(&yes.about, &asked.about) => Ok(()),
                    Verdict::Confirm(_) => Err("what the user said yes to has changed".into()),
                    Verdict::Refuse(why) | Verdict::Fail(_, why) => Err(why),
                },
            );
        match checked {
            Ok(()) => {
                // The first words to a thread without approvals: the next
                // ones are not asked about.
                if matches!(pb::target(env.payload), Ok(Target::Method(m)) if gate::WORDS.contains(&m))
                {
                    state.seen.said.allow_writes(env.to);
                }
                state.passed.insert(env.id.to_vec());
                drop(state);
                let _ = self.out.send(Out::Frame(bytes.to_vec()));
            }
            Err(why) => {
                let said = format!("refused by the desktop app: {why}");
                let (id, reply) = answer_to(&env, kind::REPLY, &denied(&said));
                state.ours.insert(id.to_vec());
                drop(state);
                self.page.frame(&reply);
            }
        }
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
        if msg != transcript(DIALER, hello, welcome).as_slice() {
            return Err("that is not this link's handshake".into());
        }
        self.server_is_ours(hello, welcome, state.proof.as_deref())?;
        state.signed = true;
        Ok(self.key.sign(msg))
    }

    /// The server is this home's node: its welcome names the node and the
    /// node's key from the keyring, and its proof is that key's signature of
    /// the handshake. Another program that took the pipe's name first (on
    /// Windows, another account can) gets nothing signed.
    fn server_is_ours(
        &self,
        hello: &[u8],
        welcome: &[u8],
        proof: Option<&[u8]>,
    ) -> Result<(), String> {
        let not_ours = |why: &str| format!("the server is not this home's H7 node: {why}");
        let (key, node) = match pb::handshake(welcome) {
            Ok(pb::Handshake::Welcome { key, node }) => (key, node),
            _ => return Err(not_ours("its welcome cannot be read")),
        };
        if node != self.node {
            return Err(not_ours(&format!("it says it is {node}")));
        }
        if key != self.node_key.as_slice() {
            return Err(not_ours(
                "its key is not the node's key in identity/known.toml",
            ));
        }
        let proof = match proof.map(pb::handshake) {
            Some(Ok(pb::Handshake::Proof(proof))) => proof,
            _ => return Err(not_ours("it sent no proof")),
        };
        let signature =
            Signature::from_slice(proof).map_err(|_| not_ours("its proof is not a signature"))?;
        let public = VerifyingKey::from_bytes(&self.node_key)
            .map_err(|_| not_ours("the node's key is not a key"))?;
        public
            .verify_strict(&transcript(ACCEPTOR, hello, welcome), &signature)
            .map_err(|_| not_ours("its proof does not verify"))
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

/// The two sides of a handshake, as the transcript names them.
pub const DIALER: &str = "/dialer";
pub const ACCEPTOR: &str = "/acceptor";

/// A side's transcript (handshake.ts `transcript(role, hello, welcome)`).
pub fn transcript(role: &str, hello: &[u8], welcome: &[u8]) -> Vec<u8> {
    let mut out =
        Vec::with_capacity(CONTEXT.len() + role.len() + 16 + hello.len() + welcome.len() + 32);
    out.extend_from_slice(CONTEXT);
    out.extend_from_slice(role.as_bytes());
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

/// An envelope of `kind` that answers `env`, as from where it went, with
/// its id.
fn answer_to(env: &pb::Envelope<'_>, kind: u64, payload: &[u8]) -> ([u8; 16], Vec<u8>) {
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
}

/// A failed reply's payload, refused as the server refuses.
fn denied(why: &str) -> Vec<u8> {
    pb::reply_error("h7/denied", why)
}

/// What the page is told of a refused envelope, as the server would tell
/// it: an ack (so the page does not send it again), then for a call its
/// failed reply, for a stream its failed close. Each with its id.
fn refusal(env: &pb::Envelope<'_>, code: &str, said: &str) -> Vec<([u8; 16], Vec<u8>)> {
    let answer = |kind: u64, payload: &[u8]| answer_to(env, kind, payload);
    let mut out = vec![answer(kind::ACK, &[])];
    match env.kind {
        kind::CALL => out.push(answer(kind::REPLY, &pb::reply_error(code, said))),
        kind::STREAM_OPEN => out.push(answer(
            kind::STREAM_CLOSE,
            &pb::stream_close_error(code, said),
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

pub struct Relay {
    links: Mutex<HashMap<u32, Arc<Wire>>>,
    next: AtomicU32,
    /// The system's dialogs, shared with the folder picker: one at a time.
    asker: Asker,
    /// What the user said yes to, on every link.
    said: Arc<Said>,
}

impl Default for Relay {
    /// Shows no dialog: what would be asked is a no.
    fn default() -> Relay {
        Relay::new(Asker::new(Arc::new(Nobody)))
    }
}

impl Relay {
    pub fn new(asker: Asker) -> Relay {
        Relay {
            links: Mutex::default(),
            next: AtomicU32::default(),
            asker,
            said: Arc::default(),
        }
    }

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
        node_key: [u8; 32],
        key: Arc<Key>,
        page: impl Page,
    ) -> Opened {
        let link = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let (out, rx) = mpsc::unbounded_channel();
        let public = key.public_hex();
        let seen = Seen {
            said: self.said.clone(),
            ..Seen::default()
        };
        let wire = Arc::new(Wire {
            node: node.clone(),
            node_key,
            key,
            asker: self.asker.clone(),
            out,
            page: Box::new(page),
            state: Mutex::new(State {
                seen,
                ..State::default()
            }),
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
        let done = if envelope.len() as u64 > MAX_FRAME {
            Err(format!(
                "the page sent an envelope of {} bytes",
                envelope.len()
            ))
        } else {
            wire.on_page(envelope)
        };
        if let Err(why) = done {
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
            if !wire.on_server(&body) {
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
    use crate::dialogs::GUARD;
    use crate::dialogs::fake::Shown;
    use crate::wire::identity::ensure_key;
    use crate::wire::pb::put_bytes;
    use ed25519_dalek::{Signer, SigningKey};

    #[derive(Default)]
    struct Heard {
        frames: Mutex<Vec<Vec<u8>>>,
        closed: Mutex<Vec<Option<String>>>,
    }

    struct TestPage(Arc<Heard>);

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

    /// The node's key: the server's in these tests.
    fn server() -> SigningKey {
        SigningKey::from_bytes(&[3; 32])
    }

    /// A handshake message (`HandshakeMsg`) with field `n` set to `inner`.
    fn msg(n: u64, inner: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        put_bytes(&mut out, n, inner);
        out
    }

    /// The server's Welcome, with `key` and `node`.
    fn welcome_of(key: &[u8], node: &str) -> Vec<u8> {
        let mut w = Vec::new();
        put_bytes(&mut w, 2, key);
        put_bytes(&mut w, 6, node.as_bytes());
        msg(2, &w)
    }

    fn welcome() -> Vec<u8> {
        welcome_of(&server().verifying_key().to_bytes(), NODE)
    }

    /// The acceptor's Proof of `hello` and `welcome`, signed by `by`.
    fn proof(by: &SigningKey, hello: &[u8], welcome: &[u8]) -> Vec<u8> {
        let sig = by.sign(&transcript(ACCEPTOR, hello, welcome)).to_bytes();
        msg(3, &msg(1, &sig))
    }

    fn wire(temp: &std::path::Path) -> (Arc<Wire>, mpsc::UnboundedReceiver<Out>, Arc<Heard>) {
        wire_asking(temp, Asker::new(Arc::new(Nobody)))
    }

    fn wire_asking(
        temp: &std::path::Path,
        asker: Asker,
    ) -> (Arc<Wire>, mpsc::UnboundedReceiver<Out>, Arc<Heard>) {
        let (out, rx) = mpsc::unbounded_channel();
        let seen = Arc::new(Heard::default());
        let wire = Arc::new(Wire {
            node: NODE.into(),
            node_key: server().verifying_key().to_bytes(),
            key: Arc::new(ensure_key(temp).unwrap()),
            asker,
            out,
            page: Box::new(TestPage(seen.clone())),
            state: Mutex::new(State::default()),
        });
        (wire, rx, seen)
    }

    fn sent(rx: &mut mpsc::UnboundedReceiver<Out>) -> usize {
        let mut n = 0;
        while let Ok(Out::Frame(_)) = rx.try_recv() {
            n += 1;
        }
        n
    }

    /// Hello out, welcome and proof in, signed, proof out: the link is up.
    fn handshake(wire: &Arc<Wire>) {
        wire.on_page(env(kind::CALL, 1, HANDSHAKE, &[], b"hello"))
            .unwrap();
        let welcome = welcome();
        wire.on_server(&env(kind::CALL, 2, HANDSHAKE, &[], &welcome));
        let proof = proof(&server(), b"hello", &welcome);
        wire.on_server(&env(kind::EVENT, 8, HANDSHAKE, &[], &proof));
        wire.sign(&transcript(DIALER, b"hello", &welcome)).unwrap();
        wire.on_page(env(kind::EVENT, 3, HANDSHAKE, &[], b"proof"))
            .unwrap();
    }

    #[test]
    fn only_this_links_transcript_is_signed_and_only_once() {
        let temp = tempfile::tempdir().unwrap();
        let (wire, _rx, _) = wire(temp.path());
        assert!(wire.sign(b"anything").is_err());
        wire.on_page(env(kind::CALL, 1, HANDSHAKE, &[], b"hello"))
            .unwrap();
        let welcome = welcome();
        wire.on_server(&env(kind::CALL, 2, HANDSHAKE, &[], &welcome));
        let proof = proof(&server(), b"hello", &welcome);
        wire.on_server(&env(kind::EVENT, 8, HANDSHAKE, &[], &proof));
        assert!(wire.sign(b"anything").is_err());
        assert!(wire.sign(&transcript(DIALER, b"hello", b"other")).is_err());
        assert!(wire.sign(&transcript(DIALER, b"hello", &welcome)).is_ok());
        assert!(wire.sign(&transcript(DIALER, b"hello", &welcome)).is_err());
    }

    /// Signs after `welcome` and `proof` came, or says why not.
    fn signed_after(welcome: &[u8], proof: Option<Vec<u8>>) -> Result<[u8; 64], String> {
        let temp = tempfile::tempdir().unwrap();
        let (wire, _rx, _) = wire(temp.path());
        wire.on_page(env(kind::CALL, 1, HANDSHAKE, &[], b"hello"))
            .unwrap();
        wire.on_server(&env(kind::CALL, 2, HANDSHAKE, &[], welcome));
        if let Some(proof) = proof {
            wire.on_server(&env(kind::EVENT, 8, HANDSHAKE, &[], &proof));
        }
        wire.sign(&transcript(DIALER, b"hello", welcome))
    }

    #[test]
    fn nothing_is_signed_for_a_server_that_is_not_this_homes_node() {
        let ours = welcome();
        assert!(signed_after(&ours, Some(proof(&server(), b"hello", &ours))).is_ok());
        // No proof yet, or one by another key.
        assert!(signed_after(&ours, None).is_err());
        let stranger = SigningKey::from_bytes(&[4; 32]);
        assert!(signed_after(&ours, Some(proof(&stranger, b"hello", &ours))).is_err());
        // Another key, even one that proves itself.
        let theirs = welcome_of(&stranger.verifying_key().to_bytes(), NODE);
        let err = signed_after(&theirs, Some(proof(&stranger, b"hello", &theirs))).unwrap_err();
        assert!(err.contains("known.toml"), "{err}");
        // The node's key, but another node's name.
        let elsewhere = welcome_of(&server().verifying_key().to_bytes(), "h7://ann/other");
        let proved = proof(&server(), b"hello", &elsewhere);
        assert!(signed_after(&elsewhere, Some(proved)).is_err());
    }

    #[test]
    fn nothing_but_the_handshake_passes_before_it_is_over() {
        let temp = tempfile::tempdir().unwrap();
        let (wire, _rx, _) = wire(temp.path());
        let early = env(kind::CALL, 1, &format!("{NODE}/svc/threads"), &[], b"");
        assert!(wire.on_page(early).is_err());
    }

    #[test]
    fn after_the_handshake_the_gate_decides() {
        let temp = tempfile::tempdir().unwrap();
        let (wire, mut rx, seen) = wire(temp.path());
        handshake(&wire);
        assert_eq!(sent(&mut rx), 2);
        // `list` at svc/threads: method = 1.
        let list = [&[0x0a, 4][..], b"list"].concat();
        wire.on_page(env(
            kind::CALL,
            4,
            &format!("{NODE}/svc/threads"),
            &[],
            &list,
        ))
        .unwrap();
        assert_eq!(sent(&mut rx), 1);
        let exec = [&[0x0a, 3][..], b"run"].concat();
        wire.on_page(env(kind::CALL, 5, &format!("{NODE}/svc/exec"), &[], &exec))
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
        wire.on_page(ack).unwrap();
        assert_eq!(sent(&mut rx), 0);
    }

    #[test]
    fn an_answer_waits_for_what_the_server_put_up_a_second_ago() {
        let temp = tempfile::tempdir().unwrap();
        let (wire, mut rx, _) = wire(temp.path());
        handshake(&wire);
        assert_eq!(sent(&mut rx), 2);
        let thread = format!("{NODE}/thread/7");
        let mut args = Vec::new();
        put_bytes(&mut args, 1, b"r1");
        put_bytes(&mut args, 2, b"allow");
        let mut approve = Vec::new();
        put_bytes(&mut approve, 1, b"approve");
        put_bytes(&mut approve, 2, &args);
        let up = crate::wire::asks::tests::log(&thread, &[("thread.approval_needed", "r1")], false);
        assert!(wire.on_server(&up));
        // At once: too soon.
        wire.on_page(env(kind::CALL, 4, &thread, &[], &approve))
            .unwrap();
        assert_eq!(sent(&mut rx), 0);
    }

    /// A call of `method` to `to` with string arguments by number.
    fn call_of(method: &str, args: &[(u64, &str)]) -> Vec<u8> {
        let mut request = Vec::new();
        for (n, v) in args {
            put_bytes(&mut request, *n, v.as_bytes());
        }
        let mut call = Vec::new();
        put_bytes(&mut call, 1, method.as_bytes());
        put_bytes(&mut call, 2, &request);
        call
    }

    #[tokio::test]
    async fn the_first_words_to_a_thread_without_approvals_wait_for_a_yes() {
        let temp = tempfile::tempdir().unwrap();
        let (dialogs, mut shown) = crate::dialogs::fake::fake();
        let (wire, mut rx, heard) = wire_asking(temp.path(), Asker::new(Arc::new(dialogs)));
        handshake(&wire);
        assert_eq!(sent(&mut rx), 2);
        let thread = format!("{NODE}/thread/7");
        let created = [(4, "/w"), (10, "bypassPermissions")];
        let up = crate::wire::asks::tests::entry(&thread, "thread.created", &created);
        assert!(wire.on_server(&up));
        let send = call_of("send", &[(1, "hi")]);
        wire.on_page(env(kind::CALL, 4, &thread, &[], &send))
            .unwrap();
        // Acked by the core, and held.
        assert_eq!(sent(&mut rx), 0);
        let last = heard.frames.lock().unwrap().last().cloned().unwrap();
        assert_eq!(pb::envelope(&last).unwrap().kind, kind::ACK);
        let Some(Shown::Confirm(question, tell)) = shown.recv().await else {
            panic!("no dialog")
        };
        assert_eq!(question.title, "Write to a thread without approvals?");
        tell.send(Answer::Yes(GUARD)).unwrap();
        assert!(matches!(rx.recv().await, Some(Out::Frame(_))));
        // The next words are not asked about.
        wire.on_page(env(kind::CALL, 5, &thread, &[], &send))
            .unwrap();
        assert_eq!(sent(&mut rx), 1);
        // A no is the page's refusal.
        let other = format!("{NODE}/thread/8");
        let up = crate::wire::asks::tests::entry(&other, "thread.created", &created);
        assert!(wire.on_server(&up));
        wire.on_page(env(kind::CALL, 6, &other, &[], &send))
            .unwrap();
        let Some(Shown::Confirm(_, tell)) = shown.recv().await else {
            panic!("no dialog")
        };
        tell.send(Answer::No).unwrap();
        // Only the core's reply comes, never the call.
        let refused = loop {
            let last = heard.frames.lock().unwrap().last().cloned().unwrap();
            let env = pb::envelope(&last).unwrap();
            if env.kind == kind::REPLY {
                break env.cause.to_vec();
            }
            tokio::task::yield_now().await;
        };
        assert_eq!(refused, vec![6; 16]);
        assert_eq!(sent(&mut rx), 0);
    }

    /// Two links whose dialogs are the same user's, each with a thread
    /// without approvals.
    #[tokio::test]
    async fn one_box_shows_whatever_the_link_and_its_yes_is_for_one_call() {
        let (one, two) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (dialogs, mut shown) = crate::dialogs::fake::fake();
        let asker = Asker::new(Arc::new(dialogs));
        let (first, mut rx, _) = wire_asking(one.path(), asker.clone());
        let (second, mut other, heard) = wire_asking(two.path(), asker);
        let thread = format!("{NODE}/thread/7");
        let created = [(4, "/w"), (10, "bypassPermissions")];
        let send = |id| env(kind::CALL, id, &thread, &[], &call_of("send", &[(1, "hi")]));
        for wire in [&first, &second] {
            handshake(wire);
            let up = crate::wire::asks::tests::entry(&thread, "thread.created", &created);
            assert!(wire.on_server(&up));
        }
        assert_eq!((sent(&mut rx), sent(&mut other)), (2, 2));
        first.on_page(send(4)).unwrap();
        let Some(Shown::Confirm(_, tell)) = shown.recv().await else {
            panic!("no dialog")
        };
        // The other link's call is answered at once, with no box.
        second.on_page(send(5)).unwrap();
        let last = heard.frames.lock().unwrap().last().cloned().unwrap();
        let last = pb::envelope(&last).unwrap();
        assert_eq!((last.kind, last.cause), (kind::REPLY, &[5; 16][..]));
        assert!(shown.try_recv().is_err());

        // The link ends while its box is up: the yes sends nothing.
        assert!(first.end());
        tell.send(Answer::Yes(GUARD)).unwrap();
        while second.asker.turn().is_err() {
            tokio::task::yield_now().await;
        }
        assert!(matches!(rx.recv().await, Some(Out::End)));
        assert_eq!((sent(&mut rx), sent(&mut other)), (0, 0));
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
