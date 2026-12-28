//! The thread service's calls (`thread.toml`) that a thread actor serves
//! at its own address over the wire: `init` (from the threads service
//! only), `send`, `steer`, `interrupt`,
//! `approve`, `answer_question`, `rename`, `pin` and `fork`. The Warden has
//! checked each call's tool (`thread:send`, `thread:control`, ...) before
//! it gets here. Prompt replies keep their own path (`approve.rs`).

use std::collections::BTreeMap;
use std::path::PathBuf;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use h7_backend_contract::{Approval, Image};
use h7_backend_runtime::Input;
use h7_identity::{Level, Limits};
use h7_kernel::{ActorFault, Address, Body, Ctx, Envelope, Kind, Letter, MsgId};
use h7_services_api::errors::ThreadError as SvcError;
use h7_services_api::{pb, rt};
use prost::Message;

use crate::ThreadError;
use crate::actor::ThreadActor;
use crate::approve::{ALLOW, DENY, Said};
use crate::codes;
use crate::grants::{now_secs, root_limits};
use crate::kinds::thread as tk;
use crate::msg::{CreateThread, ForkOf, Say, ThreadKind, ThreadMsg, ThreadReply};

/// Most characters of a title; a longer one is cut.
pub const TITLE_CHARS: usize = 200;

/// The methods served here.
const SERVED: [&str; 9] = [
    "init",
    "send",
    "steer",
    "interrupt",
    "approve",
    "answer_question",
    "rename",
    "pin",
    "fork",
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

/// Whether `from` is the threads service of the node `thread` is on.
pub fn from_threads_service(from: &Address, thread: &Address) -> bool {
    thread
        .node_address()
        .child("svc", "threads")
        .is_ok_and(|svc| svc == *from)
}

fn bad_argument(what: &str, next: &'static str) -> Option<Body> {
    failed(rt::ServiceError::new("h7/bad_argument", what, next))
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

fn ok(reply: Vec<u8>) -> Option<Body> {
    Some(Body::wire(
        pb::common::Reply {
            result: Some(pb::common::reply::Result::Ok(reply)),
            ..pb::common::Reply::default()
        }
        .encode_to_vec(),
    ))
}

fn failed(e: rt::ServiceError) -> Option<Body> {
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

    fn not_created(&self) -> Option<Body> {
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
            "interrupt" => Ok(self.interrupt_call(letter).await),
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
                Ok(req) => Ok(self.fork(ctx, letter, req)),
                Err(e) => Ok(bad_request(e)),
            },
            other => Ok(failed(rt::ServiceError::unknown_method("thread", other))),
        }
    }

    /// `thread.init`: makes this thread for the threads service. Its limits
    /// are a person's own thread's, met with the ones lent by whoever asked
    /// for it: never looser than either (spec 8), but for the level of a
    /// thread a client starts (`init_thread`).
    async fn init_call(
        &mut self,
        ctx: &Ctx,
        letter: &Letter,
        req: pb::thread::InitRequest,
    ) -> Result<Option<Body>, ActorFault> {
        // The gate cannot see that `init` is for I0 callers only, so the
        // sender and its grant are checked here.
        let sender = self.deps.grants.verify_letter(&letter.grant);
        let trusted = from_threads_service(&letter.from, &self.me)
            && sender.is_some_and(|g| {
                g.effective.isolation == Level::I0 && g.effective.tools.allows("thread:init")
            });
        if !trusted {
            return Ok(failed(rt::ServiceError::new(
                "h7/denied",
                "only the threads service makes a thread",
                "call threads.create",
            )));
        }
        if self.state.created.is_some() {
            return Ok(failed(rt::ServiceError::from(SvcError::ThreadExists {
                thread: self.me.to_string(),
            })));
        }
        let c = match self.init_thread(req) {
            Ok(c) => c,
            Err(e) => return Ok(failed(e)),
        };
        Ok(match self.created(ctx, c, None).await? {
            ThreadReply::Failed { code, message } => {
                failed(rt::ServiceError::new(code, message, codes::next_step(code)))
            }
            _ => ok(pb::thread::InitReply {}.encode_to_vec()),
        })
    }

    /// The thread an `init` asks for, or why it cannot be made.
    fn init_thread(&self, req: pb::thread::InitRequest) -> Result<CreateThread, rt::ServiceError> {
        let bad = |what: &str| {
            rt::ServiceError::new("h7/bad_argument", what, "fix the argument and try again")
        };
        if ThreadKind::of(&self.me) != Some(ThreadKind::Thread) || self.me.depth() != 1 {
            return Err(bad("init makes top-level threads only"));
        }
        if req.parent.is_some() || req.forked_from.is_some() || req.from_seq.is_some() {
            return Err(bad(
                "init makes no child and no fork: use spawn_agent or fork",
            ));
        }
        if req.backend.trim().is_empty() {
            return Err(bad("the backend is empty"));
        }
        let cwd = PathBuf::from(&req.cwd);
        if !cwd.is_absolute() {
            return Err(bad("the folder is not a full path"));
        }
        let lent: Limits = serde_json::from_str(&req.creator_limits)
            .map_err(|_| bad("the creator's limits do not parse"))?;
        lent.validate()
            .map_err(|e| bad(&format!("the creator's limits: {e}")))?;
        if lent.owner != self.me.owner() {
            return Err(bad("the creator has another owner"));
        }
        let handle = lent.workspace.as_ref().map(|w| w.handle.to_string());
        if req.workspace != handle {
            return Err(bad("the workspace is not the creator's"));
        }
        let own = root_limits(
            self.me.owner(),
            lent.workspace.clone(),
            &self.deps.isolation,
            now_secs(),
        )
        .map_err(|e| coded(&e))?;
        let mut limits = own.meet(&lent);
        // A client links at I1, but a thread it starts is the person's own:
        // it runs at `[isolation] default`, so its shells work. A client
        // paired stricter than I1 keeps its level.
        let by_client = req
            .creator
            .parse::<Address>()
            .is_ok_and(|c| matches!(c.pairs().next(), Some(("client", _))));
        if by_client && lent.isolation == Level::I1 {
            limits.isolation = own.isolation;
        }
        // The thread outlives the link its creator's grant was minted for;
        // the scope stays what was lent.
        limits.expires_at = own.expires_at;
        Ok(CreateThread {
            kind: ThreadKind::Thread,
            title: clean_title(&req.title.unwrap_or_default()),
            backend: req.backend,
            model: req.model.filter(|m| !m.is_empty()),
            mode: None,
            cwd,
            background: false,
            mirrored: false,
            chain: vec![limits],
        })
    }

    /// `thread.send`: logs the message, starts a turn or queues behind the
    /// running one, and answers with the message's entry.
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
        Ok(match self.say_call(ctx, letter, say).await? {
            Ok(seq) => ok(pb::thread::SendReply { seq }.encode_to_vec()),
            Err(refused) => refused,
        })
    }

    /// `thread.steer`: a message without images. Backends read one sent
    /// during a turn as soon as they can.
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
        Ok(match self.say_call(ctx, letter, say).await? {
            Ok(_) => ok(pb::thread::SteerReply {}.encode_to_vec()),
            Err(refused) => refused,
        })
    }

    /// A person's message: its entry's seq, or the refusal to answer with.
    async fn say_call(
        &mut self,
        ctx: &Ctx,
        letter: &Letter,
        say: Say,
    ) -> Result<Result<u64, Option<Body>>, ActorFault> {
        if say.text.trim().is_empty() && say.images.is_empty() {
            return Ok(Err(bad_argument("the message is empty", "write a message")));
        }
        let (reply, seq) = self.on_person_say(ctx, say, letter.id).await?;
        Ok(match reply {
            ThreadReply::Failed { code, message } => Err(failed(rt::ServiceError::new(
                code,
                message,
                codes::next_step(code),
            ))),
            _ => Ok(seq),
        })
    }

    /// `thread.interrupt`: stops the running turn; with none, nothing.
    async fn interrupt_call(&mut self, letter: &Letter) -> Option<Body> {
        if self.state.created.is_none() {
            return self.not_created();
        }
        if let Some(hot) = &self.hot
            && let Err(e) = hot.send(Input::Interrupt, Some(letter.id)).await
        {
            return failed(coded(&ThreadError::Session {
                addr: self.me.clone(),
                code: e.code(),
                source: ThreadError::source_of(e),
            }));
        }
        ok(pb::thread::InterruptReply {}.encode_to_vec())
    }

    fn no_request(request_id: String) -> Option<Body> {
        failed(rt::ServiceError::from(SvcError::ThreadNoRequest {
            request_id,
        }))
    }

    /// `thread.approve`: `allow` (with `edited_json`, that input instead,
    /// which the Warden checks like the agent's own) or `deny`. It never
    /// keeps a rule or changes the mode: those are the prompt's `always:`
    /// answers and the catalog's.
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
            _ => {
                return Ok(bad_argument(
                    "decision is allow or deny",
                    "answer allow or deny",
                ));
            }
        };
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
            mode: created.mode.clone(),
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
