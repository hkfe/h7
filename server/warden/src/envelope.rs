//! Envelopes through the Warden: the per-kind rules, the `Checked` token
//! only this crate can build, and the gate the router calls on every
//! envelope (the kernel names no Warden type: spec 15).
//!
//! | Kind | Rule |
//! |---|---|
//! | `call`, `stream_open` | full `check` with the classified action; on success remembered as open (`WardenConfig::open_calls`) |
//! | `reply` | `cause` names an open `call` sent by this envelope's `to` to its `from`; closes it |
//! | `cancel` | `cause` names an open `call` or `stream_open` sent by this envelope's `from` to its `to`; closes it |
//! | `stream_chunk` | `cause` names an open `stream_open` between the same two actors, either way |
//! | `stream_close` | as `stream_chunk`; closes it |
//! | `event` | `cause` names an open `stream_open` sent by this envelope's `to` to its `from` |
//! | `ack`, `busy` | refused `LinkControl`: the link consumes them and never delivers them |
//!
//! Anything else (no cause, unknown or closed cause, wrong direction) is
//! `UnknownCause`. Remote senders are bound to their link for every kind,
//! and every decision is audited.
//!
//! Senders resend until acked (spec 5), so a closing envelope that met a
//! full mailbox comes back with the same id: a closing envelope moves its
//! entry out of the live table into a separate bounded table of closers
//! (`WardenConfig::closed_memory`), and the same envelope is admitted
//! again. Any other follow-up of a closed entry is refused, so a callee's
//! reply in flight when the caller cancels is refused too. A resent call
//! keeps its entry as it is: it never reopens an answered call. Finished
//! calls leave the live table, so they never push out long calls or quiet
//! subscriptions; chunks and events refresh their entry; abandoned calls
//! age out.
//!
//! Each node keeps its own table: a call to a remote actor is opened by
//! the sending node's gate (as local) and by the receiving node's gate
//! (as remote). Call `check_envelope` once per envelope per node: the
//! router gate does it, so the server must not check again.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use h7_identity::PublicKey;
use h7_kernel::{Envelope, Grant, Kind};

use crate::warden::{Open, OpenKey};
use crate::{
    Action, Admitted, AuditEntry, Decision, GrantSeen, Origin, Refusal, Request, Taint, Warden,
    action_label,
};

/// Maps a `call` or `stream_open` to what it asks to do. Plan 5's
/// generator implements it per service.
pub trait Classify<P>: Send + Sync {
    fn action(&self, env: &Envelope<P>) -> Action;
}

/// An envelope the Warden admitted. Its fields are private, so outside
/// `h7-warden` a `Checked` can only come from `check_envelope`.
#[derive(Debug)]
pub struct Checked<P> {
    env: Envelope<P>,
    admitted: Option<Admitted>,
}

impl<P> Checked<P> {
    pub fn envelope(&self) -> &Envelope<P> {
        &self.env
    }

    /// `Some` for `call` and `stream_open`, `None` for follow-ups.
    pub fn admitted(&self) -> Option<&Admitted> {
        self.admitted.as_ref()
    }

    pub fn into_parts(self) -> (Envelope<P>, Option<Admitted>) {
        (self.env, self.admitted)
    }
}

impl Warden {
    /// Checks one envelope by its kind (see the module table).
    pub fn check_envelope<P>(
        &self,
        env: Envelope<P>,
        origin: Origin,
        classify: &dyn Classify<P>,
        now_ms: u64,
    ) -> Result<Checked<P>, Refusal> {
        match env.kind {
            Kind::Call | Kind::StreamOpen => {
                let action = classify.action(&env);
                let req = Request {
                    kind: env.kind,
                    msg_id: env.id,
                    from: &env.from,
                    to: &env.to,
                    origin,
                    grant: &env.grant,
                    action: &action,
                };
                let admitted = self.check(&req, now_ms)?;
                let key: OpenKey = (env.from.clone(), env.to.clone(), env.id);
                let mut open = self.open();
                // A resend (spec 5) keeps the entry as it is: an open call
                // stays open, an answered one is not reopened.
                if !open.live.contains(&key) && !open.closed.contains(&key) {
                    open.live.put(
                        key,
                        Open {
                            stream: env.kind == Kind::StreamOpen,
                        },
                    );
                }
                drop(open);
                Ok(Checked {
                    env,
                    admitted: Some(admitted),
                })
            }
            _ => {
                let result = self.follow_up(&env, origin);
                self.audit_follow_up(&env, &result, now_ms);
                result.map(|()| Checked {
                    env,
                    admitted: None,
                })
            }
        }
    }

    /// Who may hold a link to this node: a known node key (Plan 3 calls
    /// this after the handshake). The refusal names the fingerprint only.
    pub fn admit_peer(&self, key: &PublicKey) -> Result<(), Refusal> {
        if self.known_node(key) {
            Ok(())
        } else {
            Err(Refusal::GrantSenderMismatch(key.fingerprint().to_string()))
        }
    }

    fn follow_up<P>(&self, env: &Envelope<P>, origin: Origin) -> Result<(), Refusal> {
        if matches!(env.kind, Kind::Ack | Kind::Busy) {
            return Err(Refusal::LinkControl);
        }
        self.bind_sender(origin, &env.from)?;
        let cause = env.cause.ok_or(Refusal::UnknownCause)?;
        // Opened by the other side (`back`) or by this sender (`forth`).
        // Only the keys a kind needs are built.
        let back = || -> OpenKey { (env.to.clone(), env.from.clone(), cause) };
        let forth = || -> OpenKey { (env.from.clone(), env.to.clone(), cause) };
        // Which entries to look up, whether the entry must be a stream
        // (`None`: either), and whether this kind closes it.
        let (keys, stream, closes): ([Option<OpenKey>; 2], Option<bool>, bool) = match env.kind {
            Kind::Reply => ([Some(back()), None], Some(false), true),
            Kind::Event => ([Some(back()), None], Some(true), false),
            Kind::Cancel => ([Some(forth()), None], None, true),
            Kind::StreamChunk => ([Some(back()), Some(forth())], Some(true), false),
            Kind::StreamClose => ([Some(back()), Some(forth())], Some(true), true),
            // Handled above (`ack`, `busy`) or by `check` (`call`, `stream_open`).
            Kind::Ack | Kind::Busy | Kind::Call | Kind::StreamOpen => {
                return Err(Refusal::UnknownCause);
            }
        };
        let mut open = self.open();
        for key in keys.iter().flatten() {
            // `get` refreshes the entry: a busy stream stays in the table.
            let Some(&Open { stream: is_stream }) = open.live.get(key) else {
                continue;
            };
            if stream.is_some_and(|s| s != is_stream) {
                continue;
            }
            if closes {
                open.live.pop(key);
                open.closed.put(key.clone(), (env.id, env.kind));
            }
            return Ok(());
        }
        // Closed: only a resend of the closing envelope itself.
        let closer = (env.id, env.kind);
        if keys
            .iter()
            .flatten()
            .any(|key| open.closed.peek(key) == Some(&closer))
        {
            return Ok(());
        }
        Err(Refusal::UnknownCause)
    }

    fn audit_follow_up<P>(&self, env: &Envelope<P>, result: &Result<(), Refusal>, now_ms: u64) {
        self.audit().record(AuditEntry {
            time_ms: now_ms,
            msg_id: env.id.to_bytes(),
            kind: env.kind.as_str(),
            from: env.from.to_string(),
            to: env.to.to_string(),
            grant: match env.grant {
                Grant::None => GrantSeen::None,
                Grant::Token(_) => GrantSeen::Token,
                Grant::Ref(_) => GrantSeen::Ref,
            },
            issuer: None,
            action: action_label(&Action::Call),
            decision: match result {
                Ok(()) => Decision::Admitted,
                Err(r) => Decision::Refused { code: r.code() },
            },
            taint: Taint::NONE,
            isolation: None,
        });
    }
}

/// The router's gate: `impl h7_kernel::gate::Gate<P> for WardenGate<P>` calls
/// [`WardenGate::admit`]. The impl must live in this crate (the kernel
/// imports nothing above it, and the orphan rule keeps it out of others).
pub struct WardenGate<P> {
    warden: Arc<Warden>,
    classify: Arc<dyn Classify<P>>,
    now_ms: fn() -> u64,
}

fn system_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

impl<P> WardenGate<P> {
    /// A gate on the system clock.
    pub fn new(warden: Arc<Warden>, classify: Arc<dyn Classify<P>>) -> WardenGate<P> {
        WardenGate {
            warden,
            classify,
            now_ms: system_ms,
        }
    }

    pub fn with_clock(self, now_ms: fn() -> u64) -> WardenGate<P> {
        WardenGate { now_ms, ..self }
    }

    /// `remote`: the link id and the handshake-proven node key, `None` for
    /// local senders. `Err`: the refusal code and message for the sender.
    pub fn admit(
        &self,
        env: Envelope<P>,
        remote: Option<(u64, [u8; 32])>,
    ) -> Result<Envelope<P>, (&'static str, String)> {
        let origin = match remote {
            None => Origin::Local,
            Some((link, key)) => {
                let peer = PublicKey::from_bytes(&key).map_err(|e| {
                    let r = Refusal::GrantSenderMismatch(e.to_string());
                    (r.code(), r.to_string())
                })?;
                Origin::Remote { link, peer }
            }
        };
        self.warden
            .check_envelope(env, origin, self.classify.as_ref(), (self.now_ms)())
            .map(|checked| checked.into_parts().0)
            .map_err(|r| (r.code(), r.to_string()))
    }
}

/// The kernel's router gate (spec 2.5): every letter the router delivers
/// passes the Warden first. Plan 1B Task 10.
impl<P> h7_kernel::gate::Gate<P> for WardenGate<P> {
    fn admit(
        &self,
        env: Envelope<P>,
        remote: Option<(u64, [u8; 32])>,
    ) -> Result<Envelope<P>, (&'static str, String)> {
        // The inherent method above: inherent methods take precedence.
        WardenGate::admit(self, env, remote)
    }
}
