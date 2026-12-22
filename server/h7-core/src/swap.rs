//! Changing the coding agent under a thread, in place: what a thread
//! remembers of the agents it was on, and what a swap takes. The swap
//! itself is [`Transition::swap`](crate::Transition::swap); the whole
//! design is in `docs/superpowers/specs/2026-12-21-h7-backend-hotswap-design.md`.
//!
//! A swap **settles** when a turn of the new agent that carried the
//! handoff succeeds. Until then it is pending: the thread runs on the new
//! agent, but its chat id ([`Status::session_id`](crate::Status)) stays
//! the one of the agent it last settled on, so what is kept of the thread
//! always names a chat that works.

use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use h7_backend::Backend;
use serde::{Deserialize, Serialize};

use crate::{Agent, Todo};

/// The backends a thread can be swapped between.
pub const SWAPPABLE: [&str; 2] = ["claude", "codex"];

/// How often an agent may exit before it says it started, while it reopens
/// its earlier chat for a pending swap, before that chat is given up and
/// it starts a new one with the whole conversation.
pub const RESUME_TRIES: u32 = 2;

/// An agent a thread was on, and settled on, before the one it is on now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EarlierAgent {
    pub backend: String,
    /// The agent's own id of its chat, to resume it.
    pub chat_id: String,
    /// How many conversation events of the thread's transcript (user, text,
    /// tool call, tool result) there were when the thread left it. What
    /// comes after them is what it missed. Never an index into the log: a
    /// restart leaves some other events out.
    pub seen: u64,
}

/// One change of agent that settled: where in the thread it was, and when.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwapPoint {
    /// The backend the thread left, and the one it joined: never the same.
    pub from: String,
    pub to: String,
    /// Where the part of `to` begins: how many conversation events the
    /// transcript had when the user changed to it, counted as
    /// [`EarlierAgent::seen`]. Messages sent before the swap settled come
    /// after it: they were for `to`, also those it failed to answer.
    /// 0 if the transcript was lost since: the count starts again then.
    pub at: u64,
    /// When the user changed to it (Unix milliseconds).
    pub time_ms: u64,
}

/// What a pending swap adds to the [`SwapPoint`]s if it settles.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwapStart {
    /// The backend the thread was on before the swap; with several swaps
    /// before one settles, before the first of them.
    pub from: String,
    /// [`SwapPoint::at`] and [`SwapPoint::time_ms`], of the latest swap.
    pub at: u64,
    pub time_ms: u64,
}

/// The chat a thread last settled on, and what its agent ran with: what a
/// kept thread names while a swap is pending. For a thread that had no chat
/// at all when it was swapped, the first one a new agent gave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentChat {
    pub backend: String,
    pub chat_id: String,
    pub model: Option<String>,
    pub effort: Option<String>,
}

/// A swap that has not settled.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PendingSwap {
    /// The agent the thread last settled on. None if it never had a chat,
    /// and then only until the new agent gives one (`Started`): a thread
    /// with a chat is kept, sleeps and closes as any other. A second swap
    /// before the first settles keeps it.
    pub from: Option<AgentChat>,
    /// The chat id the new agent's running process gave (`Started`). Not
    /// kept: a new chat whose first turn never succeeded is not resumed.
    /// The hub makes it an alias of the thread, so that the chat still
    /// finds the thread and is not listed beside it.
    pub started: Option<String>,
    /// Where and when the user changed the agent. None if nobody did (a
    /// chat that is gone makes its own agent start a new one), and in a
    /// record that does not say: no point is noted then.
    pub start: Option<SwapStart>,
}

/// What a thread that ever changed agent remembers. H7's own transcript is
/// the thread's history from then on, whatever its agent can read back.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SwapMemory {
    /// One entry for each backend at most, the last left at the end. Never
    /// one for the agent the thread is settled on; while a swap is
    /// pending, the target's own (if it has one) stays until it settles.
    pub earlier: Vec<EarlierAgent>,
    pub pending: Option<PendingSwap>,
    /// Every change of agent that settled, in order. It only grows: a swap
    /// that is given up before a turn succeeded leaves nothing in it. Of
    /// two at the same position, nothing was said between them, or it is
    /// lost: the later one tells whose part begins there.
    pub points: Vec<SwapPoint>,
}

impl SwapMemory {
    /// The chat `backend` had here before, if any.
    pub fn earlier(&self, backend: &str) -> Option<&EarlierAgent> {
        self.earlier.iter().find(|e| e.backend == backend)
    }
}

/// The two texts a pending swap may put before the next message. Each is
/// put directly before it, with nothing added between: it ends with its own
/// separator. `None`: there is nothing to hand over.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct HandoffTexts {
    /// What an agent that resumes its earlier chat missed. Not used for an
    /// agent with no earlier chat.
    pub missed: Option<String>,
    /// The whole conversation, for a new chat.
    pub whole: Option<String>,
}

/// The conversation itself never reaches a log through `{:?}`.
impl std::fmt::Debug for HandoffTexts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let size = |text: &Option<String>| text.as_ref().map(String::len);
        f.debug_struct("HandoffTexts")
            .field("missed_bytes", &size(&self.missed))
            .field("whole_bytes", &size(&self.whole))
            .finish()
    }
}

/// An agent a thread may be swapped to, checked by
/// [`Core::swap_target`](crate::Core::swap_target), with what a new thread
/// on it gets from `config.toml`.
#[derive(Clone)]
pub struct SwapTarget {
    pub(crate) backend: Arc<dyn Backend>,
    pub(crate) model: Option<String>,
    pub(crate) effort: Option<String>,
    /// Where the agent's chats are stored, if H7 can read them back
    /// (Claude's folder): only a thread that never had a chat uses it.
    pub(crate) store: Option<PathBuf>,
}

impl SwapTarget {
    pub fn id(&self) -> String {
        self.backend.id().into()
    }

    /// Its name for people.
    pub fn name(&self) -> String {
        self.backend.name().into()
    }
}

/// What [`Transition::swap`](crate::Transition::swap) commits, all of it
/// or nothing.
#[derive(Clone)]
pub struct Swap {
    pub target: SwapTarget,
    /// The permission mode the thread is in on the new agent: the one it
    /// has if both agents know it, else `default`. Never
    /// `bypassPermissions`.
    pub mode: String,
    /// The conversation events in the transcript now: what the agent that
    /// is left has seen.
    pub seen: u64,
    /// The session's version ([`Transition::fence`](crate::Transition::fence))
    /// when `seen` and `texts` were made: if it moved since, the swap is
    /// refused ([`SwapError::Moved`]).
    pub version: u64,
    pub texts: HandoffTexts,
    /// The target's earlier chat is known to be gone: it starts a new one.
    pub fresh: bool,
    /// What the user is told, in the thread.
    pub notice: String,
}

/// The agent changed: what listeners hear ([`crate::Update::Swapped`]), in
/// order with the thread's other events.
#[derive(Debug, Clone, PartialEq)]
pub struct Swapped {
    /// None until the new agent says which it uses.
    pub model: Option<String>,
    pub mode: String,
    pub effort: Option<String>,
    pub notice: String,
}

/// A thread that changed agent, as it was kept: see
/// [`Core::restore_swapped`](crate::Core::restore_swapped).
#[derive(Debug, Clone)]
pub struct SwappedThread {
    /// The agent it runs on: the pending swap's target, if one is pending.
    pub backend: String,
    /// Its chat: the one it last settled on.
    pub chat_id: String,
    pub cwd: PathBuf,
    pub memory: SwapMemory,
    /// The subagents and todos its transcript shows.
    pub agents: Vec<Agent>,
    pub todos: Vec<Todo>,
    /// When it was last active (Unix ms): a subagent that still ran then
    /// is shown as stopped at that time.
    pub since_ms: u64,
}

/// Why a thread was not swapped. Nothing about it changed then, but that a
/// sleeping one may be awake.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SwapError {
    /// It is on that agent already (its name).
    Same(String),
    /// No such backend, or not one of [`SWAPPABLE`] (its id).
    NotSwappable(String),
    /// Turned off or misconfigured in `config.toml` (its id).
    Disabled(String),
    /// It cannot continue a chat after a restart (its name).
    CannotResume(String),
    /// It would read the folder's own settings, and the user has not
    /// trusted the folder (its name).
    Untrusted(String),
    /// It does not take this permission mode.
    Mode(String),
    /// A turn runs.
    Busy,
    /// An approval or question is open, or plugin hooks decide on one.
    Waiting,
    /// A message waits for the turn to end.
    Queued,
    /// A subagent still works.
    Agents,
    /// A fork whose first message was not sent.
    UnstartedFork,
    Closed,
    /// Something happened in the thread while the swap was made ready:
    /// try again.
    Moved,
    /// The thread has a chat, but its conversation cannot be read or is
    /// not there, so it cannot be handed over (why).
    Unreadable(String),
}

impl std::fmt::Display for SwapError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SwapError::Same(name) => write!(f, "this thread is on {name} already"),
            SwapError::NotSwappable(id) => write!(
                f,
                "a thread cannot change to '{id}' in place, only between {}",
                SWAPPABLE.join(" and ")
            ),
            SwapError::Disabled(id) => write!(
                f,
                "backend '{id}' is disabled or misconfigured: check [backends.{id}] and set enabled = true"
            ),
            SwapError::CannotResume(name) => write!(f, "{name} cannot continue a chat"),
            SwapError::Untrusted(name) => write!(f, "to use {name} here, trust the folder first"),
            SwapError::Mode(mode) => {
                write!(f, "the new agent cannot be started in {mode} mode")
            }
            SwapError::Busy => write!(f, "a turn is running: wait for it, or stop it"),
            SwapError::Waiting => write!(f, "an approval or question is open: answer it first"),
            SwapError::Queued => write!(f, "a message is waiting to be sent"),
            SwapError::Agents => write!(f, "a subagent is still working"),
            SwapError::UnstartedFork => {
                write!(f, "this fork has not started: send its first message")
            }
            SwapError::Closed => write!(f, "the session is closed"),
            SwapError::Moved => write!(f, "the thread changed meanwhile: try again"),
            SwapError::Unreadable(why) => {
                write!(f, "the thread's conversation cannot be read: {why}")
            }
        }
    }
}

impl std::error::Error for SwapError {}

/// A mark sent to a session's listeners between its events
/// ([`crate::Update::Fence`]): the listener that keeps the transcript says
/// when it got there, so all events before it are in the transcript.
#[derive(Clone, Default)]
pub struct Fence(Arc<(Mutex<bool>, Condvar)>);

impl Fence {
    /// The listener handled everything sent before the fence.
    pub fn reach(&self) {
        let (reached, wake) = &*self.0;
        *reached.lock().unwrap_or_else(|p| p.into_inner()) = true;
        wake.notify_all();
    }

    /// Waits up to `timeout` for [`Fence::reach`]; false if it did not come.
    pub(crate) fn wait(&self, timeout: Duration) -> bool {
        let (reached, wake) = &*self.0;
        let deadline = Instant::now() + timeout;
        let mut reached = reached.lock().unwrap_or_else(|p| p.into_inner());
        while !*reached {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            reached = (wake.wait_timeout(reached, left))
                .unwrap_or_else(|p| p.into_inner())
                .0;
        }
        true
    }
}

/// Two handles to the same fence are equal.
impl PartialEq for Fence {
    fn eq(&self, other: &Fence) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl std::fmt::Debug for Fence {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Fence")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fence_waits_until_it_is_reached_or_the_time_is_up() {
        let fence = Fence::default();
        assert!(!fence.wait(Duration::from_millis(10)));
        let other = fence.clone();
        let reaching = std::thread::spawn(move || other.reach());
        assert!(fence.wait(Duration::from_secs(10)));
        reaching.join().unwrap();
        assert!(fence.wait(Duration::ZERO));
    }

    #[test]
    fn a_handoff_is_never_printed() {
        let texts = HandoffTexts {
            missed: None,
            whole: Some("secret".into()),
        };
        assert!(!format!("{texts:?}").contains("secret"));
    }
}
