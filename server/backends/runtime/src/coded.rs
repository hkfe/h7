//! `h7_errors::Coded` for the runtime's errors: the same text as each
//! type's own `code()`, as a typed code.

use h7_errors::{Code, Coded, INTERNAL};

use crate::helper::HelperError;
use crate::hot::SessionError;
use crate::launch::{DetectError, SpawnError};
use crate::login::StatusError;
use crate::rate::RateError;
use crate::record::RecordError;
use crate::session::{DriverError, EngineError};
use crate::warm::WarmError;

/// The typed form of a code text.
fn typed(text: &'static str) -> Code {
    Code::parse(text).unwrap_or(INTERNAL)
}

macro_rules! coded {
    ($($ty:ty),* $(,)?) => {
        $(impl Coded for $ty {
            fn code(&self) -> Code {
                typed(<$ty>::code(self))
            }
        })*
    };
}

coded!(
    DriverError,
    EngineError,
    RecordError,
    WarmError,
    SessionError,
    RateError
);

impl Coded for SpawnError {
    fn code(&self) -> Code {
        typed(SpawnError::code(self))
    }

    fn next_step(&self) -> Option<String> {
        match self {
            SpawnError::NotFound {
                hint: Some(hint), ..
            } => Some(hint.clone()),
            _ => None,
        }
    }
}

impl Coded for HelperError {
    fn code(&self) -> Code {
        typed(HelperError::code(self))
    }

    fn next_step(&self) -> Option<String> {
        match self {
            HelperError::Spawn(error) => Coded::next_step(error),
            _ => None,
        }
    }
}

impl Coded for DetectError {
    fn code(&self) -> Code {
        typed(DetectError::code(self))
    }

    fn next_step(&self) -> Option<String> {
        match self {
            DetectError::Spawn(error) => Coded::next_step(error),
            DetectError::TooOld { hint, .. } if !hint.is_empty() => Some(hint.clone()),
            _ => None,
        }
    }
}

impl Coded for StatusError {
    fn code(&self) -> Code {
        typed(StatusError::code(self))
    }

    fn next_step(&self) -> Option<String> {
        match self {
            StatusError::Spawn(error) => Coded::next_step(error),
            StatusError::TimedOut { .. } => None,
        }
    }
}
