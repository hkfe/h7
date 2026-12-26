//! `ThreadError`: every failure of the thread system, with a code and a
//! next step (spec 10.2). Sources stay `#[source]` fields, never strings.

use std::error::Error as StdError;

use h7_kernel::Address;

use crate::codes;

pub type Source = Box<dyn StdError + Send + Sync>;

#[derive(Debug, thiserror::Error)]
pub enum ThreadError {
    #[error("{addr} has not been created yet")]
    NotCreated { addr: Address },
    #[error("{addr} already exists")]
    Exists { addr: Address },
    #[error("{addr} cannot read this message: {what}")]
    BadMessage { addr: Address, what: &'static str },
    #[error("the backend session of {addr} did not start")]
    Session {
        addr: Address,
        code: &'static str,
        #[source]
        source: Source,
    },
    #[error("the state of {addr} cannot be read")]
    State {
        addr: Address,
        #[source]
        source: Source,
    },
    #[error("cooling {addr} failed")]
    Cool {
        addr: Address,
        #[source]
        source: Source,
    },
    #[error("no grant for {addr}")]
    Grant {
        addr: Address,
        #[source]
        source: Source,
    },
    #[error("a child may not have these limits")]
    Narrow {
        code: &'static str,
        #[source]
        source: Source,
    },
    #[error("the limits asked for {addr} are wider than allowed: {why}")]
    Wider { addr: Address, why: &'static str },
    #[error("rule {spec:?} is not valid: {why}")]
    Rule { spec: String, why: String },
    #[error("saving an approval rule failed")]
    RuleSave {
        #[source]
        source: Source,
    },
    #[error("starting child {child} was refused: {reason}")]
    Spawn {
        child: Address,
        code: &'static str,
        reason: String,
    },
    #[error("a helper call waited {waited_ms} ms without a free slot")]
    HelperTimeout { waited_ms: u64 },
}

impl ThreadError {
    pub fn code(&self) -> &'static str {
        match self {
            ThreadError::NotCreated { .. } => codes::THREAD_NOT_CREATED,
            ThreadError::Exists { .. } => codes::THREAD_EXISTS,
            ThreadError::BadMessage { .. } => codes::THREAD_BAD_MESSAGE,
            ThreadError::Session { code, .. }
            | ThreadError::Narrow { code, .. }
            | ThreadError::Spawn { code, .. } => *code,
            ThreadError::State { .. } => codes::THREAD_STATE,
            ThreadError::Cool { .. } => codes::THREAD_COOL_FAILED,
            ThreadError::Grant { .. } => codes::THREAD_GRANT_FAILED,
            ThreadError::Wider { .. } => codes::GRANT_WIDER,
            ThreadError::Rule { .. } => codes::RULE_INVALID,
            ThreadError::RuleSave { .. } => codes::RULE_SAVE_FAILED,
            ThreadError::HelperTimeout { .. } => codes::HELPER_TIMEOUT,
        }
    }

    pub fn next_step(&self) -> &'static str {
        codes::next_step(self.code())
    }

    /// Boxes a source error for a `#[source]` field.
    pub fn source_of(e: impl StdError + Send + Sync + 'static) -> Source {
        Box::new(e)
    }
}

/// Joins the thread system to `h7-errors` (spec 10.2, Plan 11a Task 10):
/// `?` turns a `ThreadError` into an `H7Error` with this code, the message,
/// the source chain as cause, and the next step (miette renders it).
impl h7_errors::Coded for ThreadError {
    fn code(&self) -> h7_errors::Code {
        codes::coded(ThreadError::code(self))
    }

    fn next_step(&self) -> Option<String> {
        Some(ThreadError::next_step(self).to_string())
    }
}
