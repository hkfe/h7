//! Messages a thread actor reads (as `Body::Local` values) and its
//! replies. Services (Plan 7), the limits keeper and parent threads send
//! them; every one passes the Warden, which learns the action from
//! `action_of` (the server chains it into its `Classify<Body>`).

use std::path::PathBuf;

use h7_backend_contract::Image;
use h7_identity::{Level, Limits, Tools};
use h7_kernel::{Address, Body};
use h7_warden::Action;
use serde::{Deserialize, Serialize};

use crate::ThreadError;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadKind {
    Thread,
    Agent,
    Workflow,
}

impl ThreadKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ThreadKind::Thread => "thread",
            ThreadKind::Agent => "agent",
            ThreadKind::Workflow => "workflow",
        }
    }

    pub fn from_kind(kind: &str) -> Option<ThreadKind> {
        match kind {
            "thread" => Some(ThreadKind::Thread),
            "agent" => Some(ThreadKind::Agent),
            "workflow" => Some(ThreadKind::Workflow),
            _ => None,
        }
    }

    /// The kind of thread at `addr`: its last address kind.
    pub fn of(addr: &Address) -> Option<ThreadKind> {
        addr.kind().and_then(ThreadKind::from_kind)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    Hot,
    Warm,
    Cold,
}

impl Tier {
    pub fn as_str(self) -> &'static str {
        match self {
            Tier::Hot => "hot",
            Tier::Warm => "warm",
            Tier::Cold => "cold",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct CreateThread {
    pub kind: ThreadKind,
    pub title: String,
    pub backend: String,
    pub model: Option<String>,
    pub mode: Option<String>,
    pub cwd: PathBuf,
    pub background: bool,
    /// A subagent the parent's CLI runs itself (spec 7.2 mirrored
    /// workflows): it holds no spawn slot and takes no messages.
    pub mirrored: bool,
    /// The limits of every level from the root to this thread (Decision 5).
    pub chain: Vec<Limits>,
    /// The logins whose text it starts with: a fork has its parent's
    /// conversation, a child's prompt was made from it.
    pub seen: Vec<String>,
}

/// Where a fork starts (`thread.fork`): the thread it continues, the
/// last entry of that thread it holds, and the backend session it forks
/// on its first message.
#[derive(Clone, Debug, PartialEq)]
pub struct ForkOf {
    pub thread: Address,
    pub seq: u64,
    pub session: String,
    /// The session may lack messages of the thread.
    pub behind: bool,
    /// Whose login has the session (`ThreadState::person`).
    pub person: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Say {
    pub text: String,
    pub images: Vec<Image>,
}

/// What a parent asks for a child; every field can only narrow (spec 8).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ChildAsk {
    pub tools: Option<Tools>,
    pub token_budget: Option<u64>,
    pub wall_budget_ms: Option<u64>,
    pub concurrency: Option<u32>,
    pub isolation: Option<Level>,
    pub read_only: bool,
    /// A worker of a swarm (spec 8 `[isolation] swarm_workers`): Task 15
    /// sets it for every child a `Workflow` thread spawns.
    pub swarm_worker: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SpawnChild {
    pub kind: ThreadKind,
    pub id: String,
    pub title: String,
    pub backend: String,
    pub model: Option<String>,
    pub prompt: String,
    pub ask: ChildAsk,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ChildDone {
    pub child: Address,
    pub status: String,
    pub tokens: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ThreadMsg {
    Create(CreateThread),
    /// A `Create` of a top-level thread that forks another (`thread.fork`).
    Fork {
        create: CreateThread,
        of: ForkOf,
    },
    Say(Say),
    Interrupt,
    Cool,
    /// Starts a new session on the backend the thread is on; the next
    /// message brings the whole conversation from the log.
    Fresh,
    Status,
    Spawn(SpawnChild),
    ChildDone(ChildDone),
}

#[derive(Clone, Debug, PartialEq)]
pub struct ThreadInfo {
    pub thread: Address,
    pub title: String,
    pub status: String,
    pub tier: Tier,
    pub tokens: u64,
    /// It was sent a message.
    pub asked: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ThreadReply {
    Created { thread: Address },
    Accepted,
    Cooled { warm: bool },
    Info(ThreadInfo),
    Spawned { child: Address, queued: bool },
    Failed { code: &'static str, message: String },
}

impl ThreadReply {
    pub fn failed(e: &ThreadError) -> ThreadReply {
        ThreadReply::Failed {
            code: e.code(),
            message: e.to_string(),
        }
    }
}

/// The Warden action of a thread message (Decision 7): a `Create` for a
/// child (a chain longer than one level) that is not mirrored is the
/// spawn; any other thread message is a plain call. `None` for bodies that
/// are not thread messages.
pub fn action_of(body: &Body) -> Option<Action> {
    let msg = body.get::<ThreadMsg>()?;
    Some(match msg {
        ThreadMsg::Create(c) if c.chain.len() > 1 && !c.mirrored => Action::Spawn,
        _ => Action::Call,
    })
}
