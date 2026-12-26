//! What a stopped backend session leaves behind (spec 7.3, warm tier): all
//! a new process needs to resume it, aimed at the spec's ~1 MB.

use h7_backend_contract::Limits;
use serde::{Deserialize, Serialize};

use crate::codes;
use crate::mirror::MirrorState;
use crate::session::{RunEnd, SessionStart};

/// The leading byte of an encoded warm state; `decode` refuses any other.
pub const WARM_VERSION: u8 = 1;
/// The spec's ~1 MB warm-tier aim, in bytes, version byte included.
pub const WARM_LIMIT: usize = 1_048_576;

/// A stopped session: its start (secret names only, never values), what its
/// last run reported, and the subagent mirror.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WarmState {
    pub start: SessionStart,
    pub session_id: Option<String>,
    pub model: Option<String>,
    pub mode: Option<String>,
    pub limits: Option<Limits>,
    pub mirror: MirrorState,
    pub engine_state: Option<serde_json::Value>,
    pub stopped_ms: u64,
}

/// Why a warm state could not be encoded or decoded.
#[derive(Debug, thiserror::Error)]
pub enum WarmError {
    #[error("warm state version {0} is not one this H7 reads")]
    Version(u8),
    #[error("warm state is empty")]
    Empty,
    #[error("warm state is not valid")]
    Json(#[source] serde_json::Error),
    #[error("warm state is {bytes} bytes, over the 1 MiB warm limit")]
    TooLarge { bytes: usize },
}

impl WarmError {
    /// The stable error code (`record_failed` for every variant).
    pub fn code(&self) -> &'static str {
        codes::RECORD_FAILED
    }
}

impl WarmState {
    /// The warm state for a session started with `start` whose last run
    /// ended with `end`.
    pub fn new(
        start: SessionStart,
        end: RunEnd,
        mirror: MirrorState,
        stopped_ms: u64,
    ) -> WarmState {
        WarmState {
            session_id: end.session_id,
            model: end.model,
            mode: end.mode,
            limits: end.limits,
            engine_state: end.engine_state,
            start,
            mirror,
            stopped_ms,
        }
    }

    /// The start for a new process that resumes the reported session with
    /// the latest model and mode; a fresh start when no session id was seen.
    pub fn resume_start(&self) -> SessionStart {
        let mut start = self.start.clone();
        start.resume = self.session_id.clone();
        start.fork = false;
        if self.model.is_some() {
            start.model = self.model.clone();
        }
        if self.mode.is_some() {
            start.mode = self.mode.clone();
        }
        start
    }

    /// Like `resume_start`, as a fork of the reported session. With no
    /// reported session id there is nothing to fork from, so `fork` stays
    /// `false` and this is a fresh start (the plan's "`fork: true`" assumes
    /// an id).
    pub fn fork_start(&self) -> SessionStart {
        let mut start = self.resume_start();
        start.fork = start.resume.is_some();
        start
    }

    /// The version byte and the JSON, refused with `TooLarge` over `WARM_LIMIT`.
    pub fn encode(&self) -> Result<Vec<u8>, WarmError> {
        let bytes = self.to_bytes()?;
        if bytes.len() > WARM_LIMIT {
            return Err(WarmError::TooLarge { bytes: bytes.len() });
        }
        Ok(bytes)
    }

    /// Never `TooLarge`: drops the engine state, then closed agents; returns
    /// the lean form even if open agents alone exceed the limit, so a thread
    /// always cools. `true` when it dropped something.
    pub fn encode_fitting(&self) -> Result<(Vec<u8>, bool), WarmError> {
        match self.encode() {
            Err(WarmError::TooLarge { .. }) => {}
            other => return other.map(|bytes| (bytes, false)),
        }
        let mut lean = self.clone();
        lean.engine_state = None;
        match lean.encode() {
            Err(WarmError::TooLarge { .. }) => {}
            other => return other.map(|bytes| (bytes, true)),
        }
        lean.mirror.agents.retain(|(_, agent)| agent.open);
        lean.to_bytes().map(|bytes| (bytes, true))
    }

    fn to_bytes(&self) -> Result<Vec<u8>, WarmError> {
        let mut bytes = vec![WARM_VERSION];
        serde_json::to_writer(&mut bytes, self).map_err(WarmError::Json)?;
        Ok(bytes)
    }

    /// Reads what `encode` or `encode_fitting` wrote. No size bound: the
    /// input is H7's own stored warm state, never outside input.
    pub fn decode(bytes: &[u8]) -> Result<WarmState, WarmError> {
        match bytes.split_first() {
            None => Err(WarmError::Empty),
            Some((&WARM_VERSION, rest)) => serde_json::from_slice(rest).map_err(WarmError::Json),
            Some((&other, _)) => Err(WarmError::Version(other)),
        }
    }
}
