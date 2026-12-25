//! Kernel errors (spec 10.2: typed, never plain strings).

use std::time::Duration;

use crate::Address;
use crate::letter::Letter;
use crate::store::StoreFault;

/// Why a letter was not accepted.
#[derive(Debug, thiserror::Error)]
pub enum SendError {
    /// The mailbox is full, or the address is held cold. The letter comes
    /// back; send it again after `retry_after` (spec 5, 10.1).
    #[error("{} is busy, retry after {retry_after:?}", .letter.to)]
    Busy {
        retry_after: Duration,
        letter: Box<Letter>,
    },
    /// The gate (the Warden) refused it; it was dropped.
    #[error("refused: {code}: {message}")]
    Refused { code: &'static str, message: String },
    /// No registered pattern matches the address.
    #[error("no actor is registered for {to}")]
    NoRoute { to: Address },
    /// The kernel is shutting down.
    #[error("the kernel has stopped")]
    Stopped,
}

impl SendError {
    pub fn retry_after(&self) -> Option<Duration> {
        match self {
            SendError::Busy { retry_after, .. } => Some(*retry_after),
            _ => None,
        }
    }

    /// The letter of a busy answer.
    pub fn into_letter(self) -> Option<Letter> {
        match self {
            SendError::Busy { letter, .. } => Some(*letter),
            _ => None,
        }
    }
}

/// Errors of the kernel's own operations (start, ensure, park).
#[derive(Debug, thiserror::Error)]
pub enum KernelError {
    #[error("the actor runtime could not spawn an actor: {0}")]
    Spawn(#[from] ractor::SpawnErr),
    #[error("no actor is registered for {to}")]
    NoRoute { to: Address },
    /// `retry_after`: the hold left, `None` when held until `Kernel::revive`.
    #[error("{addr} is held after too many failures")]
    Cold {
        addr: Address,
        retry_after: Option<Duration>,
    },
    #[error("{addr} could not wake")]
    WakeFailed { addr: Address },
    #[error("parking {addr} failed: {source}")]
    Park {
        addr: Address,
        #[source]
        source: tokio::task::JoinError,
    },
    #[error("the kernel has stopped")]
    Stopped,
}

/// Why a behaviour could not handle a letter or rebuild its state. The
/// kernel restarts it in place (spec 7.4).
#[derive(Debug, thiserror::Error)]
pub enum ActorFault {
    #[error(transparent)]
    Store(#[from] StoreFault),
    #[error("{code}: {source}")]
    Failed {
        code: &'static str,
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
}

impl ActorFault {
    pub fn failed(
        code: &'static str,
        source: impl std::error::Error + Send + Sync + 'static,
    ) -> ActorFault {
        ActorFault::Failed {
            code,
            source: Box::new(source),
        }
    }
}
