//! What a move between logins needs beside the route change itself
//! (`route.rs`): the old process is known to be gone and its conversation
//! saved, a new session in the same place (`ThreadMsg::Fresh`), and what
//! the user is told. Only the user's call moves a thread (`account.rs`).

use std::time::Duration;

use h7_kernel::{ActorFault, Ctx};
use h7_services_api::pb::thread as t;
use h7_services_api::{pb, rt};
use h7_store::catchup::CatchUp;
use prost::Message;

use crate::ThreadError;
use crate::account::Refused;
use crate::actor::ThreadActor;
use crate::kinds::thread as tk;
use crate::msg::Tier;
use crate::route::{PERSON, Route};
use crate::seed;
use crate::settings::bad;
use crate::state::{ChildInfo, UNSAVED};
use crate::stops::LeftOpen;

impl ThreadActor {
    pub(crate) fn not_ended(&self) -> LeftOpen {
        LeftOpen::NotEnded {
            backend: self.backend_name(),
        }
    }

    pub(crate) fn old_login(&self) -> LeftOpen {
        LeftOpen::OldLogin {
            backend: self.backend_name(),
        }
    }

    /// Settles what the thread's last stop left open, or says why it still
    /// is: until then nothing new starts and the thread does not move.
    pub(crate) async fn settle_stop(&mut self, ctx: &Ctx) -> Result<(), LeftOpen> {
        // The process that runs is the thread's own.
        if self.hot.is_some() {
            return Ok(());
        }
        let stops = self.deps.stops.clone();
        if !stops.over(&self.me, self.deps.grace).await {
            return Err(self.not_ended());
        }
        let Some(why) = stops.unsaved(&self.me) else {
            return Ok(());
        };
        // Only the log can say whether it takes entries again. What is
        // missing stays missing, so the thread says it.
        let open = LeftOpen::Unsaved { why };
        match self.close_log(ctx, open.to_string()).await {
            Ok(()) => {
                stops.saved(&self.me);
                Ok(())
            }
            Err(_) => Err(open),
        }
    }

    /// The entries a stop could not write, and `text` as a notice.
    async fn close_log(&mut self, ctx: &Ctx, text: String) -> Result<(), ActorFault> {
        self.sync_state().await?;
        self.cancel_asks(ctx).await?;
        self.end_mirrored(ctx).await?;
        if self.state.tier == Tier::Hot {
            self.set_tier(ctx, "warm", UNSAVED).await?;
        }
        self.tell(ctx, text).await
    }

    /// Stops the process for a move. An error is the refusal: then the
    /// thread is where it was, and what is open is kept in `stops`.
    pub(crate) async fn stop_to_move(&mut self, ctx: &Ctx) -> Result<(), LeftOpen> {
        self.settle_stop(ctx).await?;
        if let Err(fault) = self.cool(ctx, "route").await {
            self.cooling = false;
            self.stop_hot().await;
            let why = crate::actor::causes(&fault);
            self.deps.stops.set_unsaved(&self.me, why);
        }
        if !self.deps.stops.over(&self.me, Duration::ZERO).await {
            return Err(self.not_ended());
        }
        match self.deps.stops.unsaved(&self.me) {
            Some(why) => Err(LeftOpen::Unsaved { why }),
            None => Ok(()),
        }
    }

    /// What keeps the thread from moving now. `agents`: also an agent that
    /// H7 runs for it, which then stays on the account it leaves.
    pub(crate) fn move_blocked(&self, agents: bool) -> Option<String> {
        // A turn or a subagent the log leaves open ended with its process.
        let runs = self.hot.is_some();
        let works = |c: &&ChildInfo| c.done.is_none() && if c.mirrored { runs } else { agents };
        let why = if !self.asks.is_empty() || !self.state.open_prompts.is_empty() {
            "an approval or question is open; answer it first"
        } else if self.state.turn_open && runs {
            "a turn is running; wait for it, or stop it"
        } else if self.asked || self.waits() {
            "a message is still waiting for its answer"
        } else {
            let child = self.state.children.values().find(works)?;
            return Some(match child.title.is_empty() {
                true => "a subagent is still working".to_owned(),
                false => format!("the subagent {:?} is still working", child.title),
            });
        };
        Some(why.to_owned())
    }

    /// Whether a move from `from` to `to` waits: the thread is busy, or an
    /// agent H7 runs for it still works and the logins differ.
    pub(crate) fn move_waits(&self, from: &Route, to: &Route) -> bool {
        let accounts = from.account.is_some() || to.account.is_some();
        self.busy() || !from.same_session(to) && self.move_blocked(accounts).is_some()
    }

    /// `left` as the answer to a call that would move the thread.
    pub(crate) fn left_open(&self, left: LeftOpen) -> rt::ServiceError {
        match left {
            LeftOpen::Unsaved { why } => bad(
                format!("the end of this conversation could not be saved: {why}"),
                "try again to move the thread without it",
            ),
            left => crate::calls::coded(&ThreadError::NotStopped {
                addr: self.me.clone(),
                why: left,
            }),
        }
    }

    /// Whether text of the conversation goes with the next message to
    /// `login`. A conversation that cannot be read counts as one.
    pub(crate) async fn hands_over(&self, login: &str) -> Result<bool, ActorFault> {
        let now = self.deps.host.person(login);
        // Somebody else's chat is not opened, also not where the thread is.
        let same = now.is_none_or(|p| p == self.state.person);
        let on = login == self.state.login() && same;
        if on && !self.state.handoff() {
            return Ok(false);
        }
        let since = match on {
            true => self.state.handoff_since(),
            false => {
                let key = Route::on_login(login, None).key();
                let native = self.state.native.get(&key);
                native
                    .filter(|n| now.is_none_or(|p| p == n.person))
                    .map(|n| n.synced_to)
            }
        };
        Ok(self.to_send(since).await?.unwrap_or(true))
    }

    /// Whether the thread has a conversation to send, after the entry
    /// `since` if given; `None` when it cannot be read.
    pub(crate) async fn to_send(&self, since: Option<u64>) -> Result<Option<bool>, ActorFault> {
        let after = |e: &seed::Entry| since.is_none_or(|s| e.seq > s);
        let entries = self.history().await?;
        Ok(entries.map(|all| all.iter().any(|e| after(e) && seed::estimate(e) > 0)))
    }

    /// Logs a new session on the route the thread is on: the one it had
    /// there is given up, and the next message brings the conversation.
    pub(crate) async fn start_over(&mut self, ctx: &Ctx, by: &str) -> Result<(), ActorFault> {
        let Some(on) = self.state.route().map(Route::to_pb) else {
            return Ok(());
        };
        let created = self.state.created.as_ref();
        let ev = t::RouteChangedEvent {
            route: Some(on.clone()),
            from: Some(on),
            kind: t::RouteChange::Session as i32,
            by: by.to_owned(),
            mode: (self.state.mode.clone()).or_else(|| created.and_then(|c| c.mode.clone())),
            effort: self.state.effort.clone(),
            fresh: Some(true),
        };
        self.warm = None;
        self.relaunch = false;
        self.returning = false;
        self.login_refused = false;
        self.append(ctx, tk::ROUTE_CHANGED, ev.encode_to_vec())
            .await
    }

    /// The user goes on in a new session in the same place. `accepted` is
    /// what they said yes to.
    pub(crate) async fn go_fresh(
        &mut self,
        ctx: &Ctx,
        accepted: Vec<String>,
    ) -> Result<Result<(), Refused>, ActorFault> {
        self.drain(ctx).await?;
        self.sync_state().await?;
        if let Some(why) = self.move_blocked(false) {
            return Ok(Err(Refused::Cannot(why)));
        }
        if let Err(left) = self.settle_stop(ctx).await {
            return Ok(Err(Refused::Cannot(left.to_string())));
        }
        let login = self.state.login();
        if let Err(e) = self.check_target(&login).await {
            return Ok(Err(e.into()));
        }
        // Everything goes there again.
        let hands = self.to_send(None).await?.unwrap_or(true);
        let agreed = match self.accepted(&login, hands, &accepted).await {
            Ok(agreed) => agreed,
            Err(why) => return Ok(Err(why)),
        };
        if let Err(left) = self.stop_to_move(ctx).await {
            return Ok(Err(Refused::Cannot(left.to_string())));
        }
        // Only now: nothing is agreed to by a new chat that never starts.
        if let Err(e) = self.save(&login, agreed).await {
            return Ok(Err(e.into()));
        }
        self.start_over(ctx, PERSON).await?;
        let mut text = format!("This thread starts a new chat on {}.", self.backend_name());
        if self.to_send(None).await?.unwrap_or(false) {
            text.push_str(" Your next message also sends the conversation so far.");
        }
        self.tell(ctx, text).await?;
        self.snapshot(true).await;
        Ok(Ok(()))
    }

    /// What a move that leaves or reaches an added account also tells.
    pub(crate) async fn moved_accounts(
        &self,
        from: &Route,
        to: &Route,
        mode: Option<&str>,
    ) -> Vec<String> {
        let mut also = Vec::new();
        if from.account.is_none() && to.account.is_none() {
            return also;
        }
        if !self.state.session_rules.is_empty() {
            also.push(
                "Approvals given only for this thread were cleared. Your folder and global \
                 rules still apply."
                    .to_owned(),
            );
        }
        let had = self.state.mode.as_deref();
        if mode == Some("default") && had.is_some_and(|m| m != "default") {
            also.push("It asks before each action again.".to_owned());
        }
        also.extend(self.left_behind(&from.login(), &to.login()).await);
        // A main login can be paid in ways H7 does not see.
        if to.account.is_none() && matches!(self.check_target(&to.login()).await, Ok(true)) {
            also.push("Its program says that nobody is signed in there.".to_owned());
        }
        also
    }

    /// How many agents of this thread are on `from`, the login it leaves for
    /// `to`: they stay there.
    async fn left_behind(&self, from: &str, to: &str) -> Option<String> {
        let mut n = 0usize;
        for (child, info) in &self.state.children {
            if info.mirrored || info.queued {
                continue;
            }
            let genesis = h7_kernel::genesis_hash(child);
            let read = self.deps.store.logs().catch_up(child, 0, genesis, 1).await;
            let Ok(CatchUp::Entries { entries, .. }) = read else {
                continue;
            };
            let created = entries.first().filter(|e| e.entry.kind == tk::CREATED);
            let created = created
                .and_then(|e| pb::thread::CreatedEvent::decode(e.entry.payload.as_ref()).ok());
            n += usize::from(created.is_some_and(|c| c.backend == from));
        }
        let name = match crate::account::provider(from) == crate::account::provider(to) {
            true => self.login_name(from),
            false => self.backend_name(),
        };
        match n {
            0 => None,
            1 => Some(format!("1 agent of this thread stays on {name}.")),
            n => Some(format!("{n} agents of this thread stay on {name}.")),
        }
    }
}

/// What the user is told when the thread moves to the account `to`:
/// whether it goes on in its earlier chat, and whether the next message
/// sends the conversation (or what was missed) there.
pub(crate) fn moved_notice(to: &str, returning: bool, handed: bool) -> String {
    let what = match (returning, handed) {
        (true, true) => {
            " It goes on in its earlier chat, and your next message also sends what it missed \
             since then to that account."
        }
        (true, false) => " It goes on in its earlier chat and missed nothing since.",
        (false, true) => " Your next message also sends the conversation so far to that account.",
        (false, false) => "",
    };
    format!("This thread is on {to} now.{what}")
}
