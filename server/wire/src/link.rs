//! Drives one connection: reads envelopes (acks and busies to the outbox,
//! data to the inbox), writes outbox sends and inbox replies, and fails a
//! connection whose peer stops answering (`ack_timeout`). Reading and
//! writing run concurrently, so a slow write never stops acks from being
//! read.
//!
//! Every inbound data envelope is bound to the authenticated peer
//! (Decision 12) and its grant reference, if any, is expanded to the token
//! presented earlier on this connection (Decision 13).

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, LazyLock};

use bytes::Bytes;
use h7_kernel::{Address, Envelope, Grant, Kind};
use tokio::sync::mpsc::{self, error::TrySendError};
use tokio::time::Instant;
use tracing::Instrument;

use crate::codec::busy_retry_after;
use crate::handshake::{HANDSHAKE_ADDR, Peer};
use crate::inbox::{Deliver, Inbox, Outcome};
use crate::outbox::Outbox;
use crate::transport::{EnvelopeRx, EnvelopeTx};
use crate::{Conn, WireConfig, WireError};

/// The feature a peer offers when it reads grant references (Decision 13).
pub const GRANT_REF_FEATURE: &str = "grant_ref.v1";

/// Part of `grant_ref.v1`: the most distinct tokens one connection indexes.
/// The reader always records up to this many, whatever its own config says;
/// the writer hands out at most `min(grant_refs, GRANT_REF_LIMIT)`. So two
/// nodes with different `grant_refs` still agree on every index.
pub const GRANT_REF_LIMIT: usize = 1024;

/// Part of `grant_ref.v1`: a token longer than this many bytes always
/// travels whole and takes no index, on both sides. It bounds what a reader
/// keeps per connection to `GRANT_REF_LIMIT * GRANT_REF_MAX_TOKEN` (16 MiB).
pub const GRANT_REF_MAX_TOKEN: usize = 16 * 1024;

/// The node of the reserved handshake address; nothing after the handshake
/// may be sent there.
static HANDSHAKE_NODE: LazyLock<Option<Address>> = LazyLock::new(|| {
    HANDSHAKE_ADDR
        .parse::<Address>()
        .ok()
        .map(|a| a.node_address())
});

/// Delivery state of one peer; outlives connections.
pub struct LinkState {
    pub outbox: Outbox,
    pub inbox: Inbox,
}

impl LinkState {
    pub fn new(cfg: &WireConfig) -> LinkState {
        LinkState {
            outbox: Outbox::new(cfg),
            inbox: Inbox::new(cfg),
        }
    }
}

/// Which way a tapped envelope went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TapDir {
    In,
    Out,
}

/// Sees every envelope read or written (Plan 11's live `h7 wire dump`).
pub type Tap = Arc<dyn Fn(TapDir, &Envelope) + Send + Sync>;

/// Who is on each end. `local`: this side's address (a node address on a
/// server, the client's own address in a client).
#[derive(Clone)]
pub struct LinkCtx {
    pub local: Address,
    pub peer: Peer,
    pub tap: Option<Tap>,
}

impl LinkCtx {
    /// A context with no tap.
    pub fn new(local: Address, peer: Peer) -> LinkCtx {
        LinkCtx {
            local,
            peer,
            tap: None,
        }
    }
}

/// How one connection ended.
#[derive(Debug)]
pub enum LinkEnd {
    /// `submit` closed and every envelope was acked; the sending half was closed.
    Drained,
    /// The peer closed the connection.
    PeerClosed,
    Failed(WireError),
}

/// Writer side of the grant-reference table of one connection.
#[derive(Default)]
struct GrantsOut {
    index: HashMap<Bytes, u64>,
}

impl GrantsOut {
    /// A token already written on this connection goes as its index; a new
    /// one goes whole and takes the next index while there is room. A token
    /// over `GRANT_REF_MAX_TOKEN` always goes whole.
    fn compress(&mut self, env: &mut Envelope, cap: usize) {
        let Grant::Token(token) = &env.grant else {
            return;
        };
        if token.len() > GRANT_REF_MAX_TOKEN {
            return;
        }
        match self.index.get(token).copied() {
            Some(r) => env.grant = Grant::Ref(r),
            None if self.index.len() < cap => {
                let r = u64::try_from(self.index.len()).unwrap_or(u64::MAX);
                self.index.insert(token.clone(), r);
            }
            None => {}
        }
    }
}

/// Reader side: the distinct tokens the peer wrote on this connection, in order.
#[derive(Default)]
struct GrantsIn {
    tokens: Vec<Bytes>,
    seen: HashSet<Bytes>,
}

impl GrantsIn {
    /// Records a new token (the same rule as [`GrantsOut::compress`]) or
    /// expands a reference. `refs`: whether the peer offered `grant_ref.v1`.
    fn expand(&mut self, env: &mut Envelope, refs: bool) -> Result<(), WireError> {
        match &env.grant {
            Grant::None => {}
            Grant::Token(t) => {
                // A peer without the feature never sends a reference, so
                // its tokens are not worth keeping.
                if refs
                    && t.len() <= GRANT_REF_MAX_TOKEN
                    && self.tokens.len() < GRANT_REF_LIMIT
                    && self.seen.insert(t.clone())
                {
                    self.tokens.push(t.clone());
                }
            }
            Grant::Ref(r) => {
                let r = *r;
                if !refs {
                    return Err(WireError::Protocol {
                        what: format!(
                            "grant reference {r} from a peer that did not offer {GRANT_REF_FEATURE}"
                        ),
                    });
                }
                let token = usize::try_from(r)
                    .ok()
                    .and_then(|i| self.tokens.get(i))
                    .cloned()
                    .ok_or_else(|| WireError::Protocol {
                        what: format!("grant reference {r} was never presented on this connection"),
                    })?;
                env.grant = Grant::Token(token);
            }
        }
        Ok(())
    }
}

/// Decision 12: the peer may only write what it speaks for, to this side,
/// at the negotiated version, and never to the handshake address.
fn check_inbound(env: &Envelope, ctx: &LinkCtx) -> Result<(), WireError> {
    let to_handshake = HANDSHAKE_NODE
        .as_ref()
        .is_none_or(|node| env.to.node_address() == *node);
    if to_handshake || !ctx.peer.speaks_for(&env.from) || !env.to.is_within(&ctx.local) {
        return Err(WireError::Spoofed {
            from: env.from.to_string(),
            to: env.to.to_string(),
        });
    }
    if env.ver != ctx.peer.ver {
        return Err(WireError::Protocol {
            what: format!(
                "envelope version {} on a version {} link",
                env.ver, ctx.peer.ver
            ),
        });
    }
    Ok(())
}

/// Runs one connection until it ends. Cancel safe: dropping the future
/// loses nothing, because every unacked envelope stays in `state.outbox`
/// and the next call resends it.
///
/// Envelopes on `submit` never carry `Grant::Ref` (a reference only means
/// something on one connection); one that does is sent without a grant.
///
/// Contract: hand each `Conn` to `run_link` once. After a call on a `Conn`
/// returned or was dropped, never run that `Conn` again: the next call
/// starts a fresh grant table while the peer's reader keeps its old one, so
/// a reference could name the wrong token. Use a new connection.
///
/// The liveness timer (`ack_timeout`) counts from when an envelope is
/// queued for writing, so a writer stalled behind a slow transport for that
/// long also fails the link (and the node reconnects). Waiting for room
/// to queue a reply is bounded by `ack_timeout` too: a peer that keeps
/// writing but never reads fills the control queue, and the link then
/// fails with `h7/wire_timeout` instead of stalling forever.
pub async fn run_link(
    conn: &mut Conn,
    state: &mut LinkState,
    submit: &mut mpsc::Receiver<Envelope>,
    deliver: &dyn Deliver,
    cfg: &WireConfig,
    ctx: &LinkCtx,
) -> LinkEnd {
    let span = tracing::debug_span!("link", peer = %ctx.peer.addr, transport = conn.info.transport);
    run_inner(conn, state, submit, deliver, cfg, ctx)
        .instrument(span)
        .await
}

async fn run_inner(
    conn: &mut Conn,
    state: &mut LinkState,
    submit: &mut mpsc::Receiver<Envelope>,
    deliver: &dyn Deliver,
    cfg: &WireConfig,
    ctx: &LinkCtx,
) -> LinkEnd {
    state.outbox.reset();
    let (control_tx, mut control_rx) = mpsc::channel::<Envelope>(cfg.control_buffer.max(1));
    let (data_tx, mut data_rx) = mpsc::channel::<Envelope>(cfg.conn_buffer.max(1));
    let refs = ctx
        .peer
        .features
        .contains(GRANT_REF_FEATURE)
        .then_some(cfg.grant_refs.min(GRANT_REF_LIMIT));
    let end = {
        let logic = drive(
            conn.rx.as_mut(),
            state,
            submit,
            deliver,
            cfg,
            ctx,
            &control_tx,
            &data_tx,
        );
        let writer = write_loop(
            conn.tx.as_mut(),
            &mut control_rx,
            &mut data_rx,
            refs,
            ctx.tap.as_ref(),
        );
        tokio::select! {
            end = logic => end,
            err = writer => LinkEnd::Failed(err),
        }
    };
    if matches!(end, LinkEnd::Drained) {
        while let Ok(reply) = control_rx.try_recv() {
            if let Some(tap) = &ctx.tap {
                tap(TapDir::Out, &reply);
            }
            if conn.tx.send(reply).await.is_err() {
                break;
            }
        }
        let _ = conn.tx.close().await;
    }
    end
}

/// An ack or busy from the peer: it must be at the negotiated version and
/// name the envelope it answers; anything else ends the link.
fn on_control(env: &Envelope, state: &mut LinkState, ctx: &LinkCtx) -> Result<(), WireError> {
    if env.ver != ctx.peer.ver {
        return Err(WireError::Protocol {
            what: format!(
                "{} version {} on a version {} link",
                env.kind.as_str(),
                env.ver,
                ctx.peer.ver
            ),
        });
    }
    let Some(id) = env.cause else {
        return Err(WireError::Protocol {
            what: format!("{} without a cause", env.kind.as_str()),
        });
    };
    if env.kind == Kind::Busy {
        let after = busy_retry_after(env).map_err(|e| WireError::Protocol {
            what: format!("malformed busy: {e}"),
        })?;
        state.outbox.on_busy(id, after, Instant::now());
    } else {
        state.outbox.on_ack(id);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn drive(
    rx: &mut dyn EnvelopeRx,
    state: &mut LinkState,
    submit: &mut mpsc::Receiver<Envelope>,
    deliver: &dyn Deliver,
    cfg: &WireConfig,
    ctx: &LinkCtx,
    control: &mpsc::Sender<Envelope>,
    data: &mpsc::Sender<Envelope>,
) -> LinkEnd {
    let mut backlog: VecDeque<Envelope> = VecDeque::new();
    let mut submit_open = true;
    let mut grants = GrantsIn::default();
    let peer_refs = ctx.peer.features.contains(GRANT_REF_FEATURE);
    let queue_cap = cfg.submit_buffer.max(1);
    loop {
        let now = Instant::now();
        let stale = state.outbox.oldest_unacked().map(|t| t + cfg.ack_timeout);
        if stale.is_some_and(|t| t <= now) {
            return LinkEnd::Failed(WireError::Timeout {
                after: cfg.ack_timeout,
                during: "waiting for an ack",
            });
        }
        backlog.extend(state.outbox.poll_send(now));
        while let Some(env) = backlog.pop_front() {
            match data.try_send(env) {
                Ok(()) => {}
                Err(TrySendError::Full(env)) => {
                    backlog.push_front(env);
                    break;
                }
                Err(TrySendError::Closed(_)) => return LinkEnd::Failed(WireError::Closed),
            }
        }
        if !submit_open && state.outbox.pending() == 0 && backlog.is_empty() {
            return LinkEnd::Drained;
        }
        // Again after `poll_send`: what it just sent starts the timer, and
        // an idle link must still wake when that timer runs out.
        let stale = state.outbox.oldest_unacked().map(|t| t + cfg.ack_timeout);
        let deadline = [state.outbox.next_deadline(), stale]
            .into_iter()
            .flatten()
            .min();
        let room = state.outbox.pending() < queue_cap;
        tokio::select! {
            got = rx.recv() => match got {
                Ok(Some(mut env)) => {
                    if let Some(tap) = &ctx.tap {
                        tap(TapDir::In, &env);
                    }
                    tracing::trace!(id = %env.id, cause = ?env.cause, kind = env.kind.as_str(), from = %env.from, "read");
                    match env.kind {
                        Kind::Ack | Kind::Busy => {
                            if let Err(e) = on_control(&env, state, ctx) {
                                return LinkEnd::Failed(e);
                            }
                        }
                        _ => {
                            let checked = check_inbound(&env, ctx)
                                .and_then(|()| grants.expand(&mut env, peer_refs));
                            if let Err(e) = checked {
                                return LinkEnd::Failed(e);
                            }
                            let (reply, outcome) = state.inbox.receive(env, deliver, Instant::now());
                            if outcome == Outcome::Overrun {
                                return LinkEnd::Failed(WireError::CreditExceeded);
                            }
                            // Bounded: when the writer falls behind, stop
                            // reading, but never for longer than `ack_timeout`.
                            match tokio::time::timeout(cfg.ack_timeout, control.send(reply)).await {
                                Ok(Ok(())) => {}
                                Ok(Err(_)) => return LinkEnd::Failed(WireError::Closed),
                                Err(_) => {
                                    return LinkEnd::Failed(WireError::Timeout {
                                        after: cfg.ack_timeout,
                                        during: "queueing a reply",
                                    });
                                }
                            }
                        }
                    }
                }
                Ok(None) => return LinkEnd::PeerClosed,
                Err(e) => return LinkEnd::Failed(e),
            },
            msg = submit.recv(), if submit_open && room => match msg {
                Some(mut env) => {
                    if matches!(env.grant, Grant::Ref(_)) {
                        tracing::error!(id = %env.id, "a submitted envelope held a grant reference; sending it without a grant");
                        env.grant = Grant::None;
                    }
                    state.outbox.push(env);
                }
                None => submit_open = false,
            },
            permit = data.reserve(), if !backlog.is_empty() => match permit {
                Ok(permit) => {
                    if let Some(env) = backlog.pop_front() {
                        permit.send(env);
                    }
                }
                Err(_) => return LinkEnd::Failed(WireError::Closed),
            },
            () = sleep_until(deadline) => {}
        }
    }
}

async fn write_loop(
    tx: &mut dyn EnvelopeTx,
    control: &mut mpsc::Receiver<Envelope>,
    data: &mut mpsc::Receiver<Envelope>,
    refs: Option<usize>,
    tap: Option<&Tap>,
) -> WireError {
    // The table lives exactly as long as this connection's writer.
    let mut grants = GrantsOut::default();
    loop {
        let mut env = tokio::select! {
            biased;
            Some(env) = control.recv() => env,
            Some(env) = data.recv() => env,
            else => return WireError::Closed,
        };
        if let Some(cap) = refs {
            grants.compress(&mut env, cap);
        }
        if let Some(tap) = tap {
            tap(TapDir::Out, &env);
        }
        if let Err(e) = tx.send(env).await {
            return e;
        }
    }
}

async fn sleep_until(deadline: Option<Instant>) {
    match deadline {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_handshake_node_parses() {
        assert!(HANDSHAKE_NODE.is_some());
    }

    #[test]
    fn the_reader_keeps_no_tokens_when_references_are_off() {
        let from: Address = "h7://o/a/thread/1".parse().unwrap();
        let to: Address = "h7://o/b/svc/files".parse().unwrap();
        let mut env = Envelope::new(Kind::Event, from, to, Bytes::new())
            .with_grant(Grant::Token(Bytes::from_static(b"biscuit")));
        let mut grants = GrantsIn::default();
        grants.expand(&mut env, false).unwrap();
        assert!(grants.tokens.is_empty() && grants.seen.is_empty());
        grants.expand(&mut env, true).unwrap();
        assert_eq!(grants.tokens.len(), 1);
    }
}
