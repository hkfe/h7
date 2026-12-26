//! Changing the agent of a thread in place: the hub's part of
//! [`h7_core::swap`]. The hub has the transcript, so it builds the handoff,
//! keeps the thread's memory of its agents and moves its name and pin along
//! with its chat. The design is in
//! `docs/superpowers/specs/2026-12-21-h7-backend-hotswap-design.md`.
//!
//! Nothing here that [`Hub::forward`] calls may wait for a transition of a
//! session: whoever holds one may wait for the forwarder ([`Transition::fence`]).

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use h7_core::backends::DEFAULT;
use h7_core::swap::{
    HandoffTexts, SWAPPABLE, Swap, SwapError, SwapMemory, SwapTarget, SwappedThread,
};
use h7_core::{AllExtras, ChatExtras, ChatSummary, Scope, Session, Snapshot, Transition};
use h7_protocol::{ErrorCode, Event};

use super::{Failure, Hub, Listed, Live, Log, carried_mode, now_ms, settle_deltas};
use crate::kept::{Kept, KeptPending, KeptSwap};
use crate::plugins::{Shown, TrustFor};
use crate::{events, handoff, log};

/// How long a swap waits for the transcript to have everything the thread
/// said.
const FENCE: Duration = Duration::from_secs(5);

/// How often a swap is made ready again when something happened in the
/// thread meanwhile.
const TRIES: usize = 3;

impl Hub {
    /// Changes the agent of thread `session_id` to `backend`, in place: the
    /// thread keeps its id, windows, name, transcript and cost, and the new
    /// agent gets the conversation with the user's next message. Refused,
    /// and nothing changed, while a turn, an approval, a queued message or a
    /// subagent is active (see [`SwapError`]). In a folder the user has not
    /// trusted, where `backend` may not run, they are asked whether to: a yes
    /// then changes it.
    ///
    /// It waits for the old agent to stop, up to a few seconds. Never call
    /// it with a lock of the hub or a transition of the session held.
    pub fn swap_backend(&self, session_id: &str, backend: &str) -> Result<(), Failure> {
        let session = (self.session(session_id))
            .ok_or_else(|| (ErrorCode::NotFound, format!("no session {session_id}")))?;
        let from = session.backend_id();
        // Logs what is wrong in config.toml, as a new thread does.
        let known = self.backends();
        if from == backend {
            let name = (known.into_iter().find(|b| b.id == from)).map_or(from, |b| b.name);
            return Err(failure(SwapError::Same(name)));
        }
        if !SWAPPABLE.contains(&from.as_str()) {
            let only = SWAPPABLE.join(" or ");
            let why = format!(
                "a thread on '{from}' cannot change its agent in place, only one on {only}"
            );
            return Err((ErrorCode::BadRequest, why));
        }
        let cwd = session.status().cwd;
        let target = self.core.swap_target(backend, &cwd).map_err(|e| {
            if let SwapError::Untrusted(agent) = &e {
                self.ask_to_trust(session_id, backend, cwd, agent.clone());
            }
            failure(e)
        })?;
        let transition = session.transition();
        let mut tries = 1;
        while !self.try_swap(session_id, &session, &transition, &target)? {
            if tries == TRIES {
                return Err(failure(SwapError::Moved));
            }
            tries += 1;
        }
        log::write(format!(
            "session {session_id}: changed from {from} to {backend}"
        ));
        if let Some(live) = self.state().sessions.get_mut(session_id) {
            live.plugin_bypass = false;
        }
        // The windows have the new status and the notice by then.
        if let Err(e) = transition.fence(FENCE) {
            log::write(format!(
                "session {session_id}: after its change of agent: {e}"
            ));
        }
        drop(transition);
        self.refresh(session_id);
        Ok(())
    }

    /// Asks the windows on thread `session_id` whether to trust its folder
    /// `cwd`, so that `agent`, the
    /// backend `backend`, may take the thread over, which a yes does: H7 asks by itself
    /// only about a folder with settings of its own.
    fn ask_to_trust(&self, session_id: &str, backend: &str, cwd: PathBuf, agent: String) {
        let wanted = TrustFor::Thread {
            session_id: session_id.into(),
            backend: backend.into(),
        };
        if let Some(ui) = (self.plugins).ask_agent_trust(cwd, agent, wanted) {
            let shown = Shown {
                session_id: Some(session_id.into()),
                ui: vec![ui],
                ..Shown::default()
            };
            self.deliver(None, shown);
        }
    }

    /// Makes one swap ready and commits it. False, and nothing changed, if
    /// something happened in the thread meanwhile.
    fn try_swap(
        &self,
        session_id: &str,
        session: &Session,
        transition: &Transition<'_>,
        target: &SwapTarget,
    ) -> Result<bool, Failure> {
        transition.swappable().map_err(failure)?;
        (transition.wake()).map_err(|e| failure(SwapError::Unreadable(e.to_string())))?;
        self.reload(session_id);
        let version = transition.fence(FENCE).map_err(|e| {
            log::write(format!(
                "session {session_id}: cannot change its agent: {e}"
            ));
            failure(SwapError::Moved)
        })?;
        // One moment of the thread: if it is past `version`, the commit
        // below refuses.
        let snapshot = session.snapshot();
        let log = match self.state().sessions.get(session_id).map(|live| &live.log) {
            Some(Log::Read(log)) => log.clone(),
            Some(Log::Unread { .. }) => return Ok(false),
            None => return Err(failure(SwapError::Closed)),
        };
        let log = settled(log);
        let seen = handoff::conversation(&log);
        // A thread gets its chat only after its first message: with nothing
        // said, what was said is missing.
        if snapshot.status.session_id.is_some() && seen == 0 {
            let why = "nothing of it was found".into();
            return Err(failure(SwapError::Unreadable(why)));
        }

        let to = target.id();
        let earlier = (snapshot.swap.as_ref()).and_then(|memory| memory.earlier(&to));
        // Claude removes old chats: it could not go on in one of those.
        let fresh = to == DEFAULT && earlier.is_some_and(|e| self.core.chat(&e.chat_id).is_none());
        let earlier = earlier.filter(|_| !fresh);
        let cwd = &snapshot.status.cwd;
        let (texts, left_out) = handoff::texts(&log, earlier.map(|e| e.seen), cwd);
        let returning = earlier.is_some();
        let handed = match returning {
            true => texts.missed.is_some(),
            false => texts.whole.is_some(),
        };
        let notice = handoff::notice(&target.name(), returning, handed, left_out);

        let mode = match mode_for(&to, &snapshot) {
            Some(mode) => {
                h7_core::testkit::fault("hub.carry_mode").map_err(|e| {
                    let why = format!("cannot change to {to} in {mode} mode ({e})");
                    (ErrorCode::Internal, why)
                })?;
                mode
            }
            None => "default",
        };
        let swap = Swap {
            target: target.clone(),
            mode: mode.into(),
            seen,
            version,
            texts,
            fresh,
            notice,
        };
        match transition.swap(swap) {
            Ok(()) => Ok(true),
            Err(SwapError::Moved) => Ok(false),
            Err(e) => Err(failure(e)),
        }
    }

    /// Builds the handoff of a pending swap again, once a turn or process
    /// ended that left it pending: the next message must bring along what
    /// was said in it. Nothing for any other thread.
    ///
    /// The forwarder calls it before it passes the next fence, which every
    /// send waits for while a swap is pending.
    pub(super) fn renew_handoff(&self, session_id: &str, session: &Session) {
        let snapshot = session.snapshot();
        let pending = |memory: &&SwapMemory| memory.pending.is_some();
        let Some(memory) = snapshot.swap.as_ref().filter(pending) else {
            return;
        };
        let Some(log) = (self.state().sessions.get(session_id)).map(|l| l.log.events().clone())
        else {
            return;
        };
        session.renew_handoff(handoff_texts(settled(log), memory, &snapshot));
    }

    /// Chat `chat` was started for thread `session_id`. If the thread
    /// changed agent, the chat finds it from now on, and is not listed
    /// beside it, also if it is given up because its first turn fails: it
    /// becomes one of the thread's aliases, unless it is its chat.
    ///
    /// Taken from the `started` event: the session may have forgotten the
    /// chat by the time the hub hears of it.
    pub(super) fn note_chat(&self, session_id: &str, chat: &str) {
        let mut state = self.state();
        if let Some(live) = state.sessions.get_mut(session_id)
            && live.snapshot.swap.is_some()
            && live.naming.chat_id.as_deref() != Some(chat)
            && !live.aliases.iter().any(|a| a == chat)
        {
            live.aliases.push(chat.into());
        }
    }

    /// Thread `session_id`, which changed agent, is on chat `new` now, not
    /// `old`: its name, pin and plugin meta follow, once its record names
    /// `new`. True if they did. If the record could not be written they stay
    /// where the record on disk looks for them, and the next start moves
    /// them ([`Hub::mend`]).
    pub(super) fn follow_chat(&self, session_id: &str, old: &str, new: &str) -> bool {
        let moved = h7_core::testkit::fault("hub.settled").and_then(|()| {
            // On the forwarder, which cannot wait for itself: what the
            // thread said is in its log by now (see `settles_early`).
            self.save()?;
            let kept = (self.memory().written.iter())
                .any(|t| t.id.as_deref() == Some(session_id) && t.chat_id == new);
            if !kept {
                return Err(std::io::Error::other("the thread's record was not written"));
            }
            h7_core::testkit::fault("hub.move_chat")?;
            // Those an earlier move left behind too.
            let mut before = (self.state().sessions.get(session_id))
                .map(|live| live.aliases.clone())
                .unwrap_or_default();
            before.retain(|chat| chat != old);
            before.push(old.into());
            self.move_extras(&before, new, &self.core.chat_extras())
                .map(|_| ())
        });
        if let Err(e) = &moved {
            log::write(format!(
                "session {session_id}: {old} -> {new}: its name and pin move at the next start: {e}"
            ));
        }
        moved.is_ok()
    }

    /// Sees to it that `thread`, the record of one that changed agent, can
    /// be held again: called before its naming is read. `stored` are the
    /// chats Claude has (none: unknown, and no chat counts as gone),
    /// `extras` H7's extras as they are now. True if it changed those.
    ///
    /// - The Claude chat it would resume is gone: it goes on in a new one,
    ///   with the conversation, which H7 has.
    /// - A name, pin or plugin meta is still on a chat it had before (the
    ///   last server ended before it moved them, see [`Hub::follow_chat`]):
    ///   it moves to the thread's chat.
    pub(super) fn mend(
        &self,
        thread: &mut Kept,
        stored: Option<&HashSet<String>>,
        extras: &AllExtras,
    ) -> bool {
        if thread.swap.is_none() || thread.recovery_error.is_some() {
            return false;
        }
        if thread.runs_on().0 == DEFAULT
            && let Some(chat) = thread.resumes()
            && stored.is_some_and(|ids| !ids.contains(chat))
        {
            log::write(format!(
                "chat {chat}: Claude no longer has it: its thread goes on in a new one"
            ));
            thread.chat_gone();
        }
        let chat = &thread.chat_id;
        self.move_extras(&thread.aliases, chat, extras)
            .unwrap_or_else(|e| {
                log::write(format!(
                    "chat {chat}: cannot move its name and pin to it: {e}"
                ));
                false
            })
    }

    /// Moves what H7 keeps of the chats `before` (the last one wins), as
    /// `extras` has it, to chat `to`. True if there was any.
    fn move_extras(
        &self,
        before: &[String],
        to: &str,
        extras: &AllExtras,
    ) -> std::io::Result<bool> {
        let mut moved = false;
        for chat in before.iter().rev().filter(|c| extras.contains_key(*c)) {
            self.core.move_chat(chat, to)?;
            // v2 thread stores follow the chat too, as in `settle_chat`.
            self.plugins_v2.core().storage.chat_moved(chat, to);
            moved = true;
        }
        Ok(moved)
    }

    /// The session of kept `thread`, asleep, and the transcript H7 has of
    /// it if that is the thread's history. The caller sets its rules, cost,
    /// model, mode and effort.
    pub(super) fn restore(&self, thread: &Kept) -> std::io::Result<(Session, Vec<Arc<Event>>)> {
        let mut transcript = kept_transcript(thread);
        let Some(memory) = thread.memory() else {
            let session =
                (self.core).restore_thread(&thread.backend, &thread.chat_id, thread.cwd.clone())?;
            return Ok((session, transcript));
        };

        let mut agents = Vec::new();
        let mut todos = Vec::new();
        for event in &transcript {
            match event.as_ref() {
                Event::Agent { agent } => agents.push(events::core_agent(agent)),
                Event::Todos { todos: list } => todos = events::core_todos(list),
                _ => {}
            }
        }
        let session = self.core.restore_swapped(SwappedThread {
            backend: thread.runs_on().0.into(),
            chat_id: thread.chat_id.clone(),
            cwd: thread.cwd.clone(),
            memory,
            agents,
            todos,
            since_ms: thread.since_ms.unwrap_or_else(now_ms),
        })?;
        // A subagent that still ran is shown as stopped.
        let agents: BTreeMap<String, h7_core::Agent> = (session.agents().into_iter())
            .map(|agent| (agent.id.clone(), agent))
            .collect();
        for event in &mut transcript {
            if let Event::Agent { agent } = event.as_ref()
                && let Some(now) = agents.get(&agent.id)
            {
                *event = Arc::new(Event::Agent {
                    agent: events::agent(now),
                });
            }
        }
        // Before anybody can send to it: without its texts, a pending swap
        // would settle with nothing handed over.
        let snapshot = session.snapshot();
        if let Some(memory) = snapshot.swap.as_ref().filter(|m| m.pending.is_some()) {
            session.renew_handoff(handoff_texts(transcript.clone(), memory, &snapshot));
        }
        Ok((session, transcript))
    }

    /// The chats of `scope`: Claude's, and those only H7 can list
    /// ([`Hub::own_chats`]); this folder's first, each group newest first,
    /// the pinned ones before all.
    ///
    /// A thread that changed agent is one chat, whatever chats its agents
    /// have of it: those it had before are left out, and its own row takes
    /// the place of Claude's.
    pub fn chats(&self, scope: &Scope) -> Vec<Listed> {
        let claude = self.core.chats(scope.clone());
        self.catch_up(&claude);
        let (own, hidden) = self.own_threads();
        let own = self.own_rows(own, scope);
        let replaced: BTreeSet<&str> = own.iter().map(|(c, ..)| c.id.as_str()).collect();
        let mut listed: Vec<Listed> = (claude.into_iter())
            .filter(|(c, _)| !hidden.contains(&c.id) && !replaced.contains(c.id.as_str()))
            .map(|(c, e)| (c, e, None))
            .collect();
        if !own.is_empty() {
            listed.extend(own);
            listed
                .sort_by(|(a, ..), (b, ..)| b.here.cmp(&a.here).then(b.modified.cmp(&a.modified)));
            listed.sort_by_key(|(_, e, _)| !e.pinned);
        }
        listed
    }

    /// The threads take over what became of their chats outside H7, in a
    /// `claude` of the user's: the name it has there, and when it last
    /// changed, for one that sleeps here.
    fn catch_up(&self, listed: &[(ChatSummary, ChatExtras)]) {
        let chats: BTreeMap<&str, _> = listed.iter().map(|c| (c.0.id.as_str(), c)).collect();
        for (id, live) in self.state().sessions.iter_mut() {
            let chat = (live.naming.chat_id.as_deref()).and_then(|id| chats.get(id));
            // One that changed agent has a title of its own.
            let Some((chat, _)) = chat.filter(|_| live.snapshot.swap.is_none()) else {
                continue;
            };
            if let Some(given) = &chat.given {
                // `listed` was read before this lock: a name the user gave
                // since stays, and any but an automatic one.
                if std::mem::take(&mut live.naming.automatic) {
                    live.naming.name = None;
                }
                live.naming.claude_title = Some(given.clone());
            }
            let written = (chat.modified.duration_since(std::time::UNIX_EPOCH))
                .map_or(0, |at| at.as_millis() as u64);
            // `claude` writes a little after its turn is over.
            let known = live.sent.since_ms.unwrap_or(0) + 60_000;
            if live.snapshot.asleep() && written > known {
                live.written_ms = Some(written);
            }
            super::update(id, live, None);
        }
    }

    /// The threads [`Hub::own_chats`] lists, and the chats that are only a
    /// part of a thread that changed agent, held or closed: none that a
    /// thread is on. All from one moment, so a thread that is closed,
    /// reopened or changes agent meanwhile is still one chat.
    pub(super) fn own_threads(&self) -> (Vec<OwnChat>, BTreeSet<String>) {
        let mut chats = BTreeSet::new();
        let mut on = BTreeSet::new();
        // The memory lock comes first, as in `save`.
        let memory = self.memory();
        let state = self.state();
        for thread in &memory.closed_threads {
            on.insert(thread.chat_id.clone());
            if thread.swap.is_some() {
                chats.extend(thread.aliases.iter().cloned());
            }
        }
        for live in state.sessions.values() {
            on.extend(live.naming.chat_id.clone());
            if live.snapshot.swap.is_some() {
                chats.extend(live.aliases.iter().cloned());
            }
        }
        let held: BTreeSet<&String> = (state.sessions.values())
            .flat_map(|live| live.naming.chat_id.iter().chain(&live.aliases))
            .collect();
        let closed = (memory.closed_threads.iter().rev())
            .filter(|t| !held.contains(&t.chat_id))
            .map(OwnChat::closed);
        let own = (state.sessions.values())
            .filter_map(OwnChat::open)
            .chain(closed)
            .collect();
        (own, &chats - &on)
    }
}

/// The transcript in the record of `thread`, as a new process goes on from
/// it.
pub(super) fn kept_transcript(thread: &Kept) -> Vec<Arc<Event>> {
    let mut transcript: Vec<Arc<Event>> = (thread.transcript.iter())
        .filter(|event| {
            // Requests belong to the old process and cannot be answered.
            !matches!(
                event.as_ref(),
                Event::ApprovalNeeded { .. }
                    | Event::Question { .. }
                    | Event::Status { .. }
                    | Event::SessionUpdated { .. }
            )
        })
        .cloned()
        .collect();
    // Partial streaming output belongs to the old process. Keep it as text
    // before the next process starts another block.
    settle_deltas(
        &mut transcript,
        &Event::Ended {
            reason: "server restarted".into(),
        },
    );
    transcript
}

/// What H7 knows of a chat it lists itself (see [`Hub::own_chats`]).
pub(super) struct OwnChat {
    pub chat_id: String,
    /// The chats a thread that changed agent had before.
    earlier: Vec<String>,
    /// Its title without a name given in H7.
    pub title: Option<String>,
    pub cwd: PathBuf,
    /// When it last became busy or idle, or was closed (Unix ms).
    pub since_ms: u64,
    /// The agent it runs on: a pending swap's target, as its record says
    /// (see [`super::backend_tag`]).
    pub backend: String,
    pub backend_name: Option<String>,
    pub transcript_file: Option<String>,
}

impl OwnChat {
    /// That of open thread `live`: none while it has no chat, or if it is
    /// Claude's alone.
    fn open(live: &Live) -> Option<OwnChat> {
        let on = &live.snapshot;
        if on.backend == DEFAULT && on.swap.is_none() {
            return None;
        }
        Some(OwnChat {
            chat_id: live.naming.chat_id.clone()?,
            earlier: (on.swap.as_ref()).map_or_else(Vec::new, |_| live.aliases.clone()),
            title: (live.naming.claude_title.clone()).or_else(|| live.first_user.clone()),
            cwd: on.status.cwd.clone(),
            since_ms: live.sent.since_ms.unwrap_or_default(),
            backend: on.backend.clone(),
            backend_name: Some(on.backend_name.clone()),
            transcript_file: None,
        })
    }

    fn closed(thread: &Kept) -> OwnChat {
        OwnChat {
            chat_id: thread.chat_id.clone(),
            earlier: (thread.swap.as_ref()).map_or_else(Vec::new, |_| thread.aliases.clone()),
            title: thread.title.clone(),
            cwd: thread.cwd.clone(),
            since_ms: thread.since_ms.unwrap_or_default(),
            backend: thread.runs_on().0.into(),
            backend_name: None,
            transcript_file: thread.transcript_file.clone(),
        }
    }

    /// H7's extras of it: those of its chat, or of one it had before if
    /// they did not move yet (see [`Hub::follow_chat`]).
    pub fn extras(&self, extras: &AllExtras) -> ChatExtras {
        (std::iter::once(&self.chat_id).chain(&self.earlier))
            .find_map(|chat| extras.get(chat).cloned())
            .unwrap_or_default()
    }
}

/// What a record says of the agents of a thread, all from one snapshot.
pub(super) struct OnAgent {
    pub backend: String,
    pub chat_id: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub aliases: Vec<String>,
    pub swap: Option<KeptSwap>,
}

/// The agent and chat a record of thread `live` names, as `snapshot` says:
/// `chat_id`, its chat, or while a swap is pending the agent and chat the
/// thread last settled on. A thread that has no chat yet is as a new one on
/// the agent it is on.
pub(super) fn on_agent(live: &Live, snapshot: &Snapshot, chat_id: String) -> OnAgent {
    let status = &snapshot.status;
    let mut on = OnAgent {
        backend: snapshot.backend.clone(),
        chat_id,
        model: status.model.clone(),
        effort: status.effort.clone(),
        aliases: live.aliases.clone(),
        swap: None,
    };
    let Some(memory) = snapshot.swap.as_ref().filter(|_| !on.chat_id.is_empty()) else {
        return on;
    };
    on.aliases
        .extend(memory.earlier.iter().map(|e| e.chat_id.clone()));
    let mut pending = None;
    if let Some(swap) = &memory.pending {
        // It has none only while the thread has no chat.
        let Some(from) = swap.from.clone() else {
            return on;
        };
        on.aliases.extend(swap.started.clone());
        pending = Some(KeptPending {
            backend: std::mem::replace(&mut on.backend, from.backend),
            model: std::mem::replace(&mut on.model, from.model),
            effort: std::mem::replace(&mut on.effort, from.effort),
            start: swap.start.clone(),
        });
        on.chat_id = from.chat_id;
    }
    // The hub may not have taken in yet that a swap settled, or that Claude
    // resumed the chat under a new id: whoever looks for a chat in a record,
    // or for the name still on it, needs only its chat and its aliases.
    on.aliases.extend(live.naming.chat_id.clone());
    let mut seen = BTreeSet::from([on.chat_id.clone()]);
    on.aliases.retain(|chat| seen.insert(chat.clone()));
    on.swap = Some(KeptSwap {
        earlier: memory.earlier.clone(),
        pending,
        points: memory.points.clone(),
    });
    on
}

/// The mode the thread has on backend `to`; none for `default`. While the
/// old agent has not confirmed the last mode the user chose, the stricter of
/// that one and the one it is in: nobody hears its answer any more.
fn mode_for<'a>(to: &str, snapshot: &'a Snapshot) -> Option<&'a str> {
    let strict = |mode: &Option<&str>| match mode {
        Some("plan") => 0,
        Some("acceptEdits") => 2,
        _ => 1,
    };
    std::iter::once(&snapshot.status.mode)
        .chain(&snapshot.asked_mode)
        .map(|mode| carried_mode(&snapshot.backend, to, mode))
        .min_by_key(strict)
        .flatten()
}

impl Hub {
    /// What a plugin may read of chat `chat_id`, if the thread on it ever
    /// changed agent: H7's own transcript, as the agent's file has only its
    /// part, and the handoffs. `None` for any other chat. Empty until the
    /// agent the thread changed to has the conversation, with the user's
    /// next message: plugins hand what they read to Claude, which would get
    /// it before the user sends it there.
    pub fn swapped_transcript(&self, chat_id: &str) -> Option<Vec<Arc<Event>>> {
        let known: Vec<(String, Session)> = (self.state().sessions.iter())
            .map(|(id, live)| (id.clone(), live.session.clone()))
            .collect();
        for (id, session) in known {
            let now = session.snapshot();
            let Some(memory) = &now.swap else { continue };
            let started = (memory.pending.as_ref()).and_then(|p| p.started.as_deref());
            let current = now.status.session_id.as_deref() == Some(chat_id);
            if memory.pending.is_some() || now.backend != DEFAULT {
                if current || started == Some(chat_id) {
                    return Some(Vec::new());
                }
                continue;
            }
            // A plugin may ask by the chat the thread had until a moment ago.
            if !current && !memory.earlier.iter().any(|e| e.chat_id == chat_id) {
                continue;
            }
            let state = self.state();
            let log = state
                .sessions
                .get(&id)
                .map(|live| live.log.events().clone());
            return Some(log.unwrap_or_default());
        }
        None
    }
}

/// Whether `now` says that the pending swap of thread `live` settled, and
/// the log does not have the end of the turn that settled it yet.
pub(super) fn settles_early(live: &Live, now: &Snapshot) -> bool {
    let pending = |snapshot: &Snapshot| {
        (snapshot.swap.as_ref()).is_some_and(|memory| memory.pending.is_some())
    };
    pending(&live.snapshot) && !pending(now) && now.turns > live.turns
}

/// `log` with text that was still streaming settled, as when its process
/// ends.
fn settled(mut log: Vec<Arc<Event>>) -> Vec<Arc<Event>> {
    let ended = Event::Ended {
        reason: String::new(),
    };
    settle_deltas(&mut log, &ended);
    log
}

/// What `log` hands over to the agent the thread is on now.
fn handoff_texts(log: Vec<Arc<Event>>, memory: &SwapMemory, snapshot: &Snapshot) -> HandoffTexts {
    let seen = memory.earlier(&snapshot.backend).map(|e| e.seen);
    handoff::texts(&log, seen, &snapshot.status.cwd).0
}

/// What a client is told when a thread was not swapped.
fn failure(e: SwapError) -> Failure {
    let code = match e {
        SwapError::Closed => ErrorCode::NotFound,
        SwapError::Untrusted(_) | SwapError::Disabled(_) => ErrorCode::Forbidden,
        SwapError::Moved | SwapError::Unreadable(_) => ErrorCode::Internal,
        _ => ErrorCode::BadRequest,
    };
    (code, e.to_string())
}
