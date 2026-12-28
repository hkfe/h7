//! The thread service's calls (`thread.toml`) that a thread actor serves
//! at its own address over the wire: `rename`, `pin`, `fork`, the send
//! queue's `queue_edit`, `queue_withdraw`, `queue_move` and
//! `queue_send_now` (`queue.rs`), the settings `set_model`, `set_mode`,
//! `set_effort` and `swap_backend` (`settings.rs`), and the context chips
//! `attach_context` and `remove_context` (`context.rs`). The Warden has
//! checked each call's tool (`thread:edit`, `thread:fork`, `thread:send`,
//! `thread:control`) before it gets here. Prompt replies keep their own
//! path (`approve.rs`).

use h7_kernel::{ActorFault, Address, Body, Ctx, Envelope, Kind, Letter, MsgId};
use h7_services_api::errors::ThreadError as SvcError;
use h7_services_api::{pb, rt};
use prost::Message;

use crate::ThreadError;
use crate::actor::ThreadActor;
use crate::codes;
use crate::kinds::thread as tk;
use crate::msg::{CreateThread, ForkOf, ThreadKind, ThreadMsg, ThreadReply};
use crate::queue::{Queue, QueueRefusal};

/// Most characters of a title; a longer one is cut.
pub const TITLE_CHARS: usize = 200;

/// The methods served here.
const SERVED: [&str; 13] = [
    "rename",
    "pin",
    "fork",
    "queue_edit",
    "queue_withdraw",
    "queue_move",
    "queue_send_now",
    "set_model",
    "set_mode",
    "set_effort",
    "swap_backend",
    "attach_context",
    "remove_context",
];

/// A fork waiting for the new thread's answer.
pub struct PendingFork {
    /// The caller's call, to answer (its sender and id).
    call: Letter,
    child: Address,
}

/// The call in `body` when it is one of the methods served here.
pub(crate) fn served(body: &Body) -> Option<pb::common::Call> {
    let call = match body.as_wire() {
        Some(bytes) => pb::common::Call::decode(bytes.as_ref()).ok()?,
        None => body.get::<pb::common::Call>()?.clone(),
    };
    match &call.target {
        Some(pb::common::call::Target::Method(m)) if SERVED.contains(&m.as_str()) => Some(call),
        _ => None,
    }
}

/// One line: every run of whitespace becomes one space, control
/// characters go, at most [`TITLE_CHARS`] characters.
pub fn clean_title(text: &str) -> String {
    let visible: String = text
        .chars()
        .filter(|c| !c.is_control() || c.is_whitespace())
        .collect();
    visible
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(TITLE_CHARS)
        .collect()
}

pub(crate) fn ok(reply: Vec<u8>) -> Option<Body> {
    Some(Body::wire(
        pb::common::Reply {
            result: Some(pb::common::reply::Result::Ok(reply)),
            ..pb::common::Reply::default()
        }
        .encode_to_vec(),
    ))
}

pub(crate) fn failed(e: rt::ServiceError) -> Option<Body> {
    Some(Body::wire(
        pb::common::Reply {
            result: Some(pb::common::reply::Result::Error(e.into())),
            ..pb::common::Reply::default()
        }
        .encode_to_vec(),
    ))
}

fn bad_request(e: prost::DecodeError) -> Option<Body> {
    failed(rt::ServiceError::bad_request(e))
}

/// A thread system error as the service error a client reads.
fn coded(e: &ThreadError) -> rt::ServiceError {
    rt::ServiceError::new(e.code(), e.to_string(), codes::next_step(e.code()))
}

impl ThreadActor {
    fn cannot_fork(&self, why: impl Into<String>) -> Option<Body> {
        failed(rt::ServiceError::from(SvcError::ThreadCannotFork {
            thread: self.me.to_string(),
            why: why.into(),
        }))
    }

    pub(crate) fn not_created(&self) -> Option<Body> {
        failed(coded(&ThreadError::NotCreated {
            addr: self.me.clone(),
        }))
    }

    /// Serves one call `served` returned. `None` means the answer comes
    /// later (a fork answers once the new thread exists).
    pub(crate) async fn service_call(
        &mut self,
        ctx: &Ctx,
        letter: &Letter,
        call: pb::common::Call,
    ) -> Result<Option<Body>, ActorFault> {
        let method = match &call.target {
            Some(pb::common::call::Target::Method(m)) => m.clone(),
            _ => String::new(),
        };
        let args = call.args.as_slice();
        match method.as_str() {
            "rename" => match pb::thread::RenameRequest::decode(args) {
                Ok(req) => self.rename(ctx, &req.title).await,
                Err(e) => Ok(bad_request(e)),
            },
            "pin" => match pb::thread::PinRequest::decode(args) {
                Ok(req) => self.pin(ctx, req.pinned).await,
                Err(e) => Ok(bad_request(e)),
            },
            "fork" => match pb::thread::ForkRequest::decode(args) {
                Ok(req) => Ok(self.fork(ctx, letter, req)),
                Err(e) => Ok(bad_request(e)),
            },
            "queue_edit" => match pb::thread::QueueEditRequest::decode(args) {
                Ok(req) => {
                    let mut rev = 0;
                    let r = self
                        .queue_change(ctx, &req.id, |q| {
                            rev = q.edit(&req.id, req.rev, req.text)?;
                            Ok(())
                        })
                        .await?;
                    Ok(r.unwrap_or_else(|| ok(pb::thread::QueueEditReply { rev }.encode_to_vec())))
                }
                Err(e) => Ok(bad_request(e)),
            },
            "queue_withdraw" => match pb::thread::QueueWithdrawRequest::decode(args) {
                Ok(req) => {
                    let r = self
                        .queue_change(ctx, &req.id, |q| q.withdraw(&req.id, req.rev).map(|_| ()))
                        .await?;
                    Ok(r.unwrap_or_else(|| ok(pb::thread::QueueWithdrawReply {}.encode_to_vec())))
                }
                Err(e) => Ok(bad_request(e)),
            },
            "queue_move" => match pb::thread::QueueMoveRequest::decode(args) {
                Ok(req) => {
                    let to = usize::try_from(req.to).unwrap_or(usize::MAX);
                    let r = self
                        .queue_change(ctx, &req.id, |q| q.move_to(&req.id, req.rev, to))
                        .await?;
                    Ok(r.unwrap_or_else(|| ok(pb::thread::QueueMoveReply {}.encode_to_vec())))
                }
                Err(e) => Ok(bad_request(e)),
            },
            "queue_send_now" => match pb::thread::QueueSendNowRequest::decode(args) {
                Ok(req) => self.queue_send_now(ctx, letter, &req.id, req.rev).await,
                Err(e) => Ok(bad_request(e)),
            },
            "set_model" => match pb::thread::SetModelRequest::decode(args) {
                Ok(req) => self.set_model(ctx, letter.id, &req.model).await,
                Err(e) => Ok(bad_request(e)),
            },
            "set_mode" => match pb::thread::SetModeRequest::decode(args) {
                Ok(req) => self.set_mode(ctx, letter.id, &req.mode).await,
                Err(e) => Ok(bad_request(e)),
            },
            "set_effort" => match pb::thread::SetEffortRequest::decode(args) {
                Ok(req) => self.set_effort(ctx, letter.id, &req.effort).await,
                Err(e) => Ok(bad_request(e)),
            },
            "swap_backend" => match pb::thread::SwapBackendRequest::decode(args) {
                Ok(req) => self.swap_backend(ctx, letter.id, req).await,
                Err(e) => Ok(bad_request(e)),
            },
            "attach_context" => match pb::thread::AttachContextRequest::decode(args) {
                Ok(req) => self.attach_context(ctx, req).await,
                Err(e) => Ok(bad_request(e)),
            },
            "remove_context" => match pb::thread::RemoveContextRequest::decode(args) {
                Ok(req) => self.remove_context(ctx, &req.id).await,
                Err(e) => Ok(bad_request(e)),
            },
            other => Ok(failed(rt::ServiceError::unknown_method("thread", other))),
        }
    }

    /// `thread.rename`: logs `thread.renamed` (the title the tree shows).
    async fn rename(&mut self, ctx: &Ctx, title: &str) -> Result<Option<Body>, ActorFault> {
        if self.state.created.is_none() {
            return Ok(self.not_created());
        }
        let title = clean_title(title);
        if title.is_empty() {
            return Ok(failed(rt::ServiceError::new(
                "h7/bad_argument",
                "the new title is empty",
                "give the thread a title with at least one letter",
            )));
        }
        if title != self.state.title {
            let ev = pb::thread::RenamedEvent { title };
            self.append(ctx, tk::RENAMED, ev.encode_to_vec()).await?;
        }
        Ok(ok(pb::thread::RenameReply {}.encode_to_vec()))
    }

    /// Applies one queue call and logs the queue: `None` when it was
    /// done, else the refusal to answer with.
    async fn queue_change(
        &mut self,
        ctx: &Ctx,
        id: &str,
        change: impl FnOnce(&mut Queue) -> Result<(), QueueRefusal>,
    ) -> Result<Option<Option<Body>>, ActorFault> {
        if self.state.created.is_none() {
            return Ok(Some(self.not_created()));
        }
        let mut queue = self.state.queue.clone();
        if change(&mut queue).is_err() {
            return Ok(Some(self.queue_changed(id)));
        }
        self.log_queue(ctx, queue).await?;
        Ok(None)
    }

    fn queue_changed(&self, id: &str) -> Option<Body> {
        failed(rt::ServiceError::from(SvcError::ThreadQueueChanged {
            thread: self.me.to_string(),
            id: id.to_owned(),
        }))
    }

    /// `thread.queue_send_now`: the message goes first and the queue goes
    /// on; with no turn running it is sent at once.
    async fn queue_send_now(
        &mut self,
        ctx: &Ctx,
        letter: &Letter,
        id: &str,
        rev: u64,
    ) -> Result<Option<Body>, ActorFault> {
        if let Some(refused) = self.queue_change(ctx, id, |q| q.send_now(id, rev)).await? {
            return Ok(refused);
        }
        if !self.asked
            && let ThreadReply::Failed { code, message } = self.send_next(ctx, letter.id).await?
        {
            return Ok(failed(rt::ServiceError::new(
                code,
                message,
                codes::next_step(code),
            )));
        }
        Ok(ok(pb::thread::QueueSendNowReply {}.encode_to_vec()))
    }

    /// `thread.pin`: logs `thread.pinned` when it changes.
    async fn pin(&mut self, ctx: &Ctx, pinned: bool) -> Result<Option<Body>, ActorFault> {
        if self.state.created.is_none() {
            return Ok(self.not_created());
        }
        if pinned != self.state.pinned {
            let ev = pb::thread::PinnedEvent { pinned };
            self.append(ctx, tk::PINNED, ev.encode_to_vec()).await?;
        }
        Ok(ok(pb::thread::PinReply {}.encode_to_vec()))
    }

    /// `thread.fork`: sends a `Fork` to a new top-level thread beside this
    /// one, which answers once it is created (`fork_answered`). Refused
    /// with `h7/thread_cannot_fork` when the backend cannot fork, the
    /// thread is not a top-level one, a turn runs, there is no session yet
    /// or `at_seq` would cut the conversation.
    fn fork(&mut self, ctx: &Ctx, letter: &Letter, req: pb::thread::ForkRequest) -> Option<Body> {
        let Some(created) = self.state.created.clone() else {
            return self.not_created();
        };
        if created.kind != ThreadKind::Thread || created.chain.len() != 1 || created.mirrored {
            return self.cannot_fork("only a top-level thread can be forked");
        }
        if !self.deps.host.can_fork(&created.backend) {
            return self.cannot_fork(format!(
                "the {} backend cannot fork a thread",
                created.backend
            ));
        }
        if self.state.turn_open {
            return self.cannot_fork("a turn is running; fork it when the turn ends");
        }
        let session = self
            .state
            .session_id
            .clone()
            .or_else(|| self.warm.as_ref().and_then(|w| w.session_id.clone()));
        let Some(session) = session else {
            return self.cannot_fork("it has no backend session yet");
        };
        let head = self.state.head_seq;
        let seq = match req.at_seq {
            None => head,
            Some(n) if n > head => {
                return self.cannot_fork(format!("entry {n} is not on this thread"));
            }
            // The backend forks the whole session: an entry before the
            // last turn would keep turns the fork must not have.
            Some(n) if n < self.state.turn_seq => {
                return self.cannot_fork(format!(
                    "only the whole conversation can be forked: from entry {} or later",
                    self.state.turn_seq
                ));
            }
            Some(n) => n,
        };
        let title = match req.title.as_deref().map(clean_title) {
            Some(t) if !t.is_empty() => t,
            _ if self.state.title.is_empty() => "fork".to_owned(),
            _ => clean_title(&format!("fork: {}", self.state.title)),
        };
        let child = match self
            .me
            .node_address()
            .child("thread", &MsgId::generate().to_string())
        {
            Ok(a) => a,
            Err(e) => return failed(rt::ServiceError::new("h7/internal", e.to_string(), "")),
        };
        let create = CreateThread {
            kind: ThreadKind::Thread,
            title,
            backend: created.backend.clone(),
            model: self.state.model.clone().or(created.model.clone()),
            mode: self.state.mode.clone().or(created.mode.clone()),
            cwd: created.cwd.clone(),
            background: false,
            mirrored: false,
            chain: created.chain.clone(),
        };
        let of = ForkOf {
            thread: self.me.clone(),
            seq,
            session,
        };
        let out = ctx.letter(
            child.clone(),
            Kind::Call,
            Body::local(ThreadMsg::Fork { create, of }),
        );
        let id = out.id;
        if let Err(e) = ctx.send_letter(out) {
            return failed(rt::ServiceError::new(
                codes::THREAD_NO_REPLY,
                format!("the fork {child} could not be reached: {e}"),
                codes::next_step(codes::THREAD_NO_REPLY),
            ));
        }
        // Only the sender and the id are needed to answer the call.
        let mut call = Envelope::new(
            Kind::Call,
            letter.from.clone(),
            letter.to.clone(),
            Body::local(()),
        );
        call.id = letter.id;
        self.forks.insert(id, PendingFork { call, child });
        None
    }

    /// The new thread answered its `Fork`: the caller gets its address,
    /// or the new thread's coded failure.
    pub(crate) fn fork_answered(
        &mut self,
        ctx: &Ctx,
        pending: PendingFork,
        from: &Address,
        body: Body,
    ) {
        let reply = match body.take::<ThreadReply>() {
            Ok(ThreadReply::Created { .. }) if *from == pending.child => {
                ok(pb::thread::ForkReply {
                    thread: pending.child.to_string(),
                }
                .encode_to_vec())
            }
            Ok(ThreadReply::Failed { code, message }) => {
                failed(rt::ServiceError::new(code, message, codes::next_step(code)))
            }
            _ => failed(rt::ServiceError::new(
                codes::THREAD_BAD_MESSAGE,
                format!(
                    "the fork {} sent an answer this thread cannot read",
                    pending.child
                ),
                codes::next_step(codes::THREAD_BAD_MESSAGE),
            )),
        };
        if let Some(reply) = reply
            && let Err(e) = ctx.reply(&pending.call, reply)
        {
            tracing::warn!(thread = %self.me, error = %e, "fork reply not delivered");
        }
    }
}
