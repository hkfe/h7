//! Moving a thread to another backend or account, by its user's call only:
//! `thread.swap_backend` (`settings.rs`), `thread.use_account`
//! (`account.rs`) and a new chat in the same place (`ThreadMsg::Fresh`).
//! The old process gets its grace to finish writing its session, then
//! `thread.backend_swapped` names the new place; a refusal leaves the
//! thread where it was. How the conversation follows is in `handoff.rs`.

use std::time::Duration;

use h7_accounts::is_main;
use h7_kernel::{ActorFault, Ctx};
use h7_services_api::{pb, rt};
use h7_store::catchup::CatchUp;
use prost::Message;

use crate::ThreadError;
use crate::actor::ThreadActor;
use crate::codes;
use crate::handoff;
use crate::kinds::thread as tk;
use crate::msg::{ThreadKind, Tier};
use crate::session::BackendState;
use crate::settings::CARRIED_MODES;
use crate::state::{ChildInfo, EarlierChat, Known, ThreadState, UNSAVED};
use crate::stops::LeftOpen;

/// The mode that asks before each action.
const ASKS: &str = "default";

/// Where a thread goes on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Move {
    pub(crate) backend: String,
    pub(crate) model: Option<String>,
    /// In a new session, also on the backend the thread is on: one it had
    /// there before is given up, and the next message brings everything.
    pub(crate) fresh: bool,
    /// What the user said yes to, as `use_account` asked it.
    pub(crate) accepted: Vec<String>,
}

pub(crate) enum Moved {
    Yes,
    /// It is there already.
    Stays,
}

/// Why a thread does not move. It is where it was.
pub(crate) enum Refused {
    /// Something runs, or waits for its answer.
    Busy(String),
    /// What the last stop of its process left open.
    Left(LeftOpen),
    /// It never can, from here to there.
    Cannot(String),
    /// The backend is off or missing.
    Backend(rt::ServiceError),
    /// The user must say yes to these first.
    Ask(Vec<String>),
    Error(ThreadError),
}

impl From<ThreadError> for Refused {
    fn from(e: ThreadError) -> Refused {
        Refused::Error(e)
    }
}

impl Move {
    /// A new session on the backend the thread is on, with the model that
    /// was chosen for it. Not the one it reported, which can be a fallback.
    pub(crate) fn fresh(state: &ThreadState) -> Move {
        Move {
            backend: state.backend().to_owned(),
            model: state.asked_model.clone(),
            fresh: true,
            accepted: Vec::new(),
        }
    }
}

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
    async fn stop_to_move(&mut self, ctx: &Ctx) -> Result<(), LeftOpen> {
        if let Err(fault) = self.cool(ctx, "swapped").await {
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
    fn move_blocked(&self, agents: bool) -> Option<String> {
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

    /// Why nothing can start on `backend`, or on an account of it.
    fn backend_missing(&self, backend: &str) -> Option<rt::ServiceError> {
        let id = crate::account::provider(backend);
        let code = codes::THREAD_SESSION_FAILED;
        match self.deps.host.backend_state(id) {
            BackendState::On => None,
            BackendState::Off(why) => Some(rt::ServiceError::new(
                code,
                format!("{id} is off: {why}"),
                why,
            )),
            BackendState::Missing => Some(rt::ServiceError::new(
                code,
                format!("no backend named {id} is installed on this server"),
                codes::next_step(code),
            )),
        }
    }

    /// Whether text of the conversation goes to `to` with the next message.
    pub(crate) async fn hands_over(&self, to: &Move) -> Result<bool, ActorFault> {
        if to.backend == self.state.backend() && !to.fresh {
            return self.hands_on().await;
        }
        let earlier = self.state.earlier.iter().find(|c| c.backend == to.backend);
        self.hands(earlier.filter(|_| !to.fresh).map(EarlierChat::known))
            .await
    }

    /// [`Self::hands_over`] for the login the thread is on. Both a message
    /// and a move that stays ask by this, or a message could be refused for
    /// want of a yes that `/account` does not ask for.
    pub(crate) async fn hands_on(&self) -> Result<bool, ActorFault> {
        match self.state.handoff {
            true => self.hands(self.state.handoff_known()).await,
            false => Ok(false),
        }
    }

    async fn hands(&self, known: Option<Known<'_>>) -> Result<bool, ActorFault> {
        // A conversation that cannot be read counts as one.
        let handing = self.handoff_text(known).await?;
        Ok(handing.is_none_or(|h| h.handoff.is_some()))
    }

    /// Moves the thread as `to` says. The new process starts with the next
    /// message. On a refusal the thread is where it was.
    pub(crate) async fn move_to(
        &mut self,
        ctx: &Ctx,
        to: Move,
    ) -> Result<Result<Moved, Refused>, ActorFault> {
        let from = self.state.backend().to_owned();
        let stays = from == to.backend;
        let created = self.state.created.as_ref();
        let top = created
            .is_some_and(|c| c.kind == ThreadKind::Thread && c.chain.len() == 1 && !c.mirrored);
        if stays && !to.fresh {
            // What the session said since the last drain counts.
            self.drain(ctx).await?;
            self.sync_state().await?;
            // A child can lack the user's word too, and cannot move.
            match self.check_login(ctx).await? {
                // A turn may end on the login it began on. What comes after
                // it is asked about then.
                Ok(()) | Err(ThreadError::NotStopped { .. }) => {}
                Err(e) => return Ok(Err(e.into())),
            }
            // Text it does not have yet may go to somebody else now.
            self.leave_old_login(ctx).await?;
            let hands = self.hands_over(&to).await?;
            return Ok(self.ask_or_accept(&to, hands).await.map(|()| Moved::Stays));
        }
        if !top {
            let why = "only a top-level thread can move. Start this agent again from its \
                       parent thread";
            return Ok(Err(Refused::Cannot(why.to_owned())));
        }
        if let Some(e) = self.backend_missing(&to.backend) {
            return Ok(Err(Refused::Backend(e)));
        }
        self.drain(ctx).await?;
        self.sync_state().await?;
        if let Err(left) = self.settle_stop(ctx).await {
            return Ok(Err(Refused::Left(left)));
        }
        let accounts = !is_main(&from) || !is_main(&to.backend);
        if let Some(why) = self.move_blocked(accounts) {
            return Ok(Err(Refused::Busy(why)));
        }
        // Read before the change: a conversation that cannot be read cannot
        // be handed over.
        if self.handoff_text(None).await?.is_none() {
            let why = "the thread this one was forked from cannot be read, so its \
                       conversation cannot move";
            return Ok(Err(Refused::Cannot(why.to_owned())));
        }
        let signed_out = match self.check_target(&to.backend).await {
            Ok(signed_out) => signed_out,
            Err(e) => return Ok(Err(e.into())),
        };
        // An earlier chat of another person, or in another folder, is not
        // opened.
        let mut to = to;
        let now = self.deps.host.person(&to.backend);
        let mut earlier = self.state.earlier.iter();
        let earlier = earlier.find(|c| c.backend == to.backend);
        to.fresh |= earlier.is_some_and(|c| now.is_some_and(|n| n != c.person));
        let hands = self.hands_over(&to).await?;
        if let Err(why) = self.ask_or_accept(&to, hands).await {
            return Ok(Err(why));
        }
        let turn = self.state.turn_seq;
        if let Err(left) = self.stop_to_move(ctx).await {
            return Ok(Err(Refused::Left(left)));
        }
        self.sync_state().await?;
        // A turn can have begun by itself while the process stopped, and an
        // approval can have come.
        let began = (self.state.turn_seq != turn).then(|| "a turn began; try again".to_owned());
        if let Some(why) = began.or_else(|| self.move_blocked(accounts)) {
            return Ok(Err(Refused::Busy(why)));
        }
        // The folder can have gone meanwhile.
        if let Err(e) = self.deps.host.login(&self.me, &to.backend).await {
            return Ok(Err(e.into()));
        }
        let created = self.state.created.as_ref();
        let had = self.state.mode.clone();
        let had = had.or_else(|| created.and_then(|c| c.mode.clone()));
        let target = self.deps.host.manifest(&to.backend);
        let lists = |m: &str| {
            target
                .as_ref()
                .is_some_and(|t| t.modes.iter().any(|s| s.id == m))
        };
        let open = target.as_ref().is_none_or(|t| t.modes.is_empty());
        let carried = had
            .clone()
            .filter(|m| stays || CARRIED_MODES.contains(&m.as_str()) && (open || lists(m)));
        // An account's own settings must not choose a mode that asks less.
        let asks = || (accounts && lists(ASKS)).then(|| ASKS.to_owned());
        let mode = carried.or_else(asks);
        let mut also = Vec::new();
        if accounts && !stays && !self.state.session_rules.is_empty() {
            also.push(
                "Approvals given only for this thread were cleared. Your folder and global \
                 rules still apply."
                    .to_owned(),
            );
        }
        if accounts && mode.as_deref() == Some(ASKS) && had.is_some_and(|m| m != ASKS) {
            also.push("It asks before each action again.".to_owned());
        }
        if accounts && !stays {
            also.extend(self.left_behind(&from, &to.backend).await);
        }
        if signed_out {
            also.push("Its program says that nobody is signed in there.".to_owned());
        }
        self.warm = None;
        self.relaunch = false;
        self.returning = false;
        self.not_found = false;
        self.login_refused = false;
        let ev = pb::thread::BackendSwappedEvent {
            backend: to.backend,
            from,
            model: to.model.filter(|m| !m.is_empty()),
            mode,
            fresh: to.fresh.then_some(true),
        };
        self.append(ctx, tk::BACKEND_SWAPPED, ev.encode_to_vec())
            .await?;
        // 0.5's notice: where the thread goes on, and that the next message
        // sends the conversation (or what was missed) there.
        let known = self.state.handoff_known();
        let returning = known.is_some();
        let handing = self.handoff_text(known).await?.unwrap_or_default();
        let missed = handing.missed || !returning;
        let handed = handing.handoff.map(|h| h.left_out);
        let name = self.backend_name();
        let mut text = if to.fresh {
            handoff::fresh_notice(&name, handed)
        } else {
            let receiver = match accounts {
                true => "that account".to_owned(),
                false => format!("{name}'s provider"),
            };
            handoff::notice(&name, &receiver, returning, handed.filter(|_| missed))
        };
        if handing.lacked > 0 {
            also.insert(0, handoff::again(handing.lacked));
        }
        for line in also {
            text = format!("{text} {line}");
        }
        self.tell(ctx, text).await?;
        self.snapshot(true).await;
        Ok(Ok(Moved::Yes))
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
