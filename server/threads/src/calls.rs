//! The thread service's calls (`thread.toml`) that a thread actor serves
//! at its own address over the wire: `init`, `send`, `steer`,
//! `interrupt`, `approve`, `answer_question`, `close`, `rename`, `pin`,
//! `fork`, the send queue's `queue_edit`, `queue_withdraw`, `queue_move`
//! and `queue_send_now` (`queue.rs`), the settings `set_model`,
//! `set_mode`, `set_effort` and `swap_backend` (`settings.rs`), the route
//! `set_route` (`route.rs`), `use_account` and `account` (`account.rs`), and
//! the context chips `attach_context` and `remove_context` (`context.rs`). The
//! Warden has checked each call's tool (`thread:init`, `thread:send`,
//! `thread:control`, ...) before it gets here. Prompt replies keep their own path (`approve.rs`).

use std::collections::BTreeMap;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use h7_backend_contract::{Approval, Image};
use h7_backend_runtime::Input;
use h7_identity::ACCOUNTS_USE;
use h7_kernel::{ActorFault, Address, Body, Ctx, Envelope, Grant, Kind, Letter, MsgId};
use h7_services_api::errors::ThreadError as SvcError;
use h7_services_api::{pb, rt};
use prost::Message;

use crate::ThreadError;
use crate::actor::{Delivery, ThreadActor};
use crate::approval::gate::RuleScope;
use crate::approve::{ALLOW, ALWAYS, DENY, Said};
use crate::codes;
use crate::grants::now_secs;
use crate::kinds::thread as tk;
use crate::msg::{CreateThread, ForkOf, Say, ThreadKind, ThreadMsg, ThreadReply};
use crate::queue::{Queue, QueueRefusal};
use crate::signals::TierEvent;

/// Most characters of a title; a longer one is cut.
pub const TITLE_CHARS: usize = 200;

/// The methods served here.
const SERVED: [&str; 23] = [
    "init",
    "send",
    "steer",
    "interrupt",
    "approve",
    "answer_question",
    "close",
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
    "use_account",
    "account",
    "set_route",
    "attach_context",
    "remove_context",
];

/// The media type of an image a client sent, from its first bytes: the
/// call carries the bytes alone.
fn media_type(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => Some("image/png"),
        [0xff, 0xd8, 0xff, ..] => Some("image/jpeg"),
        [b'G', b'I', b'F', b'8', ..] => Some("image/gif"),
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => Some("image/webp"),
        _ => None,
    }
}

fn bad_argument(what: &str, next: &'static str) -> Option<Body> {
    failed(rt::ServiceError::new(
        h7_errors::codes::BAD_ARGUMENT.as_str(),
        what,
        next,
    ))
}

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

pub(crate) fn bad_request(e: prost::DecodeError) -> Option<Body> {
    failed(rt::ServiceError::bad_request(e))
}

/// A thread system error as the service error a client reads.
pub(crate) fn coded(e: &ThreadError) -> rt::ServiceError {
    rt::ServiceError::new(e.code(), e.to_string(), e.next_step())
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
            "init" => match pb::thread::InitRequest::decode(args) {
                Ok(req) => self.init_call(ctx, letter, req).await,
                Err(e) => Ok(bad_request(e)),
            },
            "send" => match pb::thread::SendRequest::decode(args) {
                Ok(req) => self.send_call(ctx, letter, req).await,
                Err(e) => Ok(bad_request(e)),
            },
            "steer" => match pb::thread::SteerRequest::decode(args) {
                Ok(req) => self.steer_call(ctx, letter, req.text).await,
                Err(e) => Ok(bad_request(e)),
            },
            "interrupt" => self.interrupt_call(ctx, letter).await,
            "close" => match pb::thread::CloseRequest::decode(args) {
                Ok(req) => self.close_call(ctx, req).await,
                Err(e) => Ok(bad_request(e)),
            },
            "approve" => match pb::thread::ApproveRequest::decode(args) {
                Ok(req) => self.approve_call(ctx, letter, req).await,
                Err(e) => Ok(bad_request(e)),
            },
            "answer_question" => match pb::thread::AnswerQuestionRequest::decode(args) {
                Ok(req) => self.answer_call(ctx, letter, req).await,
                Err(e) => Ok(bad_request(e)),
            },
            "rename" => match pb::thread::RenameRequest::decode(args) {
                Ok(req) => self.rename(ctx, &req.title).await,
                Err(e) => Ok(bad_request(e)),
            },
            "pin" => match pb::thread::PinRequest::decode(args) {
                Ok(req) => self.pin(ctx, req.pinned).await,
                Err(e) => Ok(bad_request(e)),
            },
            "fork" => match pb::thread::ForkRequest::decode(args) {
                Ok(req) => self.fork(ctx, letter, req).await,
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
                Ok(req) => self.set_model(ctx, letter, &req.model).await,
                Err(e) => Ok(bad_request(e)),
            },
            "set_mode" => match pb::thread::SetModeRequest::decode(args) {
                Ok(req) => self.set_mode(ctx, letter.trace(), &req.mode).await,
                Err(e) => Ok(bad_request(e)),
            },
            "set_effort" => match pb::thread::SetEffortRequest::decode(args) {
                Ok(req) => self.set_effort(ctx, letter.trace(), &req.effort).await,
                Err(e) => Ok(bad_request(e)),
            },
            "swap_backend" => match pb::thread::SwapBackendRequest::decode(args) {
                Ok(req) => self.swap_backend(ctx, letter, req).await,
                Err(e) => Ok(bad_request(e)),
            },
            "set_route" => match pb::thread::SetRouteRequest::decode(args) {
                Ok(req) => self.set_route(ctx, letter, req).await,
                Err(e) => Ok(bad_request(e)),
            },
            "use_account" => self.use_account(ctx, letter, args).await,
            "account" => self.which_account().await,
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

    /// `thread.init`: creates the thread, for the threads service
    /// (`threads.create`), which alone holds `thread:init` and names who
    /// asked and that caller's verified limits. The thread's grant is no
    /// looser than those limits (spec 8). A child or a fork is made with
    /// `spawn_agent` and `fork`, not here.
    async fn init_call(
        &mut self,
        ctx: &Ctx,
        letter: &Letter,
        req: pb::thread::InitRequest,
    ) -> Result<Option<Body>, ActorFault> {
        let threads = self.me.node_address().child("svc", "threads");
        if threads.ok().as_ref() != Some(&letter.from) {
            return Ok(failed(coded(&ThreadError::BadMessage {
                addr: self.me.clone(),
                what: "only the threads service creates a thread",
            })));
        }
        if self.state.created.is_some() {
            return Ok(failed(coded(&ThreadError::Exists {
                addr: self.me.clone(),
            })));
        }
        if ThreadKind::of(&self.me) != Some(ThreadKind::Thread) || self.me.depth() != 1 {
            return Ok(bad_argument(
                "init creates a top-level thread only",
                "start a child with spawn_agent, or fork a thread",
            ));
        }
        if req.parent.is_some() || req.forked_from.is_some() || req.from_seq.is_some() {
            return Ok(bad_argument(
                "init does not make a child or a fork",
                "start a child with spawn_agent, or fork a thread",
            ));
        }
        let Ok(mut limits) = serde_json::from_str::<h7_identity::Limits>(&req.creator_limits)
        else {
            return Ok(bad_argument(
                "creator_limits are not the creator's limits",
                "create the thread through threads.create",
            ));
        };
        if limits.owner != self.me.owner() {
            return Ok(failed(coded(&ThreadError::Wider {
                addr: self.me.clone(),
                why: "the creator's limits are another owner's",
            })));
        }
        if req.backend.trim().is_empty() || req.cwd.trim().is_empty() {
            return Ok(bad_argument(
                "a thread needs a backend and a folder",
                "name the backend and the folder",
            ));
        }
        // Which account a thread is on is the user's choice, in one call.
        if req.backend.contains('.') {
            return Ok(bad_argument(
                "a new thread names a backend, not an account",
                "name the backend, then type /account in the thread",
            ));
        }
        // No thread chooses the user's accounts, whoever starts it.
        limits.tools = limits.tools.without(ACCOUNTS_USE);
        // The grant is minted again from the logged chain at every wake:
        // it lives as long as a thread's own root grant, never wider.
        limits.expires_at = crate::grants::root_expiry(now_secs());
        let create = CreateThread {
            kind: ThreadKind::Thread,
            title: req.title.as_deref().map(clean_title).unwrap_or_default(),
            backend: req.backend,
            model: req.model.filter(|m| !m.trim().is_empty()),
            mode: None,
            cwd: std::path::PathBuf::from(req.cwd),
            background: false,
            mirrored: false,
            chain: vec![limits],
            seen: Vec::new(),
        };
        Ok(match self.log_created(ctx, create, None, None).await? {
            ThreadReply::Created { .. } => ok(pb::thread::InitReply {}.encode_to_vec()),
            ThreadReply::Failed { code, message } => {
                failed(rt::ServiceError::new(code, message, codes::next_step(code)))
            }
            _ => failed(coded(&ThreadError::BadMessage {
                addr: self.me.clone(),
                what: "the create gave no answer",
            })),
        })
    }

    /// `thread.send`: starts a turn, or queues behind the running one (or
    /// behind older queued messages). The reply names the message's entry
    /// when it went at once, its queue item when it waits.
    async fn send_call(
        &mut self,
        ctx: &Ctx,
        letter: &Letter,
        req: pb::thread::SendRequest,
    ) -> Result<Option<Body>, ActorFault> {
        let mut images = Vec::with_capacity(req.images.len());
        for bytes in &req.images {
            let Some(media_type) = media_type(bytes) else {
                return Ok(bad_argument(
                    "an image is not a PNG, JPEG, GIF or WebP",
                    "send the picture in one of those formats",
                ));
            };
            images.push(Image {
                media_type: media_type.to_owned(),
                data: STANDARD.encode(bytes),
            });
        }
        let say = Say {
            text: req.text,
            images,
        };
        if let Some(refused) = self.check_message(&say) {
            return Ok(refused);
        }
        let origin = origin_of(letter);
        let delivery = self.say(ctx, say, letter.trace(), origin).await?;
        Ok(self.delivered(&letter.grant, delivery, |seq, queued| {
            pb::thread::SendReply { seq, queued }.encode_to_vec()
        }))
    }

    /// `thread.steer`: text for the running turn. It skips the queue and
    /// goes to the session at once, as 0.5's steer did; with no turn
    /// running it starts one.
    async fn steer_call(
        &mut self,
        ctx: &Ctx,
        letter: &Letter,
        text: String,
    ) -> Result<Option<Body>, ActorFault> {
        let say = Say {
            text,
            images: Vec::new(),
        };
        if let Some(refused) = self.check_message(&say) {
            return Ok(refused);
        }
        if self.account_waits() {
            // Whether a turn is open is read as of now.
            self.drain(ctx).await?;
            self.sync_state().await?;
        }
        let delivery = match self.say_checks() {
            Some(refused) => Delivery::Refused(refused),
            // No turn to steer: a message like any other, and that one is
            // for the account the thread moves to.
            None if self.account_waits() && !self.state.turn_open => {
                self.say(ctx, say, letter.trace(), origin_of(letter))
                    .await?
            }
            None => {
                let origin = origin_of(letter);
                self.send_now(ctx, say, letter.trace(), origin).await?
            }
        };
        Ok(self.delivered(&letter.grant, delivery, |_, _| {
            pb::thread::SteerReply {}.encode_to_vec()
        }))
    }

    /// An empty message is refused before anything is logged.
    fn check_message(&self, say: &Say) -> Option<Option<Body>> {
        if say.text.trim().is_empty() && say.images.is_empty() {
            return Some(bad_argument("the message is empty", "write a message"));
        }
        None
    }

    /// The answer to a `send` or `steer` (`reply` builds the ok bytes from
    /// the entry's seq and the queue item's id).
    fn delivered(
        &self,
        grant: &Grant,
        delivery: Delivery,
        reply: impl FnOnce(u64, Option<String>) -> Vec<u8>,
    ) -> Option<Body> {
        let bytes = match delivery {
            Delivery::Sent { seq } => reply(seq, None),
            Delivery::Queued { id } => reply(0, Some(id)),
            Delivery::Refused(e) => return failed(self.coded_for(grant, &e)),
        };
        self.deps.tiers.tier(TierEvent::Active {
            thread: self.me.clone(),
        });
        ok(bytes)
    }

    /// [`coded`], with the login folder for a client that may see it.
    fn coded_for(&self, grant: &Grant, e: &ThreadError) -> rt::ServiceError {
        match self.may_use_accounts(grant) {
            true => rt::ServiceError::new(e.code(), e.with_paths(), e.next_step()),
            false => coded(e),
        }
    }

    /// Whether the sender may choose accounts, and see where their folders
    /// are.
    pub(crate) fn may_use_accounts(&self, grant: &Grant) -> bool {
        let grant = self.deps.grants.verify_letter(grant);
        grant.is_some_and(|g| g.effective.tools.allows(ACCOUNTS_USE))
    }

    /// `thread.interrupt`: pauses the queue and stops the running turn;
    /// with no turn, nothing more.
    async fn interrupt_call(
        &mut self,
        ctx: &Ctx,
        letter: &Letter,
    ) -> Result<Option<Body>, ActorFault> {
        if self.state.created.is_none() {
            return Ok(self.not_created());
        }
        self.pause_queue(ctx).await?;
        if let Some(hot) = &self.hot
            && let Err(e) = hot.send(Input::Interrupt, Some(letter.trace())).await
        {
            return Ok(failed(coded(&ThreadError::Session {
                addr: self.me.clone(),
                code: e.code(),
                source: ThreadError::source_of(e),
            })));
        }
        Ok(ok(pb::thread::InterruptReply {}.encode_to_vec()))
    }

    /// `thread.close`: ends the thread's session as 0.5's `session.close`
    /// did. The backend stops (its session is kept, warm), open asks are
    /// withdrawn, the queue pauses and keeps its messages, and
    /// `thread.closed` is logged. The thread stays listed with its log; a
    /// later `send` continues it, as reopening a closed chat did in 0.5.
    async fn close_call(
        &mut self,
        ctx: &Ctx,
        req: pb::thread::CloseRequest,
    ) -> Result<Option<Body>, ActorFault> {
        let Some(created) = &self.state.created else {
            return Ok(self.not_created());
        };
        if created.mirrored {
            return Ok(failed(coded(&ThreadError::BadMessage {
                addr: self.me.clone(),
                what: "a mirrored subagent ends with its parent's CLI",
            })));
        }
        self.pause_queue(ctx).await?;
        self.cool(ctx, "closed").await?;
        let reason = req
            .reason
            .as_deref()
            .map(clean_title)
            .filter(|r| !r.is_empty())
            .unwrap_or_else(|| "closed".to_owned());
        let ev = pb::thread::ClosedEvent { reason };
        self.append(ctx, tk::CLOSED, ev.encode_to_vec()).await?;
        Ok(ok(pb::thread::CloseReply {}.encode_to_vec()))
    }

    fn no_request(request_id: String) -> Option<Body> {
        failed(rt::ServiceError::from(SvcError::ThreadNoRequest {
            request_id,
        }))
    }

    /// `thread.approve`: `allow` (with `edited_json`, that input instead,
    /// which the Warden checks like the agent's own), `deny`, or one of the
    /// `always:<scope>` choices the approval's prompt offers, which allows
    /// and keeps the rule as the prompt's answer would. It never changes
    /// the mode: that is the catalog's.
    async fn approve_call(
        &mut self,
        ctx: &Ctx,
        letter: &Letter,
        req: pb::thread::ApproveRequest,
    ) -> Result<Option<Body>, ActorFault> {
        if self.state.created.is_none() {
            return Ok(self.not_created());
        }
        if req.mode.as_deref().is_some_and(|m| !m.is_empty()) {
            return Ok(bad_argument(
                "an approval does not change the mode",
                "approve without a mode, then choose the mode",
            ));
        }
        let Some((id, ask)) = self.open_ask(&req.request_id, false) else {
            return Ok(Self::no_request(req.request_id));
        };
        let mut kept = None;
        let approval = match (req.decision.as_str(), req.edited_json.as_deref()) {
            (ALLOW, None) => Approval::Allow,
            (ALLOW, Some(edited)) => {
                let Ok(input) = serde_json::from_str::<serde_json::Value>(edited) else {
                    return Ok(bad_argument(
                        "edited_json is not JSON",
                        "send the tool's whole input as JSON",
                    ));
                };
                if let Err(refusal) = self.check_edited(&ask.tool, &input) {
                    return Ok(failed(rt::ServiceError::new(
                        refusal.code,
                        refusal.reason,
                        "change the input, or deny it",
                    )));
                }
                Approval::AllowEdited(input)
            }
            (DENY, _) => Approval::Deny(match req.reason.filter(|r| !r.trim().is_empty()) {
                Some(reason) => reason,
                None => format!("{}: denied by {}", codes::APPROVAL_DENIED, letter.from),
            }),
            (d, None) if d.starts_with(ALWAYS) => {
                let offered = (d.strip_prefix(ALWAYS))
                    .and_then(RuleScope::parse)
                    .filter(|s| ask.offer.as_ref().is_some_and(|o| o.scopes.contains(s)));
                let Some(scope) = offered else {
                    return Ok(bad_argument(
                        "this approval does not offer that always scope",
                        "answer allow, deny, or an always: choice its prompt lists",
                    ));
                };
                kept = Some(scope);
                Approval::Allow
            }
            _ => {
                return Ok(bad_argument(
                    "decision is allow, deny or always:<scope>",
                    "answer allow or deny",
                ));
            }
        };
        if let Some(scope) = kept {
            self.keep(ctx, &ask, scope).await;
        }
        let allows = !matches!(approval, Approval::Deny(_));
        let said = Said {
            answer: Some(req.decision),
            by: Some(letter.from.to_string()),
            input: Input::Approval {
                request_id: ask.request_id,
                approval,
                mode: None,
            },
            allows,
        };
        self.answer_ask(ctx, &id, said).await?;
        Ok(ok(pb::thread::ApproveReply {}.encode_to_vec()))
    }

    /// `thread.answer_question`: the answers by question, of the questions
    /// that were asked.
    async fn answer_call(
        &mut self,
        ctx: &Ctx,
        letter: &Letter,
        req: pb::thread::AnswerQuestionRequest,
    ) -> Result<Option<Body>, ActorFault> {
        if self.state.created.is_none() {
            return Ok(self.not_created());
        }
        let Some((id, ask)) = self.open_ask(&req.request_id, true) else {
            return Ok(Self::no_request(req.request_id));
        };
        let answers: BTreeMap<String, String> = req.answers.into_iter().collect();
        if let Some(other) = answers.keys().find(|q| !ask.questions.contains(q)) {
            return Ok(bad_argument(
                &format!("nobody asked {other:?}"),
                "answer the questions as they were asked",
            ));
        }
        let said = Said {
            answer: Some(answers.values().cloned().collect::<Vec<_>>().join("\n")),
            by: Some(letter.from.to_string()),
            input: Input::Answer {
                request_id: ask.request_id,
                answers,
            },
            allows: false,
        };
        self.answer_ask(ctx, &id, said).await?;
        Ok(ok(pb::thread::AnswerQuestionReply {}.encode_to_vec()))
    }

    /// `thread.rename`: logs `thread.renamed` (the title the tree shows).
    async fn rename(&mut self, ctx: &Ctx, title: &str) -> Result<Option<Body>, ActorFault> {
        if self.state.created.is_none() {
            return Ok(self.not_created());
        }
        let title = clean_title(title);
        if title.is_empty() {
            return Ok(failed(rt::ServiceError::new(
                h7_errors::codes::BAD_ARGUMENT.as_str(),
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
        let held = (self.state.queue.items().iter()).any(|i| i.id == id && i.held);
        if held && !self.holds_accounts(letter) {
            return Ok(failed(rt::ServiceError::from(SvcError::ThreadQueueHeld {
                thread: self.me.to_string(),
                id: id.to_owned(),
            })));
        }
        if let Some(refused) = self.queue_change(ctx, id, |q| q.send_now(id, rev)).await? {
            return Ok(refused);
        }
        if self.account_waits() {
            // It is for the account the thread moves to: first, once there.
            self.held = true;
        } else if !self.asked
            && let Err(e) = self.send_next(ctx, letter.trace()).await?
        {
            return Ok(failed(self.coded_for(&letter.grant, &e)));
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
    /// or `at_seq` would cut the conversation. Nor while a seed is due: the
    /// applied route's native session is what is forked.
    async fn fork(
        &mut self,
        ctx: &Ctx,
        letter: &Letter,
        req: pb::thread::ForkRequest,
    ) -> Result<Option<Body>, ActorFault> {
        let Some(created) = self.state.created.clone() else {
            return Ok(self.not_created());
        };
        if created.kind != ThreadKind::Thread || created.chain.len() != 1 || created.mirrored {
            return Ok(self.cannot_fork("only a top-level thread can be forked"));
        }
        if !self.deps.host.can_fork(&created.backend) {
            return Ok(self.cannot_fork(format!(
                "the {} backend cannot fork a thread",
                crate::account::provider(&created.backend)
            )));
        }
        if self.state.turn_open {
            return Ok(self.cannot_fork("a turn is running; fork it when the turn ends"));
        }
        // The applied route's native session is what is forked. While a
        // seed is due it lacks the history the seed would send.
        if self.state.seed_due.is_some() {
            return Ok(self.cannot_fork(format!(
                "send a message first, so {} has this thread's history",
                self.backend_name()
            )));
        }
        let session = self
            .state
            .session_id()
            .map(str::to_owned)
            .or_else(|| self.warm.as_ref().and_then(|w| w.session_id.clone()));
        let Some(session) = session else {
            return Ok(self.cannot_fork("it has no backend session yet"));
        };
        let head = self.state.head_seq;
        let seq = match req.at_seq {
            None => head,
            Some(n) if n > head => {
                return Ok(self.cannot_fork(format!("entry {n} is not on this thread")));
            }
            // The backend forks the whole session: an entry before the
            // last turn would keep turns the fork must not have.
            Some(n) if n < self.state.turn_seq => {
                return Ok(self.cannot_fork(format!(
                    "only the whole conversation can be forked: from entry {} or later",
                    self.state.turn_seq
                )));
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
            Err(e) => {
                return Ok(failed(rt::ServiceError::new(
                    h7_errors::codes::INTERNAL.as_str(),
                    e.to_string(),
                    "",
                )));
            }
        };
        let seen = match self.told().await {
            Ok(told) => told.into_iter().collect(),
            Err(e) => return Ok(failed(coded(&e))),
        };
        let create = CreateThread {
            kind: ThreadKind::Thread,
            title,
            backend: self.state.login(),
            model: self.state.route().and_then(|r| r.model.clone()),
            mode: self.state.mode.clone().or(created.mode.clone()),
            cwd: created.cwd.clone(),
            background: false,
            mirrored: false,
            chain: created.chain.clone(),
            seen,
        };
        let of = ForkOf {
            thread: self.me.clone(),
            seq,
            session,
            behind: self.state.behind(),
            person: self.state.person,
        };
        let out = ctx.letter(
            child.clone(),
            Kind::Call,
            Body::local(ThreadMsg::Fork { create, of }),
        );
        let id = out.id;
        if let Err(e) = ctx.send_letter(out) {
            return Ok(failed(rt::ServiceError::new(
                codes::THREAD_NO_REPLY,
                format!("the fork {child} could not be reached: {e}"),
                codes::next_step(codes::THREAD_NO_REPLY),
            )));
        }
        // The fork starts with this thread's setting values. Only once the
        // letter is sent, so a fork that never starts leaves nothing behind.
        self.deps.follower.forked(&self.me, &child);
        // Only the sender and the id are needed to answer the call.
        let mut call = Envelope::new(
            Kind::Call,
            letter.from.clone(),
            letter.to.clone(),
            Body::local(()),
        );
        call.id = letter.id;
        self.forks.insert(id, PendingFork { call, child });
        Ok(None)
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

/// Who sent a `send` or `steer`: a plugin, else the person.
fn origin_of(letter: &Letter) -> pb::thread::SendOrigin {
    match h7_warden::ActorKind::of(&letter.from) {
        h7_warden::ActorKind::Plugin => pb::thread::SendOrigin::Plugin,
        _ => pb::thread::SendOrigin::Person,
    }
}
