//! The commands service as a kernel actor at `<node>/svc/commands`.
//! Each call runs as its own task; replies to calls it made itself are
//! matched by cause through [`Pending`].

use std::sync::Arc;
use std::time::Duration;

use h7_kernel::store::BoxFuture;
use h7_kernel::{
    ActorFault, Address, AddressError, Behaviour, Body, Ctx, Factory, Kind, Letter, SendError,
};
use h7_services_api::commands::{CommandsService, dispatch};
use h7_services_api::pb::commands::RunRequest;
use h7_services_api::pb::common::{Call, call::Target};
use h7_services_api::rt::{self, Dispatched, ServiceError};
use prost::Message;
use tokio::sync::Semaphore;

use crate::calls::{LetterCaller, Pending};
use crate::service::Commands;

/// How long a command waits for a service it calls.
pub const DEFAULT_CALL_TIMEOUT: Duration = Duration::from_secs(30);
/// How many calls may run at once by default; past it a call is answered
/// `h7/busy` at once (no unbounded tasks, spec 10.1).
pub const DEFAULT_MAX_RUNNING: usize = 64;
const BUSY_TRIES: u32 = 50;

/// `<node>/svc/commands`.
pub fn address(node: &Address) -> Result<Address, AddressError> {
    node.node_address().child("svc", "commands")
}

/// Makes the commands actor.
pub struct CommandsFactory {
    svc: Arc<Commands>,
    timeout: Duration,
    /// Shared by every incarnation, so a reply that lands after a park or a
    /// restart still reaches the task waiting for it.
    pending: Pending,
    /// One permit per running call, shared by every incarnation like `pending`.
    running: Arc<Semaphore>,
}

impl CommandsFactory {
    pub fn new(svc: Arc<Commands>) -> CommandsFactory {
        CommandsFactory {
            svc,
            timeout: DEFAULT_CALL_TIMEOUT,
            pending: Pending::default(),
            running: Arc::new(Semaphore::new(DEFAULT_MAX_RUNNING)),
        }
    }

    /// How long a command waits for a service it calls.
    pub fn with_call_timeout(mut self, timeout: Duration) -> CommandsFactory {
        self.timeout = timeout;
        self
    }

    /// How many calls may run at once; past it a call is answered `h7/busy`.
    pub fn with_max_running(mut self, max: usize) -> CommandsFactory {
        self.running = Arc::new(Semaphore::new(max));
        self
    }

    /// The replies the actor's calls wait for. A detached caller whose `from`
    /// is the actor's address uses it, so the actor hands it the replies.
    pub fn pending(&self) -> Pending {
        self.pending.clone()
    }
}

impl Factory for CommandsFactory {
    fn make(&self, _addr: &Address) -> Box<dyn Behaviour> {
        Box::new(CommandsActor {
            svc: self.svc.clone(),
            pending: self.pending.clone(),
            running: self.running.clone(),
            timeout: self.timeout,
        })
    }
}

struct CommandsActor {
    svc: Arc<Commands>,
    pending: Pending,
    running: Arc<Semaphore>,
    timeout: Duration,
}

fn busy() -> ServiceError {
    ServiceError::new(
        "h7/busy",
        "the commands service is running too many commands",
        "run the command again in a moment",
    )
}

fn internal() -> ServiceError {
    ServiceError::new(
        "h7/internal",
        "the command stopped before it answered",
        "try again; /log shows what the server wrote",
    )
}

/// Whether a call does blocking work (`/log` reads `server.log`), so it
/// runs on the blocking pool and never holds an async worker.
fn blocks(method: &str, args: &[u8]) -> bool {
    method == "run"
        && RunRequest::decode(args).is_ok_and(|r| r.line.trim_start().starts_with("/log"))
}

/// Dispatches one call to the commands service.
async fn run(
    svc: &Commands,
    caller: &LetterCaller,
    method: &str,
    args: &[u8],
) -> Result<Vec<u8>, ServiceError> {
    match dispatch(
        svc as &dyn CommandsService<LetterCaller>,
        caller,
        method,
        args,
    ) {
        Ok(Dispatched::Unary(fut)) => fut.await,
        Ok(_) => Err(ServiceError::bad_request("commands has only unary calls")),
        Err(e) => Err(e),
    }
}

fn decode_call(body: &Body) -> Result<Call, ServiceError> {
    if let Some(call) = body.get::<Call>() {
        return Ok(call.clone());
    }
    let bytes = body
        .as_wire()
        .ok_or_else(|| ServiceError::bad_request("the body is not a common.Call"))?;
    Call::decode(bytes.as_ref()).map_err(ServiceError::bad_request)
}

async fn answer(ctx: &Ctx, to: &Letter, result: Result<Vec<u8>, ServiceError>) {
    let bytes = rt::reply(result).encode_to_vec();
    for _ in 0..BUSY_TRIES {
        match ctx.reply(to, Body::wire(bytes.clone())) {
            Err(SendError::Busy { retry_after, .. }) => tokio::time::sleep(retry_after).await,
            Ok(_) => return,
            Err(e) => {
                // The caller went away or the kernel stopped. No payload in the log.
                tracing::debug!(to = %to.from, error = %e, "commands reply dropped");
                return;
            }
        }
    }
    tracing::warn!(to = %to.from, "commands reply dropped: the caller stayed busy");
}

impl Behaviour for CommandsActor {
    fn start<'a>(&'a mut self, _ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async { Ok(()) })
    }

    fn handle<'a>(
        &'a mut self,
        ctx: &'a Ctx,
        letter: Letter,
    ) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async move {
            match letter.kind {
                Kind::Call => {
                    let method = match decode_call(&letter.payload) {
                        Ok(Call {
                            target: Some(Target::Method(m)),
                            args,
                        }) => Ok((m, args)),
                        Ok(Call {
                            target: Some(Target::Remote(r)),
                            ..
                        }) => Err(ServiceError::unknown_remote("commands", &r)),
                        Ok(Call { target: None, .. }) => {
                            Err(ServiceError::bad_request("the call names no method"))
                        }
                        Err(e) => Err(e),
                    };
                    // Bounded: past the cap the caller hears h7/busy now. One try,
                    // no retry task, so a flood cannot grow tasks either.
                    let Ok(permit) = self.running.clone().try_acquire_owned() else {
                        let bytes = rt::reply(Err(busy())).encode_to_vec();
                        if let Err(e) = ctx.reply(&letter, Body::wire(bytes)) {
                            tracing::debug!(to = %letter.from, error = %e, "commands busy reply dropped");
                        }
                        return Ok(());
                    };
                    let (svc, ctx, pending, timeout) = (
                        self.svc.clone(),
                        ctx.clone(),
                        self.pending.clone(),
                        self.timeout,
                    );
                    // One task per call: a slow /plugin never blocks /help.
                    // The task is not tied to this incarnation on purpose: after
                    // a park or restart it still answers its caller through its
                    // cloned `Ctx` (a router handle), and `pending` is shared.
                    tokio::spawn(async move {
                        let _permit = permit;
                        let result = match method {
                            Err(e) => Err(e),
                            Ok((method, args)) => {
                                let caller = LetterCaller::new(
                                    ctx.clone(),
                                    letter.grant.clone(),
                                    letter.id,
                                    pending,
                                    timeout,
                                );
                                if blocks(&method, &args) {
                                    // `/log` reads files: off the async workers.
                                    let rt = tokio::runtime::Handle::current();
                                    tokio::task::spawn_blocking(move || {
                                        rt.block_on(run(&svc, &caller, &method, &args))
                                    })
                                    .await
                                    .unwrap_or_else(|_| Err(internal()))
                                } else {
                                    run(&svc, &caller, &method, &args).await
                                }
                            }
                        };
                        answer(&ctx, &letter, result).await;
                    });
                }
                Kind::Reply => {
                    if let Some(cause) = letter.cause
                        && !self
                            .pending
                            .complete_from(&letter.from, cause, letter.payload)
                    {
                        tracing::debug!(from = %letter.from, "commands: a reply nobody waits for");
                    }
                }
                _ => {}
            }
            Ok(())
        })
    }
}
