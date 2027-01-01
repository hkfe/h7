//! Calls from a command to another service, carrying the caller's grant.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use h7_kernel::{Address, Body, Ctx, Envelope, Grant, Kind, Letter, MsgId, Router, SendError};
use h7_services_api::errors::CommandsError;
use h7_services_api::pb::common::{Call, Reply, call::Target, reply::Result as ReplyResult};
use h7_services_api::rt::{BoxFuture, ServiceError};
use prost::Message;
use tokio::sync::oneshot;

use crate::service::Caller;

/// How many times a send waits out `Busy` before it gives up.
const BUSY_TRIES: u32 = 50;

/// How long a call that asks the person first may take: `plugins.install`
/// and `plugins.update` open an install prompt that waits up to 10 minutes
/// for an answer (the plugins host's `PROMPT_TIMEOUT`), plus a minute.
pub const CONSENT_TIMEOUT: Duration = Duration::from_secs(660);

/// How long a call to `service.method` waits for its reply: `default`, or
/// [`CONSENT_TIMEOUT`] for the calls that ask the person first, so
/// `/plugin install` does not give up while its prompt is still open.
pub fn timeout_for(service: &str, method: &str, default: Duration) -> Duration {
    if service == "plugins" && matches!(method, "install" | "update") {
        default.max(CONSENT_TIMEOUT)
    } else {
        default
    }
}

/// One awaited reply: the address the call went to, and where its body goes.
type Waiter = (Address, oneshot::Sender<Body>);

/// Replies awaited by their call's id.
#[derive(Clone, Default)]
pub struct Pending {
    waiting: Arc<Mutex<HashMap<MsgId, Waiter>>>,
}

impl Pending {
    /// A poisoned lock still holds a usable map: a waiter is never dropped
    /// because another task panicked.
    fn map(&self) -> MutexGuard<'_, HashMap<MsgId, Waiter>> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits for the reply to call `id`, sent to `to`. The guard forgets the
    /// call when it drops, so a cancelled call never leaves an entry behind.
    fn wait(&self, id: MsgId, to: Address) -> (Waiting<'_>, oneshot::Receiver<Body>) {
        let (tx, rx) = oneshot::channel();
        self.map().insert(id, (to, tx));
        (Waiting { pending: self, id }, rx)
    }

    fn forget(&self, id: &MsgId) {
        self.map().remove(id);
    }

    /// Hands a reply body to the task waiting for `cause`; false when none waits.
    /// It does not check who replied: only the owner of the caller's `from`
    /// address may use it (a test, or a detached caller's owner). The actor
    /// uses [`Pending::complete_from`].
    pub fn complete(&self, cause: MsgId, body: Body) -> bool {
        let waiter = self.map().remove(&cause);
        match waiter {
            Some((_, tx)) => tx.send(body).is_ok(),
            None => false,
        }
    }

    /// Like [`Pending::complete`], but only for a reply from the address the
    /// call went to. A reply from anyone else with a matching `cause` is
    /// ignored (false) and the call keeps waiting for the real one.
    pub fn complete_from(&self, from: &Address, cause: MsgId, body: Body) -> bool {
        let waiter = {
            let mut map = self.map();
            match map.get(&cause) {
                Some((to, _)) if to == from => map.remove(&cause),
                _ => None,
            }
        };
        match waiter {
            Some((_, tx)) => tx.send(body).is_ok(),
            None => false,
        }
    }

    /// How many calls wait for a reply.
    pub fn len(&self) -> usize {
        self.map().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Forgets its call when dropped: on success, error, timeout, or when the
/// call's future is dropped before it ends (cancelled task, shutdown).
struct Waiting<'a> {
    pending: &'a Pending,
    id: MsgId,
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.pending.forget(&self.id);
    }
}

/// Where a caller's letters leave from.
#[derive(Clone)]
enum Out {
    Actor(Ctx),
    Router { router: Router, from: Address },
}

impl Out {
    fn sender(&self) -> &Address {
        match self {
            Out::Actor(ctx) => ctx.addr(),
            Out::Router { from, .. } => from,
        }
    }

    fn send(&self, letter: Letter) -> Result<(), SendError> {
        match self {
            Out::Actor(ctx) => ctx.send_letter(letter).map(|_| ()),
            Out::Router { router, .. } => router.send(letter),
        }
    }
}

/// A [`Caller`] that sends each call as a letter carrying the grant of
/// the letter being handled.
pub struct LetterCaller {
    out: Out,
    grant: Grant,
    cause: Option<MsgId>,
    pending: Pending,
    timeout: Duration,
}

impl LetterCaller {
    /// For the commands actor: from its address, with the caller's grant,
    /// caused by the caller's letter (one trace, spec 10.3).
    pub fn new(
        ctx: Ctx,
        grant: Grant,
        cause: MsgId,
        pending: Pending,
        timeout: Duration,
    ) -> LetterCaller {
        LetterCaller {
            out: Out::Actor(ctx),
            grant,
            cause: Some(cause),
            pending,
            timeout,
        }
    }

    /// Over a router with a fixed `from` (tests, and the binary's tools).
    /// Replies go to `from`; whoever owns `from` hands them to `pending`.
    pub fn detached(
        router: Router,
        from: Address,
        grant: Grant,
        pending: Pending,
        timeout: Duration,
    ) -> LetterCaller {
        LetterCaller {
            out: Out::Router { router, from },
            grant,
            cause: None,
            pending,
            timeout,
        }
    }

    /// Caused by `cause` (one trace, spec 10.3), for a detached caller that
    /// acts for a letter.
    pub fn caused_by(mut self, cause: MsgId) -> LetterCaller {
        self.cause = Some(cause);
        self
    }

    /// Sends, waiting out `Busy` at most [`BUSY_TRIES`] times in all (the
    /// same budget as the actor's replies); the last `Busy` is returned.
    async fn send_waiting(&self, mut letter: Letter) -> Result<(), SendError> {
        let mut tries = 1;
        loop {
            match self.out.send(letter) {
                Err(SendError::Busy {
                    retry_after,
                    letter: back,
                }) if tries < BUSY_TRIES => {
                    tries += 1;
                    tokio::time::sleep(retry_after).await;
                    letter = *back;
                }
                other => return other,
            }
        }
    }
}

fn failed(service: &str, method: &str) -> ServiceError {
    CommandsError::CommandFailed {
        what: format!("{service}.{method}"),
    }
    .into()
}

impl LetterCaller {
    /// The address `<node>/<kind>/<id>`; `service` and `method` name the
    /// call in the error.
    fn at(
        &self,
        kind: &str,
        id: &str,
        service: &str,
        method: &str,
    ) -> Result<Address, ServiceError> {
        let to = self.out.sender().node_address().child(kind, id);
        to.map_err(|_| failed(service, method))
    }

    /// Calls `method` at `to`; `service` names it in errors.
    async fn call_at(
        &self,
        to: Address,
        service: &str,
        method: &str,
        args: Vec<u8>,
    ) -> Result<Vec<u8>, ServiceError> {
        let body = Call {
            target: Some(Target::Method(method.to_string())),
            args,
        };
        // Built here, not with `Ctx::letter`: that would stamp the actor's
        // own grant, and the Warden must check the caller's (decision 3).
        let mut letter = Envelope::new(
            Kind::Call,
            self.out.sender().clone(),
            to,
            Body::wire(body.encode_to_vec()),
        )
        .with_grant(self.grant.clone());
        if let Some(cause) = self.cause {
            letter = letter.caused_by(cause);
        }
        // Wait before sending, so a fast reply cannot race past us. The
        // guard forgets the call on every way out, a dropped future too.
        let (_waiting, rx) = self.pending.wait(letter.id, letter.to.clone());
        if let Err(e) = self.send_waiting(letter).await {
            return Err(match e {
                SendError::Refused { code, message } => {
                    ServiceError::new(code, message, "check the grant")
                }
                other => {
                    // No route (the service is not running), still busy, or
                    // the kernel stopped: the person sees "did not answer",
                    // the log says why. Never the payload or the grant.
                    tracing::debug!(service, method, error = %other, "command call not sent");
                    failed(service, method)
                }
            });
        }
        let wait = timeout_for(service, method, self.timeout);
        let body = match tokio::time::timeout(wait, rx).await {
            Ok(Ok(body)) => body,
            _ => return Err(failed(service, method)),
        };
        let reply = match body.get::<Reply>() {
            Some(r) => r.clone(),
            None => {
                let bytes = body.as_wire().ok_or_else(|| failed(service, method))?;
                Reply::decode(bytes.as_ref()).map_err(|_| failed(service, method))?
            }
        };
        match reply.result {
            Some(ReplyResult::Ok(bytes)) => Ok(bytes),
            Some(ReplyResult::Error(e)) => Err(e.into()),
            None => Err(failed(service, method)),
        }
    }
}

impl Caller for LetterCaller {
    fn call<'a>(
        &'a self,
        service: &'a str,
        method: &'a str,
        args: Vec<u8>,
    ) -> BoxFuture<'a, Result<Vec<u8>, ServiceError>> {
        Box::pin(async move {
            let to = self.at("svc", service, service, method)?;
            self.call_at(to, service, method, args).await
        })
    }

    fn call_plugin<'a>(
        &'a self,
        plugin: &'a str,
        method: &'a str,
        args: Vec<u8>,
    ) -> BoxFuture<'a, Result<Vec<u8>, ServiceError>> {
        Box::pin(async move {
            let service = format!("plugin/{plugin}");
            let to = self.at("plugin", plugin, &service, method)?;
            self.call_at(to, &service, method, args).await
        })
    }

    fn call_thread<'a>(
        &'a self,
        thread: &'a str,
        method: &'a str,
        args: Vec<u8>,
    ) -> BoxFuture<'a, Result<Vec<u8>, ServiceError>> {
        Box::pin(async move {
            // The client names it: only a thread of this node will do.
            let to: Option<Address> = thread.parse().ok();
            let to = to.filter(|to| {
                let first = to.pairs().next().map(|(kind, _)| kind);
                first == Some("thread") && to.is_within(&self.out.sender().node_address())
            });
            let Some(to) = to else {
                return Err(ServiceError::new(
                    h7_errors::codes::BAD_ARGUMENT.as_str(),
                    format!("{thread:?} is not a thread of this server"),
                    "open a thread, then try again",
                ));
            };
            self.call_at(to, "thread", method, args).await
        })
    }
}
