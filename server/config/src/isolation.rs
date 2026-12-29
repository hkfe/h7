//! `[isolation]` and isolation levels (spec 8).

use std::fmt;
use std::str::FromStr;

use h7_errors::Code;
use serde::{Deserialize, Serialize};

/// Isolation levels, loosest first: I0 trusted, I1 scoped (tools + folder
/// jail), I2 own worktree, I3 OS sandbox, I4 remote container or VM.
/// `Ord` is strictness: `I0 < I4`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Level {
    I0,
    I1,
    I2,
    I3,
    I4,
}

impl Level {
    pub const ALL: [Level; 5] = [Level::I0, Level::I1, Level::I2, Level::I3, Level::I4];

    /// `0` is I0 ... `4` is I4 (the number grants carry).
    pub fn from_level(level: u8) -> Option<Level> {
        Level::ALL.get(usize::from(level)).copied()
    }

    pub fn level(self) -> u8 {
        self as u8
    }
}

impl fmt::Display for Level {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Level::I0 => "I0",
            Level::I1 => "I1",
            Level::I2 => "I2",
            Level::I3 => "I3",
            Level::I4 => "I4",
        })
    }
}

/// A text that is not `I0` to `I4`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{text:?} is not an isolation level (I0 to I4)")]
pub struct LevelError {
    pub text: String,
}

impl FromStr for Level {
    type Err = LevelError;

    fn from_str(text: &str) -> Result<Level, LevelError> {
        match text {
            "I0" => Ok(Level::I0),
            "I1" => Ok(Level::I1),
            "I2" => Ok(Level::I2),
            "I3" => Ok(Level::I3),
            "I4" => Ok(Level::I4),
            _ => Err(LevelError {
                text: text.to_string(),
            }),
        }
    }
}

/// Which levels this build can enforce.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Enforce {
    pub worktrees: bool,
    pub os_sandbox: bool,
    pub remote: bool,
}

impl Enforce {
    /// 0.6.0 enforces I0 and I1 only (spec 8, 14).
    pub const V0_6: Enforce = Enforce {
        worktrees: false,
        os_sandbox: false,
        remote: false,
    };
}

/// A level as asked for, and as it actually runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Effective {
    pub asked: Level,
    pub runs_as: Level,
}

impl Effective {
    /// True when it runs looser than asked (I2 as I1); callers show it
    /// (`h7/isolation_fell_back`).
    pub fn fell_back(&self) -> bool {
        self.asked != self.runs_as
    }

    /// What `who` is told when it fell back, or `None` when it runs as
    /// asked. Only I2 falls back (to I1, while worktrees are not built).
    pub fn fell_back_text(&self, who: &str) -> Option<String> {
        self.fell_back().then(|| {
            format!(
                "{who} asked for isolation {} (its own worktree) but runs as {}: \
                 worktrees are not built yet, so it gets its granted tools inside \
                 the workspace folder it shares with other threads",
                self.asked, self.runs_as
            )
        })
    }
}

impl Level {
    /// How this level runs where `can` holds: I2 without worktrees runs as
    /// I1 (spec 8, the `swarm_workers` default), never silently: the
    /// thread is told (`h7/isolation_fell_back`) and the Warden's audit
    /// entries show it. I3 and I4 without their support are `None`, never
    /// weaker.
    pub fn enforce(self, can: Enforce) -> Option<Effective> {
        let runs_as = match self {
            Level::I0 | Level::I1 => self,
            Level::I2 if can.worktrees => Level::I2,
            Level::I2 => Level::I1,
            Level::I3 if can.os_sandbox => Level::I3,
            Level::I4 if can.remote => Level::I4,
            Level::I3 | Level::I4 => return None,
        };
        Some(Effective {
            asked: self,
            runs_as,
        })
    }
}

/// `[isolation]`, resolved.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Isolation {
    /// The user's own threads.
    pub default: Level,
    /// Workers a swarm starts.
    pub swarm_workers: Level,
    /// The strictest level this node allows.
    pub max: Level,
}

/// The built-in values (spec 8).
pub mod defaults {
    use super::Level;

    pub const DEFAULT: Level = Level::I0;
    pub const SWARM_WORKERS: Level = Level::I2;
    pub const MAX: Level = Level::I3;
}

pub const ISOLATION_LOOSER: Code = Code::new("h7/isolation_looser");
pub const ISOLATION_ABOVE_MAX: Code = Code::new("h7/isolation_above_max");
pub const ISOLATION_UNAVAILABLE: Code = Code::new("h7/isolation_unavailable");
/// A notice, not a refusal: the level runs looser than asked (I2 as I1).
pub const ISOLATION_FELL_BACK: Code = Code::new("h7/isolation_fell_back");
/// The next step shown with `h7/isolation_fell_back` (the registry holds
/// the same text).
pub const FELL_BACK_NEXT: &str = "nothing to do to go on; ask for I1, or set \
     isolation.swarm_workers = \"I1\", to stop this notice";

/// Why a thread cannot start at the level it asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum IsolationError {
    #[error("isolation {asked} is looser than its parent's {parent}")]
    Looser { parent: Level, asked: Level },
    #[error("isolation {asked} is stricter than isolation.max = {max}")]
    AboveMax { asked: Level, max: Level },
    #[error("isolation {asked} cannot be enforced yet")]
    Unavailable { asked: Level },
}

impl IsolationError {
    pub fn code(&self) -> Code {
        match self {
            IsolationError::Looser { .. } => ISOLATION_LOOSER,
            IsolationError::AboveMax { .. } => ISOLATION_ABOVE_MAX,
            IsolationError::Unavailable { .. } => ISOLATION_UNAVAILABLE,
        }
    }

    pub fn next_step(&self) -> String {
        match self {
            IsolationError::Looser { parent, .. } => {
                format!("start the child at {parent} or stricter")
            }
            IsolationError::AboveMax { max, .. } => {
                format!("ask for {max} or looser, or raise isolation.max in config.toml")
            }
            IsolationError::Unavailable { .. } => {
                "use I0, I1 or I2 (I2 runs as I1 until worktrees ship)".to_string()
            }
        }
    }
}

impl Level {
    /// The spec 8 rule "a child is never looser than its parent's grant":
    /// `self` (the child's level) must be `parent` or stricter. The one
    /// copy of the rule: [`Isolation::child`] and Plan 4's grant
    /// attenuation both call it.
    pub fn within(self, parent: Level) -> Result<(), IsolationError> {
        if self < parent {
            return Err(IsolationError::Looser {
                parent,
                asked: self,
            });
        }
        Ok(())
    }
}

impl Isolation {
    /// A thread the user starts: `isolation.default`.
    pub fn own_thread(&self, can: Enforce) -> Result<Effective, IsolationError> {
        self.allowed(self.default, can)
    }

    /// A worker a swarm under `parent` starts: `isolation.swarm_workers`,
    /// or the parent's level when that is stricter.
    pub fn swarm_worker(&self, parent: Level, can: Enforce) -> Result<Effective, IsolationError> {
        self.child(parent, Some(self.swarm_workers.max(parent)), can)
    }

    /// A child thread (subagent, workflow step) of a thread granted
    /// `parent`, asking for `asked` (the parent's level when `None`). Never
    /// looser than the parent (spec 8), never stricter than `max`, never
    /// run weaker than asked except I2 as I1.
    pub fn child(
        &self,
        parent: Level,
        asked: Option<Level>,
        can: Enforce,
    ) -> Result<Effective, IsolationError> {
        let asked = asked.unwrap_or(parent);
        asked.within(parent)?;
        self.allowed(asked, can)
    }

    fn allowed(&self, asked: Level, can: Enforce) -> Result<Effective, IsolationError> {
        if asked > self.max {
            return Err(IsolationError::AboveMax {
                asked,
                max: self.max,
            });
        }
        asked
            .enforce(can)
            .ok_or(IsolationError::Unavailable { asked })
    }
}
