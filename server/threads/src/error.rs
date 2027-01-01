//! `ThreadError`: every failure of the thread system, with a code and a
//! next step (spec 10.2). Sources stay `#[source]` fields, never strings.

use std::borrow::Cow;
use std::error::Error as StdError;

use h7_accounts::AccountsError;
use h7_kernel::Address;

use crate::codes;
use crate::stops::LeftOpen;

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
    /// What the last stop left open keeps a new process from starting.
    #[error("{why}")]
    NotStopped { addr: Address, why: LeftOpen },
    /// The login the thread is on cannot be used now, and no other one may
    /// stand in. The text names no folder; [`ThreadError::with_paths`] does.
    #[error("{}", login_text(why))]
    Login {
        addr: Address,
        why: Box<AccountsError>,
    },
    /// Text would go to a login, or somebody else might pay, without the
    /// user's word.
    #[error("{why}")]
    NeedsOk { why: String, how: String },
    #[error("{addr} has {} messages waiting already", crate::queue::MAX_QUEUED)]
    QueueFull { addr: Address },
    #[error("{name} is signed out. Nothing was sent.")]
    SignedOut { name: String, account: String },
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

/// Without a folder, and with the system's reason, which nothing else shows.
fn login_text(why: &AccountsError) -> String {
    match why {
        AccountsError::NotWritable { source, .. } => format!("{why}: {source}"),
        why => why.without_paths(),
    }
}

impl ThreadError {
    pub fn code(&self) -> &'static str {
        match self {
            ThreadError::NotCreated { .. } => codes::THREAD_NOT_CREATED,
            ThreadError::Exists { .. } => codes::THREAD_EXISTS,
            ThreadError::BadMessage { .. } => codes::THREAD_BAD_MESSAGE,
            ThreadError::Session { code, .. }
            | ThreadError::Narrow { code, .. }
            | ThreadError::Spawn { code, .. } => code,
            ThreadError::State { .. } => codes::THREAD_STATE,
            ThreadError::Cool { .. } => codes::THREAD_COOL_FAILED,
            ThreadError::NotStopped { .. } => codes::THREAD_NOT_STOPPED,
            ThreadError::Login { why, .. } => why.code(),
            ThreadError::NeedsOk { .. } => codes::ACCOUNT_NEEDS_OK,
            ThreadError::SignedOut { .. } => codes::ACCOUNT_SIGNED_OUT,
            ThreadError::QueueFull { .. } => crate::queue::QUEUE_FULL,
            ThreadError::Grant { .. } => codes::THREAD_GRANT_FAILED,
            ThreadError::Wider { .. } => codes::GRANT_WIDER,
            ThreadError::Rule { .. } => codes::RULE_INVALID,
            ThreadError::RuleSave { .. } => codes::RULE_SAVE_FAILED,
            ThreadError::HelperTimeout { .. } => codes::HELPER_TIMEOUT,
        }
    }

    pub fn next_step(&self) -> Cow<'static, str> {
        match self {
            // A child cannot move, so `/account` is no way out of it.
            ThreadError::Login { addr, why }
                if addr.depth() > 1
                    && matches!(
                        **why,
                        AccountsError::Removed { .. } | AccountsError::UnknownId(_)
                    ) =>
            {
                "start this agent again from its parent thread".into()
            }
            ThreadError::Login { why, .. } => why.next_step().into(),
            ThreadError::NeedsOk { how, .. } => how.clone().into(),
            ThreadError::SignedOut { account, .. } => {
                format!("on the computer H7 runs on: h7 account login {account}").into()
            }
            _ => codes::next_step(self.code()).into(),
        }
    }

    pub(crate) fn login(addr: &Address, why: AccountsError) -> ThreadError {
        ThreadError::Login {
            addr: addr.clone(),
            why: Box::new(why),
        }
    }

    /// The message with the login folder in it, for a client that may use
    /// accounts.
    pub fn with_paths(&self) -> String {
        match self {
            ThreadError::Login { why, .. }
                if !matches!(**why, AccountsError::NotWritable { .. }) =>
            {
                why.to_string()
            }
            other => other.to_string(),
        }
    }

    /// Whether the login is known to be gone or to be another one, and not
    /// only out of reach for now: then its process must stop.
    pub(crate) fn login_gone(&self) -> bool {
        match self {
            ThreadError::Login { why, .. } => !matches!(
                **why,
                AccountsError::NoAnswer { .. } | AccountsError::Unreadable { .. }
            ),
            _ => false,
        }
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
        Some(ThreadError::next_step(self).into_owned())
    }
}
