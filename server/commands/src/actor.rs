//! The commands service as a kernel actor at `<node>/svc/commands`.
//! Each call runs as its own task; replies to calls it made itself are
//! matched by cause through [`Pending`].

use std::sync::Arc;
use std::time::Duration;

use h7_kernel::store::BoxFuture;
use h7_kernel::{ActorFault, Address, AddressError, Behaviour, Body, Ctx, Factory, Kind, Letter, SendError};
use h7_services_api::commands::{CommandsService, dispatch};
use h7_services_api::pb::common::{Call, call::Target};
use h7_services_api::rt::{self, Dispatched, ServiceError};
use prost::Message;

use crate::calls::{LetterCaller, Pending};
use crate::service::Commands;

/// How long a command waits for a service it calls.
pub const DEFAULT_CALL_TIMEOUT: Duration = Duration::from_secs(30);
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
}

impl CommandsFactory {
    pub fn new(svc: Arc<Commands>) -> CommandsFactory {
        CommandsFactory { svc, timeout: DEFAULT_CALL_TIMEOUT, pending: Pending::default() }
    }

    /// How long a command waits for a service it calls.
    pub fn with_call_timeout(mut self, timeout: Duration) -> CommandsFactory {
        self.timeout = timeout;
        self
    }
}

impl Factory for CommandsFactory {
    fn make(&self, _addr: &Address) -> Box<dyn Behaviour> {
        Box::new(CommandsActor { svc: self.svc.clone(), pending: self.pending.clone(), timeout: self.timeout })
    }
}

struct CommandsActor {
    svc: Arc<Commands>,
    pending: Pending,
    timeout: Duration,
}

fn decode_call(body: &Body) -> Result<Call, ServiceError> {
    if let Some(call) = body.get::<Call>() {
        return Ok(call.clone());
    }
    let bytes = body.as_wire().ok_or_else(|| ServiceError::bad_request("the body is not a common.Call"))?;
    Call::decode(bytes.as_ref()).map_err(ServiceError::bad_request)
}

async fn answer(ctx: &Ctx, to: &Letter, result: Result<Vec<u8>, ServiceError>) {
    let bytes = rt::reply(result).encode_to_vec();
    for _ in 0..BUSY_TRIES {
        match ctx.reply(to, Body::wire(bytes.clone())) {
            Err(SendError::Busy { retry_after, .. }) => tokio::time::sleep(retry_after).await,
            _ => return,
        }
    }
    tracing::warn!(to = %to.from, "commands reply dropped: the caller stayed busy");
}

impl Behaviour for CommandsActor {
    fn start<'a>(&'a mut self, _ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async { Ok(()) })
    }

    fn handle<'a>(&'a mut self, ctx: &'a Ctx, letter: Letter) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async move {
            match letter.kind {
                Kind::Call => {
                    let method = match decode_call(&letter.payload) {
                        Ok(Call { target: Some(Target::Method(m)), args }) => Ok((m, args)),
                        Ok(Call { target: Some(Target::Remote(r)), .. }) => {
                            Err(ServiceError::unknown_remote("commands", &r))
                        }
                        Ok(Call { target: None, .. }) => Err(ServiceError::bad_request("the call names no method")),
                        Err(e) => Err(e),
                    };
                    let (svc, ctx, pending, timeout) = (self.svc.clone(), ctx.clone(), self.pending.clone(), self.timeout);
                    // One task per call: a slow /plugin never blocks /help.
                    tokio::spawn(async move {
                        let result = match method {
                            Err(e) => Err(e),
                            Ok((method, args)) => {
                                let caller = LetterCaller::new(ctx.clone(), letter.grant.clone(), letter.id, pending, timeout);
                                match dispatch(&*svc as &dyn CommandsService<LetterCaller>, &caller, &method, &args) {
                                    Ok(Dispatched::Unary(fut)) => fut.await,
                                    Ok(_) => Err(ServiceError::bad_request("commands has only unary calls")),
                                    Err(e) => Err(e),
                                }
                            }
                        };
                        answer(&ctx, &letter, result).await;
                    });
                }
                Kind::Reply => {
                    if let Some(cause) = letter.cause {
                        self.pending.complete(cause, letter.payload);
                    }
                }
                _ => {}
            }
            Ok(())
        })
    }
}
