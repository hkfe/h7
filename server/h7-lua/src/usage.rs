//! `h7.backend_usage(id)`: how much of its plan's usage limit a coding
//! agent has left. The host may have to start the agent's program to know,
//! so the answer comes later, as a future's result. Not knowing is an
//! answer too (`state = "unknown"`), not an error.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use h7_core::LimitState;
use mlua::{Lua, Value};
use serde::Serialize;

use crate::error::{Code, H7Error};
use crate::http::Waiting;
use crate::task::{self, FutureState, LuaFuture};
use crate::{PluginId, Registry};

/// The most `h7.backend_usage` calls of one plugin that wait at once.
const MAX_ASKS: usize = 8;

/// Starts finding out for call `id` about the backend named; returns at
/// once. The answer comes back through [`crate::Scripts::usage_read`] with
/// the same id.
pub type AskUsage = Arc<dyn Fn(u64, String) + Send + Sync>;

/// What `h7.backend_usage` answers.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BackendUsage {
    /// The backend asked about.
    pub backend: String,
    pub state: UsageState,
    /// How much of `window` is used, in percent, if known.
    pub used_percent: Option<f64>,
    /// When `window` starts anew, in Unix ms, if known.
    pub resets_at_ms: Option<u64>,
    /// The limit it is about, as the agent calls it.
    pub window: Option<String>,
    /// Why the state is unknown.
    pub why: Option<String>,
    /// When this was so: now, or when the agent last said it.
    pub at_ms: u64,
}

/// Whether an agent can go on, as far as H7 knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageState {
    Ok,
    Warning,
    Reached,
    Unknown,
}

impl From<LimitState> for UsageState {
    fn from(state: LimitState) -> Self {
        match state {
            LimitState::Ok => UsageState::Ok,
            LimitState::Warning => UsageState::Warning,
            LimitState::Reached => UsageState::Reached,
        }
    }
}

/// `h7.backend_usage(backend)`. It counts as the plugin's that runs, also
/// when plugin `id` lent it its `h7`.
pub(crate) fn ask(
    lua: &Lua,
    registry: &Rc<RefCell<Registry>>,
    id: &Rc<PluginId>,
    start: Option<&AskUsage>,
    backend: String,
) -> mlua::Result<LuaFuture> {
    let mut r = registry.borrow_mut();
    let owner = r.acting.clone().unwrap_or_else(|| Rc::clone(id));
    let state = FutureState::new();
    r.track(&owner, &state);
    let future = LuaFuture {
        state: Rc::clone(&state),
        registry: Rc::clone(registry),
    };
    let waiting = (r.usage_asks.values()).filter(|w| w.owner == owner).count();
    let error = match start {
        None => H7Error::new(Code::Unavailable, "no coding agents here"),
        Some(_) if waiting >= MAX_ASKS => H7Error::new(
            Code::TooMany,
            format!("busy: {MAX_ASKS} h7.backend_usage calls of this plugin still wait"),
        ),
        Some(start) => {
            let call = crate::next_call_id();
            r.usage_asks.insert(call, Waiting { owner, state });
            drop(r);
            start(call, backend);
            return Ok(future);
        }
    };
    let (value, error) = task::failure(lua, &error)?;
    task::resolve(&mut r, &state, value, error);
    drop(r);
    Ok(future)
}

/// The answer as its future's result.
pub(crate) fn result(lua: &Lua, usage: &BackendUsage) -> mlua::Result<(Value, Value)> {
    Ok((crate::to_lua(lua, usage)?, Value::Nil))
}
