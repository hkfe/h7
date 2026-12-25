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

/// Replies awaited by their call's id.
#[derive(Clone, Default)]
pub struct Pending {
    waiting: Arc<Mutex<HashMap<MsgId, oneshot::Sender<Body>>>>,
}

impl Pending {
    /// A poisoned lock still holds a usable map: a waiter is never dropped
    /// because another task panicked.
    fn map(&self) -> MutexGuard<'_, HashMap<MsgId, oneshot::Sender<Body>>> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wait(&self, id: MsgId) -> oneshot::Receiver<Body> {
        let (tx, rx) = oneshot::channel();
        self.map().insert(id, tx);
        rx
    }

    fn forget(&self, id: &MsgId) {
        self.map().remove(id);
    }

    /// Hands a reply body to the task waiting for `cause`; false when none waits.
    pub fn complete(&self, cause: MsgId, body: Body) -> bool {
        let tx = self.map().remove(&cause);
        match tx {
            Some(tx) => tx.send(body).is_ok(),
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

/// Where a caller's letters leave from.
#[derive(Clone)]
enum Out {
    Actor(Ctx),
    Router { router: Router, from: Address },
}

impl Out {
    fn from(&self) -> &Address {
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
    pub fn new(ctx: Ctx, grant: Grant, cause: MsgId, pending: Pending, timeout: Duration) -> LetterCaller {
        LetterCaller { out: Out::Actor(ctx), grant, cause: Some(cause), pending, timeout }
    }

    /// Over a router with a fixed `from` (tests, and the binary's tools).
    /// Replies go to `from`; whoever owns `from` hands them to `pending`.
    pub fn detached(router: Router, from: Address, grant: Grant, pending: Pending, timeout: Duration) -> LetterCaller {
        LetterCaller { out: Out::Router { router, from }, grant, cause: None, pending, timeout }
    }

    async fn send_waiting(&self, mut letter: Letter) -> Result<(), SendError> {
        for _ in 0..BUSY_TRIES {
            match self.out.send(letter) {
                Err(SendError::Busy { retry_after, letter: back }) => {
                    tokio::time::sleep(retry_after).await;
                    letter = *back;
                }
                other => return other,
            }
        }
        self.out.send(letter)
    }
}

fn failed(service: &str, method: &str) -> ServiceError {
    CommandsError::CommandFailed { what: format!("{service}.{method}") }.into()
}

impl Caller for LetterCaller {
    fn call<'a>(&'a self, service: &'a str, method: &'a str, args: Vec<u8>)
    -> BoxFuture<'a, Result<Vec<u8>, ServiceError>> {
        Box::pin(async move {
            let to = self.out.from().node_address().child("svc", service).map_err(|_| failed(service, method))?;
            let body = Call { target: Some(Target::Method(method.to_string())), args };
            // Built here, not with `Ctx::letter`: that would stamp the actor's
            // own grant, and the Warden must check the caller's (decision 3).
            let mut letter = Envelope::new(Kind::Call, self.out.from().clone(), to, Body::wire(body.encode_to_vec()))
                .with_grant(self.grant.clone());
            if let Some(cause) = self.cause {
                letter = letter.caused_by(cause);
            }
            let id = letter.id;
            // Wait before sending, so a fast reply cannot race past us.
            let rx = self.pending.wait(id);
            if let Err(e) = self.send_waiting(letter).await {
                self.pending.forget(&id);
                return Err(match e {
                    SendError::Refused { code, message } => ServiceError::new(code, message, "check the grant"),
                    _ => failed(service, method),
                });
            }
            let body = match tokio::time::timeout(self.timeout, rx).await {
                Ok(Ok(body)) => body,
                _ => {
                    self.pending.forget(&id);
                    return Err(failed(service, method));
                }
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
        })
    }
}
