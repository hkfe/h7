//! Changing a session's agent in place, and handing the conversation over
//! to the new one: the session's part of [`crate::swap`].
//!
//! While a swap is pending ([`PendingSwap`]), the session has a
//! [`Handing`]: the texts to put before the next message, and how far that
//! got. Both come and go together.

use std::io;
use std::sync::{Arc, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use h7_backend::{Backend, Event, H7Mode, Image, Written};

use super::{
    Current, Life, Phase, RELAUNCH_GRACE, Session, State, Transition, Update, clock, now_ms,
    resume_now,
};
use crate::resume::Resume;
use crate::swap::{
    AgentChat, EarlierAgent, HandoffTexts, PendingSwap, RESUME_TRIES, Swap, SwapError, SwapPoint,
    SwapStart, Swapped,
};

/// How long a message waits for the handoff before it to be up to date.
const RENEWAL: Duration = Duration::from_secs(5);

/// A message on its way: its write, and what to tell the user of it.
type Sending = (Option<Arc<dyn Written>>, Option<&'static str>);

/// The handoff of a pending swap. Never in a [`super::Snapshot`]: the texts
/// hold the whole conversation.
pub(super) struct Handing {
    /// The backend that is to get it: the one the thread is on.
    backend: String,
    /// Whether that backend takes slash commands: a text before one would
    /// make it an ordinary message.
    commands: bool,
    texts: HandoffTexts,
    /// The turn that runs got the handoff, or there was nothing to hand
    /// over: the swap settles if it succeeds.
    carried: bool,
    /// Processes in a row that ended before they said they started.
    failed_starts: u32,
    /// Counts the turns and processes that ended without settling the
    /// swap: the texts are renewed after each.
    ends: u64,
}

impl Handing {
    pub(super) fn new(backend: &dyn Backend, texts: HandoffTexts) -> Handing {
        Handing {
            backend: backend.id().into(),
            commands: backend.caps().slash_commands,
            texts,
            carried: false,
            failed_starts: 0,
            ends: 0,
        }
    }
}

impl Session {
    /// Replaces the texts a pending swap puts before the next message: after
    /// every turn or process that ended without settling it, whether it
    /// failed or not, and for a thread restored with one. Then sends the
    /// next queued message, if no turn runs: while a swap is pending the
    /// queue waits for this, so that it goes with the new texts. False, and
    /// nothing changes, if no swap is pending.
    pub fn renew_handoff(&self, texts: HandoffTexts) -> bool {
        let mut state = self.state();
        let Some(handing) = state.handing.as_mut() else {
            return false;
        };
        handing.texts = texts;
        // Not before a "send now" on its way, nor on a process that ended:
        // then the queue waits for the next message.
        if !state.status.busy && state.sending.is_none() && state.claude.is_some() {
            if state.next_queued() {
                let session = self.clone();
                thread::spawn(move || session.send_taken());
            }
            resume_now(&self.inner, &mut state);
        }
        true
    }

    /// The session's state, for a message to be sent. While a swap is
    /// pending and no turn runs, first waits until the listener that keeps
    /// the transcript has seen every end of a turn, and so renewed the
    /// handoff ([`Session::renew_handoff`]): the message must not go with
    /// one that lacks what was just said. An error, and nothing changed, if
    /// that takes too long. The caller holds [`Session::transition`].
    pub(super) fn ready(&self) -> io::Result<MutexGuard<'_, State>> {
        let deadline = Instant::now() + RENEWAL;
        let mut fenced = None;
        loop {
            let mut state = self.state();
            let Some(handing) = &state.handing else {
                return Ok(state);
            };
            if state.life == Life::Closed || state.status.busy {
                return Ok(state);
            }
            if fenced == Some(handing.ends) {
                // Only with nobody to renew the texts: those queued before
                // still go first.
                if state.sending.is_none() && state.claude.is_some() {
                    state.send_queued();
                }
                return Ok(state);
            }
            // One more turn may end meanwhile (the agent starts some
            // itself): then it is waited for too.
            fenced = Some(handing.ends);
            drop(state);
            let left = deadline.saturating_duration_since(Instant::now());
            self.fence(left).map_err(|e| {
                io::Error::new(
                    e.kind(),
                    "the conversation could not be made ready for the new agent: try again",
                )
            })?;
        }
    }
}

impl Transition<'_> {
    /// Whether the thread's own state lets its agent be changed now: it is
    /// idle or asleep, with no approval or question open or held by hooks,
    /// no queued message, no subagent working, and it is no unstarted fork.
    /// [`Transition::swap`] checks it again when it commits.
    pub fn swappable(&self) -> Result<(), SwapError> {
        self.session.state().swappable()
    }

    /// Changes the thread's agent in place. Everything is checked, then
    /// changed under one hold of the session's lock; listeners hear one
    /// [`Update::Swapped`], and nothing of the old process after it: no
    /// `Ended`. The old process then gets a moment to finish writing its
    /// chat (this waits for it). The new agent starts with the next
    /// message.
    ///
    /// The thread must be awake ([`Transition::wake`]), else it is
    /// [`SwapError::Moved`]. On an error nothing changed and the old
    /// process still runs.
    pub fn swap(&self, swap: Swap) -> Result<(), SwapError> {
        let next = Arc::clone(&swap.target.backend);
        let old = {
            let mut state = self.session.state();
            if state.life != Life::Closed
                && (state.version != swap.version || state.life != Life::Awake)
            {
                return Err(SwapError::Moved);
            }
            state.swappable()?;
            let left = self.session.backend();
            if left.id() == next.id() {
                return Err(SwapError::Same(next.name().into()));
            }
            if swap.mode == H7Mode::BypassPermissions.id()
                || !next.caps().modes.contains(&swap.mode)
            {
                return Err(SwapError::Mode(swap.mode));
            }
            // Nothing was said and no agent has a chat: a new thread, only
            // on another agent.
            let new = state.status.session_id.is_none() && state.swap.is_none() && swap.seen == 0;
            if new {
                state.store = swap.target.store.clone();
            } else {
                state.remember(left.id(), next.id(), &swap);
            }
            let pending = (state.swap.as_ref()).is_some_and(|memory| memory.pending.is_some());
            state.handing = pending.then(|| Handing::new(next.as_ref(), swap.texts));
            *self.session.current() = Current {
                backend: next,
                swapped: !new,
            };
            state.become_new(Swapped {
                model: swap.target.model,
                mode: swap.mode,
                effort: swap.target.effort,
                notice: swap.notice,
            })
        };
        if let Some(old) = old {
            old.stop_within(RELAUNCH_GRACE);
        }
        Ok(())
    }
}

impl State {
    /// A change of agent is pending.
    pub(super) fn swap_pending(&self) -> bool {
        self.handing.is_some()
    }

    fn swappable(&self) -> Result<(), SwapError> {
        match self.phase() {
            _ if self.closing => Err(SwapError::Closed),
            Phase::Closed => Err(SwapError::Closed),
            Phase::Waiting => Err(SwapError::Waiting),
            _ if !self.gating.is_empty() => Err(SwapError::Waiting),
            Phase::Busy => Err(SwapError::Busy),
            _ if !self.queued.is_empty() || self.sending.is_some() => Err(SwapError::Queued),
            _ if self.agents.active() => Err(SwapError::Agents),
            _ if self.fork.is_some() => Err(SwapError::UnstartedFork),
            Phase::Idle | Phase::Asleep => Ok(()),
        }
    }

    /// Notes that the thread leaves backend `left` for `to`: which chat it
    /// can go back to, and that the swap is pending, unless nothing was
    /// said since `to` was left.
    fn remember(&mut self, left: &str, to: &str, swap: &Swap) {
        let mut memory = self.swap.take().unwrap_or_default();
        // The agent the point of this swap names as left.
        let mut before = left.to_string();
        let from = match memory.pending.take() {
            // What the agent in between was sent never worked: the thread
            // is as if it had not been on it.
            Some(pending) => {
                if let Some(start) = pending.start {
                    before = start.from;
                } else if let Some(from) = &pending.from {
                    before = from.backend.clone();
                }
                pending.from
            }
            None => self.status.session_id.clone().map(|chat_id| {
                memory.earlier.retain(|e| e.backend != left);
                memory.earlier.push(EarlierAgent {
                    backend: left.into(),
                    chat_id: chat_id.clone(),
                    seen: swap.seen,
                });
                AgentChat {
                    backend: left.into(),
                    chat_id,
                    model: self.status.model.clone(),
                    effort: self.status.effort.clone(),
                }
            }),
        };
        if swap.fresh {
            memory.earlier.retain(|e| e.backend != to);
        }
        let back = from.as_ref().is_some_and(|from| from.backend == to)
            && swap.texts.missed.is_none()
            && (memory.earlier(to))
                .is_some_and(|e| self.status.session_id.as_ref() == Some(&e.chat_id));
        if back {
            memory.earlier.retain(|e| e.backend != to);
        } else {
            memory.pending = Some(PendingSwap {
                from,
                started: None,
                start: Some(SwapStart {
                    from: before,
                    at: swap.seen,
                    time_ms: now_ms(),
                }),
            });
        }
        self.swap = Some(memory);
    }

    /// Resets what belonged to the old agent's process and settings, and
    /// tells the listeners. What it showed and cost stays. The old process,
    /// for the caller to stop without the lock.
    fn become_new(&mut self, swapped: Swapped) -> Option<Box<dyn h7_backend::Driver>> {
        // The limit it waited for is the old agent's: nothing resumes by
        // itself any more.
        let cancelled = self.resume.cancel();
        self.resume = Resume::new(self.resume.enabled());
        self.resumed.clear();
        self.resume_timer = None;
        for action in cancelled {
            self.broadcast(Event::Notice {
                text: action.notice(clock),
                level: action.level(),
            });
        }
        // Events of the process that goes are not passed on.
        self.generation += 1;
        let old = self.claude.take();
        self.pending.clear();
        self.queued.clear();
        self.no_chips.clear();
        self.next_now = None;
        self.interrupted = false;
        self.working = false;
        self.stopping = None;
        self.turn_send = None;
        self.turn_written = None;
        self.launched_env = None;
        self.forget_gating();
        self.rules.clear();
        self.slash_commands.clear();
        self.relaunch = false;
        self.relaunch_told = false;
        self.launched_mode = None;
        self.status.running = false;
        self.status.model = swapped.model.clone();
        self.status.effort = swapped.effort.clone();
        self.status.mode = swapped.mode.clone();
        self.mode_known = true;
        self.asked_mode = None;
        self.status.context_tokens = 0;
        self.status.context_window = 0;
        self.version += 1;
        let update = Update::Swapped(swapped);
        self.listeners.retain(|s| s.send(update.clone()).is_ok());
        old
    }

    /// The chat the next process resumes. While a swap is pending, the one
    /// its agent had here before, if any: never a new one whose first turn
    /// did not succeed.
    pub(super) fn resumes(&self) -> Option<String> {
        if let Some((chat, _)) = &self.fork {
            return Some(chat.clone());
        }
        match (&self.handing, &self.swap) {
            (Some(handing), Some(memory)) => {
                (memory.earlier(&handing.backend)).map(|e| e.chat_id.clone())
            }
            _ => self.status.session_id.clone(),
        }
    }

    /// A process is about to start: what the last one had does not count.
    pub(super) fn forget_started(&mut self) {
        if let Some(handing) = &mut self.handing {
            handing.carried = false;
        }
        if let Some(pending) = self.swap.as_mut().and_then(|m| m.pending.as_mut()) {
            pending.started = None;
        }
    }

    /// The one way a message goes to the running agent: with the handoff
    /// before it while a swap is pending. The caller tells the listeners the
    /// message without the handoff, and then what [`State::tell_unhanded`]
    /// takes. Not for a message steered into a running turn, which has the
    /// handoff already.
    pub(super) fn write(&mut self, text: &str, images: &[Image]) -> io::Result<Sending> {
        let mut told = None;
        let mut carried = false;
        let mut handoff = None;
        if let Some(handing) = &self.handing {
            let resumes =
                (self.swap.as_ref()).is_some_and(|m| m.earlier(&handing.backend).is_some());
            let before = if resumes {
                &handing.texts.missed
            } else {
                &handing.texts.whole
            };
            match before {
                Some(_) if handing.commands && is_command(text) => {
                    told = Some(
                        "This command was sent without the earlier conversation: \
                         your next ordinary message brings it along.",
                    );
                }
                Some(before) => {
                    handoff = Some(format!("{before}{text}"));
                    carried = true;
                }
                None => carried = true,
            }
        }
        let whole = handoff.as_deref().unwrap_or(text);
        let claude = self.claude_mut()?;
        claude.send(whole, images)?;
        let written = claude.last_sent();
        if let Some(handing) = &mut self.handing {
            handing.carried = carried;
        }
        Ok((written, told))
    }

    /// Tells the user that a message went without the handoff, if it did.
    pub(super) fn tell_unhanded(&mut self, told: Option<&str>) {
        if let Some(told) = told {
            self.broadcast(Event::warn(told.into()));
        }
    }

    /// The agent says which chat it is in. While a swap is pending the
    /// thread's chat stays the one it last settled on, if it had one.
    pub(super) fn chat_started(&mut self, chat: &str) {
        if let Some(handing) = &mut self.handing
            && let Some(pending) = self.swap.as_mut().and_then(|m| m.pending.as_mut())
        {
            handing.failed_starts = 0;
            pending.started = Some(chat.into());
            if pending.from.is_some() {
                return;
            }
            // The first chat the thread ever has: it is kept from now on.
            pending.from = Some(AgentChat {
                backend: handing.backend.clone(),
                chat_id: chat.into(),
                model: self.status.model.clone(),
                effort: self.status.effort.clone(),
            });
        }
        self.status.session_id = Some(chat.into());
    }

    /// A turn ended: if it had the handoff and succeeded, the swap settles.
    pub(super) fn turn_over(&mut self, is_error: bool) {
        let Some(handing) = &mut self.handing else {
            return;
        };
        let carried = std::mem::take(&mut handing.carried);
        handing.ends += 1;
        if is_error || !carried {
            return;
        }
        let Some(memory) = &mut self.swap else { return };
        let Some(pending) = &mut memory.pending else {
            return;
        };
        let Some(chat) = pending.started.take() else {
            return;
        };
        // Back on the agent it left, the thread changed nothing.
        if let Some(start) = pending.start.take()
            && start.from != handing.backend
        {
            memory.points.push(SwapPoint {
                from: start.from,
                to: handing.backend.clone(),
                at: start.at,
                time_ms: start.time_ms,
            });
        }
        memory.earlier.retain(|e| e.backend != handing.backend);
        memory.pending = None;
        self.handing = None;
        self.status.session_id = Some(chat);
    }

    /// The process ended by itself. An earlier chat that its agent cannot
    /// reopen, time after time, is given up: the next process starts a new
    /// one, with the whole conversation.
    pub(super) fn process_over(&mut self) {
        let Some(handing) = &mut self.handing else {
            return;
        };
        handing.ends += 1;
        handing.carried = false;
        let Some(memory) = &mut self.swap else { return };
        let started = (memory.pending.as_mut()).and_then(|p| p.started.take());
        // A process the user closed did not fail.
        if started.is_some() || self.life == Life::Closed {
            return;
        }
        handing.failed_starts += 1;
        if handing.failed_starts < RESUME_TRIES || memory.earlier(&handing.backend).is_none() {
            return;
        }
        handing.failed_starts = 0;
        memory.earlier.retain(|e| e.backend != handing.backend);
        self.broadcast(Event::warn(
            "The agent could not reopen its earlier chat of this thread: the next \
                   message starts a new one, with the whole conversation."
                .into(),
        ));
    }
}

/// Whether `text` is a slash command: `/`, a name of letters, digits, `_`,
/// `-`, `:` and `.`, then white space or the end. `/usr/lib is broken` is
/// an ordinary message.
fn is_command(text: &str) -> bool {
    let Some(rest) = text.strip_prefix('/') else {
        return false;
    };
    let name = rest.split(char::is_whitespace).next().unwrap_or_default();
    !name.is_empty() && (name.chars()).all(|c| c.is_alphanumeric() || "_-:.".contains(c))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use h7_backend::fake::FakeBackend;
    use h7_backend::{Backend, Caps, Event};

    use super::is_command;
    use crate::Session;
    use crate::session::follow;
    use crate::swap::{HandoffTexts, Swap, SwapTarget};

    #[test]
    fn what_the_old_process_still_says_is_not_followed() {
        let backend = |id: &str| -> Arc<dyn Backend> {
            Arc::new(FakeBackend::new(id).with_caps(Caps {
                modes: vec!["default".into()],
                ..Caps::default()
            }))
        };
        let cwd = PathBuf::from(".");
        let session = Session::on(backend("claude"), cwd, None, None, None, Vec::new(), 0);
        session.send("hi").unwrap();
        let old = session.state().generation;
        let ended = Event::TurnEnded {
            usage: serde_json::Value::Null,
            context_tokens: 0,
            context_window: 0,
            cost_usd: 0.0,
            duration_ms: 0,
            is_error: false,
        };
        assert!(follow(&session.inner, old, ended));
        let version = session.snapshot().version;
        let swap = Swap {
            target: SwapTarget {
                backend: backend("codex"),
                model: None,
                effort: None,
                store: None,
            },
            mode: "default".into(),
            seen: 1,
            version,
            texts: HandoffTexts::default(),
            fresh: false,
            notice: String::new(),
        };
        session.transition().swap(swap).unwrap();
        let updates = session.listen();
        let before = session.snapshot();
        for late in [
            Event::Text { text: "x".into() },
            Event::Ended { reason: "x".into() },
        ] {
            assert!(!follow(&session.inner, old, late));
        }
        assert_eq!(session.snapshot(), before);
        assert!(updates.try_recv().is_err());
    }

    #[test]
    fn a_path_is_no_command() {
        for text in ["/compact", "/x y", "/a-b:c.d_1\nmore", "/2"] {
            assert!(is_command(text), "{text}");
        }
        for text in ["/usr/lib is broken", "/", "/ x", "x /y", "", " /x", "/x!"] {
            assert!(!is_command(text), "{text}");
        }
    }
}
