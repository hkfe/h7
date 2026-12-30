//! Child threads (spec 7.2): spawns that wait for a slot, finished
//! children, and the CLI's own subagents as mirrored children.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, PoisonError};

use h7_backend_contract::TurnStatus;
use h7_backend_runtime::hot::Children;
use h7_kernel::store::{ActorStore, NewEntry};
use h7_kernel::{ActorFault, Address, Body, Ctx, Kind, SendError};
use h7_services_api::pb;
use h7_warden::{Budgets, budget_chain};
use prost::Message;

use crate::ThreadError;
use crate::actor::ThreadActor;
use crate::codes;
use crate::grants::{child_limits, mirrored_limits};
use crate::kinds::{backend::stored, thread as tk};
use crate::msg::{
    ChildAsk, ChildDone, CreateThread, Say, SpawnChild, ThreadKind, ThreadMsg, ThreadReply, Tier,
};
use crate::seen::state_at;
use crate::session::TAP_CAPACITY;
use crate::signals::TierEvent;
use crate::state::Status;

/// `thread.child_done` status of a queued spawn a restart lost.
const DROPPED: &str = "dropped";
/// `thread.child_done` status of a queued spawn that could not start.
const REFUSED: &str = "refused";
/// `thread.child_done` status of a child that answered its parent's
/// `Create` or `Say` with a failure.
const FAILED: &str = "failed";
/// `thread.child_done` status of a child whose turn was cut off.
const STOPPED: &str = "stopped";

/// Where a child starts: worked out when it is asked for, as the thread can
/// move while it waits for a slot.
#[derive(Clone, Debug)]
pub(crate) struct Place {
    pub(crate) login: String,
    /// The logins that have the text of its prompt.
    pub(crate) told: BTreeSet<String>,
}

/// Subagents the CLI opened that the actor has not created yet. Bounded
/// (`TAP_CAPACITY`) and without repeats: a noisy CLI stream cannot grow it
/// without limit.
#[derive(Debug, Default)]
pub struct Opened {
    /// Child address and whether the CLI hides it (opaque), oldest first.
    pub list: Vec<(Address, bool)>,
    /// Subagents left out because the list was full.
    pub lost: usize,
}

/// Plan 6B calls `opened` from the session's pump; the actor creates the
/// child on its next drain (or when it cools).
pub struct ThreadChildren {
    opened: Arc<Mutex<Opened>>,
}

impl ThreadChildren {
    pub fn new(opened: Arc<Mutex<Opened>>) -> ThreadChildren {
        ThreadChildren { opened }
    }
}

impl Children for ThreadChildren {
    fn opened(&self, child: &Address, _parent: &Address, opaque: bool) {
        let mut opened = self.opened.lock().unwrap_or_else(PoisonError::into_inner);
        if opened.list.iter().any(|(c, _)| c == child) {
            return;
        }
        if opened.list.len() >= TAP_CAPACITY {
            opened.lost = opened.lost.saturating_add(1);
            return;
        }
        opened.list.push((child.clone(), opaque));
    }
}

/// A failed send to a child as a coded error: a Warden refusal keeps the
/// Warden's code, anything else is `h7/spawn_refused`.
fn send_failure(child: &Address, e: SendError) -> ThreadError {
    let (code, reason) = match e {
        SendError::Refused { code, message } => (code, message),
        SendError::Busy { .. } => (
            codes::SPAWN_REFUSED,
            "the child's mailbox is full".to_owned(),
        ),
        SendError::NoRoute { .. } => (codes::SPAWN_REFUSED, "no route to the child".to_owned()),
        SendError::Stopped => (
            codes::SPAWN_REFUSED,
            "the server is shutting down".to_owned(),
        ),
    };
    ThreadError::Spawn {
        child: child.clone(),
        code,
        reason,
    }
}

/// The end of a subagent whose process is gone.
fn interrupted(child: &Address) -> Vec<u8> {
    pb::thread::AgentEndedEvent {
        child: child.to_string(),
        status: pb::thread::AgentStatus::Interrupted as i32,
        result: String::new(),
    }
    .encode_to_vec()
}

impl ThreadActor {
    /// Creates the subagents the CLI opened since the last drain: mirrored,
    /// background, the parent's chain plus `mirrored_limits` per missing
    /// level, sent with this thread's own grant.
    pub(crate) async fn open_mirrored(&mut self, ctx: &Ctx) -> Result<(), ActorFault> {
        let opened =
            std::mem::take(&mut *self.opened.lock().unwrap_or_else(PoisonError::into_inner));
        if opened.lost > 0 {
            self.notice(
                codes::SPAWN_REFUSED,
                format!(
                    "{} subagents the CLI opened are not shown: too many at once",
                    opened.lost
                ),
            );
        }
        let Some(created) = self.state.created.clone() else {
            return Ok(());
        };
        let Some(last) = created.chain.last() else {
            return Ok(());
        };
        for (child, opaque) in opened.list {
            // A subagent this thread already has (an earlier turn opened
            // it) needs no second `Create`.
            if !child.is_within(&self.me)
                || child == self.me
                || self.state.children.contains_key(&child)
            {
                continue;
            }
            let Some(kind) = ThreadKind::of(&child) else {
                let e = ThreadError::Spawn {
                    child: child.clone(),
                    code: codes::SPAWN_REFUSED,
                    reason: "the subagent's address is not a thread kind".into(),
                };
                self.notice(codes::SPAWN_REFUSED, e.to_string());
                continue;
            };
            let mut chain = created.chain.clone();
            while chain.len() < child.depth() {
                chain.push(mirrored_limits(last));
            }
            let create = CreateThread {
                kind,
                title: if opaque {
                    "subagents".into()
                } else {
                    String::new()
                },
                backend: created.backend.clone(),
                model: None,
                mode: None,
                cwd: created.cwd.clone(),
                background: true,
                mirrored: true,
                chain,
                seen: Vec::new(),
            };
            if let Err(e) = ctx.send(
                child.clone(),
                Kind::Call,
                Body::local(ThreadMsg::Create(create)),
            ) {
                self.notice(codes::SPAWN_REFUSED, send_failure(&child, e).to_string());
            }
        }
        Ok(())
    }

    /// No process runs: the subagents of the last one ended with it. The
    /// log says so, in both threads, as it does of any other end.
    pub(crate) async fn end_mirrored(&mut self, ctx: &Ctx) -> Result<(), ActorFault> {
        self.sync_state().await?;
        // The process that runs a subagent is its parent's.
        if self.state.created.as_ref().is_none_or(|c| c.mirrored) {
            return Ok(());
        }
        // One that ended can have left its own subagents running.
        let children = self.state.children.iter();
        let had: Vec<(Address, bool)> = children
            .filter(|(_, c)| c.mirrored && (c.ran || c.done.is_none()))
            .map(|(child, c)| (child.clone(), c.done.is_none()))
            .collect();
        for (child, open) in had {
            self.end_below(&child).await?;
            if open {
                let ev = interrupted(&child);
                self.write_to(&child, ev.clone()).await?;
                self.append(ctx, stored::AGENT_ENDED, ev).await?;
            }
        }
        Ok(())
    }

    /// Ends the open subagents of the subagent `top`, and theirs. Only the
    /// logs of the one that started it and its own name such a one.
    async fn end_below(&self, top: &Address) -> Result<(), ActorFault> {
        let mut look = vec![top.clone()];
        while let Some(of) = look.pop() {
            let (store, facts) = (&self.deps.store, self.deps.facts.as_ref());
            let state = state_at(store, facts, &of, u64::MAX).await;
            let state = state.map_err(|e| ActorFault::failed(e.code(), e))?;
            let children = state.map(|s| s.children).unwrap_or_default();
            for (child, info) in children {
                // Below itself only: a log cannot send this round in circles.
                if !info.mirrored || child == of || !child.is_within(&of) {
                    continue;
                }
                if info.done.is_none() {
                    self.write_to(&child, interrupted(&child)).await?;
                    self.write_to(&of, interrupted(&child)).await?;
                }
                look.push(child);
            }
        }
        Ok(())
    }

    async fn write_to(&self, at: &Address, ended: Vec<u8>) -> Result<(), ActorFault> {
        let entry = NewEntry::new(at.clone(), stored::AGENT_ENDED, ended);
        ActorStore::append(self.deps.store.logs(), at, &entry).await?;
        Ok(())
    }

    pub(crate) async fn children_msg(
        &mut self,
        ctx: &Ctx,
        msg: ThreadMsg,
        from: &Address,
    ) -> Result<ThreadReply, ActorFault> {
        match msg {
            ThreadMsg::Spawn(s) => self.spawn(ctx, s).await,
            ThreadMsg::ChildDone(d) => self.child_done(ctx, d, from).await,
            _ => Ok(ThreadReply::Accepted),
        }
    }

    /// Children this thread may run at once (its grant's `concurrency`).
    fn cap(&self) -> Option<u32> {
        self.state
            .created
            .as_ref()
            .and_then(|c| c.chain.last())
            .and_then(|l| l.concurrency)
    }

    fn full(&self) -> bool {
        self.cap()
            .is_some_and(|cap| self.state.open_children() >= cap)
    }

    /// What the spawn asks, plus the swarm mark for a workflow's children.
    fn child_ask(&self, s: &SpawnChild) -> ChildAsk {
        let mut ask = s.ask.clone();
        ask.swarm_worker |= ThreadKind::of(&self.me) == Some(ThreadKind::Workflow);
        ask
    }

    async fn spawn(&mut self, ctx: &Ctx, s: SpawnChild) -> Result<ThreadReply, ActorFault> {
        let Some(created) = self.state.created.clone() else {
            return Ok(ThreadReply::failed(&ThreadError::NotCreated {
                addr: self.me.clone(),
            }));
        };
        if created.mirrored {
            let what = "a mirrored subagent cannot spawn";
            return Ok(ThreadReply::failed(&ThreadError::BadMessage {
                addr: self.me.clone(),
                what,
            }));
        }
        // An agent may not choose whose login pays and gets its prompt.
        if s.backend.contains('.') {
            return Ok(ThreadReply::failed(&ThreadError::BadMessage {
                addr: self.me.clone(),
                what: "a child names a backend, not an account",
            }));
        }
        let Ok(child) = self.me.child(s.kind.as_str(), &s.id) else {
            return Ok(ThreadReply::failed(&ThreadError::BadMessage {
                addr: self.me.clone(),
                what: "not a valid child id",
            }));
        };
        // A child id names one thread for good: only a spawn that never got
        // a thread (dropped or refused while queued) may be tried again.
        let taken = self
            .state
            .children
            .get(&child)
            .is_some_and(|c| !matches!(c.done.as_deref(), Some(DROPPED | REFUSED)));
        if taken || self.spawns.contains(s.kind, &s.id) {
            return Ok(ThreadReply::failed(&ThreadError::Exists { addr: child }));
        }
        if self.cap() == Some(0) {
            return Ok(ThreadReply::failed(&ThreadError::Spawn {
                child,
                code: codes::SPAWN_REFUSED,
                reason: "this thread's grant allows no children".into(),
            }));
        }
        if let Some(last) = created.chain.last()
            && let Err(e) = child_limits(last, &self.child_ask(&s), &self.deps.isolation)
        {
            return Ok(ThreadReply::failed(&e));
        }
        let place = match self.child_place(&s.backend).await {
            Ok(place) => place,
            Err(e) => return Ok(ThreadReply::failed(&e)),
        };
        if self.full() {
            let (kind, title) = (s.kind, s.title.clone());
            let prompted = Some(!s.prompt.is_empty());
            return match self.spawns.push(s) {
                Ok(depth) => {
                    self.places.insert(child.clone(), place);
                    let ev = pb::thread::ChildSpawnedEvent {
                        child: child.to_string(),
                        kind: kind.as_str().into(),
                        title,
                        queued: true,
                        prompted,
                    };
                    self.append(ctx, tk::CHILD_SPAWNED, ev.encode_to_vec())
                        .await?;
                    self.deps.tiers.tier(TierEvent::SpawnsWaiting {
                        thread: self.me.clone(),
                        waiting: depth,
                    });
                    Ok(ThreadReply::Spawned {
                        child,
                        queued: true,
                    })
                }
                Err(_) => Ok(ThreadReply::failed(&ThreadError::Spawn {
                    child,
                    code: codes::SPAWN_REFUSED,
                    reason: "the spawn queue is full".into(),
                })),
            };
        }
        Ok(match self.start_child(ctx, s, place).await? {
            Ok(child) => ThreadReply::Spawned {
                child,
                queued: false,
            },
            Err(e) => ThreadReply::failed(&e),
        })
    }

    /// Sends the child its `Create` (the Warden charges the spawn on it),
    /// logs `thread.child_spawned`, then sends the prompt as `Say`.
    async fn start_child(
        &mut self,
        ctx: &Ctx,
        s: SpawnChild,
        place: Place,
    ) -> Result<Result<Address, ThreadError>, ActorFault> {
        let Some(created) = self.state.created.clone() else {
            return Ok(Err(ThreadError::NotCreated {
                addr: self.me.clone(),
            }));
        };
        let Ok(child) = self.me.child(s.kind.as_str(), &s.id) else {
            return Ok(Err(ThreadError::BadMessage {
                addr: self.me.clone(),
                what: "not a valid child id",
            }));
        };
        let Some(last) = created.chain.last() else {
            return Ok(Err(ThreadError::NotCreated {
                addr: self.me.clone(),
            }));
        };
        let limits = match child_limits(last, &self.child_ask(&s), &self.deps.isolation) {
            Ok(l) => l,
            Err(e) => return Ok(Err(e)),
        };
        // A child looser than asked is told here too, unless this thread
        // runs at the same level (then it was told when it was created).
        let tell_child = (limits.isolation != last.isolation).then_some(limits.isolation);
        let mut chain = created.chain.clone();
        chain.push(limits);
        let create = CreateThread {
            kind: s.kind,
            title: s.title.clone(),
            backend: place.login,
            model: s.model.clone(),
            mode: None,
            cwd: created.cwd.clone(),
            background: true,
            mirrored: false,
            chain,
            seen: place.told.into_iter().collect(),
        };
        if let Err(e) = ctx.send(
            child.clone(),
            Kind::Call,
            Body::local(ThreadMsg::Create(create)),
        ) {
            return Ok(Err(send_failure(&child, e)));
        }
        let ev = pb::thread::ChildSpawnedEvent {
            child: child.to_string(),
            kind: s.kind.as_str().into(),
            title: s.title,
            queued: false,
            prompted: Some(!s.prompt.is_empty()),
        };
        self.append(ctx, tk::CHILD_SPAWNED, ev.encode_to_vec())
            .await?;
        if let Some(level) = tell_child {
            self.tell_fell_back(ctx, level, Some(&child)).await?;
        }
        if !s.prompt.is_empty() {
            let say = ThreadMsg::Say(Say {
                text: s.prompt,
                images: vec![],
            });
            if let Err(e) = ctx.send(child.clone(), Kind::Call, Body::local(say)) {
                // A child with no prompt never runs a turn and never
                // reports: close it now so its slot is not lost.
                let e = send_failure(&child, e);
                self.close_child(ctx, &child, FAILED.into(), 0).await?;
                self.notice(e.code(), e.to_string());
            }
        }
        Ok(Ok(child))
    }

    /// Logs `thread.child_done` for an open spawned child and gives the
    /// Warden's slot back; `false` when the child is unknown, mirrored,
    /// still queued or already done (each child is done once).
    async fn close_child(
        &mut self,
        ctx: &Ctx,
        child: &Address,
        status: String,
        tokens: u64,
    ) -> Result<bool, ActorFault> {
        let open = self
            .state
            .children
            .get(child)
            .is_some_and(|c| c.done.is_none() && !c.mirrored && !c.queued);
        if !open {
            return Ok(false);
        }
        let ev = pb::thread::ChildDoneEvent {
            child: child.to_string(),
            status,
            tokens,
        };
        self.append(ctx, tk::CHILD_DONE, ev.encode_to_vec()).await?;
        if let Some(g) = &self.grant {
            self.deps.budgets.child_done(&budget_chain(&g.verified));
        }
        Ok(true)
    }

    /// Only the child itself may say it is done: a `ChildDone` from anyone
    /// else would free the Warden's slot and count made-up tokens.
    async fn child_done(
        &mut self,
        ctx: &Ctx,
        d: ChildDone,
        from: &Address,
    ) -> Result<ThreadReply, ActorFault> {
        if *from != d.child {
            return Ok(ThreadReply::failed(&ThreadError::BadMessage {
                addr: self.me.clone(),
                what: "only the child itself reports that it is done",
            }));
        }
        if self.close_child(ctx, &d.child, d.status, d.tokens).await? {
            self.start_waiting(ctx).await?;
        }
        Ok(ThreadReply::Accepted)
    }

    /// Starts queued spawns while slots are free.
    async fn start_waiting(&mut self, ctx: &Ctx) -> Result<(), ActorFault> {
        while !self.full() {
            let Some(next) = self.spawns.pop() else {
                break;
            };
            let Ok(next_child) = self.me.child(next.kind.as_str(), &next.id) else {
                continue;
            };
            let Some(place) = self.places.remove(&next_child) else {
                continue;
            };
            // An agreement can have been taken back since. The login that
            // wrote the prompt has it anyway.
            let ok = match place.told.contains(&place.login) {
                true => Ok(()),
                false => self.may_tell(&place).await,
            };
            let started = match ok {
                Ok(()) => self.start_child(ctx, next, place).await?,
                Err(e) => Err(e),
            };
            if let Err(e) = started {
                let ev = pb::thread::ChildDoneEvent {
                    child: next_child.to_string(),
                    status: REFUSED.into(),
                    tokens: 0,
                };
                self.append(ctx, tk::CHILD_DONE, ev.encode_to_vec()).await?;
                self.notice(e.code(), e.to_string());
            }
        }
        self.deps.tiers.tier(TierEvent::SpawnsWaiting {
            thread: self.me.clone(),
            waiting: self.spawns.len(),
        });
        Ok(())
    }

    /// A reply to one of this thread's own sends (a child's `Create`, `Say`
    /// or `Status`, a parent's `ChildDone`). A child that failed will never
    /// report, so it is closed as `failed` with its code shown, and its slot
    /// goes to the next queued spawn.
    pub(crate) async fn child_reply(
        &mut self,
        ctx: &Ctx,
        from: &Address,
        body: Body,
    ) -> Result<(), ActorFault> {
        match body.take::<ThreadReply>() {
            Ok(ThreadReply::Failed { code, message }) => {
                if self.close_child(ctx, from, FAILED.into(), 0).await? {
                    self.notice(code, format!("child {from}: {message}"));
                    self.start_waiting(ctx).await?;
                }
            }
            // The answer to `ask_children`: nothing runs there any more. One
            // that was asked nothing yet still waits for its first message,
            // unless that was lost with the server.
            Ok(ThreadReply::Info(info))
                if info.tier != Tier::Hot
                    && (info.asked
                        || self.state.children.get(from).is_some_and(|c| c.prompted)) =>
            {
                let status = match info.status == Status::Failed.as_str() {
                    true => FAILED,
                    false => STOPPED,
                };
                let status = status.to_owned();
                if self.close_child(ctx, from, status, info.tokens).await? {
                    self.start_waiting(ctx).await?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Asks the children this thread waits for how they are. One whose turn
    /// was cut off with the server never reports by itself.
    pub(crate) fn ask_children(&self, ctx: &Ctx) {
        let children = self.state.children.iter();
        for (child, _) in children.filter(|(_, c)| c.done.is_none() && !c.mirrored && !c.queued) {
            let ask = Body::local(ThreadMsg::Status);
            if let Err(e) = ctx.send(child.clone(), Kind::Call, ask) {
                self.notice(codes::SPAWN_REFUSED, send_failure(child, e).to_string());
            }
        }
    }

    /// The CLI exited before the first turn ended: no `TurnEnded` will
    /// come, so the child reports `failed` (spec 7.4: a crashing child
    /// never blocks its parent's slots). Roots and mirrored threads do not
    /// report (`report_done`).
    pub(crate) fn exited_unreported(&mut self) {
        if self.turn_done.is_none() && !self.reported {
            self.turn_done = Some(TurnStatus::Failed);
        }
    }

    /// A spawned (not mirrored) child tells its parent after its first
    /// turn; the parent ignores repeats.
    pub(crate) async fn report_done(&mut self, ctx: &Ctx, status: TurnStatus) {
        if self.reported {
            return;
        }
        let Some(created) = &self.state.created else {
            return;
        };
        let (Some(parent), false) = (created.parent.clone(), created.mirrored) else {
            return;
        };
        let status = match status {
            TurnStatus::Completed => "done",
            TurnStatus::Failed => "failed",
            TurnStatus::Interrupted => STOPPED,
        };
        let done = ChildDone {
            child: self.me.clone(),
            status: status.into(),
            tokens: self.state.tokens,
        };
        match ctx.send(parent, Kind::Call, Body::local(ThreadMsg::ChildDone(done))) {
            Ok(_) => self.reported = true,
            Err(e) => self.notice(codes::SPAWN_REFUSED, send_failure(&self.me, e).to_string()),
        }
    }

    /// Queued spawns do not survive a restart (their prompts were never
    /// logged): close them as `dropped`.
    pub(crate) async fn drop_queued(&mut self, ctx: &Ctx) -> Result<(), ActorFault> {
        let queued: Vec<Address> = self
            .state
            .children
            .iter()
            .filter(|(_, c)| c.queued && c.done.is_none())
            .map(|(a, _)| a.clone())
            .collect();
        for child in queued {
            let ev = pb::thread::ChildDoneEvent {
                child: child.to_string(),
                status: DROPPED.into(),
                tokens: 0,
            };
            self.append(ctx, tk::CHILD_DONE, ev.encode_to_vec()).await?;
        }
        Ok(())
    }
}
