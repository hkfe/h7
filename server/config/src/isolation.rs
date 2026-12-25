//! `[isolation]` and isolation levels (spec 8).

use std::fmt;
use std::str::FromStr;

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
    /// True when it runs looser than asked (I2 as I1); callers show it.
    pub fn fell_back(&self) -> bool {
        self.asked != self.runs_as
    }
}

impl Level {
    /// How this level runs where `can` holds: I2 without worktrees runs as
    /// I1 (spec 8); I3 and I4 without their support are `None`, never
    /// silently weaker.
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
